//! Five-level refinement ladder and stress boundary (placeholder owned by `EA4.1`, `EAINV4`, `EATC6`).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::accuracy::{EngineTarget, RefinementBudget, SolverProfile, TranIntegrationMethod};

/// Outcome of one step size level in the `EAINV4` refinement ladder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefinementStepResult {
    pub level: u32,
    pub max_step_s: f64,
    pub achieved_internal_steps: Option<u64>,
    pub output_samples: u64,
    pub error: f64,
}

/// Complete outcome of one `EAINV4` refinement study.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefinementStudyResult {
    pub case_id: String,
    pub engine: EngineTarget,
    pub profile: SolverProfile,
    pub method: TranIntegrationMethod,
    pub steps: Vec<RefinementStepResult>,
    pub reduction_ratio: Option<f64>,
    pub complete: bool,
    pub passed: bool,
}

/// Error returned by the refinement ladder runner (`EA4.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefineError {
    NotImplemented,
    IncompleteLadder(String),
}

impl fmt::Display for RefineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => {
                f.write_str("refinement ladder runner is not implemented yet (owned by EA4.1)")
            }
            Self::IncompleteLadder(reason) => write!(f, "incomplete refinement ladder: {reason}"),
        }
    }
}

impl std::error::Error for RefineError {}

/// Placeholder entry point returning [`RefineError::NotImplemented`] until `EA4.1`.
pub fn run_refinement_study_stub(
    _budget: &RefinementBudget,
    _engine: EngineTarget,
    _profile: SolverProfile,
) -> Result<RefinementStudyResult, RefineError> {
    Err(RefineError::NotImplemented)
}
