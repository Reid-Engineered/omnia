//! `outline` view and per-part arena [`OutlineCache`] (`CD5`, `CD7`, `CB6`, `CINV2`, `CINV3`,
//! `CTC-order-01`, `CTC-view-02`, section 9.1, section 11.2).

use std::{borrow::Cow, cmp::Ordering, fmt::Write as _};

use omnia_doc::{Change, Doc, DocLineage, ItemId, Pt};
use omnia_symbols::SymbolLibrary;
use serde::{Deserialize, Serialize};

use crate::{
    graph::{Circuit, NetRow, PartRow, PinRow},
    intern::StrId,
    keys::{CircuitKey, cmp_natural},
    splice::{Splice, rotate_column},
};

use super::{
    STRING_TRUNCATE_THRESHOLD,
    cursor::TextTarget,
    text::{TextTruncation, fit_document_string_cow, write_ck9_possibly_truncated},
};

/// JSON representation of a truncated field inside a JSON row (`CK15`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextTruncationJson {
    pub field: String,
    pub handle: String,
    pub total_bytes: usize,
    pub preview_bytes: usize,
    pub omitted_bytes: usize,
}

impl TextTruncationJson {
    pub(crate) fn from_trunc(field: impl Into<String>, trunc: &TextTruncation) -> Self {
        Self {
            field: field.into(),
            handle: trunc.handle.clone(),
            total_bytes: trunc.total_bytes,
            preview_bytes: trunc.preview_bytes,
            omitted_bytes: trunc.omitted_bytes,
        }
    }
}

/// JSON pin entry inside an `outline` or `focus` part row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinNetJson {
    pub pin: String,
    pub index: u32,
    pub net: String,
    pub net_key: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text_handles: Vec<TextTruncationJson>,
}

/// JSON part row for `outline`, `focus`, and `path` (`CK15`, section 9.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartRowJson {
    pub kind: Cow<'static, str>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<u32>,
    pub designator: String,
    pub symbol: String,
    pub value: String,
    pub pins: Vec<PinNetJson>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text_handles: Vec<TextTruncationJson>,
}

/// Cached per-part outline line arena and section 9.1 sorted part order (`CD7`, `CB6`, `CINV2`,
/// section 11.2).
///
/// Tracks `(lineage, revision)` so stale cache entries are never reused across revisions or
/// document lineages.
#[derive(Debug, Clone)]
pub struct OutlineCache {
    lineage: DocLineage,
    revision: u64,
    arena: Vec<u8>,
    compact_buf: Vec<u8>,
    /// Byte `(start, end)` in `arena` per `PartRow`; `None` when removed or dirty.
    part_ranges: Vec<Option<(u32, u32)>>,
    /// Reserved reusable byte slot `(start, cap_end)` in `arena` per `PartRow` so fixed edit
    /// cycles can overwrite part lines in place without appending to `arena` (`CINV6`).
    part_caps: Vec<Option<(u32, u32)>>,
    /// Per `PartRow` flag indicating whether the part has a >1,024-byte field or special CK15
    /// handling that requires budgeted preview formatting instead of direct arena copy.
    part_has_long_field: Vec<bool>,
    /// All live `PartRow`s in section 9.1 outline order.
    ordered_parts: Vec<PartRow>,
    /// Position of each live `PartRow` inside `ordered_parts`.
    part_positions: Vec<u32>,
    /// Last seen display name per `NetRow`, and whether it was label text (which is quoted), so
    /// renames mark attached parts dirty (`CD5`, `CTC-key-04`).
    net_names: Vec<(StrId, bool)>,
    dirty_parts: Vec<PartRow>,
    /// Update stamp per `PartRow` already listed in `dirty_parts`.
    dirty_stamps: Vec<u32>,
    /// Update stamp per `PartRow` already considered for re-ordering.
    order_stamps: Vec<u32>,
    stamp: u32,
    /// Surviving parts whose sort fields may have changed.
    edited: Vec<PartRow>,
    inserts: Vec<(PartRow, u32)>,
    splice: Splice,
    line_buf: String,
    live_bytes: usize,
    dead_bytes: usize,
}

