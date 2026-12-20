//! Electrical accuracy verification contracts (`EA0.2`, `EAD1`–`EAD6`, `EAK1`, `EAQ1`,
//! `EAINV1`–`EAINV4`, `EATC1`–`EATC8`).
//!
//! Defines the frozen, strictly typed interfaces shared by the downstream accuracy tasks:
//! canonical SHA-256 digests, solver profiles and engines, canonical SI units, evidence tiers
//! and reference provenance, `EAK1` tolerances and error statistics, the frozen TOML budget
//! registry (preserving `SB7` verbatim and preventing local relaxation), complete ordered trace
//! contracts, and the five separate `EAD1` claim verdicts.
//!
//! This module contains no solver or UI dependencies (`EAD1`, `EAQ1`, `SINV1`) and uses ordered
//! maps/sets (`BTreeMap`/`BTreeSet`) exclusively for deterministic ordering and hashing (`SINV2`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::fs;
use std::path::Path;

use num_complex::Complex64;
use omnia_sim::{AcSample, EngineKind, SolverOptions};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest as _, Sha256};

use crate::{AC_DB_TOL, AC_PHASE_TOL_DEG};

pub mod case;
pub mod conservation;
pub mod dynamic;
pub mod generate;
pub mod linear;
pub mod mutations;
pub mod reference;
pub mod refine;
pub mod replay;
pub mod report;
pub mod runner;
pub mod transform;

pub use case::{
    AccuracyCase, AnchorError, AnchorInput, AnchorPoint, AnchorValue, BudgetBinding,
    CASE_SCHEMA_VERSION, CaseAcSweep, CaseAnalysis, CaseParam, CasePart, CaseProbe,
    CaseValidationError, CurrentDirection, EventWindow, ExpectedOutcome, ExpectedSolverErrorKind,
    FrozenCaseBundle, InitialCondition, NetDecl, ParamSpec, PhysicalProbeTarget, ReviewedAnchor,
    TerminalConnection, validate_case_collection, verify_case_against_anchor,
    verify_reference_against_anchor, verify_reference_against_anchor_with_budgets,
};

/// Current schema version for `budgets.toml` manifests.
pub const BUDGET_SCHEMA_VERSION: u32 = 1;

/// `SB7` / `S2.2` Wien oscillator frequency parity tolerance (`0.5%`).
pub const SB7_WIEN_FREQ_REL_TOL: f64 = 5e-3;
/// `SB7` / `S2.2` Wien oscillator steady-state Vpp parity tolerance (`1.0%`).
pub const SB7_WIEN_VPP_REL_TOL: f64 = 1e-2;
/// `SK4` relative tolerance (`1e-7`).
pub const SB7_SK4_REL_TOL: f64 = 1e-7;
/// `SK4` absolute tolerance (`1e-12`).
pub const SB7_SK4_ABS_TOL: f64 = 1e-12;
/// `SK5` relative tolerance (`1e-4`).
pub const SB7_SK5_REL_TOL: f64 = 1e-4;
/// `SK5` absolute tolerance (`1e-6`).
pub const SB7_SK5_ABS_TOL: f64 = 1e-6;

// ---------------------------------------------------------------------------------------------
// Canonical digests & helpers
// ---------------------------------------------------------------------------------------------

/// Error returned when validating or computing a canonical SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DigestError {
    /// Digest string was not 64 lowercase ASCII hexadecimal characters.
    InvalidFormat(String),
    /// A floating-point field was `NaN` or infinite and cannot be canonically serialized.
    NonFiniteFloat { value: String },
    /// A trace failed validation before canonical hashing.
    InvalidTrace(String),
    /// Canonical JSON serialization failed.
    Serialization(String),
}

impl fmt::Display for DigestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormat(raw) => write!(
                f,
                "invalid SHA-256 content digest {raw:?}: expected 64 lowercase hex characters"
            ),
            Self::NonFiniteFloat { value } => {
                write!(f, "non-finite float {value} cannot be canonically hashed")
            }
            Self::InvalidTrace(reason) => {
                write!(f, "trace cannot be canonically hashed: {reason}")
            }
            Self::Serialization(reason) => {
                write!(f, "canonical JSON serialization failed: {reason}")
            }
        }
    }
}

impl std::error::Error for DigestError {}

/// Lowercase 64-character hexadecimal SHA-256 digest (`EAK1`, `EAD4`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentDigest(String);

impl ContentDigest {
    /// Validates and wraps a 64-character lowercase ASCII hex SHA-256 digest.
    pub fn try_new(hex: impl Into<String>) -> Result<Self, DigestError> {
        let s = hex.into();
        if s.len() != 64
            || !s
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(DigestError::InvalidFormat(s));
        }
        Ok(Self(s))
    }

    /// Borrow the lowercase hexadecimal representation.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContentDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for ContentDigest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ContentDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::try_new(raw).map_err(serde::de::Error::custom)
    }
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Normalizes CRLF (`\r\n`) to LF (`\n`) so committed manifests hash identically across platforms.
pub fn normalize_lf(raw: &str) -> String {
    raw.replace("\r\n", "\n")
}

/// Ensures a floating-point value is finite and canonicalizes `-0.0` to `+0.0`.
pub fn canonicalize_f64(value: f64) -> Result<f64, DigestError> {
    if !value.is_finite() {
        return Err(DigestError::NonFiniteFloat {
            value: value.to_string(),
        });
    }
    Ok(if value == 0.0 { 0.0 } else { value })
}

/// Domain-separated SHA-256 over raw bytes: `SHA-256(domain || '\0' || payload)`.
pub fn sha256_domain_bytes(domain: &str, payload: &[u8]) -> ContentDigest {
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update([0u8]);
    hasher.update(payload);
    ContentDigest(encode_hex_lower(&hasher.finalize()))
}

/// Domain-separated SHA-256 over canonical JSON (with `BTreeMap` ordering and `float_roundtrip`).
pub fn sha256_canonical_json<T: Serialize>(
    domain: &str,
    value: &T,
) -> Result<ContentDigest, DigestError> {
    let bytes =
        serde_json::to_vec(value).map_err(|err| DigestError::Serialization(err.to_string()))?;
    Ok(sha256_domain_bytes(domain, &bytes))
}

fn is_valid_id_slug(id: &str) -> bool {
    let mut chars = id.bytes();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    chars.all(|b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_' || b == b'-'
    })
}

// ---------------------------------------------------------------------------------------------
// Profiles, engines, methods, families
// ---------------------------------------------------------------------------------------------

/// Solver tolerance profile evaluated under `EAD2` §5 and `SK2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SolverProfile {
    /// Tightened `SK2` differential tolerances (`SolverOptions::DIFFERENTIAL`).
    Differential,
    /// Production interactive default tolerances (`SolverOptions::INTERACTIVE`).
    Interactive,
}

impl SolverProfile {
    pub const ALL: [Self; 2] = [Self::Differential, Self::Interactive];

    /// Builds and validates the corresponding [`SolverOptions`] at `temp_c` (`SK2`, `SK3`).
    pub fn solver_options(self, temp_c: f64) -> Result<SolverOptions, String> {
        let mut opts = match self {
            Self::Differential => SolverOptions::DIFFERENTIAL,
            Self::Interactive => SolverOptions::INTERACTIVE,
        };
        opts.temp_c = temp_c;
        opts.validate().map_err(|err| err.to_string())?;
        Ok(opts)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Differential => "differential",
            Self::Interactive => "interactive",
        }
    }
}

/// Simulation engine targeted by an accuracy verification run (`SD5`, `SD6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineTarget {
    RisC,
    Ngspice,
}

impl EngineTarget {
    pub const ALL: [Self; 2] = [Self::RisC, Self::Ngspice];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RisC => "ris_c",
            Self::Ngspice => "ngspice",
        }
    }
}

impl From<EngineKind> for EngineTarget {
    fn from(value: EngineKind) -> Self {
        match value {
            EngineKind::RisC => Self::RisC,
            EngineKind::Ngspice => Self::Ngspice,
        }
    }
}

impl From<EngineTarget> for EngineKind {
    fn from(value: EngineTarget) -> Self {
        match value {
            EngineTarget::RisC => Self::RisC,
            EngineTarget::Ngspice => Self::Ngspice,
        }
    }
}

/// Verification method class bound to a budget entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisMethod {
    Op,
    Dc,
    Ac,
    Tran,
    Conservation,
    Instrument,
    Refinement,
    ModelFidelity,
}

impl AnalysisMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Op => "op",
            Self::Dc => "dc",
            Self::Ac => "ac",
            Self::Tran => "tran",
            Self::Conservation => "conservation",
            Self::Instrument => "instrument",
            Self::Refinement => "refinement",
            Self::ModelFidelity => "model_fidelity",
        }
    }
}

/// Transient integration method recorded on method-specific budgets (`EAINV2`, `EAINV4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranIntegrationMethod {
    Default,
    Trapezoidal,
    Gear2,
    BackwardEuler,
}

/// Norm used to measure error across the `EAINV4` refinement ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefinementNorm {
    LInf,
    L2,
    EnergyDrift,
}

/// Acceptance fixture family (`EATC1`–`EATC8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseFamily {
    Eatc1,
    Eatc2,
    Eatc3,
    Eatc4,
    Eatc5,
    Eatc6,
    Eatc7,
    Eatc8,
}

impl CaseFamily {
    /// Families frozen by `EA0.2` in `tests/sim/fixtures/accuracy/budgets.toml`.
    pub const EA02_REQUIRED: [Self; 7] = [
        Self::Eatc1,
        Self::Eatc2,
        Self::Eatc3,
        Self::Eatc4,
        Self::Eatc5,
        Self::Eatc6,
        Self::Eatc7,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Eatc1 => "eatc1",
            Self::Eatc2 => "eatc2",
            Self::Eatc3 => "eatc3",
            Self::Eatc4 => "eatc4",
            Self::Eatc5 => "eatc5",
            Self::Eatc6 => "eatc6",
            Self::Eatc7 => "eatc7",
            Self::Eatc8 => "eatc8",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Canonical SI units
// ---------------------------------------------------------------------------------------------

/// Error returned when a unit string is missing, unknown, or uses an SI prefix (`EAD2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitParseError {
    pub raw: String,
}

impl fmt::Display for UnitParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid canonical SI unit {:?}: expected one of V, A, ohm, S, F, H, W, J, s, Hz, deg, rad, dB, K, degC, 1/K, 1 (no SI prefixes)",
            self.raw
        )
    }
}

impl std::error::Error for UnitParseError {}

/// Canonical unprefixed SI unit symbol (`EAD2` §1). Prefixed spellings live strictly in
/// [`ParamSpec::Real::raw_spelling`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SiUnit {
    Volt,
    Ampere,
    Ohm,
    Siemens,
    Farad,
    Henry,
    Watt,
    Joule,
    Second,
    Hertz,
    Degree,
    Radian,
    Decibel,
    Kelvin,
    Celsius,
    PerKelvin,
    Dimensionless,
}

impl SiUnit {
    /// Parses an exact, unprefixed canonical SI unit string.
    pub fn parse(raw: &str) -> Result<Self, UnitParseError> {
        match raw {
            "V" => Ok(Self::Volt),
            "A" => Ok(Self::Ampere),
            "ohm" => Ok(Self::Ohm),
            "S" => Ok(Self::Siemens),
            "F" => Ok(Self::Farad),
            "H" => Ok(Self::Henry),
            "W" => Ok(Self::Watt),
            "J" => Ok(Self::Joule),
            "s" => Ok(Self::Second),
            "Hz" => Ok(Self::Hertz),
            "deg" => Ok(Self::Degree),
            "rad" => Ok(Self::Radian),
            "dB" => Ok(Self::Decibel),
            "K" => Ok(Self::Kelvin),
            "degC" => Ok(Self::Celsius),
            "1/K" => Ok(Self::PerKelvin),
            "1" => Ok(Self::Dimensionless),
            _ => Err(UnitParseError {
                raw: raw.to_owned(),
            }),
        }
    }

    /// Maps built-in `omnia-parts` catalog unit spellings to canonical [`SiUnit`] while still
    /// rejecting prefixed or unknown units.
    pub fn from_catalog_unit(raw: &str) -> Result<Self, UnitParseError> {
        match raw {
            "Ohm" => Ok(Self::Ohm),
            "ratio" => Ok(Self::Dimensionless),
            other => Self::parse(other),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Volt => "V",
            Self::Ampere => "A",
            Self::Ohm => "ohm",
            Self::Siemens => "S",
            Self::Farad => "F",
            Self::Henry => "H",
            Self::Watt => "W",
            Self::Joule => "J",
            Self::Second => "s",
            Self::Hertz => "Hz",
            Self::Degree => "deg",
            Self::Radian => "rad",
            Self::Decibel => "dB",
            Self::Kelvin => "K",
            Self::Celsius => "degC",
            Self::PerKelvin => "1/K",
            Self::Dimensionless => "1",
        }
    }
}

impl fmt::Display for SiUnit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for SiUnit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SiUnit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------------------------
// Evidence tiers and reference provenance (EAD2 §3, EAD6)
// ---------------------------------------------------------------------------------------------

/// Evidence classification defined in `EAD6`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EvidenceTier {
    /// Exact mathematical solution (numerical accuracy under stated assumptions).
    A,
    /// Independent published experimental data with conditions and uncertainty.
    B,
    /// Manufacturer characterization or typical datasheet curves.
    C,
    /// Guaranteed minimum or maximum specification.
    D,
    /// Simulated curve, reference deck, manufacturer model, or synthetic control (parity only).
    E,
}

/// Origin of a reference value or curve (`EAD2` §3, `EAD6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceOrigin {
    HandCalculation,
    ExactRationalMna,
    AnalyticClosedForm,
    IndependentSpiceDeck,
    PublishedExperiment,
    DatasheetTypical,
    DatasheetGuaranteed,
    SyntheticControl,
}

/// Bounded error ceiling of a reference derivation (`EAD2` §3, `EAK1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrecisionBound {
    pub unit: SiUnit,
    pub abs_bound: f64,
    pub rel_bound: f64,
    pub justification: String,
}

impl PrecisionBound {
    /// Validates finite non-negative bounds and a non-empty justification.
    pub fn validate(&self) -> Result<(), BudgetError> {
        if !self.abs_bound.is_finite() || self.abs_bound < 0.0 {
            return Err(BudgetError::InvalidBound {
                id: "reference_precision".to_owned(),
                field: "abs_bound",
                reason: format!("must be finite and >= 0, got {}", self.abs_bound),
            });
        }
        if !self.rel_bound.is_finite() || self.rel_bound < 0.0 {
            return Err(BudgetError::InvalidBound {
                id: "reference_precision".to_owned(),
                field: "rel_bound",
                reason: format!("must be finite and >= 0, got {}", self.rel_bound),
            });
        }
        if self.justification.trim().is_empty() {
            return Err(BudgetError::EmptyDerivation {
                id: "reference_precision".to_owned(),
            });
        }
        Ok(())
    }

    /// Maximum reference error magnitude at a given value scale.
    pub fn max_error_at(&self, magnitude: f64) -> f64 {
        self.abs_bound + self.rel_bound * magnitude.abs()
    }

    /// Verifies this reference error ceiling fits strictly inside non-zero tolerance components
    /// (and is identically zero for zero-allowance components) per `EAK1`.
    pub fn fits_within(&self, tol: &ScalarTolerance) -> Result<(), BudgetError> {
        self.validate()?;
        tol.validate("reference_fit_target")?;
        if self.unit != tol.unit {
            return Err(BudgetError::UnitMismatch {
                id: "reference_precision".to_owned(),
                expected: tol.unit,
                got: self.unit,
            });
        }
        check_reference_bound_fits(
            "reference_precision",
            self.abs_bound,
            self.rel_bound,
            tol.abs_tol,
            tol.rel_tol,
        )
    }

    /// Verifies this reference error ceiling fits strictly inside `entry`'s tolerance bounds
    /// (for all six [`BudgetKind`] variants) and does not exceed `entry`'s frozen
    /// `max_reference_*` limits (`EAK1`, `EAD2` §3).
    pub fn fits_within_budget(&self, entry: &BudgetEntry) -> Result<(), BudgetError> {
        self.validate()?;
        if let Some(expected_unit) = entry.kind.unit() {
            if self.unit != expected_unit {
                return Err(BudgetError::UnitMismatch {
                    id: entry.id.clone(),
                    expected: expected_unit,
                    got: self.unit,
                });
            }
        } else if !matches!(self.unit, SiUnit::Radian | SiUnit::Dimensionless) {
            return Err(BudgetError::UnitMismatch {
                id: entry.id.clone(),
                expected: SiUnit::Radian,
                got: self.unit,
            });
        }
        entry
            .kind
            .validate(&entry.id, self.abs_bound, self.rel_bound)?;
        if self.abs_bound > entry.max_reference_abs_err
            || self.rel_bound > entry.max_reference_rel_err
        {
            return Err(BudgetError::ReferenceExceedsTolerance {
                id: entry.id.clone(),
                ref_abs: self.abs_bound,
                ref_rel: self.rel_bound,
                tol_abs: entry.max_reference_abs_err,
                tol_rel: entry.max_reference_rel_err,
            });
        }
        Ok(())
    }
}

fn check_reference_bound_fits(
    id: &str,
    ref_abs: f64,
    ref_rel: f64,
    tol_abs: f64,
    tol_rel: f64,
) -> Result<(), BudgetError> {
    if !ref_abs.is_finite() || ref_abs < 0.0 {
        return Err(BudgetError::InvalidBound {
            id: id.to_owned(),
            field: "max_reference_abs_err",
            reason: format!("must be finite and >= 0, got {ref_abs}"),
        });
    }
    if !ref_rel.is_finite() || ref_rel < 0.0 {
        return Err(BudgetError::InvalidBound {
            id: id.to_owned(),
            field: "max_reference_rel_err",
            reason: format!("must be finite and >= 0, got {ref_rel}"),
        });
    }
    let abs_ok = if tol_abs == 0.0 {
        ref_abs == 0.0
    } else {
        ref_abs < tol_abs
    };
    let rel_ok = if tol_rel == 0.0 {
        ref_rel == 0.0
    } else {
        ref_rel < tol_rel
    };
    if !abs_ok || !rel_ok {
        return Err(BudgetError::ReferenceExceedsTolerance {
            id: id.to_owned(),
            ref_abs,
            ref_rel,
            tol_abs,
            tol_rel,
        });
    }
    Ok(())
}

/// Provenance record attached to a reference or reviewed anchor (`EAD2` §3, `EAD6`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceProvenance {
    pub tier: EvidenceTier,
    pub origin: ReferenceOrigin,
    pub derivation: String,
    pub citation: Option<String>,
    pub source_digest: Option<ContentDigest>,
    pub model_revision: Option<String>,
    pub precision: PrecisionBound,
    pub independent_of_production: bool,
}

