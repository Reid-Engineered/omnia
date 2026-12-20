//! Physical conservation law checker boundary (placeholder owned by `EA2.1`, `EAINV1`, `EAINV2`).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::accuracy::{CoverageGap, SiUnit, TraceSet};

/// Observable physical law checked by `EA2.1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConservationLaw {
    Kcl,
    Kvl,
    PowerBalance,
    EnergyBalance,
    Passivity,
    Continuity,
}

/// Worst residual and location reported for one [`ConservationLaw`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResidualReport {
    pub law: ConservationLaw,
    pub unit: SiUnit,
    pub max_abs_residual: f64,
    pub location: String,
    pub passed: bool,
    pub gaps: Vec<CoverageGap>,
}

/// Error returned by the conservation checker (`EA2.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConservationError {
    NotImplemented,
    MissingObservable(String),
}

impl fmt::Display for ConservationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => {
                f.write_str("conservation law checker is not implemented yet (owned by EA2.1)")
            }
            Self::MissingObservable(name) => write!(f, "missing observable term: {name}"),
        }
    }
}

impl std::error::Error for ConservationError {}

/// Placeholder entry point returning [`ConservationError::NotImplemented`] until `EA2.1`.
pub fn check_conservation_stub(
    _traces: &TraceSet,
    _law: ConservationLaw,
) -> Result<ResidualReport, ConservationError> {
    Err(ConservationError::NotImplemented)
}