impl OutlineCache {
    /// Builds a fresh [`OutlineCache`] for `(circuit, doc, symbols)`.
    pub fn build(circuit: &Circuit, doc: &Doc, symbols: &SymbolLibrary) -> Self {
        let mut cache = Self {
            lineage: circuit.lineage(),
            revision: circuit.revision(),
            arena: Vec::with_capacity(circuit.part_count() * 64),
            compact_buf: Vec::new(),
            part_ranges: Vec::new(),
            part_caps: Vec::new(),
            part_has_long_field: Vec::new(),
            ordered_parts: Vec::with_capacity(circuit.part_count()),
            part_positions: Vec::new(),
            net_names: Vec::new(),
            dirty_parts: Vec::new(),
            dirty_stamps: Vec::new(),
            order_stamps: Vec::new(),
            stamp: 0,
            edited: Vec::new(),
            inserts: Vec::new(),
            splice: Splice::default(),
            line_buf: String::with_capacity(256),
            live_bytes: 0,
            dead_bytes: 0,
        };
        cache.rebuild_inner(circuit, doc, symbols);
        cache
    }

    /// Returns the document lineage this cache matches.
    #[inline]
    pub const fn lineage(&self) -> DocLineage {
        self.lineage
    }

    /// Returns the document revision this cache matches.
    #[inline]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Live parts in section 9.1 outline order.
    #[inline]
    pub fn ordered_parts(&self) -> &[PartRow] {
        &self.ordered_parts
    }

    /// Returns the cached `P ...` line bytes for `part_row` if clean and present.
    #[inline]
    pub fn cached_line(&self, part_row: PartRow) -> Option<&str> {
        let (start, end) = (*self.part_ranges.get(part_row.index())?)?;
        let slice = &self.arena[start as usize..end as usize];
        std::str::from_utf8(slice).ok()
    }

    /// Returns `true` iff `part_row` contains any string > 1,024 bytes requiring `CK15` preview.
    #[inline]
    pub fn part_has_long_field(&self, part_row: PartRow) -> bool {
        self.part_has_long_field
            .get(part_row.index())
            .copied()
            .unwrap_or(false)
    }

    /// Ensures the cache matches `(circuit.lineage(), circuit.revision())`, rebuilding on mismatch
    /// so stale cache entries are never served (`CINV5`, `CD18`).
    pub fn sync(&mut self, circuit: &Circuit, doc: &Doc, symbols: &SymbolLibrary) {
        if self.lineage != circuit.lineage() || self.revision != circuit.revision() {
            self.rebuild_inner(circuit, doc, symbols);
        }
    }

