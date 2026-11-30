//! Read-only, state-matched pin-to-net bindings and declared ground evidence for simulation
//! lowering (`C1.9`, `XD4`, `CK1`, `CK4`, `CD13`, `CD18`, `CINV14`, section 12).
//!
//! Every value returned through [`Circuit::bindings`] borrows directly from the [`Circuit`]'s
//! dense columns and CSR slices: reads allocate nothing, never mutate the document, never assign
//! solver nodes or emit SPICE text, and never include name or topology heuristics.
//!
//! ## Distinct identity types (`CK1`, `XD4`)
//!
//! [`CircuitKey`] is a distinct type from `omnia-doc`'s [`NetId`] (and from `omnia-agent`'s
//! `NetKey` and `omnia-sim`'s solver `NodeId`). No conversion exists in either direction:
//!
//! ```compile_fail,E0277
//! use omnia_circuit::CircuitKey;
//! use omnia_doc::NetId;
//!
//! fn net_id_to_circuit_key(id: NetId) -> CircuitKey {
//!     CircuitKey::from(id)
//! }
//! ```
//!
//! ```compile_fail,E0277
//! use omnia_circuit::CircuitKey;
//! use omnia_doc::NetId;
//!
//! fn circuit_key_to_net_id(key: CircuitKey) -> NetId {
//!     NetId::from(key)
//! }
//! ```
//!
//! ```compile_fail,E0277
//! use omnia_circuit::CircuitKey;
//! use omnia_doc::NetId;
//!
//! fn try_net_id_to_circuit_key(id: NetId) -> Result<CircuitKey, impl std::fmt::Debug> {
//!     CircuitKey::try_from(id)
//! }
//! ```
//!
//! ```compile_fail,E0277
//! use omnia_circuit::CircuitKey;
//! use omnia_doc::NetId;
//!
//! fn try_circuit_key_to_net_id(key: CircuitKey) -> Result<NetId, impl std::fmt::Debug> {
//!     NetId::try_from(key)
//! }
//! ```

use std::fmt;

use omnia_doc::{Doc, DocLineage, LabelId, NetId, PartId};

use crate::{
    graph::{Circuit, GroundEvidence, NetRow},
    keys::CircuitKey,
};

/// Error returned by [`Circuit::bindings`] when the circuit's `(lineage, revision)` state does
/// not match the document's (`CD18`, `CINV5`, `CINV14`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Stale {
    pub circuit_lineage: DocLineage,
    pub circuit_revision: u64,
    pub doc_lineage: DocLineage,
    pub doc_revision: u64,
}

impl fmt::Display for Stale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.circuit_lineage != self.doc_lineage {
            write!(
                f,
                "stale circuit bindings: document lineage mismatch \
                 (circuit revision {}, doc revision {})",
                self.circuit_revision, self.doc_revision
            )
        } else {
            write!(
                f,
                "stale circuit bindings: circuit is at revision {}, document is at revision {}",
                self.circuit_revision, self.doc_revision
            )
        }
    }
}

impl std::error::Error for Stale {}

/// Read-only, borrowed view of one logical net at a verified `(lineage, revision)` state
/// (`C1.9`, `XD4`, `CK1`, `CK4`, `CD18`, section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundNet<'a> {
    /// Stable circuit key (`CK1`); never a `NetKey` or solver `NodeId`.
    pub key: &'a CircuitKey,
    /// Connectivity `NetId`, valid at [`Bindings::revision`] only.
    pub net: NetId,
    /// Member pins as `(PartId, stored_pin_index)` in `CD18` pin order.
    pub pins: &'a [(PartId, u32)],
    /// Member labels in `CD18` label order.
    pub labels: &'a [LabelId],
    /// Declared ground-reference evidence (`CK4`, `SQ3`): `Ground`-class parts and `"0"` labels
    /// only. Empty unless declared; name and topology heuristics never appear here (`CD13`).
    pub ground: &'a [GroundEvidence],
}

