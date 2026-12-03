//! Mapping `risc-c` errors through `CircuitIr` and `SourceMap` into typed `SimError` (`SD13`).

use std::collections::{BTreeMap, BTreeSet};

use omnia_doc::PartId;
use omnia_sim::{
    CircuitIr, DeviceIdx, DeviceKind, NodeId, ProbeSpec, ProbeTarget, ResolvedProbeTarget,
    SimError, SimNodeDiagnostic, SimPhase, SourceMap,
};
use risc_c::RunError;

/// Maps a [`risc_c::RunError`] to a typed [`SimError`], using `ir`, `probes`, and an optional
/// [`SourceMap`] to attribute offending schematic nets and parts (`SD13`).
pub fn map_run_error(
    err: &RunError,
    ir: &CircuitIr,
    probes: &[ProbeSpec],
    source_map: Option<&SourceMap>,
) -> SimError {
    match err {
        RunError::Parse(_) => SimError::InvalidRequest("netlist rejected by RIS-C parser"),
        RunError::NoAnalyses => SimError::InvalidRequest("no analysis declared"),
        RunError::Compile(core_err) => map_core_error(
            core_err,
            SimPhase::OperatingPoint,
            None,
            ir,
            probes,
            source_map,
        ),
        RunError::Analysis { kind, source, .. } => {
            let phase = match *kind {
                "op" => SimPhase::OperatingPoint,
                "dc" => SimPhase::Dc,
                "ac" => SimPhase::Ac,
                "tran" => SimPhase::Transient,
                _ => SimPhase::OperatingPoint,
            };
            map_core_error(source, phase, None, ir, probes, source_map)
        }
    }
}

/// Maps a [`risc_c::Error`] to a typed [`SimError`], attributing schematic nets and parts via
/// `ir`, `probes`, and `source_map` (`SD13`).
pub fn map_core_error(
    err: &risc_c::Error,
    phase: SimPhase,
    step_t: Option<f64>,
    ir: &CircuitIr,
    probes: &[ProbeSpec],
    source_map: Option<&SourceMap>,
) -> SimError {
    match err {
        risc_c::Error::Cancelled => SimError::Cancelled,
        risc_c::Error::TimeStep { time, .. } => SimError::TimestepTooSmall { t: *time },
        risc_c::Error::Singular(msg) => SimError::SingularMatrix {
            nodes: collect_node_diagnostics(Some(msg), ir, probes, source_map, true),
        },
        risc_c::Error::Convergence { signal, .. } => SimError::NoConvergence {
            phase,
            step_t,
            nodes: unsettled_diagnostics(signal, ir, probes, source_map),
        },
        risc_c::Error::NonFinite(msg) => SimError::NoConvergence {
            phase,
            step_t,
            nodes: collect_node_diagnostics(Some(msg), ir, probes, source_map, false),
        },
        risc_c::Error::Circuit(_) => SimError::InvalidRequest("circuit rejected by RIS-C compiler"),
        risc_c::Error::Analysis(_) => {
            SimError::InvalidRequest("analysis parameters rejected by RIS-C")
        }
    }
}

fn collect_node_diagnostics(
    msg: Option<&str>,
    ir: &CircuitIr,
    probes: &[ProbeSpec],
    source_map: Option<&SourceMap>,
    check_dc_floating: bool,
) -> Vec<SimNodeDiagnostic> {
    let probe_names_by_node = index_probe_names(ir, probes);
    let node_devices = index_node_devices(ir);

    let mut target_nodes: BTreeSet<NodeId> = BTreeSet::new();

    if let Some(msg) = msg {
        let lower = msg.to_ascii_lowercase();
        for (idx, dev) in ir.devices().iter().enumerate() {
            let dev_idx = DeviceIdx::new(idx as u32);
            if contains_identifier(&lower, &dev.spice_name.to_ascii_lowercase()) {
                for node in device_nodes(&dev.kind) {
                    if !node.is_ground() {
                        target_nodes.insert(node);
                    }
                }
                if target_nodes.is_empty()
                    && let Some(sm) = source_map
                {
                    let parts = sm.parts_of_device(dev_idx).to_vec();
                    if !parts.is_empty() {
                        return vec![SimNodeDiagnostic {
                            nets: Vec::new(),
                            parts,
                        }];
                    }
                }
            }
        }
        for &node in node_devices.keys() {
            if !node.is_ground() && contains_identifier(&lower, &node.spice_name()) {
                target_nodes.insert(node);
            }
        }
    }

    if target_nodes.is_empty() && check_dc_floating {
        target_nodes.extend(dc_unreachable_nodes(ir, &node_devices));
        // SD13: generic factorization errors carry no node name. An ideal independent
        // voltage-source loop is structurally singular even when its voltages sum to zero.
        let sources: Vec<_> = ir
            .devices()
            .iter()
            .filter_map(|d| match d.kind {
                DeviceKind::VSource { pos, neg, .. } => Some((pos, neg)),
                _ => None,
            })
            .collect();
        target_nodes.extend(
            source_loop_nodes(&sources)
                .into_iter()
                .filter(|n| !n.is_ground()),
        );
    }

    target_nodes
        .into_iter()
        .filter_map(|node| node_diagnostic(node, &probe_names_by_node, &node_devices, source_map))
        .collect()
}

