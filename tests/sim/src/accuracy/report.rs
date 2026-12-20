//! Machine-readable accuracy campaign report boundary (placeholder owned by `EA0.3`, `EAD5`).

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::accuracy::{CaseVerdict, ClaimStatus, ContentDigest};

/// Campaign mode named in `EAD5`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CampaignMode {
    Quick,
    Full,
    Nightly,
    Stress,
    Mutations,
    Release,
    Replay,
}

/// Planned versus executed counts for one reporting slice (`EAD5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedVsExecuted {
    pub planned: u64,
    pub executed: u64,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
}

/// Top-level machine-readable accuracy report emitted by `EA0.3`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccuracyReport {
    pub mode: CampaignMode,
    pub budget_commit: Option<String>,
    pub budget_digests: BTreeMap<String, ContentDigest>,
    pub overall_status: ClaimStatus,
    pub counts_by_family: BTreeMap<String, PlannedVsExecuted>,
    pub verdicts: Vec<CaseVerdict>,
}

/// Error returned when writing or validating an [`AccuracyReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportError {
    NotImplemented,
    Io(String),
}

impl fmt::Display for ReportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => {
                f.write_str("accuracy report writer is not implemented yet (owned by EA0.3)")
            }
            Self::Io(reason) => write!(f, "accuracy report I/O error: {reason}"),
        }
    }
}

impl std::error::Error for ReportError {}

/// Placeholder entry point returning [`ReportError::NotImplemented`] until `EA0.3`.
pub fn write_report_json_stub(_report: &AccuracyReport, _path: &Path) -> Result<(), ReportError> {
    Err(ReportError::NotImplemented)
}
