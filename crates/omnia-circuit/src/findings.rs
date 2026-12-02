//! Tier 0 circuit findings (`CD11`, `CK5`, `CK6`, `CINV2`, `CINV3`, `CINV8`, section 9.4).
//!
//! Maintains all 11 Tier 0 findings during [`Circuit::build`] and incrementally across
//! [`Circuit::update`], ordered deterministically by `(severity, rule_id, canonical handles)`
//! using CD18 / outline content-and-geometry tie-breaking rather than arena slot indices.

use std::{cmp::Ordering, fmt::Write as _, ops::Deref};

use omnia_doc::{Doc, ItemId, LabelId, PartId, Rect, parse_value};
use omnia_symbols::SymbolLibrary;
use smallvec::SmallVec;

use crate::{
    graph::{
        Circuit, EvidenceTier, NetRow, PartRow, PinRow, ROW_NONE, SymbolClass, make_label_sort_key,
    },
    intern::{LookupMap, StrId},
    keys::cmp_natural,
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

/// Per-circuit Tier 0 findings store and incremental tracking state (`CD11`, `C1.6`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Tier0State {
    pub(crate) findings: Vec<FindingItem>,
    pub(crate) keys: Vec<FindingSlotKey>,
    pub(crate) pool: Vec<FindingItem>,

    pub(crate) non_ground_part_count: usize,
    pub(crate) declared_ground_net_count: usize,
    pub(crate) ground_missing_active: bool,
    pub(crate) min_non_ground_part: Option<PartRow>,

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
    pub(crate) handle_string_pool: Vec<String>,
    pub(crate) value_unparsed_cache: LookupMap<(StrId, u8), bool>,
}

impl Circuit {
    /// Returns all currently active Tier 0 findings in canonical order (`CD11`, `CINV8`, §9.1).
    #[inline]
    pub fn tier0_findings(&self) -> &[FindingItem] {
        &self.tier0.findings
    }

    /// Returns finding counts broken down by tier (`summary` / `findings` header).
    #[inline]
    pub fn finding_tier_counts(&self) -> FindingTierCounts {
        FindingTierCounts {
            tier0: self.tier0.findings.len(),
            tier1: 0,
            tier2: 0,
            tier3: 0,
        }
    }

