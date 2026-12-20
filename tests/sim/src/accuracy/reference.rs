//! Published reference dataset loader boundary (placeholder owned by `EA6.2`, `EAD6`, `EATC8`).
//!
//! Includes the pure `EAD6` tier-B discrepancy evaluator so unknown/zero uncertainty can never
//! masquerade as zero error.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::accuracy::{ClaimStatus, ContentDigest, EvidenceTier, SiUnit};

/// Metadata describing one approved offline published reference dataset (`EAD6`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedDatasetMetadata {
    pub dataset_id: String,
    pub family: String,
    pub publisher: String,
    pub title: String,
    pub citation_url: String,
    pub revision: String,
    pub tier: EvidenceTier,
    pub source_digest: ContentDigest,
    pub license: String,
    pub attribution: String,
    pub redistribution_basis: String,
    pub derived_file_digest: ContentDigest,
}

/// Error returned when loading reference data or evaluating tier-B discrepancy (`EAD6`).
#[derive(Debug, Clone, PartialEq)]
pub enum ReferenceDataError {
    NotImplemented,
    MissingUncertainty,
    InvalidUncertainty(f64),
    InvalidAllowance(f64),
    InvalidDiscrepancy(f64),
}

impl fmt::Display for ReferenceDataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => {
                f.write_str("published reference dataset loader is not implemented yet (owned by EA6.2)")
            }
            Self::MissingUncertainty => {
                f.write_str("tier-B comparison requires known expanded uncertainty U (cannot treat missing U as zero)")
            }
            Self::InvalidUncertainty(u) => {
                write!(f, "invalid expanded uncertainty U = {u}: must be finite and > 0")
            }
            Self::InvalidAllowance(l) => {
                write!(f, "invalid frozen allowance L = {l}: must be finite and >= 0")
            }
            Self::InvalidDiscrepancy(d) => {
                write!(f, "invalid discrepancy d = {d}: must be finite")
            }
        }
    }
}

impl std::error::Error for ReferenceDataError {}

/// Evaluates the `EAD6` tier-B decision rule for discrepancy `d`, expanded uncertainty `U`, and
/// frozen allowance `L`:
/// - unknown (`None`), non-finite, zero, or negative `U` is rejected (cannot be treated as zero);
/// - `|d| + U <= L` -> [`ClaimStatus::Passed`];
/// - `|d| - U > L` -> [`ClaimStatus::Failed`];
/// - otherwise -> [`ClaimStatus::Inconclusive`].
pub fn evaluate_tier_b_discrepancy(
    _unit: SiUnit,
    discrepancy: f64,
    expanded_uncertainty: Option<f64>,
    allowance: f64,
) -> Result<ClaimStatus, ReferenceDataError> {
    let u = expanded_uncertainty.ok_or(ReferenceDataError::MissingUncertainty)?;
    if !u.is_finite() || u <= 0.0 {
        return Err(ReferenceDataError::InvalidUncertainty(u));
    }
    if !allowance.is_finite() || allowance < 0.0 {
        return Err(ReferenceDataError::InvalidAllowance(allowance));
    }
    if !discrepancy.is_finite() {
        return Err(ReferenceDataError::InvalidDiscrepancy(discrepancy));
    }
    let abs_d = discrepancy.abs();
    if abs_d + u <= allowance {
        Ok(ClaimStatus::Passed)
    } else if abs_d - u > allowance {
        Ok(ClaimStatus::Failed)
    } else {
        Ok(ClaimStatus::Inconclusive)
    }
}

/// Placeholder entry point returning [`ReferenceDataError::NotImplemented`] until `EA6.2`.
pub fn load_reference_dataset_stub(
    _dataset_dir: &Path,
) -> Result<PublishedDatasetMetadata, ReferenceDataError> {
    Err(ReferenceDataError::NotImplemented)
}