    /// Incrementally updates the cache for `change` after `Circuit::update`, rebuilding on
    /// lineage mismatch or skipped revisions (`CD5`, `CD7`, `CINV2`).
    pub fn update(
        &mut self,
        circuit: &Circuit,
        doc: &Doc,
        symbols: &SymbolLibrary,
        change: &Change,
    ) {
        if self.lineage != circuit.lineage() || change.lineage != circuit.lineage() {
            self.rebuild_inner(circuit, doc, symbols);
            return;
        }
        if change.dirty.is_none()
            && change.revision == circuit.revision()
            && self.revision == circuit.revision()
        {
            return;
        }
        // Only an incremental `Circuit::update` from the cached revision lists what it changed;
        // after anything else, rows may have been reassigned.
        if change.revision != circuit.revision()
            || Some(circuit.revision()) != self.revision.checked_add(1)
            || circuit.derived_revision != Some(circuit.revision())
        {
            self.rebuild_inner(circuit, doc, symbols);
            return;
        }

        self.begin_marks(circuit);
        self.splice.clear();

        // 1. Rows freed by removed parts leave the order; a row reused by an added part is then
        //    inserted again below.
        for &row in &circuit.derived_freed_parts {
            let pr = row.index();
            if let Some((s, e)) = self.part_ranges[pr].take() {
                self.live_bytes = self.live_bytes.saturating_sub((e - s) as usize);
            }
            self.part_has_long_field[pr] = false;
            self.splice.remove(self.part_positions[pr] as usize);
            self.order_stamps[pr] = self.stamp;
        }

        // 2. Added parts.
        for &item in &change.added {
            if let ItemId::Part(pid) = item
                && let Some(row) = circuit.part_row(pid)
            {
                self.mark_part_dirty(row);
                self.order_stamps[row.index()] = self.stamp;
                self.inserts.push((row, u32::MAX));
            }
        }

        // 3. Edited / modified parts (`CD5`).
        for &pid in change.edited_parts.iter().chain(change.modified.iter()) {
            if let Some(row) = circuit.part_row(pid) {
                self.mark_part_dirty(row);
                if self.order_stamps[row.index()] != self.stamp {
                    self.order_stamps[row.index()] = self.stamp;
                    self.edited.push(row);
                }
            }
        }

        // 4. Pins whose net changed or whose net's display name changed (`CD5`, `CTC-key-04`).
        if circuit.derived_has_moved_pin {
            for &moved in &change.net_delta.moved {
                if let omnia_doc::NetMember::Pin { part, .. } = moved.member
                    && let Some(row) = circuit.part_row(part)
                {
                    self.mark_part_dirty(row);
                }
            }
        }
        for &net_row in &circuit.derived_nets {
            let name = net_name_of(circuit, net_row);
            if self.net_names[net_row.index()] != name {
                self.net_names[net_row.index()] = name;
                for &pin_row in circuit.net_pin_rows(net_row) {
                    self.mark_part_dirty(circuit.pin_part_row(pin_row));
                }
            }
        }

        // Reformat dirty parts, reusing existing arena slot capacity in place when possible.
        for idx in 0..self.dirty_parts.len() {
            let row = self.dirty_parts[idx];
            let pr = row.index();
            if let Some((s, e)) = self.part_ranges[pr].take() {
                self.live_bytes = self.live_bytes.saturating_sub((e - s) as usize);
            }
            let has_long = format_part_outline_line(circuit, doc, symbols, row, &mut self.line_buf);
            let bytes = self.line_buf.as_bytes();
            let len_u32 = u32::try_from(bytes.len()).expect("outline arena overflow");
            if let Some((cap_s, cap_e)) = self.part_caps[pr]
                && len_u32 <= cap_e - cap_s
            {
                let start_idx = cap_s as usize;
                self.arena[start_idx..start_idx + bytes.len()].copy_from_slice(bytes);
                self.part_ranges[pr] = Some((cap_s, cap_s + len_u32));
            } else {
                let start = u32::try_from(self.arena.len()).expect("outline arena overflow");
                self.arena.extend_from_slice(bytes);
                let end = u32::try_from(self.arena.len()).expect("outline arena overflow");
                self.part_ranges[pr] = Some((start, end));
                self.part_caps[pr] = Some((start, end));
            }
            self.live_bytes += bytes.len();
            self.part_has_long_field[pr] = has_long;
        }
        self.dead_bytes = self.arena.len().saturating_sub(self.live_bytes);

        self.update_order(circuit, doc, symbols);

        // Compact arena when dead space exceeds half the buffer (`CD7` idle compaction).
        if self.dead_bytes > 4096 && self.dead_bytes * 2 > self.arena.len() {
            self.compact_arena();
        }

        self.revision = circuit.revision();
    }

