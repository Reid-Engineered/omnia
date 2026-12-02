//! Mapping `ngspice` worker errors and stderr diagnostics through `CircuitIr` and `SourceMap`
//! into typed `SimError` (`SD13`, `SINV7`).

use std::collections::{BTreeMap, BTreeSet};

use omnia_doc::PartId;
use omnia_sim::{
    CircuitIr, DeviceIdx, DeviceKind, NodeId, ProbeSpec, ProbeTarget, ResolvedProbeTarget,
    SimError, SimNodeDiagnostic, SimPhase, SourceMap,
};

use crate::protocol::WorkerErrorKind;

/// Context used to attribute `ngspice` solver errors back to schematic nets and parts (`SD13`).
pub struct WorkerErrorContext<'a> {
    pub phase: SimPhase,
    pub step_t: Option<f64>,
    pub ir: &'a CircuitIr,
    pub probes: &'a [ProbeSpec],
    pub raw_to_probe_name: &'a BTreeMap<String, String>,
    pub source_map: Option<&'a SourceMap>,
}

/// Maps a worker error response + captured `ngspice` stderr/stdout diagnostic lines into a typed
/// [`SimError`], attributing schematic nets and parts through `ctx` (`SD13`).
pub fn map_worker_error(
    kind: WorkerErrorKind,
    message: &str,
    detail_lines: &[String],
    ctx: &WorkerErrorContext<'_>,
) -> SimError {
    match kind {
        WorkerErrorKind::Init => SimError::EngineUnavailable,
        WorkerErrorKind::Protocol => SimError::WorkerCrashed,
        WorkerErrorKind::MissingSignal => {
            let trimmed = message.trim();
            let key = trimmed.to_ascii_lowercase();
            let name = ctx
                .raw_to_probe_name
                .get(&key)
                .cloned()
                .unwrap_or_else(|| trimmed.to_owned());
            SimError::MissingSignal { name }
        }
        WorkerErrorKind::Solver => {
            let combined = join_diagnostics(message, detail_lines);
            let lower = combined.to_ascii_lowercase();

            if ctx.phase == SimPhase::Transient
                && (lower.contains("timestep too small") || lower.contains("time step too small"))
            {
                let t = parse_timestep_time(&combined).or(ctx.step_t).unwrap_or(0.0);
                return SimError::TimestepTooSmall { t };
            }

            if lower.contains("singular matrix")
                || lower.contains("check node")
                || lower.contains("check nodes")
                || lower.contains("no dc path to ground")
                || lower.contains("has no dc path")
            {
                return SimError::SingularMatrix {
                    nodes: collect_node_diagnostics(
                        &combined,
                        ctx.ir,
                        ctx.probes,
                        ctx.source_map,
                        true,
                    ),
                };
            }

            if lower.contains("no convergence")
                || lower.contains("failed to converge")
                || lower.contains("gmin stepping failed")
                || lower.contains("source stepping failed")
                || lower.contains("operating point failed")
                || lower.contains("dc solution failed")
                || lower.contains("transient op failed")
                || lower.contains("aborted")
                || lower.contains("controlled exit")
            {
                return SimError::NoConvergence {
                    phase: ctx.phase,
                    step_t: ctx.step_t,
                    nodes: collect_node_diagnostics(
                        &combined,
                        ctx.ir,
                        ctx.probes,
                        ctx.source_map,
                        false,
                    ),
                };
            }

            if lower.contains("syntax")
                || lower.contains("unable to find definition")
                || lower.contains("unknown device")
                || lower.contains("invalid")
                || lower.contains("no such")
            {
                return SimError::InvalidRequest("netlist or analysis rejected by ngspice");
            }

            SimError::NoConvergence {
                phase: ctx.phase,
                step_t: ctx.step_t,
                nodes: collect_node_diagnostics(
                    &combined,
                    ctx.ir,
                    ctx.probes,
                    ctx.source_map,
                    false,
                ),
            }
        }
    }
}

fn join_diagnostics(message: &str, detail_lines: &[String]) -> String {
    let mut out = String::with_capacity(message.len() + detail_lines.len() * 48);
    out.push_str(message);
    for line in detail_lines {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

/// Parses `time = <float>` from ngspice's `"TRAN: Timestep too small; time = 1.23e-05, ..."`.
fn parse_timestep_time(text: &str) -> Option<f64> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.find("time =")?;
    let rest = text[idx + "time =".len()..].trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | 'e' | 'E')))
        .unwrap_or(rest.len());
    let token = &rest[..end];
    let val = token.parse::<f64>().ok()?;
    val.is_finite().then_some(val)
}

fn collect_node_diagnostics(
    msg: &str,
    ir: &CircuitIr,
    probes: &[ProbeSpec],
    source_map: Option<&SourceMap>,
    check_dc_floating: bool,
) -> Vec<SimNodeDiagnostic> {
    let probe_names_by_node = index_probe_names(ir, probes);
    let node_devices = index_node_devices(ir);
    let lower = msg.to_ascii_lowercase();

    let mut target_nodes: BTreeSet<NodeId> = BTreeSet::new();
    let mut ground_only_parts: BTreeMap<u32, PartId> = BTreeMap::new();

    for (idx, dev) in ir.devices().iter().enumerate() {
        let dev_idx = DeviceIdx::new(idx as u32);
        if contains_identifier(&lower, &dev.spice_name.to_ascii_lowercase()) {
            let mut added_non_ground = false;
            for node in device_nodes(&dev.kind) {
                if !node.is_ground() {
                    target_nodes.insert(node);
                    added_non_ground = true;
                }
            }
            if !added_non_ground && let Some(sm) = source_map {
                for &part in sm.parts_of_device(dev_idx) {
                    ground_only_parts.insert(part.0, part);
                }
            }
        }
    }

    for &node in node_devices.keys() {
        if !node.is_ground() && contains_identifier(&lower, &node.spice_name()) {
            target_nodes.insert(node);
        }
    }

    if target_nodes.is_empty() && ground_only_parts.is_empty() && check_dc_floating {
        target_nodes.extend(dc_unreachable_nodes(ir, &node_devices));
    }

    let mut diagnostics = Vec::new();
    for node in target_nodes {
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
        if !nets.is_empty() || !parts.is_empty() {
            diagnostics.push(SimNodeDiagnostic { nets, parts });
        }
    }

    if !ground_only_parts.is_empty() {
        diagnostics.push(SimNodeDiagnostic {
            nets: Vec::new(),
            parts: ground_only_parts.into_values().collect(),
        });
    }

    diagnostics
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ngspice_timestep_too_small_time() {
        let msg = "doAnalyses: TRAN: Timestep too small; time = 1.25e-05, timestep = 1.25e-18: trouble with node \"n2\"";
        assert_eq!(parse_timestep_time(msg), Some(1.25e-5));
    }
}
