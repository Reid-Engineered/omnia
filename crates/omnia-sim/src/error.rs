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

impl fmt::Display for SimPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OperatingPoint => "Operating point analysis",
            Self::Dc => "DC sweep",
            Self::Ac => "AC sweep",
            Self::Transient => "Transient analysis",
        })
    }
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
            Self::SingularMatrix { nodes } => {
                f.write_str(
                    "Singular matrix. Check for floating nets and add a DC path to ground.",
                )?;
                write_nets(f, nodes)
            }
            Self::NoConvergence { phase, nodes, .. } => {
                write!(
                    f,
                    "{phase} failed to converge. Check the circuit bias and model parameters."
                )?;
                write_nets(f, nodes)
            }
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

fn write_nets(f: &mut fmt::Formatter<'_>, nodes: &[SimNodeDiagnostic]) -> fmt::Result {
    let mut nets = nodes.iter().flat_map(|node| &node.nets);
    if let Some(first) = nets.next() {
        write!(f, " Affected nets: {first}")?;
        for net in nets {
            write!(f, ", {net}")?;
        }
        f.write_str(".")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sd13_displays_all_attributed_nets_and_readable_phase() {
        let nodes = vec![SimNodeDiagnostic {
            nets: vec!["input".into(), "feedback".into()],
            parts: vec![],
        }];
        let singular = SimError::SingularMatrix {
            nodes: nodes.clone(),
        };
        assert!(
            singular
                .to_string()
                .contains("Affected nets: input, feedback.")
        );
        let convergence = SimError::NoConvergence {
            phase: SimPhase::OperatingPoint,
            step_t: None,
            nodes,
        };
        let message = convergence.to_string();
        assert!(message.starts_with("Operating point analysis failed to converge."));
        assert!(message.contains("Affected nets: input, feedback."));
    }
}
