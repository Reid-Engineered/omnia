//! Structure recognition: the anchored, step-capped pattern matcher with hub exclusion and
//! local rematch (`CD12`, `CK6`, `CK11`, `CB8`, `CINV8`, `C4.1`).
//!
//! [`Recognition`] lives beside a [`Circuit`], like the [`crate::Journal`]. The host calls
//! [`Recognition::update`] after [`Circuit::update`] has taken the same [`Change`]; it never
//! edits a document (`CD1`, `CINV1`).
//!
//! The matcher runs on the bipartite part-and-net graph. Each search is anchored at a part of
//! the pattern's slot 0 kind (its rarest part kind) and walks only through non-hub nets
//! ([`NetRule::Internal`]); hub nets (`CK7`) are terminals whose kind is read but whose pins are
//! never enumerated. Every pin examined and every pin-to-edge binding attempted is one step; at
//! [`RECOGNITION_STEPS_PER_ANCHOR`] the anchor's search stops, the structures already found are
//! kept, and the anchor is listed in [`Recognition::truncated`].
//!
//! Locality (`CD12`, checked for every pattern by `pattern_is_local`): every non-anchor slot
//! shares an internal (non-hub) net with the anchor, and every net a pattern's extra check reads
//! is an internal net of the anchor. So every part of a structure is within two part–net hops of
//! its anchor and every net within three ([`crate::PATTERN_RADIUS_HOPS`], `CK11`). After an edit
//! the *core* is every changed part plus every part on a changed net, and the anchors to rematch
//! are the core plus every part sharing a non-hub net with a core part: by locality that is
//! every anchor whose result can change. A pattern whose slot reached the anchor only through
//! another slot would need a wider region, and is refused by the locality check. A hub net whose
//! membership changed but whose class (hub flag, kind, kind evidence) did not adds nothing to the
//! core; a hub whose class changed adds every part on it, so every pattern that used it is
//! rematched (`CD12`).
//!
//! Stamps (`CD5`): every structure stores `changed_at`, the revision at which it was last found
//! different, and a fingerprint of the [`CircuitKey`]s of its nets as of that stamp (a
//! deterministic 64-bit FxHash of the keys in net-variable order; no random seed, so the same
//! keys give the same fingerprint in every process). Equality for backdating compares kind,
//! evidence, parts, that fingerprint and the derived value, never net rows (rows are
//! revision-local and are reused). The fingerprint keeps `Structure` small and `Copy`, which
//! the CB8 merge relies on; two different key lists share a fingerprint with probability about
//! 2^-64, and the only effect would be a kept stamp. A structure found again equal to the one it replaces,
//! by a local rematch or by a full pass on the same lineage, keeps its stamp; a surviving structure
//! whose hub net was re-derived to a new key is restamped. A full pass on a new lineage stamps
//! the circuit's revision.
//!
//! Row safety: part classes, hub classes and structure net rows are indexed by the circuit's
//! rows, which only mean the same thing within one `Circuit::build` and the `Circuit::update`
//! transitions of one document that descend from it. The recognition records that build
//! (`build_id`, a build-lineage identity) and runs a full pass whenever the circuit descends
//! from another one, even at the same revision. `build_id` is shared by clones and kept by
//! `Circuit::update_preview`, so a recognition must not be paired with a preview-derived
//! circuit or a clone that diverged: those can match lineage, revision and `build_id` with
//! different rows.
//!
//! Output order is deterministic (`CINV3`, `CINV10`): structures sort by kind, then their parts in
//! slot order under the `outline` part order (designator, value, symbol, position, then id).

use std::cmp::Ordering;
use std::fmt::Write as _;

use omnia_doc::{
    Change, Doc, DocLineage, EmbeddedSimBinding, ItemId, NetMember, ParamValue, PartId,
    PrimitiveKind, WireId,
};
use omnia_symbols::SymbolLibrary;

use crate::{
    graph::{Circuit, EvidenceTier, NetKind, NetRow, PartRow, PinRole, PinRow},
    keys::CircuitKey,
    patterns::{
        Check, Derived, NetRule, PATTERNS, PartKind, Pattern, PinClass,
        RECOGNITION_STEPS_PER_ANCHOR, StructureKind, pattern_is_local, patterns_anchored_at,
    },
    view::outline::cmp_part_outline_order,
};

/// Most part slots in any pattern.
pub(crate) const MAX_STRUCTURE_PARTS: usize = 3;
/// Most net variables in any pattern.
pub(crate) const MAX_STRUCTURE_NETS: usize = 4;

/// Placeholder key for rows not seen yet (never equal to a live net's key).
const NO_KEY: CircuitKey = CircuitKey::Wire(WireId(u32::MAX));

/// Deterministic fingerprint of a structure's net keys in order (`CD5`).
fn key_print<'a>(keys: impl Iterator<Item = &'a CircuitKey>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    for key in keys {
        key.hash(&mut h);
    }
    h.finish()
}

