//! `focus` view: bounded BFS neighbourhood around a part or net handle, never walking through
//! hubs (`CD8`, `CK7`, `CTC-view-01`, `CTC-hub-01`, `CTC-handle-01`, section 9.1).

use std::borrow::Cow;

use omnia_doc::Doc;
use omnia_symbols::SymbolLibrary;
use serde::{Deserialize, Serialize};

use crate::graph::{Circuit, NetRow, PartRow};

use super::{
    Entity, MAX_FOCUS_DEPTH, Resolution, ViewError, cd18_net_ranks_into,
    handle::EntityKinds,
    net::NetMemberJson,
    outline::{PartRowJson, TextTruncationJson, cmp_part_outline_order},
};

/// Reusable BFS buffers for `focus` (`CINV6`).
#[derive(Debug, Clone, Default)]
pub(crate) struct FocusScratch {
    net_ranks: Vec<u32>,
    visited_parts: Vec<bool>,
    visited_nets: Vec<bool>,
    frontier_parts: Vec<PartRow>,
    frontier_nets: Vec<NetRow>,
    next_nets: Vec<NetRow>,
    adj_nets: Vec<NetRow>,
}

/// One item in the deterministic `focus` BFS sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusStep {
    Part(PartRow),
    Net(NetRow),
}

