//! Tier 0 circuit findings (`CD11`, `CK5`, `CK6`, `CINV2`, `CINV3`, `CINV8`, section 9.4).
//!
//! Maintains all 11 Tier 0 findings during [`Circuit::build`] and incrementally across
//! [`Circuit::update`], ordered deterministically by `(severity, rule_id, canonical handles)`
//! using CD18 / outline content-and-geometry tie-breaking rather than arena slot indices.

use std::{cmp::Ordering, fmt::Write as _, ops::Deref, sync::OnceLock};

use omnia_doc::{Doc, ItemId, LabelId, PartDefId, PartId, Rect, SymbolId, parse_value};
use omnia_symbols::SymbolLibrary;
use smallvec::SmallVec;

use crate::{
    graph::{Circuit, EvidenceTier, NetRow, PartRow, ROW_NONE, SymbolClass, make_label_sort_key},
    intern::{LookupMap, StrId},
    keys::{CircuitKey, cmp_natural, pack_natural_key},
    splice::{Splice, rotate_column},
    view::findings::{FindingItem, FindingSeverity, FindingTierCounts},
};

/// Finding tier selector for [`Circuit::findings`] (`CK5`, `CD11`, section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tier {
    Tier0,
    Tier1,
    Tier2,
    Tier3,
    All,
}

/// Borrowed view of findings at a circuit revision (`CD11`, section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Findings<'a> {
    revision: u64,
    items: &'a [FindingItem],
}

impl<'a> Findings<'a> {
    #[inline]
    pub const fn new(revision: u64, items: &'a [FindingItem]) -> Self {
        Self { revision, items }
    }

    #[inline]
    pub const fn revision(self) -> u64 {
        self.revision
    }

    #[inline]
    pub const fn items(self) -> &'a [FindingItem] {
        self.items
    }

    #[inline]
    pub const fn len(self) -> usize {
        self.items.len()
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.items.is_empty()
    }

    #[inline]
    pub fn iter(self) -> std::slice::Iter<'a, FindingItem> {
        self.items.iter()
    }
}

impl Deref for Findings<'_> {
    type Target = [FindingItem];

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.items
    }
}

impl<'a> IntoIterator for Findings<'a> {
    type Item = &'a FindingItem;
    type IntoIter = std::slice::Iter<'a, FindingItem>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

/// All 11 Tier 0 finding rules ordered strictly by `(FindingSeverity, rule_id)` (`§9.1`, `§9.4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Tier0Rule {
    DesignatorDuplicate = 0,
    DesignatorBlank = 1,
    GroundMissing = 2,
    LabelDangling = 3,
    NamesCase = 4,
    NamesMultiple = 5,
    NetSinglePin = 6,
    PinUnconnected = 7,
    GroundNameOnly = 8,
    NetNoPins = 9,
    ValueUnparsed = 10,
}