/// One recognised structure (`CD12`, `CINV8`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Structure {
    kind: StructureKind,
    evidence: EvidenceTier,
    parts: [PartId; MAX_STRUCTURE_PARTS],
    part_len: u8,
    nets: [NetRow; MAX_STRUCTURE_NETS],
    /// Fingerprint of the nets' `CK1` keys as of `changed_at`: the cross-revision net identity
    /// for `CD5`.
    key_print: u64,
    net_len: u8,
    derived: Option<Derived>,
    changed_at: u64,
}

impl Structure {
    /// The revision at which this structure was last found different (`CD5`).
    pub const fn changed_at(&self) -> u64 {
        self.changed_at
    }

    /// Equal in everything but the stamp and the revision-local net rows: kind, evidence,
    /// parts, net keys (by fingerprint) and derived value (`CD5`).
    pub fn same_content(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.evidence == other.evidence
            && self.parts() == other.parts()
            && self.key_print == other.key_print
            && self.derived == other.derived
    }

    /// The structure's kind.
    pub const fn kind(&self) -> StructureKind {
        self.kind
    }

    /// `exact` for a role-correct match; `heuristic` when a power or ground terminal it relies
    /// on has only name evidence (`CK4`, `CK6`). Never `derived`: values only ever raise the
    /// derived value, not the match.
    pub const fn evidence(&self) -> EvidenceTier {
        self.evidence
    }

    /// Parts in the pattern's slot order; the first is the anchor.
    pub fn parts(&self) -> &[PartId] {
        &self.parts[..usize::from(self.part_len)]
    }

    /// The anchor part (slot 0).
    pub const fn anchor(&self) -> PartId {
        self.parts[0]
    }

    /// Nets in the pattern's net-variable order. Rows are valid only for the circuit state the
    /// recognition was last brought to (same build, lineage and revision).
    pub fn nets(&self) -> &[NetRow] {
        &self.nets[..usize::from(self.net_len)]
    }

    /// The derived value, when the parts' values meet the pattern's value predicate (`CK6`).
    pub const fn derived(&self) -> Option<Derived> {
        self.derived
    }

    /// Writes this structure's `S` record (section 9.2) without a trailing newline:
    /// `S <kind> <evidence> <part handles> | <net keys>[ | <name>=<value> <evidence>]`.
    /// Precondition: `circuit` is the state the recognition was last brought to.
    pub fn write_line(&self, circuit: &Circuit, out: &mut String) {
        out.push_str("S ");
        out.push_str(self.kind.as_str());
        out.push(' ');
        out.push_str(evidence_str(self.evidence));
        for part in self.parts() {
            let _ = write!(out, " part:{}", part.0);
        }
        out.push_str(" |");
        for &net in self.nets() {
            let _ = write!(out, " {}", circuit.net_key(net));
        }
        if let Some(d) = self.derived {
            let _ = write!(
                out,
                " | {}={} {}",
                d.name.as_str(),
                d.value,
                evidence_str(d.evidence)
            );
        }
    }
}

/// An anchor whose search for one pattern hit the step cap (`CK11`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TruncatedAnchor {
    pub pattern: StructureKind,
    pub anchor: PartId,
}

/// What [`Recognition::update`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RematchOutcome {
    /// The recognition was already at the circuit's revision.
    NoOp,
    /// Only the neighbourhood of the edit was rematched (`CB8`).
    Local { anchors: usize },
    /// A full pass ran: a lineage change, a skipped revision, a validated no-op arriving while
    /// the recognition lags the circuit, or a circuit that descends from a different
    /// `Circuit::build` (rebuilt), even at the same revision.
    Rebuilt,
    /// Refused: `circuit` does not describe `doc` (lineage or revision differ), so nothing
    /// changed. Update the circuit first (`CD18`).
    Stale,
}

/// The pin role classes one part offers to patterns: `(pin offset within the part, class)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClassPins {
    len: u8,
    pins: [(u16, PinClass); 3],
}

impl ClassPins {
    const EMPTY: Self = Self {
        len: 0,
        pins: [(0, PinClass::P); 3],
    };

    fn as_slice(&self) -> &[(u16, PinClass)] {
        &self.pins[..usize::from(self.len)]
    }
}

/// A part's pattern view: kind, class pins and its positive finite primary value.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PartClass {
    kind: Option<PartKind>,
    pins: ClassPins,
    value: Option<f64>,
}

impl PartClass {
    const NONE: Self = Self {
        kind: None,
        pins: ClassPins::EMPTY,
        value: None,
    };
}

/// Reusable buffers (`CB9`): warm after one pass over the same edits.
#[derive(Debug, Clone, Default)]
struct Scratch {
    gen_: u32,
    core_mark: Vec<u32>,
    anchor_mark: Vec<u32>,
    core: Vec<PartRow>,
    anchors: Vec<PartRow>,
    found: Vec<Structure>,
    found_truncated: Vec<TruncatedAnchor>,
    dropped: Vec<Structure>,
    merged: Vec<Structure>,
    merged_truncated: Vec<TruncatedAnchor>,
    /// Re-derived hub nets whose class did not change (so their parts are not rematched) but
    /// whose key did: structures on them are restamped.
    quiet_hubs: Vec<NetRow>,
}