impl ReferenceProvenance {
    /// Validates tier/origin compatibility, independence, citation and precision bounds.
    pub fn validate(&self) -> Result<(), BudgetError> {
        self.precision.validate()?;
        if self.derivation.trim().is_empty() {
            return Err(BudgetError::EmptyDerivation {
                id: "reference_provenance".to_owned(),
            });
        }
        if matches!(
            self.tier,
            EvidenceTier::B | EvidenceTier::C | EvidenceTier::D | EvidenceTier::E
        ) && self.citation.as_deref().is_none_or(|c| c.trim().is_empty())
        {
            return Err(BudgetError::InvalidProvenance(format!(
                "evidence tier {:?} requires a non-empty citation",
                self.tier
            )));
        }
        if matches!(
            self.tier,
            EvidenceTier::A | EvidenceTier::B | EvidenceTier::C | EvidenceTier::D
        ) && !self.independent_of_production
        {
            return Err(BudgetError::InvalidProvenance(format!(
                "evidence tier {:?} must be independent of production lowering/solver code",
                self.tier
            )));
        }
        if self.origin == ReferenceOrigin::SyntheticControl && self.tier != EvidenceTier::E {
            return Err(BudgetError::InvalidProvenance(
                "synthetic controls cannot claim evidence tiers A–D; mark them tier E".to_owned(),
            ));
        }
        if matches!(self.tier, EvidenceTier::A)
            && matches!(
                self.origin,
                ReferenceOrigin::IndependentSpiceDeck
                    | ReferenceOrigin::PublishedExperiment
                    | ReferenceOrigin::DatasheetTypical
                    | ReferenceOrigin::DatasheetGuaranteed
            )
        {
            return Err(BudgetError::InvalidProvenance(format!(
                "origin {:?} cannot claim exact mathematical tier A",
                self.origin
            )));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Tolerances, error statistics & budget registry (EAK1, EAINV3, EAINV4, SB7)
// ---------------------------------------------------------------------------------------------

/// Scalar acceptance rule `|x - r| <= abs_tol + rel_tol * |r|` (`EAK1`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScalarTolerance {
    pub unit: SiUnit,
    pub abs_tol: f64,
    pub rel_tol: f64,
}

/// Lossless JSON-serializable numeric metric value preserving `NaN` and `±inf` across report
/// round-trips (`EA0.3`, `EAD4`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MetricNumber {
    Finite { value: f64 },
    PosInfinity,
    NegInfinity,
    Nan,
}

impl MetricNumber {
    pub fn from_f64(value: f64) -> Self {
        if value.is_nan() {
            Self::Nan
        } else if value.is_infinite() {
            if value.is_sign_positive() {
                Self::PosInfinity
            } else {
                Self::NegInfinity
            }
        } else {
            Self::Finite {
                value: if value == 0.0 { 0.0 } else { value },
            }
        }
    }

    pub const fn as_finite(self) -> Option<f64> {
        match self {
            Self::Finite { value } => Some(value),
            Self::PosInfinity | Self::NegInfinity | Self::Nan => None,
        }
    }

    pub const fn is_finite(self) -> bool {
        matches!(self, Self::Finite { .. })
    }

    pub const fn to_f64(self) -> f64 {
        match self {
            Self::Finite { value } => value,
            Self::PosInfinity => f64::INFINITY,
            Self::NegInfinity => f64::NEG_INFINITY,
            Self::Nan => f64::NAN,
        }
    }
}

impl ScalarTolerance {
    /// Checks that `abs_tol` and `rel_tol` are finite and non-negative.
    pub fn validate(&self, id: &str) -> Result<(), BudgetError> {
        if !self.abs_tol.is_finite() || self.abs_tol < 0.0 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "abs_tol",
                reason: format!("must be finite and >= 0, got {}", self.abs_tol),
            });
        }
        if !self.rel_tol.is_finite() || self.rel_tol < 0.0 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "rel_tol",
                reason: format!("must be finite and >= 0, got {}", self.rel_tol),
            });
        }
        Ok(())
    }

    /// Total allowed absolute error at reference value `reference`.
    pub fn allowance(&self, reference: f64) -> f64 {
        self.abs_tol + self.rel_tol * reference.abs()
    }

    /// Returns `true` when both tolerance terms are identically zero (exact comparison per `EAK1`).
    pub fn is_exact(&self) -> bool {
        self.abs_tol == 0.0 && self.rel_tol == 0.0
    }

    /// Evaluates one scalar point against `reference`.
    pub fn evaluate_point(&self, axis: f64, actual: f64, reference: f64) -> SignedPointError {
        if !axis.is_finite() || !actual.is_finite() || !reference.is_finite() {
            return SignedPointError {
                axis: MetricNumber::from_f64(axis),
                actual: MetricNumber::from_f64(actual),
                reference: MetricNumber::from_f64(reference),
                signed_error: MetricNumber::from_f64(actual - reference),
                abs_error: MetricNumber::from_f64((actual - reference).abs()),
                allowance: if reference.is_finite() {
                    MetricNumber::from_f64(self.allowance(reference))
                } else {
                    MetricNumber::Nan
                },
                normalized_error: MetricNumber::PosInfinity,
                passed: false,
            };
        }
        let signed_error = actual - reference;
        let abs_error = signed_error.abs();
        let allowance = self.allowance(reference);
        if self.is_exact() {
            let passed = actual == reference;
            return SignedPointError {
                axis: MetricNumber::from_f64(axis),
                actual: MetricNumber::from_f64(actual),
                reference: MetricNumber::from_f64(reference),
                signed_error: MetricNumber::from_f64(signed_error),
                abs_error: MetricNumber::from_f64(abs_error),
                allowance: MetricNumber::Finite { value: 0.0 },
                normalized_error: if passed {
                    MetricNumber::Finite { value: 0.0 }
                } else {
                    MetricNumber::PosInfinity
                },
                passed,
            };
        }
        let passed = abs_error <= allowance;
        let normalized_error = if allowance == 0.0 {
            if abs_error == 0.0 {
                MetricNumber::Finite { value: 0.0 }
            } else {
                MetricNumber::PosInfinity
            }
        } else {
            MetricNumber::from_f64(abs_error / allowance)
        };
        SignedPointError {
            axis: MetricNumber::from_f64(axis),
            actual: MetricNumber::from_f64(actual),
            reference: MetricNumber::from_f64(reference),
            signed_error: MetricNumber::from_f64(signed_error),
            abs_error: MetricNumber::from_f64(abs_error),
            allowance: MetricNumber::from_f64(allowance),
            normalized_error,
            passed,
        }
    }

    /// Evaluates every point `(axis, actual, reference)`. Empty inputs fail, and RMS/median
    /// statistics never override a single failing point (`EAK1`).
    pub fn evaluate_series(&self, points: &[(f64, f64, f64)]) -> ErrorSummary {
        if points.is_empty() {
            return ErrorSummary {
                unit: self.unit,
                point_count: 0,
                failed_count: 0,
                passed: false,
                signed_errors: Vec::new(),
                worst_point_index: None,
                worst_axis_value: None,
                worst_signed_error: MetricNumber::Finite { value: 0.0 },
                worst_abs_error: MetricNumber::Finite { value: 0.0 },
                max_normalized_error: MetricNumber::PosInfinity,
                rms_error: MetricNumber::Finite { value: 0.0 },
                distribution: None,
            };
        }

        let mut signed_errors = Vec::with_capacity(points.len());
        let mut abs_sorted = Vec::with_capacity(points.len());
        let mut signed_sorted = Vec::with_capacity(points.len());
        let mut failed_count = 0usize;
        let mut worst_idx = 0usize;
        let mut worst_norm = -1.0f64;
        let mut worst_abs = -1.0f64;
        let mut sum_sq = 0.0f64;
        let mut any_non_finite = false;

        for (idx, &(axis, actual, reference)) in points.iter().enumerate() {
            let pt = self.evaluate_point(axis, actual, reference);
            if !pt.passed {
                failed_count += 1;
            }
            if let (Some(se), Some(ae)) = (pt.signed_error.as_finite(), pt.abs_error.as_finite()) {
                sum_sq += se * se;
                abs_sorted.push(ae);
                signed_sorted.push(se);
            } else {
                any_non_finite = true;
            }
            let pt_norm = pt.normalized_error.to_f64();
            let pt_abs = pt.abs_error.to_f64();
            let norm_beats = pt_norm > worst_norm || (pt_norm == worst_norm && pt_abs > worst_abs);
            if idx == 0 || norm_beats || pt_norm.is_nan() {
                worst_idx = idx;
                worst_norm = pt_norm;
                worst_abs = pt_abs;
            }
            signed_errors.push(pt);
        }

        abs_sorted.sort_by(f64::total_cmp);
        signed_sorted.sort_by(f64::total_cmp);
        let distribution = if abs_sorted.is_empty() {
            None
        } else {
            Some(ErrorDistribution {
                min_abs: abs_sorted[0],
                p50_abs: quantile_sorted(&abs_sorted, 0.50),
                p95_abs: quantile_sorted(&abs_sorted, 0.95),
                p99_abs: quantile_sorted(&abs_sorted, 0.99),
                max_abs: abs_sorted[abs_sorted.len() - 1],
                min_signed: signed_sorted[0],
                max_signed: signed_sorted[signed_sorted.len() - 1],
            })
        };

        let worst = &signed_errors[worst_idx];
        let rms_error = if any_non_finite {
            MetricNumber::PosInfinity
        } else {
            MetricNumber::from_f64((sum_sq / (points.len() as f64)).sqrt())
        };

        ErrorSummary {
            unit: self.unit,
            point_count: points.len(),
            failed_count,
            passed: failed_count == 0,
            worst_point_index: Some(worst_idx),
            worst_axis_value: Some(worst.axis),
            worst_signed_error: worst.signed_error,
            worst_abs_error: worst.abs_error,
            max_normalized_error: worst.normalized_error,
            rms_error,
            distribution,
            signed_errors,
        }
    }
}

fn quantile_sorted(sorted: &[f64], q: f64) -> f64 {
    let n = sorted.len();
    debug_assert!(n > 0);
    let idx = ((q * ((n - 1) as f64)).ceil() as usize).min(n - 1);
    sorted[idx]
}

/// Per-point signed error record retained by [`ErrorSummary`] (`EAK1`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedPointError {
    pub axis: MetricNumber,
    pub actual: MetricNumber,
    pub reference: MetricNumber,
    pub signed_error: MetricNumber,
    pub abs_error: MetricNumber,
    pub allowance: MetricNumber,
    pub normalized_error: MetricNumber,
    pub passed: bool,
}

/// Summary distribution of point errors (`EAK1`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorDistribution {
    pub min_abs: f64,
    pub p50_abs: f64,
    pub p95_abs: f64,
    pub p99_abs: f64,
    pub max_abs: f64,
    pub min_signed: f64,
    pub max_signed: f64,
}

/// Full signed error report for a scalar trace or set of points (`EAK1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorSummary {
    pub unit: SiUnit,
    pub point_count: usize,
    pub failed_count: usize,
    pub passed: bool,
    pub signed_errors: Vec<SignedPointError>,
    pub worst_point_index: Option<usize>,
    pub worst_axis_value: Option<MetricNumber>,
    pub worst_signed_error: MetricNumber,
    pub worst_abs_error: MetricNumber,
    pub max_normalized_error: MetricNumber,
    pub rms_error: MetricNumber,
    pub distribution: Option<ErrorDistribution>,
}

/// Wraps `actual_deg - ref_deg` into `(-180.0, 180.0]` (`EAINV3`).
pub fn wrapped_phase_diff_deg(actual_deg: f64, ref_deg: f64) -> f64 {
    let mut diff = (actual_deg - ref_deg) % 360.0;
    if diff <= -180.0 {
        diff += 360.0;
    } else if diff > 180.0 {
        diff -= 360.0;
    }
    if diff == 0.0 { 0.0 } else { diff }
}

/// Complex AC tolerance including null-region fallback (`EAINV3`, `SB7`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComplexAcTolerance {
    pub unit: SiUnit,
    pub complex_abs_tol: f64,
    pub complex_rel_tol: f64,
    pub mag_db_tol: f64,
    pub phase_deg_tol: f64,
    pub null_magnitude_floor: f64,
    pub null_complex_abs_tol: f64,
}

impl ComplexAcTolerance {
    pub fn validate(&self, id: &str) -> Result<(), BudgetError> {
        let fields = [
            ("complex_abs_tol", self.complex_abs_tol),
            ("complex_rel_tol", self.complex_rel_tol),
            ("mag_db_tol", self.mag_db_tol),
            ("phase_deg_tol", self.phase_deg_tol),
            ("null_magnitude_floor", self.null_magnitude_floor),
            ("null_complex_abs_tol", self.null_complex_abs_tol),
        ];
        for (field, value) in fields {
            if !value.is_finite() || value < 0.0 {
                return Err(BudgetError::InvalidBound {
                    id: id.to_owned(),
                    field,
                    reason: format!("must be finite and >= 0, got {value}"),
                });
            }
        }
        Ok(())
    }

    /// Evaluates one complex AC point at frequency `hz`, switching to the predeclared absolute
    /// complex bound inside the null region (`EAINV3`).
    pub fn evaluate_point(
        &self,
        hz: f64,
        actual: Complex64,
        reference: Complex64,
    ) -> ComplexPointError {
        if !hz.is_finite()
            || !actual.re.is_finite()
            || !actual.im.is_finite()
            || !reference.re.is_finite()
            || !reference.im.is_finite()
        {
            return ComplexPointError {
                hz: MetricNumber::from_f64(hz),
                complex_error: MetricNumber::PosInfinity,
                complex_allowance: MetricNumber::Nan,
                mag_db_error: None,
                phase_deg_error: None,
                in_null_region: false,
                passed: false,
            };
        }
        let ref_norm = reference.norm();
        let complex_error = (actual - reference).norm();
        if ref_norm <= self.null_magnitude_floor {
            return ComplexPointError {
                hz: MetricNumber::from_f64(hz),
                complex_error: MetricNumber::from_f64(complex_error),
                complex_allowance: MetricNumber::from_f64(self.null_complex_abs_tol),
                mag_db_error: None,
                phase_deg_error: None,
                in_null_region: true,
                passed: complex_error <= self.null_complex_abs_tol,
            };
        }
        let complex_allowance = self.complex_abs_tol + self.complex_rel_tol * ref_norm;
        let act_norm = actual.norm();
        if act_norm == 0.0 {
            return ComplexPointError {
                hz: MetricNumber::from_f64(hz),
                complex_error: MetricNumber::from_f64(complex_error),
                complex_allowance: MetricNumber::from_f64(complex_allowance),
                mag_db_error: Some(MetricNumber::PosInfinity),
                phase_deg_error: None,
                in_null_region: false,
                passed: false,
            };
        }
        let mag_db_error = 20.0 * (act_norm / ref_norm).log10();
        let act_phase_deg = actual.arg().to_degrees();
        let ref_phase_deg = reference.arg().to_degrees();
        let phase_deg_error = wrapped_phase_diff_deg(act_phase_deg, ref_phase_deg);
        let passed = complex_error <= complex_allowance
            && mag_db_error.abs() <= self.mag_db_tol
            && phase_deg_error.abs() <= self.phase_deg_tol;
        ComplexPointError {
            hz: MetricNumber::from_f64(hz),
            complex_error: MetricNumber::from_f64(complex_error),
            complex_allowance: MetricNumber::from_f64(complex_allowance),
            mag_db_error: Some(MetricNumber::from_f64(mag_db_error)),
            phase_deg_error: Some(MetricNumber::from_f64(phase_deg_error)),
            in_null_region: false,
            passed,
        }
    }
}

/// Evaluation result for one complex AC frequency point (`EAINV3`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComplexPointError {
    pub hz: MetricNumber,
    pub complex_error: MetricNumber,
    pub complex_allowance: MetricNumber,
    pub mag_db_error: Option<MetricNumber>,
    pub phase_deg_error: Option<MetricNumber>,
    pub in_null_region: bool,
    pub passed: bool,
}

/// Conservation residual tolerance with optional time-integrated accumulation bound (`EAK1`,
/// `EAINV1`, `EAINV2`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResidualTolerance {
    pub unit: SiUnit,
    pub abs_tol: f64,
    pub rel_tol: f64,
    pub accumulated_unit: Option<SiUnit>,
    pub accumulated_abs_tol: Option<f64>,
    pub accumulated_rel_tol: Option<f64>,
}

impl ResidualTolerance {
    pub fn validate(&self, id: &str) -> Result<(), BudgetError> {
        if !self.abs_tol.is_finite() || self.abs_tol < 0.0 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "abs_tol",
                reason: format!("must be finite and >= 0, got {}", self.abs_tol),
            });
        }
        if !self.rel_tol.is_finite() || self.rel_tol < 0.0 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "rel_tol",
                reason: format!("must be finite and >= 0, got {}", self.rel_tol),
            });
        }
        let any_acc = self.accumulated_unit.is_some()
            || self.accumulated_abs_tol.is_some()
            || self.accumulated_rel_tol.is_some();
        if any_acc {
            if self.accumulated_unit.is_none() {
                return Err(BudgetError::MissingUnit { id: id.to_owned() });
            }
            let acc_abs = self
                .accumulated_abs_tol
                .ok_or_else(|| BudgetError::MissingBound {
                    id: id.to_owned(),
                    field: "accumulated_abs_tol",
                })?;
            let acc_rel = self
                .accumulated_rel_tol
                .ok_or_else(|| BudgetError::MissingBound {
                    id: id.to_owned(),
                    field: "accumulated_rel_tol",
                })?;
            if !acc_abs.is_finite() || acc_abs < 0.0 {
                return Err(BudgetError::InvalidBound {
                    id: id.to_owned(),
                    field: "accumulated_abs_tol",
                    reason: format!("must be finite and >= 0, got {acc_abs}"),
                });
            }
            if !acc_rel.is_finite() || acc_rel < 0.0 {
                return Err(BudgetError::InvalidBound {
                    id: id.to_owned(),
                    field: "accumulated_rel_tol",
                    reason: format!("must be finite and >= 0, got {acc_rel}"),
                });
            }
        }
        Ok(())
    }

    /// Returns the accumulated scalar tolerance if all three accumulated fields are set.
    pub fn accumulated_tolerance(&self) -> Option<ScalarTolerance> {
        Some(ScalarTolerance {
            unit: self.accumulated_unit?,
            abs_tol: self.accumulated_abs_tol?,
            rel_tol: self.accumulated_rel_tol?,
        })
    }

    /// Evaluates `|residual| <= abs_tol + rel_tol * sum_abs_terms` (`EAK1`).
    pub fn evaluate_instantaneous(&self, residual: f64, sum_abs_terms: f64) -> bool {
        if !residual.is_finite() || !sum_abs_terms.is_finite() || sum_abs_terms < 0.0 {
            return false;
        }
        residual.abs() <= self.abs_tol + self.rel_tol * sum_abs_terms
    }
}

/// Asymmetric lossless-tank energy drift budget encoding expected damping vs non-growth (`EAINV2`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnergyDriftBudget {
    pub unit: SiUnit,
    pub max_loss_abs_tol: f64,
    pub max_loss_rel_tol: f64,
    pub max_growth_abs_tol: f64,
    pub max_growth_rel_tol: f64,
}

