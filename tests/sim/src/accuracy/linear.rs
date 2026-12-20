//! Exact rational linear MNA reference boundary (placeholder owned by `EA1.1`, `EAD2`, `EATC1`).

use std::collections::BTreeMap;
use std::fmt;

use num_rational::BigRational;

use crate::accuracy::{AccuracyCase, ReferenceProvenance};

/// Exact rational nodal voltages and branch currents derived without invoking either solver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExactRationalSolution {
    pub node_voltages: BTreeMap<String, BigRational>,
    pub branch_currents: BTreeMap<String, BigRational>,
    pub device_powers: BTreeMap<String, BigRational>,
    pub provenance_note: String,
}

/// Error returned by the exact rational linear solver (`EA1.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinearReferenceError {
    NotImplemented,
    UnsupportedElement(String),
    SingularNetwork,
}

impl fmt::Display for LinearReferenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotImplemented => f.write_str(
                "exact rational linear reference is not implemented yet (owned by EA1.1)",
            ),
            Self::UnsupportedElement(el) => write!(f, "unsupported linear element: {el}"),
            Self::SingularNetwork => f.write_str("linear network is singular"),
        }
    }
}

impl std::error::Error for LinearReferenceError {}

/// Placeholder entry point returning [`LinearReferenceError::NotImplemented`] until `EA1.1`.
pub fn solve_linear_exact_stub(
    _case: &AccuracyCase,
    _provenance: &ReferenceProvenance,
) -> Result<ExactRationalSolution, LinearReferenceError> {
    Err(LinearReferenceError::NotImplemented)
}
