//! `path` view: shortest part-and-net path between two handles, hubs excluded, with exact
//! section 9.1 deterministic tie-breaking (`CINV3`).

use std::{borrow::Cow, cmp::Ordering, collections::VecDeque};

use omnia_doc::Doc;
use omnia_symbols::SymbolLibrary;
use serde::{Deserialize, Serialize};

use crate::{
    graph::{Circuit, NetRow, PartRow},
    keys::{CircuitKey, WireSortKey, cmp_natural},
};

use super::{
    Entity, Resolution, ViewError, cd18_net_ranks,
    handle::EntityKinds,
    outline::{PartRowJson, cmp_part_outline_order, part_position},
};

/// A node in the bipartite part / non-hub-net graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum GraphNode {
    Part(PartRow),
    Net(NetRow),
}

/// JSON row for a step along a `path` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "path_role", rename_all = "lowercase")]
pub enum PathStepJson {
    Part(PartRowJson),
    Net {
        kind: Cow<'static, str>,
        key: String,
        name: String,
        net_kind: Cow<'static, str>,
        pins: usize,
        hub: bool,
    },
}

pub(crate) fn resolve_path_endpoint(circuit: &Circuit, raw: &str) -> Result<Entity, ViewError> {
    let allowed = EntityKinds::PART
        .union(EntityKinds::PIN)
        .union(EntityKinds::NET);
    match circuit.resolve(raw, allowed) {
        Resolution::One(entity) => Ok(entity),
        Resolution::Many {
            candidate_count,
            candidates,
        } => Err(ViewError::AmbiguousHandle {
            query: raw.to_owned(),
            candidate_count,
            candidates,
        }),
        Resolution::None { suggestions } => Err(ViewError::UnknownHandle {
            query: raw.to_owned(),
            suggestions,
        }),
    }
}

#[derive(Debug, Clone, Copy)]
struct NodeState {
    dist: u32,
    parent: Option<usize>,
}