impl Tier0Rule {
    #[inline]
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::DesignatorDuplicate => "designator.duplicate",
            Self::DesignatorBlank => "designator.blank",
            Self::GroundMissing => "ground.missing",
            Self::LabelDangling => "label.dangling",
            Self::NamesCase => "names.case",
            Self::NamesMultiple => "names.multiple",
            Self::NetSinglePin => "net.single_pin",
            Self::PinUnconnected => "pin.unconnected",
            Self::GroundNameOnly => "ground.name_only",
            Self::NetNoPins => "net.no_pins",
            Self::ValueUnparsed => "value.unparsed",
        }
    }

    #[inline]
    pub(crate) const fn severity(self) -> FindingSeverity {
        match self {
            Self::DesignatorDuplicate => FindingSeverity::Error,
            Self::DesignatorBlank
            | Self::GroundMissing
            | Self::LabelDangling
            | Self::NamesCase
            | Self::NamesMultiple
            | Self::NetSinglePin
            | Self::PinUnconnected => FindingSeverity::Warning,
            Self::GroundNameOnly | Self::NetNoPins | Self::ValueUnparsed => FindingSeverity::Info,
        }
    }

    #[inline]
    pub(crate) const fn evidence(self) -> EvidenceTier {
        match self {
            Self::GroundNameOnly => EvidenceTier::Heuristic,
            _ => EvidenceTier::Declared,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FindingSlotKey {
    pub(crate) rule: Tier0Rule,
    pub(crate) entity: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct DupDesignatorGroup {
    pub(crate) key: StrId,
    pub(crate) members: SmallVec<[PartRow; 2]>,
    pub(crate) active: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct LabelCaseGroup {
    pub(crate) key: StrId,
    pub(crate) members: SmallVec<[LabelId; 2]>,
    pub(crate) active: bool,
}

const RULE_COUNT: usize = 11;

/// Entity of a removed finding awaiting [`Circuit::tier0_flush`]; never compared.
const REMOVED_ENTITY: u32 = u32::MAX;

/// Every pooled finding and handle string is grown to at least these capacities when reused, so
/// any recycled buffer fits any typed handle and warm edits stop allocating (`CB9`).
const POOLED_ID_CAPACITY: usize = 24;
const POOLED_HANDLE_CAPACITY: usize = 32;
const MAX_POOLED_HANDLES: usize = 8192;
const MAX_POOLED_FINDINGS: usize = 4096;

/// Recycled finding buffers (`CB9`). Single-handle findings and typed handles are reused in O(1);
/// multi-handle findings and long label handles are rare and picked by fit.
#[derive(Debug, Clone, Default)]
pub(crate) struct FindingPool {
    single: Vec<FindingItem>,
    multi: Vec<FindingItem>,
    handles: Vec<String>,
    long_handles: Vec<String>,
}

impl FindingPool {
    fn take_item(&mut self, rule: Tier0Rule, handles: usize) -> FindingItem {
        let pooled = if handles <= 1 {
            self.single.pop()
        } else {
            let fit = self
                .multi
                .iter()
                .enumerate()
                .filter(|(_, item)| item.handles.capacity() >= handles)
                .min_by_key(|(_, item)| item.handles.capacity())
                .map(|(idx, _)| idx);
            fit.map(|idx| self.multi.swap_remove(idx))
                .or_else(|| self.multi.pop())
        };
        let mut item = pooled.unwrap_or_else(empty_finding);
        item.id.reserve(POOLED_ID_CAPACITY);
        item.id.push_str(rule.id());
        item.tier = 0;
        item.severity = rule.severity();
        item.evidence = rule.evidence();
        item.handles.reserve_exact(handles);
        item
    }

    fn take_handle(&mut self, text: &str) -> String {
        let mut handle = if text.len() <= POOLED_HANDLE_CAPACITY {
            self.handles.pop().unwrap_or_default()
        } else {
            let fit = self
                .long_handles
                .iter()
                .enumerate()
                .filter(|(_, s)| s.capacity() >= text.len())
                .min_by_key(|(_, s)| s.capacity())
                .map(|(idx, _)| idx);
            fit.map(|idx| self.long_handles.swap_remove(idx))
                .or_else(|| self.long_handles.pop())
                .unwrap_or_default()
        };
        handle.reserve(text.len().max(POOLED_HANDLE_CAPACITY));
        handle.push_str(text);
        handle
    }

    fn recycle(&mut self, mut item: FindingItem) {
        let is_multi = item.handles.capacity() > 1;
        while let Some(mut handle) = item.handles.pop() {
            let pool = if handle.capacity() > POOLED_HANDLE_CAPACITY {
                &mut self.long_handles
            } else {
                &mut self.handles
            };
            if pool.len() < MAX_POOLED_HANDLES {
                handle.clear();
                pool.push(handle);
            }
        }
        item.id.clear();
        let pool = if is_multi {
            &mut self.multi
        } else {
            &mut self.single
        };
        if pool.len() < MAX_POOLED_FINDINGS {
            pool.push(item);
        }
    }
}

/// A finding with no buffers; building one allocates nothing.
fn empty_finding() -> FindingItem {
    FindingItem {
        id: String::new(),
        tier: 0,
        severity: FindingSeverity::Info,
        evidence: EvidenceTier::Declared,
        handles: Vec::new(),
    }
}

/// Per-circuit Tier 0 findings store and incremental tracking state (`CD11`, `C1.6`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Tier0State {
    /// Materialised [`FindingItem`] list, populated on first [`Circuit::tier0_findings`] read and
    /// maintained in place with pooled buffers across subsequent [`Circuit::update`] calls (`CB2`,
    /// `CB9`). Authoritative membership and canonical order always live in [`Self::keys`].
    pub(crate) findings: OnceLock<Vec<FindingItem>>,
    pub(crate) keys: Vec<FindingSlotKey>,
    pub(crate) pool: FindingPool,
    /// Index in `keys` of each live `(rule, entity)` finding.
    pub(crate) positions: [Vec<u32>; RULE_COUNT],
    /// Removals and insertions staged until [`Circuit::tier0_flush`].
    pub(crate) splice: Splice,
    pub(crate) pending: Vec<(FindingSlotKey, u32)>,
    pub(crate) pending_items: Vec<FindingItem>,
    /// Index of the removed `net.single_pin` finding that was anchored on each pin row, stamped
    /// per update: the net that takes the pin over sorts at the same place.
    pub(crate) pin_hint: Vec<(u32, u32)>,
    pub(crate) hint_gen: u32,

    pub(crate) non_ground_part_count: usize,
    pub(crate) declared_ground_net_count: usize,
    pub(crate) ground_missing_active: bool,
    pub(crate) min_non_ground_part: Option<PartRow>,
    /// `min_non_ground_part` and its designator from before this update edited it.
    pub(crate) edited_min: Option<(PartRow, StrId)>,

    // Per-PartRow tracking
    pub(crate) part_blank_active: Vec<bool>,
    pub(crate) part_unparsed_active: Vec<bool>,
    pub(crate) part_folded_des: Vec<Option<StrId>>,
    pub(crate) part_is_non_ground: Vec<bool>,

    // Designator duplicate groups (keyed by ASCII-folded non-blank designator StrId)
    pub(crate) dup_map: LookupMap<StrId, u32>,
    pub(crate) dup_groups: Vec<DupDesignatorGroup>,
    pub(crate) dup_free: Vec<u32>,

    // Per-LabelId tracking
    pub(crate) label_live: Vec<bool>,
    pub(crate) label_dangling_active: Vec<bool>,
    pub(crate) label_folded_text: Vec<Option<StrId>>,
    pub(crate) label_raw_text: Vec<Option<StrId>>,

    // Label case-collision groups (keyed by ASCII-folded label text StrId)
    pub(crate) case_map: LookupMap<StrId, u32>,
    pub(crate) case_groups: Vec<LabelCaseGroup>,
    pub(crate) case_free: Vec<u32>,

    // Per-NetRow tracking
    pub(crate) net_single_pin_row: Vec<u32>,
    pub(crate) net_no_pins_active: Vec<bool>,
    pub(crate) net_names_multiple_active: Vec<bool>,
    pub(crate) net_ground_name_only_active: Vec<bool>,
    pub(crate) net_ground_name_hint: Vec<bool>,
    pub(crate) net_is_ground_ref: Vec<bool>,

    // Reusable update scratch (CB9)
    pub(crate) dirty_parts: Vec<PartRow>,
    pub(crate) dirty_labels: Vec<LabelId>,
    pub(crate) dirty_dup_slots: Vec<u32>,
    pub(crate) dirty_case_slots: Vec<u32>,
    pub(crate) query_buf: Vec<ItemId>,
    pub(crate) fold_buf: String,
    pub(crate) handle_buf: String,
    pub(crate) value_unparsed_cache: LookupMap<(StrId, u8), bool>,
}

fn set_position(positions: &mut [Vec<u32>; RULE_COUNT], key: FindingSlotKey, at: u32) {
    let column = &mut positions[key.rule as usize];
    let entity = key.entity as usize;
    if entity >= column.len() {
        column.resize(entity + 1, 0);
    }
    column[entity] = at;
}

type LegacyUnitsCacheEntry = Option<Option<(u8, &'static [Option<&'static str>])>>;

impl Circuit {
    /// Returns all currently active Tier 0 findings in canonical order (`CD11`, `CINV8`, §9.1).
    #[inline]
    pub fn tier0_findings(&self) -> &[FindingItem] {
        self.tier0
            .findings
            .get_or_init(|| self.materialize_tier0_findings())
            .as_slice()
    }

    /// Returns finding counts broken down by tier (`summary` / `findings` header).
    #[inline]
    pub fn finding_tier_counts(&self) -> FindingTierCounts {
        FindingTierCounts {
            tier0: self.tier0.keys.len(),
            tier1: 0,
            tier2: 0,
            tier3: 0,
        }
    }

    /// Returns findings for the requested [`Tier`] at the current revision (`CD11`, section 12).
    #[inline]
    pub fn findings(&mut self, tier: Tier) -> Findings<'_> {
        let items = match tier {
            Tier::Tier0 | Tier::All => self.tier0_findings(),
            Tier::Tier1 | Tier::Tier2 | Tier::Tier3 => &[],
        };
        Findings::new(self.revision, items)
    }

    /// Materialises every active finding in [`Tier0State::keys`] into [`FindingItem`] buffers
    /// sized for future pooling (`CB2`, `CB9`).
    fn materialize_tier0_findings(&self) -> Vec<FindingItem> {
        let mut out = Vec::with_capacity(self.tier0.keys.len());
        for &key in &self.tier0.keys {
            out.push(self.tier0_new_item_cold(key));
        }
        out
    }

    /// Ensures [`Tier0State::findings`] is materialized before mutating any graph or Tier 0 state
    /// whenever `change` can add, remove, or alter a Tier 0 finding (`CB9`, `CINV6`).
    ///
    /// Pure parameter-only edits on valid, unchanged-designator parts (e.g. `SetParam` in
    /// incremental simulation runs) cannot affect Tier 0 findings and keep lazy findings
    /// unmaterialized.
    pub(crate) fn tier0_ensure_materialized_for_change(
        &mut self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        change: &omnia_doc::Change,
    ) {
        if self.tier0.findings.get().is_some() {
            return;
        }
        let topology_or_labels_touched = !change.added.is_empty()
            || !change.removed.is_empty()
            || !change.modified_wires.is_empty()
            || !change.modified_labels.is_empty()
            || change.nets_changed
            || !change.net_delta.is_empty();
        if topology_or_labels_touched
            || (self.tier0.ground_missing_active && !change.edited_parts.is_empty())
        {
            let _ = self.tier0_findings();
            return;
        }
        for &part_id in change.edited_parts.iter().chain(change.modified.iter()) {
            let Some(part_row) = self.part_row(part_id) else {
                let _ = self.tier0_findings();
                return;
            };
            let pr = part_row.index();
            if self.tier0.part_blank_active[pr] || self.tier0.part_unparsed_active[pr] {
                let _ = self.tier0_findings();
                return;
            }
            let Some(part) = doc.part(part_id) else {
                let _ = self.tier0_findings();
                return;
            };
            if part.designator.as_ref() != self.interner.resolve(self.part_designators[pr]) {
                let _ = self.tier0_findings();
                return;
            }
            if let Some(folded) = self.tier0.part_folded_des[pr]
                && let Some(&slot) = self.tier0.dup_map.get(&folded)
                && self.tier0.dup_groups[slot as usize].active
            {
                let _ = self.tier0_findings();
                return;
            }
            let sym_class = self.part_symbol_classes[pr];
            if sym_class == SymbolClass::Component
                && let Some(def) = doc.part_def_id(part_id).and_then(|id| doc.part_def(id))
                && def.is_unmodelled()
                && let Some(sym) = symbols.try_get(part.symbol)
                && let Some((tag, _)) = legacy_numeric_units_tagged(sym.name)
            {
                let cached_valid = self
                    .interner
                    .get(&part.value)
                    .and_then(|val_id| self.tier0.value_unparsed_cache.get(&(val_id, tag)))
                    == Some(&false);
                if !cached_valid {
                    let _ = self.tier0_findings();
                    return;
                }
            }
            // Any touched net with active net-level findings, multiple candidate names, or a
            // label inside `change.dirty` will be refreshed by `recompute_touched_nets` /
            // `tier0_reconcile` even for a value-only edit.
            for p_idx in self.part_pin_ranges[pr].as_usize_range() {
                let nr = self.pin_nets[p_idx].index();
                if self.tier0.net_single_pin_row[nr] != ROW_NONE
                    || self.tier0.net_no_pins_active[nr]
                    || self.tier0.net_names_multiple_active[nr]
                    || self.tier0.net_ground_name_only_active[nr]
                    || self.net_candidate_ranges[nr].len > 0
                {
                    let _ = self.tier0_findings();
                    return;
                }
                if let Some(region) = change.dirty {
                    let labels = &self.csr_labels[self.net_label_ranges[nr].as_usize_range()];
                    if labels
                        .iter()
                        .any(|&lid| doc.label(lid).is_some_and(|l| region.contains(l.at)))
                    {
                        let _ = self.tier0_findings();
                        return;
                    }
                }
            }
        }
    }

    /// Populates `self.tier0` from scratch during [`Circuit::build`].
    pub(crate) fn build_tier0_findings(&mut self, doc: &Doc, symbols: &SymbolLibrary) {
        let part_slots = self.part_ids.len();
        self.tier0.part_blank_active.resize(part_slots, false);
        self.tier0.part_unparsed_active.resize(part_slots, false);
        self.tier0.part_folded_des.resize(part_slots, None);
        self.tier0.part_is_non_ground.resize(part_slots, false);
        if part_slots > 0 {
            self.tier0.dup_map = LookupMap::with_capacity(part_slots);
            self.tier0.dup_groups.reserve(part_slots);
        }

        let net_slots = self.net_ids.len();
        self.tier0.net_single_pin_row.resize(net_slots, ROW_NONE);
        self.tier0.net_no_pins_active.resize(net_slots, false);
        self.tier0
            .net_names_multiple_active
            .resize(net_slots, false);
        self.tier0
            .net_ground_name_only_active
            .resize(net_slots, false);
        self.tier0.net_is_ground_ref.resize(net_slots, false);

        let label_slots = self.label_id_to_net.len();
        self.tier0.label_live.resize(label_slots, false);
        self.tier0.label_dangling_active.resize(label_slots, false);
        self.tier0.label_folded_text.resize(label_slots, None);
        self.tier0.label_raw_text.resize(label_slots, None);

        // One bucket per rule: buckets concatenate in rule order, and each sorts on its own.
        let mut staged: [Vec<FindingSlotKey>; RULE_COUNT] = Default::default();
        let mut stage = |rule: Tier0Rule, entity: u32| {
            staged[rule as usize].push(FindingSlotKey { rule, entity });
        };

        // 1. Parts: non-ground count, designator.blank, value.unparsed, designator.duplicate groups.
        let mut sym_legacy_cache: Vec<LegacyUnitsCacheEntry> = vec![None; symbols.len()];
        let mut last_def_unmodelled: Option<(PartDefId, bool)> = None;
        let mut min_ng_key: Option<(u64, bool)> = None;
        for i in 0..self.part_rows_ordered.len() {
            let part_row = self.part_rows_ordered[i];
            let pr = part_row.index();
            let sym_class = self.part_symbol_classes[pr];
            let des_id = self.part_designators[pr];
            let des = self.interner.resolve(des_id);

            if sym_class != SymbolClass::Ground {
                self.tier0.part_is_non_ground[pr] = true;
                self.tier0.non_ground_part_count += 1;
                let (nat_key, has_nul) = pack_natural_key(des);
                let replace = match (self.tier0.min_non_ground_part, min_ng_key) {
                    (None, _) => true,
                    (Some(cur), Some((cur_key, cur_nul))) => {
                        if !has_nul && !cur_nul {
                            if nat_key < cur_key {
                                true
                            } else if nat_key > cur_key {
                                false
                            } else {
                                cmp_part_canonical(self, doc, symbols, part_row, cur)
                                    == Ordering::Less
                            }
                        } else {
                            cmp_part_canonical(self, doc, symbols, part_row, cur) == Ordering::Less
                        }
                    }
                    (Some(cur), None) => {
                        cmp_part_canonical(self, doc, symbols, part_row, cur) == Ordering::Less
                    }
                };
                if replace {
                    self.tier0.min_non_ground_part = Some(part_row);
                    min_ng_key = Some((nat_key, has_nul));
                }
            }

            if is_blank_designator(des) {
                if !matches!(sym_class, SymbolClass::Ground | SymbolClass::PowerRail) {
                    self.tier0.part_blank_active[pr] = true;
                    stage(Tier0Rule::DesignatorBlank, part_row.0);
                }
            } else {
                let folded_id = if des.bytes().any(|b| b.is_ascii_uppercase()) {
                    fold_ascii_into(des, &mut self.tier0.fold_buf);
                    self.interner.intern(&self.tier0.fold_buf)
                } else {
                    des_id
                };
                self.tier0.part_folded_des[pr] = Some(folded_id);
                let slot = get_or_create_dup_slot(
                    &mut self.tier0.dup_map,
                    &mut self.tier0.dup_groups,
                    &mut self.tier0.dup_free,
                    folded_id,
                );
                self.tier0.dup_groups[slot as usize].members.push(part_row);
            }

            if self.tier0_is_value_unparsed_build(
                doc,
                symbols,
                part_row,
                &mut sym_legacy_cache,
                &mut last_def_unmodelled,
            ) {
                self.tier0.part_unparsed_active[pr] = true;
                stage(Tier0Rule::ValueUnparsed, part_row.0);
            }
        }

        for slot_idx in 0..self.tier0.dup_groups.len() {
            if self.tier0.dup_groups[slot_idx].members.len() >= 2 {
                let mut members = std::mem::take(&mut self.tier0.dup_groups[slot_idx].members);
                members.sort_unstable_by(|&a, &b| cmp_part_canonical(self, doc, symbols, a, b));
                self.tier0.dup_groups[slot_idx].members = members;
                self.tier0.dup_groups[slot_idx].active = true;
                stage(Tier0Rule::DesignatorDuplicate, slot_idx as u32);
            }
        }

        // 2. Nets & Labels: declared ground count, pin.unconnected, net.single_pin, net.no_pins,
        //    names.multiple, ground.name_only, label.dangling, names.case groups.
        for i in 0..self.net_rows_ordered.len() {
            let net_row = self.net_rows_ordered[i];
            let nr = net_row.index();
            let is_gnd_ref = self.net_is_ground_reference(net_row);
            self.tier0.net_is_ground_ref[nr] = is_gnd_ref;
            if is_gnd_ref {
                self.tier0.declared_ground_net_count += 1;
            }

            let pin_range = self.net_pin_ranges[nr];
            match pin_range.len {
                0 => {
                    self.tier0.net_no_pins_active[nr] = true;
                    stage(Tier0Rule::NetNoPins, net_row.0);
                }
                1 => {
                    let pin_row = self.csr_pin_rows[pin_range.start as usize];
                    self.tier0.net_single_pin_row[nr] = pin_row.0;
                    stage(Tier0Rule::NetSinglePin, net_row.0);
                    stage(Tier0Rule::PinUnconnected, pin_row.0);
                }
                _ => {}
            }

            if self.net_candidate_ranges[nr].len > 0 {
                self.tier0.net_names_multiple_active[nr] = true;
                stage(Tier0Rule::NamesMultiple, net_row.0);
            }

            if !is_gnd_ref && self.tier0.net_ground_name_hint[nr] {
                self.tier0.net_ground_name_only_active[nr] = true;
                stage(Tier0Rule::GroundNameOnly, net_row.0);
            }

            let label_start = self.net_label_ranges[nr].start as usize;
            let label_end = label_start + self.net_label_ranges[nr].len as usize;
            for li in label_start..label_end {
                let label_id = self.csr_labels[li];
                let l_idx = label_id.0 as usize;
                self.tier0.label_live[l_idx] = true;

                if is_label_dangling(doc, label_id, &mut self.tier0.query_buf) {
                    self.tier0.label_dangling_active[l_idx] = true;
                    stage(Tier0Rule::LabelDangling, label_id.0);
                }

                let label = doc.label(label_id).expect("live label exists");
                let raw_id = self.interner.intern(&label.text);
                fold_ascii_into(&label.text, &mut self.tier0.fold_buf);
                let folded_id = self.interner.intern(&self.tier0.fold_buf);
                self.tier0.label_raw_text[l_idx] = Some(raw_id);
                self.tier0.label_folded_text[l_idx] = Some(folded_id);
                let slot = get_or_create_case_slot(
                    &mut self.tier0.case_map,
                    &mut self.tier0.case_groups,
                    &mut self.tier0.case_free,
                    folded_id,
                );
                self.tier0.case_groups[slot as usize].members.push(label_id);
            }
        }

        for slot_idx in 0..self.tier0.case_groups.len() {
            if case_group_has_distinct_raw(
                &self.tier0.case_groups[slot_idx].members,
                &self.tier0.label_raw_text,
            ) {
                let mut members = std::mem::take(&mut self.tier0.case_groups[slot_idx].members);
                members.sort_unstable_by(|&a, &b| {
                    make_label_sort_key(doc, a).cmp_cd18(&make_label_sort_key(doc, b))
                });
                self.tier0.case_groups[slot_idx].members = members;
                self.tier0.case_groups[slot_idx].active = true;
                stage(Tier0Rule::NamesCase, slot_idx as u32);
            }
        }

        // 3. Sheet-wide ground.missing
        if self.tier0.non_ground_part_count > 0
            && self.tier0.declared_ground_net_count == 0
            && self.tier0.min_non_ground_part.is_some()
        {
            self.tier0.ground_missing_active = true;
            stage(Tier0Rule::GroundMissing, 0);
        }

        let total = staged.iter().map(Vec::len).sum();
        self.tier0.keys.reserve_exact(total);
        for mut bucket in staged {
            let Some(rule) = bucket.first().map(|key| key.rule) else {
                continue;
            };
            // Net- and pin-keyed buckets were staged while walking nets in CD18 order, which is
            // their sort order.
            if !matches!(
                rule,
                Tier0Rule::NetSinglePin
                    | Tier0Rule::PinUnconnected
                    | Tier0Rule::GroundNameOnly
                    | Tier0Rule::NetNoPins
            ) {
                // Stable and run-adaptive: part buckets usually arrive nearly sorted.
                bucket.sort_by(|&a, &b| self.cmp_slot_keys(doc, symbols, a, b));
            }
            debug_assert!(
                bucket
                    .windows(2)
                    .all(|w| self.cmp_slot_keys(doc, symbols, w[0], w[1]) != Ordering::Greater)
            );
            if let Some(max_entity) = bucket.iter().map(|k| k.entity as usize).max() {
                let col = &mut self.tier0.positions[rule as usize];
                if max_entity >= col.len() {
                    col.resize(max_entity + 1, 0);
                }
            }
            for key in bucket {
                let at = u32::try_from(self.tier0.keys.len()).expect("finding overflow");
                self.tier0.positions[key.rule as usize][key.entity as usize] = at;
                self.tier0.keys.push(key);
            }
        }
    }

    /// Materialises a cold-build finding directly into fresh buffers sized for future pooling,
    /// avoiding redundant `handle_buf` copying and empty-pool checks (`CB2`, `CB9`).
    fn tier0_new_item_cold(&self, key: FindingSlotKey) -> FindingItem {
        let rule = key.rule;
        let entity = key.entity as usize;
        let mut id = String::with_capacity(POOLED_ID_CAPACITY);
        id.push_str(rule.id());
        let make_handle = |prefix: &str, raw_id: u32, pin: Option<u32>| -> String {
            let mut h = String::with_capacity(POOLED_HANDLE_CAPACITY);
            h.push_str(prefix);
            push_decimal(&mut h, raw_id);
            if let Some(pin) = pin {
                h.push('#');
                push_decimal(&mut h, pin);
            }
            h
        };
        let handles = match rule {
            Tier0Rule::NetSinglePin | Tier0Rule::GroundNameOnly | Tier0Rule::NetNoPins => {
                let mut h = String::with_capacity(POOLED_HANDLE_CAPACITY);
                match &self.net_keys[entity] {
                    CircuitKey::Pin { part, pin } => {
                        h.push_str("net:pin:");
                        push_decimal(&mut h, part.0);
                        h.push('.');
                        push_decimal(&mut h, *pin);
                    }
                    other => {
                        let _ = write!(h, "{other}");
                    }
                }
                vec![h]
            }
            Tier0Rule::PinUnconnected => {
                let part = self.part_ids[self.pin_part_rows[entity].index()].0;
                vec![make_handle("part:", part, Some(self.pin_indices[entity]))]
            }
            Tier0Rule::DesignatorDuplicate => {
                let members = &self.tier0.dup_groups[entity].members;
                let mut out = Vec::with_capacity(members.len());
                for &row in members {
                    out.push(make_handle("part:", self.part_ids[row.index()].0, None));
                }
                out
            }
            Tier0Rule::DesignatorBlank | Tier0Rule::ValueUnparsed => {
                vec![make_handle("part:", self.part_ids[entity].0, None)]
            }
            Tier0Rule::GroundMissing => {
                let row = self
                    .tier0
                    .min_non_ground_part
                    .expect("ground.missing names the first non-ground part");
                vec![make_handle("part:", self.part_ids[row.index()].0, None)]
            }
            Tier0Rule::LabelDangling => vec![make_handle("label:", key.entity, None)],
            Tier0Rule::NamesCase => {
                let members = &self.tier0.case_groups[entity].members;
                let mut out = Vec::with_capacity(members.len());
                for &label in members {
                    out.push(make_handle("label:", label.0, None));
                }
                out
            }
            Tier0Rule::NamesMultiple => {
                let labels = &self.csr_labels[self.net_label_ranges[entity].as_usize_range()];
                let mut out = Vec::with_capacity(labels.len());
                for &label in labels {
                    out.push(make_handle("label:", label.0, None));
                }
                out
            }
        };
        FindingItem {
            id,
            tier: 0,
            severity: rule.severity(),
            evidence: rule.evidence(),
            handles,
        }
    }

    /// Materialises the finding for `key` from the current circuit, reusing pooled buffers.
    fn tier0_new_item(&mut self, key: FindingSlotKey) -> FindingItem {
        let rule = key.rule;
        let entity = key.entity as usize;
        let handles = match rule {
            Tier0Rule::DesignatorDuplicate => self.tier0.dup_groups[entity].members.len(),
            Tier0Rule::NamesCase => self.tier0.case_groups[entity].members.len(),
            Tier0Rule::NamesMultiple => self.net_label_ranges[entity].len as usize,
            _ => 1,
        };
        let mut item = self.tier0.pool.take_item(rule, handles);
        let tier0 = &mut self.tier0;
        let buf = &mut tier0.handle_buf;
        let pool = &mut tier0.pool;
        let mut push = |item: &mut FindingItem, prefix: &str, id: u32, pin: Option<u32>| {
            buf.clear();
            buf.push_str(prefix);
            push_decimal(buf, id);
            if let Some(pin) = pin {
                buf.push('#');
                push_decimal(buf, pin);
            }
            item.handles.push(pool.take_handle(buf));
        };
        match rule {
            Tier0Rule::DesignatorDuplicate => {
                for &row in &tier0.dup_groups[entity].members {
                    push(&mut item, "part:", self.part_ids[row.index()].0, None);
                }
            }
            Tier0Rule::DesignatorBlank | Tier0Rule::ValueUnparsed => {
                push(&mut item, "part:", self.part_ids[entity].0, None);
            }
            Tier0Rule::GroundMissing => {
                let row = tier0
                    .min_non_ground_part
                    .expect("ground.missing names the first non-ground part");
                push(&mut item, "part:", self.part_ids[row.index()].0, None);
            }
            Tier0Rule::LabelDangling => push(&mut item, "label:", key.entity, None),
            Tier0Rule::NamesCase => {
                for &label in &tier0.case_groups[entity].members {
                    push(&mut item, "label:", label.0, None);
                }
            }
            Tier0Rule::NamesMultiple => {
                for &label in &self.csr_labels[self.net_label_ranges[entity].as_usize_range()] {
                    push(&mut item, "label:", label.0, None);
                }
            }
            Tier0Rule::NetSinglePin | Tier0Rule::GroundNameOnly | Tier0Rule::NetNoPins => {
                match &self.net_keys[entity] {
                    CircuitKey::Pin { part, pin } => {
                        buf.clear();
                        buf.push_str("net:pin:");
                        push_decimal(buf, part.0);
                        buf.push('.');
                        push_decimal(buf, *pin);
                    }
                    other => {
                        buf.clear();
                        let _ = write!(buf, "{other}");
                    }
                }
                item.handles.push(pool.take_handle(buf));
            }
            Tier0Rule::PinUnconnected => {
                let part = self.part_ids[self.pin_part_rows[entity].index()].0;
                push(&mut item, "part:", part, Some(self.pin_indices[entity]));
            }
        }
        item
    }

    #[inline]
    pub(crate) fn cmp_slot_keys(
        &self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        a: FindingSlotKey,
        b: FindingSlotKey,
    ) -> Ordering {
        (a.rule as u8)
            .cmp(&(b.rule as u8))
            .then_with(|| self.cmp_same_rule_entities(doc, symbols, a.rule, a.entity, b.entity))
    }

    fn cmp_same_rule_entities(
        &self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        rule: Tier0Rule,
        ea: u32,
        eb: u32,
    ) -> Ordering {
        if ea == eb {
            return Ordering::Equal;
        }
        match rule {
            Tier0Rule::DesignatorDuplicate => {
                let ma = &self.tier0.dup_groups[ea as usize].members;
                let mb = &self.tier0.dup_groups[eb as usize].members;
                ma.first()
                    .zip(mb.first())
                    .map_or_else(
                        || ma.len().cmp(&mb.len()),
                        |(&pa, &pb)| cmp_part_canonical(self, doc, symbols, pa, pb),
                    )
                    .then_with(|| ea.cmp(&eb))
            }
            Tier0Rule::DesignatorBlank | Tier0Rule::ValueUnparsed => {
                cmp_part_canonical(self, doc, symbols, PartRow(ea), PartRow(eb))
            }
            Tier0Rule::GroundMissing => Ordering::Equal,
            Tier0Rule::LabelDangling => make_label_sort_key(doc, LabelId(ea))
                .cmp_cd18(&make_label_sort_key(doc, LabelId(eb))),
            Tier0Rule::NamesCase => {
                let ma = &self.tier0.case_groups[ea as usize].members;
                let mb = &self.tier0.case_groups[eb as usize].members;
                ma.first()
                    .zip(mb.first())
                    .map_or_else(
                        || ma.len().cmp(&mb.len()),
                        |(&la, &lb)| {
                            make_label_sort_key(doc, la).cmp_cd18(&make_label_sort_key(doc, lb))
                        },
                    )
                    .then_with(|| ea.cmp(&eb))
            }
            Tier0Rule::NamesMultiple => {
                let la = self.net_labels(NetRow(ea)).first().copied();
                let lb = self.net_labels(NetRow(eb)).first().copied();
                la.zip(lb).map_or_else(
                    || ea.cmp(&eb),
                    |(a, b)| make_label_sort_key(doc, a).cmp_cd18(&make_label_sort_key(doc, b)),
                )
            }
            // The CD18 net order is settled before findings are compared, so a net's place in it
            // is its sort key.
            Tier0Rule::NetSinglePin | Tier0Rule::GroundNameOnly | Tier0Rule::NetNoPins => {
                self.net_order_pos[ea as usize].cmp(&self.net_order_pos[eb as usize])
            }
            // An unconnected pin is alone on its net, so pins sort as their nets do.
            Tier0Rule::PinUnconnected => {
                let place = |pin: u32| self.net_order_pos[self.pin_nets[pin as usize].index()];
                place(ea).cmp(&place(eb))
            }
        }
    }

    /// Clears `tier0` update scratch at the start of [`Circuit::update`].
    pub(crate) fn tier0_begin_update(&mut self) {
        self.tier0.splice.clear();
        self.tier0.pending.clear();
        let mut stamp = self.tier0.hint_gen.wrapping_add(1);
        if stamp == 0 {
            self.tier0.pin_hint.fill((0, 0));
            stamp = 1;
        }
        self.tier0.hint_gen = stamp;
        self.tier0.edited_min = None;
        self.tier0.dirty_parts.clear();
        self.tier0.dirty_labels.clear();
        self.tier0.dirty_dup_slots.clear();
        self.tier0.dirty_case_slots.clear();
    }

    /// Ensures `tier0` part columns cover `part_cap` slots.
    pub(crate) fn tier0_ensure_part_cap(&mut self, part_cap: usize) {
        if self.tier0.part_blank_active.len() < part_cap {
            self.tier0.part_blank_active.resize(part_cap, false);
            self.tier0.part_unparsed_active.resize(part_cap, false);
            self.tier0.part_folded_des.resize(part_cap, None);
            self.tier0.part_is_non_ground.resize(part_cap, false);
        }
    }

    /// Ensures `tier0` label columns cover `label_cap` slots.
    pub(crate) fn tier0_ensure_label_cap(&mut self, label_cap: usize) {
        if self.tier0.label_live.len() < label_cap {
            self.tier0.label_live.resize(label_cap, false);
            self.tier0.label_dangling_active.resize(label_cap, false);
            self.tier0.label_folded_text.resize(label_cap, None);
            self.tier0.label_raw_text.resize(label_cap, None);
        }
    }

    /// Ensures `tier0` net columns cover `net_cap` slots.
    pub(crate) fn tier0_ensure_net_cap(&mut self, net_cap: usize) {
        if self.tier0.net_single_pin_row.len() < net_cap {
            self.tier0.net_single_pin_row.resize(net_cap, ROW_NONE);
            self.tier0.net_no_pins_active.resize(net_cap, false);
            self.tier0.net_names_multiple_active.resize(net_cap, false);
            self.tier0
                .net_ground_name_only_active
                .resize(net_cap, false);
            self.tier0.net_ground_name_hint.resize(net_cap, false);
            self.tier0.net_is_ground_ref.resize(net_cap, false);
        }
    }

    /// Removes active findings and group memberships for removed/retired/edited items BEFORE
    /// `Circuit::update` mutates part/net/label columns (`C1.6`, `CD5`).
    pub(crate) fn tier0_pre_apply(&mut self, change: &omnia_doc::Change) {
        for &item in &change.removed {
            match item {
                ItemId::Part(part_id) => {
                    if let Some(part_row) = self.part_row(part_id) {
                        self.tier0_remove_part_pre(part_row);
                    }
                }
                ItemId::Label(label_id) => {
                    self.tier0_remove_label_pre(label_id);
                }
                ItemId::Wire(_) => {}
            }
        }

        for &net_id in &change.net_delta.retired {
            if let Some(row) = self.net_id_to_row.get(net_id) {
                self.tier0_clear_net_findings(row);
                let r = row.index();
                if self.tier0.net_is_ground_ref[r] {
                    self.tier0.declared_ground_net_count -= 1;
                    self.tier0.net_is_ground_ref[r] = false;
                }
                self.tier0.net_ground_name_hint[r] = false;
            }
        }

        for &part_id in change.edited_parts.iter().chain(change.modified.iter()) {
            if let Some(part_row) = self.part_row(part_id) {
                self.tier0_mark_part_edited_pre(part_row);
            }
        }

        for &label_id in change
            .modified_labels
            .iter()
            .chain(change.net_delta.labels.iter())
        {
            self.tier0_mark_label_edited_pre(label_id);
        }
    }

    fn tier0_remove_part_pre(&mut self, part_row: PartRow) {
        let pr = part_row.index();
        if self.tier0.part_blank_active[pr] {
            self.tier0.part_blank_active[pr] = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::DesignatorBlank,
                entity: part_row.0,
            });
        }
        if self.tier0.part_unparsed_active[pr] {
            self.tier0.part_unparsed_active[pr] = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::ValueUnparsed,
                entity: part_row.0,
            });
        }
        if let Some(folded) = self.tier0.part_folded_des[pr].take()
            && let Some(&slot) = self.tier0.dup_map.get(&folded)
        {
            let members = &mut self.tier0.dup_groups[slot as usize].members;
            if let Some(pos) = members.iter().position(|&r| r == part_row) {
                members.swap_remove(pos);
            }
            self.tier0.dirty_dup_slots.push(slot);
        }
        if self.tier0.part_is_non_ground[pr] {
            self.tier0.part_is_non_ground[pr] = false;
            self.tier0.non_ground_part_count -= 1;
            if self.tier0.min_non_ground_part == Some(part_row) {
                self.tier0.min_non_ground_part = None;
            }
        }
    }

    fn tier0_mark_part_edited_pre(&mut self, part_row: PartRow) {
        let pr = part_row.index();
        if self.tier0.part_blank_active[pr] {
            self.tier0.part_blank_active[pr] = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::DesignatorBlank,
                entity: part_row.0,
            });
        }
        if self.tier0.part_unparsed_active[pr] {
            self.tier0.part_unparsed_active[pr] = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::ValueUnparsed,
                entity: part_row.0,
            });
        }
        if let Some(folded) = self.tier0.part_folded_des[pr]
            && let Some(&slot) = self.tier0.dup_map.get(&folded)
            && self.tier0.dup_groups[slot as usize].active
        {
            self.tier0.dirty_dup_slots.push(slot);
        }
        if self.tier0.min_non_ground_part == Some(part_row) {
            self.tier0.edited_min = Some((part_row, self.part_designators[pr]));
        }
        self.tier0.dirty_parts.push(part_row);
    }

    fn tier0_remove_label_pre(&mut self, label_id: LabelId) {
        let l_idx = label_id.0 as usize;
        if l_idx >= self.tier0.label_live.len() || !self.tier0.label_live[l_idx] {
            return;
        }
        if self.tier0.label_dangling_active[l_idx] {
            self.tier0.label_dangling_active[l_idx] = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::LabelDangling,
                entity: label_id.0,
            });
        }
        if let Some(folded) = self.tier0.label_folded_text[l_idx].take()
            && let Some(&slot) = self.tier0.case_map.get(&folded)
        {
            let members = &mut self.tier0.case_groups[slot as usize].members;
            if let Some(pos) = members.iter().position(|&id| id == label_id) {
                members.swap_remove(pos);
            }
            self.tier0.dirty_case_slots.push(slot);
        }
        self.tier0.label_raw_text[l_idx] = None;
        self.tier0.label_live[l_idx] = false;
    }

    fn tier0_mark_label_edited_pre(&mut self, label_id: LabelId) {
        let l_idx = label_id.0 as usize;
        if l_idx >= self.tier0.label_live.len() || !self.tier0.label_live[l_idx] {
            return;
        }
        if self.tier0.label_dangling_active[l_idx] {
            self.tier0.label_dangling_active[l_idx] = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::LabelDangling,
                entity: label_id.0,
            });
        }
        if let Some(folded) = self.tier0.label_folded_text[l_idx]
            && let Some(&slot) = self.tier0.case_map.get(&folded)
        {
            self.tier0.dirty_case_slots.push(slot);
        }
        self.tier0.dirty_labels.push(label_id);
    }

    /// Clears all per-net findings (and attached `pin.unconnected`) for `net_row`.
    pub(crate) fn tier0_clear_net_findings(&mut self, net_row: NetRow) {
        let nr = net_row.index();
        let old_pin = self.tier0.net_single_pin_row[nr];
        if old_pin != ROW_NONE {
            self.tier0.net_single_pin_row[nr] = ROW_NONE;
            let at = self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::NetSinglePin,
                entity: net_row.0,
            });
            let pin = old_pin as usize;
            if pin >= self.tier0.pin_hint.len() {
                self.tier0.pin_hint.resize(pin + 1, (0, 0));
            }
            self.tier0.pin_hint[pin] = (self.tier0.hint_gen, at);
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::PinUnconnected,
                entity: old_pin,
            });
        }
        if self.tier0.net_no_pins_active[nr] {
            self.tier0.net_no_pins_active[nr] = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::NetNoPins,
                entity: net_row.0,
            });
        }
        if self.tier0.net_names_multiple_active[nr] {
            self.tier0.net_names_multiple_active[nr] = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::NamesMultiple,
                entity: net_row.0,
            });
        }
        if self.tier0.net_ground_name_only_active[nr] {
            self.tier0.net_ground_name_only_active[nr] = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::GroundNameOnly,
                entity: net_row.0,
            });
        }
    }

    /// Reconciles all dirty parts, labels, designator/case groups, touched nets, and
    /// `ground.missing` after graph and `net_rows_ordered` updates finish.
    pub(crate) fn tier0_reconcile(
        &mut self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        dirty: Option<Rect>,
    ) {
        // 1. Reconcile dirty parts (added, edited_parts, modified).
        self.tier0.dirty_parts.sort_unstable();
        self.tier0.dirty_parts.dedup();
        for di in 0..self.tier0.dirty_parts.len() {
            let part_row = self.tier0.dirty_parts[di];
            let pr = part_row.index();
            let part_id = self.part_ids[pr];
            if self.part_row(part_id) != Some(part_row) {
                continue;
            }
            let sym_class = self.part_symbol_classes[pr];

            let old_non_gnd = self.tier0.part_is_non_ground[pr];
            let new_non_gnd = sym_class != SymbolClass::Ground;
            self.tier0.part_is_non_ground[pr] = new_non_gnd;
            match (old_non_gnd, new_non_gnd) {
                (false, true) => self.tier0.non_ground_part_count += 1,
                (true, false) => self.tier0.non_ground_part_count -= 1,
                _ => {}
            }
            if new_non_gnd
                && self.tier0.min_non_ground_part.is_some_and(|cur| {
                    cur != part_row
                        && cmp_part_canonical(self, doc, symbols, part_row, cur) == Ordering::Less
                })
            {
                self.tier0.min_non_ground_part = Some(part_row);
            }

            let des_id = self.part_designators[pr];
            let des = self.interner.resolve(des_id);
            let new_folded = if is_blank_designator(des) {
                if !matches!(sym_class, SymbolClass::Ground | SymbolClass::PowerRail) {
                    self.tier0.part_blank_active[pr] = true;
                    self.tier0_insert_finding(Tier0Rule::DesignatorBlank, part_row.0);
                }
                None
            } else if des.bytes().any(|b| b.is_ascii_uppercase()) {
                fold_ascii_into(des, &mut self.tier0.fold_buf);
                Some(self.interner.intern(&self.tier0.fold_buf))
            } else {
                Some(des_id)
            };

            let old_folded = self.tier0.part_folded_des[pr];
            if old_folded != new_folded {
                if let Some(old_id) = old_folded
                    && let Some(&old_slot) = self.tier0.dup_map.get(&old_id)
                {
                    let members = &mut self.tier0.dup_groups[old_slot as usize].members;
                    if let Some(pos) = members.iter().position(|&r| r == part_row) {
                        members.swap_remove(pos);
                    }
                    self.tier0.dirty_dup_slots.push(old_slot);
                }
                if let Some(new_id) = new_folded {
                    let new_slot = get_or_create_dup_slot(
                        &mut self.tier0.dup_map,
                        &mut self.tier0.dup_groups,
                        &mut self.tier0.dup_free,
                        new_id,
                    );
                    let members = &mut self.tier0.dup_groups[new_slot as usize].members;
                    if !members.contains(&part_row) {
                        members.push(part_row);
                    }
                    self.tier0.dirty_dup_slots.push(new_slot);
                }
                self.tier0.part_folded_des[pr] = new_folded;
            }

            let val_id = self.part_values[pr];
            let symbol = self.part_symbols[pr];
            if self.tier0_is_value_unparsed_cached(doc, symbols, part_id, sym_class, symbol, val_id)
            {
                self.tier0.part_unparsed_active[pr] = true;
                self.tier0_insert_finding(Tier0Rule::ValueUnparsed, part_row.0);
            }
        }

        // If the first non-ground part was edited but keeps a designator no other part shares, it
        // still precedes every unedited part, so the comparisons above settled the new first.
        // Otherwise `ground.missing` has to look for the first part again.
        if let Some((row, designator)) = self.tier0.edited_min.take() {
            let pr = row.index();
            let alone = self.tier0.part_folded_des[pr]
                .and_then(|folded| self.tier0.dup_map.get(&folded))
                .is_some_and(|&slot| self.tier0.dup_groups[slot as usize].members.len() == 1);
            if !(alone
                && self.part_designators[pr] == designator
                && self.tier0.part_is_non_ground[pr])
            {
                self.tier0.min_non_ground_part = None;
            }
        }

        // 2. Collect labels on touched nets whose connection state could have changed, which is
        // only inside the changed region, and reconcile them with the edited labels.
        if let Some(region) = dirty {
            for ti in 0..self.scratch.touched_nets.len() {
                let net_row = self.scratch.touched_nets[ti];
                let range = self.net_label_ranges[net_row.index()].as_usize_range();
                for li in range {
                    let lid = self.csr_labels[li];
                    if doc
                        .label(lid)
                        .is_some_and(|label| region.contains(label.at))
                    {
                        self.tier0.dirty_labels.push(lid);
                    }
                }
            }
        }
        self.tier0.dirty_labels.sort_unstable_by_key(|l| l.0);
        self.tier0.dirty_labels.dedup();

        for di in 0..self.tier0.dirty_labels.len() {
            let label_id = self.tier0.dirty_labels[di];
            let l_idx = label_id.0 as usize;
            if l_idx >= self.tier0.label_live.len() || !self.tier0.label_live[l_idx] {
                continue;
            }
            if self.tier0.label_dangling_active[l_idx] {
                self.tier0.label_dangling_active[l_idx] = false;
                self.tier0_remove_finding_key(FindingSlotKey {
                    rule: Tier0Rule::LabelDangling,
                    entity: label_id.0,
                });
            }

            let label = doc.label(label_id).expect("live label exists");
            let raw_id = self.interner.intern(&label.text);
            fold_ascii_into(&label.text, &mut self.tier0.fold_buf);
            let new_folded = self.interner.intern(&self.tier0.fold_buf);

            let old_folded = self.tier0.label_folded_text[l_idx];
            let old_raw = self.tier0.label_raw_text[l_idx];
            if old_folded != Some(new_folded) {
                if let Some(old_id) = old_folded
                    && let Some(&old_slot) = self.tier0.case_map.get(&old_id)
                {
                    let members = &mut self.tier0.case_groups[old_slot as usize].members;
                    if let Some(pos) = members.iter().position(|&id| id == label_id) {
                        members.swap_remove(pos);
                    }
                    self.tier0.dirty_case_slots.push(old_slot);
                }
                let new_slot = get_or_create_case_slot(
                    &mut self.tier0.case_map,
                    &mut self.tier0.case_groups,
                    &mut self.tier0.case_free,
                    new_folded,
                );
                let members = &mut self.tier0.case_groups[new_slot as usize].members;
                if !members.contains(&label_id) {
                    members.push(label_id);
                }
                self.tier0.dirty_case_slots.push(new_slot);
                self.tier0.label_folded_text[l_idx] = Some(new_folded);
            } else if old_raw != Some(raw_id)
                && let Some(&slot) = self.tier0.case_map.get(&new_folded)
            {
                self.tier0.dirty_case_slots.push(slot);
            }
            self.tier0.label_raw_text[l_idx] = Some(raw_id);

            if is_label_dangling(doc, label_id, &mut self.tier0.query_buf) {
                self.tier0.label_dangling_active[l_idx] = true;
                self.tier0_insert_finding(Tier0Rule::LabelDangling, label_id.0);
            }
        }

        // 3. Reconcile dirty designator.duplicate groups.
        // Clear all dirty groups from active findings BEFORE inserting any rebuilt group so
        // `partition_point` never compares against stale/mutated members in another dirty group.
        self.tier0.dirty_dup_slots.sort_unstable();
        self.tier0.dirty_dup_slots.dedup();
        for di in 0..self.tier0.dirty_dup_slots.len() {
            let slot = self.tier0.dirty_dup_slots[di];
            if self.tier0.dup_groups[slot as usize].active {
                self.tier0.dup_groups[slot as usize].active = false;
                self.tier0_remove_finding_key(FindingSlotKey {
                    rule: Tier0Rule::DesignatorDuplicate,
                    entity: slot,
                });
            }
        }
        for di in 0..self.tier0.dirty_dup_slots.len() {
            let slot = self.tier0.dirty_dup_slots[di];
            if self.tier0.dup_groups[slot as usize].members.is_empty() {
                let key = self.tier0.dup_groups[slot as usize].key;
                self.tier0.dup_map.remove(&key);
                self.tier0.dup_free.push(slot);
            } else if self.tier0.dup_groups[slot as usize].members.len() >= 2 {
                let mut members = std::mem::take(&mut self.tier0.dup_groups[slot as usize].members);
                members.sort_unstable_by(|&a, &b| cmp_part_canonical(self, doc, symbols, a, b));
                self.tier0.dup_groups[slot as usize].members = members;
                self.tier0.dup_groups[slot as usize].active = true;
                self.tier0_insert_finding(Tier0Rule::DesignatorDuplicate, slot);
            }
        }

        // 4. Reconcile dirty names.case groups.
        // Clear all dirty groups BEFORE inserting any rebuilt group for the same `partition_point`
        // invariant as step 3.
        self.tier0.dirty_case_slots.sort_unstable();
        self.tier0.dirty_case_slots.dedup();
        for di in 0..self.tier0.dirty_case_slots.len() {
            let slot = self.tier0.dirty_case_slots[di];
            if self.tier0.case_groups[slot as usize].active {
                self.tier0.case_groups[slot as usize].active = false;
                self.tier0_remove_finding_key(FindingSlotKey {
                    rule: Tier0Rule::NamesCase,
                    entity: slot,
                });
            }
        }
        for di in 0..self.tier0.dirty_case_slots.len() {
            let slot = self.tier0.dirty_case_slots[di];
            if self.tier0.case_groups[slot as usize].members.is_empty() {
                let key = self.tier0.case_groups[slot as usize].key;
                self.tier0.case_map.remove(&key);
                self.tier0.case_free.push(slot);
            } else if case_group_has_distinct_raw(
                &self.tier0.case_groups[slot as usize].members,
                &self.tier0.label_raw_text,
            ) {
                let mut members =
                    std::mem::take(&mut self.tier0.case_groups[slot as usize].members);
                members.sort_unstable_by(|&a, &b| {
                    make_label_sort_key(doc, a).cmp_cd18(&make_label_sort_key(doc, b))
                });
                self.tier0.case_groups[slot as usize].members = members;
                self.tier0.case_groups[slot as usize].active = true;
                self.tier0_insert_finding(Tier0Rule::NamesCase, slot);
            }
        }

        // 5. Restate the findings of nets whose record or place changed; others kept theirs.
        for ti in 0..self.scratch.refresh_nets.len() {
            let net_row = self.scratch.refresh_nets[ti];
            let nr = net_row.index();

            let old_gnd_ref = self.tier0.net_is_ground_ref[nr];
            let new_gnd_ref = self.net_is_ground_reference(net_row);
            self.tier0.net_is_ground_ref[nr] = new_gnd_ref;
            match (old_gnd_ref, new_gnd_ref) {
                (false, true) => self.tier0.declared_ground_net_count += 1,
                (true, false) => self.tier0.declared_ground_net_count -= 1,
                _ => {}
            }

            let pin_range = self.net_pin_ranges[nr];
            match pin_range.len {
                0 => {
                    self.tier0.net_no_pins_active[nr] = true;
                    self.tier0_insert_finding(Tier0Rule::NetNoPins, net_row.0);
                }
                1 => {
                    let pin_row = self.csr_pin_rows[pin_range.start as usize];
                    self.tier0.net_single_pin_row[nr] = pin_row.0;
                    let hint = match self.tier0.pin_hint.get(pin_row.index()) {
                        Some(&(stamp, at)) if stamp == self.tier0.hint_gen => Some(at),
                        _ => None,
                    };
                    self.tier0_insert_hinted(Tier0Rule::NetSinglePin, net_row.0, hint);
                    self.tier0_insert_finding(Tier0Rule::PinUnconnected, pin_row.0);
                }
                _ => {}
            }

            if self.net_candidate_ranges[nr].len > 0 {
                self.tier0.net_names_multiple_active[nr] = true;
                self.tier0_insert_finding(Tier0Rule::NamesMultiple, net_row.0);
            }

            if !new_gnd_ref && self.tier0.net_ground_name_hint[nr] {
                self.tier0.net_ground_name_only_active[nr] = true;
                self.tier0_insert_finding(Tier0Rule::GroundNameOnly, net_row.0);
            }
        }

        // 6. Reconcile ground.missing.
        let want_ground_missing =
            self.tier0.non_ground_part_count > 0 && self.tier0.declared_ground_net_count == 0;
        if want_ground_missing {
            if self.tier0.min_non_ground_part.is_none() {
                let mut best: Option<PartRow> = None;
                for i in 0..self.part_rows_ordered.len() {
                    let pr = self.part_rows_ordered[i];
                    if self.tier0.part_is_non_ground[pr.index()]
                        && best.is_none_or(|cur| {
                            cmp_part_canonical(self, doc, symbols, pr, cur) == Ordering::Less
                        })
                    {
                        best = Some(pr);
                    }
                }
                self.tier0.min_non_ground_part = best;
            }
            if let Some(min_pr) = self.tier0.min_non_ground_part {
                let part_id = self.part_ids[min_pr.index()];
                self.tier0.handle_buf.clear();
                let _ = write!(self.tier0.handle_buf, "part:{}", part_id.0);
                if self.tier0.ground_missing_active {
                    let idx = self.tier0.positions[Tier0Rule::GroundMissing as usize][0] as usize;
                    debug_assert_eq!(self.tier0.keys[idx].rule, Tier0Rule::GroundMissing);
                    if let Some(findings) = self.tier0.findings.get_mut()
                        && findings[idx].handles.first() != Some(&self.tier0.handle_buf)
                    {
                        if let Some(existing) = findings[idx].handles.first_mut() {
                            existing.clear();
                            existing.push_str(&self.tier0.handle_buf);
                        } else {
                            let h = self.tier0.pool.take_handle(&self.tier0.handle_buf);
                            findings[idx].handles.push(h);
                        }
                    }
                } else {
                    self.tier0.ground_missing_active = true;
                    self.tier0_insert_finding(Tier0Rule::GroundMissing, 0);
                }
            }
        } else if self.tier0.ground_missing_active {
            self.tier0.ground_missing_active = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::GroundMissing,
                entity: 0,
            });
        }

        self.tier0_flush(doc, symbols);
    }

    /// Stages removal of the live finding `target`, returning its index. The vectors are edited by
    /// [`Circuit::tier0_flush`]; until then the key is marked removed and never compared.
    fn tier0_remove_finding_key(&mut self, target: FindingSlotKey) -> u32 {
        let at = self.tier0.positions[target.rule as usize][target.entity as usize];
        let key = &mut self.tier0.keys[at as usize];
        debug_assert_eq!(*key, target, "active findings are positioned");
        key.entity = REMOVED_ENTITY;
        self.tier0.splice.remove(at as usize);
        at
    }

    /// Stages insertion of the finding `(rule, entity)`.
    fn tier0_insert_finding(&mut self, rule: Tier0Rule, entity: u32) {
        self.tier0_insert_hinted(rule, entity, None);
    }

    /// As [`Circuit::tier0_insert_finding`], with the index of a removed finding that sorted at
    /// the same place. Without a hint, a finding removed under the same key supplies one.
    fn tier0_insert_hinted(&mut self, rule: Tier0Rule, entity: u32, hint: Option<u32>) {
        let hint = hint.unwrap_or_else(|| {
            self.tier0.positions[rule as usize]
                .get(entity as usize)
                .copied()
                .filter(|&at| {
                    self.tier0.keys.get(at as usize)
                        == Some(&FindingSlotKey {
                            rule,
                            entity: REMOVED_ENTITY,
                        })
                })
                .unwrap_or(REMOVED_ENTITY)
        });
        self.tier0
            .pending
            .push((FindingSlotKey { rule, entity }, hint));
    }

    /// Applies the staged removals and insertions in one pass (`CB1`).
    fn tier0_flush(&mut self, doc: &Doc, symbols: &SymbolLibrary) {
        if !self.tier0.splice.has_removals() && self.tier0.pending.is_empty() {
            return;
        }
        debug_assert!(
            self.tier0.findings.get().is_some(),
            "tier0_ensure_materialized_for_change must materialize findings before any Tier 0 mutation"
        );
        let materialized = self.tier0.findings.get().is_some();
        self.tier0.splice.seal_removals();
        if materialized {
            let tier0 = &mut self.tier0;
            let findings = tier0
                .findings
                .get_mut()
                .expect("materialized findings present");
            for &at in tier0.splice.removals() {
                let item = std::mem::replace(&mut findings[at as usize], empty_finding());
                tier0.pool.recycle(item);
            }
        }

        let mut pending = std::mem::take(&mut self.tier0.pending);
        let len = self.tier0.keys.len();
        let mut splice = std::mem::take(&mut self.tier0.splice);
        // Each pending finding's hint becomes its position.
        for (key, place) in &mut pending {
            let hint = (*place != REMOVED_ENTITY).then_some(*place as usize);
            let at = splice.lower_bound(len, hint, |i| {
                self.cmp_slot_keys(doc, symbols, self.tier0.keys[i], *key) == Ordering::Less
            });
            *place = u32::try_from(at).expect("finding overflow");
        }
        pending.sort_unstable_by(|&(a, at_a), &(b, at_b)| {
            at_a.cmp(&at_b)
                .then_with(|| self.cmp_slot_keys(doc, symbols, a, b))
        });
        for &(_, at) in &pending {
            splice.insert(at as usize);
        }
        let mut items = std::mem::take(&mut self.tier0.pending_items);
        items.clear();
        if materialized {
            for &(key, _) in &pending {
                let item = self.tier0_new_item(key);
                items.push(item);
            }
        }

        let new_len = splice.new_len(len);
        if new_len > len {
            self.tier0.keys.resize(
                new_len,
                FindingSlotKey {
                    rule: Tier0Rule::GroundMissing,
                    entity: REMOVED_ENTITY,
                },
            );
            if let Some(findings) = self.tier0.findings.get_mut() {
                findings.resize_with(new_len, empty_finding);
            }
        }
        let tier0 = &mut self.tier0;
        let keys = &mut tier0.keys;
        let positions = &mut tier0.positions;
        if let Some(findings) = tier0.findings.get_mut() {
            splice.apply(len, |range, left, k| {
                rotate_column(keys, range.clone(), left, k);
                rotate_column(findings, range, left, k);
            });
            for ((&slot, &(key, _)), item) in splice
                .inserted_slots()
                .iter()
                .zip(&pending)
                .zip(items.drain(..))
            {
                keys[slot as usize] = key;
                findings[slot as usize] = item;
                set_position(positions, key, slot);
            }
            keys.truncate(new_len);
            findings.truncate(new_len);
        } else {
            splice.apply(len, |range, left, k| {
                rotate_column(keys, range, left, k);
            });
            for (&slot, &(key, _)) in splice.inserted_slots().iter().zip(&pending) {
                keys[slot as usize] = key;
                set_position(positions, key, slot);
            }
            keys.truncate(new_len);
        }
        for range in splice.moved_ranges() {
            for at in range {
                let key = tier0.keys[at];
                tier0.positions[key.rule as usize][key.entity as usize] =
                    u32::try_from(at).expect("finding overflow");
            }
        }
        pending.clear();
        tier0.pending = pending;
        tier0.pending_items = items;
        tier0.splice = splice;
    }
}

