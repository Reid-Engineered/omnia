//! Equivalent circuit transformation boundary (placeholder owned by `EA3.2`, `EATC5`).

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::accuracy::AccuracyCase;

/// Equivalence or isomorphism relation tested in `EATC5`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquivalenceKind {
    Superposition,
    VoltageScaling,
    SeriesParallel,
    Reciprocity,
    Rename,
    Reorder,
    RotatePreserveWiring,
    SaveReload,
    ReverseProbes,
}

/// Checked precondition authorizing an equivalence transformation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformPrecondition {
    pub kind: EquivalenceKind,
    pub satisfied: bool,
    pub reason: String,
}

/// Error returned when an equivalence transformation is unsupported or fails preconditions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransformError {
    NotImplemented,
    PreconditionFailed(String),
}

impl fmt::Display for TransformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => {
                f.write_str("equivalence transformer is not implemented yet (owned by EA3.2)")
            }
            Self::PreconditionFailed(reason) => {
                write!(f, "transform precondition failed: {reason}")
            }
        }
    }
}

impl std::error::Error for TransformError {}

/// Placeholder entry point returning [`TransformError::NotImplemented`] until `EA3.2`.
pub fn apply_transform_stub(
    _case: &AccuracyCase,
    _kind: EquivalenceKind,
) -> Result<(AccuracyCase, TransformPrecondition), TransformError> {
    Err(TransformError::NotImplemented)
}