    fn begin_marks(&mut self, circuit: &Circuit) {
        let part_slots = circuit.part_ids.len();
        if self.part_ranges.len() < part_slots {
            self.part_ranges.resize(part_slots, None);
            self.part_caps.resize(part_slots, None);
            self.part_has_long_field.resize(part_slots, false);
            self.part_positions.resize(part_slots, 0);
            self.dirty_stamps.resize(part_slots, 0);
            self.order_stamps.resize(part_slots, 0);
        }
        let net_slots = circuit.net_ids.len();
        if self.net_names.len() < net_slots {
            self.net_names
                .resize(net_slots, (StrId::PLACEHOLDER, false));
        }
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.dirty_stamps.fill(0);
            self.order_stamps.fill(0);
            self.stamp = 1;
        }
        self.dirty_parts.clear();
        self.edited.clear();
        self.inserts.clear();
    }

    /// Splices removed, added and moved parts into section 9.1 order. An edit that leaves every
    /// edited part between its neighbours changes nothing.
    fn update_order(&mut self, circuit: &Circuit, doc: &Doc, symbols: &SymbolLibrary) {
        let cmp = |a: PartRow, b: PartRow| cmp_part_outline_order(circuit, doc, symbols, a, b);
        if !self.splice.has_removals() && self.inserts.is_empty() {
            // A column is sorted iff every adjacent pair is, and only pairs touching an edited
            // part can have changed.
            let column = &self.ordered_parts;
            let in_place = self.edited.iter().all(|&row| {
                let at = self.part_positions[row.index()] as usize;
                (at == 0 || cmp(column[at - 1], row) == Ordering::Less)
                    && column
                        .get(at + 1)
                        .is_none_or(|&next| cmp(row, next) == Ordering::Less)
            });
            if in_place {
                return;
            }
        }
        for &row in &self.edited {
            let at = self.part_positions[row.index()];
            self.splice.remove(at as usize);
            self.inserts.push((row, at));
        }
        self.splice.seal_removals();
        let len = self.ordered_parts.len();
        // Each insert's hint becomes its position.
        for (row, place) in &mut self.inserts {
            let hint = (*place != u32::MAX).then_some(*place as usize);
            let column = &self.ordered_parts;
            let at = self
                .splice
                .lower_bound(len, hint, |i| cmp(column[i], *row) == Ordering::Less);
            *place = u32::try_from(at).expect("part order overflow");
        }
        self.inserts
            .sort_unstable_by(|&(a, at_a), &(b, at_b)| at_a.cmp(&at_b).then_with(|| cmp(a, b)));
        for &(_, at) in &self.inserts {
            self.splice.insert(at as usize);
        }
        let new_len = self.splice.new_len(len);
        if new_len > len {
            let filler = self.inserts[0].0;
            self.ordered_parts.resize(new_len, filler);
        }
        let column = &mut self.ordered_parts;
        self.splice
            .apply(len, |range, left, k| rotate_column(column, range, left, k));
        for (&slot, &(row, _)) in self.splice.inserted_slots().iter().zip(&self.inserts) {
            column[slot as usize] = row;
            self.part_positions[row.index()] = slot;
        }
        column.truncate(new_len);
        for range in self.splice.moved_ranges() {
            for at in range {
                self.part_positions[column[at].index()] =
                    u32::try_from(at).expect("part order overflow");
            }
        }
    }

    fn mark_part_dirty(&mut self, row: PartRow) {
        let pr = row.index();
        if self.dirty_stamps[pr] != self.stamp {
            self.dirty_stamps[pr] = self.stamp;
            self.dirty_parts.push(row);
        }
    }

    fn compact_arena(&mut self) {
        self.part_caps.fill(None);
        self.compact_buf.clear();
        let needed = self.live_bytes;
        if self.compact_buf.capacity() < needed {
            self.compact_buf
                .reserve(needed - self.compact_buf.capacity());
        }
        for &row in &self.ordered_parts {
            let pr = row.index();
            if let Some((s, e)) = self.part_ranges[pr] {
                let start = u32::try_from(self.compact_buf.len()).expect("outline arena overflow");
                self.compact_buf
                    .extend_from_slice(&self.arena[s as usize..e as usize]);
                let end = u32::try_from(self.compact_buf.len()).expect("outline arena overflow");
                self.part_ranges[pr] = Some((start, end));
                self.part_caps[pr] = Some((start, end));
            }
        }
        std::mem::swap(&mut self.arena, &mut self.compact_buf);
        self.compact_buf.clear();
        self.dead_bytes = 0;
    }

    fn rebuild_inner(&mut self, circuit: &Circuit, doc: &Doc, symbols: &SymbolLibrary) {
        self.lineage = circuit.lineage();
        self.revision = circuit.revision();
        self.arena.clear();
        self.live_bytes = 0;
        self.dead_bytes = 0;
        self.ordered_parts.clear();
        self.ordered_parts.extend(circuit.part_rows());
        self.ordered_parts
            .sort_unstable_by(|&a, &b| cmp_part_outline_order(circuit, doc, symbols, a, b));

        let part_slots = circuit.part_ids.len();
        self.part_ranges.clear();
        self.part_ranges.resize(part_slots, None);
        self.part_caps.clear();
        self.part_caps.resize(part_slots, None);
        self.part_has_long_field.clear();
        self.part_has_long_field.resize(part_slots, false);

        self.net_names.clear();
        self.net_names
            .resize(circuit.net_ids.len(), (StrId::PLACEHOLDER, false));
        for net_row in circuit.net_rows() {
            self.net_names[net_row.index()] = net_name_of(circuit, net_row);
        }

        self.part_positions.clear();
        self.part_positions.resize(part_slots, 0);
        for (at, row) in self.ordered_parts.iter().enumerate() {
            self.part_positions[row.index()] = u32::try_from(at).expect("part order overflow");
        }
        self.dirty_stamps.clear();
        self.dirty_stamps.resize(part_slots, 0);
        self.order_stamps.clear();
        self.order_stamps.resize(part_slots, 0);

        for &row in &self.ordered_parts {
            let has_long = format_part_outline_line(circuit, doc, symbols, row, &mut self.line_buf);
            let start = u32::try_from(self.arena.len()).expect("outline arena overflow");
            self.arena.extend_from_slice(self.line_buf.as_bytes());
            let end = u32::try_from(self.arena.len()).expect("outline arena overflow");
            self.part_ranges[row.index()] = Some((start, end));
            self.part_caps[row.index()] = Some((start, end));
            self.live_bytes += (end - start) as usize;
            self.part_has_long_field[row.index()] = has_long;
        }
    }
}