/// Appends `value` in decimal.
const DIGIT_PAIRS: [&str; 100] = [
    "00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13", "14", "15",
    "16", "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31",
    "32", "33", "34", "35", "36", "37", "38", "39", "40", "41", "42", "43", "44", "45", "46", "47",
    "48", "49", "50", "51", "52", "53", "54", "55", "56", "57", "58", "59", "60", "61", "62", "63",
    "64", "65", "66", "67", "68", "69", "70", "71", "72", "73", "74", "75", "76", "77", "78", "79",
    "80", "81", "82", "83", "84", "85", "86", "87", "88", "89", "90", "91", "92", "93", "94", "95",
    "96", "97", "98", "99",
];

#[inline]
pub(crate) fn push_decimal(out: &mut String, value: u32) {
    if value < 10 {
        out.push_str(&DIGIT_PAIRS[value as usize][1..]);
        return;
    }
    if value < 100 {
        out.push_str(DIGIT_PAIRS[value as usize]);
        return;
    }
    if value < 10_000 {
        let hi = (value / 100) as usize;
        let lo = (value % 100) as usize;
        if hi < 10 {
            out.push_str(&DIGIT_PAIRS[hi][1..]);
        } else {
            out.push_str(DIGIT_PAIRS[hi]);
        }
        out.push_str(DIGIT_PAIRS[lo]);
        return;
    }
    let mut chunks = [0u8; 5];
    let mut count = 0usize;
    let mut rest = value;
    while rest >= 100 {
        chunks[count] = (rest % 100) as u8;
        rest /= 100;
        count += 1;
    }
    if rest < 10 {
        out.push_str(&DIGIT_PAIRS[rest as usize][1..]);
    } else {
        out.push_str(DIGIT_PAIRS[rest as usize]);
    }
    while count > 0 {
        count -= 1;
        out.push_str(DIGIT_PAIRS[chunks[count] as usize]);
    }
}