impl BoundNet<'_> {
    /// Returns `true` iff this net carries declared ground-reference evidence (`CK4`, `SK10`).
    #[inline]
    pub const fn is_ground_reference(&self) -> bool {
        !self.ground.is_empty()
    }
}

/// Read-only, zero-allocation pin-to-net bindings and declared ground evidence for one exact
/// document state (`C1.9`, `XD4`, `CD18`, `CINV14`, section 12).
#[derive(Debug, Clone, Copy)]
pub struct Bindings<'a> {
    circuit: &'a Circuit,
}

impl<'a> Bindings<'a> {
    #[inline]
    fn bound_net(&self, row: NetRow) -> BoundNet<'a> {
        BoundNet {
            key: self.circuit.net_key(row),
            net: self.circuit.net_doc_id(row),
            pins: self.circuit.net_pins(row),
            labels: self.circuit.net_labels(row),
            ground: self.circuit.net_ground_evidence(row),
        }
    }

    /// Document lineage this view is bound to; equals `doc.lineage()` (`CD18`).
    #[inline]
    pub const fn lineage(&self) -> DocLineage {
        self.circuit.lineage()
    }

    /// Document revision this view is bound to; equals `doc.revision()` (`CD18`).
    #[inline]
    pub const fn revision(&self) -> u64 {
        self.circuit.revision()
    }

    /// Number of live logical nets in this view.
    #[inline]
    pub fn net_count(&self) -> usize {
        self.circuit.net_count()
    }

    /// Iterates every live logical net in `CD18` net order (pin nets, then label-only nets, then
    /// wire-only islands). Allocates nothing.
    #[inline]
    pub fn nets(&self) -> impl ExactSizeIterator<Item = BoundNet<'a>> + use<'a> {
        let circuit = self.circuit;
        circuit.net_rows().map(move |row| BoundNet {
            key: circuit.net_key(row),
            net: circuit.net_doc_id(row),
            pins: circuit.net_pins(row),
            labels: circuit.net_labels(row),
            ground: circuit.net_ground_evidence(row),
        })
    }

    /// O(1) lookup of the bound net for `(part, pin)` where `pin` is the stored pin index (`PD5`).
    /// Returns `None` if `part` is not live or `pin` is out of range. Allocates nothing.
    #[inline]
    pub fn net_of_pin(&self, part: PartId, pin: u32) -> Option<BoundNet<'a>> {
        let net_ref = self.circuit.net_of_pin(part, pin)?;
        Some(self.bound_net(net_ref.row()))
    }

    /// O(1) lookup of a bound net by its current `NetId` at [`Self::revision`]. Allocates nothing.
    #[inline]
    pub fn net_by_doc_id(&self, net: NetId) -> Option<BoundNet<'a>> {
        let row = self.circuit.net_row_by_doc_id(net)?;
        Some(self.bound_net(row))
    }

    /// O(1) lookup of a bound net by its [`CircuitKey`]. Allocates nothing.
    #[inline]
    pub fn net_by_key(&self, key: &CircuitKey) -> Option<BoundNet<'a>> {
        let net_ref = self.circuit.net_by_key(key)?;
        Some(self.bound_net(net_ref.row()))
    }
}

impl Circuit {
    /// Returns read-only, state-matched pin-to-net bindings and declared ground evidence for
    /// `doc` (`C1.9`, `XD4`, `CD18`, `CINV14`).
    ///
    /// Refuses with [`Stale`] unless `(self.lineage(), self.revision())` equals
    /// `(doc.lineage(), doc.revision())`. Allocates nothing.
    #[inline]
    pub fn bindings(&self, doc: &Doc) -> Result<Bindings<'_>, Stale> {
        let circuit_lineage = self.lineage();
        let circuit_revision = self.revision();
        let doc_lineage = doc.lineage();
        let doc_revision = doc.revision();
        if circuit_lineage != doc_lineage || circuit_revision != doc_revision {
            return Err(Stale {
                circuit_lineage,
                circuit_revision,
                doc_lineage,
                doc_revision,
            });
        }
        Ok(Bindings { circuit: self })
    }
}