/// Recognised structure for one circuit state (`CD12`, `C4.1`).
#[derive(Debug, Clone)]
pub struct Recognition {
    lineage: DocLineage,
    revision: u64,
    /// The `Circuit::build` the circuit state descends from (row-layout identity).
    build_id: u64,
    step_limit: u32,
    structures: Vec<Structure>,
    truncated: Vec<TruncatedAnchor>,
    /// Pattern view per `PartRow`, refreshed for every added or changed part.
    part_classes: Vec<PartClass>,
    /// Hub class per `NetRow` as last seen (0 = unknown), to detect a hub-status change.
    net_classes: Vec<u8>,
    /// `CK1` key per `NetRow` as last seen, to detect a hub re-keyed in place (`CD5`).
    net_keys_seen: Vec<CircuitKey>,
    scratch: Scratch,
}

impl Recognition {
    /// A full recognition pass over `circuit` with the `CK11` step cap. Precondition: `circuit`
    /// describes `doc` (same lineage and revision; checked in debug builds).
    pub fn build(circuit: &Circuit, doc: &Doc, symbols: &SymbolLibrary) -> Self {
        Self::with_step_limit(circuit, doc, symbols, RECOGNITION_STEPS_PER_ANCHOR)
    }

    /// A full pass with a given per-anchor step cap (tests of the `truncated` path).
    /// Precondition: `circuit` describes `doc` (same lineage and revision; checked in debug
    /// builds), as for [`Recognition::build`].
    pub fn with_step_limit(
        circuit: &Circuit,
        doc: &Doc,
        symbols: &SymbolLibrary,
        step_limit: u32,
    ) -> Self {
        debug_assert!(
            PATTERNS.iter().all(pattern_is_local),
            "every pattern must satisfy the local-rematch locality rule (CD12)"
        );
        debug_assert!(
            doc.lineage() == circuit.lineage() && doc.revision() == circuit.revision(),
            "Recognition::build needs a circuit that describes the document (CD18)"
        );
        let mut rec = Self {
            lineage: circuit.lineage(),
            revision: circuit.revision(),
            build_id: circuit.build_id,
            step_limit,
            structures: Vec::new(),
            truncated: Vec::new(),
            part_classes: Vec::new(),
            net_classes: Vec::new(),
            net_keys_seen: Vec::new(),
            scratch: Scratch::default(),
        };
        rec.full_pass(circuit, doc, symbols, false);
        rec
    }

    /// The lineage of the circuit this recognition describes.
    pub const fn lineage(&self) -> DocLineage {
        self.lineage
    }

    /// The revision of the circuit this recognition describes.
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// The per-anchor step cap in force (`CK11`).
    pub const fn step_limit(&self) -> u32 {
        self.step_limit
    }

    /// Every recognised structure, in output order.
    pub fn structures(&self) -> &[Structure] {
        &self.structures
    }

    /// Anchors whose search hit the step cap, by pattern then anchor part order (`CK11`).
    pub fn truncated(&self) -> &[TruncatedAnchor] {
        &self.truncated
    }

    /// Appends one `S` line per structure, then one `S truncated <pattern> part:<id>` line per
    /// truncated anchor, each newline-terminated. Precondition: `circuit` is the state this
    /// recognition was last brought to (same build, lineage and revision; checked in debug
    /// builds), because structures hold that state's net rows.
    pub fn write_lines(&self, circuit: &Circuit, out: &mut String) {
        debug_assert!(
            self.describes(circuit),
            "Recognition::write_lines needs the circuit state it was brought to"
        );
        for s in &self.structures {
            s.write_line(circuit, out);
            out.push('\n');
        }
        for t in &self.truncated {
            let _ = writeln!(
                out,
                "S truncated {} part:{}",
                t.pattern.as_str(),
                t.anchor.0
            );
        }
    }

    /// Whether `circuit` is the state this recognition was last brought to.
    fn describes(&self, circuit: &Circuit) -> bool {
        circuit.lineage() == self.lineage
            && circuit.revision() == self.revision
            && circuit.build_id == self.build_id
    }

    /// Brings the recognition to `circuit`'s state after [`Circuit::update`] took `change`
    /// (`CB8`). Precondition: `circuit` describes `doc` (same lineage and revision); otherwise
    /// the call is refused with [`RematchOutcome::Stale`] and nothing changes. Rematches only the
    /// edit's neighbourhood when `change` is a real edit (`dirty` set, or an `ext`-only change)
    /// that moved `circuit` incrementally by one revision of the same lineage and the same
    /// `Circuit::build`; any other transition is a full pass.
    pub fn update(
        &mut self,
        circuit: &Circuit,
        doc: &Doc,
        symbols: &SymbolLibrary,
        change: &Change,
    ) -> RematchOutcome {
        if doc.lineage() != circuit.lineage() || doc.revision() != circuit.revision() {
            return RematchOutcome::Stale;
        }
        if self.describes(circuit) {
            return RematchOutcome::NoOp;
        }
        // A validated no-op (`dirty: None` and no `ext` change) never moves the circuit, so it
        // cannot be the transition from `self.revision`: the circuit's `derived_*` lists still
        // describe an earlier edit this recognition did not see. An `ext`-only change does move
        // the revision (with empty schematic lists), so it is rematched locally like any edit.
        let real_edit = change.dirty.is_some() || change.ext_changed;
        let incremental = circuit.lineage() == self.lineage
            && circuit.build_id == self.build_id
            && change.lineage == self.lineage
            && real_edit
            && Some(circuit.revision()) == self.revision.checked_add(1)
            && change.revision == circuit.revision()
            && circuit.derived_revision == Some(circuit.revision());
        if !incremental {
            let backdate = circuit.lineage() == self.lineage;
            self.full_pass(circuit, doc, symbols, backdate);
            return RematchOutcome::Rebuilt;
        }
        let anchors = self.local_rematch(circuit, doc, symbols, change);
        self.lineage = circuit.lineage();
        self.revision = circuit.revision();
        RematchOutcome::Local { anchors }
    }