/// Section 9.4 blank-designator predicate (`XD6`): empty or contains only ASCII spaces (`' '`)
/// and horizontal tabs (`'\t'`).
#[inline]
pub(crate) fn is_blank_designator(designator: &str) -> bool {
    designator.bytes().all(|b| b == b' ' || b == b'\t')
}

/// Section 9.4 ASCII case folding (`A`–`Z` -> `a`–`z`, no trimming or Unicode normalization).
#[inline]
pub(crate) fn fold_ascii_into(text: &str, out: &mut String) {
    out.clear();
    out.push_str(text);
    out.make_ascii_lowercase();
}

/// Shared `PK4` numeric unit list for legacy unmodelled `Component` symbols (`§9.4` ERC003 row).
fn legacy_numeric_units_tagged(symbol_name: &str) -> Option<(u8, &'static [Option<&'static str>])> {
    match symbol_name {
        "Resistor-IEEE-Standard" => Some((1, &[Some("ohm")])),
        "Resistor-IEEE-Potentiometer" => Some((2, &[Some("ohm"), Some("ratio")])),
        "Capacitor-IEEE-NonPolarized" => Some((3, &[Some("F")])),
        "Inductor-COM-Air" => Some((4, &[Some("H")])),
        "Source-COM-DC" | "Source-COM-AC" | "Source-COM-Square" => Some((5, &[Some("V")])),
        "Source-COM-Current" => Some((6, &[Some("A")])),
        "Source-Omnia-VCVS" => Some((7, &[None])),
        "Source-Omnia-VCCS" => Some((8, &[Some("S"), None])),
        _ => None,
    }
}