/// Finds the shortest path of parts and non-hub nets between `from` and `to`, breaking ties by
/// the sequence of designators and net names, then positions, then ids (section 9.1, `CINV3`).
///
/// Returns `(found, hop_count, path_steps)`.
pub(crate) fn shortest_non_hub_path(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    from: Entity,
    to: Entity,
) -> (bool, usize, Vec<GraphNode>) {
    let n_parts = circuit.part_ids.len();
    let n_nets = circuit.net_ids.len();
    let total_nodes = n_parts + n_nets;

    let to_idx = |node: GraphNode| -> usize {
        match node {
            GraphNode::Part(pr) => pr.index(),
            GraphNode::Net(nr) => n_parts + nr.index(),
        }
    };
    let from_idx = |idx: usize| -> GraphNode {
        if idx < n_parts {
            GraphNode::Part(PartRow(idx as u32))
        } else {
            GraphNode::Net(NetRow((idx - n_parts) as u32))
        }
    };

    let start_nodes: Vec<GraphNode> = match from {
        Entity::Part(pr) => vec![GraphNode::Part(pr)],
        Entity::Pin(pin) => vec![GraphNode::Part(circuit.pin_part_row(pin))],
        Entity::Net(nr) => vec![GraphNode::Net(nr)],
        _ => unreachable!("path endpoint is Part, Pin, or Net"),
    };
    let target_nodes: Vec<GraphNode> = match to {
        Entity::Part(pr) => vec![GraphNode::Part(pr)],
        Entity::Pin(pin) => vec![GraphNode::Part(circuit.pin_part_row(pin))],
        Entity::Net(nr) => vec![GraphNode::Net(nr)],
        _ => unreachable!("path endpoint is Part, Pin, or Net"),
    };

    // Special case: if both endpoints are Pins on the same non-hub net, or start == target.
    if let (Entity::Pin(p_from), Entity::Pin(p_to)) = (from, to) {
        let net_a = circuit.pin_net_row(p_from);
        let net_b = circuit.pin_net_row(p_to);
        if p_from == p_to {
            return (true, 0, vec![GraphNode::Part(circuit.pin_part_row(p_from))]);
        }
        if net_a == net_b {
            let part_a = circuit.pin_part_row(p_from);
            let part_b = circuit.pin_part_row(p_to);
            if part_a == part_b {
                return (true, 0, vec![GraphNode::Part(part_a)]);
            }
            if !circuit.net_is_hub(net_a) {
                return (
                    true,
                    2,
                    vec![
                        GraphNode::Part(part_a),
                        GraphNode::Net(net_a),
                        GraphNode::Part(part_b),
                    ],
                );
            }
        }
    }

    for &sn in &start_nodes {
        if target_nodes.contains(&sn) {
            return (true, 0, vec![sn]);
        }
    }

    // If either endpoint is a Net that is a hub, hubs are excluded from traversal.
    if matches!(from, Entity::Net(nr) if circuit.net_is_hub(nr))
        || matches!(to, Entity::Net(nr) if circuit.net_is_hub(nr))
    {
        return (false, 0, Vec::new());
    }

    let net_ranks = cd18_net_ranks(circuit);
    let mut part_ranks = vec![u32::MAX; circuit.part_ids.len()];
    let mut parts_sorted: Vec<PartRow> = circuit.part_rows().collect();
    parts_sorted.sort_unstable_by(|&a, &b| cmp_part_outline_order(circuit, doc, symbols, a, b));
    for (rank, pr) in parts_sorted.into_iter().enumerate() {
        part_ranks[pr.index()] = rank as u32;
    }

    let mut states = vec![
        NodeState {
            dist: u32::MAX,
            parent: None,
        };
        total_nodes
    ];
    let mut queue = VecDeque::new();

    for &sn in &start_nodes {
        let idx = to_idx(sn);
        states[idx] = NodeState {
            dist: 0,
            parent: None,
        };
        queue.push_back(idx);
    }

    let mut target_dist = u32::MAX;
    let mut best_target_idx: Option<usize> = None;

    while let Some(u_idx) = queue.pop_front() {
        let u_dist = states[u_idx].dist;
        if u_dist >= target_dist {
            continue;
        }
        let next_dist = u_dist + 1;
        let u_node = from_idx(u_idx);

        let mut neighbors: Vec<GraphNode> = Vec::new();
        match u_node {
            GraphNode::Part(pr) => {
                for pin_row in circuit.part_pin_rows(pr) {
                    let nr = circuit.pin_net_row(pin_row);
                    if !circuit.net_is_hub(nr) {
                        neighbors.push(GraphNode::Net(nr));
                    }
                }
            }
            GraphNode::Net(nr) => {
                if !circuit.net_is_hub(nr) {
                    for &pin_row in circuit.net_pin_rows(nr) {
                        neighbors.push(GraphNode::Part(circuit.pin_part_row(pin_row)));
                    }
                }
            }
        }
        neighbors.sort_unstable();
        neighbors.dedup();
        neighbors.sort_unstable_by_key(|&node| match node {
            GraphNode::Part(pr) => (0u8, part_ranks[pr.index()]),
            GraphNode::Net(nr) => (1u8, net_ranks[nr.index()]),
        });

        for v_node in neighbors {
            let v_idx = to_idx(v_node);
            let cur_v_dist = states[v_idx].dist;
            if next_dist < cur_v_dist {
                states[v_idx] = NodeState {
                    dist: next_dist,
                    parent: Some(u_idx),
                };
                if target_nodes.contains(&v_node) {
                    target_dist = next_dist;
                    best_target_idx = Some(match best_target_idx {
                        None => v_idx,
                        Some(prev_t) => {
                            if cmp_paths_equal_len(
                                circuit, doc, &net_ranks, &states, from_idx, v_idx, prev_t,
                            ) == Ordering::Less
                            {
                                v_idx
                            } else {
                                prev_t
                            }
                        }
                    });
                } else if next_dist < target_dist {
                    queue.push_back(v_idx);
                }
            } else if next_dist == cur_v_dist
                && let Some(old_parent) = states[v_idx].parent
                && cmp_paths_equal_len(
                    circuit, doc, &net_ranks, &states, from_idx, u_idx, old_parent,
                ) == Ordering::Less
            {
                states[v_idx].parent = Some(u_idx);
                if target_nodes.contains(&v_node)
                    && let Some(prev_t) = best_target_idx
                    && prev_t != v_idx
                    && cmp_paths_equal_len(
                        circuit, doc, &net_ranks, &states, from_idx, v_idx, prev_t,
                    ) == Ordering::Less
                {
                    best_target_idx = Some(v_idx);
                }
            }
        }
    }

    let Some(end_idx) = best_target_idx else {
        return (false, 0, Vec::new());
    };

    let mut path = Vec::with_capacity(target_dist as usize + 1);
    let mut cur = Some(end_idx);
    while let Some(idx) = cur {
        path.push(from_idx(idx));
        cur = states[idx].parent;
    }
    path.reverse();
    let hops = path.len().saturating_sub(1);
    (true, hops, path)
}

