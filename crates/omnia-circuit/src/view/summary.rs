//! `summary` view (when `views` is empty, section 9.1): counts, rails, ten largest non-hub
//! nets, and finding counts by tier.

use std::{borrow::Cow, cmp::Reverse};

use serde::{Deserialize, Serialize};

use crate::graph::{Circuit, NetKind, NetRow};

use super::findings::{FindingItem, FindingTierCounts};

pub(crate) const MAX_SUMMARY_TOP_NETS: usize = 10;

/// Collected summary data and reusable scratch buffers for `summary` view (and `since` truncated
/// fallback) (`CINV6`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SummaryScratch {
    pub parts: usize,
    pub pins: usize,
    pub nets: usize,
    pub hubs: usize,
    pub rails: Vec<NetRow>,
    pub top_non_hub_nets: Vec<NetRow>,
    pub finding_counts: FindingTierCounts,
    non_hubs: Vec<(Reverse<usize>, NetRow)>,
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

pub(crate) fn collect_summary_into(
    circuit: &Circuit,
    findings: &[FindingItem],
    out: &mut SummaryScratch,
) {
    let mut hubs = 0usize;
    out.rails.clear();
    out.non_hubs.clear();
    out.top_non_hub_nets.clear();

    for net_row in circuit.net_rows() {
        let is_hub = circuit.net_is_hub(net_row);
        if is_hub {
            hubs += 1;
        }
        let kind = circuit.net_kind(net_row);
        if matches!(kind, NetKind::Power | NetKind::Ground) {
            out.rails.push(net_row);
        }
        if !is_hub {
            out.non_hubs
                .push((Reverse(circuit.net_pins(net_row).len()), net_row));
        }
    }

    // `circuit.net_rows()` yields nets in CD18 order; stable-sorting by `Reverse(pin_count)`
    // breaks ties in canonical CD18 order rather than arena slot order (`CINV2`, `CINV3`).
    out.non_hubs.sort_by_key(|&(rev_len, _)| rev_len);
    for &(_, row) in out.non_hubs.iter().take(MAX_SUMMARY_TOP_NETS) {
        out.top_non_hub_nets.push(row);
    }

    out.parts = circuit.part_count();
    out.pins = circuit.pin_count();
    out.nets = circuit.net_count();
    out.hubs = hubs;
    out.finding_counts = FindingTierCounts::from_slice(findings);
}