/// What a part line shows of a net: its display name, and whether that is label text.
fn net_name_of(circuit: &Circuit, net_row: NetRow) -> (StrId, bool) {
    (
        circuit.net_display_name_id(net_row),
        matches!(circuit.net_key(net_row), CircuitKey::Label(_)),
    )
}

/// Section 9.1 `outline` part order:
/// designator natural order (`R2` before `R10`), then value, symbol name, position `(x, y)`,
/// then `PartId` (`CTC-order-01`, `CINV3`).
pub(crate) fn cmp_part_outline_order(
    circuit: &Circuit,
    doc: &Doc,
    symbols: &SymbolLibrary,
    a: PartRow,
    b: PartRow,
) -> Ordering {
    let des_a = circuit.part_designator(a);
    let des_b = circuit.part_designator(b);
    cmp_natural(des_a, des_b)
        .then_with(|| {
            circuit
                .part_value(a)
                .as_bytes()
                .cmp(circuit.part_value(b).as_bytes())
        })
        .then_with(|| {
            let sym_a = part_symbol_name(circuit, symbols, a);
            let sym_b = part_symbol_name(circuit, symbols, b);
            sym_a.as_bytes().cmp(sym_b.as_bytes()).then_with(|| {
                circuit
                    .part_symbol(a)
                    .raw()
                    .cmp(&circuit.part_symbol(b).raw())
            })
        })
        .then_with(|| {
            let pos_a = part_position(circuit, doc, a);
            let pos_b = part_position(circuit, doc, b);
            (pos_a.x, pos_a.y).cmp(&(pos_b.x, pos_b.y))
        })
        .then_with(|| circuit.part_id(a).0.cmp(&circuit.part_id(b).0))
}

#[inline]
pub(crate) fn part_position(circuit: &Circuit, doc: &Doc, row: PartRow) -> Pt {
    let part_id = circuit.part_id(row);
    doc.part(part_id)
        .map_or_else(|| circuit.part_bodies[row.index()].min, |p| p.at)
}

#[inline]
pub(crate) fn part_symbol_name<'a>(
    circuit: &Circuit,
    symbols: &'a SymbolLibrary,
    row: PartRow,
) -> &'a str {
    let sym = circuit.part_symbol(row);
    symbols.try_get(sym).map_or("unknown", |def| def.name)
}

/// Formats one unbudgeted `P ...` line into `out` and returns `true` if any field exceeds 1,024
/// bytes (`CK15`).
pub(crate) fn format_part_outline_line(
    circuit: &Circuit,
    _doc: &Doc,
    symbols: &SymbolLibrary,
    row: PartRow,
    out: &mut String,
) -> bool {
    out.clear();
    let des = circuit.part_designator(row);
    let sym = part_symbol_name(circuit, symbols, row);
    let val = circuit.part_value(row);
    let mut has_long =
        des.len() > STRING_TRUNCATE_THRESHOLD || val.len() > STRING_TRUNCATE_THRESHOLD;

    out.push_str("P ");
    crate::keys::push_ck9_field(out, des);
    out.push(' ');
    crate::keys::push_ck9_field(out, sym);
    out.push(' ');
    crate::keys::push_ck9_field(out, val);

    let mut pins = circuit.part_pin_rows(row);
    if let Some(first_pin) = pins.next() {
        out.push_str(" |");
        out.push(' ');
        has_long |= push_pin_net_pair(circuit, first_pin, out);
        for pin_row in pins {
            out.push(' ');
            has_long |= push_pin_net_pair(circuit, pin_row, out);
        }
    }
    has_long
}

/// Appends `<pin>:<net>` in CK9 `lines/1` form (`CK9`, `CK13`, section 9.2). Returns `true` if
/// the net name or pin number exceeds 1,024 bytes.
pub(crate) fn push_pin_net_pair(circuit: &Circuit, pin_row: PinRow, out: &mut String) -> bool {
    let mut long = false;
    match circuit.pin_line_label(pin_row) {
        Some(label) => {
            long |= label.len() > STRING_TRUNCATE_THRESHOLD;
            crate::keys::push_ck9_field(out, label);
        }
        None => {
            let _ = write!(out, "#{}", circuit.pin_index(pin_row));
        }
    }
    out.push(':');
    let net_row = circuit.pin_net_row(pin_row);
    let net_name = circuit.net_display_name(net_row);
    long |= net_name.len() > STRING_TRUNCATE_THRESHOLD;
    push_net_display_name(circuit, net_row, out);
    long
}