impl EnergyDriftBudget {
    pub fn validate(&self, id: &str) -> Result<(), BudgetError> {
        for (field, value) in [
            ("max_loss_abs_tol", self.max_loss_abs_tol),
            ("max_loss_rel_tol", self.max_loss_rel_tol),
            ("max_growth_abs_tol", self.max_growth_abs_tol),
            ("max_growth_rel_tol", self.max_growth_rel_tol),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(BudgetError::InvalidBound {
                    id: id.to_owned(),
                    field,
                    reason: format!("must be finite and >= 0, got {value}"),
                });
            }
        }
        Ok(())
    }

    /// Evaluates asymmetric energy drift from `e_initial` to `e_actual`: growth (`delta >= 0`)
    /// is bounded by `max_growth_*`, and numerical/parasitic loss (`delta < 0`) by `max_loss_*`.
    pub fn evaluate(&self, e_actual: f64, e_initial: f64) -> bool {
        if !e_actual.is_finite() || !e_initial.is_finite() || e_initial < 0.0 || e_actual < 0.0 {
            return false;
        }
        let delta = e_actual - e_initial;
        if delta >= 0.0 {
            delta <= self.max_growth_abs_tol + self.max_growth_rel_tol * e_initial
        } else {
            (-delta) <= self.max_loss_abs_tol + self.max_loss_rel_tol * e_initial
        }
    }
}

/// Frozen refinement-ladder budget (`EAINV4`).
///
/// `min_reduction_factor` is the minimum total error reduction across the full 5-level ladder
/// from `base_max_step_s` (`h_0`) down to `h_0 / halving_ratio^4` (`h_0 / 16`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefinementBudget {
    pub unit: SiUnit,
    pub method: TranIntegrationMethod,
    pub levels: u32,
    pub base_max_step_s: f64,
    pub halving_ratio: f64,
    pub level_reltols: Vec<f64>,
    pub error_norm: RefinementNorm,
    pub floor: f64,
    pub min_reduction_factor: f64,
    pub final_abs_tol: f64,
    pub final_rel_tol: f64,
}

impl RefinementBudget {
    pub fn validate(&self, id: &str) -> Result<(), BudgetError> {
        if self.levels != 5 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "levels",
                reason: format!(
                    "EAINV4 requires exactly 5 refinement levels, got {}",
                    self.levels
                ),
            });
        }
        if !self.base_max_step_s.is_finite() || self.base_max_step_s <= 0.0 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "base_max_step_s",
                reason: format!("must be finite and > 0, got {}", self.base_max_step_s),
            });
        }
        if !self.halving_ratio.is_finite() || self.halving_ratio != 2.0 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "halving_ratio",
                reason: format!(
                    "EAINV4 requires exact step halving (2.0), got {}",
                    self.halving_ratio
                ),
            });
        }
        if self.level_reltols.len() != self.levels as usize {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "level_reltols",
                reason: format!(
                    "expected {} per-level reltols, got {}",
                    self.levels,
                    self.level_reltols.len()
                ),
            });
        }
        for (idx, &rt) in self.level_reltols.iter().enumerate() {
            if !rt.is_finite() || rt <= 0.0 {
                return Err(BudgetError::InvalidBound {
                    id: id.to_owned(),
                    field: "level_reltols",
                    reason: format!("level {idx} reltol must be finite and > 0, got {rt}"),
                });
            }
            if idx > 0 && rt > self.level_reltols[idx - 1] {
                return Err(BudgetError::InvalidBound {
                    id: id.to_owned(),
                    field: "level_reltols",
                    reason: format!(
                        "level {idx} reltol ({rt}) must not exceed previous level ({})",
                        self.level_reltols[idx - 1]
                    ),
                });
            }
        }
        if !self.floor.is_finite() || self.floor < 0.0 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "floor",
                reason: format!("must be finite and >= 0, got {}", self.floor),
            });
        }
        if !self.min_reduction_factor.is_finite() || self.min_reduction_factor <= 1.0 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "min_reduction_factor",
                reason: format!(
                    "must be finite and > 1.0, got {}",
                    self.min_reduction_factor
                ),
            });
        }
        if !self.final_abs_tol.is_finite() || self.final_abs_tol < 0.0 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "final_abs_tol",
                reason: format!("must be finite and >= 0, got {}", self.final_abs_tol),
            });
        }
        if !self.final_rel_tol.is_finite() || self.final_rel_tol < 0.0 {
            return Err(BudgetError::InvalidBound {
                id: id.to_owned(),
                field: "final_rel_tol",
                reason: format!("must be finite and >= 0, got {}", self.final_rel_tol),
            });
        }
        Ok(())
    }
}

/// Steady-state Wien oscillator acceptance budget (`STC-wien-01`, `SB7`, `EAINV4`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WienOscillatorBudget {
    pub freq_rel_tol: f64,
    pub vpp_rel_tol: f64,
    pub phase_drift_rad_per_cycle: f64,
}

impl WienOscillatorBudget {
    pub fn validate(&self, id: &str) -> Result<(), BudgetError> {
        for (field, value) in [
            ("freq_rel_tol", self.freq_rel_tol),
            ("vpp_rel_tol", self.vpp_rel_tol),
            ("phase_drift_rad_per_cycle", self.phase_drift_rad_per_cycle),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(BudgetError::InvalidBound {
                    id: id.to_owned(),
                    field,
                    reason: format!("must be finite and >= 0, got {value}"),
                });
            }
        }
        Ok(())
    }
}

/// Verbatim `SB7` constants pinned inside the root `budgets.toml` (`EAK1`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sb7ParityConstants {
    pub sk4_rel_tol: f64,
    pub sk4_abs_tol: f64,
    pub sk5_rel_tol: f64,
    pub sk5_abs_tol: f64,
    pub ac_mag_db_tol: f64,
    pub ac_phase_deg_tol: f64,
    pub wien_freq_rel_tol: f64,
    pub wien_vpp_rel_tol: f64,
}

impl Sb7ParityConstants {
    /// Rejects any deviation from the frozen `SB7` constants in `omnia-sim-tests`.
    pub fn validate_verbatim(&self) -> Result<(), BudgetError> {
        let checks = [
            ("sk4_rel_tol", self.sk4_rel_tol, SB7_SK4_REL_TOL),
            ("sk4_abs_tol", self.sk4_abs_tol, SB7_SK4_ABS_TOL),
            ("sk5_rel_tol", self.sk5_rel_tol, SB7_SK5_REL_TOL),
            ("sk5_abs_tol", self.sk5_abs_tol, SB7_SK5_ABS_TOL),
            ("ac_mag_db_tol", self.ac_mag_db_tol, AC_DB_TOL),
            ("ac_phase_deg_tol", self.ac_phase_deg_tol, AC_PHASE_TOL_DEG),
            (
                "wien_freq_rel_tol",
                self.wien_freq_rel_tol,
                SB7_WIEN_FREQ_REL_TOL,
            ),
            (
                "wien_vpp_rel_tol",
                self.wien_vpp_rel_tol,
                SB7_WIEN_VPP_REL_TOL,
            ),
        ];
        for (field, got, expected) in checks {
            if !got.is_finite() || got != expected {
                return Err(BudgetError::Sb7Mismatch {
                    field,
                    expected,
                    got,
                });
            }
        }
        Ok(())
    }
}

/// Typed tolerance payload of one [`BudgetEntry`].
#[derive(Debug, Clone, PartialEq)]
pub enum BudgetKind {
    Scalar(ScalarTolerance),
    ComplexAc(ComplexAcTolerance),
    Residual(ResidualTolerance),
    EnergyDrift(EnergyDriftBudget),
    Refinement(RefinementBudget),
    Wien(WienOscillatorBudget),
}

impl BudgetKind {
    fn kind_name(&self) -> &'static str {
        match self {
            Self::Scalar(_) => "scalar",
            Self::ComplexAc(_) => "complex_ac",
            Self::Residual(_) => "residual",
            Self::EnergyDrift(_) => "energy_drift",
            Self::Refinement(_) => "refinement",
            Self::Wien(_) => "wien",
        }
    }

    /// Returns the primary SI unit of this budget kind, if applicable.
    pub fn unit(&self) -> Option<SiUnit> {
        match self {
            Self::Scalar(t) => Some(t.unit),
            Self::ComplexAc(t) => Some(t.unit),
            Self::Residual(t) => Some(t.unit),
            Self::EnergyDrift(t) => Some(t.unit),
            Self::Refinement(t) => Some(t.unit),
            Self::Wien(_) => None,
        }
    }

    fn validate(&self, id: &str, ref_abs: f64, ref_rel: f64) -> Result<(), BudgetError> {
        match self {
            Self::Scalar(t) => {
                t.validate(id)?;
                check_reference_bound_fits(id, ref_abs, ref_rel, t.abs_tol, t.rel_tol)
            }
            Self::ComplexAc(t) => {
                t.validate(id)?;
                check_reference_bound_fits(
                    id,
                    ref_abs,
                    ref_rel,
                    t.complex_abs_tol,
                    t.complex_rel_tol,
                )
            }
            Self::Residual(t) => {
                t.validate(id)?;
                check_reference_bound_fits(id, ref_abs, ref_rel, t.abs_tol, t.rel_tol)
            }
            Self::EnergyDrift(t) => {
                t.validate(id)?;
                check_reference_bound_fits(
                    id,
                    ref_abs,
                    ref_rel,
                    t.max_growth_abs_tol.min(t.max_loss_abs_tol),
                    t.max_growth_rel_tol.min(t.max_loss_rel_tol),
                )
            }
            Self::Refinement(t) => {
                t.validate(id)?;
                check_reference_bound_fits(id, ref_abs, ref_rel, t.final_abs_tol, t.final_rel_tol)
            }
            Self::Wien(t) => {
                t.validate(id)?;
                // `ref_abs` is in rad/cycle (bounded against phase drift); `ref_rel` is dimensionless
                // (bounded against the tighter of frequency and Vpp relative tolerances).
                check_reference_bound_fits(
                    id,
                    ref_abs,
                    ref_rel,
                    t.phase_drift_rad_per_cycle,
                    t.freq_rel_tol.min(t.vpp_rel_tol),
                )
            }
        }
    }

    /// Ensures `self` does not relax any limit of `base` (`accuracy-roadmap.md`).
    fn ensure_not_relaxed_relative_to(&self, id: &str, base: &Self) -> Result<(), BudgetError> {
        match (self, base) {
            (Self::Scalar(l), Self::Scalar(b)) => {
                if l.unit != b.unit {
                    return Err(BudgetError::UnitMismatch {
                        id: id.to_owned(),
                        expected: b.unit,
                        got: l.unit,
                    });
                }
                check_le(id, "abs_tol", l.abs_tol, b.abs_tol)?;
                check_le(id, "rel_tol", l.rel_tol, b.rel_tol)?;
            }
            (Self::ComplexAc(l), Self::ComplexAc(b)) => {
                if l.unit != b.unit {
                    return Err(BudgetError::UnitMismatch {
                        id: id.to_owned(),
                        expected: b.unit,
                        got: l.unit,
                    });
                }
                check_le(id, "complex_abs_tol", l.complex_abs_tol, b.complex_abs_tol)?;
                check_le(id, "complex_rel_tol", l.complex_rel_tol, b.complex_rel_tol)?;
                check_le(id, "mag_db_tol", l.mag_db_tol, b.mag_db_tol)?;
                check_le(id, "phase_deg_tol", l.phase_deg_tol, b.phase_deg_tol)?;
                check_le(
                    id,
                    "null_magnitude_floor",
                    l.null_magnitude_floor,
                    b.null_magnitude_floor,
                )?;
                check_le(
                    id,
                    "null_complex_abs_tol",
                    l.null_complex_abs_tol,
                    b.null_complex_abs_tol,
                )?;
            }
            (Self::Residual(l), Self::Residual(b)) => {
                if l.unit != b.unit {
                    return Err(BudgetError::UnitMismatch {
                        id: id.to_owned(),
                        expected: b.unit,
                        got: l.unit,
                    });
                }
                check_le(id, "abs_tol", l.abs_tol, b.abs_tol)?;
                check_le(id, "rel_tol", l.rel_tol, b.rel_tol)?;
                if let (Some(la), Some(ba)) = (l.accumulated_abs_tol, b.accumulated_abs_tol) {
                    if l.accumulated_unit != b.accumulated_unit {
                        return match (b.accumulated_unit, l.accumulated_unit) {
                            (Some(expected), Some(got)) => Err(BudgetError::UnitMismatch {
                                id: id.to_owned(),
                                expected,
                                got,
                            }),
                            _ => Err(BudgetError::MissingUnit { id: id.to_owned() }),
                        };
                    }
                    check_le(id, "accumulated_abs_tol", la, ba)?;
                } else if b.accumulated_abs_tol.is_some() && l.accumulated_abs_tol.is_none() {
                    return Err(BudgetError::MissingBound {
                        id: id.to_owned(),
                        field: "accumulated_abs_tol",
                    });
                }
                if let (Some(lr), Some(br)) = (l.accumulated_rel_tol, b.accumulated_rel_tol) {
                    check_le(id, "accumulated_rel_tol", lr, br)?;
                } else if b.accumulated_rel_tol.is_some() && l.accumulated_rel_tol.is_none() {
                    return Err(BudgetError::MissingBound {
                        id: id.to_owned(),
                        field: "accumulated_rel_tol",
                    });
                }
            }
            (Self::EnergyDrift(l), Self::EnergyDrift(b)) => {
                if l.unit != b.unit {
                    return Err(BudgetError::UnitMismatch {
                        id: id.to_owned(),
                        expected: b.unit,
                        got: l.unit,
                    });
                }
                check_le(
                    id,
                    "max_loss_abs_tol",
                    l.max_loss_abs_tol,
                    b.max_loss_abs_tol,
                )?;
                check_le(
                    id,
                    "max_loss_rel_tol",
                    l.max_loss_rel_tol,
                    b.max_loss_rel_tol,
                )?;
                check_le(
                    id,
                    "max_growth_abs_tol",
                    l.max_growth_abs_tol,
                    b.max_growth_abs_tol,
                )?;
                check_le(
                    id,
                    "max_growth_rel_tol",
                    l.max_growth_rel_tol,
                    b.max_growth_rel_tol,
                )?;
            }
            (Self::Refinement(l), Self::Refinement(b)) => {
                if l.unit != b.unit {
                    return Err(BudgetError::UnitMismatch {
                        id: id.to_owned(),
                        expected: b.unit,
                        got: l.unit,
                    });
                }
                if l.method != b.method {
                    return Err(BudgetError::MetadataMismatch {
                        id: id.to_owned(),
                        field: "method",
                        expected: format!("{:?}", b.method),
                        got: format!("{:?}", l.method),
                    });
                }
                if l.levels < b.levels {
                    return Err(BudgetError::RelaxedLimit {
                        id: id.to_owned(),
                        field: "levels",
                        base: f64::from(b.levels),
                        local: f64::from(l.levels),
                    });
                }
                if l.error_norm != b.error_norm {
                    return Err(BudgetError::MetadataMismatch {
                        id: id.to_owned(),
                        field: "error_norm",
                        expected: format!("{:?}", b.error_norm),
                        got: format!("{:?}", l.error_norm),
                    });
                }
                check_le(id, "base_max_step_s", l.base_max_step_s, b.base_max_step_s)?;
                if l.halving_ratio != b.halving_ratio {
                    return Err(BudgetError::RelaxedLimit {
                        id: id.to_owned(),
                        field: "halving_ratio",
                        base: b.halving_ratio,
                        local: l.halving_ratio,
                    });
                }
                for (i, (&lr, &br)) in l
                    .level_reltols
                    .iter()
                    .zip(b.level_reltols.iter())
                    .enumerate()
                {
                    if lr > br {
                        return Err(BudgetError::InvalidBound {
                            id: id.to_owned(),
                            field: "level_reltols",
                            reason: format!("level {i} reltol {lr} relaxes base {br}"),
                        });
                    }
                }
                check_le(id, "floor", l.floor, b.floor)?;
                if l.min_reduction_factor < b.min_reduction_factor {
                    return Err(BudgetError::RelaxedLimit {
                        id: id.to_owned(),
                        field: "min_reduction_factor",
                        base: b.min_reduction_factor,
                        local: l.min_reduction_factor,
                    });
                }
                check_le(id, "final_abs_tol", l.final_abs_tol, b.final_abs_tol)?;
                check_le(id, "final_rel_tol", l.final_rel_tol, b.final_rel_tol)?;
            }
            (Self::Wien(l), Self::Wien(b)) => {
                check_le(id, "freq_rel_tol", l.freq_rel_tol, b.freq_rel_tol)?;
                check_le(id, "vpp_rel_tol", l.vpp_rel_tol, b.vpp_rel_tol)?;
                check_le(
                    id,
                    "phase_drift_rad_per_cycle",
                    l.phase_drift_rad_per_cycle,
                    b.phase_drift_rad_per_cycle,
                )?;
            }
            (local, base) => {
                return Err(BudgetError::KindMismatch {
                    id: id.to_owned(),
                    expected: base.kind_name(),
                    got: local.kind_name(),
                });
            }
        }
        Ok(())
    }
}

fn check_le(id: &str, field: &'static str, local: f64, base: f64) -> Result<(), BudgetError> {
    if local > base {
        return Err(BudgetError::RelaxedLimit {
            id: id.to_owned(),
            field,
            base,
            local,
        });
    }
    Ok(())
}

/// Closed set of canonical budget observables (`EAK1`).
///
/// Closing this list prevents local budget manifests from bypassing non-relaxation checks by
/// inventing renamed observables, and lets case validation bind probe targets to matching
/// observable classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetObservable {
    // Voltage probes
    Voltage,
    InitialVoltage,
    IsomorphismVoltage,
    AlgebraicLawVoltage,
    CancellationVoltage,
    SyntheticVoltageStat,
    SolvedVoltageStat,
    ExportRoundtrip,
    VoltageRefinement,
    OscillatorSteadyState,
    // Current probes
    Current,
    LeakageCurrent,
    TinyLeakageCurrent,
    IsomorphismCurrent,
    AlgebraicLawCurrent,
    // Power probes
    Power,
    // Transfer / instrument ratio probes
    TransferComplex,
    BodeGain,
    BodePhase,
    DutyCycle,
    // Case-level only
    KclResidual,
    KvlResidual,
    PowerResidual,
    StoredEnergy,
    EnergyResidual,
    LcEnergyDrift,
    EdgeTime,
}

impl BudgetObservable {
    /// Expected primary SI unit for budgets declaring this observable, or `None` for Wien.
    pub fn expected_unit(self) -> Option<SiUnit> {
        match self {
            Self::Voltage
            | Self::InitialVoltage
            | Self::IsomorphismVoltage
            | Self::AlgebraicLawVoltage
            | Self::CancellationVoltage
            | Self::SyntheticVoltageStat
            | Self::SolvedVoltageStat
            | Self::ExportRoundtrip
            | Self::VoltageRefinement
            | Self::KvlResidual => Some(SiUnit::Volt),
            Self::Current
            | Self::LeakageCurrent
            | Self::TinyLeakageCurrent
            | Self::IsomorphismCurrent
            | Self::AlgebraicLawCurrent
            | Self::KclResidual => Some(SiUnit::Ampere),
            Self::Power | Self::PowerResidual | Self::EnergyResidual => Some(SiUnit::Watt),
            Self::StoredEnergy | Self::LcEnergyDrift => Some(SiUnit::Joule),
            Self::TransferComplex | Self::DutyCycle => Some(SiUnit::Dimensionless),
            Self::BodeGain => Some(SiUnit::Decibel),
            Self::BodePhase => Some(SiUnit::Degree),
            Self::EdgeTime => Some(SiUnit::Second),
            Self::OscillatorSteadyState => None,
        }
    }