    // ---- full pass ------------------------------------------------------------------------

    /// Recomputes everything. With `backdate`, a structure equal to one the previous state of
    /// the same lineage held keeps that stamp (`CD5`); otherwise every stamp is the revision.
    fn full_pass(&mut self, circuit: &Circuit, doc: &Doc, symbols: &SymbolLibrary, backdate: bool) {
        self.lineage = circuit.lineage();
        self.revision = circuit.revision();
        self.build_id = circuit.build_id;
        // Rows from another build mean nothing here: forget every row-indexed cache.
        self.part_classes.clear();
        self.net_classes.clear();
        self.net_keys_seen.clear();
        self.scratch.core_mark.clear();
        self.scratch.anchor_mark.clear();
        self.ensure_capacity(circuit);
        let mut dropped = std::mem::take(&mut self.scratch.dropped);
        dropped.clear();
        if backdate {
            dropped.append(&mut self.structures);
            sort_by_identity(&mut dropped);
        }
        for row in circuit.part_rows() {
            self.part_classes[row.index()] = classify_part(circuit, doc, row);
        }
        for net in circuit.net_rows() {
            self.net_classes[net.index()] = net_class(circuit, net);
            self.net_keys_seen[net.index()] = circuit.net_key(net).clone();
        }
        let mut found = std::mem::take(&mut self.scratch.found);
        let mut found_truncated = std::mem::take(&mut self.scratch.found_truncated);
        found.clear();
        found_truncated.clear();
        for row in circuit.part_rows() {
            self.match_anchor(circuit, row, &mut found, &mut found_truncated);
        }
        sort_structures(circuit, doc, symbols, &mut found);
        sort_truncated(circuit, doc, symbols, &mut found_truncated);
        stamp_from(&dropped, &mut found, circuit.revision());
        self.scratch.dropped = dropped;
        self.structures.clear();
        self.structures.extend_from_slice(&found);
        self.truncated.clear();
        self.truncated.extend_from_slice(&found_truncated);
        self.scratch.found = found;
        self.scratch.found_truncated = found_truncated;
    }

    fn ensure_capacity(&mut self, circuit: &Circuit) {
        let parts = circuit.part_ids.len();
        if self.part_classes.len() < parts {
            self.part_classes.resize(parts, PartClass::NONE);
        }
        if self.scratch.core_mark.len() < parts {
            self.scratch.core_mark.resize(parts, 0);
            self.scratch.anchor_mark.resize(parts, 0);
        }
        let nets = circuit.net_ids.len();
        if self.net_classes.len() < nets {
            self.net_classes.resize(nets, 0);
        }
        if self.net_keys_seen.len() < nets {
            self.net_keys_seen.resize(nets, NO_KEY);
        }
    }

    // ---- local rematch --------------------------------------------------------------------