impl Circuit {
    fn tier0_is_value_unparsed_build(
        &mut self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        part_row: PartRow,
        sym_legacy_cache: &mut [LegacyUnitsCacheEntry],
        last_def_unmodelled: &mut Option<(PartDefId, bool)>,
    ) -> bool {
        let pr = part_row.index();
        if self.part_symbol_classes[pr] != SymbolClass::Component {
            return false;
        }
        let part_id = self.part_ids[pr];
        let symbol = self.part_symbols[pr];
        let val_id = self.part_values[pr];
        let Some(def_id) = doc.part_def_id(part_id) else {
            return false;
        };
        let is_unmodelled = if let Some((cached_id, unmodelled)) = *last_def_unmodelled
            && cached_id == def_id
        {
            unmodelled
        } else {
            let Some(def) = doc.part_def(def_id) else {
                return false;
            };
            let unmodelled = def.is_unmodelled();
            *last_def_unmodelled = Some((def_id, unmodelled));
            unmodelled
        };
        if !is_unmodelled {
            return false;
        }
        let legacy = if let Some(slot) = sym_legacy_cache.get_mut(symbol.index()) {
            match *slot {
                Some(cached) => cached,
                None => {
                    let computed = symbols
                        .try_get(symbol)
                        .and_then(|sym| legacy_numeric_units_tagged(sym.name));
                    *slot = Some(computed);
                    computed
                }
            }
        } else {
            symbols
                .try_get(symbol)
                .and_then(|sym| legacy_numeric_units_tagged(sym.name))
        };
        let Some((tag, units)) = legacy else {
            return false;
        };
        self.tier0_is_value_unparsed_for_units(val_id, tag, units)
    }