    /// Expected `BudgetKind` tag name for budgets declaring this observable.
    pub fn expected_kind_name(self) -> &'static str {
        match self {
            Self::TransferComplex => "complex_ac",
            Self::KclResidual | Self::KvlResidual | Self::PowerResidual | Self::EnergyResidual => {
                "residual"
            }
            Self::LcEnergyDrift => "energy_drift",
            Self::VoltageRefinement => "refinement",
            Self::OscillatorSteadyState => "wien",
            _ => "scalar",
        }
    }

    /// Returns true if `kind` matches this observable's required budget kind.
    pub fn compatible_with_kind(self, kind: &BudgetKind) -> bool {
        kind.kind_name() == self.expected_kind_name()
    }

    /// Returns true if `method` is permitted to evaluate this observable.
    pub fn compatible_with_method(self, method: AnalysisMethod) -> bool {
        match self {
            Self::Voltage
            | Self::Current
            | Self::Power
            | Self::IsomorphismVoltage
            | Self::IsomorphismCurrent
            | Self::AlgebraicLawVoltage
            | Self::AlgebraicLawCurrent => matches!(
                method,
                AnalysisMethod::Op | AnalysisMethod::Dc | AnalysisMethod::Tran
            ),
            Self::InitialVoltage | Self::EdgeTime | Self::OscillatorSteadyState => {
                method == AnalysisMethod::Tran
            }
            Self::LeakageCurrent | Self::TinyLeakageCurrent | Self::CancellationVoltage => {
                matches!(method, AnalysisMethod::Op | AnalysisMethod::Dc)
            }
            Self::TransferComplex => method == AnalysisMethod::Ac,
            Self::KclResidual
            | Self::KvlResidual
            | Self::PowerResidual
            | Self::StoredEnergy
            | Self::EnergyResidual
            | Self::LcEnergyDrift => method == AnalysisMethod::Conservation,
            Self::VoltageRefinement => method == AnalysisMethod::Refinement,
            Self::SyntheticVoltageStat
            | Self::SolvedVoltageStat
            | Self::DutyCycle
            | Self::BodeGain
            | Self::BodePhase
            | Self::ExportRoundtrip => method == AnalysisMethod::Instrument,
        }
    }

    /// Returns true if this observable represents a case-level check that must not bind a probe.
    pub fn is_case_level_only(self) -> bool {
        matches!(
            self,
            Self::KclResidual
                | Self::KvlResidual
                | Self::PowerResidual
                | Self::StoredEnergy
                | Self::EnergyResidual
                | Self::LcEnergyDrift
                | Self::EdgeTime
        )
    }
}

/// Unique slice key identifying one budget row (`EAK1`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BudgetSliceKey {
    pub family: CaseFamily,
    pub method: AnalysisMethod,
    pub observable: BudgetObservable,
    pub range: String,
    pub profile: SolverProfile,
    pub integration_method: Option<TranIntegrationMethod>,
}

/// Observable key (ignoring `range`) used to group budget rows for one observable.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BudgetObservableKey {
    pub family: CaseFamily,
    pub method: AnalysisMethod,
    pub observable: BudgetObservable,
    pub profile: SolverProfile,
    pub integration_method: Option<TranIntegrationMethod>,
}

/// Validated budget entry loaded from `budgets.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetEntry {
    pub id: String,
    pub family: CaseFamily,
    pub method: AnalysisMethod,
    pub observable: BudgetObservable,
    pub range: String,
    pub profile: SolverProfile,
    pub integration_method: Option<TranIntegrationMethod>,
    pub parent_budget_id: Option<String>,
    pub kind: BudgetKind,
    pub max_reference_abs_err: f64,
    pub max_reference_rel_err: f64,
    pub derivation: String,
}

impl BudgetEntry {
    pub fn slice_key(&self) -> BudgetSliceKey {
        BudgetSliceKey {
            family: self.family,
            method: self.method,
            observable: self.observable,
            range: self.range.clone(),
            profile: self.profile,
            integration_method: self.integration_method,
        }
    }

    pub fn observable_key(&self) -> BudgetObservableKey {
        BudgetObservableKey {
            family: self.family,
            method: self.method,
            observable: self.observable,
            profile: self.profile,
            integration_method: self.integration_method,
        }
    }

    /// Checks both required reference precision bounds (`rad` for phase drift and `1` for
    /// relative frequency/Vpp) against a [`BudgetKind::Wien`] budget (`EAK1`, `N7`).
    pub fn check_wien_reference_precisions(
        &self,
        rad_prec: &PrecisionBound,
        dim_prec: &PrecisionBound,
    ) -> Result<(), BudgetError> {
        let BudgetKind::Wien(w) = &self.kind else {
            return Err(BudgetError::KindMismatch {
                id: self.id.clone(),
                expected: "wien",
                got: self.kind.kind_name(),
            });
        };
        rad_prec.validate()?;
        dim_prec.validate()?;
        if rad_prec.unit != SiUnit::Radian {
            return Err(BudgetError::UnitMismatch {
                id: self.id.clone(),
                expected: SiUnit::Radian,
                got: rad_prec.unit,
            });
        }
        if dim_prec.unit != SiUnit::Dimensionless {
            return Err(BudgetError::UnitMismatch {
                id: self.id.clone(),
                expected: SiUnit::Dimensionless,
                got: dim_prec.unit,
            });
        }
        let rel_tol = w.freq_rel_tol.min(w.vpp_rel_tol);
        check_reference_bound_fits(
            &self.id,
            rad_prec.abs_bound,
            dim_prec.rel_bound,
            w.phase_drift_rad_per_cycle,
            rel_tol,
        )?;
        check_reference_bound_fits(
            &self.id,
            rad_prec.abs_bound,
            rad_prec.rel_bound,
            w.phase_drift_rad_per_cycle,
            rel_tol,
        )?;
        let dim_abs_ok = if rel_tol == 0.0 {
            dim_prec.abs_bound == 0.0
        } else {
            dim_prec.abs_bound < rel_tol
        };
        if !dim_abs_ok {
            return Err(BudgetError::ReferenceExceedsTolerance {
                id: self.id.clone(),
                ref_abs: dim_prec.abs_bound,
                ref_rel: dim_prec.rel_bound,
                tol_abs: rel_tol,
                tol_rel: rel_tol,
            });
        }
        if rad_prec.abs_bound > self.max_reference_abs_err
            || rad_prec.rel_bound > self.max_reference_rel_err
        {
            return Err(BudgetError::ReferenceExceedsTolerance {
                id: self.id.clone(),
                ref_abs: rad_prec.abs_bound,
                ref_rel: rad_prec.rel_bound,
                tol_abs: self.max_reference_abs_err,
                tol_rel: self.max_reference_rel_err,
            });
        }
        if dim_prec.abs_bound > self.max_reference_rel_err
            || dim_prec.rel_bound > self.max_reference_rel_err
        {
            return Err(BudgetError::ReferenceExceedsTolerance {
                id: self.id.clone(),
                ref_abs: dim_prec.abs_bound,
                ref_rel: dim_prec.rel_bound,
                tol_abs: self.max_reference_rel_err,
                tol_rel: self.max_reference_rel_err,
            });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawBudgetKindTag {
    Scalar,
    ComplexAc,
    Residual,
    EnergyDrift,
    Refinement,
    Wien,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBudgetFile {
    schema_version: u32,
    #[serde(default)]
    budget_commit: Option<String>,
    #[serde(default)]
    sb7: Option<Sb7ParityConstants>,
    budgets: Vec<RawBudgetEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBudgetEntry {
    id: String,
    family: CaseFamily,
    method: AnalysisMethod,
    observable: BudgetObservable,
    range: String,
    profile: SolverProfile,
    #[serde(default)]
    integration_method: Option<TranIntegrationMethod>,
    #[serde(default)]
    parent_budget_id: Option<String>,
    kind: RawBudgetKindTag,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    abs_tol: Option<f64>,
    #[serde(default)]
    rel_tol: Option<f64>,
    #[serde(default)]
    complex_abs_tol: Option<f64>,
    #[serde(default)]
    complex_rel_tol: Option<f64>,
    #[serde(default)]
    mag_db_tol: Option<f64>,
    #[serde(default)]
    phase_deg_tol: Option<f64>,
    #[serde(default)]
    null_magnitude_floor: Option<f64>,
    #[serde(default)]
    null_complex_abs_tol: Option<f64>,
    #[serde(default)]
    accumulated_unit: Option<String>,
    #[serde(default)]
    accumulated_abs_tol: Option<f64>,
    #[serde(default)]
    accumulated_rel_tol: Option<f64>,
    #[serde(default)]
    max_loss_abs_tol: Option<f64>,
    #[serde(default)]
    max_loss_rel_tol: Option<f64>,
    #[serde(default)]
    max_growth_abs_tol: Option<f64>,
    #[serde(default)]
    max_growth_rel_tol: Option<f64>,
    #[serde(default)]
    levels: Option<u32>,
    #[serde(default)]
    base_max_step_s: Option<f64>,
    #[serde(default)]
    halving_ratio: Option<f64>,
    #[serde(default)]
    level_reltols: Option<Vec<f64>>,
    #[serde(default)]
    error_norm: Option<RefinementNorm>,
    #[serde(default)]
    floor: Option<f64>,
    #[serde(default)]
    min_reduction_factor: Option<f64>,
    #[serde(default)]
    final_abs_tol: Option<f64>,
    #[serde(default)]
    final_rel_tol: Option<f64>,
    #[serde(default)]
    freq_rel_tol: Option<f64>,
    #[serde(default)]
    vpp_rel_tol: Option<f64>,
    #[serde(default)]
    phase_drift_rad_per_cycle: Option<f64>,
    #[serde(default)]
    max_reference_abs_err: Option<f64>,
    #[serde(default)]
    max_reference_rel_err: Option<f64>,
    derivation: String,
}

impl RawBudgetEntry {
    fn into_validated(self) -> Result<BudgetEntry, BudgetError> {
        let id = self.id;
        if !is_valid_id_slug(&id) {
            return Err(BudgetError::InvalidId(id));
        }
        if !self.observable.compatible_with_method(self.method) {
            return Err(BudgetError::InvalidBound {
                id,
                field: "observable",
                reason: format!(
                    "observable {:?} is incompatible with method {:?}",
                    self.observable, self.method
                ),
            });
        }
        if !is_valid_id_slug(&self.range) {
            return Err(BudgetError::InvalidBound {
                id,
                field: "range",
                reason: format!("invalid range slug {:?}", self.range),
            });
        }
        if self.derivation.trim().is_empty() {
            return Err(BudgetError::EmptyDerivation { id });
        }
        let max_reference_abs_err =
            self.max_reference_abs_err
                .ok_or_else(|| BudgetError::MissingBound {
                    id: id.clone(),
                    field: "max_reference_abs_err",
                })?;
        let max_reference_rel_err =
            self.max_reference_rel_err
                .ok_or_else(|| BudgetError::MissingBound {
                    id: id.clone(),
                    field: "max_reference_rel_err",
                })?;

        let parse_unit = |raw: Option<String>| -> Result<SiUnit, BudgetError> {
            let s = raw.ok_or_else(|| BudgetError::MissingUnit { id: id.clone() })?;
            SiUnit::parse(&s).map_err(|err| BudgetError::InvalidUnit {
                id: id.clone(),
                raw: err.raw,
            })
        };
        let req = |val: Option<f64>, field: &'static str| -> Result<f64, BudgetError> {
            val.ok_or_else(|| BudgetError::MissingBound {
                id: id.clone(),
                field,
            })
        };

        let kind = match self.kind {
            RawBudgetKindTag::Scalar => BudgetKind::Scalar(ScalarTolerance {
                unit: parse_unit(self.unit)?,
                abs_tol: req(self.abs_tol, "abs_tol")?,
                rel_tol: req(self.rel_tol, "rel_tol")?,
            }),
            RawBudgetKindTag::ComplexAc => BudgetKind::ComplexAc(ComplexAcTolerance {
                unit: parse_unit(self.unit)?,
                complex_abs_tol: req(self.complex_abs_tol, "complex_abs_tol")?,
                complex_rel_tol: req(self.complex_rel_tol, "complex_rel_tol")?,
                mag_db_tol: req(self.mag_db_tol, "mag_db_tol")?,
                phase_deg_tol: req(self.phase_deg_tol, "phase_deg_tol")?,
                null_magnitude_floor: req(self.null_magnitude_floor, "null_magnitude_floor")?,
                null_complex_abs_tol: req(self.null_complex_abs_tol, "null_complex_abs_tol")?,
            }),
            RawBudgetKindTag::Residual => {
                let accumulated_unit = match self.accumulated_unit {
                    Some(raw) => {
                        Some(SiUnit::parse(&raw).map_err(|err| BudgetError::InvalidUnit {
                            id: id.clone(),
                            raw: err.raw,
                        })?)
                    }
                    None => None,
                };
                BudgetKind::Residual(ResidualTolerance {
                    unit: parse_unit(self.unit)?,
                    abs_tol: req(self.abs_tol, "abs_tol")?,
                    rel_tol: req(self.rel_tol, "rel_tol")?,
                    accumulated_unit,
                    accumulated_abs_tol: self.accumulated_abs_tol,
                    accumulated_rel_tol: self.accumulated_rel_tol,
                })
            }
            RawBudgetKindTag::EnergyDrift => BudgetKind::EnergyDrift(EnergyDriftBudget {
                unit: parse_unit(self.unit)?,
                max_loss_abs_tol: req(self.max_loss_abs_tol, "max_loss_abs_tol")?,
                max_loss_rel_tol: req(self.max_loss_rel_tol, "max_loss_rel_tol")?,
                max_growth_abs_tol: req(self.max_growth_abs_tol, "max_growth_abs_tol")?,
                max_growth_rel_tol: req(self.max_growth_rel_tol, "max_growth_rel_tol")?,
            }),
            RawBudgetKindTag::Refinement => BudgetKind::Refinement(RefinementBudget {
                unit: parse_unit(self.unit)?,
                method: self
                    .integration_method
                    .ok_or_else(|| BudgetError::MissingBound {
                        id: id.clone(),
                        field: "integration_method",
                    })?,
                levels: self.levels.ok_or_else(|| BudgetError::MissingBound {
                    id: id.clone(),
                    field: "levels",
                })?,
                base_max_step_s: req(self.base_max_step_s, "base_max_step_s")?,
                halving_ratio: req(self.halving_ratio, "halving_ratio")?,
                level_reltols: self
                    .level_reltols
                    .ok_or_else(|| BudgetError::MissingBound {
                        id: id.clone(),
                        field: "level_reltols",
                    })?,
                error_norm: self.error_norm.ok_or_else(|| BudgetError::MissingBound {
                    id: id.clone(),
                    field: "error_norm",
                })?,
                floor: req(self.floor, "floor")?,
                min_reduction_factor: req(self.min_reduction_factor, "min_reduction_factor")?,
                final_abs_tol: req(self.final_abs_tol, "final_abs_tol")?,
                final_rel_tol: req(self.final_rel_tol, "final_rel_tol")?,
            }),
            RawBudgetKindTag::Wien => BudgetKind::Wien(WienOscillatorBudget {
                freq_rel_tol: req(self.freq_rel_tol, "freq_rel_tol")?,
                vpp_rel_tol: req(self.vpp_rel_tol, "vpp_rel_tol")?,
                phase_drift_rad_per_cycle: req(
                    self.phase_drift_rad_per_cycle,
                    "phase_drift_rad_per_cycle",
                )?,
            }),
        };

        if !self.observable.compatible_with_kind(&kind) {
            return Err(BudgetError::KindMismatch {
                id,
                expected: self.observable.expected_kind_name(),
                got: kind.kind_name(),
            });
        }
        if let (Some(expected), Some(got)) = (self.observable.expected_unit(), kind.unit())
            && expected != got
        {
            return Err(BudgetError::UnitMismatch { id, expected, got });
        }
        kind.validate(&id, max_reference_abs_err, max_reference_rel_err)?;

        Ok(BudgetEntry {
            id,
            family: self.family,
            method: self.method,
            observable: self.observable,
            range: self.range,
            profile: self.profile,
            integration_method: self.integration_method,
            parent_budget_id: self.parent_budget_id,
            kind,
            max_reference_abs_err,
            max_reference_rel_err,
            derivation: self.derivation,
        })
    }
}

/// Errors produced when loading, validating, or merging budget manifests (`EAK1`).
#[derive(Debug, Clone, PartialEq)]
pub enum BudgetError {
    Io {
        path: String,
        reason: String,
    },
    Parse {
        label: String,
        reason: String,
    },
    UnsupportedSchemaVersion(u32),
    MissingSb7Section,
    Sb7Mismatch {
        field: &'static str,
        expected: f64,
        got: f64,
    },
    InvalidId(String),
    DuplicateId(String),
    DuplicateSlice(String),
    MissingParentForExistingGroup {
        id: String,
        existing_id: String,
    },
    MissingUnit {
        id: String,
    },
    InvalidUnit {
        id: String,
        raw: String,
    },
    UnitMismatch {
        id: String,
        expected: SiUnit,
        got: SiUnit,
    },
    KindMismatch {
        id: String,
        expected: &'static str,
        got: &'static str,
    },
    MissingBound {
        id: String,
        field: &'static str,
    },
    InvalidBound {
        id: String,
        field: &'static str,
        reason: String,
    },
    ReferenceExceedsTolerance {
        id: String,
        ref_abs: f64,
        ref_rel: f64,
        tol_abs: f64,
        tol_rel: f64,
    },
    EmptyDerivation {
        id: String,
    },
    InvalidProvenance(String),
    UnknownParent {
        id: String,
        parent: String,
    },
    MetadataMismatch {
        id: String,
        field: &'static str,
        expected: String,
        got: String,
    },
    RelaxedLimit {
        id: String,
        field: &'static str,
        base: f64,
        local: f64,
    },
    EmptyRegistry,
}

impl fmt::Display for BudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, reason } => write!(f, "failed to read budget file {path}: {reason}"),
            Self::Parse { label, reason } => {
                write!(f, "failed to parse budget manifest {label}: {reason}")
            }
            Self::UnsupportedSchemaVersion(v) => {
                write!(
                    f,
                    "unsupported budget schema_version {v} (expected {BUDGET_SCHEMA_VERSION})"
                )
            }
            Self::MissingSb7Section => {
                f.write_str("root budget manifest must include the [sb7] parity constants section")
            }
            Self::Sb7Mismatch {
                field,
                expected,
                got,
            } => write!(
                f,
                "SB7 parity constant {field} mismatch: expected {expected}, got {got}"
            ),
            Self::InvalidId(id) => write!(f, "invalid budget id {id:?}"),
            Self::DuplicateId(id) => write!(f, "duplicate budget id {id:?}"),
            Self::DuplicateSlice(slice) => write!(f, "duplicate budget slice {slice}"),
            Self::MissingParentForExistingGroup { id, existing_id } => write!(
                f,
                "local budget {id:?} shares a (family, method, profile, integration_method, unit) group with {existing_id:?} without declaring parent_budget_id"
            ),
            Self::MissingUnit { id } => write!(f, "budget {id:?} is missing a canonical SI unit"),
            Self::InvalidUnit { id, raw } => {
                write!(f, "budget {id:?} has invalid canonical SI unit {raw:?}")
            }
            Self::UnitMismatch { id, expected, got } => write!(
                f,
                "budget {id:?} unit mismatch: expected {expected}, got {got}"
            ),
            Self::KindMismatch { id, expected, got } => write!(
                f,
                "budget {id:?} kind mismatch: expected {expected}, got {got}"
            ),
            Self::MissingBound { id, field } => {
                write!(f, "budget {id:?} is missing required bound {field}")
            }
            Self::InvalidBound { id, field, reason } => {
                write!(f, "budget {id:?} field {field} is invalid: {reason}")
            }
            Self::ReferenceExceedsTolerance {
                id,
                ref_abs,
                ref_rel,
                tol_abs,
                tol_rel,
            } => write!(
                f,
                "budget {id:?} reference error ceiling ({ref_abs}, {ref_rel}) does not fit within tolerance ({tol_abs}, {tol_rel})"
            ),
            Self::EmptyDerivation { id } => {
                write!(f, "budget {id:?} must include a non-empty derivation")
            }
            Self::InvalidProvenance(reason) => write!(f, "invalid reference provenance: {reason}"),
            Self::UnknownParent { id, parent } => {
                write!(
                    f,
                    "budget {id:?} references unknown parent_budget_id {parent:?}"
                )
            }
            Self::MetadataMismatch {
                id,
                field,
                expected,
                got,
            } => write!(
                f,
                "local budget {id:?} changes {field} from {expected} to {got}"
            ),
            Self::RelaxedLimit {
                id,
                field,
                base,
                local,
            } => write!(
                f,
                "local budget {id:?} relaxes {field} from base {base} to {local}"
            ),
            Self::EmptyRegistry => f.write_str("budget manifest defines no entries"),
        }
    }
}