    fn local_rematch(
        &mut self,
        circuit: &Circuit,
        doc: &Doc,
        symbols: &SymbolLibrary,
        change: &Change,
    ) -> usize {
        self.ensure_capacity(circuit);
        let mut stamp = self.scratch.gen_.wrapping_add(1);
        if stamp == 0 {
            self.scratch.core_mark.fill(0);
            self.scratch.anchor_mark.fill(0);
            stamp = 1;
        }
        self.scratch.gen_ = stamp;
        self.scratch.core.clear();
        self.scratch.anchors.clear();

        // 1. Changed parts: reclassified, then core.
        let added = change.added.iter().filter_map(|item| match item {
            ItemId::Part(id) => Some(*id),
            _ => None,
        });
        for id in added
            .chain(change.modified.iter().copied())
            .chain(change.edited_parts.iter().copied())
        {
            if let Some(row) = circuit.part_row(id) {
                self.part_classes[row.index()] = classify_part(circuit, doc, row);
                self.mark_core(row);
            }
        }
        // 2. Parts whose pins changed nets.
        for moved in &change.net_delta.moved {
            if let NetMember::Pin { part, .. } = moved.member
                && let Some(row) = circuit.part_row(part)
            {
                self.mark_core(row);
            }
        }
        // 3. Re-derived nets: every part on a non-hub net, or on a hub whose class changed.
        self.scratch.quiet_hubs.clear();
        for &net in &circuit.derived_nets {
            if !circuit.net_live.get(net.index()).copied().unwrap_or(false) {
                continue;
            }
            let class = net_class(circuit, net);
            let old = std::mem::replace(&mut self.net_classes[net.index()], class);
            let key = circuit.net_key(net);
            let rekeyed = *key != self.net_keys_seen[net.index()];
            if rekeyed {
                self.net_keys_seen[net.index()] = key.clone();
            }
            if circuit.net_is_hub(net) && old == class {
                if rekeyed {
                    self.scratch.quiet_hubs.push(net);
                }
                continue;
            }
            for &pin in circuit.net_pin_rows(net) {
                self.mark_core(circuit.pin_part_rows[pin.index()]);
            }
        }
        // 4. Anchors: the core plus every part sharing a non-hub net with a core part.
        for i in 0..self.scratch.core.len() {
            let row = self.scratch.core[i];
            self.mark_anchor(row);
            for pin in circuit.part_pin_rows(row) {
                let net = circuit.pin_net_row(pin);
                if circuit.net_is_hub(net) {
                    continue;
                }
                for &other in circuit.net_pin_rows(net) {
                    self.mark_anchor(circuit.pin_part_rows[other.index()]);
                }
            }
        }

        // 5. Drop structures anchored in the region or holding a removed part.
        let stamp = self.scratch.gen_;
        let anchor_mark = &self.scratch.anchor_mark;
        let stale = |anchor: PartId, parts: &[PartId]| {
            parts.iter().any(|&p| circuit.part_row(p).is_none())
                || circuit
                    .part_row(anchor)
                    .is_none_or(|row| anchor_mark[row.index()] == stamp)
        };
        let mut dropped = std::mem::take(&mut self.scratch.dropped);
        dropped.clear();
        self.structures.retain(|s| {
            let gone = stale(s.anchor(), s.parts());
            if gone {
                dropped.push(*s);
            }
            !gone
        });
        sort_by_identity(&mut dropped);
        self.truncated.retain(|t| !stale(t.anchor, &[t.anchor]));

        // 6. Rematch the region and merge it into the sorted survivors.
        let mut found = std::mem::take(&mut self.scratch.found);
        let mut found_truncated = std::mem::take(&mut self.scratch.found_truncated);
        found.clear();
        found_truncated.clear();
        for i in 0..self.scratch.anchors.len() {
            let row = self.scratch.anchors[i];
            self.match_anchor(circuit, row, &mut found, &mut found_truncated);
        }
        sort_structures(circuit, doc, symbols, &mut found);
        sort_truncated(circuit, doc, symbols, &mut found_truncated);
        // CD5 backdating: a rematched structure equal to one it replaces keeps its stamp.
        stamp_from(&dropped, &mut found, circuit.revision());
        self.scratch.dropped = dropped;
        // A survivor on a quietly re-derived hub whose key changed (a hub label rename) is not
        // rematched, but its `S` line changes: restamp it and record the new key.
        if !self.scratch.quiet_hubs.is_empty() {
            let quiet = &self.scratch.quiet_hubs;
            for s in &mut self.structures {
                if !s.nets().iter().any(|n| quiet.contains(n)) {
                    continue;
                }
                let print = key_print(s.nets().iter().map(|&n| circuit.net_key(n)));
                if print != s.key_print {
                    s.key_print = print;
                    s.changed_at = circuit.revision();
                }
            }
        }

        let merged = &mut self.scratch.merged;
        merged.clear();
        merge_sorted(&mut self.structures, &mut found, merged, |a, b| {
            cmp_structures(circuit, doc, symbols, a, b)
        });
        std::mem::swap(&mut self.structures, merged);
        let merged_truncated = &mut self.scratch.merged_truncated;
        merged_truncated.clear();
        merge_sorted(
            &mut self.truncated,
            &mut found_truncated,
            merged_truncated,
            |a, b| cmp_truncated(circuit, doc, symbols, a, b),
        );
        std::mem::swap(&mut self.truncated, merged_truncated);

        self.scratch.found = found;
        self.scratch.found_truncated = found_truncated;
        self.scratch.anchors.len()
    }

    #[inline]
    fn mark_core(&mut self, row: PartRow) {
        let slot = &mut self.scratch.core_mark[row.index()];
        if *slot != self.scratch.gen_ {
            *slot = self.scratch.gen_;
            self.scratch.core.push(row);
        }
    }

    #[inline]
    fn mark_anchor(&mut self, row: PartRow) {
        let slot = &mut self.scratch.anchor_mark[row.index()];
        if *slot != self.scratch.gen_ {
            *slot = self.scratch.gen_;
            self.scratch.anchors.push(row);
        }
    }

    // ---- matcher --------------------------------------------------------------------------