/// JSON row for the `focus` view (either a part or a net with optional inline members).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "row_type", rename_all = "lowercase")]
pub enum FocusRowJson {
    Part(PartRowJson),
    Net {
        kind: Cow<'static, str>,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
        name: String,
        net_kind: Cow<'static, str>,
        pins: usize,
        hub: bool,
        ground_reference: bool,
        summary: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        members: Vec<NetMemberJson>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        members_truncated: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
}

pub(crate) fn resolve_focus_root(circuit: &Circuit, at: &str) -> Result<Entity, ViewError> {
    match circuit.resolve(at, EntityKinds::PART.union(EntityKinds::NET)) {
        Resolution::One(entity) => Ok(entity),
        Resolution::Many {
            candidate_count,
            candidates,
        } => Err(ViewError::AmbiguousHandle {
            query: at.to_owned(),
            candidate_count,
            candidates,
        }),
        Resolution::None { suggestions } => Err(ViewError::UnknownHandle {
            query: at.to_owned(),
            suggestions,
        }),
    }
}

pub(crate) fn validate_focus_depth(depth: Option<u8>) -> Result<u8, ViewError> {
    let d = depth.unwrap_or(1);
    if d == 0 || d > MAX_FOCUS_DEPTH {
        return Err(ViewError::InvalidDepth {
            depth: d,
            max: MAX_FOCUS_DEPTH,
        });
    }
    Ok(d)
}

/// Computes the deterministic BFS step list for `focus` starting at `root` up to `depth` hops,
/// never traversing through hubs (`CK7`, `CINV3`), reusing `steps` and `scratch` (`CINV6`).
pub(crate) fn collect_focus_steps_with(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    root: Entity,
    depth: u8,
    steps: &mut Vec<FocusStep>,
    scratch: &mut FocusScratch,
) -> (usize, usize) {
    cd18_net_ranks_into(circuit, &mut scratch.net_ranks);
    scratch.visited_parts.clear();
    scratch.visited_parts.resize(circuit.part_ids.len(), false);
    scratch.visited_nets.clear();
    scratch.visited_nets.resize(circuit.net_ids.len(), false);
    steps.clear();
    let mut part_count = 0usize;
    let mut net_count = 0usize;

    scratch.frontier_parts.clear();
    scratch.frontier_nets.clear();

    match root {
        Entity::Part(p0) => {
            scratch.visited_parts[p0.index()] = true;
            steps.push(FocusStep::Part(p0));
            part_count += 1;

            scratch.adj_nets.clear();
            for pin_row in circuit.part_pin_rows(p0) {
                let nr = circuit.pin_net_row(pin_row);
                if !scratch.visited_nets[nr.index()] {
                    scratch.visited_nets[nr.index()] = true;
                    scratch.adj_nets.push(nr);
                }
            }
            scratch
                .adj_nets
                .sort_unstable_by_key(|nr| scratch.net_ranks[nr.index()]);
            for &nr in &scratch.adj_nets {
                steps.push(FocusStep::Net(nr));
                net_count += 1;
                if !circuit.net_is_hub(nr) {
                    scratch.frontier_nets.push(nr);
                }
            }

            // Additional hops for depth 2..=3.
            for hop in 1..depth {
                scratch.frontier_parts.clear();
                for &nr in &scratch.frontier_nets {
                    for &pin_row in circuit.net_pin_rows(nr) {
                        let pr = circuit.pin_part_row(pin_row);
                        if !scratch.visited_parts[pr.index()] {
                            scratch.visited_parts[pr.index()] = true;
                            scratch.frontier_parts.push(pr);
                        }
                    }
                }
                if scratch.frontier_parts.is_empty() {
                    break;
                }
                scratch
                    .frontier_parts
                    .sort_unstable_by(|&a, &b| cmp_part_outline_order(circuit, doc, symbols, a, b));

                scratch.next_nets.clear();
                for pi in 0..scratch.frontier_parts.len() {
                    let pr = scratch.frontier_parts[pi];
                    steps.push(FocusStep::Part(pr));
                    part_count += 1;
                    scratch.adj_nets.clear();
                    for pin_row in circuit.part_pin_rows(pr) {
                        let nr = circuit.pin_net_row(pin_row);
                        if !scratch.visited_nets[nr.index()] {
                            scratch.visited_nets[nr.index()] = true;
                            scratch.adj_nets.push(nr);
                        }
                    }
                    scratch
                        .adj_nets
                        .sort_unstable_by_key(|nr| scratch.net_ranks[nr.index()]);
                    for &nr in &scratch.adj_nets {
                        steps.push(FocusStep::Net(nr));
                        net_count += 1;
                        if !circuit.net_is_hub(nr) {
                            scratch.next_nets.push(nr);
                        }
                    }
                }
                if hop + 1 >= depth || scratch.next_nets.is_empty() {
                    break;
                }
                scratch.frontier_nets.clear();
                scratch.frontier_nets.extend_from_slice(&scratch.next_nets);
            }
        }
        Entity::Net(n0) => {
            scratch.visited_nets[n0.index()] = true;
            steps.push(FocusStep::Net(n0));
            net_count += 1;
            if !circuit.net_is_hub(n0) {
                scratch.frontier_nets.push(n0);
                for hop in 0..depth {
                    scratch.frontier_parts.clear();
                    for &nr in &scratch.frontier_nets {
                        for &pin_row in circuit.net_pin_rows(nr) {
                            let pr = circuit.pin_part_row(pin_row);
                            if !scratch.visited_parts[pr.index()] {
                                scratch.visited_parts[pr.index()] = true;
                                scratch.frontier_parts.push(pr);
                            }
                        }
                    }
                    if scratch.frontier_parts.is_empty() {
                        break;
                    }
                    scratch.frontier_parts.sort_unstable_by(|&a, &b| {
                        cmp_part_outline_order(circuit, doc, symbols, a, b)
                    });

                    scratch.next_nets.clear();
                    for pi in 0..scratch.frontier_parts.len() {
                        let pr = scratch.frontier_parts[pi];
                        steps.push(FocusStep::Part(pr));
                        part_count += 1;
                        scratch.adj_nets.clear();
                        for pin_row in circuit.part_pin_rows(pr) {
                            let nr = circuit.pin_net_row(pin_row);
                            if !scratch.visited_nets[nr.index()] {
                                scratch.visited_nets[nr.index()] = true;
                                scratch.adj_nets.push(nr);
                            }
                        }
                        scratch
                            .adj_nets
                            .sort_unstable_by_key(|nr| scratch.net_ranks[nr.index()]);
                        for &nr in &scratch.adj_nets {
                            steps.push(FocusStep::Net(nr));
                            net_count += 1;
                            if !circuit.net_is_hub(nr) {
                                scratch.next_nets.push(nr);
                            }
                        }
                    }
                    if hop + 1 >= depth || scratch.next_nets.is_empty() {
                        break;
                    }
                    scratch.frontier_nets.clear();
                    scratch.frontier_nets.extend_from_slice(&scratch.next_nets);
                }
            }
        }
        _ => unreachable!("focus root is Part or Net"),
    }

    (part_count, net_count)
}