impl std::error::Error for BudgetError {}

/// Validated, digest-pinned registry of frozen accuracy budgets (`EAK1`).
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetRegistry {
    pub schema_version: u32,
    pub budget_commit: Option<String>,
    pub sb7: Sb7ParityConstants,
    pub file_digests: BTreeMap<String, ContentDigest>,
    pub combined_digest: ContentDigest,
    entries: BTreeMap<String, BudgetEntry>,
}

impl BudgetRegistry {
    /// Parses and validates a root `budgets.toml` string (must include `[sb7]`).
    pub fn from_toml_str(label: &str, raw_toml: &str) -> Result<Self, BudgetError> {
        let normalized = normalize_lf(raw_toml);
        let raw: RawBudgetFile = toml::from_str(&normalized).map_err(|err| BudgetError::Parse {
            label: label.to_owned(),
            reason: err.to_string(),
        })?;
        if raw.schema_version != BUDGET_SCHEMA_VERSION {
            return Err(BudgetError::UnsupportedSchemaVersion(raw.schema_version));
        }
        let sb7 = raw.sb7.ok_or(BudgetError::MissingSb7Section)?;
        sb7.validate_verbatim()?;
        if raw.budgets.is_empty() {
            return Err(BudgetError::EmptyRegistry);
        }

        let mut entries = BTreeMap::new();
        let mut slices = BTreeSet::new();
        for item in raw.budgets {
            let entry = item.into_validated()?;
            if entries.contains_key(&entry.id) {
                return Err(BudgetError::DuplicateId(entry.id));
            }
            if !slices.insert(entry.slice_key()) {
                return Err(BudgetError::DuplicateSlice(format!(
                    "{:?}:{:?}:{:?}:{}:{:?}:{:?}",
                    entry.family,
                    entry.method,
                    entry.observable,
                    entry.range,
                    entry.profile,
                    entry.integration_method
                )));
            }
            entries.insert(entry.id.clone(), entry);
        }
        for entry in entries.values() {
            if let Some(parent_id) = &entry.parent_budget_id {
                if parent_id == &entry.id {
                    return Err(BudgetError::UnknownParent {
                        id: entry.id.clone(),
                        parent: parent_id.clone(),
                    });
                }
                let parent = entries
                    .get(parent_id)
                    .ok_or_else(|| BudgetError::UnknownParent {
                        id: entry.id.clone(),
                        parent: parent_id.clone(),
                    })?;
                ensure_parent_metadata_compatible(entry, parent)?;
                ensure_entry_not_relaxed_relative_to(entry, parent)?;
            }
        }

        let mut file_digests = BTreeMap::new();
        file_digests.insert(
            label.to_owned(),
            sha256_domain_bytes("omnia-accuracy:budget-file:v1", normalized.as_bytes()),
        );
        let combined_digest = compute_combined_budget_digest(&file_digests);

        Ok(Self {
            schema_version: raw.schema_version,
            budget_commit: raw.budget_commit,
            sb7,
            file_digests,
            combined_digest,
            entries,
        })
    }

    /// Loads and validates a root `budgets.toml` file from disk.
    pub fn from_file(path: &Path) -> Result<Self, BudgetError> {
        let raw = fs::read_to_string(path).map_err(|err| BudgetError::Io {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        let label = path.to_string_lossy().replace('\\', "/");
        Self::from_toml_str(&label, &raw)
    }

    /// Merges a local `budgets.toml` file while enforcing that no local entry relaxes any
    /// existing or referenced parent limit (`accuracy-roadmap.md`).
    pub fn merge_local(&self, label: &str, raw_toml: &str) -> Result<Self, BudgetError> {
        let normalized = normalize_lf(raw_toml);
        let raw: RawBudgetFile = toml::from_str(&normalized).map_err(|err| BudgetError::Parse {
            label: label.to_owned(),
            reason: err.to_string(),
        })?;
        if raw.schema_version != BUDGET_SCHEMA_VERSION {
            return Err(BudgetError::UnsupportedSchemaVersion(raw.schema_version));
        }
        if let Some(sb7) = raw.sb7 {
            sb7.validate_verbatim()?;
        }
        if raw.budgets.is_empty() {
            return Err(BudgetError::EmptyRegistry);
        }

        let mut local_ids = BTreeSet::new();
        let mut local_slices = BTreeSet::new();
        let mut merged_slices: BTreeSet<BudgetSliceKey> =
            self.entries.values().map(BudgetEntry::slice_key).collect();
        let mut entries = self.entries.clone();
        for item in raw.budgets {
            let entry = item.into_validated()?;
            if !local_ids.insert(entry.id.clone()) {
                return Err(BudgetError::DuplicateId(entry.id));
            }
            let slice_key = entry.slice_key();
            if !local_slices.insert(slice_key.clone()) {
                return Err(BudgetError::DuplicateSlice(format!(
                    "{:?}:{:?}:{:?}:{}:{:?}:{:?}",
                    entry.family,
                    entry.method,
                    entry.observable,
                    entry.range,
                    entry.profile,
                    entry.integration_method
                )));
            }
            if let Some(existing) = self.entries.get(&entry.id) {
                ensure_same_override_metadata(&entry, existing)?;
                ensure_entry_not_relaxed_relative_to(&entry, existing)?;
                if let Some(parent_id) = &entry.parent_budget_id {
                    if parent_id == &entry.id {
                        return Err(BudgetError::UnknownParent {
                            id: entry.id.clone(),
                            parent: parent_id.clone(),
                        });
                    }
                    let parent =
                        entries
                            .get(parent_id)
                            .ok_or_else(|| BudgetError::UnknownParent {
                                id: entry.id.clone(),
                                parent: parent_id.clone(),
                            })?;
                    ensure_parent_metadata_compatible(&entry, parent)?;
                    if parent.observable != entry.observable {
                        return Err(BudgetError::MetadataMismatch {
                            id: entry.id.clone(),
                            field: "observable",
                            expected: format!("{:?}", entry.observable),
                            got: format!("{:?}", parent.observable),
                        });
                    }
                    ensure_entry_not_relaxed_relative_to(&entry, parent)?;
                }
            } else {
                if !merged_slices.insert(slice_key) {
                    return Err(BudgetError::DuplicateSlice(format!(
                        "{:?}:{:?}:{:?}:{}:{:?}:{:?}",
                        entry.family,
                        entry.method,
                        entry.observable,
                        entry.range,
                        entry.profile,
                        entry.integration_method
                    )));
                }
                let same_obs_base = self.entries.values().find(|base| {
                    in_same_budget_group(base, &entry) && base.observable == entry.observable
                });
                let same_group_base = same_obs_base.or_else(|| {
                    self.entries
                        .values()
                        .find(|base| in_same_budget_group(base, &entry))
                });
                if let Some(parent_id) = &entry.parent_budget_id {
                    let parent =
                        entries
                            .get(parent_id)
                            .ok_or_else(|| BudgetError::UnknownParent {
                                id: entry.id.clone(),
                                parent: parent_id.clone(),
                            })?;
                    ensure_parent_metadata_compatible(&entry, parent)?;
                    if same_obs_base.is_some() && parent.observable != entry.observable {
                        return Err(BudgetError::MetadataMismatch {
                            id: entry.id.clone(),
                            field: "observable",
                            expected: format!("{:?}", entry.observable),
                            got: format!("{:?}", parent.observable),
                        });
                    }
                    ensure_entry_not_relaxed_relative_to(&entry, parent)?;
                } else if let Some(existing_base) = same_group_base {
                    return Err(BudgetError::MissingParentForExistingGroup {
                        id: entry.id.clone(),
                        existing_id: existing_base.id.clone(),
                    });
                }
            }
            entries.insert(entry.id.clone(), entry);
        }

        let mut file_digests = self.file_digests.clone();
        file_digests.insert(
            label.to_owned(),
            sha256_domain_bytes("omnia-accuracy:budget-file:v1", normalized.as_bytes()),
        );
        let combined_digest = compute_combined_budget_digest(&file_digests);

        Ok(Self {
            schema_version: self.schema_version,
            budget_commit: self.budget_commit.clone(),
            sb7: self.sb7,
            file_digests,
            combined_digest,
            entries,
        })
    }

    pub fn get(&self, id: &str) -> Option<&BudgetEntry> {
        self.entries.get(id)
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = (&str, &BudgetEntry)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn integration_methods_overlap(
    a: Option<TranIntegrationMethod>,
    b: Option<TranIntegrationMethod>,
) -> bool {
    a == b || a.is_none() || b.is_none()
}

fn child_integration_compatible_with_parent(
    child: Option<TranIntegrationMethod>,
    parent: Option<TranIntegrationMethod>,
) -> bool {
    parent.is_none() || child == parent
}

fn in_same_budget_group(a: &BudgetEntry, b: &BudgetEntry) -> bool {
    a.family == b.family
        && a.method == b.method
        && a.profile == b.profile
        && a.kind.unit() == b.kind.unit()
        && integration_methods_overlap(a.integration_method, b.integration_method)
}

fn ensure_same_override_metadata(
    entry: &BudgetEntry,
    existing: &BudgetEntry,
) -> Result<(), BudgetError> {
    if entry.family != existing.family {
        return Err(BudgetError::MetadataMismatch {
            id: entry.id.clone(),
            field: "family",
            expected: format!("{:?}", existing.family),
            got: format!("{:?}", entry.family),
        });
    }
    if entry.method != existing.method {
        return Err(BudgetError::MetadataMismatch {
            id: entry.id.clone(),
            field: "method",
            expected: format!("{:?}", existing.method),
            got: format!("{:?}", entry.method),
        });
    }
    if entry.observable != existing.observable {
        return Err(BudgetError::MetadataMismatch {
            id: entry.id.clone(),
            field: "observable",
            expected: format!("{:?}", existing.observable),
            got: format!("{:?}", entry.observable),
        });
    }
    if entry.range != existing.range {
        return Err(BudgetError::MetadataMismatch {
            id: entry.id.clone(),
            field: "range",
            expected: existing.range.clone(),
            got: entry.range.clone(),
        });
    }
    if entry.profile != existing.profile {
        return Err(BudgetError::MetadataMismatch {
            id: entry.id.clone(),
            field: "profile",
            expected: format!("{:?}", existing.profile),
            got: format!("{:?}", entry.profile),
        });
    }
    if entry.integration_method != existing.integration_method {
        return Err(BudgetError::MetadataMismatch {
            id: entry.id.clone(),
            field: "integration_method",
            expected: format!("{:?}", existing.integration_method),
            got: format!("{:?}", entry.integration_method),
        });
    }
    Ok(())
}

fn ensure_entry_not_relaxed_relative_to(
    entry: &BudgetEntry,
    base: &BudgetEntry,
) -> Result<(), BudgetError> {
    entry
        .kind
        .ensure_not_relaxed_relative_to(&entry.id, &base.kind)?;
    check_le(
        &entry.id,
        "max_reference_abs_err",
        entry.max_reference_abs_err,
        base.max_reference_abs_err,
    )?;
    check_le(
        &entry.id,
        "max_reference_rel_err",
        entry.max_reference_rel_err,
        base.max_reference_rel_err,
    )?;
    Ok(())
}

fn ensure_parent_metadata_compatible(
    entry: &BudgetEntry,
    parent: &BudgetEntry,
) -> Result<(), BudgetError> {
    if entry.family != parent.family {
        return Err(BudgetError::MetadataMismatch {
            id: entry.id.clone(),
            field: "family",
            expected: format!("{:?}", parent.family),
            got: format!("{:?}", entry.family),
        });
    }
    if entry.method != parent.method {
        return Err(BudgetError::MetadataMismatch {
            id: entry.id.clone(),
            field: "method",
            expected: format!("{:?}", parent.method),
            got: format!("{:?}", entry.method),
        });
    }
    if entry.profile != parent.profile {
        return Err(BudgetError::MetadataMismatch {
            id: entry.id.clone(),
            field: "profile",
            expected: format!("{:?}", parent.profile),
            got: format!("{:?}", entry.profile),
        });
    }
    if !child_integration_compatible_with_parent(
        entry.integration_method,
        parent.integration_method,
    ) {
        return Err(BudgetError::MetadataMismatch {
            id: entry.id.clone(),
            field: "integration_method",
            expected: format!("{:?}", parent.integration_method),
            got: format!("{:?}", entry.integration_method),
        });
    }
    if let (Some(expected), Some(got)) = (parent.kind.unit(), entry.kind.unit())
        && expected != got
    {
        return Err(BudgetError::UnitMismatch {
            id: entry.id.clone(),
            expected,
            got,
        });
    }
    Ok(())
}

fn compute_combined_budget_digest(file_digests: &BTreeMap<String, ContentDigest>) -> ContentDigest {
    let mut payload = Vec::new();
    for (label, digest) in file_digests {
        payload.extend_from_slice(label.as_bytes());
        payload.push(0);
        payload.extend_from_slice(digest.as_str().as_bytes());
        payload.push(b'\n');
    }
    sha256_domain_bytes("omnia-accuracy:budget-registry:v1", &payload)
}

// ---------------------------------------------------------------------------------------------
// Traces (EAINV3, EAK1)
// ---------------------------------------------------------------------------------------------

/// Independent axis kind for a [`RealTrace`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AxisKind {
    OperatingPoint,
    DcSweep {
        source_designator: String,
        unit: SiUnit,
    },
    Time {
        unit: SiUnit,
    },
    Frequency {
        unit: SiUnit,
    },
}

/// One real sample `(axis, value)` in canonical SI units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RealSample {
    pub axis: f64,
    pub value: f64,
}

/// Complete ordered real-valued trace (`EAINV3`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RealTrace {
    pub signal_id: String,
    pub unit: SiUnit,
    pub axis: AxisKind,
    pub samples: Vec<RealSample>,
}

/// One complex frequency-response point in canonical SI units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComplexAcPoint {
    pub hz: f64,
    pub re: f64,
    pub im: f64,
}

impl ComplexAcPoint {
    pub fn as_complex64(&self) -> Complex64 {
        Complex64::new(self.re, self.im)
    }

    pub fn from_ac_sample(sample: AcSample) -> Self {
        let phase_rad = sample.phase_deg.to_radians();
        Self {
            hz: sample.hz,
            re: sample.magnitude * phase_rad.cos(),
            im: sample.magnitude * phase_rad.sin(),
        }
    }
}

/// Complete ordered complex AC trace (`EAINV3`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComplexAcTrace {
    pub signal_id: String,
    pub unit: SiUnit,
    pub points: Vec<ComplexAcPoint>,
}

/// Tagged accuracy trace carried in a [`TraceSet`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "trace_kind", rename_all = "snake_case")]
pub enum AccuracyTrace {
    Real(RealTrace),
    ComplexAc(ComplexAcTrace),
}

impl AccuracyTrace {
    pub fn signal_id(&self) -> &str {
        match self {
            Self::Real(t) => &t.signal_id,
            Self::ComplexAc(t) => &t.signal_id,
        }
    }

    pub fn unit(&self) -> SiUnit {
        match self {
            Self::Real(t) => t.unit,
            Self::ComplexAc(t) => t.unit,
        }
    }

    pub fn validate(&self, expected_window: Option<(f64, f64)>) -> Result<(), TraceError> {
        match self {
            Self::Real(t) => t.validate(expected_window),
            Self::ComplexAc(t) => t.validate(expected_window),
        }
    }
}

/// Errors returned when validating a trace or [`TraceSet`] (`EAK1`, `EAINV3`).
#[derive(Debug, Clone, PartialEq)]
pub enum TraceError {
    DuplicateSignal(String),
    MissingSignal(String),
    UnexpectedSignal(String),
    UnitMismatch {
        signal_id: String,
        expected: SiUnit,
        got: SiUnit,
    },
    EmptyTrace {
        signal_id: String,
    },
    NonFiniteValue {
        signal_id: String,
        index: usize,
    },
    NonMonotonicAxis {
        signal_id: String,
        index: usize,
    },
    InvalidOperatingPointLen {
        signal_id: String,
        len: usize,
    },
    InvalidAxisUnit {
        signal_id: String,
        unit: SiUnit,
    },
    NonPositiveFrequency {
        signal_id: String,
        index: usize,
        hz: f64,
    },
    TruncatedWindow {
        signal_id: String,
        expected_start: f64,
        expected_stop: f64,
        actual_start: f64,
        actual_stop: f64,
    },
    InvalidExpectedWindow {
        signal_id: String,
        start: f64,
        stop: f64,
    },
}

impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateSignal(id) => write!(f, "duplicate trace signal {id:?}"),
            Self::MissingSignal(id) => write!(f, "missing expected trace signal {id:?}"),
            Self::UnexpectedSignal(id) => write!(f, "unexpected trace signal {id:?}"),
            Self::UnitMismatch {
                signal_id,
                expected,
                got,
            } => write!(
                f,
                "trace {signal_id:?} unit mismatch: expected {expected}, got {got}"
            ),
            Self::EmptyTrace { signal_id } => write!(f, "trace {signal_id:?} is empty"),
            Self::NonFiniteValue { signal_id, index } => {
                write!(
                    f,
                    "trace {signal_id:?} has non-finite value at index {index}"
                )
            }
            Self::NonMonotonicAxis { signal_id, index } => {
                write!(
                    f,
                    "trace {signal_id:?} axis is not strictly monotonic at index {index}"
                )
            }
            Self::InvalidOperatingPointLen { signal_id, len } => write!(
                f,
                "operating-point trace {signal_id:?} must contain exactly 1 sample, got {len}"
            ),
            Self::InvalidAxisUnit { signal_id, unit } => {
                write!(f, "trace {signal_id:?} has invalid axis unit {unit}")
            }
            Self::NonPositiveFrequency {
                signal_id,
                index,
                hz,
            } => write!(
                f,
                "AC trace {signal_id:?} has non-positive frequency {hz} at index {index}"
            ),
            Self::TruncatedWindow {
                signal_id,
                expected_start,
                expected_stop,
                actual_start,
                actual_stop,
            } => write!(
                f,
                "trace {signal_id:?} window [{actual_start}, {actual_stop}] does not cover [{expected_start}, {expected_stop}]"
            ),
            Self::InvalidExpectedWindow {
                signal_id,
                start,
                stop,
            } => write!(
                f,
                "trace {signal_id:?} expected window [{start}, {stop}] must be finite"
            ),
        }
    }
}