    fn match_anchor(
        &self,
        circuit: &Circuit,
        anchor: PartRow,
        found: &mut Vec<Structure>,
        found_truncated: &mut Vec<TruncatedAnchor>,
    ) {
        let Some(kind) = self.part_classes[anchor.index()].kind else {
            return;
        };
        for pattern in patterns_anchored_at(kind) {
            let mut search = Search {
                circuit,
                classes: &self.part_classes,
                pattern,
                step_limit: self.step_limit,
                steps: 0,
                truncated: false,
                parts: [None; MAX_STRUCTURE_PARTS],
                nets: [None; MAX_STRUCTURE_NETS],
                out: found,
            };
            search.parts[0] = Some(anchor);
            search.bind_edges(0, 0, 0);
            if search.truncated {
                found_truncated.push(TruncatedAnchor {
                    pattern: pattern.kind,
                    anchor: circuit.part_id(anchor),
                });
            }
        }
    }
}

/// One anchored search for one pattern (`CK11`).
struct Search<'a> {
    circuit: &'a Circuit,
    classes: &'a [PartClass],
    pattern: &'static Pattern,
    step_limit: u32,
    steps: u32,
    truncated: bool,
    parts: [Option<PartRow>; MAX_STRUCTURE_PARTS],
    nets: [Option<NetRow>; MAX_STRUCTURE_NETS],
    out: &'a mut Vec<Structure>,
}

impl Search<'_> {
    #[inline]
    fn step(&mut self) -> bool {
        if self.truncated {
            return false;
        }
        self.steps += 1;
        if self.steps > self.step_limit {
            self.truncated = true;
            return false;
        }
        true
    }

    fn rule_admits(&self, rule: NetRule, net: NetRow) -> bool {
        let c = self.circuit;
        match rule {
            NetRule::Internal => !c.net_is_hub(net),
            NetRule::Ground => c.net_kind(net) == NetKind::Ground,
            NetRule::Power => c.net_kind(net) == NetKind::Power,
            NetRule::NonGround => c.net_kind(net) != NetKind::Ground,
        }
    }

    /// Binds `slot`'s edges from `edge_index` on, `used` marking class pins already taken.
    fn bind_edges(&mut self, slot: u8, edge_index: usize, used: u8) {
        let edges = self.pattern.slot_edges(slot);
        if edge_index == edges.len() {
            self.next_slot(slot + 1);
            return;
        }
        let edge = edges[edge_index];
        let Some(part) = self.parts[usize::from(slot)] else {
            return;
        };
        let class_pins = self.classes[part.index()].pins;
        let start = self.circuit.part_pin_ranges[part.index()].start;
        for (k, &(offset, class)) in class_pins.as_slice().iter().enumerate() {
            if used & (1 << k) != 0 || class != edge.class {
                continue;
            }
            if !self.step() {
                return;
            }
            let pin = PinRow(start + u32::from(offset));
            let net = self.circuit.pin_net_row(pin);
            let var = usize::from(edge.net);
            let fresh = match self.nets[var] {
                Some(bound) if bound == net => false,
                Some(_) => continue,
                None => {
                    if !self.rule_admits(self.pattern.nets[var], net)
                        || self.nets.contains(&Some(net))
                    {
                        continue;
                    }
                    self.nets[var] = Some(net);
                    true
                }
            };
            self.bind_edges(slot, edge_index + 1, used | (1 << k));
            if fresh {
                self.nets[var] = None;
            }
            if self.truncated {
                return;
            }
        }
    }

    /// Finds candidates for `slot` on its first edge's already-bound internal net.
    fn next_slot(&mut self, slot: u8) {
        if usize::from(slot) == self.pattern.slots.len() {
            self.complete();
            return;
        }
        let want = self.pattern.slots[usize::from(slot)];
        let Some((edge_class, net)) = self.pattern.slot_edges(slot).iter().find_map(|e| {
            let var = usize::from(e.net);
            (self.pattern.nets[var] == NetRule::Internal)
                .then_some(())
                .and(self.nets[var].map(|n| (e.class, n)))
        }) else {
            return;
        };
        let circuit = self.circuit;
        for &pin in circuit.net_pin_rows(net) {
            if !self.step() {
                return;
            }
            let part = circuit.pin_part_rows[pin.index()];
            let class = &self.classes[part.index()];
            if class.kind != Some(want) || self.parts.contains(&Some(part)) {
                continue;
            }
            // Try each candidate part once, from its lowest-offset class pin on this net.
            let start = circuit.part_pin_ranges[part.index()].start;
            let first_here = class.pins.as_slice().iter().find(|&&(off, c)| {
                c == edge_class && circuit.pin_net_row(PinRow(start + u32::from(off))) == net
            });
            if first_here.is_none_or(|&(off, _)| PinRow(start + u32::from(off)) != pin) {
                continue;
            }
            self.parts[usize::from(slot)] = Some(part);
            self.bind_edges(slot, 0, 0);
            self.parts[usize::from(slot)] = None;
            if self.truncated {
                return;
            }
        }
    }

    fn complete(&mut self) {
        if !self.check() {
            return;
        }
        let c = self.circuit;
        let mut s = Structure {
            kind: self.pattern.kind,
            evidence: EvidenceTier::Exact,
            parts: [PartId(0); MAX_STRUCTURE_PARTS],
            part_len: self.pattern.slots.len() as u8,
            nets: [NetRow(0); MAX_STRUCTURE_NETS],
            key_print: 0,
            net_len: self.pattern.nets.len() as u8,
            derived: None,
            changed_at: 0,
        };
        let mut values = [None; MAX_STRUCTURE_PARTS];
        for (i, part) in self.parts.iter().take(self.pattern.slots.len()).enumerate() {
            let Some(row) = *part else { return };
            s.parts[i] = c.part_id(row);
            values[i] = self.classes[row.index()].value;
        }
        for (i, rule) in self.pattern.nets.iter().enumerate() {
            let Some(net) = self.nets[i] else { return };
            s.nets[i] = net;
            if rule.reads_kind() && c.net_kind_evidence(net) == EvidenceTier::Heuristic {
                s.evidence = EvidenceTier::Heuristic;
            }
        }
        s.key_print = key_print(s.nets().iter().map(|&n| c.net_key(n)));
        if let Some((name, value)) = self.pattern.formula.eval(&values) {
            s.derived = Some(Derived {
                name,
                value,
                evidence: if s.evidence == EvidenceTier::Exact {
                    EvidenceTier::Derived
                } else {
                    s.evidence
                },
            });
        }
        self.out.push(s);
    }

    fn check(&mut self) -> bool {
        let c = self.circuit;
        let net_of = |var: u8| self.nets[usize::from(var)];
        match self.pattern.check {
            Check::None => true,
            Check::TwoResistorPins { net } | Check::TwoPassivePins { net } => {
                let Some(net_row) = net_of(net) else {
                    return false;
                };
                let resistors_only = matches!(self.pattern.check, Check::TwoResistorPins { .. });
                let mut count = 0u32;
                for &pin in c.net_pin_rows(net_row) {
                    if !self.step() {
                        return false;
                    }
                    let kind = self.classes[c.pin_part_rows[pin.index()].index()].kind;
                    let counted = if resistors_only {
                        kind == Some(PartKind::Resistor)
                    } else {
                        matches!(
                            kind,
                            Some(PartKind::Resistor | PartKind::Capacitor | PartKind::Inductor)
                        )
                    };
                    count += u32::from(counted);
                }
                count == 2
            }
            Check::OthersActive { net } => {
                let (Some(net_row), Some(own)) = (net_of(net), self.parts[0]) else {
                    return false;
                };
                let mut others = 0u32;
                for &pin in c.net_pin_rows(net_row) {
                    if !self.step() {
                        return false;
                    }
                    if c.pin_part_rows[pin.index()] == own {
                        continue;
                    }
                    if !matches!(
                        c.pin_role(pin),
                        PinRole::Input | PinRole::Output | PinRole::Bidir
                    ) {
                        return false;
                    }
                    others += 1;
                }
                others > 0
            }
        }
    }
}

