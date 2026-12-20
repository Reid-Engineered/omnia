//! Analytic AC and transient reference boundary (placeholder owned by `EA1.2`, `EAD3`, `EATC2`–`3`).

use std::fmt;

use crate::accuracy::{AccuracyCase, PrecisionBound, ReferenceProvenance, TraceSet};

/// Independently evaluated analytic dynamic reference output and precision bound.
#[derive(Debug, Clone, PartialEq)]
pub struct DynamicReferenceOutput {
    pub traces: TraceSet,
    pub precision: PrecisionBound,
    pub provenance: ReferenceProvenance,
}

/// Error returned by the analytic dynamic reference evaluator (`EA1.2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DynamicReferenceError {
    NotImplemented,
    UnsupportedTopology(String),
}

impl fmt::Display for DynamicReferenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => f.write_str(
                "analytic dynamic reference evaluator is not implemented yet (owned by EA1.2)",
            ),
            Self::UnsupportedTopology(reason) => {
                write!(f, "unsupported dynamic topology: {reason}")
            }
        }
    }
}

impl std::error::Error for DynamicReferenceError {}

/// Placeholder entry point returning [`DynamicReferenceError::NotImplemented`] until `EA1.2`.
pub fn evaluate_dynamic_reference_stub(
    _case: &AccuracyCase,
) -> Result<DynamicReferenceOutput, DynamicReferenceError> {
    Err(DynamicReferenceError::NotImplemented)
}
