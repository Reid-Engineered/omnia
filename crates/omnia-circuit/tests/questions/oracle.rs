//! Independent ground-truth oracle for the C2.4 circuit question set (`context-plan.md` section 10).
//!
//! Every function here computes answers directly from `&Doc` and `&SymbolLibrary` (never reading
//! rendered circuit views), using only `BTreeMap` / `BTreeSet` / `Vec` (`CINV10`).

use std::collections::{BTreeMap, BTreeSet};

use omnia_circuit::{SymbolClass, cmp_natural};
use omnia_doc::{Doc, NetId, ParamValue, Part, PartId, PinRole, WireId};
use omnia_symbols::SymbolLibrary;

/// Pin membership record computed directly from `&Doc` and `&SymbolLibrary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OraclePinMember {
    pub part_id: PartId,
    pub pin_idx: u32,
    pub designator: String,
    pub pin_number: String,
    pub pin_line_label: String,
}

/// Rail net summary computed directly from `&Doc` and `&SymbolLibrary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OracleRail {
    pub net_id: NetId,
    pub name: String,
    pub kind: &'static str,
    pub pin_count: usize,
    pub is_ground_ref: bool,
    pub member_designators: BTreeSet<String>,
}

/// Complete independent snapshot of a document's circuit facts computed directly from `Doc`.
#[derive(Debug, Clone)]
pub struct DocOracle {
    pub part_count: usize,
    pub pin_count: usize,
    pub net_count: usize,
    pub parts_by_des: BTreeMap<String, Vec<PartId>>,
    pub net_pins: BTreeMap<NetId, Vec<OraclePinMember>>,
    pub net_names: BTreeMap<NetId, String>,
    pub net_keys: BTreeMap<NetId, String>,
    pub rails: Vec<OracleRail>,
    pub unconnected_pins: Vec<OraclePinMember>,
    pub has_declared_ground: bool,
}