/// Appends a net's display name in CK9 `lines/1` form: label nets are CK9-quoted if needed, while
/// generated `N(...)` names stay bare (`CK2`, `CK9`).
#[inline]
pub(crate) fn push_net_display_name(circuit: &Circuit, net_row: NetRow, out: &mut String) {
    let name = circuit.net_display_name(net_row);
    match circuit.net_key(net_row) {
        CircuitKey::Label(_) => crate::keys::push_ck9_field(out, name),
        CircuitKey::Pin { .. } | CircuitKey::Wire(_) => out.push_str(name),
    }
}

/// Formats a net's display name for `lines/1`, applying `CK15` truncation if the net's label text
/// or anchor designator exceeds `max_channel_bytes` or 1,024 bytes (`CTC-view-05`).
pub(crate) fn format_net_name_budgeted(
    circuit: &Circuit,
    net_row: NetRow,
    max_channel_bytes: usize,
    out: &mut String,
) -> Option<TextTruncation> {
    let name = circuit.net_display_name(net_row);
    match circuit.net_key(net_row) {
        CircuitKey::Label(_) => {
            if let Some(lid) = circuit.net_display_label(net_row) {
                let (text, trunc) =
                    fit_document_string_cow(name, TextTarget::LabelText(lid), max_channel_bytes);
                write_ck9_possibly_truncated(out, &text, trunc.as_ref());
                trunc
            } else {
                crate::keys::push_ck9_field(out, name);
                None
            }
        }
        CircuitKey::Pin { part, pin } => {
            if name.len() <= STRING_TRUNCATE_THRESHOLD
                && super::text::ck9_field_json_escaped_len(name) <= max_channel_bytes
                && super::handle::json_encoded_string_len(name) <= max_channel_bytes
            {
                out.push_str(name);
                None
            } else if let Some(part_row) = circuit.part_row(*part) {
                let des = circuit.part_designator(part_row);
                let inner_budget = max_channel_bytes.saturating_sub(16);
                let (des_text, trunc) =
                    fit_document_string_cow(des, TextTarget::PartDesignator(*part), inner_budget);
                out.push_str("N(");
                write_ck9_possibly_truncated(out, &des_text, trunc.as_ref());
                if let Some(pin_row) = circuit.pin_row(*part, *pin)
                    && let Some(num) = circuit.pin_number(pin_row)
                {
                    out.push('.');
                    crate::keys::push_ck9_field(out, num);
                } else {
                    let _ = write!(out, "#{pin}");
                }
                out.push(')');
                trunc
            } else {
                out.push_str(name);
                None
            }
        }
        CircuitKey::Wire(_) => {
            out.push_str(name);
            None
        }
    }
}