/// Section 9.1 `path` tie-breaker: compare equal-length paths lexicographically by the whole
/// sequence of designators and net names first, then positions `(x, y)`, then entity ids (`CINV3`).
fn cmp_paths_equal_len(
    circuit: &Circuit,
    doc: &Doc,
    net_ranks: &[u32],
    states: &[NodeState],
    from_idx: impl Fn(usize) -> GraphNode,
    a_end: usize,
    b_end: usize,
) -> Ordering {
    if a_end == b_end {
        return Ordering::Equal;
    }
    let mut pa = Vec::new();
    let mut cur = Some(a_end);
    while let Some(idx) = cur {
        pa.push(from_idx(idx));
        cur = states[idx].parent;
    }
    let mut pb = Vec::new();
    let mut cur = Some(b_end);
    while let Some(idx) = cur {
        pb.push(from_idx(idx));
        cur = states[idx].parent;
    }
    pa.reverse();
    pb.reverse();

    // Pass 1: entire sequence of designators and net names.
    for (&na, &nb) in pa.iter().zip(pb.iter()) {
        if na == nb {
            continue;
        }
        let ord = cmp_node_name(circuit, na, nb);
        if ord != Ordering::Equal {
            return ord;
        }
    }

    // Pass 2: entire sequence of positions `(x, y)`.
    for (&na, &nb) in pa.iter().zip(pb.iter()) {
        if na == nb {
            continue;
        }
        let ord = node_position(circuit, doc, na).cmp(&node_position(circuit, doc, nb));
        if ord != Ordering::Equal {
            return ord;
        }
    }

    // Pass 3: entire sequence of canonical entity ids (no raw NetRow slot indices).
    for (&na, &nb) in pa.iter().zip(pb.iter()) {
        if na == nb {
            continue;
        }
        let ord = node_canonical_id(circuit, net_ranks, na)
            .cmp(&node_canonical_id(circuit, net_ranks, nb));
        if ord != Ordering::Equal {
            return ord;
        }
    }

    Ordering::Equal
}

fn cmp_node_name(circuit: &Circuit, a: GraphNode, b: GraphNode) -> Ordering {
    match (a, b) {
        (GraphNode::Part(_), GraphNode::Net(_)) => Ordering::Less,
        (GraphNode::Net(_), GraphNode::Part(_)) => Ordering::Greater,
        (GraphNode::Part(pa), GraphNode::Part(pb)) => {
            cmp_natural(circuit.part_designator(pa), circuit.part_designator(pb))
        }
        (GraphNode::Net(na), GraphNode::Net(nb)) => {
            let key_fields = |nr: NetRow| -> (u8, &str) {
                match circuit.net_key(nr) {
                    CircuitKey::Wire(_) => (1, ""),
                    CircuitKey::Label(_) | CircuitKey::Pin { .. } => {
                        (0, circuit.net_display_name(nr))
                    }
                }
            };
            let (ra, sa) = key_fields(na);
            let (rb, sb) = key_fields(nb);
            ra.cmp(&rb).then_with(|| cmp_natural(sa, sb))
        }
    }
}

fn node_position(circuit: &Circuit, doc: &Doc, node: GraphNode) -> (i32, i32) {
    match node {
        GraphNode::Part(pr) => {
            let pt = part_position(circuit, doc, pr);
            (pt.x, pt.y)
        }
        GraphNode::Net(nr) => net_anchor_position(circuit, doc, nr),
    }
}

fn net_anchor_position(circuit: &Circuit, doc: &Doc, nr: NetRow) -> (i32, i32) {
    if let Some(&pin_row) = circuit.net_pin_rows(nr).first() {
        let pt = circuit.pin_position(pin_row);
        return (pt.x, pt.y);
    }
    if let Some(best_lbl) = circuit
        .net_labels(nr)
        .iter()
        .filter_map(|&lid| doc.label(lid).map(|l| (l.at.x, l.at.y)))
        .min()
    {
        return best_lbl;
    }
    if let CircuitKey::Wire(wid) = circuit.net_key(nr)
        && let Some(w) = doc.wire(*wid)
    {
        return WireSortKey::from_wire(*wid, *w).lower;
    }
    (0, 0)
}

fn node_canonical_id(circuit: &Circuit, net_ranks: &[u32], node: GraphNode) -> (u8, u32, u32, u32) {
    match node {
        GraphNode::Part(pr) => (0, circuit.part_id(pr).0, 0, 0),
        GraphNode::Net(nr) => {
            let rank = net_ranks[nr.index()];
            match circuit.net_key(nr) {
                CircuitKey::Pin { part, pin } => (1, part.0, *pin, rank),
                CircuitKey::Label(_) => {
                    let min_lbl = circuit
                        .net_labels(nr)
                        .iter()
                        .map(|l| l.0)
                        .min()
                        .unwrap_or(u32::MAX);
                    (2, min_lbl, 0, rank)
                }
                CircuitKey::Wire(wid) => (3, wid.0, 0, rank),
            }
        }
    }
}