impl DocOracle {
    pub fn build(doc: &Doc, symbols: &SymbolLibrary) -> Self {
        let mut parts_by_des: BTreeMap<String, Vec<PartId>> = BTreeMap::new();
        let mut net_pins: BTreeMap<NetId, Vec<OraclePinMember>> = BTreeMap::new();
        let mut net_labels: BTreeMap<NetId, BTreeSet<String>> = BTreeMap::new();
        let mut net_has_ground_sym: BTreeSet<NetId> = BTreeSet::new();
        let mut net_has_power_rail_sym: BTreeSet<NetId> = BTreeSet::new();
        let mut net_has_ground_role: BTreeSet<NetId> = BTreeSet::new();
        let mut net_has_power_role: BTreeSet<NetId> = BTreeSet::new();
        let mut net_has_zero_label: BTreeSet<NetId> = BTreeSet::new();
        let mut net_min_wire: BTreeMap<NetId, WireId> = BTreeMap::new();
        let mut all_nets: BTreeSet<NetId> = BTreeSet::new();
        let mut part_count = 0usize;
        let mut pin_count = 0usize;

        for (wid, _) in doc.wires() {
            if let Some(nid) = doc.net_of(wid) {
                all_nets.insert(nid);
                net_min_wire
                    .entry(nid)
                    .and_modify(|min| {
                        if wid.0 < min.0 {
                            *min = wid;
                        }
                    })
                    .or_insert(wid);
            }
        }

        for (_lid, label) in doc.labels() {
            if let Some(nid) = doc.net_at(label.at) {
                all_nets.insert(nid);
                net_labels
                    .entry(nid)
                    .or_default()
                    .insert(label.text.as_ref().to_owned());
                if label.text.as_ref() == "0" {
                    net_has_zero_label.insert(nid);
                }
            }
        }

        for (pid, part) in doc.parts() {
            part_count += 1;
            parts_by_des
                .entry(part.designator.as_ref().to_owned())
                .or_default()
                .push(pid);

            let sym_def = symbols.try_get(part.symbol);
            let sym_class = sym_def.map_or(SymbolClass::Component, |d| d.class);
            let pins = doc.pins(pid).expect("live part has pins");
            for (idx, &at) in pins.iter().enumerate() {
                pin_count += 1;
                let nid = doc.net_at(at).expect("live pin belongs to a net");
                all_nets.insert(nid);

                match sym_class {
                    SymbolClass::Ground => {
                        net_has_ground_sym.insert(nid);
                    }
                    SymbolClass::PowerRail => {
                        net_has_power_rail_sym.insert(nid);
                    }
                    _ => {}
                }

                if let Some(role) = pin_role(doc, pid, idx) {
                    match role {
                        PinRole::Ground => {
                            net_has_ground_role.insert(nid);
                        }
                        PinRole::Power => {
                            net_has_power_role.insert(nid);
                        }
                        _ => {}
                    }
                }

                let (pin_num, pin_line_label) = pin_labels(doc, symbols, pid, part, idx);
                net_pins.entry(nid).or_default().push(OraclePinMember {
                    part_id: pid,
                    pin_idx: idx as u32,
                    designator: part.designator.as_ref().to_owned(),
                    pin_number: pin_num,
                    pin_line_label,
                });
            }
        }

        // Canonicalize pin member lists in CD18-compatible anchor order (designator, pin number,
        // world position, part id, pin index).
        for members in net_pins.values_mut() {
            members.sort_by(|a, b| {
                cmp_natural(&a.designator, &b.designator)
                    .then_with(|| cmp_natural(&a.pin_number, &b.pin_number))
                    .then_with(|| {
                        let pa = doc.pins(a.part_id).unwrap()[a.pin_idx as usize];
                        let pb = doc.pins(b.part_id).unwrap()[b.pin_idx as usize];
                        (pa.x, pa.y).cmp(&(pb.x, pb.y))
                    })
                    .then_with(|| a.part_id.0.cmp(&b.part_id.0))
                    .then_with(|| a.pin_idx.cmp(&b.pin_idx))
            });
        }

        let mut net_names: BTreeMap<NetId, String> = BTreeMap::new();
        let mut net_keys: BTreeMap<NetId, String> = BTreeMap::new();
        let mut rails = Vec::new();
        let mut unconnected_pins = Vec::new();

        for &nid in &all_nets {
            let labels = net_labels.get(&nid);
            let members = net_pins.get(&nid).map(Vec::as_slice).unwrap_or(&[]);

            let (name, key) = if let Some(first_label) = labels.and_then(|s| s.iter().next()) {
                (first_label.clone(), format_ck9_net_label(first_label))
            } else if let Some(anchor) = members.first() {
                (
                    format!("N({}.{})", anchor.designator, anchor.pin_number),
                    format!("net:pin:{}.{}", anchor.part_id.0, anchor.pin_idx),
                )
            } else {
                let min_wid = net_min_wire
                    .get(&nid)
                    .expect("wire-only net has at least one wire");
                (
                    format!("N(wire:{})", nid.0),
                    format!("net:wire:{}", min_wid.0),
                )
            };
            net_names.insert(nid, name.clone());
            net_keys.insert(nid, key);

            let is_ground_ref =
                net_has_ground_sym.contains(&nid) || net_has_zero_label.contains(&nid);
            let is_ground_heuristic =
                labels.is_some_and(|s| s.iter().any(|l| is_ground_hint_name(l)));
            let is_ground =
                is_ground_ref || net_has_ground_role.contains(&nid) || is_ground_heuristic;
            let is_power = !is_ground
                && (net_has_power_rail_sym.contains(&nid) || net_has_power_role.contains(&nid));

            if is_ground || is_power {
                let member_designators: BTreeSet<String> =
                    members.iter().map(|m| m.designator.clone()).collect();
                rails.push(OracleRail {
                    net_id: nid,
                    name,
                    kind: if is_ground { "ground" } else { "power" },
                    pin_count: members.len(),
                    is_ground_ref,
                    member_designators,
                });
            }

            if members.len() == 1 {
                let lone = &members[0];
                let is_nc =
                    pin_role(doc, lone.part_id, lone.pin_idx as usize) == Some(PinRole::NoConnect);
                if !is_nc {
                    unconnected_pins.push(lone.clone());
                }
            }
        }

        let has_declared_ground = !net_has_ground_sym.is_empty() || !net_has_zero_label.is_empty();

        Self {
            part_count,
            pin_count,
            net_count: all_nets.len(),
            parts_by_des,
            net_pins,
            net_names,
            net_keys,
            rails,
            unconnected_pins,
            has_declared_ground,
        }
    }

    pub fn unique_part(&self, designator: &str) -> PartId {
        let ids = self
            .parts_by_des
            .get(designator)
            .unwrap_or_else(|| panic!("oracle: missing part designator {designator}"));
        assert_eq!(
            ids.len(),
            1,
            "oracle: expected unique part for {designator}, found {}",
            ids.len()
        );
        ids[0]
    }

    pub fn pin_net(&self, doc: &Doc, part: PartId, pin_idx: usize) -> NetId {
        let at = doc.pins(part).expect("part has pins")[pin_idx];
        doc.net_at(at).expect("pin has net")
    }

    pub fn net_name(&self, net: NetId) -> &str {
        self.net_names
            .get(&net)
            .expect("net exists in oracle")
            .as_str()
    }

    pub fn net_key(&self, net: NetId) -> &str {
        self.net_keys
            .get(&net)
            .expect("net exists in oracle")
            .as_str()
    }