/// Writes a bounded net key directly into `out` (`CK15`), reusing `out`'s existing buffer.
pub(crate) fn format_net_key_bounded_into(
    circuit: &Circuit,
    net_row: NetRow,
    max_channel_bytes: usize,
    out: &mut String,
) -> Option<TextTruncation> {
    out.clear();
    let key = circuit.net_key(net_row);
    let _ = write!(out, "{key}");
    if out.len() <= STRING_TRUNCATE_THRESHOLD
        && super::text::ck9_field_json_escaped_len(out) <= max_channel_bytes
        && super::handle::json_encoded_string_len(out) <= max_channel_bytes
    {
        return None;
    }
    if let CircuitKey::Label(text) = key
        && let Some(&label_id) = circuit.net_labels(net_row).first()
    {
        let target = TextTarget::LabelText(label_id);
        let handle = target.format_handle();
        let trunc = TextTruncation {
            handle,
            total_bytes: text.len(),
            preview_bytes: 0,
            omitted_bytes: text.len(),
        };
        out.clear();
        let _ = write!(out, "net:label:{}", label_id.0);
        return Some(trunc);
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use omnia_doc::{Command, Doc, ItemId, Orient, Params, Part, PlaceDef, Pt, Rect};
    use omnia_symbols::SymbolLibrary;

    use super::*;
    use crate::{Format, RenderBudget, ViewContext, ViewRequest, ViewSpec};

    #[test]
    fn outline_cache_compact_arena_clears_freed_part_caps_before_slot_reuse() {
        let symbols = SymbolLibrary::builtin();
        let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        let mut doc = Doc::new();
        let local_pins = vec![
            Pt {
                x: -2 * omnia_doc::GRID_NM,
                y: 0,
            },
            Pt {
                x: 2 * omnia_doc::GRID_NM,
                y: 0,
            },
        ];
        let local_bounds = Rect::new(
            Pt {
                x: -2 * omnia_doc::GRID_NM,
                y: -omnia_doc::GRID_NM,
            },
            Pt {
                x: 2 * omnia_doc::GRID_NM,
                y: omnia_doc::GRID_NM,
            },
        )
        .unwrap();

        // Place 90 parts with ~100-byte values so the outline arena grows well past 4,096 bytes.
        let long_val: Arc<str> = Arc::from("VAL_".repeat(25));
        let mut cmds = Vec::with_capacity(90);
        for i in 0..90i32 {
            cmds.push(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: Pt {
                        x: (i % 15) * 10 * omnia_doc::GRID_NM,
                        y: (i / 15) * 10 * omnia_doc::GRID_NM,
                    },
                    orient: Orient::IDENTITY,
                    designator: Arc::from(format!("R{}", i + 1)),
                    value: Arc::clone(&long_val),
                },
                local_pins: local_pins.clone(),
                local_bounds,
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            });
        }
        let c_init = doc.apply(Command::Batch(cmds)).unwrap();
        let part_ids: Vec<_> = c_init
            .added
            .into_iter()
            .map(|id| match id {
                ItemId::Part(p) => p,
                other => panic!("expected part, got {other:?}"),
            })
            .collect();

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut cache = OutlineCache::build(&circuit, &doc, &symbols);
        assert!(cache.arena.len() > 8_192);

        // Delete 75 parts (> 50% of arena + > 4,096 dead bytes) so `compact_arena()` shrinks it.
        let freed_row = circuit.part_row(part_ids[74]).unwrap();
        let arena_before_compact = cache.arena.len();
        let del_items: Vec<ItemId> = part_ids[..75].iter().copied().map(ItemId::Part).collect();
        let c_del = doc
            .apply(Command::Delete {
                items: del_items,
                with_wires: false,
            })
            .unwrap();
        circuit.update(&doc, &symbols, &c_del);
        cache.update(&circuit, &doc, &symbols, &c_del);
        assert_eq!(cache.dead_bytes, 0);
        assert!(cache.arena.len() < arena_before_compact);
        assert!(cache.part_caps[freed_row.index()].is_none());

        // Re-add a new short-value part reusing `freed_row` and ensure no stale cap corrupts arena.
        let c_readd = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: Pt {
                        x: 0,
                        y: 100 * omnia_doc::GRID_NM,
                    },
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R900"),
                    value: Arc::from("1k"),
                },
                local_pins,
                local_bounds,
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap();
        let reused_id = match c_readd.added[..] {
            [ItemId::Part(p)] => p,
            ref other => panic!("expected re-added part, got {other:?}"),
        };
        circuit.update(&doc, &symbols, &c_readd);
        cache.update(&circuit, &doc, &symbols, &c_readd);
        assert_eq!(circuit.part_row(reused_id), Some(freed_row));

        let mut fresh_cache = OutlineCache::build(&circuit, &doc, &symbols);
        for fmt in [Format::Lines, Format::Json] {
            let req = ViewRequest {
                views: vec![ViewSpec::Outline { limit: None }],
                budget: RenderBudget::Unlimited,
                format: fmt,
            };
            let mut got = Vec::new();
            let mut ctx_got =
                ViewContext::new(&circuit, &doc, &symbols).with_outline_cache(&mut cache);
            Circuit::render_with_context(&mut ctx_got, &req, &mut got).unwrap();

            let mut expected = Vec::new();
            let mut ctx_exp =
                ViewContext::new(&circuit, &doc, &symbols).with_outline_cache(&mut fresh_cache);
            Circuit::render_with_context(&mut ctx_exp, &req, &mut expected).unwrap();
            assert_eq!(
                got, expected,
                "outline mismatch for {fmt:?} after compact+reuse"
            );
        }
    }

    /// `R1` (`CK15`, `CINV7`): when a net has both a long local label (`AAA_...`, key label) and
    /// a short global label (`ZZZ`, display label), truncated key handles must point at the local
    /// key label — and conversely, when the global display label is long and the local key label
    /// is short, truncated display-name handles must point at the global display label.
    #[test]
    fn ck15_truncated_key_and_display_handles_resolve_to_their_own_labels() {
        let symbols = SymbolLibrary::builtin();
        let g = omnia_doc::GRID_NM;

        // Case 1: long local key label (LabelId(0)) + short global display label (LabelId(1)).
        let mut doc = Doc::new();
        doc.apply(Command::AddWires(vec![omnia_doc::Wire {
            a: Pt { x: 0, y: 0 },
            b: Pt { x: 4 * g, y: 0 },
        }]))
        .unwrap();
        let long_local = format!("AAA_{}", "K".repeat(1200));
        let c_local = doc
            .apply(Command::AddLabel(omnia_doc::Label {
                at: Pt { x: 0, y: 0 },
                text: Arc::from(long_local.as_str()),
            }))
            .unwrap();
        let ItemId::Label(local_id) = c_local.added[0] else {
            panic!("expected local label");
        };
        let c_global = doc
            .apply(Command::AddGlobalLabel {
                at: Pt { x: 4 * g, y: 0 },
                text: Arc::from("ZZZ"),
                shape: omnia_doc::GlobalLabelShape::Output,
                orient: Orient::IDENTITY,
            })
            .unwrap();
        let ItemId::Label(global_id) = c_global.added[0] else {
            panic!("expected global label");
        };

        let circuit = Circuit::build(&doc, &symbols);
        let nr = circuit.net_rows().next().unwrap();
        assert_eq!(circuit.net_labels(nr), &[local_id, global_id]);
        assert_eq!(circuit.net_display_label(nr), Some(global_id));
        assert_eq!(circuit.net_display_name(nr), "ZZZ");

        let mut key_out = String::new();
        let key_trunc = format_net_key_bounded_into(&circuit, nr, 256, &mut key_out)
            .expect("long key must truncate");
        assert_eq!(key_out, format!("net:label:{}", local_id.0));
        assert_eq!(key_trunc.handle, format!("label:{}:text", local_id.0));
        assert_eq!(key_trunc.total_bytes, long_local.len());

        let req = ViewRequest {
            views: vec![ViewSpec::Net {
                name: "ZZZ".to_owned(),
            }],
            budget: RenderBudget::Bytes(4096),
            format: Format::Json,
        };
        let mut rendered = Vec::new();
        let mut ctx = ViewContext::new(&circuit, &doc, &symbols);
        Circuit::render_with_context(&mut ctx, &req, &mut rendered).unwrap();
        let json = String::from_utf8(rendered).unwrap();
        assert!(
            json.contains(&format!("\"key\":\"net:label:{}\"", local_id.0)),
            "expected key to reference local key label, got {json}"
        );
        assert!(
            json.contains(&format!("\"handle\":\"label:{}:text\"", local_id.0)),
            "expected truncation handle to reference local key label, got {json}"
        );

        // Case 2: short local key label (LabelId(0)) + long global display label (LabelId(1)).
        let mut doc2 = Doc::new();
        doc2.apply(Command::AddWires(vec![omnia_doc::Wire {
            a: Pt { x: 0, y: 0 },
            b: Pt { x: 4 * g, y: 0 },
        }]))
        .unwrap();
        let c_local2 = doc2
            .apply(Command::AddLabel(omnia_doc::Label {
                at: Pt { x: 0, y: 0 },
                text: Arc::from("AAA"),
            }))
            .unwrap();
        let ItemId::Label(local_id2) = c_local2.added[0] else {
            panic!("expected local label");
        };
        let long_global = format!("ZZZ_{}", "G".repeat(1200));
        let c_global2 = doc2
            .apply(Command::AddGlobalLabel {
                at: Pt { x: 4 * g, y: 0 },
                text: Arc::from(long_global.as_str()),
                shape: omnia_doc::GlobalLabelShape::Input,
                orient: Orient::IDENTITY,
            })
            .unwrap();
        let ItemId::Label(global_id2) = c_global2.added[0] else {
            panic!("expected global label");
        };

        let circuit2 = Circuit::build(&doc2, &symbols);
        let nr2 = circuit2.net_rows().next().unwrap();
        assert_eq!(circuit2.net_labels(nr2), &[local_id2, global_id2]);
        assert_eq!(circuit2.net_display_label(nr2), Some(global_id2));

        let mut name_out = String::new();
        let name_trunc = format_net_name_budgeted(&circuit2, nr2, 256, &mut name_out)
            .expect("long global display name must truncate");
        assert_eq!(name_trunc.handle, format!("label:{}:text", global_id2.0));
        assert_eq!(name_trunc.total_bytes, long_global.len());
    }
}
