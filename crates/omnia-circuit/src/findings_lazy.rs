//! Tier 2 findings (`CD11`, `CK5`, `CB7`, section 9.4): traversals across components, computed
//! lazily on the first request after a revision and cached for that revision.
//!
//! The four rules (`dc_path.none`, `power.via_capacitor_only`, `ground.fragmented`,
//! `source_loop`) read a conduction model that is derived here, per request, from each part's
//! embedded definition (`PD5`, `XD5`) and the circuit's pin roles and nets. Nothing is stored in
//! the incremental columns, so `Circuit::update` and `CB1` are untouched, and nothing edits the
//! document (`CD1`, `CINV1`).
//!
//! # Conduction model (section 9.4)
//!
//! * **DC edge** (the two nets are one DC component): a resistor, an inductor, a switch's
//!   switched pair, every terminal of a potentiometer, the output pair of an independent or
//!   voltage-controlled/current-controlled voltage source, the control pair of a
//!   current-controlled source (a zero-volt ammeter), and a `Rail` terminal to the reference.
//!   A `.model` binding conducts between all of its terminals except a capacitor (`C`), and
//!   except a MOSFET gate (`M`, terminal 1).
//! * **Capacitor edge**: a capacitor primitive or `C` model. It is not a DC edge.
//! * **No edge**: independent and controlled current sources and the sensing pair of a
//!   voltage-controlled source.
//! * **Unknown**: a `.subckt` binding, a definition without a simulation binding and a part
//!   without a definition conduct between all of their pins that are not `no_connect`, so the
//!   rules never report what the engine cannot classify.
//!
//! Every net carrying declared ground evidence (`CK4`) is one node, the reference ("node 0",
//! `SQ3`).

use std::fmt::Write as _;

use omnia_doc::{Doc, DocLineage, EmbeddedSimBinding, PrimitiveKind};
use omnia_symbols::SymbolLibrary;

use crate::{
    bindings::Stale,
    findings::{Findings, cmp_finding_items_with_circuit, cmp_part_canonical},
    graph::{Circuit, EvidenceTier, NetKind, NetRow, PartRow, PinRole},
    view::findings::{FindingItem, FindingSeverity},
};

/// The Tier 2 findings computed for one `(lineage, revision)` state (`CD11`, `CB7`).
#[derive(Debug, Clone)]
pub(crate) struct Tier2Cache {
    pub(crate) lineage: DocLineage,
    pub(crate) revision: u64,
    pub(crate) items: Vec<FindingItem>,
}

/// Tier 2 rule ids and defaults (section 9.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    DcPathNone,
    GroundFragmented,
    PowerViaCapacitorOnly,
    SourceLoop,
}

impl Rule {
    const fn id(self) -> &'static str {
        match self {
            Self::DcPathNone => "dc_path.none",
            Self::GroundFragmented => "ground.fragmented",
            Self::PowerViaCapacitorOnly => "power.via_capacitor_only",
            Self::SourceLoop => "source_loop",
        }
    }

    const fn severity(self) -> FindingSeverity {
        match self {
            Self::SourceLoop => FindingSeverity::Error,
            Self::DcPathNone | Self::GroundFragmented | Self::PowerViaCapacitorOnly => {
                FindingSeverity::Warning
            }
        }
    }

    fn item(self, evidence: EvidenceTier, handles: Vec<String>) -> FindingItem {
        FindingItem {
            id: self.id().to_owned(),
            tier: 2,
            severity: self.severity(),
            evidence,
            handles,
        }
    }
}

/// Disjoint sets over net rows plus one virtual reference node; the lowest index is the root, so
/// the structure never depends on call order.
#[derive(Clone)]
struct Sets {
    parent: Vec<u32>,
}

impl Sets {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..u32::try_from(len).expect("net overflow")).collect(),
        }
    }

    fn find(&mut self, mut x: u32) -> u32 {
        while self.parent[x as usize] != x {
            let up = self.parent[self.parent[x as usize] as usize];
            self.parent[x as usize] = up;
            x = up;
        }
        x
    }

    fn union(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            let (lo, hi) = if a < b { (a, b) } else { (b, a) };
            self.parent[hi as usize] = lo;
        }
    }
}

/// Edges and source marks gathered in one pass over the parts.
#[derive(Default)]
struct Topology {
    /// Passive conducting pairs (`u32` net rows).
    dc: Vec<(u32, u32)>,
    /// Conducting pairs inside a voltage source (a rail's second end is the reference node).
    dc_source: Vec<(u32, u32)>,
    /// Capacitor pairs with the part that carries them.
    caps: Vec<(u32, u32, PartRow)>,
    /// Ideal independent voltage sources: `(a, b, part)`; a rail is `(net, node0, part)`.
    sources: Vec<(u32, u32, PartRow)>,
    /// Nets a source drives: an `output` pin, a source terminal or a rail.
    driven: Vec<u32>,
}