    /// `value.unparsed` predicate (`§9.4`, `XD2`, `XD6`), cached per `(StrId, unit_tag)` (`CINV6`).
    pub(crate) fn tier0_is_value_unparsed_cached(
        &mut self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        part_id: PartId,
        sym_class: SymbolClass,
        symbol: SymbolId,
        val_id: StrId,
    ) -> bool {
        if sym_class != SymbolClass::Component {
            return false;
        }
        let Some(def) = doc.part_def_id(part_id).and_then(|id| doc.part_def(id)) else {
            return false;
        };
        if !def.is_unmodelled() {
            return false;
        }
        let Some(sym) = symbols.try_get(symbol) else {
            return false;
        };
        let Some((tag, units)) = legacy_numeric_units_tagged(sym.name) else {
            return false;
        };
        self.tier0_is_value_unparsed_for_units(val_id, tag, units)
    }

    fn tier0_is_value_unparsed_for_units(
        &mut self,
        val_id: StrId,
        tag: u8,
        units: &[Option<&str>],
    ) -> bool {
        let cache_key = (val_id, tag);
        if let Some(&cached) = self.tier0.value_unparsed_cache.get(&cache_key) {
            return cached;
        }
        let value = self.interner.resolve(val_id);
        let unparsed = !units.iter().any(|&unit| parse_value(value, unit).is_ok());
        self.tier0.value_unparsed_cache.insert(cache_key, unparsed);
        unparsed
    }
}