impl std::error::Error for TraceError {}

impl RealTrace {
    pub fn validate(&self, expected_window: Option<(f64, f64)>) -> Result<(), TraceError> {
        if self.samples.is_empty() {
            return Err(TraceError::EmptyTrace {
                signal_id: self.signal_id.clone(),
            });
        }
        for (idx, s) in self.samples.iter().enumerate() {
            if !s.axis.is_finite() || !s.value.is_finite() {
                return Err(TraceError::NonFiniteValue {
                    signal_id: self.signal_id.clone(),
                    index: idx,
                });
            }
        }
        match &self.axis {
            AxisKind::OperatingPoint => {
                if self.samples.len() != 1 {
                    return Err(TraceError::InvalidOperatingPointLen {
                        signal_id: self.signal_id.clone(),
                        len: self.samples.len(),
                    });
                }
            }
            AxisKind::Time { unit } => {
                if *unit != SiUnit::Second {
                    return Err(TraceError::InvalidAxisUnit {
                        signal_id: self.signal_id.clone(),
                        unit: *unit,
                    });
                }
                check_strictly_increasing(&self.signal_id, &self.samples)?;
            }
            AxisKind::Frequency { unit } => {
                if *unit != SiUnit::Hertz {
                    return Err(TraceError::InvalidAxisUnit {
                        signal_id: self.signal_id.clone(),
                        unit: *unit,
                    });
                }
                check_strictly_increasing(&self.signal_id, &self.samples)?;
            }
            AxisKind::DcSweep { unit, .. } => {
                if !matches!(*unit, SiUnit::Volt | SiUnit::Ampere) {
                    return Err(TraceError::InvalidAxisUnit {
                        signal_id: self.signal_id.clone(),
                        unit: *unit,
                    });
                }
                if self.samples.len() >= 2 {
                    let increasing = self.samples[1].axis > self.samples[0].axis;
                    if self.samples[1].axis == self.samples[0].axis {
                        return Err(TraceError::NonMonotonicAxis {
                            signal_id: self.signal_id.clone(),
                            index: 1,
                        });
                    }
                    for idx in 2..self.samples.len() {
                        let ok = if increasing {
                            self.samples[idx].axis > self.samples[idx - 1].axis
                        } else {
                            self.samples[idx].axis < self.samples[idx - 1].axis
                        };
                        if !ok {
                            return Err(TraceError::NonMonotonicAxis {
                                signal_id: self.signal_id.clone(),
                                index: idx,
                            });
                        }
                    }
                }
            }
        }
        if let Some((exp_start, exp_stop)) = expected_window {
            if !exp_start.is_finite() || !exp_stop.is_finite() {
                return Err(TraceError::InvalidExpectedWindow {
                    signal_id: self.signal_id.clone(),
                    start: exp_start,
                    stop: exp_stop,
                });
            }
            let first = self.samples[0].axis;
            let last = self.samples[self.samples.len() - 1].axis;
            let (actual_min, actual_max) = (first.min(last), first.max(last));
            let (exp_min, exp_max) = (exp_start.min(exp_stop), exp_start.max(exp_stop));
            let eps_start = 1e-12 * exp_min.abs().max(1.0);
            let eps_stop = 1e-12 * exp_max.abs().max(1.0);
            if actual_min > exp_min + eps_start || actual_max < exp_max - eps_stop {
                return Err(TraceError::TruncatedWindow {
                    signal_id: self.signal_id.clone(),
                    expected_start: exp_min,
                    expected_stop: exp_max,
                    actual_start: actual_min,
                    actual_stop: actual_max,
                });
            }
        }
        Ok(())
    }
}

fn check_strictly_increasing(signal_id: &str, samples: &[RealSample]) -> Result<(), TraceError> {
    for idx in 1..samples.len() {
        if samples[idx].axis <= samples[idx - 1].axis {
            return Err(TraceError::NonMonotonicAxis {
                signal_id: signal_id.to_owned(),
                index: idx,
            });
        }
    }
    Ok(())
}

impl ComplexAcTrace {
    pub fn validate(&self, expected_window: Option<(f64, f64)>) -> Result<(), TraceError> {
        if self.points.is_empty() {
            return Err(TraceError::EmptyTrace {
                signal_id: self.signal_id.clone(),
            });
        }
        for (idx, p) in self.points.iter().enumerate() {
            if !p.hz.is_finite() || !p.re.is_finite() || !p.im.is_finite() {
                return Err(TraceError::NonFiniteValue {
                    signal_id: self.signal_id.clone(),
                    index: idx,
                });
            }
            if p.hz <= 0.0 {
                return Err(TraceError::NonPositiveFrequency {
                    signal_id: self.signal_id.clone(),
                    index: idx,
                    hz: p.hz,
                });
            }
            if idx > 0 && p.hz <= self.points[idx - 1].hz {
                return Err(TraceError::NonMonotonicAxis {
                    signal_id: self.signal_id.clone(),
                    index: idx,
                });
            }
        }
        if let Some((exp_start, exp_stop)) = expected_window {
            if !exp_start.is_finite() || !exp_stop.is_finite() {
                return Err(TraceError::InvalidExpectedWindow {
                    signal_id: self.signal_id.clone(),
                    start: exp_start,
                    stop: exp_stop,
                });
            }
            let actual_start = self.points[0].hz;
            let actual_stop = self.points[self.points.len() - 1].hz;
            let eps_start = 1e-12 * exp_start.abs().max(1.0);
            let eps_stop = 1e-12 * exp_stop.abs().max(1.0);
            if actual_start > exp_start + eps_start || actual_stop < exp_stop - eps_stop {
                return Err(TraceError::TruncatedWindow {
                    signal_id: self.signal_id.clone(),
                    expected_start: exp_start,
                    expected_stop: exp_stop,
                    actual_start,
                    actual_stop,
                });
            }
        }
        Ok(())
    }
}

/// Deterministic collection of named accuracy traces (`EAK1`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TraceSet {
    pub traces: BTreeMap<String, AccuracyTrace>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTraceSet {
    traces: BTreeMap<String, AccuracyTrace>,
}

impl<'de> Deserialize<'de> for TraceSet {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawTraceSet::deserialize(deserializer)?;
        for (key, trace) in &raw.traces {
            if key != trace.signal_id() {
                return Err(serde::de::Error::custom(format!(
                    "trace map key {key:?} does not match signal_id {:?}",
                    trace.signal_id()
                )));
            }
        }
        Ok(Self { traces: raw.traces })
    }
}

impl TraceSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, trace: AccuracyTrace) -> Result<(), TraceError> {
        let id = trace.signal_id().to_owned();
        if self.traces.contains_key(&id) {
            return Err(TraceError::DuplicateSignal(id));
        }
        self.traces.insert(id, trace);
        Ok(())
    }

    pub fn get(&self, signal_id: &str) -> Option<&AccuracyTrace> {
        self.traces.get(signal_id)
    }

    /// Rejects missing, extra, or unit-mismatched signals (`EAK1` Integrity).
    pub fn validate_against_expected(&self, expected: &[(&str, SiUnit)]) -> Result<(), TraceError> {
        let mut expected_map = BTreeMap::new();
        for &(id, unit) in expected {
            if expected_map.insert(id, unit).is_some() {
                return Err(TraceError::DuplicateSignal(id.to_owned()));
            }
        }
        for (&id, &expected_unit) in &expected_map {
            let trace = self
                .traces
                .get(id)
                .ok_or_else(|| TraceError::MissingSignal(id.to_owned()))?;
            if trace.unit() != expected_unit {
                return Err(TraceError::UnitMismatch {
                    signal_id: id.to_owned(),
                    expected: expected_unit,
                    got: trace.unit(),
                });
            }
        }
        for signal_id in self.traces.keys() {
            if !expected_map.contains_key(signal_id.as_str()) {
                return Err(TraceError::UnexpectedSignal(signal_id.clone()));
            }
        }
        Ok(())
    }

    /// Validates all traces, rejects non-finite floats, normalizes `-0.0` to `+0.0`, and hashes
    /// canonical JSON for `EAD4` freeze checks.
    pub fn canonical_digest(&self) -> Result<ContentDigest, DigestError> {
        let mut canonical = BTreeMap::new();
        for (key, trace) in &self.traces {
            if key != trace.signal_id() {
                return Err(DigestError::InvalidTrace(format!(
                    "trace map key {key:?} does not match signal_id {:?}",
                    trace.signal_id()
                )));
            }
            trace
                .validate(None)
                .map_err(|err| DigestError::InvalidTrace(err.to_string()))?;
            let norm_trace = match trace {
                AccuracyTrace::Real(rt) => AccuracyTrace::Real(RealTrace {
                    signal_id: rt.signal_id.clone(),
                    unit: rt.unit,
                    axis: rt.axis.clone(),
                    samples: rt
                        .samples
                        .iter()
                        .map(|s| {
                            Ok(RealSample {
                                axis: canonicalize_f64(s.axis)?,
                                value: canonicalize_f64(s.value)?,
                            })
                        })
                        .collect::<Result<Vec<_>, DigestError>>()?,
                }),
                AccuracyTrace::ComplexAc(ac) => AccuracyTrace::ComplexAc(ComplexAcTrace {
                    signal_id: ac.signal_id.clone(),
                    unit: ac.unit,
                    points: ac
                        .points
                        .iter()
                        .map(|p| {
                            Ok(ComplexAcPoint {
                                hz: canonicalize_f64(p.hz)?,
                                re: canonicalize_f64(p.re)?,
                                im: canonicalize_f64(p.im)?,
                            })
                        })
                        .collect::<Result<Vec<_>, DigestError>>()?,
                }),
            };
            canonical.insert(key.clone(), norm_trace);
        }
        sha256_canonical_json("omnia-accuracy:traces:v1", &TraceSet { traces: canonical })
    }
}

// ---------------------------------------------------------------------------------------------
// Five separate claim verdicts (EAD1, EAD5, EAD6)
// ---------------------------------------------------------------------------------------------

/// The five distinct accuracy claims reported separately for every case (`EAD1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    CircuitIdentity,
    NumericalAccuracy,
    Parity,
    Measurement,
    ModelFidelity,
}

impl ClaimKind {
    pub const ALL: [Self; 5] = [
        Self::CircuitIdentity,
        Self::NumericalAccuracy,
        Self::Parity,
        Self::Measurement,
        Self::ModelFidelity,
    ];
}

/// Outcome of one accuracy claim (`EAD1`, `EAD5`, `EAD6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimStatus {
    Passed,
    Failed,
    Inconclusive,
    Incomplete,
    NotApplicable,
    Unverified,
}

/// Explicit coverage gap recorded alongside a verdict (`EAINV2`, `EAD5`, `EAD6`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoverageGap {
    pub kind: String,
    pub location: String,
    pub detail: String,
}

/// Verdict for one `(claim, engine, profile)` slice (`EAD1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimVerdict {
    pub claim: ClaimKind,
    pub status: ClaimStatus,
    pub engine: Option<EngineTarget>,
    pub profile: Option<SolverProfile>,
    pub tier: Option<EvidenceTier>,
    pub budget_id: Option<String>,
    pub budget_digest: Option<ContentDigest>,
    pub summary: String,
    pub error_summary: Option<ErrorSummary>,
    pub gaps: Vec<CoverageGap>,
}

/// Combined verdict record for one case carrying all five `EAD1` claims separately.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseVerdict {
    pub case_id: String,
    pub case_digest: ContentDigest,
    pub anchor_digest: Option<ContentDigest>,
    pub reference_digest: Option<ContentDigest>,
    pub budget_commit: Option<String>,
    pub budget_digests: BTreeMap<String, ContentDigest>,
    pub claims: Vec<ClaimVerdict>,
}

/// Error returned when a [`ClaimVerdict`] or [`CaseVerdict`] violates `EAD1` reporting rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerdictError {
    MissingClaim(ClaimKind),
    InconsistentClaimStatus {
        claim: ClaimKind,
        status: ClaimStatus,
        summary_passed: bool,
    },
}

impl fmt::Display for VerdictError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingClaim(claim) => write!(
                f,
                "case verdict omits required EAD1 claim {:?}; all five claims must be reported separately",
                claim
            ),
            Self::InconsistentClaimStatus {
                claim,
                status,
                summary_passed,
            } => write!(
                f,
                "claim {claim:?} reports status {status:?} contradicting error_summary.passed={summary_passed}"
            ),
        }
    }
}

impl std::error::Error for VerdictError {}

impl ClaimVerdict {
    /// Rejects `Passed` claims whose attached `error_summary` failed (`EAD1`, `EAK1`).
    pub fn validate(&self) -> Result<(), VerdictError> {
        if let Some(summary) = &self.error_summary
            && self.status == ClaimStatus::Passed
            && !summary.passed
        {
            return Err(VerdictError::InconsistentClaimStatus {
                claim: self.claim,
                status: self.status,
                summary_passed: summary.passed,
            });
        }
        Ok(())
    }
}

impl CaseVerdict {
    /// Verifies all five `EAD1` claims appear at least once and each claim matches its summary.
    pub fn validate(&self) -> Result<(), VerdictError> {
        for claim in &self.claims {
            claim.validate()?;
        }
        let present: BTreeSet<ClaimKind> = self.claims.iter().map(|c| c.claim).collect();
        for claim in ClaimKind::ALL {
            if !present.contains(&claim) {
                return Err(VerdictError::MissingClaim(claim));
            }
        }
        Ok(())
    }