impl Circuit {
    /// Tier 2 findings at the current revision (`CD11`, `CB7`, section 9.4), computed on the first
    /// request after a revision and cached until the next one.
    ///
    /// Refuses with [`Stale`] unless `(self.lineage(), self.revision())` equals the document's,
    /// as [`Circuit::bindings`] does: the traversals read each part's embedded definition, which
    /// the circuit does not keep. A repeated request at the same revision allocates nothing.
    /// Tier 2 is not part of [`Circuit::all_findings`] or of the `findings` view's counts; those
    /// stay at `tier2: 0` until a view task wires this call in.
    pub fn tier2_findings(
        &mut self,
        doc: &Doc,
        symbols: &SymbolLibrary,
    ) -> Result<Findings<'_>, Stale> {
        let stale = Stale {
            circuit_lineage: self.lineage(),
            circuit_revision: self.revision(),
            doc_lineage: doc.lineage(),
            doc_revision: doc.revision(),
        };
        if stale.circuit_lineage != stale.doc_lineage
            || stale.circuit_revision != stale.doc_revision
        {
            return Err(stale);
        }
        let fresh = self
            .tier0
            .tier2
            .as_ref()
            .is_some_and(|c| c.lineage == self.lineage && c.revision == self.revision);
        if !fresh {
            let items = self.compute_tier2(doc, symbols);
            self.tier0.tier2 = Some(Tier2Cache {
                lineage: self.lineage,
                revision: self.revision,
                items,
            });
        }
        let cache = self.tier0.tier2.as_ref().expect("tier 2 cache is set");
        Ok(Findings::new(cache.revision, &cache.items))
    }

    /// The revision the cached Tier 2 findings were computed at, if any (`CB7`).
    #[inline]
    pub fn tier2_cached_revision(&self) -> Option<u64> {
        self.tier0.tier2.as_ref().map(|c| c.revision)
    }

    fn compute_tier2(&self, doc: &Doc, symbols: &SymbolLibrary) -> Vec<FindingItem> {
        let net_len = self.net_live.len();
        let node0 = u32::try_from(net_len).expect("net overflow");
        let topo = self.gather_topology(doc, node0);
        let has_reference = self.net_rows().any(|row| self.net_is_ground_reference(row));

        // The reference is one node: every declared-ground net is unioned into it.
        let mut dc = Sets::new(net_len + 1);
        for row in self.net_rows() {
            if self.net_is_ground_reference(row) {
                dc.union(row.0, node0);
            }
        }
        let mut loops = dc.clone();
        for &(a, b) in topo.dc.iter().chain(&topo.dc_source) {
            dc.union(a, b);
        }

        let mut items = Vec::new();
        if has_reference {
            self.dc_path_none(&mut dc, node0, &mut items);
        }
        self.power_via_capacitor_only(doc, symbols, node0, &topo, &mut items);
        self.ground_fragmented(&mut dc, &mut items);
        self.source_loops(doc, symbols, &mut loops, &topo, &mut items);

        items.sort_by(|a, b| cmp_finding_items_with_circuit(self, doc, symbols, a, b));
        items
    }

    fn gather_topology(&self, doc: &Doc, node0: u32) -> Topology {
        let mut topo = Topology::default();
        let mut pins: Vec<u32> = Vec::new();
        for part_row in self.part_rows() {
            let part = self.part_id(part_row);
            let net_at = |terminals: &[u16], i: usize| -> Option<u32> {
                let pin = u32::from(*terminals.get(i)?);
                let row = self.pin_row(part, pin)?;
                Some(self.pin_net_row(row).0)
            };
            // An `output` pin drives its net whatever the part's binding.
            for pin in self.part_pin_rows(part_row) {
                if self.pin_role(pin) == PinRole::Output {
                    topo.driven.push(self.pin_net_row(pin).0);
                }
            }
            let sim = doc
                .part_def_id(part)
                .and_then(|id| doc.part_def(id))
                .map(|def| &def.sim);
            match sim {
                Some(EmbeddedSimBinding::Primitive { kind, terminals }) => {
                    let t = |i: usize| net_at(terminals, i);

                    match kind {
                        PrimitiveKind::Resistor | PrimitiveKind::Inductor => {
                            push_pair(&mut topo.dc, t(0), t(1))
                        }
                        PrimitiveKind::Switch => push_pair(&mut topo.dc, t(0), t(1)),
                        PrimitiveKind::Potentiometer => {
                            push_pair(&mut topo.dc, t(0), t(1));
                            push_pair(&mut topo.dc, t(0), t(2));
                        }
                        PrimitiveKind::Capacitor => {
                            if let (Some(a), Some(b)) = (t(0), t(1)) {
                                topo.caps.push((a, b, part_row));
                            }
                        }
                        PrimitiveKind::VSource => {
                            if let (Some(a), Some(b)) = (t(0), t(1)) {
                                topo.dc_source.push((a, b));
                                topo.sources.push((a, b, part_row));
                                topo.driven.extend([a, b]);
                            }
                        }
                        PrimitiveKind::Vcvs => {
                            if let (Some(a), Some(b)) = (t(0), t(1)) {
                                topo.dc_source.push((a, b));
                                topo.driven.extend([a, b]);
                            }
                        }
                        PrimitiveKind::Ccvs => {
                            if let (Some(a), Some(b)) = (t(0), t(1)) {
                                topo.dc_source.push((a, b));
                                topo.driven.extend([a, b]);
                            }
                            push_pair(&mut topo.dc, t(2), t(3));
                        }
                        PrimitiveKind::Cccs => push_pair(&mut topo.dc, t(2), t(3)),
                        PrimitiveKind::ISource | PrimitiveKind::Vccs | PrimitiveKind::Ground => {}
                        PrimitiveKind::Rail => {
                            if let Some(a) = t(0) {
                                topo.dc_source.push((a, node0));
                                topo.sources.push((a, node0, part_row));
                                topo.driven.push(a);
                            }
                        }
                    }
                }
                Some(EmbeddedSimBinding::Model {
                    spice_prefix,
                    terminals,
                    ..
                }) => match spice_prefix.to_ascii_uppercase() {
                    'C' => {
                        if let (Some(a), Some(b)) = (net_at(terminals, 0), net_at(terminals, 1)) {
                            topo.caps.push((a, b, part_row));
                        }
                    }
                    'M' => {
                        // Drain, source and bulk conduct; the gate is insulated.
                        let first = net_at(terminals, 0);
                        for i in [2, 3] {
                            if let (Some(a), Some(b)) = (first, net_at(terminals, i)) {
                                topo.dc.push((a, b));
                            }
                        }
                    }
                    _ => union_terminals(self, part, terminals, &mut topo.dc),
                },
                Some(EmbeddedSimBinding::Subckt { terminals, .. }) => {
                    union_terminals(self, part, terminals, &mut topo.dc);
                }
                Some(EmbeddedSimBinding::None) | None => {
                    pins.clear();
                    pins.extend(
                        self.part_pin_rows(part_row)
                            .filter(|&pin| self.pin_role(pin) != PinRole::NoConnect)
                            .map(|pin| self.pin_net_row(pin).0),
                    );
                    if let Some((&first, rest)) = pins.split_first() {
                        topo.dc.extend(rest.iter().map(|&n| (first, n)));
                    }
                }
            }
        }
        topo
    }

    /// `dc_path.none`: a set of nets with no DC path to the reference (section 9.4). One finding
    /// per such DC component; its handles are the component's nets with at least two pins, in
    /// `CD18` net order. Needs declared ground evidence, otherwise `ground.missing` speaks.
    fn dc_path_none(&self, dc: &mut Sets, node0: u32, items: &mut Vec<FindingItem>) {
        let reference = dc.find(node0);
        let mut slot_of_root: Vec<u32> = vec![u32::MAX; self.net_live.len() + 1];
        let mut groups: Vec<Vec<String>> = Vec::new();
        for row in self.net_rows() {
            if self.net_pin_rows(row).len() < 2 {
                continue;
            }
            let root = dc.find(row.0);
            if root == reference {
                continue;
            }
            let slot = &mut slot_of_root[root as usize];
            if *slot == u32::MAX {
                *slot = u32::try_from(groups.len()).expect("finding overflow");
                groups.push(Vec::new());
            }
            groups[*slot as usize].push(self.net_handle(row));
        }
        for handles in groups {
            items.push(Rule::DcPathNone.item(EvidenceTier::Exact, handles));
        }
    }

    /// `power.via_capacitor_only`: a `power` net whose passive DC component holds no source, while
    /// the component joined to a source through capacitors does (section 9.4). The reference is a
    /// barrier: no edge through a declared-ground net counts, so a load to ground never makes a
    /// net look driven and a bypass capacitor never feeds one. A voltage source is not a
    /// conductor here; it marks the nets it drives.
    fn power_via_capacitor_only(
        &self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        node0: u32,
        topo: &Topology,
        items: &mut Vec<FindingItem>,
    ) {
        if topo.caps.is_empty() {
            return;
        }
        let net_len = self.net_live.len() + 1;
        let barrier = |net: u32| net == node0 || self.net_is_ground_reference(NetRow(net));
        let mut passive = Sets::new(net_len);
        for &(a, b) in &topo.dc {
            if !barrier(a) && !barrier(b) {
                passive.union(a, b);
            }
        }
        let mut has_source = vec![false; net_len];
        for &net in &topo.driven {
            if !barrier(net) {
                let root = passive.find(net);
                has_source[root as usize] = true;
            }
        }
        let mut closure = passive.clone();
        for &(a, b, _) in &topo.caps {
            if !barrier(a) && !barrier(b) {
                closure.union(a, b);
            }
        }
        let mut closure_has_source = vec![false; net_len];
        for (root, _) in has_source.iter().enumerate().filter(|&(_, &set)| set) {
            let r = closure.find(u32::try_from(root).expect("net overflow"));
            closure_has_source[r as usize] = true;
        }
        for row in self.net_rows() {
            if self.net_kind(row) != NetKind::Power
                || self.net_pin_rows(row).is_empty()
                || barrier(row.0)
            {
                continue;
            }
            let root = passive.find(row.0);
            if has_source[root as usize] || !closure_has_source[closure.find(root) as usize] {
                continue;
            }
            let mut feeders: Vec<PartRow> = topo
                .caps
                .iter()
                .filter_map(|&(a, b, part)| {
                    if barrier(a) || barrier(b) {
                        return None;
                    }
                    ((passive.find(a) == root) != (passive.find(b) == root)).then_some(part)
                })
                .collect();
            feeders.sort_unstable_by(|&a, &b| cmp_part_canonical(self, doc, symbols, a, b));
            feeders.dedup();
            let mut handles = vec![self.net_handle(row)];
            handles.extend(feeders.into_iter().map(|part| self.part_handle(part)));
            let evidence = if self.net_kind_evidence(row) == EvidenceTier::Heuristic {
                EvidenceTier::Heuristic
            } else {
                EvidenceTier::Exact
            };
            items.push(Rule::PowerViaCapacitorOnly.item(evidence, handles));
        }
    }

    /// `ground.fragmented`: nets of kind `ground` that fall into more than one DC component
    /// (section 9.4). One finding per sheet, naming the lowest `CD18` ground net of each
    /// component. Declared ground nets are one node, so Ground symbols alone never fragment.
    fn ground_fragmented(&self, dc: &mut Sets, items: &mut Vec<FindingItem>) {
        let mut seen_root: Vec<bool> = vec![false; self.net_live.len() + 1];
        let mut handles = Vec::new();
        let mut heuristic = false;
        for row in self.net_rows() {
            if self.net_kind(row) != NetKind::Ground || self.net_pin_rows(row).is_empty() {
                continue;
            }
            let root = dc.find(row.0) as usize;
            if !std::mem::replace(&mut seen_root[root], true) {
                heuristic |= self.net_kind_evidence(row) == EvidenceTier::Heuristic;
                handles.push(self.net_handle(row));
            }
        }
        if handles.len() > 1 {
            let evidence = if heuristic {
                EvidenceTier::Heuristic
            } else {
                EvidenceTier::Exact
            };
            items.push(Rule::GroundFragmented.item(evidence, handles));
        }
    }

    /// `source_loop`: independent voltage sources and rails that form a loop, with the reference
    /// as one node (section 9.4, `ERC004` where the predicates coincide). The sources on a loop
    /// are exactly the non-bridge edges of the source graph; a bridgeless group of them is one
    /// finding, so the result never depends on the order the sources are visited in.
    fn source_loops(
        &self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        sets: &mut Sets,
        topo: &Topology,
        items: &mut Vec<FindingItem>,
    ) {
        if topo.sources.is_empty() {
            return;
        }
        let node_len = self.net_live.len() + 1;
        let edges: Vec<(u32, u32, PartRow)> = topo
            .sources
            .iter()
            .map(|&(a, b, part)| (sets.find(a), sets.find(b), part))
            .collect();
        let cyclic = non_bridge_edges(node_len, &edges);
        let mut groups = Sets::new(node_len);
        for (&(a, b, _), &on_loop) in edges.iter().zip(&cyclic) {
            if on_loop {
                groups.union(a, b);
            }
        }
        let mut slot_of_root: Vec<u32> = vec![u32::MAX; node_len];
        let mut parts: Vec<Vec<PartRow>> = Vec::new();
        for (&(a, _, part), &on_loop) in edges.iter().zip(&cyclic) {
            if !on_loop {
                continue;
            }
            let slot = &mut slot_of_root[groups.find(a) as usize];
            if *slot == u32::MAX {
                *slot = u32::try_from(parts.len()).expect("finding overflow");
                parts.push(Vec::new());
            }
            parts[*slot as usize].push(part);
        }
        for mut group in parts {
            group.sort_unstable_by(|&a, &b| cmp_part_canonical(self, doc, symbols, a, b));
            group.dedup();
            let handles = group.into_iter().map(|p| self.part_handle(p)).collect();
            items.push(Rule::SourceLoop.item(EvidenceTier::Exact, handles));
        }
    }

    fn net_handle(&self, row: NetRow) -> String {
        let mut handle = String::with_capacity(32);
        let _ = write!(handle, "{}", self.net_key(row));
        handle
    }

    fn part_handle(&self, row: PartRow) -> String {
        format!("part:{}", self.part_id(row).0)
    }
}

