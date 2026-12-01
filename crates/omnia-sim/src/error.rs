//! Structured simulation diagnostics (SD13).

use std::fmt;

use omnia_doc::PartId;

use crate::ErcDiagnostic;

/// Schematic attribution for a solver node. Include every mapped net name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimNodeDiagnostic {
    pub nets: Vec<String>,
    pub parts: Vec<PartId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimPhase {
    OperatingPoint,
    Dc,
    Ac,
    Transient,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SimError {
    ErcFailed(Vec<ErcDiagnostic>),
    SingularMatrix {
        nodes: Vec<SimNodeDiagnostic>,
    },
    NoConvergence {
        phase: SimPhase,
        step_t: Option<f64>,
        nodes: Vec<SimNodeDiagnostic>,
    },
    TimestepTooSmall {
        t: f64,
    },
    WorkerCrashed,
    Cancelled,
    ResultCapReached,
    EngineUnavailable,
    MissingSignal {
        name: String,
    },
    InvalidRequest(&'static str),
}

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ErcFailed(_) => f.write_str("Resolve the electrical rule errors before running"),
            Self::SingularMatrix { .. } => {
                f.write_str("Singular matrix. Check for floating nets and add a DC path to ground")
            }
            Self::NoConvergence { phase, .. } => write!(
                f,
                "{phase:?} failed to converge. Check the circuit bias and model parameters"
            ),
            Self::TimestepTooSmall { t } => write!(
                f,
                "Time step too small at {t} s. Check for abrupt transitions"
            ),
            Self::WorkerCrashed => f.write_str("Simulation worker crashed"),
            Self::Cancelled => f.write_str("Simulation cancelled"),
            Self::ResultCapReached => f.write_str("Simulation result storage limit reached"),
            Self::EngineUnavailable => f.write_str("Simulation engine unavailable"),
            Self::MissingSignal { name } => write!(f, "Signal {name:?} is missing from the result"),
            Self::InvalidRequest(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for SimError {}
