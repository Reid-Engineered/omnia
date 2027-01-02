//! Incremental maintenance of [`Circuit`] across same-lineage revisions (`CD5`, `CD18`,
//! `CINV2`, `CINV5`, `CINV14`, `C1.3`).

use std::cmp::Ordering;

use omnia_doc::{
    Change, Doc, ItemId, LabelId, NetId, NetMapping, NetMember, NetRenumber, PartId, WireId,
};
use omnia_symbols::SymbolLibrary;

use crate::{
    graph::{
        Circuit, CsrRange, FreeRanges, NetComputeInputs, NetRow, PartRow, PinRole, PinRow,
        ROW_NONE, classify_symbol, compute_net_derived, make_label_sort_key,
        resolve_effective_part_value_str, resolve_pin_metadata,
    },
    intern::StrId,
    keys::{CircuitKey, WireSortKey},
    splice::rotate_column,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpdateOutcome {
    NoOp,
    Incremental,
    Rebuilt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnchorOrder {
    Unchanged,
    CheckInPlace,
    Reorder,
}

impl Circuit {
    /// Updates the derived [`Circuit`] from `change` produced by `doc`'s `apply`, `undo`, or
    /// `redo` (`CD5`, `CD18`, `C1.3`).
    ///
    /// - Validated same-revision no-ops (`change.dirty.is_none()` with matching lineage and equal
    ///   revisions) leave `self` unchanged.
    /// - Same-lineage transitions where `change.revision == doc.revision() == self.revision + 1`
    ///   update only touched parts and nets incrementally, backdating `net_changed_at` on
    ///   unchanged nets.
    /// - Lineage mismatches, skipped revisions, or inconsistent deltas trigger a full rebuild via
    ///   [`Circuit::build`].
    pub fn update(&mut self, doc: &Doc, symbols: &SymbolLibrary, change: &Change) {
        let _ = self.update_inner(doc, symbols, change);
    }

    /// Updates this circuit across one preview fork transition, preserving its lineage
    /// (`AD3`, `CD14`). The fork carries the same document content and ids as the commit at the
    /// next revision, but a different lineage. Returns `true` only when the transition applied
    /// incrementally; otherwise the circuit was rebuilt from `doc` and the caller must not use
    /// it as a pre-edit-lineage state.
    pub fn update_preview(&mut self, doc: &Doc, symbols: &SymbolLibrary, change: &Change) -> bool {
        if change.lineage != doc.lineage() {
            return false;
        }
        let lineage = self.lineage;
        let revision = self.revision;
        let outcome = self.update_inner_impl(doc, symbols, change, true);
        outcome == UpdateOutcome::Incremental
            && self.lineage == lineage
            && Some(self.revision) == revision.checked_add(1)
            && self.revision == doc.revision()
            && change.revision == doc.revision()
    }

    pub(crate) fn update_inner(
        &mut self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        change: &Change,
    ) -> UpdateOutcome {
        self.update_inner_impl(doc, symbols, change, false)
    }

    fn update_inner_impl(
        &mut self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        change: &Change,
        preview_fork: bool,
    ) -> UpdateOutcome {
        let doc_lineage = doc.lineage();
        let doc_revision = doc.revision();

        // CD18: any lineage mismatch between circuit, change, and document triggers a full rebuild,
        // even on a validated no-op or equal-revision cross-fork change.
        if !preview_fork
            && (self.lineage != doc_lineage
                || self.source_lineage != doc_lineage
                || change.lineage != doc_lineage)
        {
            *self = Self::build(doc, symbols);
            return UpdateOutcome::Rebuilt;
        }

        // CD18: validated same-lineage no-op leaves the circuit completely untouched.
        if change.dirty.is_none()
            && change.revision == doc_revision
            && doc_revision == self.revision
        {
            return UpdateOutcome::NoOp;
        }

        // CD18: require exact next revision; otherwise rebuild.
        if change.revision != doc_revision || Some(doc_revision) != self.revision.checked_add(1) {
            *self = Self::build(doc, symbols);
            return UpdateOutcome::Rebuilt;
        }

        self.tier0_ensure_materialized_for_change(doc, symbols, change);
        self.begin_update_marks();
        self.tier0_begin_update();
        self.tier0_pre_apply(change);

        // 1. Apply removals (parts and labels; wires are covered by retired/mapping).
        if !self.apply_removals(change) {
            *self = Self::build(doc, symbols);
            return UpdateOutcome::Rebuilt;
        }

        // 2. Resolve `net_delta.moved` pre-command `from` nets before mutating `net_id_to_row`.
        if !self.resolve_moved_sources(change) {
            *self = Self::build(doc, symbols);
            return UpdateOutcome::Rebuilt;
        }

        // 3. Retire vanished pre-command nets.
        if !self.apply_retired_nets(&change.net_delta.retired) {
            *self = Self::build(doc, symbols);
            return UpdateOutcome::Rebuilt;
        }

        // 4. Simultaneously remap unchanged-membership `renumbered` nets.
        if !self.apply_renumbered_nets(&change.net_delta.renumbered) {
            *self = Self::build(doc, symbols);
            return UpdateOutcome::Rebuilt;
        }

        // 5. Allocate `created` post-command nets.
        if !self.apply_created_nets(&change.net_delta.created, doc_revision) {
            *self = Self::build(doc, symbols);
            return UpdateOutcome::Rebuilt;
        }

        // 6. Place `moved` members into their `to` nets and mark `mapping` nets dirty.
        if !self.apply_moved_targets_and_mapping(&change.net_delta.mapping) {
            *self = Self::build(doc, symbols);
            return UpdateOutcome::Rebuilt;
        }

        // 7. Apply additions (parts, labels, wires).
        if !self.apply_additions(doc, symbols, change) {
            *self = Self::build(doc, symbols);
            return UpdateOutcome::Rebuilt;
        }

        // 8. Apply surviving item edits (`edited_parts`, `modified`, labels, `modified_wires`).
        if !self.apply_surviving_edits(doc, symbols, change) {
            *self = Self::build(doc, symbols);
            return UpdateOutcome::Rebuilt;
        }

        // 9. Re-derive only the touched nets whose members or anchor can have changed,
        //    backdating unchanged ones (CD5).
        self.recompute_touched_nets(doc, change, doc_revision);

        // 10. Splice retired, new and re-anchored nets into CD18 order and keep shared name
        //     buckets in that order.
        self.update_cd18_net_order(doc);

        self.clear_displaced_findings();
        self.tier0_reconcile(doc, symbols, change.dirty);
        self.source_lineage = doc_lineage;
        self.revision = doc_revision;
        self.derived_revision = Some(doc_revision);
        UpdateOutcome::Incremental
    }

    fn begin_update_marks(&mut self) {
        let mut stamp = self.scratch.mark_gen.wrapping_add(1);
        if stamp == 0 {
            self.scratch.net_mark_gen.fill(0);
            self.scratch.net_stale.fill(0);
            self.scratch.net_created.fill(0);
            self.scratch.net_displaced.fill(0);
            self.scratch.pin_incoming_gen.fill(0);
            self.scratch.label_incoming_gen.fill(0);
            self.scratch.order_pin_hint.fill((0, 0));
            self.scratch.net_reordered_gen.fill(0);
            self.scratch.part_des_changed_gen.fill(0);
            stamp = 1;
        }
        self.scratch.mark_gen = stamp;
        let net_cap = self.net_ids.len();
        if self.scratch.net_mark_gen.len() < net_cap {
            self.scratch.net_mark_gen.resize(net_cap, 0);
            self.scratch.net_stale.resize(net_cap, 0);
            self.scratch.net_created.resize(net_cap, 0);
            self.scratch.net_displaced.resize(net_cap, 0);
        }
        if self.scratch.net_reordered_gen.len() < net_cap {
            self.scratch.net_reordered_gen.resize(net_cap, 0);
        }
        let part_cap = self.part_ids.len();
        if self.scratch.part_des_changed_gen.len() < part_cap {
            self.scratch.part_des_changed_gen.resize(part_cap, 0);
        }
        let pin_cap = self.pin_part_rows.len();
        if self.scratch.pin_incoming_gen.len() < pin_cap {
            self.scratch.pin_incoming_gen.resize(pin_cap, 0);
        }
        let label_cap = self.label_id_to_net.len();
        if self.scratch.label_incoming_gen.len() < label_cap {
            self.scratch.label_incoming_gen.resize(label_cap, 0);
        }
        self.scratch.touched_nets.clear();
        self.scratch.refresh_nets.clear();
        self.scratch.order.clear();
        self.scratch.order_insert.clear();
        self.scratch.order_check_in_place.clear();
        self.scratch.renamed.clear();
        self.scratch.wire_sources.clear();
        self.scratch.wire_candidates.clear();
        self.scratch.fresh_wires.clear();
        self.derived_nets.clear();
        self.derived_freed_parts.clear();
        self.derived_has_moved_pin = false;
        self.derived_has_moved_pin_or_label = false;
        self.derived_revision = None;
        self.scratch.moved_resolved.clear();
        self.scratch.renumbered_resolved.clear();
        self.scratch.incoming_pins.clear();
        self.scratch.incoming_labels.clear();
    }

    /// Marks `row` touched; `stale` additionally records that a pin or label joined, left or
    /// changed, so its derived facts have to be recomputed.
    #[inline]
    fn mark_net(&mut self, row: NetRow, stale: bool) {
        let stamp = self.scratch.mark_gen;
        let idx = row.index();
        if self.scratch.net_mark_gen[idx] != stamp {
            self.scratch.net_mark_gen[idx] = stamp;
            self.scratch.touched_nets.push(row);
        }
        if stale {
            self.scratch.net_stale[idx] = stamp;
        }
    }

    fn apply_removals(&mut self, change: &Change) -> bool {
        for &item in &change.removed {
            match item {
                ItemId::Part(part_id) => {
                    let Some(part_row) = self.part_row(part_id) else {
                        return false;
                    };
                    let pr = part_row.index();
                    let pin_range = self.part_pin_ranges[pr];
                    for p_idx in pin_range.as_usize_range() {
                        let old_net = self.pin_nets[p_idx];
                        if old_net.0 == ROW_NONE {
                            return false;
                        }
                        self.mark_net(old_net, true);
                        self.pin_nets[p_idx] = NetRow(ROW_NONE);
                    }
                    self.live_pin_count -= pin_range.len as usize;
                    self.pin_free.push(pin_range);
                    self.part_pin_ranges[pr] = CsrRange::default();

                    if let Ok(pos) = self
                        .part_rows_ordered
                        .binary_search_by_key(&part_id.0, |&r| self.part_ids[r.index()].0)
                    {
                        self.part_rows_ordered.remove(pos);
                    } else {
                        return false;
                    }
                    self.part_id_to_row[part_id.0 as usize] = ROW_NONE;
                    self.part_free.push(part_row);
                    self.derived_freed_parts.push(part_row);
                }
                ItemId::Label(label_id) => {
                    let old_net_raw = self
                        .label_id_to_net
                        .get(label_id.0 as usize)
                        .copied()
                        .unwrap_or(ROW_NONE);
                    if old_net_raw == ROW_NONE {
                        return false;
                    }
                    self.mark_net(NetRow(old_net_raw), true);
                    self.label_id_to_net[label_id.0 as usize] = ROW_NONE;
                }
                ItemId::Wire(_) => {}
            }
        }
        true
    }

    fn resolve_moved_sources(&mut self, change: &Change) -> bool {
        // Wires carry no circuit facts of their own: only each distinct `(from, to)` pair matters,
        // for the CK1 anchor of a bare wire island. A merge or split lists thousands in a row.
        let mut last_wire_pair: Option<(NetId, NetId)> = None;
        for &moved in &change.net_delta.moved {
            if matches!(moved.member, NetMember::Wire(_)) {
                if last_wire_pair == Some((moved.from, moved.to)) {
                    continue;
                }
                last_wire_pair = Some((moved.from, moved.to));
                let Some(from_row) = self.net_id_to_row.get(moved.from) else {
                    return false;
                };
                let anchor = self.island_anchors.get(&from_row.0).copied();
                self.scratch.wire_sources.push((moved.to, anchor));
                self.mark_net(from_row, false);
                continue;
            }
            let Some(from_row) = self.net_id_to_row.get(moved.from) else {
                return false;
            };
            match moved.member {
                NetMember::Pin { part, pin } => {
                    let Some(pin_row) = self.pin_row(part, pin) else {
                        return false;
                    };
                    if self.pin_nets[pin_row.index()] != from_row {
                        return false;
                    }
                    self.pin_nets[pin_row.index()] = NetRow(ROW_NONE);
                    self.derived_has_moved_pin = true;
                    self.derived_has_moved_pin_or_label = true;
                }
                NetMember::Label(label_id) => {
                    let cur = self
                        .label_id_to_net
                        .get(label_id.0 as usize)
                        .copied()
                        .unwrap_or(ROW_NONE);
                    if cur != from_row.0 {
                        return false;
                    }
                    self.label_id_to_net[label_id.0 as usize] = ROW_NONE;
                    self.derived_has_moved_pin_or_label = true;
                }
                NetMember::Wire(_) => {}
            }
            self.mark_net(from_row, true);
            self.scratch
                .moved_resolved
                .push((moved.member, from_row, moved.to));
        }
        true
    }

    /// The anchor wire of `row` if it is a bare wire island.
    fn island_key_wire(&self, row: NetRow) -> Option<WireId> {
        let r = row.index();
        match self.net_keys[r] {
            CircuitKey::Wire(wire)
                if self.net_pin_ranges[r].len == 0 && self.net_label_ranges[r].len == 0 =>
            {
                Some(wire)
            }
            _ => None,
        }
    }

    /// Stages removal of `row` from the CD18 net order, remembering where its anchor pin sorted.
    fn unorder_net(&mut self, row: NetRow) {
        let r = row.index();
        if r >= self.scratch.net_reordered_gen.len() {
            self.scratch.net_reordered_gen.resize(self.net_ids.len(), 0);
        }
        self.scratch.net_reordered_gen[r] = self.scratch.mark_gen;
        let at = self.net_order_pos[r];
        self.scratch.order.remove(at as usize);
        if let Some(&pin) = self.csr_pin_rows[self.net_pin_ranges[r].as_usize_range()].first() {
            let p = pin.index();
            if p >= self.scratch.order_pin_hint.len() {
                self.scratch.order_pin_hint.resize(p + 1, (0, 0));
            }
            self.scratch.order_pin_hint[p] = (self.scratch.mark_gen, at);
        }
    }

    fn apply_retired_nets(&mut self, retired: &[NetId]) -> bool {
        for &net_id in retired {
            let Some(row) = self.net_id_to_row.remove(net_id) else {
                return false;
            };
            let r = row.index();
            self.unorder_net(row);
            let _ = self.island_anchors.remove(&row.0);
            self.key_to_net.remove(row, &self.net_keys);
            self.name_to_nets.remove(self.net_display_names[r], row);
            let cand_range = self.net_candidate_ranges[r].as_usize_range();
            for i in cand_range {
                let cand_id = self.csr_candidates[i];
                self.name_to_nets.remove(cand_id, row);
            }

            self.csr_pin_free.push(self.net_pin_ranges[r]);
            self.net_pin_ranges[r] = CsrRange::default();
            self.csr_label_free.push(self.net_label_ranges[r]);
            self.net_label_ranges[r] = CsrRange::default();
            self.csr_candidate_free.push(self.net_candidate_ranges[r]);
            self.net_candidate_ranges[r] = CsrRange::default();
            self.csr_ground_free.push(self.net_ground_ranges[r]);
            self.net_ground_ranges[r] = CsrRange::default();

            self.net_live[r] = false;
            self.net_free.push(row);
        }
        true
    }

    fn apply_renumbered_nets(&mut self, renumbered: &[NetRenumber]) -> bool {
        for &NetRenumber { from, to } in renumbered {
            let Some(row) = self.net_id_to_row.remove(from) else {
                return false;
            };
            self.scratch.renumbered_resolved.push((row, to));
        }
        for i in 0..self.scratch.renumbered_resolved.len() {
            let (row, to) = self.scratch.renumbered_resolved[i];
            self.net_ids[row.index()] = to;
            if self.net_id_to_row.insert(to, row).is_some() {
                return false;
            }
        }
        true
    }

    fn apply_created_nets(&mut self, created: &[NetId], doc_revision: u64) -> bool {
        let stamp = self.scratch.mark_gen;
        for &net_id in created {
            if self.net_id_to_row.get(net_id).is_some() {
                return false;
            }
            let row = if let Some(reused) = self.net_free.pop() {
                let r = reused.index();
                self.net_live[r] = true;
                self.net_ids[r] = net_id;
                self.net_changed_at[r] = doc_revision;
                reused
            } else {
                let row = NetRow(u32::try_from(self.net_ids.len()).expect("net row overflow"));
                self.net_live.push(true);
                self.net_ids.push(net_id);
                self.net_keys.push(CircuitKey::Wire(WireId(0)));
                self.net_display_names.push(StrId::PLACEHOLDER);
                self.net_display_labels.push(None);
                self.net_kinds.push(crate::graph::NetKind::Signal);
                self.net_kind_evidence
                    .push(crate::graph::EvidenceTier::Declared);
                self.net_flags.push(crate::graph::NetFlags::EMPTY);
                self.net_changed_at.push(doc_revision);
                self.net_pin_ranges.push(CsrRange::default());
                self.net_label_ranges.push(CsrRange::default());
                self.net_candidate_ranges.push(CsrRange::default());
                self.net_ground_ranges.push(CsrRange::default());
                self.net_order_pos.push(0);
                self.scratch.net_mark_gen.push(0);
                self.scratch.net_stale.push(0);
                self.scratch.net_created.push(0);
                self.scratch.net_displaced.push(0);
                row
            };
            self.net_id_to_row.insert(net_id, row);
            self.tier0_ensure_net_cap(self.net_ids.len());
            self.scratch.net_created[row.index()] = stamp;
            self.mark_net(row, true);
        }
        true
    }

    fn apply_moved_targets_and_mapping(&mut self, mapping: &[NetMapping]) -> bool {
        let stamp = self.scratch.mark_gen;
        for i in 0..self.scratch.moved_resolved.len() {
            let (member, _from_row, to) = self.scratch.moved_resolved[i];
            let Some(to_row) = self.net_id_to_row.get(to) else {
                return false;
            };
            self.mark_net(to_row, true);
            match member {
                NetMember::Pin { part, pin } => {
                    let Some(pin_row) = self.pin_row(part, pin) else {
                        return false;
                    };
                    self.pin_nets[pin_row.index()] = to_row;
                    self.scratch.pin_incoming_gen[pin_row.index()] = stamp;
                    self.scratch.incoming_pins.push((to_row, pin_row));
                }
                NetMember::Label(label_id) => {
                    let l_idx = label_id.0 as usize;
                    if l_idx >= self.label_id_to_net.len() {
                        self.label_id_to_net.resize(l_idx + 1, ROW_NONE);
                    }
                    if l_idx >= self.scratch.label_incoming_gen.len() {
                        self.scratch.label_incoming_gen.resize(l_idx + 1, 0);
                    }
                    self.label_id_to_net[l_idx] = to_row.0;
                    self.scratch.label_incoming_gen[l_idx] = stamp;
                    self.scratch.incoming_labels.push((to_row, label_id));
                }
                NetMember::Wire(_) => {}
            }
        }
        for entry in mapping {
            let Some(row) = self.net_id_to_row.get(entry.net) else {
                return false;
            };
            self.mark_net(row, false);
        }
        true
    }

    fn apply_additions(&mut self, doc: &Doc, symbols: &SymbolLibrary, change: &Change) -> bool {
        let stamp = self.scratch.mark_gen;
        for &item in &change.added {
            match item {
                ItemId::Part(part_id) => {
                    let Some(part) = doc.part(part_id) else {
                        return false;
                    };
                    let des_id = self.interner.intern(&part.designator);
                    let val_id = {
                        let (eff_val, _) = resolve_effective_part_value_str(
                            doc,
                            part_id,
                            part,
                            &mut self.scratch.name_buf,
                        );
                        self.interner.intern(eff_val)
                    };
                    let sym_class = classify_symbol(symbols, part.symbol);
                    let body = doc.part_body(part_id).unwrap_or(omnia_doc::Rect {
                        min: part.at,
                        max: part.at,
                    });
                    let sym_def =
                        (part.symbol.index() < symbols.len()).then(|| symbols.get(part.symbol));
                    let part_def = doc.part_def_id(part_id).and_then(|id| doc.part_def(id));
                    let world_pins = doc.pins(part_id).unwrap_or(&[]);
                    let pin_len = u32::try_from(world_pins.len()).expect("part pin count overflow");

                    let pin_range = self.alloc_part_pins(pin_len);
                    let part_row = if let Some(reused) = self.part_free.pop() {
                        let pr = reused.index();
                        self.part_ids[pr] = part_id;
                        self.part_designators[pr] = des_id;
                        self.part_values[pr] = val_id;
                        self.part_symbols[pr] = part.symbol;
                        self.part_symbol_classes[pr] = sym_class;
                        self.part_pin_ranges[pr] = pin_range;
                        self.part_bodies[pr] = body;
                        reused
                    } else {
                        let row =
                            PartRow(u32::try_from(self.part_ids.len()).expect("part row overflow"));
                        self.part_ids.push(part_id);
                        self.part_designators.push(des_id);
                        self.part_values.push(val_id);
                        self.part_symbols.push(part.symbol);
                        self.part_symbol_classes.push(sym_class);
                        self.part_pin_ranges.push(pin_range);
                        self.part_bodies.push(body);
                        row
                    };

                    let id_idx = part_id.0 as usize;
                    if id_idx >= self.part_id_to_row.len() {
                        self.part_id_to_row.resize(id_idx + 1, ROW_NONE);
                    }
                    self.part_id_to_row[id_idx] = part_row.0;
                    self.tier0_ensure_part_cap(self.part_ids.len());
                    self.tier0.dirty_parts.push(part_row);

                    if self
                        .part_rows_ordered
                        .last()
                        .is_none_or(|&last| self.part_ids[last.index()].0 < part_id.0)
                    {
                        self.part_rows_ordered.push(part_row);
                    } else {
                        let pos = self
                            .part_rows_ordered
                            .partition_point(|&r| self.part_ids[r.index()].0 < part_id.0);
                        self.part_rows_ordered.insert(pos, part_row);
                    }

                    self.live_pin_count += world_pins.len();
                    for (idx, &at) in world_pins.iter().enumerate() {
                        let pin_idx = u32::try_from(idx).expect("pin index overflow");
                        let pin_row = PinRow(pin_range.start + pin_idx);
                        let p_idx = pin_row.index();
                        let (pin_num_id, pin_name_id, pin_role) =
                            resolve_pin_metadata(part_def, sym_def, idx, &mut self.interner);

                        let Some(net_id) = doc.net_at(at) else {
                            return false;
                        };
                        let Some(net_row) = self.net_id_to_row.get(net_id) else {
                            return false;
                        };

                        self.pin_part_rows[p_idx] = part_row;
                        self.pin_indices[p_idx] = pin_idx;
                        self.pin_numbers[p_idx] = pin_num_id;
                        self.pin_names[p_idx] = pin_name_id;
                        self.pin_roles[p_idx] = pin_role;
                        self.pin_positions[p_idx] = at;
                        self.pin_nets[p_idx] = net_row;
                        self.scratch.pin_incoming_gen[p_idx] = stamp;

                        self.scratch.incoming_pins.push((net_row, pin_row));
                        self.mark_net(net_row, true);
                    }
                }
                ItemId::Label(label_id) => {
                    let Some(label) = doc.label(label_id) else {
                        return false;
                    };
                    let Some(net_id) = doc.net_at(label.at) else {
                        return false;
                    };
                    let Some(net_row) = self.net_id_to_row.get(net_id) else {
                        return false;
                    };
                    let l_idx = label_id.0 as usize;
                    if l_idx >= self.label_id_to_net.len() {
                        self.label_id_to_net.resize(l_idx + 1, ROW_NONE);
                    }
                    if l_idx >= self.scratch.label_incoming_gen.len() {
                        self.scratch.label_incoming_gen.resize(l_idx + 1, 0);
                    }
                    self.label_id_to_net[l_idx] = net_row.0;
                    self.tier0_ensure_label_cap(self.label_id_to_net.len());
                    self.tier0.label_live[l_idx] = true;
                    self.tier0.dirty_labels.push(label_id);
                    self.scratch.label_incoming_gen[l_idx] = stamp;
                    self.scratch.incoming_labels.push((net_row, label_id));
                    self.mark_net(net_row, true);
                }
                ItemId::Wire(wire_id) => {
                    let Some(net_id) = doc.net_of(wire_id) else {
                        return false;
                    };
                    let Some(net_row) = self.net_id_to_row.get(net_id) else {
                        return false;
                    };
                    self.mark_net(net_row, false);
                    self.scratch.wire_candidates.push((net_row, wire_id));
                    self.scratch.fresh_wires.push(wire_id);
                }
            }
        }
        true
    }

    fn alloc_part_pins(&mut self, pin_len: u32) -> CsrRange {
        if pin_len == 0 {
            return CsrRange::packed(0, 0);
        }
        if let Some(reused) = self.pin_free.pop_fit(pin_len) {
            return reused;
        }
        let start = u32::try_from(self.pin_part_rows.len()).expect("pin row overflow");
        let new_len = self.pin_part_rows.len() + pin_len as usize;
        self.pin_part_rows.resize(new_len, PartRow(0));
        self.pin_indices.resize(new_len, 0);
        self.pin_numbers.resize(new_len, None);
        self.pin_names.resize(new_len, None);
        self.pin_roles.resize(new_len, PinRole::Unspecified);
        self.pin_nets.resize(new_len, NetRow(ROW_NONE));
        self.pin_positions.resize(new_len, omnia_doc::Pt::ZERO);
        self.scratch.pin_incoming_gen.resize(new_len, 0);
        self.tier0_ensure_pin_cap(new_len);
        CsrRange::packed(start, pin_len)
    }

    fn apply_surviving_edits(
        &mut self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        change: &Change,
    ) -> bool {
        let stamp = self.scratch.mark_gen;
        for &part_id in &change.edited_parts {
            let Some(part_row) = self.part_row(part_id) else {
                return false;
            };
            let Some(part) = doc.part(part_id) else {
                return false;
            };
            let pr = part_row.index();
            if pr >= self.scratch.part_des_changed_gen.len() {
                self.scratch
                    .part_des_changed_gen
                    .resize(self.part_ids.len(), 0);
            }
            if self.interner.resolve(self.part_designators[pr]) != part.designator.as_ref() {
                self.part_designators[pr] = self.interner.intern(&part.designator);
                self.scratch.part_des_changed_gen[pr] = self.scratch.mark_gen;
            }
            {
                let (eff_val, _) = resolve_effective_part_value_str(
                    doc,
                    part_id,
                    part,
                    &mut self.scratch.name_buf,
                );
                if self.interner.resolve(self.part_values[pr]) != eff_val {
                    self.part_values[pr] = self.interner.intern(eff_val);
                }
            }
            self.part_bodies[pr] = doc.part_body(part_id).unwrap_or(omnia_doc::Rect {
                min: part.at,
                max: part.at,
            });
            let world_pins = doc.pins(part_id).unwrap_or(&[]);
            let range = self.part_pin_ranges[pr];
            if world_pins.len() != range.len as usize {
                return false;
            }
            for (idx, &at) in world_pins.iter().enumerate() {
                let p_idx = range.start as usize + idx;
                self.pin_positions[p_idx] = at;
                if !self.mark_pin_edited(PinRow(range.start + idx as u32)) {
                    return false;
                }
            }
        }

        for &part_id in &change.modified {
            let Some(part_row) = self.part_row(part_id) else {
                return false;
            };
            let Some(part) = doc.part(part_id) else {
                return false;
            };
            let pr = part_row.index();
            {
                let (eff_val, _) = resolve_effective_part_value_str(
                    doc,
                    part_id,
                    part,
                    &mut self.scratch.name_buf,
                );
                if self.interner.resolve(self.part_values[pr]) != eff_val {
                    self.part_values[pr] = self.interner.intern(eff_val);
                }
            }
            self.part_symbols[pr] = part.symbol;
            self.part_symbol_classes[pr] = classify_symbol(symbols, part.symbol);
            self.part_bodies[pr] = doc.part_body(part_id).unwrap_or(omnia_doc::Rect {
                min: part.at,
                max: part.at,
            });
            let sym_def = (part.symbol.index() < symbols.len()).then(|| symbols.get(part.symbol));
            let part_def = doc.part_def_id(part_id).and_then(|id| doc.part_def(id));
            let range = self.part_pin_ranges[pr];
            for (idx, p_idx) in range.as_usize_range().enumerate() {
                let (pin_num_id, pin_name_id, pin_role) =
                    resolve_pin_metadata(part_def, sym_def, idx, &mut self.interner);
                let old_role = self.pin_roles[p_idx];
                self.pin_numbers[p_idx] = pin_num_id;
                self.pin_names[p_idx] = pin_name_id;
                self.pin_roles[p_idx] = pin_role;
                if old_role != pin_role {
                    let nr = self.pin_nets[p_idx].index();
                    if nr < self.scratch.net_displaced.len() {
                        self.scratch.net_displaced[nr] = stamp;
                    }
                }
                if !self.mark_pin_edited(PinRow(p_idx as u32)) {
                    return false;
                }
            }
        }

        for &label_id in change
            .modified_labels
            .iter()
            .chain(change.net_delta.labels.iter())
        {
            let net_raw = self
                .label_id_to_net
                .get(label_id.0 as usize)
                .copied()
                .unwrap_or(ROW_NONE);
            if net_raw == ROW_NONE {
                return false;
            }
            let net_row = NetRow(net_raw);
            self.mark_net(net_row, true);
            let l_idx = label_id.0 as usize;
            if l_idx >= self.scratch.label_incoming_gen.len() {
                self.scratch.label_incoming_gen.resize(l_idx + 1, 0);
            }
            if self.scratch.label_incoming_gen[l_idx] != self.scratch.mark_gen {
                self.scratch.label_incoming_gen[l_idx] = self.scratch.mark_gen;
                self.scratch.incoming_labels.push((net_row, label_id));
            }
        }

        for &wire_id in &change.modified_wires {
            let Some(net_id) = doc.net_of(wire_id) else {
                return false;
            };
            let Some(net_row) = self.net_id_to_row.get(net_id) else {
                return false;
            };
            self.mark_net(net_row, false);
            self.scratch.wire_candidates.push((net_row, wire_id));
        }

        true
    }

    /// Treats the pin of an edited part as re-entering its net: its CD18 position may have moved.
    fn mark_pin_edited(&mut self, pin_row: PinRow) -> bool {
        let p_idx = pin_row.index();
        let net_row = self.pin_nets[p_idx];
        if net_row.0 == ROW_NONE {
            return false;
        }
        self.mark_net(net_row, true);
        if self.scratch.pin_incoming_gen[p_idx] != self.scratch.mark_gen {
            self.scratch.pin_incoming_gen[p_idx] = self.scratch.mark_gen;
            self.scratch.incoming_pins.push((net_row, pin_row));
        }
        true
    }

    fn recompute_touched_nets(&mut self, doc: &Doc, change: &Change, doc_revision: u64) {
        let stamp = self.scratch.mark_gen;

        // Filter out nets retired during this update and sort by NetRow for linear merge with
        // incoming pins and labels.
        let net_live = &self.net_live;
        self.scratch.touched_nets.retain(|r| net_live[r.index()]);
        if self.scratch.touched_nets.is_empty() {
            return;
        }
        self.scratch.touched_nets.sort_unstable();
        self.scratch.incoming_pins.sort_unstable_by_key(|&(r, _)| r);
        self.scratch
            .incoming_labels
            .sort_unstable_by_key(|&(r, _)| r);
        self.scratch
            .wire_sources
            .sort_unstable_by_key(|&(to, _)| to);
        self.scratch
            .wire_candidates
            .sort_unstable_by_key(|&(r, _)| r);
        self.scratch.fresh_wires.sort_unstable_by_key(|w| w.0);

        let mut pin_cursor = 0usize;
        let mut label_cursor = 0usize;

        for ti in 0..self.scratch.touched_nets.len() {
            let net_row = self.scratch.touched_nets[ti];
            let r = net_row.index();
            let is_created = self.scratch.net_created[r] == stamp;
            let is_stale = is_created || self.scratch.net_stale[r] == stamp;

            let pin_in = group_of(&self.scratch.incoming_pins, &mut pin_cursor, net_row);
            let label_in = group_of(&self.scratch.incoming_labels, &mut label_cursor, net_row);

            // Only wires touched a net that has pins or labels: nothing derived reads wires there
            // except a 1-pin unlabelled `NoConnect` net whose dangling-wire status affects findings.
            let is_island = self.net_pin_ranges[r].len == 0 && self.net_label_ranges[r].len == 0;
            let is_single_nc_candidate = self.net_pin_ranges[r].len == 1
                && self.net_label_ranges[r].len == 0
                && self.pin_roles[self.csr_pin_rows[self.net_pin_ranges[r].start as usize].index()]
                    == PinRole::NoConnect;
            if !is_stale && !is_island && !is_single_nc_candidate {
                continue;
            }
            self.derived_nets.push(net_row);

            // Members that stayed and did not change keep their relative CD18 order; arrivals
            // and edited members are sorted on their own and merged in.
            self.scratch.survivors.clear();
            for &pin_row in &self.csr_pin_rows[self.net_pin_ranges[r].as_usize_range()] {
                if self.pin_nets[pin_row.index()] == net_row
                    && self.scratch.pin_incoming_gen[pin_row.index()] != stamp
                {
                    self.scratch.survivors.push(pin_row);
                }
            }
            self.scratch.label_survivors.clear();
            for &label_id in &self.csr_labels[self.net_label_ranges[r].as_usize_range()] {
                if self.label_id_to_net[label_id.0 as usize] == net_row.0
                    && self.scratch.label_incoming_gen[label_id.0 as usize] != stamp
                {
                    self.scratch.label_survivors.push(label_id);
                }
            }
            {
                let key_cols = crate::graph::PinKeyCols {
                    doc,
                    interner: &self.interner,
                    part_ids: &self.part_ids,
                    part_designators: &self.part_designators,
                    part_values: &self.part_values,
                    part_symbols: &self.part_symbols,
                    part_bodies: &self.part_bodies,
                    part_pin_ranges: &self.part_pin_ranges,
                    pin_part_rows: &self.pin_part_rows,
                    pin_indices: &self.pin_indices,
                    pin_numbers: &self.pin_numbers,
                    pin_positions: &self.pin_positions,
                };
                let arrivals = &mut self.scratch.incoming_pins[pin_in];
                arrivals.sort_unstable_by(|&(_, a), &(_, b)| key_cols.cmp_pins(a, b));
                merge_members(
                    &self.scratch.survivors,
                    arrivals,
                    &mut self.scratch.pins,
                    |a, b| key_cols.cmp_pins(a, b),
                );
                let cmp_labels = |a: LabelId, b: LabelId| {
                    make_label_sort_key(doc, a).cmp_cd18(&make_label_sort_key(doc, b))
                };
                let arrivals = &mut self.scratch.incoming_labels[label_in];
                arrivals.sort_unstable_by(|&(_, a), &(_, b)| cmp_labels(a, b));
                merge_members(
                    &self.scratch.label_survivors,
                    arrivals,
                    &mut self.scratch.labels,
                    cmp_labels,
                );
            }

            // Find anchor wire only for wire-only islands.
            let island_anchor = if self.scratch.pins.is_empty() && self.scratch.labels.is_empty() {
                self.island_anchor(doc, change, net_row, is_created)
            } else {
                None
            };
            if let Some(anchor) = island_anchor {
                self.island_anchors.insert(net_row.0, anchor);
            } else if !is_created {
                let _ = self.island_anchors.remove(&net_row.0);
            }
            let anchor_wire = island_anchor.map(|(w, _)| w);

            let net_id = self.net_ids[r];
            let single_nc_wired = self.scratch.pins.len() == 1
                && self.scratch.labels.is_empty()
                && self.pin_roles[self.scratch.pins[0].index()] == PinRole::NoConnect
                && {
                    self.scratch.wires.clear();
                    doc.net_wires(net_id, &mut self.scratch.wires);
                    !self.scratch.wires.is_empty()
                };

            let derived = compute_net_derived(
                NetComputeInputs {
                    doc,
                    interner: &mut self.interner,
                    part_ids: &self.part_ids,
                    part_designators: &self.part_designators,
                    part_symbol_classes: &self.part_symbol_classes,
                    pin_part_rows: &self.pin_part_rows,
                    pin_indices: &self.pin_indices,
                    pin_numbers: &self.pin_numbers,
                    pin_roles: &self.pin_roles,
                    pins: &self.scratch.pins,
                    labels: &self.scratch.labels,
                    anchor_wire,
                    single_nc_wired,
                },
                &mut self.scratch.pin_refs,
                &mut self.scratch.candidates,
                &mut self.scratch.ground,
                &mut self.scratch.seen_ground_parts,
                &mut self.scratch.name_buf,
            );

            // Even if `(PartId, u32)` pin refs stay equal across a same-batch delete+add of the
            // same PartId, `csr_pin_rows` must follow the newly allocated PinRows.
            let pin_rows_changed = !is_created
                && self.scratch.pins.as_slice()
                    != &self.csr_pin_rows[self.net_pin_ranges[r].as_usize_range()];

            // The net keeps its CD18 place unless what it sorts by changed.
            let anchor_order = if is_created {
                AnchorOrder::Reorder
            } else {
                self.classify_sort_anchor(change, net_row, anchor_wire)
            };
            let reorder = anchor_order == AnchorOrder::Reorder;
            if reorder {
                let hint = self
                    .scratch
                    .pins
                    .first()
                    .and_then(|pin| self.scratch.order_pin_hint.get(pin.index()))
                    .filter(|&&(at_stamp, _)| at_stamp == stamp)
                    .map(|&(_, at)| at);
                let hint = if is_created {
                    hint
                } else {
                    let old = self.net_order_pos[r];
                    self.unorder_net(net_row);
                    Some(hint.unwrap_or(old))
                };
                self.scratch
                    .order_insert
                    .push((net_row, hint.unwrap_or(ROW_NONE)));
            } else if anchor_order == AnchorOrder::CheckInPlace {
                self.scratch.order_check_in_place.push(net_row);
            }

            if pin_rows_changed {
                self.tier0_clear_net_pin_tier1_before_csr(net_row);
            }
            if is_created {
                write_pin_csr_slice(
                    &mut self.net_pin_ranges[r],
                    &self.scratch.pins,
                    &self.scratch.pin_refs,
                    &mut self.csr_pin_rows,
                    &mut self.csr_pin_refs,
                    &mut self.csr_pin_free,
                );
                write_csr_slice(
                    &mut self.net_label_ranges[r],
                    &self.scratch.labels,
                    &mut self.csr_labels,
                    &mut self.csr_label_free,
                );
                write_csr_slice(
                    &mut self.net_candidate_ranges[r],
                    &self.scratch.candidates,
                    &mut self.csr_candidates,
                    &mut self.csr_candidate_free,
                );
                write_csr_slice(
                    &mut self.net_ground_ranges[r],
                    &self.scratch.ground,
                    &mut self.csr_ground,
                    &mut self.csr_ground_free,
                );

                self.net_keys[r] = derived.key;
                self.key_to_net.insert(net_row, &self.net_keys);
                self.name_to_nets.push(derived.display_name_id, net_row);
                for &cand_id in &self.scratch.candidates {
                    self.name_to_nets.push(cand_id, net_row);
                }
                self.scratch.renamed.push(net_row);

                self.net_display_names[r] = derived.display_name_id;
                self.net_display_labels[r] = derived.display_label;
                self.net_kinds[r] = derived.kind;
                self.net_kind_evidence[r] = derived.evidence;
                self.net_flags[r] = derived.flags;
                self.net_changed_at[r] = doc_revision;
            } else {
                let old_pin_refs = &self.csr_pin_refs[self.net_pin_ranges[r].as_usize_range()];
                let old_labels = &self.csr_labels[self.net_label_ranges[r].as_usize_range()];
                let old_cands = &self.csr_candidates[self.net_candidate_ranges[r].as_usize_range()];
                let old_ground = &self.csr_ground[self.net_ground_ranges[r].as_usize_range()];

                let key_changed = derived.key != self.net_keys[r];
                let names_changed = derived.display_name_id != self.net_display_names[r]
                    || self.scratch.candidates.as_slice() != old_cands;
                let logical_changed = key_changed
                    || names_changed
                    || derived.display_label != self.net_display_labels[r]
                    || derived.kind != self.net_kinds[r]
                    || derived.evidence != self.net_kind_evidence[r]
                    || derived.flags != self.net_flags[r]
                    || self.scratch.pin_refs.as_slice() != old_pin_refs
                    || self.scratch.labels.as_slice() != old_labels
                    || self.scratch.ground.as_slice() != old_ground;

                if names_changed || reorder {
                    self.scratch.renamed.push(net_row);
                }

                if logical_changed {
                    if key_changed {
                        self.key_to_net.remove(net_row, &self.net_keys);
                        self.net_keys[r] = derived.key;
                        self.key_to_net.insert(net_row, &self.net_keys);
                    }

                    if names_changed {
                        let old_disp = self.net_display_names[r];
                        self.scratch.old_candidates.clear();
                        self.scratch.old_candidates.extend_from_slice(old_cands);

                        self.name_to_nets.remove(old_disp, net_row);
                        for &old_cand in &self.scratch.old_candidates {
                            self.name_to_nets.remove(old_cand, net_row);
                        }

                        self.name_to_nets.push(derived.display_name_id, net_row);
                        for &cand_id in &self.scratch.candidates {
                            self.name_to_nets.push(cand_id, net_row);
                        }
                        self.net_display_names[r] = derived.display_name_id;
                    }

                    self.net_display_labels[r] = derived.display_label;
                    self.net_kinds[r] = derived.kind;
                    self.net_kind_evidence[r] = derived.evidence;
                    self.net_flags[r] = derived.flags;

                    write_pin_csr_slice(
                        &mut self.net_pin_ranges[r],
                        &self.scratch.pins,
                        &self.scratch.pin_refs,
                        &mut self.csr_pin_rows,
                        &mut self.csr_pin_refs,
                        &mut self.csr_pin_free,
                    );
                    write_csr_slice(
                        &mut self.net_label_ranges[r],
                        &self.scratch.labels,
                        &mut self.csr_labels,
                        &mut self.csr_label_free,
                    );
                    write_csr_slice(
                        &mut self.net_candidate_ranges[r],
                        &self.scratch.candidates,
                        &mut self.csr_candidates,
                        &mut self.csr_candidate_free,
                    );
                    write_csr_slice(
                        &mut self.net_ground_ranges[r],
                        &self.scratch.ground,
                        &mut self.csr_ground,
                        &mut self.csr_ground_free,
                    );

                    self.net_changed_at[r] = doc_revision;
                } else if pin_rows_changed {
                    write_pin_csr_slice(
                        &mut self.net_pin_ranges[r],
                        &self.scratch.pins,
                        &self.scratch.pin_refs,
                        &mut self.csr_pin_rows,
                        &mut self.csr_pin_refs,
                        &mut self.csr_pin_free,
                    );
                }
            }

            let hint_changed = self.tier0.net_ground_name_hint[r] != derived.has_ground_name_hint;
            self.tier0.net_ground_name_hint[r] = derived.has_ground_name_hint;
            // Findings that read only this record stay put unless it changes. `names.multiple`
            // also sorts by label position, so a net that has it is always refreshed.
            let record_changed = is_created
                || hint_changed
                || self.net_changed_at[r] == doc_revision
                || pin_rows_changed
                || self.net_candidate_ranges[r].len > 0
                || self.tier0.net_names_multiple_active[r];
            if record_changed {
                self.scratch.net_displaced[r] = stamp;
            }
        }
    }

    /// Clears the findings of every re-derived net whose record or CD18 place changed, leaving
    /// those nets listed for [`Circuit::tier0_reconcile`] to restate.
    fn clear_displaced_findings(&mut self) {
        let stamp = self.scratch.mark_gen;
        self.scratch.refresh_nets.clear();
        for i in 0..self.derived_nets.len() {
            let net_row = self.derived_nets[i];
            if self.scratch.net_displaced[net_row.index()] != stamp {
                continue;
            }
            if self.scratch.net_created[net_row.index()] != stamp {
                self.tier0_clear_net_findings(net_row);
            }
            self.scratch.refresh_nets.push(net_row);
        }
    }

    /// How the member `row` sorts by under CD18 compares with before this update. Compares the
    /// still-unwritten CSR slices with the newly merged members.
    fn classify_sort_anchor(
        &self,
        change: &Change,
        row: NetRow,
        anchor: Option<WireId>,
    ) -> AnchorOrder {
        let stamp = self.scratch.mark_gen;
        let r = row.index();
        let old_pins = &self.csr_pin_rows[self.net_pin_ranges[r].as_usize_range()];
        let old_labels = &self.csr_labels[self.net_label_ranges[r].as_usize_range()];
        if let Some(&pin) = self.scratch.pins.first() {
            if old_pins.first() != Some(&pin) {
                AnchorOrder::Reorder
            } else if self.scratch.pin_incoming_gen[pin.index()] == stamp {
                let part_row = self.pin_part_rows[pin.index()].index();
                if self.scratch.part_des_changed_gen.get(part_row).copied() == Some(stamp) {
                    AnchorOrder::Reorder
                } else {
                    AnchorOrder::CheckInPlace
                }
            } else {
                AnchorOrder::Unchanged
            }
        } else if let Some(&label) = self.scratch.labels.first() {
            if !old_pins.is_empty()
                || old_labels.first() != Some(&label)
                || self.scratch.label_incoming_gen[label.0 as usize] == stamp
            {
                AnchorOrder::Reorder
            } else {
                AnchorOrder::Unchanged
            }
        } else if self.island_key_wire(row) != anchor
            || anchor.is_none_or(|wire| self.wire_geometry_changed(change, wire))
        {
            AnchorOrder::Reorder
        } else {
            AnchorOrder::Unchanged
        }
    }

    /// Whether `wire` was added or had its endpoints changed by this update.
    fn wire_geometry_changed(&self, change: &Change, wire: WireId) -> bool {
        change
            .modified_wires
            .binary_search_by_key(&wire.0, |w| w.0)
            .is_ok()
            || self
                .scratch
                .fresh_wires
                .binary_search_by_key(&wire.0, |w| w.0)
                .is_ok()
    }

    /// The CK1 anchor `(wire, key)` of the bare wire island `row`.
    ///
    /// Its wires are those it kept, those that moved in, and those added. While the previous
    /// anchor of every contributing net is still here unchanged, or any dropped/modified source's
    /// previous minimum key still dominates a live survivor candidate, the new anchor is resolved
    /// without scanning `doc.net_wires`.
    fn island_anchor(
        &mut self,
        doc: &Doc,
        change: &Change,
        row: NetRow,
        is_created: bool,
    ) -> Option<(WireId, WireSortKey)> {
        let net_id = self.net_ids[row.index()];
        let mut best: Option<(WireSortKey, WireId)> = None;
        let mut min_missing_key: Option<WireSortKey> = None;
        let mut unbounded = false;

        let first = self
            .scratch
            .wire_sources
            .partition_point(|&(to, _)| to < net_id);
        let kept = if is_created {
            None
        } else {
            let anchor = self.island_anchors.get(&row.0).copied();
            if anchor.is_none() {
                unbounded = true;
            }
            Some(anchor)
        };
        let moved_in = self.scratch.wire_sources[first..]
            .iter()
            .take_while(|&&(to, _)| to == net_id)
            .map(|&(_, anchor)| anchor);
        if !unbounded {
            for anchor in kept.into_iter().chain(moved_in) {
                match anchor {
                    Some((wire, key)) => {
                        if doc.net_of(wire) == Some(net_id)
                            && !self.wire_geometry_changed(change, wire)
                        {
                            if best.is_none_or(|(current, _)| key < current) {
                                best = Some((key, wire));
                            }
                        } else if min_missing_key.is_none_or(|m| key < m) {
                            min_missing_key = Some(key);
                        }
                    }
                    None => {
                        unbounded = true;
                        break;
                    }
                }
            }
        }

        if !unbounded {
            let first = self
                .scratch
                .wire_candidates
                .partition_point(|&(r, _)| r < row);
            for &(_, wire) in self.scratch.wire_candidates[first..]
                .iter()
                .take_while(|&&(r, _)| r == row)
            {
                offer_anchor(doc, &mut best, wire);
            }
            if let Some((key, wire)) = best
                && min_missing_key.is_none_or(|missing| key < missing)
            {
                return Some((wire, key));
            }
        }

        best = None;
        self.scratch.wires.clear();
        doc.net_wires(net_id, &mut self.scratch.wires);
        for &wire in &self.scratch.wires {
            offer_anchor(doc, &mut best, wire);
        }
        best.map(|(key, wire)| (wire, key))
    }

    fn prev_kept_net(&self, pos: usize, stamp: u32) -> Option<NetRow> {
        let mut i = pos;
        while i > 0 {
            i -= 1;
            let row = self.net_rows_ordered[i];
            let r = row.index();
            if self.net_live[r] && self.scratch.net_reordered_gen[r] != stamp {
                return Some(row);
            }
        }
        None
    }

    fn next_kept_net(&self, pos: usize, stamp: u32) -> Option<NetRow> {
        let mut i = pos + 1;
        while i < self.net_rows_ordered.len() {
            let row = self.net_rows_ordered[i];
            let r = row.index();
            if self.net_live[r] && self.scratch.net_reordered_gen[r] != stamp {
                return Some(row);
            }
            i += 1;
        }
        None
    }

    fn update_cd18_net_order(&mut self, doc: &Doc) {
        if !self.scratch.order_check_in_place.is_empty() {
            let stamp = self.scratch.mark_gen;
            let mut check = std::mem::take(&mut self.scratch.order_check_in_place);
            loop {
                let mut removed_any = false;
                let mut i = 0usize;
                while i < check.len() {
                    let row = check[i];
                    let pos = self.net_order_pos[row.index()] as usize;
                    let prev_ok = self.prev_kept_net(pos, stamp).is_none_or(|prev| {
                        self.cmp_cd18_net_rows(doc, prev, row) == Ordering::Less
                    });
                    let next_ok = prev_ok
                        && self.next_kept_net(pos, stamp).is_none_or(|next| {
                            self.cmp_cd18_net_rows(doc, row, next) == Ordering::Less
                        });
                    if next_ok {
                        i += 1;
                    } else {
                        let old = self.net_order_pos[row.index()];
                        self.unorder_net(row);
                        self.scratch.order_insert.push((row, old));
                        self.scratch.renamed.push(row);
                        check.swap_remove(i);
                        removed_any = true;
                    }
                }
                if !removed_any {
                    break;
                }
            }
            check.clear();
            self.scratch.order_check_in_place = check;
        }
        let mut splice = std::mem::take(&mut self.scratch.order);
        let mut inserts = std::mem::take(&mut self.scratch.order_insert);
        if splice.has_removals() || !inserts.is_empty() {
            splice.seal_removals();
            let len = self.net_rows_ordered.len();
            let stamp = self.scratch.mark_gen;
            // Each insert's hint becomes its position.
            for (row, place) in &mut inserts {
                let hint = (*place != ROW_NONE).then_some(*place as usize);
                let at = splice.lower_bound(len, hint, |i| {
                    self.cmp_cd18_net_rows(doc, self.net_rows_ordered[i], *row) == Ordering::Less
                });
                *place = u32::try_from(at).expect("net row overflow");
            }
            inserts.sort_unstable_by(|&(a, at_a), &(b, at_b)| {
                at_a.cmp(&at_b)
                    .then_with(|| self.cmp_cd18_net_rows(doc, a, b))
            });
            // Nets that go back into the places they left, still in their old relative order,
            // have not moved among the others; every other insert is a displaced net.
            let mut last_kept: Option<u32> = None;
            for &(row, at) in &inserts {
                splice.insert(at as usize);
                let r = row.index();
                let old = self.net_order_pos[r];
                if self.scratch.net_created[r] != stamp
                    && splice.refills(at as usize, old as usize)
                    && last_kept.is_none_or(|kept| old > kept)
                {
                    last_kept = Some(old);
                } else {
                    self.scratch.net_displaced[r] = stamp;
                }
            }
            let new_len = splice.new_len(len);
            if new_len > len {
                self.net_rows_ordered.resize(new_len, NetRow(ROW_NONE));
            }
            splice.apply(len, |range, left, k| {
                rotate_column(&mut self.net_rows_ordered, range, left, k);
            });
            for (&slot, &(row, _)) in splice.inserted_slots().iter().zip(&inserts) {
                self.net_rows_ordered[slot as usize] = row;
                self.net_order_pos[row.index()] = slot;
            }
            self.net_rows_ordered.truncate(new_len);
            for range in splice.moved_ranges() {
                for at in range {
                    let row = self.net_rows_ordered[at];
                    self.net_order_pos[row.index()] = u32::try_from(at).expect("net row overflow");
                }
            }
        }
        self.scratch.order = splice;
        inserts.clear();
        self.scratch.order_insert = inserts;

        // Re-sort, once each, the names shared by several nets that a renamed or re-anchored net
        // carries.
        let mut names = std::mem::take(&mut self.name_to_nets);
        let mut shared = std::mem::take(&mut self.scratch.renamed_names);
        shared.clear();
        for &row in &self.scratch.renamed {
            let r = row.index();
            let candidates = &self.csr_candidates[self.net_candidate_ranges[r].as_usize_range()];
            for &name in std::iter::once(&self.net_display_names[r]).chain(candidates) {
                if names.shared_mut(name).is_some() {
                    shared.push(name);
                }
            }
        }
        // Id order only groups repeats; each bucket itself is put into CD18 order.
        shared.sort_unstable_by_key(|name| name.raw());
        shared.dedup();
        for &name in &shared {
            if let Some(list) = names.shared_mut(name) {
                list.sort_unstable_by(|&a, &b| self.cmp_cd18_net_rows(doc, a, b));
            }
        }
        self.scratch.renamed_names = shared;
        self.name_to_nets = names;
    }
}

/// Keeps `best` at the lowest CK1 wire offered so far.
#[inline]
fn offer_anchor(doc: &Doc, best: &mut Option<(WireSortKey, WireId)>, wire: WireId) {
    let w = *doc.wire(wire).expect("live wire exists");
    let a = (w.a.x, w.a.y);
    let b = (w.b.x, w.b.y);
    let (lower, upper) = if a <= b { (a, b) } else { (b, a) };
    if let Some((current, _)) = best
        && lower > current.lower
    {
        return;
    }
    let key = WireSortKey {
        lower,
        upper,
        id: wire.0,
    };
    if best.is_none_or(|(current, _)| key < current) {
        *best = Some((key, wire));
    }
}

/// The range of `entries` (sorted by net) addressed to `row`, advancing `cursor` past it.
fn group_of<T>(entries: &[(NetRow, T)], cursor: &mut usize, row: NetRow) -> std::ops::Range<usize> {
    while *cursor < entries.len() && entries[*cursor].0 < row {
        *cursor += 1;
    }
    let start = *cursor;
    while *cursor < entries.len() && entries[*cursor].0 == row {
        *cursor += 1;
    }
    start..*cursor
}

/// Merges the sorted `arrivals` into the sorted `survivors`, galloping so that a few arrivals
/// into a large net, or one large block, cost few comparisons.
fn merge_members<T: Copy>(
    survivors: &[T],
    arrivals: &[(NetRow, T)],
    out: &mut Vec<T>,
    mut cmp: impl FnMut(T, T) -> Ordering,
) {
    out.clear();
    let mut at = 0usize;
    for &(_, item) in arrivals {
        let mut low = at;
        let mut high = at;
        let mut step = 1usize;
        while high < survivors.len() && cmp(survivors[high], item) == Ordering::Less {
            low = high + 1;
            high += step;
            step *= 2;
        }
        let high = high.min(survivors.len());
        let place = low + survivors[low..high].partition_point(|&s| cmp(s, item) == Ordering::Less);
        out.extend_from_slice(&survivors[at..place]);
        out.push(item);
        at = place;
    }
    out.extend_from_slice(&survivors[at..]);
}

fn write_csr_slice<T: Copy>(
    range: &mut CsrRange,
    data: &[T],
    buf: &mut Vec<T>,
    free: &mut FreeRanges,
) {
    let new_len = u32::try_from(data.len()).expect("csr overflow");
    if new_len <= range.cap {
        if new_len > 0 {
            let start = range.start as usize;
            buf[start..start + data.len()].copy_from_slice(data);
        }
        range.len = new_len;
        return;
    }
    free.push(*range);
    if let Some(mut reused) = free.pop_fit(new_len) {
        let start = reused.start as usize;
        buf[start..start + data.len()].copy_from_slice(data);
        reused.len = new_len;
        *range = reused;
    } else {
        let start = u32::try_from(buf.len()).expect("csr overflow");
        buf.extend_from_slice(data);
        *range = CsrRange::packed(start, new_len);
    }
}

fn write_pin_csr_slice(
    range: &mut CsrRange,
    pin_rows: &[PinRow],
    pin_refs: &[(PartId, u32)],
    rows_buf: &mut Vec<PinRow>,
    refs_buf: &mut Vec<(PartId, u32)>,
    free: &mut FreeRanges,
) {
    debug_assert_eq!(pin_rows.len(), pin_refs.len());
    let new_len = u32::try_from(pin_rows.len()).expect("csr pin overflow");
    if new_len <= range.cap {
        if new_len > 0 {
            let start = range.start as usize;
            let end = start + pin_rows.len();
            rows_buf[start..end].copy_from_slice(pin_rows);
            refs_buf[start..end].copy_from_slice(pin_refs);
        }
        range.len = new_len;
        return;
    }
    free.push(*range);
    if let Some(mut reused) = free.pop_fit(new_len) {
        let start = reused.start as usize;
        let end = start + pin_rows.len();
        rows_buf[start..end].copy_from_slice(pin_rows);
        refs_buf[start..end].copy_from_slice(pin_refs);
        reused.len = new_len;
        *range = reused;
    } else {
        let start = u32::try_from(rows_buf.len()).expect("csr pin overflow");
        rows_buf.extend_from_slice(pin_rows);
        refs_buf.extend_from_slice(pin_refs);
        *range = CsrRange::packed(start, new_len);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use omnia_doc::{
        Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding,
        FiniteF64, ItemId, Label, LabelId, Orient, PIN_LATTICE_NM, ParamKind, ParamValue, Params,
        Part, PartDefId, PartId, PinRole as DocPinRole, PlaceDef, PrimitiveKind, Pt, Rect,
        TextField, Wire, WireId, parse_value, prefs::FollowPolicy,
    };
    use omnia_symbols::SymbolLibrary;
    use proptest::prelude::*;

    use super::*;

    const STEP: i32 = PIN_LATTICE_NM;

    fn pt(x: i32, y: i32) -> Pt {
        Pt { x, y }
    }

    fn lpt(x: i32, y: i32) -> Pt {
        Pt {
            x: x * STEP,
            y: y * STEP,
        }
    }

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::from_points(Pt { x: x0, y: y0 }, Pt { x: x1, y: y1 }).unwrap()
    }

    fn place_symbol(
        doc: &mut Doc,
        symbols: &SymbolLibrary,
        name: &str,
        at: Pt,
        orient: Orient,
        designator: &str,
        value: &str,
    ) -> PartId {
        let sym = symbols.by_name(name).expect("built-in symbol exists");
        let cmd = symbols.place_command(sym, at, orient, Arc::from(designator), Arc::from(value));
        let change = doc.apply(cmd).expect("place part succeeds");
        match change.added[..] {
            [ItemId::Part(id)] => id,
            ref other => panic!("expected one placed part, got {other:?}"),
        }
    }

    fn add_wire(doc: &mut Doc, a: Pt, b: Pt) -> WireId {
        let change = doc
            .apply(Command::AddWires(vec![Wire { a, b }]))
            .expect("add wire succeeds");
        match change.added[..] {
            [ItemId::Wire(id)] => id,
            ref other => panic!("expected one added wire, got {other:?}"),
        }
    }

    fn add_label(doc: &mut Doc, at: Pt, text: &str) -> LabelId {
        let change = doc
            .apply(Command::AddLabel(Label {
                at,
                text: Arc::from(text),
            }))
            .expect("add label succeeds");
        match change.added[..] {
            [ItemId::Label(id)] => id,
            ref other => panic!("expected one added label, got {other:?}"),
        }
    }

    fn real_param(raw: &str, unit: Option<&str>) -> ParamValue {
        ParamValue::Real {
            raw: Arc::from(raw),
            value: parse_value(raw, unit).expect("valid real value"),
        }
    }

    fn modelled_resistor_def(symbols: &SymbolLibrary, default_res: &str) -> Arc<EmbeddedPartDef> {
        let sym_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        let sym = symbols.get(sym_id);
        Arc::new(EmbeddedPartDef {
            source_id: Arc::from("omnia:resistor"),
            content_hash: Some([0x11; 32]),
            name: Arc::from("Resistor"),
            category: Arc::from("Passives"),
            description: Arc::from("Ideal linear resistor"),
            designator_prefix: Arc::from("R"),
            symbol: sym_id,
            local_pins: sym.pins.iter().map(|p| p.at).collect(),
            local_bounds: sym.bounds,
            pins: vec![
                EmbeddedPin {
                    number: Arc::from("1"),
                    name: Arc::from("a"),
                    role: DocPinRole::Passive,
                },
                EmbeddedPin {
                    number: Arc::from("2"),
                    name: Arc::from("b"),
                    role: DocPinRole::Passive,
                },
            ],
            params: vec![
                EmbeddedParamSpec {
                    name: Arc::from("resistance"),
                    label: Arc::from("Resistance"),
                    kind: ParamKind::Real {
                        unit: Some(Arc::from("ohm")),
                        min: Some(FiniteF64::new(1e-6).unwrap()),
                        max: Some(FiniteF64::new(1e12).unwrap()),
                    },
                    default: real_param(default_res, Some("ohm")),
                    optional: false,
                },
                EmbeddedParamSpec {
                    name: Arc::from("tc1"),
                    label: Arc::from("Linear tempco"),
                    kind: ParamKind::Real {
                        unit: None,
                        min: Some(FiniteF64::new(-1.0).unwrap()),
                        max: Some(FiniteF64::new(1.0).unwrap()),
                    },
                    default: real_param("0", None),
                    optional: true,
                },
            ],
            primary_param: Some(Arc::from("resistance")),
            sim: EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::Resistor,
                terminals: vec![0, 1],
            },
        })
    }

    /// Compares every observable of `inc` against a fresh `Circuit::build(doc, symbols)` (`CINV2`,
    /// `CINV14`).
    fn assert_circuit_eq_rebuild(inc: &Circuit, doc: &Doc, symbols: &SymbolLibrary) {
        let fresh = Circuit::build(doc, symbols);

        assert_eq!(inc.lineage(), fresh.lineage());
        assert_eq!(inc.revision(), fresh.revision());
        assert_eq!(inc.part_count(), fresh.part_count());
        assert_eq!(inc.pin_count(), fresh.pin_count());
        assert_eq!(inc.net_count(), fresh.net_count());

        // 1. Parts and pins.
        let inc_parts: Vec<PartRow> = inc.part_rows().collect();
        let fresh_parts: Vec<PartRow> = fresh.part_rows().collect();
        assert_eq!(inc_parts.len(), fresh_parts.len());

        for (&ip, &fp) in inc_parts.iter().zip(fresh_parts.iter()) {
            let part_id = fresh.part_id(fp);
            assert_eq!(inc.part_id(ip), part_id);
            assert_eq!(inc.part_row(part_id), Some(ip));
            assert_eq!(inc.part_designator(ip), fresh.part_designator(fp));
            assert_eq!(inc.part_value(ip), fresh.part_value(fp));
            assert_eq!(inc.part_symbol(ip), fresh.part_symbol(fp));
            assert_eq!(inc.part_symbol_class(ip), fresh.part_symbol_class(fp));

            let inc_pins: Vec<PinRow> = inc.part_pin_rows(ip).collect();
            let fresh_pins: Vec<PinRow> = fresh.part_pin_rows(fp).collect();
            assert_eq!(inc_pins.len(), fresh_pins.len());

            for (&ipin, &fpin) in inc_pins.iter().zip(fresh_pins.iter()) {
                let pin_idx = fresh.pin_index(fpin);
                assert_eq!(inc.pin_index(ipin), pin_idx);
                assert_eq!(inc.pin_part_row(ipin), ip);
                assert_eq!(inc.pin_part_id(ipin), part_id);
                assert_eq!(inc.pin_number(ipin), fresh.pin_number(fpin));
                assert_eq!(inc.pin_role(ipin), fresh.pin_role(fpin));
                assert_eq!(inc.pin_position(ipin), fresh.pin_position(fpin));

                let inc_net_ref = inc.net_of_pin(part_id, pin_idx).unwrap();
                let fresh_net_ref = fresh.net_of_pin(part_id, pin_idx).unwrap();
                assert_eq!(inc_net_ref.revision(), fresh_net_ref.revision());
                assert_eq!(
                    inc.net_doc_id(inc_net_ref.row()),
                    fresh.net_doc_id(fresh_net_ref.row())
                );
                assert_eq!(
                    inc.net_key(inc_net_ref.row()),
                    fresh.net_key(fresh_net_ref.row())
                );
            }
        }

        // 2. Nets in exact CD18 net order + point queries.
        let inc_nets: Vec<NetRow> = inc.net_rows().collect();
        let fresh_nets: Vec<NetRow> = fresh.net_rows().collect();
        assert_eq!(inc_nets.len(), fresh_nets.len());

        let mut all_names: BTreeSet<String> = BTreeSet::new();
        for (&inet, &fnet) in inc_nets.iter().zip(fresh_nets.iter()) {
            let doc_net_id = fresh.net_doc_id(fnet);
            let key = fresh.net_key(fnet);
            assert_eq!(inc.net_doc_id(inet), doc_net_id);
            assert_eq!(inc.net_key(inet), key);
            assert_eq!(inc.net_display_name(inet), fresh.net_display_name(fnet));
            let inc_cands: Vec<&str> = inc.net_candidate_names(inet).collect();
            let fresh_cands: Vec<&str> = fresh.net_candidate_names(fnet).collect();
            assert_eq!(inc_cands, fresh_cands);
            assert_eq!(inc.net_kind(inet), fresh.net_kind(fnet));
            assert_eq!(inc.net_kind_evidence(inet), fresh.net_kind_evidence(fnet));
            assert_eq!(inc.net_flags(inet), fresh.net_flags(fnet));
            assert_eq!(
                inc.net_is_ground_reference(inet),
                fresh.net_is_ground_reference(fnet)
            );
            assert_eq!(inc.net_is_hub(inet), fresh.net_is_hub(fnet));
            assert!(inc.net_changed_at(inet) <= doc.revision());
            assert_eq!(inc.net_pins(inet), fresh.net_pins(fnet));
            assert_eq!(inc.net_labels(inet), fresh.net_labels(fnet));
            assert_eq!(
                inc.net_ground_evidence(inet),
                fresh.net_ground_evidence(fnet)
            );

            // Verify `net_pin_rows` CSR matches `net_pins` and points back to `inet`.
            let pin_refs_from_rows: Vec<(PartId, u32)> = inc
                .net_pin_rows(inet)
                .iter()
                .map(|&pr| {
                    assert_eq!(inc.pin_net_row(pr), inet);
                    (inc.pin_part_id(pr), inc.pin_index(pr))
                })
                .collect();
            assert_eq!(pin_refs_from_rows.as_slice(), inc.net_pins(inet));

            assert_eq!(inc.net_row_by_doc_id(doc_net_id), Some(inet));
            let by_key = inc.net_by_key(key).expect("net_by_key resolves");
            assert_eq!(by_key.row(), inet);
            assert_eq!(by_key.revision(), doc.revision());

            all_names.insert(fresh.net_display_name(fnet).to_owned());
            for c in fresh_cands {
                all_names.insert(c.to_owned());
            }
        }

        for name in all_names {
            let inc_by_name: Vec<_> = inc
                .nets_by_name(&name)
                .iter()
                .map(|&r| (inc.net_doc_id(r), inc.net_key(r).clone()))
                .collect();
            let fresh_by_name: Vec<_> = fresh
                .nets_by_name(&name)
                .iter()
                .map(|&r| (fresh.net_doc_id(r), fresh.net_key(r).clone()))
                .collect();
            assert_eq!(
                inc_by_name, fresh_by_name,
                "nets_by_name mismatch for {name:?}"
            );
        }
        assert!(inc.nets_by_name("__nonexistent_net__").is_empty());

        // 3. CINV14: Bindings match fresh build in exact CD18 order.
        let inc_b = inc.bindings(doc).expect("inc bindings match doc");
        let fresh_b = fresh.bindings(doc).expect("fresh bindings match doc");
        assert_eq!(inc_b.lineage(), fresh_b.lineage());
        assert_eq!(inc_b.revision(), fresh_b.revision());
        assert_eq!(inc_b.net_count(), fresh_b.net_count());

        let inc_bound: Vec<_> = inc_b.nets().collect();
        let fresh_bound: Vec<_> = fresh_b.nets().collect();
        assert_eq!(inc_bound, fresh_bound);
        for bn in &fresh_bound {
            assert_eq!(inc_b.net_by_doc_id(bn.net), Some(*bn));
            assert_eq!(inc_b.net_by_key(bn.key), Some(*bn));
            for &(part, pin) in bn.pins {
                assert_eq!(inc_b.net_of_pin(part, pin), Some(*bn));
            }
        }

        // 4. C1.6 / CINV2: Tier 0 findings and counts match fresh rebuild.
        assert_eq!(inc.tier0_findings(), fresh.tier0_findings());
        assert_eq!(inc.finding_tier_counts(), fresh.finding_tier_counts());
    }

    #[test]
    fn same_revision_noop_leaves_circuit_unchanged() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            pt(0, 0),
            Orient::IDENTITY,
            "R1",
            "10k",
        );
        let mut circuit = Circuit::build(&doc, &symbols);
        let rev_before = circuit.revision();
        let stamps_before: Vec<u64> = circuit
            .net_rows()
            .map(|r| circuit.net_changed_at(r))
            .collect();

        // Zero-delta Move -> validated no-op (`dirty: None`, same revision).
        let noop_move = doc
            .apply(Command::Move {
                items: vec![ItemId::Part(r1)],
                delta: Pt::ZERO,
                follow: follow_policy(false),
            })
            .expect("zero move succeeds");
        assert!(noop_move.dirty.is_none());
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &noop_move),
            UpdateOutcome::NoOp
        );
        assert_eq!(circuit.revision(), rev_before);
        let stamps_after_move: Vec<u64> = circuit
            .net_rows()
            .map(|r| circuit.net_changed_at(r))
            .collect();
        assert_eq!(stamps_after_move, stamps_before);

        // Empty batch -> validated no-op.
        let noop_batch = doc
            .apply(Command::Batch(Vec::new()))
            .expect("empty batch succeeds");
        assert!(noop_batch.dirty.is_none());
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &noop_batch),
            UpdateOutcome::NoOp
        );
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
    }

    #[test]
    fn skipped_revision_and_lineage_mismatch_trigger_rebuild_and_cinv5_refuses_stale_reads() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            pt(0, 0),
            Orient::IDENTITY,
            "R1",
            "10k",
        );
        let mut circuit = Circuit::build(&doc, &symbols);
        assert!(circuit.bindings(&doc).is_ok());

        // Apply rev 2 without updating `circuit`, then rev 3 -> skipped revision triggers rebuild.
        let c2 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Designator,
                text: Arc::from("R10"),
            })
            .unwrap();
        // CINV5: stale read before update fails.
        assert!(circuit.bindings(&doc).is_err());

        let c3 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("22k"),
            })
            .unwrap();
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &c3),
            UpdateOutcome::Rebuilt
        );
        assert_eq!(circuit.revision(), doc.revision());
        for net_row in circuit.net_rows() {
            assert_eq!(circuit.net_changed_at(net_row), doc.revision());
        }
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);

        // Stale Change (`c2`) passed when `doc` is at rev 3 triggers rebuild (not NoOp/Incremental).
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &c2),
            UpdateOutcome::Rebuilt
        );

        // Skip an undo revision (undo twice, update only with the second) -> triggers rebuild.
        let _u1 = doc.undo().expect("first undo succeeds");
        let u2 = doc.undo().expect("second undo succeeds");
        assert!(circuit.bindings(&doc).is_err());
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &u2),
            UpdateOutcome::Rebuilt
        );
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);

        // Lineage mismatch on a fork triggers rebuild and updates lineage.
        let mut fork = doc.fork();
        // CINV5: same revision on divergent lineage still refused before update.
        assert!(circuit.bindings(&fork).is_err());
        let fork_c = fork
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("47k"),
            })
            .unwrap();
        assert_eq!(
            circuit.update_inner(&fork, &symbols, &fork_c),
            UpdateOutcome::Rebuilt
        );
        assert_eq!(circuit.lineage(), fork.lineage());
        assert_eq!(circuit.revision(), fork.revision());
        assert!(circuit.bindings(&fork).is_ok());
        assert!(circuit.bindings(&doc).is_err());
        assert_circuit_eq_rebuild(&circuit, &fork, &symbols);
    }

    #[test]
    fn cross_fork_change_with_matching_revision_forces_rebuild_for_both_incremental_and_noop() {
        let symbols = SymbolLibrary::builtin();

        // 1. Equal-revision cross-fork incremental Change: `doc` and `fork` both advance from r to
        //    r+1 with different edits; passing `fork_change` to `circuit.update(&doc, ...)` must
        //    rebuild from `doc` instead of applying `fork`'s delta to `doc`.
        let mut doc = Doc::new();
        let r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            pt(0, 0),
            Orient::IDENTITY,
            "R1",
            "10k",
        );
        let r2 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(12, 0),
            Orient::IDENTITY,
            "R2",
            "10k",
        );
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut fork = doc.fork();

        let _doc_c = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Designator,
                text: Arc::from("R1_DOC"),
            })
            .unwrap();
        let fork_c = fork
            .apply(Command::SetText {
                item: ItemId::Part(r2),
                field: TextField::Designator,
                text: Arc::from("R2_FORK"),
            })
            .unwrap();
        assert_eq!(doc.revision(), fork.revision());
        assert_ne!(fork_c.lineage, doc.lineage());

        assert_eq!(
            circuit.update_inner(&doc, &symbols, &fork_c),
            UpdateOutcome::Rebuilt
        );
        assert_eq!(
            circuit.part_designator(circuit.part_row(r1).unwrap()),
            "R1_DOC"
        );
        assert_eq!(circuit.part_designator(circuit.part_row(r2).unwrap()), "R2");
        assert!(circuit.bindings(&doc).is_ok());
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);

        // 2. Same-revision cross-fork no-op Change: passing a no-op Change from `fork` with
        //    `change.revision == doc.revision()` and `change.lineage != doc.lineage()` must
        //    rebuild (`Rebuilt`), NOT return `NoOp`.
        let fork_noop = fork
            .apply(Command::Move {
                items: vec![ItemId::Part(r1)],
                delta: Pt::ZERO,
                follow: follow_policy(false),
            })
            .unwrap();
        assert!(fork_noop.dirty.is_none());
        assert_eq!(fork_noop.revision, doc.revision());
        assert_ne!(fork_noop.lineage, doc.lineage());
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &fork_noop),
            UpdateOutcome::Rebuilt
        );
        assert!(circuit.bindings(&doc).is_ok());
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
    }

    #[test]
    fn refused_batch_rollback_preserves_bindings_noop_and_subsequent_edits() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();

        let r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(0, 0),
            Orient::IDENTITY,
            "R1",
            "10k",
        );
        let r2 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(12, 0),
            Orient::IDENTITY,
            "R2",
            "10k",
        );
        let r3 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(24, 0),
            Orient::IDENTITY,
            "R3",
            "10k",
        );
        let r1_p2 = doc.pins(r1).unwrap()[1];
        let r2_p1 = doc.pins(r2).unwrap()[0];
        let r2_p2 = doc.pins(r2).unwrap()[1];
        let r3_p1 = doc.pins(r3).unwrap()[0];
        let w12 = add_wire(&mut doc, r1_p2, r2_p1);
        let _w23 = add_wire(&mut doc, r2_p2, r3_p1);
        // Delete & re-add a label so `free_nets` has recycled slots prior to the batch.
        let tmp_lbl = add_label(&mut doc, lpt(0, 6), "TMP");
        doc.apply(Command::Delete {
            items: vec![ItemId::Label(tmp_lbl)],
            with_wires: false,
        })
        .unwrap();

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut public_circuit = Circuit::build(&doc, &symbols);
        let rev_before = doc.revision();

        // Refused Batch: adds a label, deletes `w12` (splits net), adds a wire merging with R1.1,
        // then fails on an invalid diagonal wire.
        let r1_p1 = doc.pins(r1).unwrap()[0];
        let refused = doc.apply(Command::Batch(vec![
            Command::AddLabel(Label {
                at: lpt(0, 8),
                text: Arc::from("ROLLBACK"),
            }),
            Command::Delete {
                items: vec![ItemId::Wire(w12)],
                with_wires: false,
            },
            Command::AddWires(vec![Wire {
                a: r1_p1,
                b: pt(r1_p1.x, r1_p1.y + 4 * STEP),
            }]),
            Command::AddWires(vec![Wire {
                a: pt(0, 0),
                b: pt(STEP, STEP),
            }]),
        ]));
        assert!(refused.is_err());
        assert_eq!(doc.revision(), rev_before);

        // Bindings still hold and match a fresh build without calling `update`.
        assert!(circuit.bindings(&doc).is_ok());
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
        assert!(public_circuit.bindings(&doc).is_ok());
        assert_circuit_eq_rebuild(&public_circuit, &doc, &symbols);

        // Followed by a same-revision no-op -> `NoOp`.
        let noop = doc
            .apply(Command::Move {
                items: vec![ItemId::Part(r1)],
                delta: Pt::ZERO,
                follow: follow_policy(false),
            })
            .unwrap();
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &noop),
            UpdateOutcome::NoOp
        );
        assert!(circuit.bindings(&doc).is_ok());
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);

        public_circuit.update(&doc, &symbols, &noop);
        assert!(public_circuit.bindings(&doc).is_ok());
        assert_circuit_eq_rebuild(&public_circuit, &doc, &symbols);

        // Followed by a subsequent successful edit -> `Incremental`.
        let next = doc
            .apply(Command::SetText {
                item: ItemId::Part(r2),
                field: TextField::Designator,
                text: Arc::from("R20"),
            })
            .unwrap();
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &next),
            UpdateOutcome::Incremental
        );
        assert!(circuit.bindings(&doc).is_ok());
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);

        public_circuit.update(&doc, &symbols, &next);
        assert!(public_circuit.bindings(&doc).is_ok());
        assert_circuit_eq_rebuild(&public_circuit, &doc, &symbols);
    }

    #[test]
    fn ctc_bind_01_advances_incrementally_and_preserves_backdated_stamps() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();

        let res_def = modelled_resistor_def(&symbols, "10k");
        let [ItemId::Part(r1)] = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: res_def.symbol,
                    at: pt(0, 0),
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R1"),
                    value: Arc::from("10k"),
                },
                local_pins: res_def.local_pins.clone(),
                local_bounds: res_def.local_bounds,
                def: PlaceDef::Embed(Arc::clone(&res_def)),
                params: Params::new(),
            })
            .unwrap()
            .added[..]
        else {
            panic!("expected R1");
        };
        let r2 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(6, 0),
            Orient::IDENTITY,
            "R2",
            "10k",
        );
        let r3 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(0, 6),
            Orient::IDENTITY,
            "R3",
            "1k",
        );
        let r1_p2 = doc.pins(r1).unwrap()[1];
        let r2_p1 = doc.pins(r2).unwrap()[0];
        let wire = add_wire(&mut doc, r1_p2, r2_p1);

        let mut circuit = Circuit::build(&doc, &symbols);
        let build_rev = doc.revision();
        let untouched_key = CircuitKey::Pin { part: r3, pin: 0 };

        // 1. Non-primary SetParam on R1: advances bindings without rebuilding; backdates every net.
        let c_param = doc
            .apply(Command::SetParam {
                part: r1,
                name: Arc::from("tc1"),
                value: Some(real_param("1e-4", None)),
            })
            .unwrap();
        assert!(circuit.bindings(&doc).is_err());
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &c_param),
            UpdateOutcome::Incremental
        );
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
        assert_eq!(
            circuit.net_changed_at(circuit.net_by_key(&untouched_key).unwrap().row()),
            build_rev
        );

        // 2. Wire delete splits R1.2--R2.1; R3 remains backdated at `build_rev`.
        let c_del = doc
            .apply(Command::Delete {
                items: vec![ItemId::Wire(wire)],
                with_wires: false,
            })
            .unwrap();
        let del_rev = doc.revision();
        assert!(circuit.bindings(&doc).is_err());
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &c_del),
            UpdateOutcome::Incremental
        );
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
        assert_eq!(
            circuit.net_changed_at(circuit.net_by_key(&untouched_key).unwrap().row()),
            build_rev
        );
        let r2_p1_row = circuit.net_of_pin(r2, 0).unwrap().row();
        assert_eq!(circuit.net_changed_at(r2_p1_row), del_rev);

        // 3. Undo wire delete, then undo SetParam -> both incremental, match fresh build.
        let u1 = doc.undo().unwrap();
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &u1),
            UpdateOutcome::Incremental
        );
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
        assert_eq!(
            circuit.net_changed_at(circuit.net_by_key(&untouched_key).unwrap().row()),
            build_rev
        );

        let u2 = doc.undo().unwrap();
        assert_eq!(
            circuit.update_inner(&doc, &symbols, &u2),
            UpdateOutcome::Incremental
        );
        assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
        assert_eq!(
            circuit.net_changed_at(circuit.net_by_key(&untouched_key).unwrap().row()),
            build_rev
        );

        // 4. Divergent forks at equal revision refuse cross-fork reads (CINV5, CINV14).
        let mut fork_a = doc.fork();
        let mut fork_b = doc.fork();
        let mut c_a = Circuit::build(&fork_a, &symbols);
        let ca = fork_a
            .apply(Command::Delete {
                items: vec![ItemId::Wire(wire)],
                with_wires: false,
            })
            .unwrap();
        let _cb = fork_b
            .apply(Command::Move {
                items: vec![ItemId::Part(r2)],
                // Move clear of the detached wire, which also enters R2 in this legacy fixture.
                delta: lpt(0, 5),
                follow: follow_policy(false),
            })
            .unwrap();
        assert_eq!(
            c_a.update_inner(&fork_a, &symbols, &ca),
            UpdateOutcome::Incremental
        );
        assert_eq!(fork_a.revision(), fork_b.revision());
        assert!(c_a.bindings(&fork_a).is_ok());
        assert!(c_a.bindings(&fork_b).is_err());
    }

    #[test]
    fn ctc_key_04_05_backdating_labels_wire_islands_and_same_batch_slot_reuse() {
        let symbols = SymbolLibrary::builtin();

        // CTC-key-04: rename R1 -> R9 flips anchor R1.2 -> R2.1, then undo restores it.
        {
            let mut doc = Doc::new();
            let r1 = place_symbol(
                &mut doc,
                &symbols,
                "Resistor-IEEE-Standard",
                pt(0, 0),
                Orient::IDENTITY,
                "R1",
                "10k",
            );
            let r2 = place_symbol(
                &mut doc,
                &symbols,
                "Resistor-IEEE-Standard",
                lpt(6, 0),
                Orient::IDENTITY,
                "R2",
                "10k",
            );
            let r1_p2 = doc.pins(r1).unwrap()[1];
            let r2_p1 = doc.pins(r2).unwrap()[0];
            add_wire(&mut doc, r1_p2, r2_p1);

            let mut circuit = Circuit::build(&doc, &symbols);
            let c_ren = doc
                .apply(Command::SetText {
                    item: ItemId::Part(r1),
                    field: TextField::Designator,
                    text: Arc::from("R9"),
                })
                .unwrap();
            assert_eq!(
                circuit.update_inner(&doc, &symbols, &c_ren),
                UpdateOutcome::Incremental
            );
            assert!(circuit.nets_by_name("N(R1.2)").is_empty());
            assert_eq!(circuit.nets_by_name("N(R2.1)").len(), 1);
            assert_circuit_eq_rebuild(&circuit, &doc, &symbols);

            let u_ren = doc.undo().unwrap();
            assert_eq!(
                circuit.update_inner(&doc, &symbols, &u_ren),
                UpdateOutcome::Incremental
            );
            assert!(circuit.nets_by_name("N(R2.1)").is_empty());
            assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
        }

        // CTC-key-05: two duplicate "R3" parts swap pin positions by Move, then undo.
        {
            let mut doc = Doc::new();
            let a = place_symbol(
                &mut doc,
                &symbols,
                "Resistor-IEEE-Standard",
                lpt(0, 0),
                Orient::IDENTITY,
                "R3",
                "1k",
            );
            let b = place_symbol(
                &mut doc,
                &symbols,
                "Resistor-IEEE-Standard",
                lpt(0, 4),
                Orient::IDENTITY,
                "R3",
                "1k",
            );
            let ap0 = doc.pins(a).unwrap()[0];
            let bp0 = doc.pins(b).unwrap()[0];
            add_wire(&mut doc, ap0, bp0);

            let mut circuit = Circuit::build(&doc, &symbols);
            let c_move = doc
                .apply(Command::Move {
                    items: vec![ItemId::Part(a)],
                    delta: lpt(0, 8),
                    follow: follow_policy(true),
                })
                .unwrap();
            assert_eq!(
                circuit.update_inner(&doc, &symbols, &c_move),
                UpdateOutcome::Incremental
            );
            assert_circuit_eq_rebuild(&circuit, &doc, &symbols);

            let u_move = doc.undo().unwrap();
            assert_eq!(
                circuit.update_inner(&doc, &symbols, &u_move),
                UpdateOutcome::Incremental
            );
            assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
        }

        // Backdating on DragSegment + secondary label rename + wire-only island anchor flip +
        // same-batch delete+place slot reuse.
        {
            let mut doc = Doc::new();
            let l_a = add_label(&mut doc, lpt(0, 0), "A");
            let l_z = add_label(&mut doc, lpt(2, 0), "Z1");
            let w_lbl = add_wire(&mut doc, lpt(0, 0), lpt(2, 0));

            let w_isle_1 = add_wire(&mut doc, lpt(0, 4), lpt(2, 4));
            let _w_isle_2 = add_wire(&mut doc, lpt(2, 4), lpt(2, 6));

            let r1 = place_symbol(
                &mut doc,
                &symbols,
                "Resistor-IEEE-Standard",
                lpt(10, 0),
                Orient::IDENTITY,
                "R1",
                "10k",
            );

            let mut circuit = Circuit::build(&doc, &symbols);
            let rev0 = doc.revision();
            let net_a_key = CircuitKey::Label(Arc::from("A"));

            // Secondary label rename Z1 -> Z2 keeps key/name "A" but updates candidates & stamp.
            let c_lbl = doc
                .apply(Command::SetText {
                    item: ItemId::Label(l_z),
                    field: TextField::Label,
                    text: Arc::from("Z2"),
                })
                .unwrap();
            let rev1 = doc.revision();
            assert_eq!(
                circuit.update_inner(&doc, &symbols, &c_lbl),
                UpdateOutcome::Incremental
            );
            assert!(circuit.nets_by_name("Z1").is_empty());
            assert_eq!(circuit.nets_by_name("Z2").len(), 1);
            assert_eq!(
                circuit.net_changed_at(circuit.net_by_key(&net_a_key).unwrap().row()),
                rev1
            );
            assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
            let _ = l_a;

            // Add a cycle on R1 and drag one side without changing membership -> backdated!
            let r1_p1 = doc.pins(r1).unwrap()[0];
            let r1_p2 = doc.pins(r1).unwrap()[1];
            let y_loop = r1_p1.y + 4 * STEP;
            let _ = w_lbl;
            let c_sync = doc
                .apply(Command::AddWires(vec![
                    Wire {
                        a: r1_p1,
                        b: pt(r1_p1.x, y_loop),
                    },
                    Wire {
                        a: pt(r1_p1.x, y_loop),
                        b: pt(r1_p2.x, y_loop),
                    },
                    Wire {
                        a: pt(r1_p2.x, y_loop),
                        b: r1_p2,
                    },
                    Wire { a: r1_p1, b: r1_p2 },
                ]))
                .unwrap();
            let ItemId::Wire(w_drag) = c_sync.added[1] else {
                panic!("expected added wire");
            };
            assert_eq!(
                circuit.update_inner(&doc, &symbols, &c_sync),
                UpdateOutcome::Incremental
            );
            assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
            let r1_net_rev = circuit.net_changed_at(circuit.net_of_pin(r1, 0).unwrap().row());
            // Delete the redundant parallel wire (cycle wire) -> membership unchanged, backdated!
            let c_del_cycle = doc
                .apply(Command::Delete {
                    items: vec![ItemId::Wire(w_drag)],
                    with_wires: false,
                })
                .unwrap();
            assert_eq!(
                circuit.update_inner(&doc, &symbols, &c_del_cycle),
                UpdateOutcome::Incremental
            );
            assert_eq!(
                circuit.net_changed_at(circuit.net_of_pin(r1, 0).unwrap().row()),
                r1_net_rev,
                "CD5 backdating: cycle wire delete preserves membership and keeps old net_changed_at"
            );
            assert_circuit_eq_rebuild(&circuit, &doc, &symbols);

            // Drag `w_isle_1` up past `y = 6` -> changes anchor from `w_isle_1` to `w_isle_2`!
            let c_isle = doc
                .apply(Command::DragSegment {
                    wire: w_isle_1,
                    offset: 4 * STEP,
                })
                .unwrap();
            assert_eq!(
                circuit.update_inner(&doc, &symbols, &c_isle),
                UpdateOutcome::Incremental
            );
            // Net A stayed untouched across wire island edit -> still at rev1 (not doc.revision()).
            assert_eq!(
                circuit.net_changed_at(circuit.net_by_key(&net_a_key).unwrap().row()),
                rev1
            );
            assert_circuit_eq_rebuild(&circuit, &doc, &symbols);

            // Same-batch Delete + PlacePart reusing PartId slot.
            let sym_id = symbols.by_name("Ground-COM-General").unwrap();
            let c_batch = doc
                .apply(Command::Batch(vec![
                    Command::Delete {
                        items: vec![ItemId::Part(r1)],
                        with_wires: false,
                    },
                    symbols.place_command(
                        sym_id,
                        lpt(10, 0),
                        Orient::IDENTITY,
                        Arc::from(""),
                        Arc::from(""),
                    ),
                ]))
                .unwrap();
            assert_eq!(
                circuit.update_inner(&doc, &symbols, &c_batch),
                UpdateOutcome::Incremental
            );
            assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
            let _ = rev0;
        }
    }

    #[test]
    fn cinv14_bindings_insertion_order_independent_after_incremental_updates() {
        let symbols = SymbolLibrary::builtin();
        let mut doc_a = Doc::new();
        let mut c_a = Circuit::build(&doc_a, &symbols);

        // Build via incremental updates in forward order.
        let c1 = doc_a
            .apply(symbols.place_command(
                symbols.by_name("Resistor-IEEE-Standard").unwrap(),
                lpt(0, 0),
                Orient::IDENTITY,
                Arc::from("R1"),
                Arc::from("10k"),
            ))
            .unwrap();
        let [ItemId::Part(a_r1)] = c1.added[..] else {
            panic!();
        };
        assert_eq!(
            c_a.update_inner(&doc_a, &symbols, &c1),
            UpdateOutcome::Incremental
        );

        let c2 = doc_a
            .apply(symbols.place_command(
                symbols.by_name("Resistor-IEEE-Standard").unwrap(),
                lpt(12, 0),
                Orient::IDENTITY,
                Arc::from("R2"),
                Arc::from("10k"),
            ))
            .unwrap();
        let [ItemId::Part(a_r2)] = c2.added[..] else {
            panic!();
        };
        assert_eq!(
            c_a.update_inner(&doc_a, &symbols, &c2),
            UpdateOutcome::Incremental
        );

        let c3 = doc_a
            .apply(symbols.place_command(
                symbols.by_name("Ground-COM-General").unwrap(),
                lpt(0, 6),
                Orient::IDENTITY,
                Arc::from(""),
                Arc::from(""),
            ))
            .unwrap();
        let [ItemId::Part(a_gnd)] = c3.added[..] else {
            panic!();
        };
        assert_eq!(
            c_a.update_inner(&doc_a, &symbols, &c3),
            UpdateOutcome::Incremental
        );

        let a_r1_p2 = doc_a.pins(a_r1).unwrap()[1];
        let a_r2_p1 = doc_a.pins(a_r2).unwrap()[0];
        let a_r2_p2 = doc_a.pins(a_r2).unwrap()[1];
        let a_gnd_p = doc_a.pins(a_gnd).unwrap()[0];
        let c4 = doc_a
            .apply(Command::AddWires(vec![
                Wire {
                    a: a_r1_p2,
                    b: a_r2_p1,
                },
                Wire {
                    a: a_r2_p2,
                    b: pt(a_r2_p2.x, a_gnd_p.y),
                },
                Wire {
                    a: pt(a_r2_p2.x, a_gnd_p.y),
                    b: a_gnd_p,
                },
            ]))
            .unwrap();
        assert_eq!(
            c_a.update_inner(&doc_a, &symbols, &c4),
            UpdateOutcome::Incremental
        );

        let c5 = doc_a
            .apply(Command::AddLabel(Label {
                at: a_r1_p2,
                text: Arc::from("SIG"),
            }))
            .unwrap();
        assert_eq!(
            c_a.update_inner(&doc_a, &symbols, &c5),
            UpdateOutcome::Incremental
        );
        assert_circuit_eq_rebuild(&c_a, &doc_a, &symbols);

        // Rebuild equivalent sheet in reversed insertion order (Ground -> R2 -> R1 -> label -> wires).
        let mut doc_b = Doc::new();
        let mut c_b = Circuit::build(&doc_b, &symbols);
        let u1 = doc_b
            .apply(symbols.place_command(
                symbols.by_name("Ground-COM-General").unwrap(),
                lpt(0, 6),
                Orient::IDENTITY,
                Arc::from(""),
                Arc::from(""),
            ))
            .unwrap();
        let [ItemId::Part(b_gnd)] = u1.added[..] else {
            panic!();
        };
        assert_eq!(
            c_b.update_inner(&doc_b, &symbols, &u1),
            UpdateOutcome::Incremental
        );

        let u2 = doc_b
            .apply(symbols.place_command(
                symbols.by_name("Resistor-IEEE-Standard").unwrap(),
                lpt(12, 0),
                Orient::IDENTITY,
                Arc::from("R2"),
                Arc::from("10k"),
            ))
            .unwrap();
        let [ItemId::Part(b_r2)] = u2.added[..] else {
            panic!();
        };
        assert_eq!(
            c_b.update_inner(&doc_b, &symbols, &u2),
            UpdateOutcome::Incremental
        );

        let u3 = doc_b
            .apply(symbols.place_command(
                symbols.by_name("Resistor-IEEE-Standard").unwrap(),
                lpt(0, 0),
                Orient::IDENTITY,
                Arc::from("R1"),
                Arc::from("10k"),
            ))
            .unwrap();
        let [ItemId::Part(b_r1)] = u3.added[..] else {
            panic!();
        };
        assert_eq!(
            c_b.update_inner(&doc_b, &symbols, &u3),
            UpdateOutcome::Incremental
        );

        let b_r1_p2 = doc_b.pins(b_r1).unwrap()[1];
        let b_r2_p1 = doc_b.pins(b_r2).unwrap()[0];
        let b_r2_p2 = doc_b.pins(b_r2).unwrap()[1];
        let b_gnd_p = doc_b.pins(b_gnd).unwrap()[0];
        let u4 = doc_b
            .apply(Command::AddLabel(Label {
                at: b_r1_p2,
                text: Arc::from("SIG"),
            }))
            .unwrap();
        assert_eq!(
            c_b.update_inner(&doc_b, &symbols, &u4),
            UpdateOutcome::Incremental
        );

        let u5 = doc_b
            .apply(Command::AddWires(vec![
                Wire {
                    a: pt(b_r2_p2.x, b_gnd_p.y),
                    b: b_gnd_p,
                },
                Wire {
                    a: b_r2_p2,
                    b: pt(b_r2_p2.x, b_gnd_p.y),
                },
                Wire {
                    a: b_r1_p2,
                    b: b_r2_p1,
                },
            ]))
            .unwrap();
        assert_eq!(
            c_b.update_inner(&doc_b, &symbols, &u5),
            UpdateOutcome::Incremental
        );
        assert_circuit_eq_rebuild(&c_b, &doc_b, &symbols);

        // Compare bindings under part id remapping.
        let map_part = |p: PartId| -> PartId {
            if p == a_r1 {
                b_r1
            } else if p == a_r2 {
                b_r2
            } else {
                b_gnd
            }
        };
        let ba = c_a.bindings(&doc_a).unwrap();
        let bb = c_b.bindings(&doc_b).unwrap();
        assert_eq!(ba.net_count(), bb.net_count());
        for (na, nb) in ba.nets().zip(bb.nets()) {
            let mapped_pins: Vec<_> = na.pins.iter().map(|&(p, i)| (map_part(p), i)).collect();
            assert_eq!(mapped_pins.as_slice(), nb.pins);
            assert_eq!(na.is_ground_reference(), nb.is_ground_reference());
            match (na.key, nb.key) {
                (CircuitKey::Label(la), CircuitKey::Label(lb)) => assert_eq!(la, lb),
                (
                    CircuitKey::Pin { part: pa, pin: pia },
                    CircuitKey::Pin { part: pb, pin: pib },
                ) => {
                    assert_eq!((map_part(*pa), *pia), (*pb, *pib));
                }
                other => panic!("unexpected keys {other:?}"),
            }
        }
    }

    // ---- T5.1-style random generator for CINV2 + CINV14 ----

    #[derive(Debug, Clone)]
    enum GenStep {
        PlacePart {
            x: i32,
            y: i32,
            orient: u8,
            kind: u8,
            invalid_oob: bool,
        },
        PlaceModelled {
            x: i32,
            y: i32,
            orient: u8,
            kind: u8,
            override_val: Option<u8>,
        },
        AddWires {
            x: i32,
            y: i32,
            len: i32,
            horiz: bool,
            bad_diag: bool,
        },
        AddLabel {
            x: i32,
            y: i32,
            net: u8,
        },
        Move {
            pick: usize,
            count: usize,
            dx: i32,
            dy: i32,
            follow: bool,
        },
        Reorient {
            pick: usize,
            px: i32,
            py: i32,
            orient: u8,
            follow: bool,
        },
        Transform {
            pick: usize,
            dx: i32,
            dy: i32,
            px: i32,
            py: i32,
            orient: u8,
            follow: bool,
        },
        DragSegment {
            pick: usize,
            offset: i32,
        },
        Delete {
            pick: usize,
            count: usize,
            with_wires: bool,
        },
        SetText {
            pick: usize,
            field: u8,
            net: u8,
        },
        SetParam {
            pick: usize,
            param_kind: u8,
            val_kind: u8,
        },
        UpdatePartDef {
            pick: usize,
            variant: u8,
        },
        PasteLive {
            pick: usize,
            tx: i32,
            ty: i32,
        },
        Batch {
            pick: usize,
            dx: i32,
            mode: u8,
        },
        Undo,
        Redo,
    }

    fn gen_step() -> impl Strategy<Value = GenStep> {
        prop_oneof![
            3 => (-3i32..=3, -3i32..=3, 0u8..8, 0u8..4, prop::bool::weighted(0.06))
                .prop_map(|(x, y, orient, kind, invalid_oob)| GenStep::PlacePart {
                    x, y, orient, kind, invalid_oob
                }),
            2 => (-3i32..=3, -3i32..=3, 0u8..8, 0u8..2, prop::option::of(0u8..4))
                .prop_map(|(x, y, orient, kind, override_val)| GenStep::PlaceModelled {
                    x, y, orient, kind, override_val
                }),
            4 => (-3i32..=3, -3i32..=3, 1i32..=3, any::<bool>(), prop::bool::weighted(0.06))
                .prop_map(|(x, y, len, horiz, bad_diag)| GenStep::AddWires {
                    x, y, len, horiz, bad_diag
                }),
            3 => (-3i32..=3, -3i32..=3, 0u8..6)
                .prop_map(|(x, y, net)| GenStep::AddLabel { x, y, net }),
            3 => (0usize..16, 1usize..=3, -2i32..=2, -2i32..=2, any::<bool>())
                .prop_map(|(pick, count, dx, dy, follow)| GenStep::Move {
                    pick, count, dx, dy, follow
                }),
            2 => (0usize..16, -2i32..=2, -2i32..=2, 1u8..8, any::<bool>())
                .prop_map(|(pick, px, py, orient, follow)| GenStep::Reorient {
                    pick, px, py, orient, follow
                }),
            2 => (0usize..16, -2i32..=2, -2i32..=2, -2i32..=2, -2i32..=2, 0u8..8, any::<bool>())
                .prop_map(|(pick, dx, dy, px, py, orient, follow)| GenStep::Transform {
                    pick, dx, dy, px, py, orient, follow
                }),
            2 => (0usize..16, -2i32..=2)
                .prop_map(|(pick, offset)| GenStep::DragSegment { pick, offset }),
            3 => (0usize..16, 1usize..=2, any::<bool>())
                .prop_map(|(pick, count, with_wires)| GenStep::Delete { pick, count, with_wires }),
            3 => (0usize..16, 0u8..3, 0u8..6)
                .prop_map(|(pick, field, net)| GenStep::SetText { pick, field, net }),
            2 => (0usize..16, 0u8..3, 0u8..4)
                .prop_map(|(pick, param_kind, val_kind)| GenStep::SetParam {
                    pick, param_kind, val_kind
                }),
            2 => (0usize..16, 0u8..3)
                .prop_map(|(pick, variant)| GenStep::UpdatePartDef { pick, variant }),
            1 => (0usize..16, -2i32..=2, -2i32..=2)
                .prop_map(|(pick, tx, ty)| GenStep::PasteLive { pick, tx, ty }),
            2 => (0usize..16, -2i32..=2, 0u8..4)
                .prop_map(|(pick, dx, mode)| GenStep::Batch { pick, dx, mode }),
            3 => Just(GenStep::Undo),
            2 => Just(GenStep::Redo),
        ]
    }

    fn live_items(doc: &Doc) -> Vec<ItemId> {
        let mut out = Vec::new();
        for (id, _) in doc.parts() {
            out.push(ItemId::Part(id));
        }
        for (id, _) in doc.wires() {
            out.push(ItemId::Wire(id));
        }
        for (id, _) in doc.labels() {
            out.push(ItemId::Label(id));
        }
        out
    }

    fn label_text_for(net: u8) -> Arc<str> {
        match net % 6 {
            0 => Arc::from("VCC"),
            1 => Arc::from("GND"),
            2 => Arc::from("0"),
            3 => Arc::from("V3V3"),
            4 => Arc::from("CLK"),
            _ => Arc::from("SIG_A"),
        }
    }

    fn orient_from_u8(o: u8) -> Orient {
        Orient::ALL[(o as usize) % Orient::ALL.len()]
    }

    fn follow_policy(follow: bool) -> FollowPolicy {
        omnia_doc::prefs::WiringPrefs::default().follow_policy(!follow)
    }

    fn proptest_cfg(default_cases: u32) -> ProptestConfig {
        let mut cfg = ProptestConfig::default();
        if std::env::var_os("PROPTEST_CASES").is_none() {
            cfg.cases = default_cases;
        }
        cfg
    }

    proptest! {
        #![proptest_config(proptest_cfg(96))]

        /// CINV2 + CINV14 over T5.1 random commands (including `SetText` renames, duplicate
        /// designators, `SetParam`, `UpdatePartDef`, `Transform`, `DragSegment`, `Paste`,
        /// `Delete { with_wires }`, `Batch` including rollbacks, `Undo`, and `Redo`).
        #[test]
        fn cinv2_and_cinv14_t5_1_random_sequences_match_rebuild(
            steps in prop::collection::vec(gen_step(), 1..70),
        ) {
            let symbols = SymbolLibrary::builtin();
            let res_def_10k = modelled_resistor_def(&symbols, "10k");
            let res_def_22k = modelled_resistor_def(&symbols, "22k");
            let mut doc = Doc::new();
            let mut circuit = Circuit::build(&doc, &symbols);
            let mut des_counter = 1u32;

            let check_change = |circuit: &mut Circuit, doc: &Doc, change: &Change| {
                if change.dirty.is_some() {
                    // CINV5: before updating, bindings must refuse stale read.
                    assert!(circuit.bindings(doc).is_err());
                }
                let outcome = circuit.update_inner(doc, &symbols, change);
                if change.dirty.is_none() {
                    assert_eq!(outcome, UpdateOutcome::NoOp);
                } else {
                    assert_eq!(outcome, UpdateOutcome::Incremental);
                }
                assert_circuit_eq_rebuild(circuit, doc, &symbols);
            };

            for step in steps {
                match step {
                    GenStep::Undo => {
                        if let Some(change) = doc.undo() {
                            check_change(&mut circuit, &doc, &change);
                        }
                    }
                    GenStep::Redo => {
                        if let Some(change) = doc.redo() {
                            check_change(&mut circuit, &doc, &change);
                        }
                    }
                    other => {
                        let live = live_items(&doc);
                        let wires: Vec<WireId> = doc.wires().map(|(id, _)| id).collect();
                        let parts: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
                        let labels: Vec<LabelId> = doc.labels().map(|(id, _)| id).collect();

                        let cmd = match other {
                            GenStep::PlacePart { x, y, orient, kind, invalid_oob } => {
                                let at = if invalid_oob {
                                    pt(i32::MAX / 2, i32::MAX / 2)
                                } else {
                                    lpt(x, y)
                                };
                                let o = orient_from_u8(orient);
                                match kind % 4 {
                                    0 => {
                                        // Zero-pin unmodelled part.
                                        Command::PlacePart {
                                            part: Part {
                                                symbol: symbols.by_name("Resistor-IEEE-Standard").unwrap(),
                                                at,
                                                orient: o,
                                                designator: Arc::from(format!("M{des_counter}")),
                                                value: Arc::from("1"),
                                            },
                                            local_pins: Vec::new(),
                                            local_bounds: rect(-STEP, -STEP, STEP, STEP),
                                            def: PlaceDef::Unmodelled,
                                            params: Params::new(),
                                        }
                                    }
                                    1 => {
                                        // Ground symbol.
                                        symbols.place_command(
                                            symbols.by_name("Ground-COM-General").unwrap(),
                                            at,
                                            o,
                                            Arc::from(""),
                                            Arc::from(""),
                                        )
                                    }
                                    2 => {
                                        // Duplicate designator R3 to stress CD18 tie-breakers.
                                        symbols.place_command(
                                            symbols.by_name("Resistor-IEEE-Standard").unwrap(),
                                            at,
                                            o,
                                            Arc::from("R3"),
                                            Arc::from("4k7"),
                                        )
                                    }
                                    _ => {
                                        let des = format!("R{des_counter}");
                                        des_counter += 1;
                                        symbols.place_command(
                                            symbols.by_name("Resistor-IEEE-Standard").unwrap(),
                                            at,
                                            o,
                                            Arc::from(des),
                                            Arc::from("10k"),
                                        )
                                    }
                                }
                            }
                            GenStep::PlaceModelled { x, y, orient, kind, override_val } => {
                                let base = if kind.is_multiple_of(2) {
                                    &res_def_10k
                                } else {
                                    &res_def_22k
                                };
                                let existing: Vec<PartDefId> =
                                    doc.part_defs().map(|(id, _)| id).collect();
                                let def = if !existing.is_empty() && kind % 4 >= 2 {
                                    PlaceDef::Existing(existing[kind as usize % existing.len()])
                                } else {
                                    PlaceDef::Embed(Arc::clone(base))
                                };
                                let mut params = Params::new();
                                let mut val: Arc<str> = match &def {
                                    PlaceDef::Existing(id) => doc
                                        .part_def(*id)
                                        .and_then(|d| {
                                            d.params
                                                .iter()
                                                .find(|p| Some(p.name.as_ref()) == d.primary_param.as_deref())
                                        })
                                        .map(|p| match &p.default {
                                            ParamValue::Real { raw, .. } => Arc::clone(raw),
                                            _ => Arc::from("10k"),
                                        })
                                        .unwrap_or_else(|| Arc::from("10k")),
                                    _ => match base.params[0].default {
                                        ParamValue::Real { ref raw, .. } => Arc::clone(raw),
                                        _ => Arc::from("10k"),
                                    },
                                };
                                if let Some(ov) = override_val {
                                    let raw = match ov % 4 {
                                        0 => "1k",
                                        1 => "4.7k",
                                        2 => "47k",
                                        _ => "100k",
                                    };
                                    params.insert(
                                        Arc::from("resistance"),
                                        real_param(raw, Some("ohm")),
                                    );
                                    val = Arc::from(raw);
                                }
                                let des = format!("R{des_counter}");
                                des_counter += 1;
                                Command::PlacePart {
                                    part: Part {
                                        symbol: base.symbol,
                                        at: lpt(x, y),
                                        orient: orient_from_u8(orient),
                                        designator: Arc::from(des),
                                        value: val,
                                    },
                                    local_pins: base.local_pins.clone(),
                                    local_bounds: base.local_bounds,
                                    def,
                                    params,
                                }
                            }
                            GenStep::AddWires { x, y, len, horiz, bad_diag } => {
                                let a = lpt(x, y);
                                let b = if bad_diag {
                                    lpt(x + 1, y + 1)
                                } else if horiz {
                                    lpt(x + len, y)
                                } else {
                                    lpt(x, y + len)
                                };
                                Command::AddWires(vec![Wire { a, b }])
                            }
                            GenStep::AddLabel { x, y, net } => Command::AddLabel(Label {
                                at: lpt(x, y),
                                text: label_text_for(net),
                            }),
                            GenStep::Move { pick, count, dx, dy, follow } => {
                                let items = if live.is_empty() {
                                    Vec::new()
                                } else {
                                    let mut v = Vec::new();
                                    for i in 0..count.min(live.len()) {
                                        let id = live[(pick + i) % live.len()];
                                        if !v.contains(&id) {
                                            v.push(id);
                                        }
                                    }
                                    v
                                };
                                Command::Move {
                                    items,
                                    delta: lpt(dx, dy),
                                    follow: follow_policy(follow),
                                }
                            }
                            GenStep::Reorient { pick, px, py, orient, follow } => {
                                let items = if live.is_empty() {
                                    Vec::new()
                                } else {
                                    vec![live[pick % live.len()]]
                                };
                                Command::Reorient {
                                    items,
                                    pivot: lpt(px, py),
                                    by: orient_from_u8(orient),
                                    follow: follow_policy(follow),
                                }
                            }
                            GenStep::Transform { pick, dx, dy, px, py, orient, follow } => {
                                let items = if live.is_empty() {
                                    Vec::new()
                                } else {
                                    vec![live[pick % live.len()]]
                                };
                                Command::Transform {
                                    items,
                                    delta: lpt(dx, dy),
                                    pivot: lpt(px, py),
                                    by: orient_from_u8(orient),
                                    follow: follow_policy(follow),
                                }
                            }
                            GenStep::DragSegment { pick, offset } => {
                                if wires.is_empty() {
                                    Command::DragSegment {
                                        wire: WireId(999),
                                        offset: offset * STEP,
                                    }
                                } else {
                                    Command::DragSegment {
                                        wire: wires[pick % wires.len()],
                                        offset: offset * STEP,
                                    }
                                }
                            }
                            GenStep::Delete { pick, count, with_wires } => {
                                let items = if live.is_empty() {
                                    Vec::new()
                                } else {
                                    let mut v = Vec::new();
                                    for i in 0..count.min(live.len()) {
                                        let id = live[(pick + i) % live.len()];
                                        if !v.contains(&id) {
                                            v.push(id);
                                        }
                                    }
                                    v
                                };
                                Command::Delete { items, with_wires }
                            }
                            GenStep::SetText { pick, field, net } => {
                                match field % 3 {
                                    0 if !parts.is_empty() => Command::SetText {
                                        item: ItemId::Part(parts[pick % parts.len()]),
                                        field: TextField::Designator,
                                        text: Arc::from(if net.is_multiple_of(2) {
                                            "R3".to_owned()
                                        } else {
                                            format!("R{}", (net % 5) + 1)
                                        }),
                                    },
                                    1 if !parts.is_empty() => Command::SetText {
                                        item: ItemId::Part(parts[pick % parts.len()]),
                                        field: TextField::Value,
                                        text: Arc::from(match net % 4 {
                                            0 => "1k",
                                            1 => "4k7",
                                            2 => "10k",
                                            _ => "100k",
                                        }),
                                    },
                                    _ if !labels.is_empty() => Command::SetText {
                                        item: ItemId::Label(labels[pick % labels.len()]),
                                        field: TextField::Label,
                                        text: label_text_for(net),
                                    },
                                    _ => Command::Batch(Vec::new()),
                                }
                            }
                            GenStep::SetParam { pick, param_kind, val_kind } => {
                                let modelled: Vec<PartId> = parts
                                    .iter()
                                    .copied()
                                    .filter(|&pid| {
                                        doc.part_def_id(pid)
                                            .and_then(|did| doc.part_def(did))
                                            .is_some_and(|d| !d.params.is_empty())
                                    })
                                    .collect();
                                if modelled.is_empty() {
                                    Command::Batch(Vec::new())
                                } else {
                                    let pid = modelled[pick % modelled.len()];
                                    match param_kind % 3 {
                                        0 => Command::SetParam {
                                            part: pid,
                                            name: Arc::from("resistance"),
                                            value: match val_kind % 4 {
                                                0 => None,
                                                1 => Some(real_param("2.2k", Some("ohm"))),
                                                2 => Some(real_param("47k", Some("ohm"))),
                                                _ => Some(real_param("-5", Some("ohm"))), // invalid -> Err
                                            },
                                        },
                                        1 => Command::SetParam {
                                            part: pid,
                                            name: Arc::from("tc1"),
                                            value: match val_kind % 3 {
                                                0 => None,
                                                1 => Some(real_param("0.01", None)),
                                                _ => Some(real_param("0.25", None)),
                                            },
                                        },
                                        _ => Command::SetParam {
                                            part: pid,
                                            name: Arc::from("unknown_param"),
                                            value: None,
                                        },
                                    }
                                }
                            }
                            GenStep::UpdatePartDef { pick, variant } => {
                                let defs: Vec<PartDefId> = doc
                                    .part_defs()
                                    .filter(|(_, d)| !d.params.is_empty())
                                    .map(|(id, _)| id)
                                    .collect();
                                if defs.is_empty() {
                                    Command::Batch(Vec::new())
                                } else {
                                    let from = defs[pick % defs.len()];
                                    let target_val = match variant % 3 {
                                        0 => "33k",
                                        1 => "68k",
                                        _ => "10k",
                                    };
                                    Command::UpdatePartDef {
                                        from,
                                        to: modelled_resistor_def(&symbols, target_val),
                                    }
                                }
                            }
                            GenStep::PasteLive { pick, tx, ty } => {
                                if live.is_empty() {
                                    Command::Batch(Vec::new())
                                } else {
                                    let clip = doc.copy(&[live[pick % live.len()]]);
                                    Command::Paste {
                                        clip,
                                        at: lpt(tx, ty),
                                    }
                                }
                            }
                            GenStep::Batch { pick, dx, mode } => match mode % 4 {
                                0 if !parts.is_empty() => {
                                    let pid = parts[pick % parts.len()];
                                    Command::Batch(vec![
                                        Command::Delete {
                                            items: vec![ItemId::Part(pid)],
                                            with_wires: false,
                                        },
                                        symbols.place_command(
                                            symbols.by_name("Resistor-IEEE-Standard").unwrap(),
                                            lpt(dx, 0),
                                            Orient::IDENTITY,
                                            Arc::from("R_REUSED"),
                                            Arc::from("10k"),
                                        ),
                                    ])
                                }
                                1 if !labels.is_empty() => {
                                    let lid = labels[pick % labels.len()];
                                    let orig = Arc::clone(&doc.label(lid).unwrap().text);
                                    Command::Batch(vec![
                                        Command::SetText {
                                            item: ItemId::Label(lid),
                                            field: TextField::Label,
                                            text: Arc::from("TEMP_NET"),
                                        },
                                        Command::SetText {
                                            item: ItemId::Label(lid),
                                            field: TextField::Label,
                                            text: orig,
                                        },
                                    ])
                                }
                                2 if !parts.is_empty() => {
                                    let pid = parts[pick % parts.len()];
                                    Command::Batch(vec![
                                        Command::Move {
                                            items: vec![ItemId::Part(pid)],
                                            delta: lpt(dx, 0),
                                            follow: follow_policy(true),
                                        },
                                        Command::SetText {
                                            item: ItemId::Part(pid),
                                            field: TextField::Designator,
                                            text: Arc::from("R_BATCH"),
                                        },
                                    ])
                                }
                                _ => {
                                    // Failing batch that rolls back cleanly.
                                    Command::Batch(vec![
                                        Command::AddLabel(Label {
                                            at: lpt(0, 0),
                                            text: Arc::from("ROLLBACK"),
                                        }),
                                        Command::AddWires(vec![Wire {
                                            a: Pt::ZERO,
                                            b: Pt::ZERO,
                                        }]),
                                    ])
                                }
                            },
                            GenStep::Undo | GenStep::Redo => unreachable!(),
                        };

                        match doc.apply(cmd) {
                            Ok(change) => {
                                check_change(&mut circuit, &doc, &change);
                                if change.dirty.is_some() {
                                    let u = doc.undo().expect("undo after effective apply");
                                    check_change(&mut circuit, &doc, &u);
                                    let r = doc.redo().expect("redo after undo");
                                    check_change(&mut circuit, &doc, &r);
                                }
                            }
                            Err(_) => {
                                // Refused commands and refused batches preserve exact `NetId`s and
                                // bindings without requiring a rebuild (PR #195).
                                assert!(circuit.bindings(&doc).is_ok());
                                assert_circuit_eq_rebuild(&circuit, &doc, &symbols);
                            }
                        }
                    }
                }
            }
        }
    }
}