    /// Returns findings for the requested [`Tier`] at the current revision (`CD11`, section 12).
    #[inline]
    pub fn findings(&mut self, tier: Tier) -> Findings<'_> {
        let items = match tier {
            Tier::Tier0 | Tier::All => self.tier0.findings.as_slice(),
            Tier::Tier1 | Tier::Tier2 | Tier::Tier3 => &[],
        };
        Findings::new(self.revision, items)
    }

    /// Populates `self.tier0` from scratch during [`Circuit::build`].
    pub(crate) fn build_tier0_findings(&mut self, doc: &Doc, symbols: &SymbolLibrary) {
        let part_slots = self.part_ids.len();
        self.tier0.part_blank_active.resize(part_slots, false);
        self.tier0.part_unparsed_active.resize(part_slots, false);
        self.tier0.part_folded_des.resize(part_slots, None);
        self.tier0.part_is_non_ground.resize(part_slots, false);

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

        let mut staged: Vec<(FindingSlotKey, FindingItem)> = Vec::new();

        // 1. Parts: non-ground count, designator.blank, value.unparsed, designator.duplicate groups.
        for i in 0..self.part_rows_ordered.len() {
            let part_row = self.part_rows_ordered[i];
            let pr = part_row.index();
            let part_id = self.part_ids[pr];
            let sym_class = self.part_symbol_classes[pr];

            if sym_class != SymbolClass::Ground {
                self.tier0.part_is_non_ground[pr] = true;
                self.tier0.non_ground_part_count += 1;
                if self.tier0.min_non_ground_part.is_none_or(|cur| {
                    cmp_part_canonical(self, doc, symbols, part_row, cur) == Ordering::Less
                }) {
                    self.tier0.min_non_ground_part = Some(part_row);
                }
            }

            let des = self.interner.resolve(self.part_designators[pr]);
            if is_blank_designator(des) {
                if !matches!(sym_class, SymbolClass::Ground | SymbolClass::PowerRail) {
                    self.tier0.part_blank_active[pr] = true;
                    staged.push((
                        FindingSlotKey {
                            rule: Tier0Rule::DesignatorBlank,
                            entity: part_row.0,
                        },
                        make_single_part_finding(Tier0Rule::DesignatorBlank, part_id),
                    ));
                }
            } else {
                fold_ascii_into(des, &mut self.tier0.fold_buf);
                let folded_id = self.interner.intern(&self.tier0.fold_buf);
                self.tier0.part_folded_des[pr] = Some(folded_id);
                let slot = get_or_create_dup_slot(
                    &mut self.tier0.dup_map,
                    &mut self.tier0.dup_groups,
                    &mut self.tier0.dup_free,
                    folded_id,
                );
                self.tier0.dup_groups[slot as usize].members.push(part_row);
            }

            let val_id = self.part_values[pr];
            if self.tier0_is_value_unparsed_cached(doc, symbols, part_id, sym_class, val_id) {
                self.tier0.part_unparsed_active[pr] = true;
                staged.push((
                    FindingSlotKey {
                        rule: Tier0Rule::ValueUnparsed,
                        entity: part_row.0,
                    },
                    make_single_part_finding(Tier0Rule::ValueUnparsed, part_id),
                ));
            }
        }

        for slot_idx in 0..self.tier0.dup_groups.len() {
            if self.tier0.dup_groups[slot_idx].members.len() >= 2 {
                let mut members = std::mem::take(&mut self.tier0.dup_groups[slot_idx].members);
                members.sort_unstable_by(|&a, &b| cmp_part_canonical(self, doc, symbols, a, b));
                let handles: Vec<String> = members
                    .iter()
                    .map(|&pr| format!("part:{}", self.part_ids[pr.index()].0))
                    .collect();
                self.tier0.dup_groups[slot_idx].members = members;
                self.tier0.dup_groups[slot_idx].active = true;
                staged.push((
                    FindingSlotKey {
                        rule: Tier0Rule::DesignatorDuplicate,
                        entity: slot_idx as u32,
                    },
                    FindingItem {
                        id: Tier0Rule::DesignatorDuplicate.id().to_owned(),
                        tier: 0,
                        severity: Tier0Rule::DesignatorDuplicate.severity(),
                        evidence: Tier0Rule::DesignatorDuplicate.evidence(),
                        handles,
                    },
                ));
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

            let pins = self.net_pin_rows(net_row);
            match pins.len() {
                0 => {
                    self.tier0.net_no_pins_active[nr] = true;
                    staged.push((
                        FindingSlotKey {
                            rule: Tier0Rule::NetNoPins,
                            entity: net_row.0,
                        },
                        make_net_finding(Tier0Rule::NetNoPins, &self.net_keys[nr].to_string()),
                    ));
                }
                1 => {
                    let pin_row = pins[0];
                    self.tier0.net_single_pin_row[nr] = pin_row.0;
                    staged.push((
                        FindingSlotKey {
                            rule: Tier0Rule::NetSinglePin,
                            entity: net_row.0,
                        },
                        make_net_finding(Tier0Rule::NetSinglePin, &self.net_keys[nr].to_string()),
                    ));
                    let part_id = self.pin_part_id(pin_row);
                    let pin_idx = self.pin_index(pin_row);
                    staged.push((
                        FindingSlotKey {
                            rule: Tier0Rule::PinUnconnected,
                            entity: pin_row.0,
                        },
                        make_pin_finding(part_id, pin_idx),
                    ));
                }
                _ => {}
            }

            if !self.net_candidate_name_ids(net_row).is_empty() {
                self.tier0.net_names_multiple_active[nr] = true;
                let handles: Vec<String> = self
                    .net_labels(net_row)
                    .iter()
                    .map(|lid| format!("label:{}", lid.0))
                    .collect();
                staged.push((
                    FindingSlotKey {
                        rule: Tier0Rule::NamesMultiple,
                        entity: net_row.0,
                    },
                    FindingItem {
                        id: Tier0Rule::NamesMultiple.id().to_owned(),
                        tier: 0,
                        severity: Tier0Rule::NamesMultiple.severity(),
                        evidence: Tier0Rule::NamesMultiple.evidence(),
                        handles,
                    },
                ));
            }

            if !is_gnd_ref && self.tier0.net_ground_name_hint[nr] {
                self.tier0.net_ground_name_only_active[nr] = true;
                staged.push((
                    FindingSlotKey {
                        rule: Tier0Rule::GroundNameOnly,
                        entity: net_row.0,
                    },
                    make_net_finding(Tier0Rule::GroundNameOnly, &self.net_keys[nr].to_string()),
                ));
            }

            let label_start = self.net_label_ranges[nr].start as usize;
            let label_end = label_start + self.net_label_ranges[nr].len as usize;
            for li in label_start..label_end {
                let label_id = self.csr_labels[li];
                let l_idx = label_id.0 as usize;
                self.tier0.label_live[l_idx] = true;

                if is_label_dangling(doc, label_id, &mut self.tier0.query_buf) {
                    self.tier0.label_dangling_active[l_idx] = true;
                    staged.push((
                        FindingSlotKey {
                            rule: Tier0Rule::LabelDangling,
                            entity: label_id.0,
                        },
                        make_label_finding(label_id),
                    ));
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
                let handles: Vec<String> = members
                    .iter()
                    .map(|lid| format!("label:{}", lid.0))
                    .collect();
                self.tier0.case_groups[slot_idx].members = members;
                self.tier0.case_groups[slot_idx].active = true;
                staged.push((
                    FindingSlotKey {
                        rule: Tier0Rule::NamesCase,
                        entity: slot_idx as u32,
                    },
                    FindingItem {
                        id: Tier0Rule::NamesCase.id().to_owned(),
                        tier: 0,
                        severity: Tier0Rule::NamesCase.severity(),
                        evidence: Tier0Rule::NamesCase.evidence(),
                        handles,
                    },
                ));
            }
        }

        // 3. Sheet-wide ground.missing
        if self.tier0.non_ground_part_count > 0
            && self.tier0.declared_ground_net_count == 0
            && let Some(min_pr) = self.tier0.min_non_ground_part
        {
            self.tier0.ground_missing_active = true;
            let part_id = self.part_ids[min_pr.index()];
            staged.push((
                FindingSlotKey {
                    rule: Tier0Rule::GroundMissing,
                    entity: 0,
                },
                make_single_part_finding(Tier0Rule::GroundMissing, part_id),
            ));
        }

        staged.sort_unstable_by(|(ka, _), (kb, _)| self.cmp_slot_keys(doc, symbols, *ka, *kb));

        self.tier0.keys.reserve(staged.len());
        self.tier0.findings.reserve(staged.len());
        for (k, item) in staged {
            self.tier0.keys.push(k);
            self.tier0.findings.push(item);
        }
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
            Tier0Rule::NetSinglePin | Tier0Rule::GroundNameOnly | Tier0Rule::NetNoPins => {
                self.cmp_cd18_net_rows(doc, NetRow(ea), NetRow(eb))
            }
            Tier0Rule::PinUnconnected => self.cmp_cd18_pin_rows(doc, PinRow(ea), PinRow(eb)),
        }
    }

    /// Clears `tier0` update scratch at the start of [`Circuit::update`].
    pub(crate) fn tier0_begin_update(&mut self) {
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
            if let Some(&row) = self.net_id_to_row.get(&net_id) {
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
        {
            self.tier0.dirty_dup_slots.push(slot);
        }
        if self.tier0.min_non_ground_part == Some(part_row) {
            self.tier0.min_non_ground_part = None;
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
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::NetSinglePin,
                entity: net_row.0,
            });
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
    pub(crate) fn tier0_reconcile(&mut self, doc: &Doc, symbols: &SymbolLibrary) {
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

            let des = self.interner.resolve(self.part_designators[pr]);
            let new_folded = if is_blank_designator(des) {
                if !matches!(sym_class, SymbolClass::Ground | SymbolClass::PowerRail) {
                    self.tier0.part_blank_active[pr] = true;
                    let mut item = self.tier0_take_pooled_item_for(Tier0Rule::DesignatorBlank, 1);
                    fill_single_part_finding(
                        &mut item,
                        Tier0Rule::DesignatorBlank,
                        part_id,
                        &mut self.tier0.handle_string_pool,
                        &mut self.tier0.handle_buf,
                    );
                    self.tier0_insert_finding(
                        doc,
                        symbols,
                        FindingSlotKey {
                            rule: Tier0Rule::DesignatorBlank,
                            entity: part_row.0,
                        },
                        item,
                    );
                }
                None
            } else {
                fold_ascii_into(des, &mut self.tier0.fold_buf);
                Some(self.interner.intern(&self.tier0.fold_buf))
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
            if self.tier0_is_value_unparsed_cached(doc, symbols, part_id, sym_class, val_id) {
                self.tier0.part_unparsed_active[pr] = true;
                let mut item = self.tier0_take_pooled_item_for(Tier0Rule::ValueUnparsed, 1);
                fill_single_part_finding(
                    &mut item,
                    Tier0Rule::ValueUnparsed,
                    part_id,
                    &mut self.tier0.handle_string_pool,
                    &mut self.tier0.handle_buf,
                );
                self.tier0_insert_finding(
                    doc,
                    symbols,
                    FindingSlotKey {
                        rule: Tier0Rule::ValueUnparsed,
                        entity: part_row.0,
                    },
                    item,
                );
            }
        }

        // 2. Collect live labels on touched nets and reconcile dirty labels.
        for ti in 0..self.scratch.touched_nets.len() {
            let net_row = self.scratch.touched_nets[ti];
            let nr = net_row.index();
            let start = self.net_label_ranges[nr].start as usize;
            let end = start + self.net_label_ranges[nr].len as usize;
            for li in start..end {
                let lid = self.csr_labels[li];
                self.tier0.dirty_labels.push(lid);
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
                let mut item = self.tier0_take_pooled_item_for(Tier0Rule::LabelDangling, 1);
                fill_label_finding(
                    &mut item,
                    label_id,
                    &mut self.tier0.handle_string_pool,
                    &mut self.tier0.handle_buf,
                );
                self.tier0_insert_finding(
                    doc,
                    symbols,
                    FindingSlotKey {
                        rule: Tier0Rule::LabelDangling,
                        entity: label_id.0,
                    },
                    item,
                );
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
                let mut item =
                    self.tier0_take_pooled_item_for(Tier0Rule::DesignatorDuplicate, members.len());
                item.id.push_str(Tier0Rule::DesignatorDuplicate.id());
                item.tier = 0;
                item.severity = Tier0Rule::DesignatorDuplicate.severity();
                item.evidence = Tier0Rule::DesignatorDuplicate.evidence();
                for &pr in &members {
                    self.tier0.handle_buf.clear();
                    let _ = write!(
                        self.tier0.handle_buf,
                        "part:{}",
                        self.part_ids[pr.index()].0
                    );
                    item.handles.push(take_pooled_handle_string_copy(
                        &mut self.tier0.handle_string_pool,
                        &self.tier0.handle_buf,
                    ));
                }
                self.tier0.dup_groups[slot as usize].members = members;
                self.tier0.dup_groups[slot as usize].active = true;
                self.tier0_insert_finding(
                    doc,
                    symbols,
                    FindingSlotKey {
                        rule: Tier0Rule::DesignatorDuplicate,
                        entity: slot,
                    },
                    item,
                );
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
                let mut item = self.tier0_take_pooled_item_for(Tier0Rule::NamesCase, members.len());
                item.id.push_str(Tier0Rule::NamesCase.id());
                item.tier = 0;
                item.severity = Tier0Rule::NamesCase.severity();
                item.evidence = Tier0Rule::NamesCase.evidence();
                for &lid in &members {
                    self.tier0.handle_buf.clear();
                    let _ = write!(self.tier0.handle_buf, "label:{}", lid.0);
                    item.handles.push(take_pooled_handle_string_copy(
                        &mut self.tier0.handle_string_pool,
                        &self.tier0.handle_buf,
                    ));
                }
                self.tier0.case_groups[slot as usize].members = members;
                self.tier0.case_groups[slot as usize].active = true;
                self.tier0_insert_finding(
                    doc,
                    symbols,
                    FindingSlotKey {
                        rule: Tier0Rule::NamesCase,
                        entity: slot,
                    },
                    item,
                );
            }
        }

        // 5. Reconcile touched nets.
        for ti in 0..self.scratch.touched_nets.len() {
            let net_row = self.scratch.touched_nets[ti];
            let nr = net_row.index();

            let old_gnd_ref = self.tier0.net_is_ground_ref[nr];
            let new_gnd_ref = self.net_is_ground_reference(net_row);
            self.tier0.net_is_ground_ref[nr] = new_gnd_ref;
            match (old_gnd_ref, new_gnd_ref) {
                (false, true) => self.tier0.declared_ground_net_count += 1,
                (true, false) => self.tier0.declared_ground_net_count -= 1,
                _ => {}
            }

            let pin_len = self.net_pin_ranges[nr].len;
            match pin_len {
                0 => {
                    self.tier0.net_no_pins_active[nr] = true;
                    let mut item = self.tier0_take_pooled_item_for(Tier0Rule::NetNoPins, 1);
                    fill_net_finding(
                        &mut item,
                        Tier0Rule::NetNoPins,
                        &self.net_keys[nr],
                        &mut self.tier0.handle_string_pool,
                        &mut self.tier0.handle_buf,
                    );
                    self.tier0_insert_finding(
                        doc,
                        symbols,
                        FindingSlotKey {
                            rule: Tier0Rule::NetNoPins,
                            entity: net_row.0,
                        },
                        item,
                    );
                }
                1 => {
                    let pin_row = self.csr_pin_rows[self.net_pin_ranges[nr].start as usize];
                    self.tier0.net_single_pin_row[nr] = pin_row.0;

                    let mut net_item = self.tier0_take_pooled_item_for(Tier0Rule::NetSinglePin, 1);
                    fill_net_finding(
                        &mut net_item,
                        Tier0Rule::NetSinglePin,
                        &self.net_keys[nr],
                        &mut self.tier0.handle_string_pool,
                        &mut self.tier0.handle_buf,
                    );
                    self.tier0_insert_finding(
                        doc,
                        symbols,
                        FindingSlotKey {
                            rule: Tier0Rule::NetSinglePin,
                            entity: net_row.0,
                        },
                        net_item,
                    );

                    let part_id = self.pin_part_id(pin_row);
                    let pin_idx = self.pin_index(pin_row);
                    let mut pin_item =
                        self.tier0_take_pooled_item_for(Tier0Rule::PinUnconnected, 1);
                    fill_pin_finding(
                        &mut pin_item,
                        part_id,
                        pin_idx,
                        &mut self.tier0.handle_string_pool,
                        &mut self.tier0.handle_buf,
                    );
                    self.tier0_insert_finding(
                        doc,
                        symbols,
                        FindingSlotKey {
                            rule: Tier0Rule::PinUnconnected,
                            entity: pin_row.0,
                        },
                        pin_item,
                    );
                }
                _ => {}
            }

            if self.net_candidate_ranges[nr].len > 0 {
                self.tier0.net_names_multiple_active[nr] = true;
                let start = self.net_label_ranges[nr].start as usize;
                let end = start + self.net_label_ranges[nr].len as usize;
                let mut item =
                    self.tier0_take_pooled_item_for(Tier0Rule::NamesMultiple, end - start);
                item.id.push_str(Tier0Rule::NamesMultiple.id());
                item.tier = 0;
                item.severity = Tier0Rule::NamesMultiple.severity();
                item.evidence = Tier0Rule::NamesMultiple.evidence();
                for li in start..end {
                    self.tier0.handle_buf.clear();
                    let _ = write!(self.tier0.handle_buf, "label:{}", self.csr_labels[li].0);
                    item.handles.push(take_pooled_handle_string_copy(
                        &mut self.tier0.handle_string_pool,
                        &self.tier0.handle_buf,
                    ));
                }
                self.tier0_insert_finding(
                    doc,
                    symbols,
                    FindingSlotKey {
                        rule: Tier0Rule::NamesMultiple,
                        entity: net_row.0,
                    },
                    item,
                );
            }

            if !new_gnd_ref && self.tier0.net_ground_name_hint[nr] {
                self.tier0.net_ground_name_only_active[nr] = true;
                let mut item = self.tier0_take_pooled_item_for(Tier0Rule::GroundNameOnly, 1);
                fill_net_finding(
                    &mut item,
                    Tier0Rule::GroundNameOnly,
                    &self.net_keys[nr],
                    &mut self.tier0.handle_string_pool,
                    &mut self.tier0.handle_buf,
                );
                self.tier0_insert_finding(
                    doc,
                    symbols,
                    FindingSlotKey {
                        rule: Tier0Rule::GroundNameOnly,
                        entity: net_row.0,
                    },
                    item,
                );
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
                    let idx = self
                        .tier0
                        .keys
                        .iter()
                        .position(|k| k.rule == Tier0Rule::GroundMissing)
                        .expect("ground.missing active flag matches keys");
                    if self.tier0.findings[idx].handles.first() != Some(&self.tier0.handle_buf) {
                        if let Some(existing) = self.tier0.findings[idx].handles.first_mut() {
                            existing.clear();
                            existing.push_str(&self.tier0.handle_buf);
                        } else {
                            let h = take_pooled_handle_string_copy(
                                &mut self.tier0.handle_string_pool,
                                &self.tier0.handle_buf,
                            );
                            self.tier0.findings[idx].handles.push(h);
                        }
                    }
                } else {
                    self.tier0.ground_missing_active = true;
                    let mut item = self.tier0_take_pooled_item_for(Tier0Rule::GroundMissing, 1);
                    fill_single_part_finding(
                        &mut item,
                        Tier0Rule::GroundMissing,
                        part_id,
                        &mut self.tier0.handle_string_pool,
                        &mut self.tier0.handle_buf,
                    );
                    self.tier0_insert_finding(
                        doc,
                        symbols,
                        FindingSlotKey {
                            rule: Tier0Rule::GroundMissing,
                            entity: 0,
                        },
                        item,
                    );
                }
            }
        } else if self.tier0.ground_missing_active {
            self.tier0.ground_missing_active = false;
            self.tier0_remove_finding_key(FindingSlotKey {
                rule: Tier0Rule::GroundMissing,
                entity: 0,
            });
        }
    }

    fn tier0_take_pooled_item_for(&mut self, rule: Tier0Rule, min_handles: usize) -> FindingItem {
        let min_id = rule.id().len();
        // Best-fit selection prevents shorter-id rules (`net.single_pin` = 14) from stealing
        // longer-id pooled items (`pin.unconnected` = 15) across interleaved update steps.
        let pos = self
            .tier0
            .pool
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item.handles.capacity() >= min_handles && item.id.capacity() >= min_id
            })
            .min_by_key(|(_, item)| (item.handles.capacity(), item.id.capacity()))
            .map(|(idx, _)| idx);
        if let Some(idx) = pos {
            const MAX_POOLED_HANDLES: usize = 8192;
            let mut item = self.tier0.pool.swap_remove(idx);
            item.id.clear();
            while let Some(mut h) = item.handles.pop() {
                if self.tier0.handle_string_pool.len() < MAX_POOLED_HANDLES {
                    h.clear();
                    self.tier0.handle_string_pool.push(h);
                }
            }
            item
        } else {
            FindingItem {
                id: String::with_capacity(min_id),
                tier: 0,
                severity: FindingSeverity::Info,
                evidence: EvidenceTier::Declared,
                handles: Vec::with_capacity(min_handles),
            }
        }
    }

    fn tier0_remove_finding_key(&mut self, target: FindingSlotKey) {
        const MAX_POOLED_HANDLES: usize = 8192;
        const MAX_POOLED_FINDINGS: usize = 4096;
        let start = self
            .tier0
            .keys
            .partition_point(|k| (k.rule as u8) < (target.rule as u8));
        let mut idx = start;
        while idx < self.tier0.keys.len() && self.tier0.keys[idx].rule == target.rule {
            if self.tier0.keys[idx].entity == target.entity {
                self.tier0.keys.remove(idx);
                let mut removed = self.tier0.findings.remove(idx);
                while let Some(mut h) = removed.handles.pop() {
                    if self.tier0.handle_string_pool.len() < MAX_POOLED_HANDLES {
                        h.clear();
                        self.tier0.handle_string_pool.push(h);
                    }
                }
                if self.tier0.pool.len() < MAX_POOLED_FINDINGS {
                    removed.id.clear();
                    self.tier0.pool.push(removed);
                }
                return;
            }
            idx += 1;
        }
    }

    fn tier0_insert_finding(
        &mut self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        key: FindingSlotKey,
        item: FindingItem,
    ) {
        let pos = self.tier0.keys.partition_point(|&other| {
            self.cmp_slot_keys(doc, symbols, other, key) == Ordering::Less
        });
        self.tier0.keys.insert(pos, key);
        self.tier0.findings.insert(pos, item);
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
    /// `value.unparsed` predicate (`§9.4`, `XD2`, `XD6`), cached per `(StrId, unit_tag)` (`CINV6`).
    pub(crate) fn tier0_is_value_unparsed_cached(
        &mut self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        part_id: PartId,
        sym_class: SymbolClass,
        val_id: StrId,
    ) -> bool {
        if sym_class != SymbolClass::Component {
            return false;
        }
        let Some(part) = doc.part(part_id) else {
            return false;
        };
        let Some(sym) = symbols.try_get(part.symbol) else {
            return false;
        };
        let Some((tag, units)) = legacy_numeric_units_tagged(sym.name) else {
            return false;
        };
        let Some(def) = doc.part_def_id(part_id).and_then(|id| doc.part_def(id)) else {
            return false;
        };
        if !def.is_unmodelled() {
            return false;
        }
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
    .then_with(|| cmp_natural(des_a, des_b))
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

fn make_single_part_finding(rule: Tier0Rule, part_id: PartId) -> FindingItem {
    FindingItem {
        id: rule.id().to_owned(),
        tier: 0,
        severity: rule.severity(),
        evidence: rule.evidence(),
        handles: vec![format!("part:{}", part_id.0)],
    }
}

fn take_pooled_handle_string_copy(handle_pool: &mut Vec<String>, src: &str) -> String {
    let mut h = if let Some((idx, _)) = handle_pool
        .iter()
        .enumerate()
        .filter(|(_, s)| s.capacity() >= src.len())
        .min_by_key(|(_, s)| s.capacity())
    {
        handle_pool.swap_remove(idx)
    } else {
        String::with_capacity(src.len())
    };
    h.push_str(src);
    h
}

fn fill_single_part_finding(
    item: &mut FindingItem,
    rule: Tier0Rule,
    part_id: PartId,
    handle_pool: &mut Vec<String>,
    handle_buf: &mut String,
) {
    item.id.push_str(rule.id());
    item.tier = 0;
    item.severity = rule.severity();
    item.evidence = rule.evidence();
    handle_buf.clear();
    let _ = write!(handle_buf, "part:{}", part_id.0);
    item.handles
        .push(take_pooled_handle_string_copy(handle_pool, handle_buf));
}

fn make_net_finding(rule: Tier0Rule, net_key_str: &str) -> FindingItem {
    FindingItem {
        id: rule.id().to_owned(),
        tier: 0,
        severity: rule.severity(),
        evidence: rule.evidence(),
        handles: vec![net_key_str.to_owned()],
    }
}

fn fill_net_finding(
    item: &mut FindingItem,
    rule: Tier0Rule,
    net_key: &crate::keys::CircuitKey,
    handle_pool: &mut Vec<String>,
    handle_buf: &mut String,
) {
    item.id.push_str(rule.id());
    item.tier = 0;
    item.severity = rule.severity();
    item.evidence = rule.evidence();
    handle_buf.clear();
    let _ = write!(handle_buf, "{net_key}");
    item.handles
        .push(take_pooled_handle_string_copy(handle_pool, handle_buf));
}

fn make_pin_finding(part_id: PartId, pin_index: u32) -> FindingItem {
    FindingItem {
        id: Tier0Rule::PinUnconnected.id().to_owned(),
        tier: 0,
        severity: Tier0Rule::PinUnconnected.severity(),
        evidence: Tier0Rule::PinUnconnected.evidence(),
        handles: vec![format!("part:{}#{pin_index}", part_id.0)],
    }
}

fn fill_pin_finding(
    item: &mut FindingItem,
    part_id: PartId,
    pin_index: u32,
    handle_pool: &mut Vec<String>,
    handle_buf: &mut String,
) {
    item.id.push_str(Tier0Rule::PinUnconnected.id());
    item.tier = 0;
    item.severity = Tier0Rule::PinUnconnected.severity();
    item.evidence = Tier0Rule::PinUnconnected.evidence();
    handle_buf.clear();
    let _ = write!(handle_buf, "part:{}#{pin_index}", part_id.0);
    item.handles
        .push(take_pooled_handle_string_copy(handle_pool, handle_buf));
}

fn make_label_finding(label_id: LabelId) -> FindingItem {
    FindingItem {
        id: Tier0Rule::LabelDangling.id().to_owned(),
        tier: 0,
        severity: Tier0Rule::LabelDangling.severity(),
        evidence: Tier0Rule::LabelDangling.evidence(),
        handles: vec![format!("label:{}", label_id.0)],
    }
}

fn fill_label_finding(
    item: &mut FindingItem,
    label_id: LabelId,
    handle_pool: &mut Vec<String>,
    handle_buf: &mut String,
) {
    item.id.push_str(Tier0Rule::LabelDangling.id());
    item.tier = 0;
    item.severity = Tier0Rule::LabelDangling.severity();
    item.evidence = Tier0Rule::LabelDangling.evidence();
    handle_buf.clear();
    let _ = write!(handle_buf, "label:{}", label_id.0);
    item.handles
        .push(take_pooled_handle_string_copy(handle_pool, handle_buf));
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
