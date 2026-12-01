//! `summary` view (when `views` is empty, section 9.1): counts, rails, ten largest non-hub
//! nets, and finding counts by tier.

use std::{borrow::Cow, cmp::Reverse};

use serde::{Deserialize, Serialize};

use crate::graph::{Circuit, NetKind, NetRow};

use super::findings::{FindingItem, FindingTierCounts};

pub(crate) const MAX_SUMMARY_TOP_NETS: usize = 10;

/// Collected summary data for `summary` view (and `since` truncated fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SummaryData {
    pub parts: usize,
    pub pins: usize,
    pub nets: usize,
    pub hubs: usize,
    pub rails: Vec<NetRow>,
    pub top_non_hub_nets: Vec<NetRow>,
    pub finding_counts: FindingTierCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SummaryRowJson {
    Rail {
        name: String,
        key: String,
        net_kind: Cow<'static, str>,
        pins: usize,
        hub: bool,
        ground_reference: bool,
    },
    TopNet {
        name: String,
        key: String,
        net_kind: Cow<'static, str>,
        pins: usize,
        hub: bool,
    },
    FindingSummary {
        tier0: usize,
        tier1: usize,
        tier2: usize,
        tier3: usize,
        total: usize,
    },
}

pub(crate) fn collect_summary(circuit: &Circuit, findings: &[FindingItem]) -> SummaryData {
    let mut hubs = 0usize;
    let mut rails = Vec::new();
    let mut non_hubs = Vec::new();

    for net_row in circuit.net_rows() {
        let is_hub = circuit.net_is_hub(net_row);
        if is_hub {
            hubs += 1;
        }
        let kind = circuit.net_kind(net_row);
        if matches!(kind, NetKind::Power | NetKind::Ground) {
            rails.push(net_row);
        }
        if !is_hub {
            non_hubs.push((Reverse(circuit.net_pins(net_row).len()), net_row));
        }
    }

    // `circuit.net_rows()` yields nets in CD18 order; stable-sorting by `Reverse(pin_count)`
    // breaks ties in canonical CD18 order rather than arena slot order (`CINV2`, `CINV3`).
    non_hubs.sort_by_key(|&(rev_len, _)| rev_len);
    let top_non_hub_nets: Vec<NetRow> = non_hubs
        .into_iter()
        .take(MAX_SUMMARY_TOP_NETS)
        .map(|(_, row)| row)
        .collect();

    SummaryData {
        parts: circuit.part_count(),
        pins: circuit.pin_count(),
        nets: circuit.net_count(),
        hubs,
        rails,
        top_non_hub_nets,
        finding_counts: FindingTierCounts::from_slice(findings),
    }
}
