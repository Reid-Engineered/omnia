//! `focus` view: bounded BFS neighbourhood around a part or net handle, never walking through
//! hubs (`CD8`, `CK7`, `CTC-view-01`, `CTC-hub-01`, `CTC-handle-01`, section 9.1).

use std::borrow::Cow;

use omnia_doc::Doc;
use omnia_symbols::SymbolLibrary;
use serde::{Deserialize, Serialize};

use crate::graph::{Circuit, NetRow, PartRow};

use super::{
    Entity, MAX_FOCUS_DEPTH, Resolution, ViewError, cd18_net_ranks,
    handle::EntityKinds,
    net::NetMemberJson,
    outline::{PartRowJson, TextTruncationJson, cmp_part_outline_order},
};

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
        aliases: Vec<String>,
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
/// never traversing through hubs (`CK7`, `CINV3`).
pub(crate) fn collect_focus_steps(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    root: Entity,
    depth: u8,
) -> (Vec<FocusStep>, usize, usize) {
    let net_ranks = cd18_net_ranks(circuit);
    let mut visited_parts = vec![false; circuit.part_ids.len()];
    let mut visited_nets = vec![false; circuit.net_ids.len()];
    let mut steps = Vec::new();
    let mut part_count = 0usize;
    let mut net_count = 0usize;

    let mut frontier_parts: Vec<PartRow> = Vec::new();
    let mut frontier_nets: Vec<NetRow> = Vec::new();

    match root {
        Entity::Part(p0) => {
            visited_parts[p0.index()] = true;
            steps.push(FocusStep::Part(p0));
            part_count += 1;

            let mut adj_nets: Vec<NetRow> = Vec::new();
            for pin_row in circuit.part_pin_rows(p0) {
                let nr = circuit.pin_net_row(pin_row);
                if !visited_nets[nr.index()] {
                    visited_nets[nr.index()] = true;
                    adj_nets.push(nr);
                }
            }
            adj_nets.sort_unstable_by_key(|nr| net_ranks[nr.index()]);
            for nr in adj_nets {
                steps.push(FocusStep::Net(nr));
                net_count += 1;
                if !circuit.net_is_hub(nr) {
                    frontier_nets.push(nr);
                }
            }

            // Additional hops for depth 2..=3.
            for _hop in 1..depth {
                frontier_parts.clear();
                for &nr in &frontier_nets {
                    for &pin_row in circuit.net_pin_rows(nr) {
                        let pr = circuit.pin_part_row(pin_row);
                        if !visited_parts[pr.index()] {
                            visited_parts[pr.index()] = true;
                            frontier_parts.push(pr);
                        }
                    }
                }
                if frontier_parts.is_empty() {
                    break;
                }
                frontier_parts
                    .sort_unstable_by(|&a, &b| cmp_part_outline_order(circuit, doc, symbols, a, b));

                let mut next_nets: Vec<NetRow> = Vec::new();
                for &pr in &frontier_parts {
                    steps.push(FocusStep::Part(pr));
                    part_count += 1;
                    let mut p_nets: Vec<NetRow> = Vec::new();
                    for pin_row in circuit.part_pin_rows(pr) {
                        let nr = circuit.pin_net_row(pin_row);
                        if !visited_nets[nr.index()] {
                            visited_nets[nr.index()] = true;
                            p_nets.push(nr);
                        }
                    }
                    p_nets.sort_unstable_by_key(|nr| net_ranks[nr.index()]);
                    for nr in p_nets {
                        steps.push(FocusStep::Net(nr));
                        net_count += 1;
                        if !circuit.net_is_hub(nr) {
                            next_nets.push(nr);
                        }
                    }
                }
                frontier_nets = next_nets;
                if frontier_nets.is_empty() {
                    break;
                }
            }
        }
        Entity::Net(n0) => {
            visited_nets[n0.index()] = true;
            steps.push(FocusStep::Net(n0));
            net_count += 1;
            if !circuit.net_is_hub(n0) {
                frontier_nets.push(n0);
                for _hop in 0..depth {
                    frontier_parts.clear();
                    for &nr in &frontier_nets {
                        for &pin_row in circuit.net_pin_rows(nr) {
                            let pr = circuit.pin_part_row(pin_row);
                            if !visited_parts[pr.index()] {
                                visited_parts[pr.index()] = true;
                                frontier_parts.push(pr);
                            }
                        }
                    }
                    if frontier_parts.is_empty() {
                        break;
                    }
                    frontier_parts.sort_unstable_by(|&a, &b| {
                        cmp_part_outline_order(circuit, doc, symbols, a, b)
                    });

                    let mut next_nets: Vec<NetRow> = Vec::new();
                    for &pr in &frontier_parts {
                        steps.push(FocusStep::Part(pr));
                        part_count += 1;
                        let mut p_nets: Vec<NetRow> = Vec::new();
                        for pin_row in circuit.part_pin_rows(pr) {
                            let nr = circuit.pin_net_row(pin_row);
                            if !visited_nets[nr.index()] {
                                visited_nets[nr.index()] = true;
                                p_nets.push(nr);
                            }
                        }
                        p_nets.sort_unstable_by_key(|nr| net_ranks[nr.index()]);
                        for nr in p_nets {
                            steps.push(FocusStep::Net(nr));
                            net_count += 1;
                            if !circuit.net_is_hub(nr) {
                                next_nets.push(nr);
                            }
                        }
                    }
                    frontier_nets = next_nets;
                    if frontier_nets.is_empty() {
                        break;
                    }
                }
            }
        }
        _ => unreachable!("focus root is Part or Net"),
    }

    (steps, part_count, net_count)
}