// ---- classification ---------------------------------------------------------------------

/// Classifies one live part from its embedded definition and pin table (`CK3`, `XD5`).
fn classify_part(circuit: &Circuit, doc: &Doc, row: PartRow) -> PartClass {
    let id = circuit.part_id(row);
    let Some(def) = doc.part_def_id(id).and_then(|d| doc.part_def(d)) else {
        return PartClass::NONE;
    };
    if def.pins.is_empty() {
        return PartClass::NONE;
    }
    let value = def
        .primary_param
        .as_deref()
        .and_then(|name| doc.resolved_param(id, name))
        .and_then(|v| match v {
            ParamValue::Real { value, .. } => Some(value.get()),
            _ => None,
        })
        .filter(|v| v.is_finite() && *v > 0.0);
    let range = circuit.part_pin_ranges[row.index()];

    let two_terminal = match def.sim {
        EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Resistor,
            ..
        } => Some(PartKind::Resistor),
        EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Capacitor,
            ..
        } => Some(PartKind::Capacitor),
        EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Inductor,
            ..
        } => Some(PartKind::Inductor),
        _ => None,
    };
    if let Some(kind) = two_terminal {
        let passive = range.len == 2
            && (0..2).all(|k| circuit.pin_role(PinRow(range.start + k)) == PinRole::Passive);
        if !passive {
            return PartClass::NONE;
        }
        return PartClass {
            kind: Some(kind),
            pins: ClassPins {
                len: 2,
                pins: [(0, PinClass::P), (1, PinClass::P), (0, PinClass::P)],
            },
            value,
        };
    }

    // An op-amp: exactly one `in+` input, one `in-` input and one output pin.
    let mut inp = None;
    let mut inn = None;
    let mut out = None;
    let mut extra = false;
    for k in 0..range.len.min(u32::from(u16::MAX)) {
        let pin = PinRow(range.start + k);
        let offset = k as u16;
        match circuit.pin_role(pin) {
            PinRole::Input => match circuit.pin_name(pin).and_then(input_polarity) {
                Some(true) => extra |= inp.replace(offset).is_some(),
                Some(false) => extra |= inn.replace(offset).is_some(),
                None => {}
            },
            PinRole::Output => extra |= out.replace(offset).is_some(),
            _ => {}
        }
    }
    match (inp, inn, out, extra) {
        (Some(p), Some(n), Some(o), false) => PartClass {
            kind: Some(PartKind::OpAmp),
            pins: ClassPins {
                len: 3,
                pins: [(p, PinClass::InP), (n, PinClass::InN), (o, PinClass::Out)],
            },
            value: None,
        },
        _ => PartClass::NONE,
    }
}