/// Every net mapped to `node` and every part with a device on it (`SD13`).
fn node_diagnostic(
    node: NodeId,
    probe_names_by_node: &BTreeMap<NodeId, BTreeSet<String>>,
    node_devices: &BTreeMap<NodeId, Vec<DeviceIdx>>,
    source_map: Option<&SourceMap>,
) -> Option<SimNodeDiagnostic> {
    let nets = node_nets(node, probe_names_by_node, source_map);
    let mut parts_map: BTreeMap<u32, PartId> = BTreeMap::new();
    if let Some(sm) = source_map
        && let Some(devs) = node_devices.get(&node)
    {
        for &dev_idx in devs {
            for &part in sm.parts_of_device(dev_idx) {
                parts_map.insert(part.0, part);
            }
        }
    }
    let parts: Vec<PartId> = parts_map.into_values().collect();
    (!nets.is_empty() || !parts.is_empty()).then_some(SimNodeDiagnostic { nets, parts })
}

fn node_nets(
    node: NodeId,
    probe_names_by_node: &BTreeMap<NodeId, BTreeSet<String>>,
    source_map: Option<&SourceMap>,
) -> Vec<String> {
    let mut nets: Vec<String> = Vec::new();
    let mut seen_nets: BTreeSet<String> = BTreeSet::new();
    if let Some(names) = probe_names_by_node.get(&node) {
        for name in names {
            if seen_nets.insert(name.clone()) {
                nets.push(name.clone());
            }
        }
    }
    if let Some(sm) = source_map {
        for net_id in sm.nets_of_node(node) {
            let tag = format!("net:{}", net_id.0);
            if seen_nets.insert(tag.clone()) {
                nets.push(tag);
            }
        }
    }
    nets
}

/// Attributes `risc_c::Error::Convergence::signal`, the node voltage the solver could not
/// settle (`SD13`). It is parsed exactly, never matched as free text, because a node inside a
/// subcircuit may share its local name with a top-level node:
///
/// - `v(n3)`, a circuit node: every net and part on it;
/// - `v(q1#0)`, internal to device `q1`, behind its terminal 0: that device's parts and the
///   nets of that terminal;
/// - `v(xu1:gain)`, inside subcircuit instance `xu1`: that instance's parts, naming no net.
///
/// `RIS-C` lower-cases names. Anything unrecognised is attributed to nothing.
fn unsettled_diagnostics(
    signal: &str,
    ir: &CircuitIr,
    probes: &[ProbeSpec],
    source_map: Option<&SourceMap>,
) -> Vec<SimNodeDiagnostic> {
    let Some(name) = signal
        .strip_prefix("v(")
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return Vec::new();
    };
    let probe_names_by_node = index_probe_names(ir, probes);
    let device = |wanted: &str| {
        ir.devices()
            .iter()
            .position(|d| d.spice_name.eq_ignore_ascii_case(wanted))
    };
    let on_device = |idx: usize, terminal: Option<NodeId>| {
        let nets = terminal
            .filter(|node| !node.is_ground())
            .map(|node| node_nets(node, &probe_names_by_node, source_map))
            .unwrap_or_default();
        let parts = source_map
            .map(|sm| sm.parts_of_device(DeviceIdx::new(idx as u32)).to_vec())
            .unwrap_or_default();
        (!nets.is_empty() || !parts.is_empty()).then_some(SimNodeDiagnostic { nets, parts })
    };

    let diagnostic = if let Some((instance, _)) = name.split_once(':') {
        device(instance).and_then(|idx| on_device(idx, None))
    } else if let Some((owner, terminal)) = name.split_once('#') {
        device(owner).and_then(|idx| {
            let node = terminal
                .parse::<usize>()
                .ok()
                .and_then(|t| device_nodes(&ir.devices()[idx].kind).get(t).copied());
            on_device(idx, node)
        })
    } else {
        let node_devices = index_node_devices(ir);
        node_devices
            .keys()
            .find(|node| !node.is_ground() && node.spice_name().eq_ignore_ascii_case(name))
            .and_then(|&node| {
                node_diagnostic(node, &probe_names_by_node, &node_devices, source_map)
            })
    };
    diagnostic.into_iter().collect()
}