/// `label.dangling` predicate (`§9.4`, `CD11`): live label whose anchor point touches no wire
/// endpoint and no pin in `doc`.
pub(crate) fn is_label_dangling(doc: &Doc, label_id: LabelId, query_buf: &mut Vec<ItemId>) -> bool {
    let Some(label) = doc.label(label_id) else {
        return false;
    };
    let pt = label.at;
    let Ok(area) = Rect::new(pt, pt) else {
        return true;
    };
    query_buf.clear();
    doc.query(area, query_buf);
    for &item in query_buf.iter() {
        match item {
            ItemId::Wire(wid) => {
                if let Some(w) = doc.wire(wid)
                    && (w.a == pt || w.b == pt)
                {
                    return false;
                }
            }
            ItemId::Part(pid) => {
                if let Some(pins) = doc.pins(pid)
                    && pins.contains(&pt)
                {
                    return false;
                }
            }
            ItemId::Label(_) => {}
        }
    }
    true
}

/// Canonical part order for Tier 0 findings (`CD15`, `CINV3`):
/// `cmp_part_outline_order` followed by encoded `Orient` before `PartId`.
pub(crate) fn cmp_part_canonical(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    a: PartRow,
    b: PartRow,
) -> Ordering {
    let des_a = circuit.part_designator(a);
    let des_b = circuit.part_designator(b);
    // Designator is the primary key and almost always decides, without reading the document.
    let by_designator = cmp_natural(des_a, des_b);
    if by_designator != Ordering::Equal {
        return by_designator;
    }
    let pa = circuit.part_id(a);
    let pb = circuit.part_id(b);
    let part_a = doc.part(pa);
    let part_b = doc.part(pb);
    let ord = cmp_part_outline_order_no_id(circuit, doc, symbols, a, b);
    ord.then_with(|| {
        let oa = part_a.map_or(0, |p| p.orient.to_raw());
        let ob = part_b.map_or(0, |p| p.orient.to_raw());
        oa.cmp(&ob)
    })
    .then_with(|| pa.0.cmp(&pb.0))
}

