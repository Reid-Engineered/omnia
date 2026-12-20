//! Isolated fault injection and sensitivity control boundary (placeholder owned by `EA2.2`/`EA7.1`, `EAD4`).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::accuracy::{ClaimKind, FrozenCaseBundle};

/// Named pipeline boundary where a mutation fault is injected (`EAD4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationBoundary {
    DocumentCommand,
    PartDefault,
    PrefixParser,
    Lowering,
    EngineInput,
    OutputProcessing,
}

/// Specification of one isolated fault control (`EAD4`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaultSpec {
    pub fault_id: String,
    pub case_id: String,
    pub boundary: MutationBoundary,
    pub description: String,
    pub expected_first_claim: ClaimKind,
}

/// Recorded result of running one clean control paired with one isolated fault (`EAD4`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MutationOutcome {
    pub fault_id: String,
    pub control_passed: bool,
    pub activated: bool,
    pub detected_by_expected_claim: bool,
    pub first_failure_detail: Option<String>,
}

/// Error returned by the mutation harness (`EA2.2`/`EA7.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationError {
    NotImplemented,
    BundleMutated(String),
}

impl fmt::Display for MutationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => f.write_str(
                "fault-control mutation harness is not implemented yet (owned by EA2.2/EA7.1)",
            ),
            Self::BundleMutated(reason) => write!(f, "frozen bundle mutated: {reason}"),
        }
    }
}

impl std::error::Error for MutationError {}

/// Placeholder entry point returning [`MutationError::NotImplemented`] until `EA2.2`/`EA7.1`.
pub fn run_fault_control_stub(
    _spec: &FaultSpec,
    _frozen: &FrozenCaseBundle,
) -> Result<MutationOutcome, MutationError> {
    Err(MutationError::NotImplemented)
}
