//! Accuracy case execution harness boundary (placeholder owned by `EA0.3`, `EAD2`, `EAD5`).

use std::fmt;

use crate::accuracy::{AccuracyCase, CaseVerdict, ContentDigest, EngineTarget, SolverProfile};

/// Request to execute one [`AccuracyCase`] across selected engines and solver profiles.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRequest {
    pub case: AccuracyCase,
    pub engines: Vec<EngineTarget>,
    pub profiles: Vec<SolverProfile>,
    pub budget_digest: ContentDigest,
}

/// Execution environment configuration for the accuracy runner (`EA0.3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunConfig {
    pub require_ngspice: bool,
    pub fail_on_stale_budget: bool,
}

/// Error returned by the accuracy runner (`EA0.3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunnerError {
    NotImplemented,
    InvalidConfig(String),
}

impl fmt::Display for RunnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => {
                f.write_str("accuracy runner is not implemented yet (owned by EA0.3)")
            }
            Self::InvalidConfig(reason) => write!(f, "invalid runner config: {reason}"),
        }
    }
}

impl std::error::Error for RunnerError {}

/// Trait implemented by `EA0.3` to build documents via public commands and dispatch both engines.
pub trait CaseRunner {
    fn run_case(
        &self,
        request: &RunRequest,
        config: &RunConfig,
    ) -> Result<CaseVerdict, RunnerError>;
}

/// Placeholder entry point returning [`RunnerError::NotImplemented`] until `EA0.3`.
pub fn run_case_stub(
    _request: &RunRequest,
    _config: &RunConfig,
) -> Result<CaseVerdict, RunnerError> {
    Err(RunnerError::NotImplemented)
}