fn contains_identifier(haystack: &str, ident: &str) -> bool {
    if ident.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(ident) {
        let abs = start + pos;
        let before_ok = abs == 0 || !is_ident_char(bytes[abs - 1]);
        let after = abs + ident.len();
        let after_ok = after == bytes.len() || !is_ident_char(bytes[after]);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn index_probe_names(ir: &CircuitIr, probes: &[ProbeSpec]) -> BTreeMap<NodeId, BTreeSet<String>> {
    let mut out: BTreeMap<NodeId, BTreeSet<String>> = BTreeMap::new();
    for probe in probes {
        let Some(resolved) = ir
            .probes()
            .iter()
            .find(|rp| rp.name.eq_ignore_ascii_case(&probe.name))
        else {
            continue;
        };
        match (&probe.target, &resolved.target) {
            (ProbeTarget::NetVoltage { net }, ResolvedProbeTarget::NodeVoltage(node))
                if !node.is_ground() =>
            {
                out.entry(*node).or_default().insert(net.clone());
            }
            (
                ProbeTarget::DiffVoltage { pos, neg },
                ResolvedProbeTarget::DiffVoltage {
                    pos: p_node,
                    neg: n_node,
                },
            ) => {
                if !p_node.is_ground() {
                    out.entry(*p_node).or_default().insert(pos.clone());
                }
                if !n_node.is_ground() {
                    out.entry(*n_node).or_default().insert(neg.clone());
                }
            }
            _ => {}
        }
    }
    out
}

fn index_node_devices(ir: &CircuitIr) -> BTreeMap<NodeId, Vec<DeviceIdx>> {
    let mut map: BTreeMap<NodeId, Vec<DeviceIdx>> = BTreeMap::new();
    for (idx, dev) in ir.devices().iter().enumerate() {
        let dev_idx = DeviceIdx::new(idx as u32);
        for node in device_nodes(&dev.kind) {
            map.entry(node).or_default().push(dev_idx);
        }
    }
    map
}

fn device_nodes(kind: &DeviceKind) -> Vec<NodeId> {
    match kind {
        DeviceKind::Resistor { pos, neg, .. }
        | DeviceKind::Capacitor { pos, neg, .. }
        | DeviceKind::Inductor { pos, neg, .. }
        | DeviceKind::VSource { pos, neg, .. }
        | DeviceKind::ISource { pos, neg, .. }
        | DeviceKind::Cccs {
            out_pos: pos,
            out_neg: neg,
            ..
        }
        | DeviceKind::Ccvs {
            out_pos: pos,
            out_neg: neg,
            ..
        } => vec![*pos, *neg],
        DeviceKind::Vcvs {
            out_pos,
            out_neg,
            in_pos,
            in_neg,
            ..
        }
        | DeviceKind::Vccs {
            out_pos,
            out_neg,
            in_pos,
            in_neg,
            ..
        } => vec![*out_pos, *out_neg, *in_pos, *in_neg],
        DeviceKind::Switch {
            sw_pos,
            sw_neg,
            ctrl_pos,
            ctrl_neg,
            ..
        } => vec![*sw_pos, *sw_neg, *ctrl_pos, *ctrl_neg],
        DeviceKind::ModelInstance { nodes, .. } | DeviceKind::SubcktInstance { nodes, .. } => {
            nodes.clone()
        }
    }
}

/// Identifies non-ground nodes without a DC-conducting path to ground (`NodeId::GROUND`).
fn dc_unreachable_nodes(
    ir: &CircuitIr,
    node_devices: &BTreeMap<NodeId, Vec<DeviceIdx>>,
) -> Vec<NodeId> {
    let mut adj: BTreeMap<NodeId, BTreeSet<NodeId>> = BTreeMap::new();
    for dev in ir.devices() {
        let dc_group: Vec<NodeId> = match &dev.kind {
            DeviceKind::Resistor { pos, neg, .. }
            | DeviceKind::Inductor { pos, neg, .. }
            | DeviceKind::VSource { pos, neg, .. }
            | DeviceKind::Cccs {
                out_pos: pos,
                out_neg: neg,
                ..
            }
            | DeviceKind::Ccvs {
                out_pos: pos,
                out_neg: neg,
                ..
            } => vec![*pos, *neg],
            DeviceKind::Vcvs {
                out_pos, out_neg, ..
            }
            | DeviceKind::Vccs {
                out_pos, out_neg, ..
            } => vec![*out_pos, *out_neg],
            DeviceKind::Switch { sw_pos, sw_neg, .. } => vec![*sw_pos, *sw_neg],
            DeviceKind::ModelInstance { nodes, .. } | DeviceKind::SubcktInstance { nodes, .. } => {
                nodes.clone()
            }
            DeviceKind::Capacitor { .. } | DeviceKind::ISource { .. } => Vec::new(),
        };
        for &a in &dc_group {
            for &b in &dc_group {
                if a != b {
                    adj.entry(a).or_default().insert(b);
                }
            }
        }
    }

    let mut visited: BTreeSet<NodeId> = BTreeSet::new();
    let mut queue: Vec<NodeId> = vec![NodeId::GROUND];
    visited.insert(NodeId::GROUND);
    while let Some(cur) = queue.pop() {
        if let Some(neighbors) = adj.get(&cur) {
            for &next in neighbors {
                if visited.insert(next) {
                    queue.push(next);
                }
            }
        }
    }

    node_devices
        .keys()
        .copied()
        .filter(|node| !node.is_ground() && !visited.contains(node))
        .collect()
}

/// Endpoints of non-bridge edges in the independent ideal-source graph. Removing a
/// cycle edge leaves an alternate path between its endpoints. Keep parallel edges distinct,
/// and never include a tree branch merely because it is connected to the loop.
fn source_loop_nodes<T: Copy + Ord>(edges: &[(T, T)]) -> BTreeSet<T> {
    let mut adjacent: BTreeMap<T, Vec<(usize, T)>> = BTreeMap::new();
    for (idx, &(a, b)) in edges.iter().enumerate() {
        adjacent.entry(a).or_default().push((idx, b));
        adjacent.entry(b).or_default().push((idx, a));
    }
    let mut loops = BTreeSet::new();
    for (skip, &(a, b)) in edges.iter().enumerate() {
        let mut seen = BTreeSet::from([a]);
        let mut pending = vec![a];
        while let Some(node) = pending.pop() {
            if node == b {
                loops.extend([a, b]);
                break;
            }
            for &(idx, next) in &adjacent[&node] {
                if idx != skip && seen.insert(next) {
                    pending.push(next);
                }
            }
        }
    }
    loops
}

#[cfg(test)]
mod tests {
    use super::source_loop_nodes;
    use std::collections::BTreeSet;

    #[test]
    fn sd13_voltage_loop_attribution_excludes_tree_branches_and_is_order_independent() {
        let mut edges = vec![(0, 1), (1, 2), (2, 0), (2, 3), (3, 4), (5, 6)];
        let expected = BTreeSet::from([0, 1, 2]);
        assert_eq!(source_loop_nodes(&edges), expected);
        // A fixed non-reversal permutation genuinely interleaves cycle and tree edges.
        let shuffled: Vec<_> = [3, 0, 5, 2, 4, 1].map(|i| edges[i]).into();
        assert_eq!(source_loop_nodes(&shuffled), expected);
        edges.reverse();
        for edge in &mut edges {
            *edge = (edge.1, edge.0);
        }
        assert_eq!(source_loop_nodes(&edges), expected);
    }

    #[test]
    fn sd13_parallel_ideal_sources_and_shorted_source_are_cycles() {
        assert_eq!(
            source_loop_nodes(&[(0, 1), (0, 1), (1, 2)]),
            BTreeSet::from([0, 1])
        );
        assert_eq!(source_loop_nodes(&[(1, 1)]), BTreeSet::from([1]));
        assert!(source_loop_nodes(&[(0, 1), (1, 2)]).is_empty());
    }
}
