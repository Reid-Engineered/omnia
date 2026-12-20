//! Deterministic failure replay bundle boundary (placeholder owned by `EA0.3`, `EAD4`).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::accuracy::{AccuracyCase, CaseVerdict, ContentDigest, ReviewedAnchor, TraceSet};

/// Self-contained replay bundle retained for failed or curated accuracy cases (`EAD4`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayBundle {
    pub case: AccuracyCase,
    pub anchor: Option<ReviewedAnchor>,
    pub reference_traces: TraceSet,
    pub budget_digest: ContentDigest,
    pub budget_commit: Option<String>,
}

/// Error returned by the replay harness (`EA0.3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayError {
    NotImplemented,
    DigestMismatch(String),
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => {
                f.write_str("accuracy replay harness is not implemented yet (owned by EA0.3)")
            }
            Self::DigestMismatch(reason) => write!(f, "replay digest mismatch: {reason}"),
        }
    }
}

impl std::error::Error for ReplayError {}

/// Placeholder entry point returning [`ReplayError::NotImplemented`] until `EA0.3`.
pub fn replay_bundle_stub(_bundle: &ReplayBundle) -> Result<CaseVerdict, ReplayError> {
    Err(ReplayError::NotImplemented)
}