/// `Some(true)` for a non-inverting input name, `Some(false)` for an inverting one (ASCII
/// case-insensitive): `in+`, `+in`, `inp`, `+` and `in-`, `-in`, `inn`, `-`.
fn input_polarity(name: &str) -> Option<bool> {
    const PLUS: [&str; 4] = ["in+", "+in", "inp", "+"];
    const MINUS: [&str; 4] = ["in-", "-in", "inn", "-"];
    if PLUS.iter().any(|p| p.eq_ignore_ascii_case(name)) {
        Some(true)
    } else if MINUS.iter().any(|m| m.eq_ignore_ascii_case(name)) {
        Some(false)
    } else {
        None
    }
}

/// The class a hub terminal presents to patterns; never 0.
fn net_class(circuit: &Circuit, net: NetRow) -> u8 {
    let hub = u8::from(circuit.net_is_hub(net));
    let kind = match circuit.net_kind(net) {
        NetKind::Signal => 0,
        NetKind::Power => 1,
        NetKind::Ground => 2,
    };
    let heuristic = u8::from(circuit.net_kind_evidence(net) == EvidenceTier::Heuristic);
    1 | (hub << 1) | (kind << 2) | (heuristic << 4)
}

// ---- order ------------------------------------------------------------------------------

fn cmp_part_ids(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    a: PartId,
    b: PartId,
) -> Ordering {
    match (circuit.part_row(a), circuit.part_row(b)) {
        (Some(ra), Some(rb)) => cmp_part_outline_order(circuit, doc, symbols, ra, rb),
        _ => a.0.cmp(&b.0),
    }
}

fn cmp_structures(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    a: &Structure,
    b: &Structure,
) -> Ordering {
    a.kind.cmp(&b.kind).then_with(|| {
        for (&pa, &pb) in a.parts().iter().zip(b.parts()) {
            let ord = cmp_part_ids(circuit, doc, symbols, pa, pb);
            if ord != Ordering::Equal {
                return ord;
            }
        }
        a.part_len.cmp(&b.part_len)
    })
}

fn cmp_truncated(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    a: &TruncatedAnchor,
    b: &TruncatedAnchor,
) -> Ordering {
    a.pattern
        .cmp(&b.pattern)
        .then_with(|| cmp_part_ids(circuit, doc, symbols, a.anchor, b.anchor))
}

fn sort_structures(circuit: &Circuit, doc: &Doc, symbols: &SymbolLibrary, v: &mut Vec<Structure>) {
    v.sort_unstable_by(|a, b| cmp_structures(circuit, doc, symbols, a, b));
    v.dedup_by(|a, b| a.kind == b.kind && a.parts() == b.parts());
}

fn sort_truncated(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    v: &mut Vec<TruncatedAnchor>,
) {
    v.sort_unstable_by(|a, b| cmp_truncated(circuit, doc, symbols, a, b));
    v.dedup();
}

/// Orders structures by identity (kind, then part ids): a lookup order for `CD5` backdating.
fn sort_by_identity(v: &mut [Structure]) {
    v.sort_unstable_by(cmp_identity);
}

fn cmp_identity(a: &Structure, b: &Structure) -> Ordering {
    a.kind
        .cmp(&b.kind)
        .then_with(|| a.part_len.cmp(&b.part_len))
        .then_with(|| {
            let ids = |s: &Structure| s.parts.map(|p| p.0);
            ids(a).cmp(&ids(b))
        })
}

/// Stamps each of `found`: the old stamp of an equal structure in `old` (sorted by identity),
/// else `revision` (`CD5`). `O(found × log old)`.
fn stamp_from(old: &[Structure], found: &mut [Structure], revision: u64) {
    for s in found {
        s.changed_at = old
            .binary_search_by(|o| cmp_identity(o, s))
            .ok()
            .map(|i| &old[i])
            .filter(|o| o.same_content(s))
            .map_or(revision, |o| o.changed_at);
    }
}

/// Merges the sorted `a` and `b` into `out` (warm capacity, no allocation once warm), then
/// empties both inputs, keeping their capacity.
fn merge_sorted<T: Copy>(
    a: &mut Vec<T>,
    b: &mut Vec<T>,
    out: &mut Vec<T>,
    mut cmp: impl FnMut(&T, &T) -> Ordering,
) {
    out.reserve(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if cmp(&a[i], &b[j]) == Ordering::Greater {
            out.push(b[j]);
            j += 1;
        } else {
            out.push(a[i]);
            i += 1;
        }
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    a.clear();
    b.clear();
}

fn evidence_str(e: EvidenceTier) -> &'static str {
    match e {
        EvidenceTier::Declared => "declared",
        EvidenceTier::Exact => "exact",
        EvidenceTier::Derived => "derived",
        EvidenceTier::Heuristic => "heuristic",
        EvidenceTier::Suggested => "suggested",
    }
}