    pub fn other_members_on_pin_net(
        &self,
        doc: &Doc,
        part: PartId,
        pin_idx: usize,
    ) -> (String, Vec<OraclePinMember>) {
        let nid = self.pin_net(doc, part, pin_idx);
        let name = self.net_name(nid).to_owned();
        let others = self
            .net_pins
            .get(&nid)
            .map(|list| {
                list.iter()
                    .filter(|m| !(m.part_id == part && m.pin_idx == pin_idx as u32))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        (name, others)
    }

    pub fn neighbour_parts_of_pin(
        &self,
        doc: &Doc,
        part: PartId,
        pin_idx: usize,
    ) -> (String, BTreeSet<String>) {
        let (name, others) = self.other_members_on_pin_net(doc, part, pin_idx);
        let parts = others
            .into_iter()
            .filter(|m| m.part_id != part)
            .map(|m| m.designator)
            .collect();
        (name, parts)
    }

    pub fn pins_share_net(
        &self,
        doc: &Doc,
        a: (PartId, usize),
        b: (PartId, usize),
    ) -> (bool, Option<String>) {
        let na = self.pin_net(doc, a.0, a.1);
        let nb = self.pin_net(doc, b.0, b.1);
        if na == nb {
            (true, Some(self.net_name(na).to_owned()))
        } else {
            (false, None)
        }
    }

    /// Finds the largest multi-pin net (by pin count, breaking ties by net name) on a generated
    /// sheet so generated-sheet incidence/neighbour/equivalence questions target real multi-pin
    /// nets computed directly from `Doc`.
    pub fn largest_multi_pin_net(&self) -> Option<(NetId, String, Vec<OraclePinMember>)> {
        let mut best: Option<(NetId, String, Vec<OraclePinMember>)> = None;
        for (&nid, members) in &self.net_pins {
            if members.len() < 2 {
                continue;
            }
            let name = self.net_name(nid).to_owned();
            let replace = match &best {
                None => true,
                Some((_, best_name, best_members)) => {
                    members.len() > best_members.len()
                        || (members.len() == best_members.len() && name < *best_name)
                }
            };
            if replace {
                best = Some((nid, name, members.clone()));
            }
        }
        best
    }
}

/// Independent `PD6` effective value computation directly from `Doc`.
pub fn effective_value(doc: &Doc, part_id: PartId) -> String {
    let part = doc.part(part_id).expect("part exists");
    if let Some(def) = doc.part_def_id(part_id).and_then(|id| doc.part_def(id))
        && let Some(primary) = def.primary_param.as_deref()
        && let Some(val) = doc.resolved_param(part_id, primary)
    {
        return match val {
            ParamValue::Real { raw, .. } => raw.as_ref().to_owned(),
            ParamValue::Enum(s) | ParamValue::Text(s) => s.as_ref().to_owned(),
            ParamValue::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
            ParamValue::Int(n) => n.to_string(),
        };
    }
    part.value.as_ref().to_owned()
}

/// Resolves pin role from embedded definition, if any.
pub fn pin_role(doc: &Doc, part_id: PartId, pin_idx: usize) -> Option<PinRole> {
    doc.part_def_id(part_id)
        .and_then(|id| doc.part_def(id))
        .filter(|def| !def.pins.is_empty())
        .and_then(|def| def.pins.get(pin_idx))
        .map(|p| p.role)
}

/// Resolves `(pin_number, pin_line_label)` matching C3.1 (`name` when present, else `number`).
pub fn pin_labels(
    doc: &Doc,
    symbols: &SymbolLibrary,
    part_id: PartId,
    part: &Part,
    pin_idx: usize,
) -> (String, String) {
    if let Some(def) = doc.part_def_id(part_id).and_then(|id| doc.part_def(id))
        && let Some(ep) = def.pins.get(pin_idx)
    {
        let num = ep.number.as_ref().to_owned();
        let line = if ep.name.is_empty() {
            num.clone()
        } else {
            ep.name.as_ref().to_owned()
        };
        return (num, line);
    }
    let num = symbols
        .try_get(part.symbol)
        .and_then(|d| d.pins.get(pin_idx))
        .map(|p| p.number.to_owned())
        .unwrap_or_else(|| format!("#{pin_idx}"));
    (num.clone(), num)
}

fn format_ck9_net_label(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 6);
    out.push_str("net:\"");
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn is_ground_hint_name(text: &str) -> bool {
    let lower: String = text
        .bytes()
        .map(|b| b.to_ascii_lowercase() as char)
        .collect();
    matches!(lower.as_str(), "gnd" | "agnd" | "dgnd" | "pgnd" | "vss")
}
