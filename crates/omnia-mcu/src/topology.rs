//! Digital topology preflight validation contract (`MC1.2`, `MCD1`, `MCD4`, `MCTC5`).
//!
//! `MC1.0` defines only the diagnostic types, trait boundary and a stub entry point that returns
//! [`TopologyError::NotImplemented`]. `MC1.2` owns the full validator and tests.

use std::fmt;

use omnia_circuit::{Bindings, CircuitKey, Stale};
use omnia_doc::{Doc, PartId};

use crate::types::{DigitalTopology, McuProfileRef, PhysicalPin};

/// Classification of digital preflight blockers (`MCD1`, `MCD4`, `MCTC5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TopologyIssueKind {
    MissingMcu,
    MultipleMcus,
    UnrecognizedProfile,
    MismatchedDefinitionHash,
    StaleBindings,
    MissingPower,
    MissingGround,
    MismatchedPowerRail,
    ReservedPinConnected,
    ArefConnected,
    UnsupportedConnectedPart,
    UnboundPin,
    DuplicatePin,
}

/// Actionable blocker returned by digital preflight validation (`MCD4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyDiagnostic {
    pub kind: TopologyIssueKind,
    pub instance: Option<PartId>,
    pub pin: Option<PhysicalPin>,
    pub net: Option<CircuitKey>,
    pub message: String,
    pub remedy: String,
}

/// Errors returned by digital topology validation (`MC1.2`, `MCD4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopologyError {
    /// Provided circuit bindings do not match the document's `(lineage, revision)`.
    StaleBindings(Stale),
    /// One or more digital connectivity blockers were found.
    Invalid {
        diagnostics: Vec<TopologyDiagnostic>,
    },
    /// Stub placeholder until `MC1.2` implements topology preflight validation.
    NotImplemented,
}

impl fmt::Display for TopologyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleBindings(stale) => fmt::Display::fmt(stale, f),
            Self::Invalid { diagnostics } => {
                write!(
                    f,
                    "digital topology invalid ({} blocker(s))",
                    diagnostics.len()
                )
            }
            Self::NotImplemented => f.write_str(
                "digital topology validator is not implemented yet (scheduled in MC1.2)",
            ),
        }
    }
}

impl std::error::Error for TopologyError {}

/// Contract trait implemented by the `MC1.2` digital topology validator.
pub trait TopologyValidator {
    /// Validates the MCU instance, power/ground rails and connected parts against `doc`,
    /// `bindings` and the reviewed `accepted_profiles`.
    fn validate(
        &self,
        doc: &Doc,
        bindings: Bindings<'_>,
        accepted_profiles: &[McuProfileRef],
    ) -> Result<DigitalTopology, TopologyError>;
}

/// Validates a schematic snapshot for digital MCU preview execution.
///
/// Stub in `MC1.0`: rejects stale bindings immediately and otherwise returns
/// [`TopologyError::NotImplemented`] (implemented by `MC1.2`).
pub fn validate_digital_topology(
    doc: &Doc,
    bindings: Bindings<'_>,
    _accepted_profiles: &[McuProfileRef],
) -> Result<DigitalTopology, TopologyError> {
    if bindings.lineage() != doc.lineage() || bindings.revision() != doc.revision() {
        return Err(TopologyError::StaleBindings(Stale {
            circuit_lineage: bindings.lineage(),
            circuit_revision: bindings.revision(),
            doc_lineage: doc.lineage(),
            doc_revision: doc.revision(),
        }));
    }
    Err(TopologyError::NotImplemented)
}