#[inline]
fn cmp_part_outline_order_no_id(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    a: PartRow,
    b: PartRow,
) -> Ordering {
    // Compare using `cmp_part_outline_order`'s content/geometry prefix; if `PartId` ties differ,
    // `cmp_part_canonical` injects `orient` before falling back to `PartId`.
    let des_a = circuit.part_designator(a);
    let des_b = circuit.part_designator(b);
    let val_a = circuit.part_value(a);
    let val_b = circuit.part_value(b);
    let sym_a = symbols
        .try_get(circuit.part_symbol(a))
        .map_or("unknown", |d| d.name);
    let sym_b = symbols
        .try_get(circuit.part_symbol(b))
        .map_or("unknown", |d| d.name);
    let pos_a = doc
        .part(circuit.part_id(a))
        .map_or_else(|| circuit.part_bodies[a.index()].min, |p| p.at);
    let pos_b = doc
        .part(circuit.part_id(b))
        .map_or_else(|| circuit.part_bodies[b.index()].min, |p| p.at);

    cmp_natural(des_a, des_b)
        .then_with(|| val_a.as_bytes().cmp(val_b.as_bytes()))
        .then_with(|| sym_a.as_bytes().cmp(sym_b.as_bytes()))
        .then_with(|| {
            circuit
                .part_symbol(a)
                .raw()
                .cmp(&circuit.part_symbol(b).raw())
        })
        .then_with(|| (pos_a.x, pos_a.y).cmp(&(pos_b.x, pos_b.y)))
}

#[inline]
fn case_group_has_distinct_raw(members: &[LabelId], raw_texts: &[Option<StrId>]) -> bool {
    let Some(&first) = members.first() else {
        return false;
    };
    let Some(first_raw) = raw_texts.get(first.0 as usize).copied().flatten() else {
        return false;
    };
    members[1..]
        .iter()
        .any(|&lid| raw_texts.get(lid.0 as usize).copied().flatten() != Some(first_raw))
}

fn get_or_create_dup_slot(
    map: &mut LookupMap<StrId, u32>,
    groups: &mut Vec<DupDesignatorGroup>,
    free: &mut Vec<u32>,
    key: StrId,
) -> u32 {
    *map.get_or_insert_with(key, || {
        if let Some(slot) = free.pop() {
            let g = &mut groups[slot as usize];
            g.key = key;
            g.members.clear();
            g.active = false;
            slot
        } else {
            let slot = u32::try_from(groups.len()).expect("duplicate group overflow");
            groups.push(DupDesignatorGroup {
                key,
                members: SmallVec::new(),
                active: false,
            });
            slot
        }
    })
}

fn get_or_create_case_slot(
    map: &mut LookupMap<StrId, u32>,
    groups: &mut Vec<LabelCaseGroup>,
    free: &mut Vec<u32>,
    key: StrId,
) -> u32 {
    *map.get_or_insert_with(key, || {
        if let Some(slot) = free.pop() {
            let g = &mut groups[slot as usize];
            g.key = key;
            g.members.clear();
            g.active = false;
            slot
        } else {
            let slot = u32::try_from(groups.len()).expect("case group overflow");
            groups.push(LabelCaseGroup {
                key,
                members: SmallVec::new(),
                active: false,
            });
            slot
        }
    })
}

/// Canonical handle comparison helper used by `view/findings.rs` so external or cloned finding
/// slices respect CD18 / outline content-and-geometry ordering (`CINV2`, `CINV3`) when handles
/// resolve in `(circuit, doc)`, falling back to raw byte order for synthetic handles.
pub(crate) fn cmp_finding_items_with_circuit(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    a: &FindingItem,
    b: &FindingItem,
) -> Ordering {
    a.severity
        .cmp(&b.severity)
        .then_with(|| a.id.as_bytes().cmp(b.id.as_bytes()))
        .then_with(|| {
            cmp_resolved_handle_opt(
                circuit,
                doc,
                symbols,
                a.handles.first().map(String::as_str),
                b.handles.first().map(String::as_str),
            )
        })
        .then_with(|| {
            for (ha, hb) in a.handles.iter().zip(b.handles.iter()) {
                let ord = cmp_resolved_handle_str(circuit, doc, symbols, ha, hb);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            a.handles.len().cmp(&b.handles.len())
        })
}

fn cmp_resolved_handle_opt(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    a: Option<&str>,
    b: Option<&str>,
) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(sa), Some(sb)) => cmp_resolved_handle_str(circuit, doc, symbols, sa, sb),
    }
}

fn cmp_resolved_handle_str(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    a: &str,
    b: &str,
) -> Ordering {
    use crate::view::handle::{Entity, EntityKinds, Resolution};
    if a == b {
        return Ordering::Equal;
    }
    match (
        circuit.resolve_with_doc(doc, a, EntityKinds::ALL),
        circuit.resolve_with_doc(doc, b, EntityKinds::ALL),
    ) {
        (Resolution::One(ea), Resolution::One(eb)) => match (ea, eb) {
            (Entity::Part(pa), Entity::Part(pb)) => {
                cmp_part_canonical(circuit, doc, symbols, pa, pb)
            }
            (Entity::Pin(pa), Entity::Pin(pb)) => circuit.cmp_cd18_pin_rows(doc, pa, pb),
            (Entity::Net(na), Entity::Net(nb)) => circuit.cmp_cd18_net_rows(doc, na, nb),
            (Entity::Label(la), Entity::Label(lb)) => {
                make_label_sort_key(doc, la).cmp_cd18(&make_label_sort_key(doc, lb))
            }
            _ => a.as_bytes().cmp(b.as_bytes()),
        },
        _ => a.as_bytes().cmp(b.as_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use super::push_decimal;

    #[test]
    fn push_decimal_matches_to_string_across_boundaries() {
        let cases = [
            0u32,
            1,
            9,
            10,
            11,
            99,
            100,
            101,
            999,
            1_000,
            1_009,
            9_999,
            10_000,
            10_001,
            99_999,
            100_000,
            1_000_000,
            123_456_789,
            u32::MAX,
        ];
        let mut buf = String::new();
        for n in cases {
            buf.clear();
            push_decimal(&mut buf, n);
            assert_eq!(buf, n.to_string(), "mismatch for {n}");
        }
    }
}