    /// Computes aggregate status under `EAD5`: any `Failed` verdict fails even on an incomplete
    /// run; any non-passing verdict on a required claim prevents `Passed`.
    pub fn overall_status(&self, required: &BTreeSet<ClaimKind>) -> ClaimStatus {
        if self.claims.iter().any(|c| c.status == ClaimStatus::Failed) {
            return ClaimStatus::Failed;
        }
        let mut saw_incomplete = false;
        let mut saw_inconclusive = false;
        let mut saw_unverified = false;
        for &claim in required {
            let matching: Vec<&ClaimVerdict> =
                self.claims.iter().filter(|c| c.claim == claim).collect();
            if matching.is_empty() {
                saw_incomplete = true;
                continue;
            }
            for entry in matching {
                match entry.status {
                    ClaimStatus::Passed => {}
                    ClaimStatus::Failed => return ClaimStatus::Failed,
                    ClaimStatus::Incomplete | ClaimStatus::NotApplicable => {
                        saw_incomplete = true;
                    }
                    ClaimStatus::Inconclusive => saw_inconclusive = true,
                    ClaimStatus::Unverified => saw_unverified = true,
                }
            }
        }
        if saw_incomplete {
            ClaimStatus::Incomplete
        } else if saw_inconclusive {
            ClaimStatus::Inconclusive
        } else if saw_unverified {
            ClaimStatus::Unverified
        } else if required.is_empty() {
            ClaimStatus::Incomplete
        } else {
            ClaimStatus::Passed
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use proptest::prelude::*;

    use super::*;
    use crate::{AC_DB_TOL, AC_PHASE_TOL_DEG, sk4_ok, sk5_ok};

    fn budgets_path() -> PathBuf {
        crate::workspace_root().join("tests/sim/fixtures/accuracy/budgets.toml")
    }

    fn load_root_budgets() -> BudgetRegistry {
        BudgetRegistry::from_file(&budgets_path())
            .expect("root budgets.toml must load and validate")
    }

    #[test]
    fn committed_budgets_cover_all_eatc1_to_7_and_profiles() {
        let registry = load_root_budgets();
        assert_eq!(registry.schema_version, BUDGET_SCHEMA_VERSION);
        assert!(!registry.is_empty());

        for family in CaseFamily::EA02_REQUIRED {
            for profile in SolverProfile::ALL {
                let count = registry
                    .entries()
                    .filter(|(_, e)| e.family == family && e.profile == profile)
                    .count();
                assert!(
                    count >= 1,
                    "missing budgets for family {family:?} / profile {profile:?}"
                );
            }
        }

        // SB7 verbatim parity checks against lib.rs helpers.
        assert_eq!(registry.sb7.sk4_rel_tol, 1e-7);
        assert_eq!(registry.sb7.sk4_abs_tol, 1e-12);
        assert_eq!(registry.sb7.sk5_rel_tol, 1e-4);
        assert_eq!(registry.sb7.sk5_abs_tol, 1e-6);
        assert_eq!(registry.sb7.ac_mag_db_tol, AC_DB_TOL);
        assert_eq!(registry.sb7.ac_phase_deg_tol, AC_PHASE_TOL_DEG);
        assert!(sk4_ok(4.0, 4.0 + registry.sb7.sk4_abs_tol));
        assert!(sk5_ok(0.0, registry.sb7.sk5_abs_tol * 0.9));

        // CRLF/LF digest invariance and sensitivity to any edit.
        let raw_lf = normalize_lf(&fs::read_to_string(budgets_path()).expect("read budgets.toml"));
        let raw_crlf = raw_lf.replace('\n', "\r\n");
        let reg_lf = BudgetRegistry::from_toml_str("budgets.toml", &raw_lf).expect("LF loads");
        let reg_crlf =
            BudgetRegistry::from_toml_str("budgets.toml", &raw_crlf).expect("CRLF loads");
        assert_eq!(reg_lf.combined_digest, reg_crlf.combined_digest);

        let tweaked = raw_lf.replace("abs_tol = 5e-5", "abs_tol = 4e-5");
        assert_ne!(tweaked, raw_lf);
        let reg_tweaked =
            BudgetRegistry::from_toml_str("budgets.toml", &tweaked).expect("tighter edit loads");
        assert_ne!(reg_lf.combined_digest, reg_tweaked.combined_digest);
    }

    #[test]
    fn hand_calculations_discriminate_faults_across_eatc1_to_7() {
        let registry = load_root_budgets();
        let scalar = |id: &str| match &registry.get(id).expect(id).kind {
            BudgetKind::Scalar(t) => *t,
            other => panic!("expected scalar budget {id}, got {other:?}"),
        };

        // EATC1: 6 V across 1k + 2k -> 4 V midpoint, 2 mA load, -2 mA source, -12 mW absorbed.
        let v_op = scalar("eatc1.op.voltage.differential");
        let i_op = scalar("eatc1.op.current.differential");
        let p_op = scalar("eatc1.op.power.differential");
        assert!(v_op.evaluate_point(0.0, 4.0, 4.0).passed);
        assert!(i_op.evaluate_point(0.0, 2e-3, 2e-3).passed);
        assert!(i_op.evaluate_point(0.0, -2e-3, -2e-3).passed);
        assert!(p_op.evaluate_point(0.0, -12e-3, -12e-3).passed);
        // 1% R1 error shifts midpoint to 6 * 2000 / 3010 = 3.986710963 V (-13.3 mV shift).
        assert!(!v_op.evaluate_point(0.0, 6.0 * 2000.0 / 3010.0, 4.0).passed);

        // EATC2: v(1 ms) = 5*(1 - e^-1) = 3.160602794 V; 1% R error and 1 mF must both fail.
        let v_ref = 5.0 * (1.0 - (-1.0f64).exp());
        let v_1pct_r = 5.0 * (1.0 - (-1.0f64 / 1.01).exp());
        let v_1mf = 5.0 * (1.0 - (-1.0e-3f64).exp());
        assert!((v_ref - 3.160_602_794).abs() <= 0.5e-9);
        for profile in ["differential", "interactive"] {
            let tol = scalar(&format!("eatc2.tran.voltage.{profile}"));
            let entry = registry
                .get(&format!("eatc2.tran.voltage.{profile}"))
                .unwrap();
            assert!(0.5e-9 <= entry.max_reference_abs_err);
            assert!(tol.evaluate_point(1e-3, v_ref, v_ref).passed);
            assert!(
                !tol.evaluate_point(1e-3, v_1pct_r, v_ref).passed,
                "1% R fault must fail eatc2 {profile}"
            );
            assert!(
                !tol.evaluate_point(1e-3, v_1mf, v_ref).passed,
                "1 mF fault must fail eatc2 {profile}"
            );
        }

        // EATC4 / EATC6: leakage current must distinguish 2.52 nA and 10 nA from 0 A (unlike SK5).
        assert!(sk5_ok(0.0, 10e-9)); // demonstrates why SK5 alone cannot catch leakage loss
        for id in [
            "eatc4.leakage.current.differential",
            "eatc4.leakage.current.interactive",
            "eatc6.tiny_leakage.current.differential",
            "eatc6.tiny_leakage.current.interactive",
        ] {
            let tol = scalar(id);
            assert!(
                !tol.evaluate_point(0.0, 0.0, 10e-9).passed,
                "{id} must reject 0 A vs 10 nA"
            );
            assert!(
                !tol.evaluate_point(0.0, 0.0, 2.52e-9).passed,
                "{id} must reject 0 A vs 2.52 nA"
            );
        }

        // EATC7: 10 V peak sine + 5 V offset -> mean 5 V, AC RMS sqrt(50) V, total RMS sqrt(75) V.
        let mean_v = 5.0;
        let ac_rms_v = 50.0f64.sqrt();
        let total_rms_v = 75.0f64.sqrt();
        for id in [
            "eatc7.instrument.synthetic_voltage.differential",
            "eatc7.instrument.solved_voltage.differential",
            "eatc7.instrument.solved_voltage.interactive",
        ] {
            let tol = scalar(id);
            assert!(!tol.evaluate_point(0.0, mean_v, total_rms_v).passed);
            assert!(!tol.evaluate_point(0.0, ac_rms_v, total_rms_v).passed);
            assert!(!tol.evaluate_point(0.0, mean_v, ac_rms_v).passed);
        }

        // EATC3: asymmetric EnergyDriftBudget rejects unphysical energy growth even on BE and
        // accepts expected Gear-2 (9.71e-4) and BE (1.955%) damping while rejecting larger loss.
        let energy = |id: &str| match &registry.get(id).expect(id).kind {
            BudgetKind::EnergyDrift(b) => *b,
            other => panic!("expected energy_drift budget {id}, got {other:?}"),
        };
        let gear2 = energy("eatc3.lc_energy.gear2.differential");
        assert!(gear2.evaluate(1.0 - 9.71e-4, 1.0));
        assert!(!gear2.evaluate(0.99, 1.0)); // 1% parasitic loss fails
        assert!(!gear2.evaluate(1.001, 1.0)); // unphysical growth fails

        let be = energy("eatc3.lc_energy.backward_euler.differential");
        assert!(be.evaluate(1.0 - 0.01955, 1.0));
        assert!(!be.evaluate(0.95, 1.0)); // 5% parasitic loss fails
        assert!(!be.evaluate(1.001, 1.0)); // unphysical growth fails

        // Split EATC4 OP/DC rows exist and validate cleanly.
        for id in [
            "eatc4.leakage.op.current.differential",
            "eatc4.leakage.op.current.interactive",
            "eatc4.nonlinear.op.voltage.differential",
            "eatc4.nonlinear.op.voltage.interactive",
            "eatc4.nonlinear.op.current.differential",
            "eatc4.nonlinear.op.current.interactive",
            "eatc4.nonlinear.dc.voltage.differential",
            "eatc4.nonlinear.dc.voltage.interactive",
            "eatc4.nonlinear.dc.current.differential",
            "eatc4.nonlinear.dc.current.interactive",
        ] {
            assert!(
                registry.get(id).is_some(),
                "missing split EATC4 budget {id}"
            );
        }

        // PrecisionBound::fits_within_budget checks all 6 BudgetKind variants (N1).
        let prec = |unit: SiUnit, abs_bound: f64, rel_bound: f64| PrecisionBound {
            unit,
            abs_bound,
            rel_bound,
            justification: "test".to_owned(),
        };
        assert!(
            prec(SiUnit::Volt, 1e-15, 1e-15)
                .fits_within_budget(registry.get("eatc1.op.voltage.differential").unwrap())
                .is_ok()
        );
        assert!(
            prec(SiUnit::Dimensionless, 1e-15, 1e-14)
                .fits_within_budget(registry.get("eatc3.ac.complex.differential").unwrap())
                .is_ok()
        );
        assert!(
            prec(SiUnit::Volt, 1e-15, 1e-15)
                .fits_within_budget(registry.get("eatc1.kvl.residual.differential").unwrap())
                .is_ok()
        );
        assert!(
            prec(SiUnit::Volt, 1e-10, 1e-12)
                .fits_within_budget(registry.get("eatc1.kvl.residual.differential").unwrap())
                .is_err()
        );
        assert!(
            prec(SiUnit::Joule, 1e-15, 1e-12)
                .fits_within_budget(registry.get("eatc3.lc_energy.gear2.differential").unwrap())
                .is_ok()
        );
        assert!(
            prec(SiUnit::Volt, 1e-10, 1e-12)
                .fits_within_budget(
                    registry
                        .get("eatc6.refinement.smooth_tran.differential")
                        .unwrap()
                )
                .is_ok()
        );
        assert!(
            prec(SiUnit::Radian, 1e-6, 1e-5)
                .fits_within_budget(registry.get("eatc4.wien.differential").unwrap())
                .is_ok()
        );
        assert!(
            prec(SiUnit::Volt, 1e-6, 1e-5)
                .fits_within_budget(registry.get("eatc4.wien.differential").unwrap())
                .is_err()
        );
    }

    #[test]
    fn local_budget_allows_tightening_and_rejects_relaxation() {
        let base = load_root_budgets();
        let tighter = r#"
schema_version = 1
[[budgets]]
id = "eatc1.op.voltage.differential"
family = "eatc1"
method = "op"
observable = "voltage"
range = "linear_nominal"
profile = "differential"
kind = "scalar"
unit = "V"
abs_tol = 1e-13
rel_tol = 5e-8
max_reference_abs_err = 1e-15
max_reference_rel_err = 1e-15
derivation = "Tightened local limit."
"#;
        let merged = base
            .merge_local("fixtures/accuracy/local/budgets.toml", tighter)
            .expect("tightening should succeed");
        assert!(merged.file_digests.len() == 2);
        assert_ne!(merged.combined_digest, base.combined_digest);

        let relaxed_cases = [
            ("abs_tol = 1e-12", "abs_tol = 2e-12"),
            ("rel_tol = 1e-7", "rel_tol = 2e-7"),
        ];
        for (from, to) in relaxed_cases {
            let bad = tighter
                .replace("abs_tol = 1e-13", "abs_tol = 1e-12")
                .replace("rel_tol = 5e-8", "rel_tol = 1e-7")
                .replace(from, to);
            let err = base
                .merge_local("local.toml", &bad)
                .expect_err("relaxing local budget must fail");
            assert!(matches!(err, BudgetError::RelaxedLimit { .. }), "{err:?}");
        }

        // New id reusing the same slice key is rejected to preserve global slice uniqueness (N2).
        let bypass_same_slice = r#"
schema_version = 1
[[budgets]]
id = "eatc2.tran.voltage.differential.loose"
family = "eatc2"
method = "tran"
observable = "voltage"
range = "rc_step_0_to_5ms"
profile = "differential"
kind = "scalar"
unit = "V"
abs_tol = 5e-5
rel_tol = 0.5
max_reference_abs_err = 1e-9
max_reference_rel_err = 1e-12
derivation = "Bypass attempt with new id."
"#;
        assert!(matches!(
            base.merge_local("bypass-slice.toml", bypass_same_slice),
            Err(BudgetError::DuplicateSlice(_))
        ));

        // New range on an existing observable without declaring parent_budget_id is rejected.
        let bypass_new_range = bypass_same_slice
            .replace("rc_step_0_to_5ms", "rc_step_0_to_10ms")
            .replace("rel_tol = 0.5", "rel_tol = 1e-4");
        assert!(matches!(
            base.merge_local("bypass-range.toml", &bypass_new_range),
            Err(BudgetError::MissingParentForExistingGroup { .. })
        ));

        // New id with a different valid observable in the same (family, method, profile, unit)
        // group without parent_budget_id is rejected (B1).
        let bypass_alt_observable = bypass_same_slice
            .replace(
                "observable = \"voltage\"",
                "observable = \"initial_voltage\"",
            )
            .replace("rc_step_0_to_5ms", "rc_step_alt_obs");
        assert!(matches!(
            base.merge_local("bypass-obs.toml", &bypass_alt_observable),
            Err(BudgetError::MissingParentForExistingGroup { .. })
        ));

        // New id setting integration_method = "trapezoidal" when base has None must name parent.
        let bypass_integ_no_parent = bypass_same_slice
            .replace("rc_step_0_to_5ms", "rc_step_trap")
            .replace(
                "kind = \"scalar\"",
                "integration_method = \"trapezoidal\"\nkind = \"scalar\"",
            );
        assert!(matches!(
            base.merge_local("bypass-integ.toml", &bypass_integ_no_parent),
            Err(BudgetError::MissingParentForExistingGroup { .. })
        ));
        // Naming the base parent with trapezoidal rejects relaxation and accepts tightening.
        let bypass_integ_relaxed = bypass_integ_no_parent.replace(
            "family = \"eatc2\"",
            "parent_budget_id = \"eatc2.tran.voltage.differential\"\nfamily = \"eatc2\"",
        );
        assert!(matches!(
            base.merge_local("bypass-integ-relax.toml", &bypass_integ_relaxed),
            Err(BudgetError::RelaxedLimit {
                field: "rel_tol",
                ..
            })
        ));
        let bypass_integ_tighter = bypass_integ_relaxed.replace("rel_tol = 0.5", "rel_tol = 1e-4");
        assert!(
            base.merge_local("bypass-integ-tight.toml", &bypass_integ_tighter)
                .is_ok()
        );

        // Borrowing a looser observable's parent in the same group is rejected.
        let borrow_looser_parent = r#"
schema_version = 1
[[budgets]]
id = "eatc5.iso.borrow"
parent_budget_id = "eatc5.linear.wide_decade.differential"
family = "eatc5"
method = "op"
observable = "isomorphism_voltage"
range = "iso_alt"
profile = "differential"
kind = "scalar"
unit = "V"
abs_tol = 1e-12
rel_tol = 1e-7
max_reference_abs_err = 1e-15
max_reference_rel_err = 1e-15
derivation = "Attempt to borrow looser parent observable."
"#;
        assert!(matches!(
            base.merge_local("borrow-parent.toml", borrow_looser_parent),
            Err(BudgetError::MetadataMismatch {
                field: "observable",
                ..
            })
        ));

        // Overriding an existing id while changing range or observable is rejected.
        let reclass_range = tighter.replace("linear_nominal", "linear_other");
        assert!(matches!(
            base.merge_local("reclass-range.toml", &reclass_range),
            Err(BudgetError::MetadataMismatch { field: "range", .. })
        ));
        let reclass_obs = tighter.replace(
            "observable = \"voltage\"",
            "observable = \"isomorphism_voltage\"",
        );
        assert!(matches!(
            base.merge_local("reclass-obs.toml", &reclass_obs),
            Err(BudgetError::MetadataMismatch {
                field: "observable",
                ..
            })
        ));

        // Child referencing parent via parent_budget_id cannot relax AC or refinement limits.
        let relaxed_ac = r#"
schema_version = 1
[[budgets]]
id = "eatc3.ac.child"
parent_budget_id = "eatc3.ac.complex.differential"
family = "eatc3"
method = "ac"
observable = "transfer_complex"
range = "rc_notch"
profile = "differential"
kind = "complex_ac"
unit = "1"
complex_abs_tol = 1e-9
complex_rel_tol = 1e-5
mag_db_tol = 2e-3
phase_deg_tol = 1e-2
null_magnitude_floor = 1e-6
null_complex_abs_tol = 1e-7
max_reference_abs_err = 1e-15
max_reference_rel_err = 1e-14
derivation = "Attempt to relax parent AC dB tol."
"#;
        assert!(matches!(
            base.merge_local("local-ac.toml", relaxed_ac),
            Err(BudgetError::RelaxedLimit {
                field: "mag_db_tol",
                ..
            })
        ));

        // Parent/child metadata mismatch is rejected.
        let parent_meta_mismatch = relaxed_ac
            .replace("mag_db_tol = 2e-3", "mag_db_tol = 1e-3")
            .replace("profile = \"differential\"", "profile = \"interactive\"");
        assert!(matches!(
            base.merge_local("local-ac-meta.toml", &parent_meta_mismatch),
            Err(BudgetError::MetadataMismatch {
                field: "profile",
                ..
            })
        ));

        let relaxed_ref = r#"
schema_version = 1
[[budgets]]
id = "eatc6.ref.child"
parent_budget_id = "eatc6.refinement.smooth_tran.differential"
family = "eatc6"
method = "refinement"
observable = "voltage_refinement"
range = "stiff_tran_h_to_h16"
profile = "differential"
integration_method = "trapezoidal"
kind = "refinement"
unit = "V"
levels = 5
base_max_step_s = 1e-4
halving_ratio = 2.0
level_reltols = [1e-4, 2.5e-5, 6.25e-6, 1.5625e-6, 1e-6]
error_norm = "l_inf"
floor = 1e-7
min_reduction_factor = 8.0
final_abs_tol = 1e-5
final_rel_tol = 5e-5
max_reference_abs_err = 1e-10
max_reference_rel_err = 1e-12
derivation = "Attempt to relax refinement reduction factor."
"#;
        assert!(matches!(
            base.merge_local("local-ref.toml", relaxed_ref),
            Err(BudgetError::RelaxedLimit {
                field: "min_reduction_factor",
                ..
            })
        ));

        // R1: local override or child cannot raise max_reference_abs_err or max_reference_rel_err.
        let r1_override_abs = tighter
            .replace("abs_tol = 1e-13", "abs_tol = 1e-12")
            .replace("rel_tol = 5e-8", "rel_tol = 1e-7")
            .replace(
                "max_reference_abs_err = 1e-15",
                "max_reference_abs_err = 9e-13",
            );
        assert!(matches!(
            base.merge_local("r1-override-abs.toml", &r1_override_abs),
            Err(BudgetError::RelaxedLimit {
                field: "max_reference_abs_err",
                ..
            })
        ));
        let r1_override_rel = tighter
            .replace("abs_tol = 1e-13", "abs_tol = 1e-12")
            .replace("rel_tol = 5e-8", "rel_tol = 1e-7")
            .replace(
                "max_reference_rel_err = 1e-15",
                "max_reference_rel_err = 9e-8",
            );
        assert!(matches!(
            base.merge_local("r1-override-rel.toml", &r1_override_rel),
            Err(BudgetError::RelaxedLimit {
                field: "max_reference_rel_err",
                ..
            })
        ));
        let r1_child_abs = r1_override_abs
            .replace(
                "id = \"eatc1.op.voltage.differential\"",
                "id = \"eatc1.op.voltage.child\"\nparent_budget_id = \"eatc1.op.voltage.differential\"",
            )
            .replace("linear_nominal", "linear_child");
        assert!(matches!(
            base.merge_local("r1-child-abs.toml", &r1_child_abs),
            Err(BudgetError::RelaxedLimit {
                field: "max_reference_abs_err",
                ..
            })
        ));

        // R2: local override or child cannot change refinement error_norm from l_inf to l2.
        let r2_child_norm = relaxed_ref
            .replace("min_reduction_factor = 8.0", "min_reduction_factor = 16.0")
            .replace("error_norm = \"l_inf\"", "error_norm = \"l2\"");
        assert!(matches!(
            base.merge_local("r2-child-norm.toml", &r2_child_norm),
            Err(BudgetError::MetadataMismatch {
                field: "error_norm",
                ..
            })
        ));
        let r2_override_norm = r2_child_norm
            .replace("id = \"eatc6.ref.child\"\n", "")
            .replace(
                "parent_budget_id = \"eatc6.refinement.smooth_tran.differential\"",
                "id = \"eatc6.refinement.smooth_tran.differential\"",
            )
            .replace("stiff_tran_h_to_h16", "smooth_tran_h_to_h16");
        assert!(matches!(
            base.merge_local("r2-override-norm.toml", &r2_override_norm),
            Err(BudgetError::MetadataMismatch {
                field: "error_norm",
                ..
            })
        ));

        let dup_local = format!("{tighter}\n{}", tighter.replace("schema_version = 1\n", ""));
        assert!(matches!(
            base.merge_local("dup.toml", &dup_local),
            Err(BudgetError::DuplicateId(_))
        ));

        let reclassified_profile =
            tighter.replace("profile = \"differential\"", "profile = \"interactive\"");
        assert!(matches!(
            base.merge_local("reclass.toml", &reclassified_profile),
            Err(BudgetError::MetadataMismatch {
                field: "profile",
                ..
            })
        ));
    }

    #[test]
    fn budget_parser_rejects_missing_or_prefixed_units_bad_bounds_and_duplicates() {
        let header = r#"
schema_version = 1
[sb7]
sk4_rel_tol = 1e-7
sk4_abs_tol = 1e-12
sk5_rel_tol = 1e-4
sk5_abs_tol = 1e-6
ac_mag_db_tol = 0.05
ac_phase_deg_tol = 0.5
wien_freq_rel_tol = 5e-3
wien_vpp_rel_tol = 1e-2
"#;
        let missing_unit = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"x\"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &missing_unit),
            Err(BudgetError::MissingUnit { .. })
        ));

        // Unknown observable (e.g., renamed "node_voltage") is rejected at parse time (B1).
        let unknown_obs = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"node_voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"x\"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &unknown_obs),
            Err(BudgetError::Parse { .. })
        ));

        // Observable/unit, observable/kind, and observable/method mismatches are rejected.
        let obs_unit_mismatch = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"A\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"x\"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &obs_unit_mismatch),
            Err(BudgetError::UnitMismatch { .. })
        ));
        let obs_kind_mismatch = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"residual\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"x\"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &obs_kind_mismatch),
            Err(BudgetError::KindMismatch { .. })
        ));
        let obs_method_mismatch = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"tran\"\nobservable=\"voltage_refinement\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"x\"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &obs_method_mismatch),
            Err(BudgetError::InvalidBound {
                field: "observable",
                ..
            })
        ));

        for bad_unit in ["", "mV", "uF", "kohm", "mA", "ms", "kHz", "volts"] {
            let doc = format!(
                "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"{bad_unit}\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"x\"\n"
            );
            assert!(
                matches!(
                    BudgetRegistry::from_toml_str("t", &doc),
                    Err(BudgetError::InvalidUnit { .. })
                ),
                "expected InvalidUnit for {bad_unit:?}"
            );
        }

        let missing_bound = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"x\"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &missing_bound),
            Err(BudgetError::MissingBound {
                field: "rel_tol",
                ..
            })
        ));

        let neg_bound = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=-1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"x\"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &neg_bound),
            Err(BudgetError::InvalidBound { .. })
        ));

        let ref_too_large = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=1e-12\nmax_reference_rel_err=0.0\nderivation=\"x\"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &ref_too_large),
            Err(BudgetError::ReferenceExceedsTolerance { .. })
        ));

        let empty_deriv = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"   \"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &empty_deriv),
            Err(BudgetError::EmptyDerivation { .. })
        ));

        let dup_id = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"a\"\n[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r2\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"b\"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &dup_id),
            Err(BudgetError::DuplicateId(_))
        ));

        let dup_slice = format!(
            "{header}[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"a\"\n[[budgets]]\nid=\"b2\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"b\"\n"
        );
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &dup_slice),
            Err(BudgetError::DuplicateSlice(_))
        ));

        let bad_sb7 = header.replace("sk4_rel_tol = 1e-7", "sk4_rel_tol = 1e-6")
            + "[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"a\"\n";
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", &bad_sb7),
            Err(BudgetError::Sb7Mismatch { .. })
        ));

        let missing_sb7 = "schema_version = 1\n[[budgets]]\nid=\"b1\"\nfamily=\"eatc1\"\nmethod=\"op\"\nobservable=\"voltage\"\nrange=\"r\"\nprofile=\"differential\"\nkind=\"scalar\"\nunit=\"V\"\nabs_tol=1e-12\nrel_tol=1e-7\nmax_reference_abs_err=0.0\nmax_reference_rel_err=0.0\nderivation=\"a\"\n";
        assert!(matches!(
            BudgetRegistry::from_toml_str("t", missing_sb7),
            Err(BudgetError::MissingSb7Section)
        ));
    }

    #[test]
    fn scalar_complex_verdict_tier_b_and_stubs_hold_invariants() {
        // Zero-allowance exact comparison.
        let exact = ScalarTolerance {
            unit: SiUnit::Volt,
            abs_tol: 0.0,
            rel_tol: 0.0,
        };
        assert!(exact.evaluate_point(0.0, 4.0, 4.0).passed);
        assert!(!exact.evaluate_point(0.0, 4.0 + 1e-15, 4.0).passed);

        // Averages never override one failed point; empty and NaN fail, and JSON round-trips losslessly.
        let tol = ScalarTolerance {
            unit: SiUnit::Volt,
            abs_tol: 1e-3,
            rel_tol: 0.0,
        };
        let mut pts: Vec<(f64, f64, f64)> = (0..99).map(|i| (i as f64, 1.0, 1.0)).collect();
        pts.push((99.0, 1.005, 1.0));
        let summary = tol.evaluate_series(&pts);
        assert!(!summary.passed);
        assert_eq!(summary.failed_count, 1);
        assert!(summary.rms_error.to_f64() < 1e-3);
        assert_eq!(summary.worst_point_index, Some(99));
        assert!(!tol.evaluate_series(&[]).passed);
        let nan_summary = tol.evaluate_series(&[(0.0, f64::NAN, 1.0)]);
        assert!(!nan_summary.passed);
        let exact_fail_summary = exact.evaluate_series(&[(0.0, 4.1, 4.0)]);
        assert!(!exact_fail_summary.passed);
        for s in [&nan_summary, &exact_fail_summary] {
            let json = serde_json::to_string(s).expect("serialize failing ErrorSummary");
            let rt: ErrorSummary =
                serde_json::from_str(&json).expect("deserialize failing ErrorSummary");
            assert!(!rt.passed);
        }

        // Wrapped phase across +-180 deg and null-region fallback.
        assert!((wrapped_phase_diff_deg(179.5, -179.5) + 1.0).abs() < 1e-12);
        let ac_tol = ComplexAcTolerance {
            unit: SiUnit::Dimensionless,
            complex_abs_tol: 1e-9,
            complex_rel_tol: 1e-5,
            mag_db_tol: 1e-3,
            phase_deg_tol: 1e-2,
            null_magnitude_floor: 1e-6,
            null_complex_abs_tol: 1e-7,
        };
        let rc_fc = Complex64::new(0.5, -0.5);
        assert!(ac_tol.evaluate_point(159.15, rc_fc, rc_fc).passed);
        let null_res = ac_tol.evaluate_point(
            1000.0,
            Complex64::new(-5e-8, 0.0),
            Complex64::new(2e-8, 0.0),
        );
        assert!(null_res.in_null_region && null_res.passed);
        let null_fail =
            ac_tol.evaluate_point(1000.0, Complex64::new(2e-7, 0.0), Complex64::new(0.0, 0.0));
        assert!(null_fail.in_null_region && !null_fail.passed);
        let ac_nan = ac_tol.evaluate_point(100.0, Complex64::new(f64::NAN, 0.0), rc_fc);
        assert!(!ac_nan.passed);
        let ac_json = serde_json::to_string(&ac_nan).unwrap();
        let ac_rt: ComplexPointError = serde_json::from_str(&ac_json).unwrap();
        assert!(!ac_rt.passed && ac_rt.complex_error == MetricNumber::PosInfinity);

        // TraceSet rejects duplicates, missing signals, extra signals, unit mismatch, truncation,
        // NaN windows, non-finite canonical_digest, and map-key mismatches.
        let mut traces = TraceSet::new();
        let good_trace = AccuracyTrace::Real(RealTrace {
            signal_id: "vout".to_owned(),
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
                    value: 3.16,
                },
            ],
        });
        traces.insert(good_trace.clone()).expect("insert vout");
        assert!(matches!(
            traces.insert(good_trace.clone()),
            Err(TraceError::DuplicateSignal(_))
        ));
        assert!(
            traces
                .validate_against_expected(&[("vout", SiUnit::Volt)])
                .is_ok()
        );
        assert!(matches!(
            traces.validate_against_expected(&[("vout", SiUnit::Ampere)]),
            Err(TraceError::UnitMismatch { .. })
        ));
        assert!(matches!(
            traces.validate_against_expected(&[("vout", SiUnit::Volt), ("i1", SiUnit::Ampere)]),
            Err(TraceError::MissingSignal(_))
        ));
        assert!(matches!(
            traces.validate_against_expected(&[]),
            Err(TraceError::UnexpectedSignal(_))
        ));
        assert!(matches!(
            good_trace.validate(Some((0.0, 5e-3))),
            Err(TraceError::TruncatedWindow { .. })
        ));
        assert!(matches!(
            good_trace.validate(Some((f64::NAN, 5e-3))),
            Err(TraceError::InvalidExpectedWindow { .. })
        ));
        let mut bad_val_traces = TraceSet::new();
        bad_val_traces
            .insert(AccuracyTrace::Real(RealTrace {
                signal_id: "vout".to_owned(),
                unit: SiUnit::Volt,
                axis: AxisKind::OperatingPoint,
                samples: vec![RealSample {
                    axis: 0.0,
                    value: f64::NAN,
                }],
            }))
            .unwrap();
        assert!(bad_val_traces.canonical_digest().is_err());
        let bad_key_json = r#"{"traces":{"other":{"trace_kind":"real","signal_id":"vout","unit":"V","axis":{"kind":"operating_point"},"samples":[{"axis":0.0,"value":1.0}]}}}"#;
        assert!(serde_json::from_str::<TraceSet>(bad_key_json).is_err());
        let mut neg_zero = TraceSet::new();
        neg_zero
            .insert(AccuracyTrace::Real(RealTrace {
                signal_id: "vout".to_owned(),
                unit: SiUnit::Volt,
                axis: AxisKind::OperatingPoint,
                samples: vec![RealSample {
                    axis: 0.0,
                    value: -0.0,
                }],
            }))
            .unwrap();
        let mut pos_zero = TraceSet::new();
        pos_zero
            .insert(AccuracyTrace::Real(RealTrace {
                signal_id: "vout".to_owned(),
                unit: SiUnit::Volt,
                axis: AxisKind::OperatingPoint,
                samples: vec![RealSample {
                    axis: 0.0,
                    value: 0.0,
                }],
            }))
            .unwrap();
        assert_eq!(
            neg_zero.canonical_digest().unwrap(),
            pos_zero.canonical_digest().unwrap()
        );

        // EAD1 five-claim completeness and EAD5 Failed overrides Incomplete.
        let digest = sha256_domain_bytes("test", b"ok");
        let make_claim = |claim, status| ClaimVerdict {
            claim,
            status,
            engine: Some(EngineTarget::RisC),
            profile: Some(SolverProfile::Differential),
            tier: Some(EvidenceTier::A),
            budget_id: None,
            budget_digest: None,
            summary: String::new(),
            error_summary: None,
            gaps: Vec::new(),
        };
        let mut verdict = CaseVerdict {
            case_id: "eatc1".to_owned(),
            case_digest: digest.clone(),
            anchor_digest: None,
            reference_digest: None,
            budget_commit: None,
            budget_digests: BTreeMap::new(),
            claims: vec![
                make_claim(ClaimKind::CircuitIdentity, ClaimStatus::Passed),
                make_claim(ClaimKind::NumericalAccuracy, ClaimStatus::Passed),
                make_claim(ClaimKind::Parity, ClaimStatus::Incomplete),
                make_claim(ClaimKind::Measurement, ClaimStatus::NotApplicable),
            ],
        };
        assert!(matches!(
            verdict.validate(),
            Err(VerdictError::MissingClaim(ClaimKind::ModelFidelity))
        ));
        verdict.claims.push(make_claim(
            ClaimKind::ModelFidelity,
            ClaimStatus::Unverified,
        ));
        assert!(verdict.validate().is_ok());
        let required: BTreeSet<ClaimKind> = [
            ClaimKind::CircuitIdentity,
            ClaimKind::NumericalAccuracy,
            ClaimKind::Parity,
        ]
        .into_iter()
        .collect();
        assert_eq!(verdict.overall_status(&required), ClaimStatus::Incomplete);
        verdict.claims.push(make_claim(
            ClaimKind::NumericalAccuracy,
            ClaimStatus::Failed,
        ));
        assert_eq!(verdict.overall_status(&required), ClaimStatus::Failed);
        let verdict_json = serde_json::to_string(&verdict).expect("verdict serializes");
        let _verdict_rt: CaseVerdict =
            serde_json::from_str(&verdict_json).expect("verdict deserializes");
        let mut inconsistent = make_claim(ClaimKind::NumericalAccuracy, ClaimStatus::Passed);
        inconsistent.error_summary = Some(exact_fail_summary);
        assert!(matches!(
            inconsistent.validate(),
            Err(VerdictError::InconsistentClaimStatus { .. })
        ));

        // EAD6 tier-B evaluator.
        assert_eq!(
            reference::evaluate_tier_b_discrepancy(SiUnit::Volt, 0.02, Some(0.01), 0.05),
            Ok(ClaimStatus::Passed)
        );
        assert_eq!(
            reference::evaluate_tier_b_discrepancy(SiUnit::Volt, 0.07, Some(0.01), 0.05),
            Ok(ClaimStatus::Failed)
        );
        assert_eq!(
            reference::evaluate_tier_b_discrepancy(SiUnit::Volt, 0.045, Some(0.01), 0.05),
            Ok(ClaimStatus::Inconclusive)
        );
        assert_eq!(
            reference::evaluate_tier_b_discrepancy(SiUnit::Volt, 0.0, None, 0.05),
            Err(reference::ReferenceDataError::MissingUncertainty)
        );
        assert!(matches!(
            reference::evaluate_tier_b_discrepancy(SiUnit::Volt, 0.0, Some(0.0), 0.05),
            Err(reference::ReferenceDataError::InvalidUncertainty(0.0))
        ));
        assert!(matches!(
            reference::evaluate_tier_b_discrepancy(SiUnit::Volt, 0.0, Some(f64::NAN), 0.05),
            Err(reference::ReferenceDataError::InvalidUncertainty(_))
        ));

        // SyntheticControl cannot claim tiers A-D.
        let mut prov = ReferenceProvenance {
            tier: EvidenceTier::B,
            origin: ReferenceOrigin::SyntheticControl,
            derivation: "synthetic".to_owned(),
            citation: Some("internal".to_owned()),
            source_digest: None,
            model_revision: None,
            precision: PrecisionBound {
                unit: SiUnit::Volt,
                abs_bound: 0.0,
                rel_bound: 0.0,
                justification: "exact synthetic".to_owned(),
            },
            independent_of_production: true,
        };
        assert!(prov.validate().is_err());
        prov.tier = EvidenceTier::E;
        assert!(prov.validate().is_ok());

        // All 11 placeholder stubs compile and return NotImplemented without panicking.
        let dummy_case = AccuracyCase {
            schema_version: CASE_SCHEMA_VERSION,
            id: "dummy".to_owned(),
            family: CaseFamily::Eatc1,
            title: "Dummy".to_owned(),
            source_derivation: "hand".to_owned(),
            temperature_c: 27.0,
            profiles: vec![SolverProfile::Differential],
            applicable_claims: [ClaimKind::CircuitIdentity].into_iter().collect(),
            budget_bindings: vec![BudgetBinding {
                probe_id: None,
                method: AnalysisMethod::Op,
                profile: SolverProfile::Differential,
                integration_method: None,
                budget_id: "eatc1.op.voltage.differential".to_owned(),
            }],
            nets: vec![NetDecl {
                id: "gnd".to_owned(),
                is_ground: true,
            }],
            parts: Vec::new(),
            initial_conditions: Vec::new(),
            analysis: CaseAnalysis::Op,
            probes: Vec::new(),
            expected_outcome: ExpectedOutcome::Converged,
        };
        let req = runner::RunRequest {
            case: dummy_case.clone(),
            engines: vec![EngineTarget::RisC],
            profiles: vec![SolverProfile::Differential],
            budget_digest: digest.clone(),
        };
        let cfg = runner::RunConfig {
            require_ngspice: false,
            fail_on_stale_budget: true,
        };
        assert_eq!(
            runner::run_case_stub(&req, &cfg),
            Err(runner::RunnerError::NotImplemented)
        );
        let rep = report::AccuracyReport {
            mode: report::CampaignMode::Quick,
            budget_commit: None,
            budget_digests: BTreeMap::new(),
            overall_status: ClaimStatus::Incomplete,
            counts_by_family: BTreeMap::new(),
            verdicts: Vec::new(),
        };
        assert_eq!(
            report::write_report_json_stub(&rep, Path::new("out.json")),
            Err(report::ReportError::NotImplemented)
        );
        let bundle = replay::ReplayBundle {
            case: dummy_case.clone(),
            anchor: None,
            reference_traces: TraceSet::new(),
            budget_digest: digest.clone(),
            budget_commit: None,
        };
        assert_eq!(
            replay::replay_bundle_stub(&bundle),
            Err(replay::ReplayError::NotImplemented)
        );
        assert_eq!(
            linear::solve_linear_exact_stub(&dummy_case, &prov),
            Err(linear::LinearReferenceError::NotImplemented)
        );
        assert_eq!(
            dynamic::evaluate_dynamic_reference_stub(&dummy_case),
            Err(dynamic::DynamicReferenceError::NotImplemented)
        );
        assert_eq!(
            conservation::check_conservation_stub(
                &TraceSet::new(),
                conservation::ConservationLaw::Kcl
            ),
            Err(conservation::ConservationError::NotImplemented)
        );
        let frozen = FrozenCaseBundle {
            case_digest: digest.clone(),
            anchor_digest: digest.clone(),
            reference_digest: digest,
            budget_digests: BTreeMap::new(),
        };
        let fault = mutations::FaultSpec {
            fault_id: "f1".to_owned(),
            case_id: "dummy".to_owned(),
            boundary: mutations::MutationBoundary::DocumentCommand,
            description: "swap".to_owned(),
            expected_first_claim: ClaimKind::CircuitIdentity,
        };
        assert_eq!(
            mutations::run_fault_control_stub(&fault, &frozen),
            Err(mutations::MutationError::NotImplemented)
        );
        let gen_cfg = generate::GeneratorConfig {
            generator_version: 1,
            seed: 42,
            shard_index: 0,
            shard_count: 1,
            case_count: 1,
        };
        assert_eq!(
            generate::generate_cases_stub(&gen_cfg),
            Err(generate::GenerateError::NotImplemented)
        );
        assert_eq!(
            transform::apply_transform_stub(&dummy_case, transform::EquivalenceKind::Rename),
            Err(transform::TransformError::NotImplemented)
        );
        let ref_budget = RefinementBudget {
            unit: SiUnit::Volt,
            method: TranIntegrationMethod::Trapezoidal,
            levels: 5,
            base_max_step_s: 1e-4,
            halving_ratio: 2.0,
            level_reltols: vec![1e-4, 2.5e-5, 6.25e-6, 1.5625e-6, 1e-6],
            error_norm: RefinementNorm::LInf,
            floor: 1e-7,
            min_reduction_factor: 16.0,
            final_abs_tol: 1e-5,
            final_rel_tol: 5e-5,
        };
        assert_eq!(
            refine::run_refinement_study_stub(
                &ref_budget,
                EngineTarget::RisC,
                SolverProfile::Differential
            ),
            Err(refine::RefineError::NotImplemented)
        );
        assert_eq!(
            reference::load_reference_dataset_stub(Path::new("fixtures/reference")),
            Err(reference::ReferenceDataError::NotImplemented)
        );
    }

    proptest! {
        #[test]
        fn scalar_tolerance_monotonicity_matches_eak1(
            r in -1e6f64..1e6f64,
            delta in -1e2f64..1e2f64,
            abs_tol in 0.0f64..1e2f64,
            rel_tol in 0.0f64..1.0f64,
        ) {
            let tol = ScalarTolerance {
                unit: SiUnit::Volt,
                abs_tol,
                rel_tol,
            };
            let actual = r + delta;
            let pt = tol.evaluate_point(0.0, actual, r);
            let expected = if tol.is_exact() {
                actual == r
            } else {
                (actual - r).abs() <= abs_tol + rel_tol * r.abs()
            };
            prop_assert_eq!(pt.passed, expected);
        }

        #[test]
        fn wrapped_phase_diff_stays_in_half_open_circle(
            a in -1e4f64..1e4f64,
            b in -1e4f64..1e4f64,
        ) {
            let diff = wrapped_phase_diff_deg(a, b);
            prop_assert!(diff > -180.0 && diff <= 180.0);
        }
    }
}
