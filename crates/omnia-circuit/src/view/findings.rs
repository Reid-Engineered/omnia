//! Findings view hook and Tier 0–3 record model (`CD11`, `CK5`, section 9.1, section 9.4).
//!
//! `C1.6` implements `crates/omnia-circuit/src/findings.rs` to maintain Tier 0 findings in
//! `Circuit::update`; this module provides the `FindingItem` data model, canonical sorting
//! (severity -> rule id -> first handle), filtering, and `findings` view readiness so `C1.6`
//! plugs straight in without changing view or rendering logic.

use std::{borrow::Cow, cmp::Ordering};

use omnia_doc::Doc;
use omnia_symbols::SymbolLibrary;
use serde::{Deserialize, Serialize};

use crate::graph::EvidenceTier;

use super::{
    Entity,
    cursor::{CursorEntity, CursorPayload, CursorTarget},
    handle::EntityKinds,
};
use crate::graph::Circuit;

/// Advisory finding severity (section 9.4, `CD11`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FindingSeverity {
    Error,
    Warning,
    Info,
}

impl FindingSeverity {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

#[inline]
pub(crate) const fn evidence_tier_str(tier: EvidenceTier) -> &'static str {
    match tier {
        EvidenceTier::Declared => "declared",
        EvidenceTier::Exact => "exact",
        EvidenceTier::Derived => "derived",
        EvidenceTier::Heuristic => "heuristic",
        EvidenceTier::Suggested => "suggested",
    }
}

/// One finding item ready for `findings` view rendering and `summary` tier counts (`CD11`, `CINV8`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingItem {
    pub id: String,
    pub tier: u8,
    pub severity: FindingSeverity,
    pub evidence: EvidenceTier,
    pub handles: Vec<String>,
}

impl FindingItem {
    /// Section 9.1 canonical findings order: severity (`error`, `warning`, `info`), then rule id,
    /// then first handle.
    pub fn cmp_canonical(&self, other: &Self) -> Ordering {
        self.severity
            .cmp(&other.severity)
            .then_with(|| self.id.as_bytes().cmp(other.id.as_bytes()))
            .then_with(|| {
                self.handles
                    .first()
                    .map(String::as_bytes)
                    .cmp(&other.handles.first().map(String::as_bytes))
            })
            .then_with(|| self.handles.cmp(&other.handles))
    }
}

/// JSON row for the `findings` view (supports `CK15` fragment splitting across `id` and `handles`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingRowJson {
    pub kind: Cow<'static, str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<u32>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_part: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_of: Option<u32>,
    pub tier: u8,
    pub severity: FindingSeverity,
    pub evidence: String,
    pub handles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle_part: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle_of: Option<u32>,
}

/// Tier breakdown for `summary` and `findings` headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FindingTierCounts {
    pub tier0: usize,
    pub tier1: usize,
    pub tier2: usize,
    pub tier3: usize,
}

impl FindingTierCounts {
    pub fn from_slice(findings: &[FindingItem]) -> Self {
        let mut counts = Self::default();
        for f in findings {
            match f.tier {
                0 => counts.tier0 += 1,
                1 => counts.tier1 += 1,
                2 => counts.tier2 += 1,
                3 => counts.tier3 += 1,
                _ => {}
            }
        }
        counts
    }

    #[inline]
    pub const fn total(self) -> usize {
        self.tier0 + self.tier1 + self.tier2 + self.tier3
    }
}

/// Filters and sorts `findings` in section 9.1 order (`severity`, `id`, `first handle`).
///
/// When `findings` is the slice returned by `circuit.tier0_findings()`, it is already in canonical
/// `CINV2`/`CINV3` order and is preserved without re-sorting; external slices are sorted with
/// circuit/doc canonical entity tie-breakers when handles resolve.
pub(crate) fn collect_filtered_findings<'a>(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    findings: &'a [FindingItem],
    tier: Option<u8>,
    handle_filter: Option<Entity>,
) -> Vec<&'a FindingItem> {
    let target_handle = handle_filter.map(|e| e.typed_handle(circuit));
    let mut filtered: Vec<&'a FindingItem> = findings
        .iter()
        .filter(|f| tier.is_none_or(|t| f.tier == t))
        .filter(|f| {
            target_handle
                .as_ref()
                .is_none_or(|th| f.handles.iter().any(|h| h == th))
        })
        .collect();
    if !std::ptr::eq(findings, circuit.tier0_findings()) {
        filtered.sort_unstable_by(|a, b| {
            crate::findings::cmp_finding_items_with_circuit(circuit, doc, symbols, a, b)
        });
    }
    filtered
}

/// Resolves an optional `findings` handle filter using `EntityKinds::ALL`.
pub(crate) fn resolve_finding_filter(
    circuit: &Circuit,
    doc: &omnia_doc::Doc,
    handle: Option<&str>,
) -> Result<Option<Entity>, super::ViewError> {
    let Some(raw) = handle else {
        return Ok(None);
    };
    match circuit.resolve_with_doc(doc, raw, EntityKinds::ALL) {
        super::Resolution::One(entity) => Ok(Some(entity)),
        super::Resolution::Many {
            candidate_count,
            candidates,
        } => Err(super::ViewError::AmbiguousHandle {
            query: raw.to_owned(),
            candidate_count,
            candidates,
        }),
        super::Resolution::None { suggestions } => Err(super::ViewError::UnknownHandle {
            query: raw.to_owned(),
            suggestions,
        }),
    }
}

pub(crate) fn make_findings_cursor(
    circuit: &Circuit,
    tier: Option<u8>,
    handle: Option<Entity>,
    finding_pos: usize,
    sub_pos: usize,
) -> String {
    CursorPayload::new(
        circuit,
        CursorTarget::Findings {
            tier,
            handle: handle.map(|e| CursorEntity::from_entity(circuit, e)),
            finding_pos: u32::try_from(finding_pos).expect("finding pos fits u32"),
            sub_pos: u32::try_from(sub_pos).expect("finding sub pos fits u32"),
        },
    )
    .encode()
}