fn push_pair(out: &mut Vec<(u32, u32)>, a: Option<u32>, b: Option<u32>) {
    if let (Some(a), Some(b)) = (a, b) {
        out.push((a, b));
    }
}

/// Unions every terminal of a part into the first (an element whose inside is unknown or
/// conducts everywhere).
fn union_terminals(
    circuit: &Circuit,
    part: omnia_doc::PartId,
    terminals: &[u16],
    out: &mut Vec<(u32, u32)>,
) {
    let mut first = None;
    for &t in terminals {
        let Some(pin) = circuit.pin_row(part, u32::from(t)) else {
            continue;
        };
        let net = circuit.pin_net_row(pin).0;
        match first {
            None => first = Some(net),
            Some(f) => out.push((f, net)),
        }
    }
}

/// For each edge of the multigraph over `0..nodes`, whether it lies on a cycle: a self-loop, a
/// parallel edge or any edge that is not a bridge. Iterative lowlink search over a CSR
/// adjacency, so a long chain of sources cannot overflow the stack.
fn non_bridge_edges(nodes: usize, edges: &[(u32, u32, PartRow)]) -> Vec<bool> {
    let mut start = vec![0u32; nodes + 1];
    for &(a, b, _) in edges {
        if a != b {
            start[a as usize + 1] += 1;
            start[b as usize + 1] += 1;
        }
    }
    for i in 0..nodes {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut adjacency = vec![(0u32, 0u32); start[nodes] as usize];
    for (id, &(a, b, _)) in edges.iter().enumerate() {
        if a != b {
            let id = u32::try_from(id).expect("edge overflow");
            adjacency[fill[a as usize] as usize] = (b, id);
            fill[a as usize] += 1;
            adjacency[fill[b as usize] as usize] = (a, id);
            fill[b as usize] += 1;
        }
    }

    let mut cyclic: Vec<bool> = edges.iter().map(|&(a, b, _)| a == b).collect();
    let mut bridge = vec![false; edges.len()];
    let mut discovery = vec![u32::MAX; nodes];
    let mut low = vec![0u32; nodes];
    let mut next_edge = start[..nodes].to_vec();
    let mut clock = 0u32;
    // (node, edge id used to reach it)
    let mut stack: Vec<(u32, u32)> = Vec::new();
    for root in 0..nodes {
        if discovery[root] != u32::MAX || start[root] == start[root + 1] {
            continue;
        }
        discovery[root] = clock;
        low[root] = clock;
        clock += 1;
        stack.push((u32::try_from(root).expect("net overflow"), u32::MAX));
        while let Some(&(node, via)) = stack.last() {
            let n = node as usize;
            if next_edge[n] < start[n + 1] {
                let (to, id) = adjacency[next_edge[n] as usize];
                next_edge[n] += 1;
                if id == via {
                    continue;
                }
                let t = to as usize;
                if discovery[t] == u32::MAX {
                    discovery[t] = clock;
                    low[t] = clock;
                    clock += 1;
                    stack.push((to, id));
                } else {
                    low[n] = low[n].min(discovery[t]);
                }
            } else {
                stack.pop();
                if let Some(&(parent, _)) = stack.last() {
                    let p = parent as usize;
                    low[p] = low[p].min(low[n]);
                    if low[n] > discovery[p] {
                        bridge[via as usize] = true;
                    }
                }
            }
        }
    }
    for (id, &(a, b, _)) in edges.iter().enumerate() {
        if a != b {
            cyclic[id] = !bridge[id];
        }
    }
    cyclic
}
