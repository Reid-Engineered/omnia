//! Derived circuit graph: dense SoA rows, CSR net membership, keys, names, roles and ground
//! evidence (CD1, CD7, CK1–CK4, CK6–CK7, CD18, section 11.2).

use std::{cmp::Ordering, fmt::Write as _, ops::Range, sync::Arc};

use omnia_doc::{
    Doc, DocLineage, LabelId, NetId, ParamValue, PartId, PinRole as DocPinRole, Pt, Rect, SymbolId,
    WireId,
};
use omnia_symbols::SymbolLibrary;
use smallvec::SmallVec;

/// Per-symbol class from `omnia-symbols`, kept separate from [`PinRole`] (CK3, XD5, sim S1.1).
pub use omnia_symbols::SymbolClass;

use crate::{
    findings::Tier0State,
    intern::{IndexTable, Interner, LookupMap, StrId},
    keys::{
        CircuitKey, LabelSortKey, PinSortKey, WireSortKey, cmp_natural, cmp_pin_number,
        format_pin_net_name, format_wire_net_name, is_ground_name_hint, pack_natural_key,
    },
    splice::Splice,
};

/// CK7: a signal net with strictly more than 32 pins is a hub.
pub const HUB_PIN_THRESHOLD: usize = 32;

/// Dense row index into [`Circuit`]'s part columns (CD7, section 11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PartRow(pub(crate) u32);

impl PartRow {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    #[inline]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Dense row index into [`Circuit`]'s pin columns (CD7, section 11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PinRow(pub(crate) u32);

impl PinRow {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    #[inline]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Dense row index into [`Circuit`]'s net columns, assigned in CD18 net order (CD7, CD18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NetRow(pub(crate) u32);

impl NetRow {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    #[inline]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Reference to a net row paired with the revision at which it was resolved (section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NetRef {
    pub(crate) row: NetRow,
    pub(crate) revision: u64,
}

impl NetRef {
    #[inline]
    pub const fn row(self) -> NetRow {
        self.row
    }

    #[inline]
    pub const fn revision(self) -> u64 {
        self.revision
    }
}

/// Per-pin electrical role (CK3, PD5). Reads embedded definitions when present, falling back to
/// [`PinRole::Unspecified`] for unmodelled definitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PinRole {
    Passive,
    Input,
    Output,
    Bidir,
    Power,
    Ground,
    NoConnect,
    Unspecified,
}

impl PinRole {
    /// Maps an embedded part-definition pin role (`PD5`) to [`PinRole`] (`CK3`).
    #[inline]
    pub(crate) const fn from_doc(role: DocPinRole) -> Self {
        match role {
            DocPinRole::Passive => Self::Passive,
            DocPinRole::Input => Self::Input,
            DocPinRole::Output => Self::Output,
            DocPinRole::Bidir => Self::Bidir,
            DocPinRole::Power => Self::Power,
            DocPinRole::Ground => Self::Ground,
            DocPinRole::NoConnect => Self::NoConnect,
        }
    }
}

/// Logical net kind (CK4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetKind {
    Signal,
    Power,
    Ground,
}

/// Evidence tier for derived facts (CK6). No numeric confidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EvidenceTier {
    Declared,
    Exact,
    Derived,
    Heuristic,
    Suggested,
}

/// Declared ground-reference evidence item on a net (CK4, XD4, section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroundEvidence {
    GroundSymbol(PartId),
    ZeroLabel(LabelId),
}

/// Compact bitflags stored per net row (CK4, CK7, section 11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct NetFlags(u8);

impl NetFlags {
    pub const EMPTY: Self = Self(0);
    const GROUND_REFERENCE: u8 = 1 << 0;
    const HUB: u8 = 1 << 1;
    const SINGLE_NC_WIRED: u8 = 1 << 2;

    #[inline]
    pub const fn new(is_ground_reference: bool, is_hub: bool) -> Self {
        let mut bits = 0u8;
        if is_ground_reference {
            bits |= Self::GROUND_REFERENCE;
        }
        if is_hub {
            bits |= Self::HUB;
        }
        Self(bits)
    }

    #[inline]
    pub(crate) const fn with_single_nc_wired(self, wired: bool) -> Self {
        if wired {
            Self(self.0 | Self::SINGLE_NC_WIRED)
        } else {
            Self(self.0 & !Self::SINGLE_NC_WIRED)
        }
    }

    #[inline]
    pub(crate) const fn is_single_nc_wired(self) -> bool {
        (self.0 & Self::SINGLE_NC_WIRED) != 0
    }

    /// `true` iff the net carries declared ground evidence (CK4).
    #[inline]
    pub const fn is_ground_reference(self) -> bool {
        (self.0 & Self::GROUND_REFERENCE) != 0
    }

    /// `true` iff the net is a hub under CK7 (`power`, `ground`, or strictly more than 32 pins).
    #[inline]
    pub const fn is_hub(self) -> bool {
        (self.0 & Self::HUB) != 0
    }
}

/// Contiguous slice range inside a flat CSR array (CD7). `cap` reserves room for C1.3's
/// in-place growth and free-list management.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CsrRange {
    pub(crate) start: u32,
    pub(crate) len: u32,
    pub(crate) cap: u32,
}

impl CsrRange {
    #[inline]
    pub(crate) const fn packed(start: u32, len: u32) -> Self {
        Self {
            start,
            len,
            cap: len,
        }
    }

    #[inline]
    pub(crate) const fn as_usize_range(self) -> Range<usize> {
        let start = self.start as usize;
        start..(start + self.len as usize)
    }
}

pub(crate) const ROW_NONE: u32 = u32::MAX;

/// Free-list of reusable [`CsrRange`] slots for in-place CSR and pin-arena allocation (`CD7`,
/// `C1.3`), kept in `start` order so that a freed span finds its neighbours by binary search.
#[derive(Debug, Clone, Default)]
pub(crate) struct FreeRanges {
    ranges: Vec<CsrRange>,
}

impl FreeRanges {
    #[inline]
    pub(crate) fn with_capacity(cap: usize) -> Self {
        Self {
            ranges: Vec::with_capacity(cap),
        }
    }

    pub(crate) fn push(&mut self, mut range: CsrRange) {
        if range.cap == 0 {
            return;
        }
        range.len = 0;
        // Coalesce contiguous freed spans so repeated incremental moves/wire splits cannot
        // monotonically fragment the free list across warm update cycles (`CB9`, `CINV6`).
        let at = self.ranges.partition_point(|r| r.start < range.start);
        let joins_next = self
            .ranges
            .get(at)
            .is_some_and(|next| range.start + range.cap == next.start);
        if let Some(prev) = at.checked_sub(1).map(|i| &mut self.ranges[i])
            && prev.start + prev.cap == range.start
        {
            prev.cap += range.cap;
            if joins_next {
                let next = self.ranges.remove(at);
                self.ranges[at - 1].cap += next.cap;
            }
        } else if joins_next {
            let next = &mut self.ranges[at];
            next.start = range.start;
            next.cap += range.cap;
        } else {
            self.ranges.insert(at, range);
        }
    }

    /// Pops the tightest-fitting free range with `cap >= needed`, splitting any remaining tail
    /// back into the free list.
    pub(crate) fn pop_fit(&mut self, needed: u32) -> Option<CsrRange> {
        if needed == 0 {
            return Some(CsrRange::packed(0, 0));
        }
        let mut best_idx = None;
        let mut best_cap = u32::MAX;
        for (i, r) in self.ranges.iter().enumerate() {
            if r.cap >= needed && r.cap < best_cap {
                best_idx = Some(i);
                best_cap = r.cap;
                if best_cap == needed {
                    break;
                }
            }
        }
        let idx = best_idx?;
        let chosen = self.ranges[idx];
        if chosen.cap > needed {
            self.ranges[idx] = CsrRange {
                start: chosen.start + needed,
                len: 0,
                cap: chosen.cap - needed,
            };
        } else {
            self.ranges.remove(idx);
        }
        Some(CsrRange::packed(chosen.start, needed))
    }
}

/// Dense `NetId` -> [`NetRow`] map. Document net ids are small reused arena ids, so a direct
/// column costs four bytes per id (`CD7`, `CB10`).
#[derive(Debug, Clone, Default)]
pub(crate) struct NetIdMap {
    rows: Vec<u32>,
}

impl NetIdMap {
    fn with_len(len: usize) -> Self {
        Self {
            rows: vec![ROW_NONE; len],
        }
    }

    #[inline]
    pub(crate) fn get(&self, id: NetId) -> Option<NetRow> {
        let raw = *self.rows.get(id.0 as usize)?;
        (raw != ROW_NONE).then_some(NetRow(raw))
    }

    pub(crate) fn insert(&mut self, id: NetId, row: NetRow) -> Option<NetRow> {
        let idx = id.0 as usize;
        if idx >= self.rows.len() {
            self.rows.resize(idx + 1, ROW_NONE);
        }
        let old = std::mem::replace(&mut self.rows[idx], row.0);
        (old != ROW_NONE).then_some(NetRow(old))
    }

    pub(crate) fn remove(&mut self, id: NetId) -> Option<NetRow> {
        let slot = self.rows.get_mut(id.0 as usize)?;
        let old = std::mem::replace(slot, ROW_NONE);
        (old != ROW_NONE).then_some(NetRow(old))
    }
}

/// [`CircuitKey`] -> [`NetRow`] index whose keys live in the `net_keys` column (`CB3`, `CB10`).
///
/// A row's key must be removed here before its column entry is overwritten.
#[derive(Debug, Clone, Default)]
pub(crate) struct KeyIndex {
    table: IndexTable,
}

impl KeyIndex {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            table: IndexTable::with_capacity(capacity),
        }
    }

    #[inline]
    pub(crate) fn get(&self, key: &CircuitKey, keys: &[CircuitKey]) -> Option<NetRow> {
        self.table
            .find(IndexTable::hash_of(key), |r| &keys[r as usize] == key)
            .map(NetRow)
    }

    /// Maps `keys[row]` to `row`, replacing any other row currently holding the same key.
    pub(crate) fn insert(&mut self, row: NetRow, keys: &[CircuitKey]) {
        let key = &keys[row.index()];
        self.table.upsert(
            IndexTable::hash_of(key),
            |r| &keys[r as usize] == key,
            row.0,
        );
    }

    /// Maps `keys[row]` to `row` when the caller guarantees `keys[row]` is not already indexed.
    #[inline]
    fn insert_unique(&mut self, row: NetRow, keys: &[CircuitKey]) {
        let key = &keys[row.index()];
        self.table.insert_new(IndexTable::hash_of(key), row.0);
    }

    /// Removes the mapping for `keys[row]` if it still points at `row`.
    pub(crate) fn remove(&mut self, row: NetRow, keys: &[CircuitKey]) {
        self.table
            .remove(IndexTable::hash_of(&keys[row.index()]), |r| r == row.0);
    }
}

#[derive(Debug, Clone, Copy)]
struct NameSlot {
    single: NetRow,
    multi: u32,
}

const EMPTY_NAME_SLOT: NameSlot = NameSlot {
    single: NetRow(ROW_NONE),
    multi: ROW_NONE,
};

/// Name -> nets reverse index, a column over dense [`StrId`]s (`CK13`, `CB10`). Almost every name
/// has one net, stored inline; a name that ever has two keeps a retained overflow list.
#[derive(Debug, Clone, Default)]
pub(crate) struct NameIndex {
    slots: Vec<NameSlot>,
    overflow: Vec<Vec<NetRow>>,
}

impl NameIndex {
    fn with_len(len: usize) -> Self {
        Self {
            slots: vec![EMPTY_NAME_SLOT; len],
            overflow: Vec::new(),
        }
    }

    #[inline]
    pub(crate) fn get(&self, id: StrId) -> &[NetRow] {
        match self.slots.get(id.raw() as usize) {
            Some(slot) if slot.multi != ROW_NONE => &self.overflow[slot.multi as usize],
            Some(slot) if slot.single.0 != ROW_NONE => std::slice::from_ref(&slot.single),
            _ => &[],
        }
    }

    pub(crate) fn push(&mut self, id: StrId, row: NetRow) {
        let idx = id.raw() as usize;
        if idx >= self.slots.len() {
            self.slots.resize(idx + 1, EMPTY_NAME_SLOT);
        }
        let slot = &mut self.slots[idx];
        if slot.multi != ROW_NONE {
            self.overflow[slot.multi as usize].push(row);
        } else if slot.single.0 == ROW_NONE {
            slot.single = row;
        } else {
            slot.multi = u32::try_from(self.overflow.len()).expect("name index overflow");
            self.overflow.push(vec![slot.single, row]);
            slot.single = NetRow(ROW_NONE);
        }
    }

    /// Appends `row` unless it is already the last entry. Callers visit rows in ascending order.
    #[inline]
    fn push_unique(&mut self, id: StrId, row: NetRow) {
        let idx = id.raw() as usize;
        if idx >= self.slots.len() {
            self.slots.resize(idx + 1, EMPTY_NAME_SLOT);
        }
        let slot = &mut self.slots[idx];
        if slot.multi != ROW_NONE {
            let list = &mut self.overflow[slot.multi as usize];
            if list.last() != Some(&row) {
                list.push(row);
            }
        } else if slot.single.0 == ROW_NONE {
            slot.single = row;
        } else if slot.single != row {
            slot.multi = u32::try_from(self.overflow.len()).expect("name index overflow");
            self.overflow.push(vec![slot.single, row]);
            slot.single = NetRow(ROW_NONE);
        }
    }

    pub(crate) fn remove(&mut self, id: StrId, row: NetRow) {
        let Some(slot) = self.slots.get_mut(id.raw() as usize) else {
            return;
        };
        if slot.multi != ROW_NONE {
            let list = &mut self.overflow[slot.multi as usize];
            if let Some(pos) = list.iter().position(|&r| r == row) {
                list.remove(pos);
            }
        } else if slot.single == row {
            slot.single = NetRow(ROW_NONE);
        }
    }

    /// The overflow list for `id` when it holds more than one net and so has an order to keep.
    pub(crate) fn shared_mut(&mut self, id: StrId) -> Option<&mut [NetRow]> {
        let slot = self.slots.get(id.raw() as usize)?;
        let list = self.overflow.get_mut(slot.multi as usize)?;
        (list.len() > 1).then_some(list.as_mut_slice())
    }
}

/// Reusable scratch buffers for allocation-free warm [`Circuit::update`] (`CB9`, `C1.3`).
#[derive(Debug, Default)]
pub(crate) struct UpdateScratch {
    pub(crate) mark_gen: u32,
    pub(crate) net_mark_gen: Vec<u32>,
    /// Nets whose pins or labels joined, left or changed.
    pub(crate) net_stale: Vec<u32>,
    pub(crate) net_created: Vec<u32>,
    /// Re-derived nets whose record or CD18 place changed.
    pub(crate) net_displaced: Vec<u32>,
    pub(crate) refresh_nets: Vec<NetRow>,
    pub(crate) pin_incoming_gen: Vec<u32>,
    pub(crate) label_incoming_gen: Vec<u32>,
    pub(crate) touched_nets: Vec<NetRow>,
    /// Staged edit of the CD18 net order.
    pub(crate) order: Splice,
    /// Nets to insert into the order, each with a position hint or `ROW_NONE`.
    pub(crate) order_insert: Vec<(NetRow, u32)>,
    /// Order position vacated by the net each pin row anchored, stamped per update.
    pub(crate) order_pin_hint: Vec<(u32, u32)>,
    /// Nets whose names or order may have changed within a shared name bucket.
    pub(crate) renamed: Vec<NetRow>,
    pub(crate) renamed_names: Vec<StrId>,
    /// Nets that kept their anchor pin and may still be in CD18 place.
    pub(crate) order_check_in_place: Vec<NetRow>,
    /// Stamped per `NetRow` when `unorder_net` removes it from `net_rows_ordered`.
    pub(crate) net_reordered_gen: Vec<u32>,
    /// Stamped per `PartRow` when `apply_surviving_edits` changes its `designator`.
    pub(crate) part_des_changed_gen: Vec<u32>,
    /// Previous island anchor (and sort key) of each net that wires moved from, by destination net.
    pub(crate) wire_sources: Vec<(NetId, Option<(WireId, WireSortKey)>)>,
    /// Added or edited wires by net.
    pub(crate) wire_candidates: Vec<(NetRow, WireId)>,
    pub(crate) fresh_wires: Vec<WireId>,
    pub(crate) survivors: Vec<PinRow>,
    pub(crate) label_survivors: Vec<LabelId>,
    pub(crate) moved_resolved: Vec<(omnia_doc::NetMember, NetRow, NetId)>,
    pub(crate) renumbered_resolved: Vec<(NetRow, NetId)>,
    pub(crate) incoming_pins: Vec<(NetRow, PinRow)>,
    pub(crate) incoming_labels: Vec<(NetRow, LabelId)>,
    pub(crate) pins: Vec<PinRow>,
    pub(crate) pin_refs: Vec<(PartId, u32)>,
    pub(crate) labels: Vec<LabelId>,
    pub(crate) candidates: Vec<StrId>,
    pub(crate) old_candidates: Vec<StrId>,
    pub(crate) ground: Vec<GroundEvidence>,
    pub(crate) wires: Vec<WireId>,
    pub(crate) seen_ground_parts: SmallVec<[PartId; 4]>,
    pub(crate) name_buf: String,
}

impl UpdateScratch {
    pub(crate) fn pre_sized() -> Self {
        Self {
            touched_nets: Vec::with_capacity(32),
            order_insert: Vec::with_capacity(16),
            renamed: Vec::with_capacity(32),
            order_check_in_place: Vec::with_capacity(32),
            wire_sources: Vec::with_capacity(16),
            wire_candidates: Vec::with_capacity(16),
            fresh_wires: Vec::with_capacity(16),
            survivors: Vec::with_capacity(32),
            label_survivors: Vec::with_capacity(16),
            moved_resolved: Vec::with_capacity(32),
            renumbered_resolved: Vec::with_capacity(16),
            incoming_pins: Vec::with_capacity(32),
            incoming_labels: Vec::with_capacity(16),
            pins: Vec::with_capacity(32),
            pin_refs: Vec::with_capacity(32),
            labels: Vec::with_capacity(16),
            candidates: Vec::with_capacity(8),
            old_candidates: Vec::with_capacity(8),
            ground: Vec::with_capacity(8),
            wires: Vec::with_capacity(16),
            name_buf: String::with_capacity(64),
            ..Self::default()
        }
    }
}

impl Clone for UpdateScratch {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Derived, read-only circuit model for one [`Doc`] revision (CD1, CD7, section 11.2).
#[derive(Debug, Clone)]
pub struct Circuit {
    pub(crate) lineage: DocLineage,
    /// Actual lineage of the `Doc` whose content produced this circuit state (`CD18`, `C5.1`).
    /// Equals `lineage` after `build` and `update`; after `update_preview` on a fork, `lineage`
    /// keeps the pre-edit base lineage for `CD14` delta identity while `source_lineage` tracks
    /// the fork's lineage so snapshots never treat a preview circuit as fresh for the live doc.
    pub(crate) source_lineage: DocLineage,
    pub(crate) revision: u64,
    pub(crate) interner: Interner,

    // ---- Part columns (SoA) ----
    pub(crate) part_id_to_row: Vec<u32>,
    pub(crate) part_rows_ordered: Vec<PartRow>,
    pub(crate) part_free: Vec<PartRow>,
    pub(crate) part_ids: Vec<PartId>,
    pub(crate) part_designators: Vec<StrId>,
    pub(crate) part_values: Vec<StrId>,
    pub(crate) part_symbols: Vec<SymbolId>,
    pub(crate) part_symbol_classes: Vec<SymbolClass>,
    pub(crate) part_pin_ranges: Vec<CsrRange>,
    pub(crate) part_bodies: Vec<Rect>,

    // ---- Pin columns (SoA, contiguous per part in stored pin index order) ----
    pub(crate) live_pin_count: usize,
    pub(crate) pin_free: FreeRanges,
    pub(crate) pin_part_rows: Vec<PartRow>,
    pub(crate) pin_indices: Vec<u32>,
    pub(crate) pin_numbers: Vec<Option<StrId>>,
    pub(crate) pin_names: Vec<Option<StrId>>,
    pub(crate) pin_roles: Vec<PinRole>,
    pub(crate) pin_nets: Vec<NetRow>,
    pub(crate) pin_positions: Vec<Pt>,

    // ---- Label reverse lookup ----
    pub(crate) label_id_to_net: Vec<u32>,

    // ---- Net columns (SoA, CD18 order tracked in `net_rows_ordered`) ----
    pub(crate) net_id_to_row: NetIdMap,
    pub(crate) net_rows_ordered: Vec<NetRow>,
    /// Position of each live row inside `net_rows_ordered`.
    pub(crate) net_order_pos: Vec<u32>,
    pub(crate) net_live: Vec<bool>,
    pub(crate) net_free: Vec<NetRow>,
    pub(crate) net_ids: Vec<NetId>,
    pub(crate) net_keys: Vec<CircuitKey>,
    pub(crate) net_display_names: Vec<StrId>,
    /// Winning label for CK2 display name (first global label in CD18 order, else first local
    /// label), distinct from `net_labels(row)[0]` which always holds the CK1/CD3 key label.
    pub(crate) net_display_labels: Vec<Option<LabelId>>,
    pub(crate) net_kinds: Vec<NetKind>,
    pub(crate) net_kind_evidence: Vec<EvidenceTier>,
    pub(crate) net_flags: Vec<NetFlags>,
    pub(crate) net_changed_at: Vec<u64>,

    // ---- CSR membership & metadata arrays ----
    pub(crate) net_pin_ranges: Vec<CsrRange>,
    pub(crate) csr_pin_rows: Vec<PinRow>,
    pub(crate) csr_pin_refs: Vec<(PartId, u32)>,
    pub(crate) csr_pin_free: FreeRanges,

    pub(crate) net_label_ranges: Vec<CsrRange>,
    pub(crate) csr_labels: Vec<LabelId>,
    pub(crate) csr_label_free: FreeRanges,

    pub(crate) net_candidate_ranges: Vec<CsrRange>,
    pub(crate) csr_candidates: Vec<StrId>,
    pub(crate) csr_candidate_free: FreeRanges,

    pub(crate) net_ground_ranges: Vec<CsrRange>,
    pub(crate) csr_ground: Vec<GroundEvidence>,
    pub(crate) csr_ground_free: FreeRanges,

    // ---- Point-query indexes (non-iterable: CINV10) ----
    pub(crate) key_to_net: KeyIndex,
    pub(crate) name_to_nets: NameIndex,
    /// Cached `(anchor_wire, WireSortKey)` for bare wire islands only (`NetRow.0 -> ...`).
    pub(crate) island_anchors: LookupMap<u32, (WireId, WireSortKey)>,

    // ---- Nets re-derived by the latest incremental update, for dependent caches (CD5) ----
    pub(crate) derived_nets: Vec<NetRow>,
    /// Part rows the latest incremental update freed (some may have been reused since).
    pub(crate) derived_freed_parts: Vec<PartRow>,
    /// Whether the latest incremental update saw any moved `Pin` in `net_delta.moved`.
    pub(crate) derived_has_moved_pin: bool,
    /// Whether the latest incremental update saw any moved `Pin` or `Label` in `net_delta.moved`.
    pub(crate) derived_has_moved_pin_or_label: bool,
    /// Revision the `derived_*` lists describe; `None` after a full build.
    pub(crate) derived_revision: Option<u64>,

    // ---- Reusable incremental-update scratch (CB9) ----
    pub(crate) scratch: UpdateScratch,

    // ---- Tier 0 findings store and incremental tracking (CD11, C1.6) ----
    pub(crate) tier0: Tier0State,

    /// Process-unique id of the `Circuit::build` this state descends from (its build lineage):
    /// every build, including a rebuild inside `update`, takes a new one; incremental updates,
    /// `update_preview` and clones keep it. It is not a row-layout identity on its own: two
    /// clones, or a preview-derived circuit and its committed sibling, share it while their rows
    /// diverge. Together with lineage and revision it identifies the row layout only for a
    /// circuit that has taken `Circuit::update` transitions of one document. Dependent caches
    /// keyed by row (recognition, C4.1) use it to detect a rebuild, and must not be paired with a
    /// preview-derived or diverged clone.
    pub(crate) build_id: u64,
}

/// Source of [`Circuit::build_id`] values.
static NEXT_BUILD_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Debug, Clone)]
enum SymPinOrder {
    Identity,
    Perm(SmallVec<[u8; 8]>),
    NeedsSort,
}

/// Per-net facts gathered while discovering nets during [`Circuit::build`].
#[derive(Default)]
struct TempNets {
    /// `NetId` -> temporary index.
    of_doc_id: NetIdMap,
    doc_ids: Vec<NetId>,
    pin_count: Vec<u32>,
    label_count: Vec<u32>,
}

impl TempNets {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            of_doc_id: NetIdMap::with_len(capacity.saturating_add(16)),
            doc_ids: Vec::with_capacity(capacity),
            pin_count: Vec::with_capacity(capacity),
            label_count: Vec::with_capacity(capacity),
        }
    }

    #[inline]
    fn get_or_add(&mut self, id: NetId) -> usize {
        if let Some(row) = self.of_doc_id.get(id) {
            return row.index();
        }
        let temp = self.doc_ids.len();
        self.of_doc_id
            .insert(id, NetRow(u32::try_from(temp).expect("net overflow")));
        self.doc_ids.push(id);
        self.pin_count.push(0);
        self.label_count.push(0);
        temp
    }

    #[inline]
    fn add_island(&mut self, id: NetId) -> usize {
        let temp = self.doc_ids.len();
        self.of_doc_id
            .insert(id, NetRow(u32::try_from(temp).expect("net overflow")));
        self.doc_ids.push(id);
        self.pin_count.push(0);
        self.label_count.push(0);
        temp
    }
}

impl Circuit {
    /// Derives a complete [`Circuit`] graph from `doc` and `symbols` through `Doc`'s public
    /// read-only API (CD1, CD7, CK1–CK4, CD18).
    ///
    /// Pins and labels are each put into CD18 order once for the whole sheet and then dealt into
    /// their nets, which orders every net's members and the nets themselves without further
    /// comparisons (`CB2`).
    pub fn build(doc: &Doc, symbols: &SymbolLibrary) -> Self {
        let lineage = doc.lineage();
        let revision = doc.revision();
        let estimated_nets = doc.net_count();
        let part_total = doc.parts().size_hint().1.unwrap_or(0);

        let est_strings = estimated_nets
            .saturating_add(part_total.saturating_mul(2))
            .saturating_add(32);
        let mut interner = Interner::with_capacity(est_strings, est_strings.saturating_mul(10));

        let mut part_id_to_row: Vec<u32> = Vec::with_capacity(part_total);
        let mut part_ids: Vec<PartId> = Vec::with_capacity(part_total);
        let mut part_designators: Vec<StrId> = Vec::with_capacity(part_total);
        let mut part_values: Vec<StrId> = Vec::with_capacity(part_total);
        let mut part_symbols: Vec<SymbolId> = Vec::with_capacity(part_total);
        let mut part_symbol_classes: Vec<SymbolClass> = Vec::with_capacity(part_total);
        let mut part_pin_ranges: Vec<CsrRange> = Vec::with_capacity(part_total);
        let mut part_bodies: Vec<Rect> = Vec::with_capacity(part_total);
        // Tiny pointer cache for shared `Arc<str>` part values (e.g. template values on large
        // sheets) to avoid redundant `Interner::intern` hashing.
        let mut val_ptr_cache: [(usize, StrId); 16] = [(0, StrId::PLACEHOLDER); 16];

        let est_pins = part_total.saturating_mul(5) / 2 + if part_total > 0 { 256 } else { 0 };
        let mut pin_part_rows: Vec<PartRow> = Vec::with_capacity(est_pins);
        let mut pin_indices: Vec<u32> = Vec::with_capacity(est_pins);
        let mut pin_numbers: Vec<Option<StrId>> = Vec::with_capacity(est_pins);
        let mut pin_names: Vec<Option<StrId>> = Vec::with_capacity(est_pins);
        let mut pin_roles: Vec<PinRole> = Vec::with_capacity(est_pins);
        let mut pin_positions: Vec<Pt> = Vec::with_capacity(est_pins);

        // Cache interned pin-number/name/role tuples per `PartDefId` (embedded definitions, PD5/XD5)
        // and fallback pin numbers per `SymbolId` (unmodelled definitions), together with the CD18
        // pin order within a single-part run when pin numbers are strictly ordered.
        struct CachedDefPins {
            numbers: SmallVec<[Option<StrId>; 8]>,
            names: SmallVec<[Option<StrId>; 8]>,
            roles: SmallVec<[PinRole; 8]>,
            order: SymPinOrder,
        }
        let mut def_pin_map: LookupMap<omnia_doc::PartDefId, u32> = LookupMap::default();
        let mut cached_def_pins: Vec<CachedDefPins> = Vec::new();
        let mut part_def_pin_idx: Vec<u32> = Vec::with_capacity(part_total);
        let mut sym_pin_num_cache: Vec<Option<(SmallVec<[StrId; 8]>, SymPinOrder)>> =
            vec![None; symbols.len()];
        let mut temp_val_buf = String::with_capacity(32);

        // Temporary net numbering in discovery order.
        let mut nets = TempNets::with_capacity(estimated_nets);
        let mut pin_temp: Vec<u32> = Vec::with_capacity(est_pins);

        // 1. Collect parts and their pins in one pass (Doc::parts yields ascending PartId order).
        for (part_id, part) in doc.parts() {
            let row = part_ids.len();
            let part_row = PartRow(u32::try_from(row).expect("part row overflow"));
            let id_idx = part_id.0 as usize;
            if id_idx >= part_id_to_row.len() {
                part_id_to_row.resize(id_idx + 1, ROW_NONE);
            }
            part_id_to_row[id_idx] = part_row.0;

            let des_id = interner.intern(&part.designator);
            let (val_str, val_ptr_opt) =
                resolve_effective_part_value_str(doc, part_id, part, &mut temp_val_buf);
            let val_id = if let Some(val_ptr) = val_ptr_opt {
                let cache_slot = (val_ptr >> 4) & 15;
                if val_ptr_cache[cache_slot].0 == val_ptr {
                    val_ptr_cache[cache_slot].1
                } else {
                    let id = interner.intern(val_str);
                    val_ptr_cache[cache_slot] = (val_ptr, id);
                    id
                }
            } else {
                interner.intern(val_str)
            };
            let symbol = part.symbol;
            let sym_class = classify_symbol(symbols, symbol);
            let body = doc.part_body(part_id).unwrap_or(Rect {
                min: part.at,
                max: part.at,
            });
            let pins = doc.pins(part_id).unwrap_or(&[]);
            let pin_start = u32::try_from(pin_part_rows.len()).expect("pin count overflow");

            part_ids.push(part_id);
            part_designators.push(des_id);
            part_values.push(val_id);
            part_symbols.push(symbol);
            part_symbol_classes.push(sym_class);
            part_pin_ranges.push(CsrRange::packed(
                pin_start,
                u32::try_from(pins.len()).expect("part pin count overflow"),
            ));
            part_bodies.push(body);

            let def_id_opt = doc.part_def_id(part_id);
            let def_cache_idx = if let Some(def_id) = def_id_opt
                && let Some(def) = doc.part_def(def_id)
                && !def.pins.is_empty()
            {
                if let Some(&idx) = def_pin_map.get(&def_id) {
                    idx
                } else {
                    let mut numbers: SmallVec<[Option<StrId>; 8]> =
                        SmallVec::with_capacity(def.pins.len());
                    let mut names: SmallVec<[Option<StrId>; 8]> =
                        SmallVec::with_capacity(def.pins.len());
                    let mut roles: SmallVec<[PinRole; 8]> = SmallVec::with_capacity(def.pins.len());
                    for p in &def.pins {
                        numbers.push((!p.number.is_empty()).then(|| interner.intern(&p.number)));
                        names.push((!p.name.is_empty()).then(|| interner.intern(&p.name)));
                        roles.push(PinRole::from_doc(p.role));
                    }
                    let order = compute_pin_order(def.pins.len(), |i| &def.pins[i].number);
                    let idx = u32::try_from(cached_def_pins.len()).expect("def cache overflow");
                    cached_def_pins.push(CachedDefPins {
                        numbers,
                        names,
                        roles,
                        order,
                    });
                    def_pin_map.insert(def_id, idx);
                    idx
                }
            } else {
                ROW_NONE
            };
            part_def_pin_idx.push(def_cache_idx);

            let cached_sym_nums: Option<&[StrId]> = if def_cache_idx == ROW_NONE
                && symbol.index() < symbols.len()
            {
                let slot = &mut sym_pin_num_cache[symbol.index()];
                if slot.is_none() {
                    let sym_def = symbols.get(symbol);
                    let mut ids: SmallVec<[StrId; 8]> = SmallVec::with_capacity(sym_def.pins.len());
                    for p in sym_def.pins {
                        ids.push(interner.intern(p.number));
                    }
                    let pin_order =
                        compute_pin_order(sym_def.pins.len(), |i| sym_def.pins[i].number);
                    *slot = Some((ids, pin_order));
                }
                slot.as_ref().map(|(ids, _)| ids.as_slice())
            } else {
                None
            };

            let def_entry =
                (def_cache_idx != ROW_NONE).then(|| &cached_def_pins[def_cache_idx as usize]);
            for (idx, &at) in pins.iter().enumerate() {
                let (pin_num_id, pin_name_id, pin_role) = if let Some(entry) = def_entry {
                    (
                        entry.numbers.get(idx).copied().flatten(),
                        entry.names.get(idx).copied().flatten(),
                        entry
                            .roles
                            .get(idx)
                            .copied()
                            .unwrap_or(PinRole::Unspecified),
                    )
                } else {
                    (
                        cached_sym_nums.and_then(|nums| nums.get(idx).copied()),
                        None,
                        PinRole::Unspecified,
                    )
                };
                pin_part_rows.push(part_row);
                pin_indices.push(u32::try_from(idx).expect("pin index overflow"));
                pin_numbers.push(pin_num_id);
                pin_names.push(pin_name_id);
                pin_roles.push(pin_role);
                pin_positions.push(at);

                let net_id = doc
                    .net_at(at)
                    .expect("every live pin belongs to a net in connectivity");
                let temp = nets.get_or_add(net_id);
                nets.pin_count[temp] += 1;
                pin_temp.push(u32::try_from(temp).expect("net overflow"));
            }
        }

        let total_pins = pin_part_rows.len();

        // 2. Collect labels in CD18 order (before wires so wire-only islands are identifiable).
        let mut sorted_labels: Vec<(LabelId, u32)> = Vec::new();
        for (label_id, label) in doc.labels() {
            let net_id = doc
                .net_at(label.at)
                .expect("every live label belongs to a net in connectivity");
            let temp = nets.get_or_add(net_id);
            nets.label_count[temp] += 1;
            sorted_labels.push((label_id, u32::try_from(temp).expect("net overflow")));
        }
        sorted_labels.sort_unstable_by(|&(a, _), &(b, _)| {
            make_label_sort_key(doc, a).cmp_cd18(&make_label_sort_key(doc, b))
        });

        // 3. Collect wires: only wire-only islands (nets with neither pins nor labels) need a
        //    CK1 anchor wire.
        let pin_or_label_net_count = nets.doc_ids.len();
        let mut island_temp_anchors: Vec<(WireId, WireSortKey)> = Vec::new();
        for (wire_id, &wire) in doc.wires() {
            let net_id = doc
                .net_of(wire_id)
                .expect("every live wire belongs to a net in connectivity");
            if let Some(existing) = nets.of_doc_id.get(net_id) {
                let temp = existing.index();
                if temp >= pin_or_label_net_count {
                    let candidate = WireSortKey::from_wire(wire_id, wire);
                    let slot = &mut island_temp_anchors[temp - pin_or_label_net_count];
                    if candidate < slot.1 {
                        *slot = (wire_id, candidate);
                    }
                }
            } else {
                let _temp = nets.add_island(net_id);
                let candidate = WireSortKey::from_wire(wire_id, wire);
                island_temp_anchors.push((wire_id, candidate));
            }
        }

        // 4. Global CD18 pin order: parts by designator, then the pins of each equal-designator
        //    run (almost always one part).
        let mut sorted_pins: Vec<PinRow> = Vec::with_capacity(total_pins);
        {
            let key_cols = PinKeyCols {
                doc,
                interner: &interner,
                part_ids: &part_ids,
                part_designators: &part_designators,
                part_values: &part_values,
                part_symbols: &part_symbols,
                part_bodies: &part_bodies,
                part_pin_ranges: &part_pin_ranges,
                pin_part_rows: &pin_part_rows,
                pin_indices: &pin_indices,
                pin_numbers: &pin_numbers,
                pin_positions: &pin_positions,
            };
            let mut any_des_nul = false;
            let mut keyed_parts: Vec<(u64, u32)> = Vec::with_capacity(part_ids.len());
            let mut already_key_sorted = true;
            let mut prev_key = 0u64;
            for (idx, &des_id) in part_designators.iter().enumerate() {
                let (key, has_nul) = pack_natural_key(interner.resolve(des_id));
                if has_nul {
                    any_des_nul = true;
                }
                if idx > 0 && key < prev_key {
                    already_key_sorted = false;
                }
                prev_key = key;
                keyed_parts.push((key, u32::try_from(idx).expect("part row overflow")));
            }
            if any_des_nul {
                keyed_parts.sort_by(|&(_, a), &(_, b)| {
                    cmp_natural(
                        interner.resolve(part_designators[a as usize]),
                        interner.resolve(part_designators[b as usize]),
                    )
                });
            } else {
                if !already_key_sorted {
                    keyed_parts.sort_unstable_by_key(|&(k, _)| k);
                }
                let mut tie_start = 0usize;
                while tie_start < keyed_parts.len() {
                    let k = keyed_parts[tie_start].0;
                    let mut tie_end = tie_start + 1;
                    while tie_end < keyed_parts.len() && keyed_parts[tie_end].0 == k {
                        tie_end += 1;
                    }
                    if tie_end - tie_start > 1 {
                        keyed_parts[tie_start..tie_end].sort_unstable_by(|&(_, a), &(_, b)| {
                            cmp_natural(
                                interner.resolve(part_designators[a as usize]),
                                interner.resolve(part_designators[b as usize]),
                            )
                            .then_with(|| a.cmp(&b))
                        });
                    }
                    tie_start = tie_end;
                }
            }
            let mut run_start = 0usize;
            while run_start < keyed_parts.len() {
                let designator = part_designators[keyed_parts[run_start].1 as usize];
                let mut run_end = run_start + 1;
                while run_end < keyed_parts.len()
                    && part_designators[keyed_parts[run_end].1 as usize] == designator
                {
                    run_end += 1;
                }
                let first = sorted_pins.len();
                let single_part_order = if run_end - run_start == 1 {
                    let part = keyed_parts[run_start].1 as usize;
                    let range = part_pin_ranges[part];
                    let def_idx = part_def_pin_idx[part];
                    let order_and_len = if def_idx != ROW_NONE {
                        let entry = &cached_def_pins[def_idx as usize];
                        Some((&entry.order, entry.numbers.len()))
                    } else {
                        let sym_idx = part_symbols[part].index();
                        sym_pin_num_cache
                            .get(sym_idx)
                            .and_then(Option::as_ref)
                            .map(|(ids, order)| (order, ids.len()))
                    };
                    match order_and_len {
                        Some((SymPinOrder::Identity, len)) if (range.len as usize) <= len => {
                            sorted_pins.extend((range.start..range.start + range.len).map(PinRow));
                            true
                        }
                        Some((SymPinOrder::Perm(perm), _))
                            if (range.len as usize) == perm.len() =>
                        {
                            sorted_pins.extend(
                                perm.iter().map(|&idx| PinRow(range.start + u32::from(idx))),
                            );
                            true
                        }
                        _ => {
                            sorted_pins.extend((range.start..range.start + range.len).map(PinRow));
                            false
                        }
                    }
                } else {
                    for &(_, part) in &keyed_parts[run_start..run_end] {
                        let range = part_pin_ranges[part as usize];
                        sorted_pins.extend((range.start..range.start + range.len).map(PinRow));
                    }
                    false
                };
                if !single_part_order && sorted_pins.len() - first > 1 {
                    sorted_pins[first..].sort_by(|&a, &b| key_cols.cmp_pins(a, b));
                }
                run_start = run_end;
            }
        }

        // 5. CD18 net order: pin nets by first pin -> label-only nets by first label ->
        //    wire-only islands by anchor wire.
        let net_count = nets.doc_ids.len();
        let mut row_of_temp: Vec<u32> = vec![ROW_NONE; net_count];
        let mut temp_of_row: Vec<u32> = Vec::with_capacity(net_count);
        let assign = |temp: u32, row_of_temp: &mut Vec<u32>, temp_of_row: &mut Vec<u32>| {
            if row_of_temp[temp as usize] == ROW_NONE {
                row_of_temp[temp as usize] =
                    u32::try_from(temp_of_row.len()).expect("net row overflow");
                temp_of_row.push(temp);
            }
        };
        for &pin in &sorted_pins {
            assign(pin_temp[pin.index()], &mut row_of_temp, &mut temp_of_row);
        }
        for &(_, temp) in &sorted_labels {
            assign(temp, &mut row_of_temp, &mut temp_of_row);
        }
        if temp_of_row.len() < net_count {
            let mut islands: Vec<u32> = (u32::try_from(pin_or_label_net_count)
                .expect("net row overflow")
                ..u32::try_from(net_count).expect("net row overflow"))
                .filter(|&t| row_of_temp[t as usize] == ROW_NONE)
                .collect();
            islands.sort_unstable_by_key(|&t| {
                island_temp_anchors[t as usize - pin_or_label_net_count].1
            });
            for temp in islands {
                assign(temp, &mut row_of_temp, &mut temp_of_row);
            }
        }

        // 6. Deal pins and labels into CSR slices, preserving their global order.
        let mut net_pin_ranges: Vec<CsrRange> = Vec::with_capacity(net_count);
        let mut net_label_ranges: Vec<CsrRange> = Vec::with_capacity(net_count);
        let (mut pin_end, mut label_end) = (0u32, 0u32);
        for &temp in &temp_of_row {
            let pins = nets.pin_count[temp as usize];
            let labels = nets.label_count[temp as usize];
            net_pin_ranges.push(CsrRange::packed(pin_end, pins));
            net_label_ranges.push(CsrRange::packed(label_end, labels));
            pin_end += pins;
            label_end += labels;
        }
        let mut pin_nets: Vec<NetRow> = vec![NetRow(0); total_pins];
        let mut csr_pin_rows: Vec<PinRow> = vec![PinRow(0); total_pins];
        let mut fill: Vec<u32> = net_pin_ranges.iter().map(|r| r.start).collect();
        for &pin in &sorted_pins {
            let row = row_of_temp[pin_temp[pin.index()] as usize];
            pin_nets[pin.index()] = NetRow(row);
            csr_pin_rows[fill[row as usize] as usize] = pin;
            fill[row as usize] += 1;
        }
        let mut label_id_to_net: Vec<u32> = Vec::new();
        let mut csr_labels: Vec<LabelId> = vec![LabelId(0); sorted_labels.len()];
        fill.clear();
        fill.extend(net_label_ranges.iter().map(|r| r.start));
        for &(label_id, temp) in &sorted_labels {
            let row = row_of_temp[temp as usize];
            let l_idx = label_id.0 as usize;
            if l_idx >= label_id_to_net.len() {
                label_id_to_net.resize(l_idx + 1, ROW_NONE);
            }
            label_id_to_net[l_idx] = row;
            csr_labels[fill[row as usize] as usize] = label_id;
            fill[row as usize] += 1;
        }

        // 7. Populate net columns, keys, display names, kinds and indexes.
        let max_net_doc_id = nets
            .doc_ids
            .iter()
            .map(|id| id.0 as usize)
            .max()
            .map_or(0, |m| m + 1);
        let mut net_id_to_row = NetIdMap::with_len(max_net_doc_id);
        let mut net_ids: Vec<NetId> = Vec::with_capacity(net_count);
        let mut net_keys: Vec<CircuitKey> = Vec::with_capacity(net_count);
        let mut net_display_names: Vec<StrId> = Vec::with_capacity(net_count);
        let mut net_display_labels: Vec<Option<LabelId>> = Vec::with_capacity(net_count);
        let mut net_kinds: Vec<NetKind> = Vec::with_capacity(net_count);
        let mut net_kind_evidence: Vec<EvidenceTier> = Vec::with_capacity(net_count);
        let mut net_flags: Vec<NetFlags> = Vec::with_capacity(net_count);
        let mut net_changed_at: Vec<u64> = Vec::with_capacity(net_count);

        let mut csr_pin_refs: Vec<(PartId, u32)> = Vec::with_capacity(total_pins);
        let mut net_candidate_ranges: Vec<CsrRange> = Vec::with_capacity(net_count);
        let mut csr_candidates: Vec<StrId> = Vec::new();
        let mut net_ground_ranges: Vec<CsrRange> = Vec::with_capacity(net_count);
        let mut csr_ground: Vec<GroundEvidence> = Vec::new();

        let mut key_to_net = KeyIndex::with_capacity(net_count);
        let mut island_anchors = LookupMap::with_capacity(island_temp_anchors.len());

        let mut scratch_candidates: Vec<StrId> = Vec::new();
        let mut scratch_ground: Vec<GroundEvidence> = Vec::new();
        let mut scratch_wires: Vec<WireId> = Vec::with_capacity(16);
        let mut scratch_name = String::with_capacity(64);
        let mut seen_ground_parts: SmallVec<[PartId; 4]> = SmallVec::new();
        let mut net_ground_name_hint: Vec<bool> = Vec::with_capacity(net_count);

        for (row_idx, &temp) in temp_of_row.iter().enumerate() {
            let net_row = NetRow(u32::try_from(row_idx).expect("net row overflow"));
            let temp = temp as usize;
            let pins = &csr_pin_rows[net_pin_ranges[row_idx].as_usize_range()];
            let labels = &csr_labels[net_label_ranges[row_idx].as_usize_range()];
            let island_anchor = if temp >= pin_or_label_net_count {
                let anchor = island_temp_anchors[temp - pin_or_label_net_count];
                island_anchors.insert(net_row.0, anchor);
                Some(anchor.0)
            } else {
                None
            };
            let single_nc_wired = pins.len() == 1
                && labels.is_empty()
                && pin_roles[pins[0].index()] == PinRole::NoConnect
                && {
                    scratch_wires.clear();
                    doc.net_wires(nets.doc_ids[temp], &mut scratch_wires);
                    !scratch_wires.is_empty()
                };

            let derived = append_net_derived(
                NetComputeInputs {
                    doc,
                    interner: &mut interner,
                    part_ids: &part_ids,
                    part_designators: &part_designators,
                    part_symbol_classes: &part_symbol_classes,
                    pin_part_rows: &pin_part_rows,
                    pin_indices: &pin_indices,
                    pin_numbers: &pin_numbers,
                    pin_roles: &pin_roles,
                    pins,
                    labels,
                    anchor_wire: island_anchor,
                    single_nc_wired,
                },
                &mut csr_pin_refs,
                &mut scratch_candidates,
                &mut scratch_ground,
                &mut seen_ground_parts,
                &mut scratch_name,
            );

            let cand_csr_start =
                u32::try_from(csr_candidates.len()).expect("csr candidate overflow");
            let cand_csr_len =
                u32::try_from(scratch_candidates.len()).expect("csr candidate overflow");
            if cand_csr_len > 0 {
                csr_candidates.extend_from_slice(&scratch_candidates);
            }
            net_candidate_ranges.push(CsrRange::packed(cand_csr_start, cand_csr_len));

            let ground_start = u32::try_from(csr_ground.len()).expect("csr ground overflow");
            let ground_len = u32::try_from(scratch_ground.len()).expect("csr ground overflow");
            if ground_len > 0 {
                csr_ground.extend_from_slice(&scratch_ground);
            }
            net_ground_ranges.push(CsrRange::packed(ground_start, ground_len));

            net_id_to_row.insert(nets.doc_ids[temp], net_row);

            net_ids.push(nets.doc_ids[temp]);
            let is_unique_key = !matches!(derived.key, CircuitKey::Label(_));
            net_keys.push(derived.key);
            if is_unique_key {
                key_to_net.insert_unique(net_row, &net_keys);
            } else {
                key_to_net.insert(net_row, &net_keys);
            }
            net_display_names.push(derived.display_name_id);
            net_display_labels.push(derived.display_label);
            net_kinds.push(derived.kind);
            net_kind_evidence.push(derived.evidence);
            net_flags.push(derived.flags);
            net_changed_at.push(revision);
            net_ground_name_hint.push(derived.has_ground_name_hint);
        }

        // Populate `name_to_nets` in one pre-sized pass with zero slot resizes.
        let mut name_to_nets = NameIndex::with_len(interner.len());
        for row_idx in 0..net_count {
            let net_row = NetRow(u32::try_from(row_idx).expect("net row overflow"));
            let cand_range = net_candidate_ranges[row_idx];
            if cand_range.len > 0 {
                for &cand_str_id in &csr_candidates[cand_range.as_usize_range()] {
                    name_to_nets.push_unique(cand_str_id, net_row);
                }
            }
            name_to_nets.push_unique(net_display_names[row_idx], net_row);
        }

        let part_rows_ordered = (0..part_ids.len())
            .map(|i| PartRow(u32::try_from(i).expect("part row overflow")))
            .collect();
        let net_rows_ordered: Vec<NetRow> = (0..net_count)
            .map(|i| NetRow(u32::try_from(i).expect("net row overflow")))
            .collect();
        let net_order_pos: Vec<u32> =
            (0..u32::try_from(net_count).expect("net row overflow")).collect();

        let mut circuit = Self {
            lineage,
            source_lineage: lineage,
            revision,
            interner,
            part_id_to_row,
            part_rows_ordered,
            part_free: Vec::new(),
            part_ids,
            part_designators,
            part_values,
            part_symbols,
            part_symbol_classes,
            part_pin_ranges,
            part_bodies,
            live_pin_count: total_pins,
            pin_free: FreeRanges::with_capacity(64),
            pin_part_rows,
            pin_indices,
            pin_numbers,
            pin_names,
            pin_roles,
            pin_nets,
            pin_positions,
            label_id_to_net,
            net_id_to_row,
            net_rows_ordered,
            net_order_pos,
            net_live: vec![true; net_count],
            net_free: Vec::new(),
            net_ids,
            net_keys,
            net_display_names,
            net_display_labels,
            net_kinds,
            net_kind_evidence,
            net_flags,
            net_changed_at,
            net_pin_ranges,
            csr_pin_rows,
            csr_pin_refs,
            csr_pin_free: FreeRanges::with_capacity(64),
            net_label_ranges,
            csr_labels,
            csr_label_free: FreeRanges::with_capacity(32),
            net_candidate_ranges,
            csr_candidates,
            csr_candidate_free: FreeRanges::with_capacity(32),
            net_ground_ranges,
            csr_ground,
            csr_ground_free: FreeRanges::with_capacity(32),
            key_to_net,
            name_to_nets,
            island_anchors,
            derived_nets: Vec::new(),
            derived_freed_parts: Vec::new(),
            derived_has_moved_pin: false,
            derived_has_moved_pin_or_label: false,
            derived_revision: None,
            build_id: NEXT_BUILD_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            scratch: {
                let mut s = UpdateScratch::pre_sized();
                if scratch_wires.capacity() > s.wires.capacity() {
                    s.wires = scratch_wires;
                }
                s
            },
            tier0: Tier0State {
                net_ground_name_hint,
                ..Tier0State::default()
            },
        };
        circuit.build_tier0_findings(doc, symbols);
        circuit
    }

    /// Document lineage this circuit was built or last updated from (`CD18`, `C1.9`).
    #[inline]
    pub const fn lineage(&self) -> DocLineage {
        self.lineage
    }

    /// Document revision this circuit was built or last updated from.
    #[inline]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Number of live parts in the circuit.
    #[inline]
    pub fn part_count(&self) -> usize {
        self.part_rows_ordered.len()
    }

    /// Number of live pins in the circuit.
    #[inline]
    pub fn pin_count(&self) -> usize {
        self.live_pin_count
    }

    /// Number of live logical nets in the circuit.
    #[inline]
    pub fn net_count(&self) -> usize {
        self.net_rows_ordered.len()
    }

    /// Read-only access to the string interner.
    #[inline]
    pub fn interner(&self) -> &Interner {
        &self.interner
    }

    /// Resolves an interned string handle.
    #[inline]
    pub fn str_of(&self, id: StrId) -> &str {
        self.interner.resolve(id)
    }

    // ---- Part accessors ----

    /// Looks up the dense [`PartRow`] for a live `PartId`.
    #[inline]
    pub fn part_row(&self, id: PartId) -> Option<PartRow> {
        let raw = *self.part_id_to_row.get(id.0 as usize)?;
        (raw != ROW_NONE).then_some(PartRow(raw))
    }

    /// Iterates all part rows in ascending `PartId` order.
    #[inline]
    pub fn part_rows(&self) -> impl ExactSizeIterator<Item = PartRow> {
        self.part_rows_ordered.iter().copied()
    }

    #[inline]
    pub fn part_id(&self, row: PartRow) -> PartId {
        self.part_ids[row.index()]
    }

    #[inline]
    pub fn part_designator_id(&self, row: PartRow) -> StrId {
        self.part_designators[row.index()]
    }

    #[inline]
    pub fn part_designator(&self, row: PartRow) -> &str {
        self.interner.resolve(self.part_designators[row.index()])
    }

    #[inline]
    pub fn part_value_id(&self, row: PartRow) -> StrId {
        self.part_values[row.index()]
    }

    #[inline]
    pub fn part_value(&self, row: PartRow) -> &str {
        self.interner.resolve(self.part_values[row.index()])
    }

    #[inline]
    pub fn part_symbol(&self, row: PartRow) -> SymbolId {
        self.part_symbols[row.index()]
    }

    #[inline]
    pub fn part_symbol_class(&self, row: PartRow) -> SymbolClass {
        self.part_symbol_classes[row.index()]
    }

    /// Iterates the [`PinRow`]s of `row` in stored pin index order (`0..len`).
    #[inline]
    pub fn part_pin_rows(&self, row: PartRow) -> impl ExactSizeIterator<Item = PinRow> {
        let r = self.part_pin_ranges[row.index()];
        (r.start..(r.start + r.len)).map(PinRow)
    }

    // ---- Pin accessors ----

    /// Looks up the dense [`PinRow`] for `(part, pin_index)`.
    #[inline]
    pub fn pin_row(&self, part: PartId, pin_index: u32) -> Option<PinRow> {
        let part_row = self.part_row(part)?;
        let range = self.part_pin_ranges[part_row.index()];
        (pin_index < range.len).then(|| PinRow(range.start + pin_index))
    }

    #[inline]
    pub fn pin_part_row(&self, row: PinRow) -> PartRow {
        self.pin_part_rows[row.index()]
    }

    #[inline]
    pub fn pin_part_id(&self, row: PinRow) -> PartId {
        self.part_ids[self.pin_part_rows[row.index()].index()]
    }

    #[inline]
    pub fn pin_index(&self, row: PinRow) -> u32 {
        self.pin_indices[row.index()]
    }

    #[inline]
    pub fn pin_number_id(&self, row: PinRow) -> Option<StrId> {
        self.pin_numbers[row.index()]
    }

    #[inline]
    pub fn pin_number(&self, row: PinRow) -> Option<&str> {
        self.pin_numbers[row.index()].map(|id| self.interner.resolve(id))
    }

    #[inline]
    pub fn pin_name(&self, row: PinRow) -> Option<&str> {
        self.pin_names[row.index()].map(|id| self.interner.resolve(id))
    }

    #[inline]
    pub(crate) fn pin_line_label(&self, row: PinRow) -> Option<&str> {
        self.pin_name(row).or_else(|| self.pin_number(row))
    }

    #[inline]
    pub fn pin_role(&self, row: PinRow) -> PinRole {
        self.pin_roles[row.index()]
    }

    #[inline]
    pub fn pin_net_row(&self, row: PinRow) -> NetRow {
        self.pin_nets[row.index()]
    }

    #[inline]
    pub fn pin_position(&self, row: PinRow) -> Pt {
        self.pin_positions[row.index()]
    }

    /// O(1) point query: returns the [`NetRef`] of `(part, pin_index)` (CB3, section 12).
    #[inline]
    pub fn net_of_pin(&self, part: PartId, pin_index: u32) -> Option<NetRef> {
        let pin_row = self.pin_row(part, pin_index)?;
        Some(NetRef {
            row: self.pin_nets[pin_row.index()],
            revision: self.revision,
        })
    }

    // ---- Net accessors ----

    /// Iterates all net rows in CD18 net order (pin nets, then label-only nets, then wire-only
    /// islands).
    #[inline]
    pub fn net_rows(&self) -> impl ExactSizeIterator<Item = NetRow> {
        self.net_rows_ordered.iter().copied()
    }

    /// O(1) lookup of a net row by its document `NetId` at this revision.
    #[inline]
    pub fn net_row_by_doc_id(&self, id: NetId) -> Option<NetRow> {
        self.net_id_to_row.get(id)
    }

    /// O(1) lookup of a net by its [`CircuitKey`] (CB3).
    #[inline]
    pub fn net_by_key(&self, key: &CircuitKey) -> Option<NetRef> {
        self.key_to_net.get(key, &self.net_keys).map(|row| NetRef {
            row,
            revision: self.revision,
        })
    }

    /// O(1) reverse lookup from a display name or candidate label name to matching [`NetRow`]s,
    /// sorted in CD18 net order (CB3, section 11.2, CK13).
    #[inline]
    pub fn nets_by_name(&self, name: &str) -> &[NetRow] {
        let Some(id) = self.interner.get(name) else {
            return &[];
        };
        self.name_to_nets.get(id)
    }

    #[inline]
    pub fn net_doc_id(&self, row: NetRow) -> NetId {
        self.net_ids[row.index()]
    }

    #[inline]
    pub fn net_key(&self, row: NetRow) -> &CircuitKey {
        &self.net_keys[row.index()]
    }

    #[inline]
    pub fn net_display_name_id(&self, row: NetRow) -> StrId {
        self.net_display_names[row.index()]
    }

    #[inline]
    pub fn net_display_name(&self, row: NetRow) -> &str {
        self.interner.resolve(self.net_display_names[row.index()])
    }

    /// Winning label supplying [`Self::net_display_name`] under CK2 (global before local, ties in
    /// CD18 order), or `None` for unlabelled nets. Distinct from `net_labels(row).first()`, which
    /// always supplies the CK1/CD3 key label.
    #[inline]
    pub(crate) fn net_display_label(&self, row: NetRow) -> Option<LabelId> {
        self.net_display_labels[row.index()]
    }

    /// Other distinct label texts on `row`, sorted in ascending byte order (CK2, CD4).
    #[inline]
    pub fn net_candidate_name_ids(&self, row: NetRow) -> &[StrId] {
        &self.csr_candidates[self.net_candidate_ranges[row.index()].as_usize_range()]
    }

    /// Iterates the other distinct label texts on `row` in ascending byte order (CK2, CD4).
    #[inline]
    pub fn net_candidate_names(&self, row: NetRow) -> impl ExactSizeIterator<Item = &str> {
        self.net_candidate_name_ids(row)
            .iter()
            .map(|&id| self.interner.resolve(id))
    }

    #[inline]
    pub fn net_kind(&self, row: NetRow) -> NetKind {
        self.net_kinds[row.index()]
    }

    #[inline]
    pub fn net_kind_evidence(&self, row: NetRow) -> EvidenceTier {
        self.net_kind_evidence[row.index()]
    }

    #[inline]
    pub fn net_flags(&self, row: NetRow) -> NetFlags {
        self.net_flags[row.index()]
    }

    #[inline]
    pub fn net_is_ground_reference(&self, row: NetRow) -> bool {
        self.net_flags[row.index()].is_ground_reference()
    }

    #[inline]
    pub fn net_is_hub(&self, row: NetRow) -> bool {
        self.net_flags[row.index()].is_hub()
    }

    #[inline]
    pub fn net_changed_at(&self, row: NetRow) -> u64 {
        self.net_changed_at[row.index()]
    }

    /// Contiguous CSR slice of member [`PinRow`]s on `row`, in CD18 pin order (CD7, CD18).
    #[inline]
    pub fn net_pin_rows(&self, row: NetRow) -> &[PinRow] {
        &self.csr_pin_rows[self.net_pin_ranges[row.index()].as_usize_range()]
    }

    /// Contiguous CSR slice of member `(PartId, stored_pin_index)` pairs on `row`, in CD18 pin
    /// order (CD7, CD18, ready for C1.9).
    #[inline]
    pub fn net_pins(&self, row: NetRow) -> &[(PartId, u32)] {
        &self.csr_pin_refs[self.net_pin_ranges[row.index()].as_usize_range()]
    }

    /// Contiguous CSR slice of member [`LabelId`]s on `row`, in CD18 label order (CD18).
    #[inline]
    pub fn net_labels(&self, row: NetRow) -> &[LabelId] {
        &self.csr_labels[self.net_label_ranges[row.index()].as_usize_range()]
    }

    /// Contiguous CSR slice of declared [`GroundEvidence`] items on `row` (CK4).
    #[inline]
    pub fn net_ground_evidence(&self, row: NetRow) -> &[GroundEvidence] {
        &self.csr_ground[self.net_ground_ranges[row.index()].as_usize_range()]
    }
}

pub(crate) struct PinKeyCols<'a> {
    pub(crate) doc: &'a Doc,
    pub(crate) interner: &'a Interner,
    pub(crate) part_ids: &'a [PartId],
    pub(crate) part_designators: &'a [StrId],
    pub(crate) part_values: &'a [StrId],
    pub(crate) part_symbols: &'a [SymbolId],
    pub(crate) part_bodies: &'a [Rect],
    pub(crate) part_pin_ranges: &'a [CsrRange],
    pub(crate) pin_part_rows: &'a [PartRow],
    pub(crate) pin_indices: &'a [u32],
    pub(crate) pin_numbers: &'a [Option<StrId>],
    pub(crate) pin_positions: &'a [Pt],
}

impl<'a> PinKeyCols<'a> {
    /// CD18 pin comparison. The full key reads the document, so it is built only when designator
    /// and pin number both tie.
    pub(crate) fn cmp_pins(&self, a: PinRow, b: PinRow) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let (ia, ib) = (a.index(), b.index());
        let da = self.part_designators[self.pin_part_rows[ia].index()];
        let db = self.part_designators[self.pin_part_rows[ib].index()];
        if da != db {
            let ord = cmp_natural(self.interner.resolve(da), self.interner.resolve(db));
            if ord != Ordering::Equal {
                return ord;
            }
        }
        let na = self.pin_numbers[ia].map(|s| self.interner.resolve(s));
        let nb = self.pin_numbers[ib].map(|s| self.interner.resolve(s));
        cmp_pin_number(na, nb).then_with(|| self.pin_key(a).cmp_cd18(&self.pin_key(b)))
    }

    #[inline]
    pub(crate) fn pin_key(&self, pin_row: PinRow) -> PinSortKey<'a> {
        let p_idx = pin_row.index();
        let part_row = self.pin_part_rows[p_idx];
        let pr = part_row.index();
        let part_id = self.part_ids[pr];
        let part = self.doc.part(part_id).expect("live part exists");
        let part_def = self
            .doc
            .part_def_id(part_id)
            .and_then(|id| self.doc.part_def(id));
        PinSortKey {
            designator: self.interner.resolve(self.part_designators[pr]),
            pin_number: self.pin_numbers[p_idx].map(|s| self.interner.resolve(s)),
            at: self.pin_positions[p_idx],
            symbol: self.part_symbols[pr],
            value: self.interner.resolve(self.part_values[pr]),
            orient: part.orient,
            bounds: self.part_bodies[pr],
            part_pins: &self.pin_positions[self.part_pin_ranges[pr].as_usize_range()],
            part_at: part.at,
            part_params: self.doc.part_params(part_id),
            part_def,
            part: part_id,
            pin_index: self.pin_indices[p_idx],
        }
    }
}

#[inline]
pub(crate) fn make_label_sort_key(doc: &Doc, label_id: LabelId) -> LabelSortKey<'_> {
    let label = doc.label(label_id).expect("live label exists");
    LabelSortKey {
        text: &label.text,
        at: label.at,
        id: label_id,
    }
}

pub(crate) struct NetComputeInputs<'a> {
    pub(crate) doc: &'a Doc,
    pub(crate) interner: &'a mut Interner,
    pub(crate) part_ids: &'a [PartId],
    pub(crate) part_designators: &'a [StrId],
    pub(crate) part_symbol_classes: &'a [SymbolClass],
    pub(crate) pin_part_rows: &'a [PartRow],
    pub(crate) pin_indices: &'a [u32],
    pub(crate) pin_numbers: &'a [Option<StrId>],
    pub(crate) pin_roles: &'a [PinRole],
    pub(crate) pins: &'a [PinRow],
    pub(crate) labels: &'a [LabelId],
    pub(crate) anchor_wire: Option<WireId>,
    pub(crate) single_nc_wired: bool,
}

pub(crate) struct NetDerived {
    pub(crate) key: CircuitKey,
    pub(crate) display_name_id: StrId,
    pub(crate) display_label: Option<LabelId>,
    pub(crate) kind: NetKind,
    pub(crate) evidence: EvidenceTier,
    pub(crate) flags: NetFlags,
    pub(crate) has_ground_name_hint: bool,
}

/// Computes derived net metadata (CK1 key, CK2 display name & candidates, CK4 ground evidence &
/// kind, CK7 hub flag) from CD18-sorted `pins` and `labels`.
pub(crate) fn compute_net_derived(
    inputs: NetComputeInputs<'_>,
    out_pin_refs: &mut Vec<(PartId, u32)>,
    out_candidates: &mut Vec<StrId>,
    out_ground: &mut Vec<GroundEvidence>,
    seen_ground_parts: &mut SmallVec<[PartId; 4]>,
    scratch_name: &mut String,
) -> NetDerived {
    out_pin_refs.clear();
    append_net_derived(
        inputs,
        out_pin_refs,
        out_candidates,
        out_ground,
        seen_ground_parts,
        scratch_name,
    )
}

/// Same as [`compute_net_derived`], appending `(PartId, pin_idx)` directly onto `out_pin_refs`
/// so [`Circuit::build`] can stream straight into `csr_pin_refs` without a scratch copy.
fn append_net_derived(
    inputs: NetComputeInputs<'_>,
    out_pin_refs: &mut Vec<(PartId, u32)>,
    out_candidates: &mut Vec<StrId>,
    out_ground: &mut Vec<GroundEvidence>,
    seen_ground_parts: &mut SmallVec<[PartId; 4]>,
    scratch_name: &mut String,
) -> NetDerived {
    out_candidates.clear();
    out_ground.clear();
    seen_ground_parts.clear();

    let mut has_ground_role_pin = false;
    let mut has_power_role_or_rail = false;

    for &pin_row in inputs.pins {
        let p_idx = pin_row.index();
        let part_row = inputs.pin_part_rows[p_idx];
        let part_id = inputs.part_ids[part_row.index()];
        let pin_idx = inputs.pin_indices[p_idx];
        out_pin_refs.push((part_id, pin_idx));

        match inputs.part_symbol_classes[part_row.index()] {
            SymbolClass::Ground => {
                if !seen_ground_parts.contains(&part_id) {
                    seen_ground_parts.push(part_id);
                    out_ground.push(GroundEvidence::GroundSymbol(part_id));
                }
            }
            SymbolClass::PowerRail => {
                has_power_role_or_rail = true;
            }
            SymbolClass::Component | SymbolClass::Instrument | SymbolClass::Probe => {}
        }
        if let Some(&role) = inputs.pin_roles.get(p_idx) {
            match role {
                PinRole::Ground => has_ground_role_pin = true,
                PinRole::Power => has_power_role_or_rail = true,
                _ => {}
            }
        }
    }

    let mut has_ground_name_hint = false;
    // `inputs.labels` is sorted in strict CD18 order (`text`, `at`, `id`), so:
    // - `inputs.labels[0]` is always the CK1/CD3 key label (lowest text by byte order).
    // - the first Global label (or `inputs.labels[0]` if none are Global) is the CK2 display
    //   label (global before local, ties by lowest text, position, id).
    let mut display_label: Option<LabelId> = None;
    for &label_id in inputs.labels {
        let label = inputs.doc.label(label_id).expect("live label exists");
        if label.text.as_ref() == "0" {
            out_ground.push(GroundEvidence::ZeroLabel(label_id));
        }
        if is_ground_name_hint(&label.text) {
            has_ground_name_hint = true;
        }
        if display_label.is_none()
            && inputs
                .doc
                .label_kind(label_id)
                .is_some_and(omnia_doc::LabelKind::is_global)
        {
            display_label = Some(label_id);
        }
    }
    if display_label.is_none() {
        display_label = inputs.labels.first().copied();
    }

    let (key, display_name_id) = if let Some(key_lid) = inputs.labels.first().copied() {
        let key_text = &inputs.doc.label(key_lid).expect("live label exists").text;
        let disp_lid = display_label.expect("non-empty label list has display label");
        let disp_text = &inputs.doc.label(disp_lid).expect("live label exists").text;
        let mut prev_cand: Option<&str> = None;
        for &label_id in inputs.labels {
            let text = inputs
                .doc
                .label(label_id)
                .expect("live label exists")
                .text
                .as_ref();
            if text != disp_text.as_ref() && prev_cand != Some(text) {
                out_candidates.push(inputs.interner.intern(text));
                prev_cand = Some(text);
            }
        }
        let key = CircuitKey::Label(Arc::clone(key_text));
        let name_id = inputs.interner.intern(disp_text);
        (key, name_id)
    } else if let Some(&anchor_pin_row) = inputs.pins.first() {
        let p_idx = anchor_pin_row.index();
        let part_row = inputs.pin_part_rows[p_idx];
        let part_id = inputs.part_ids[part_row.index()];
        let pin_idx = inputs.pin_indices[p_idx];
        let des = inputs
            .interner
            .resolve(inputs.part_designators[part_row.index()]);
        let pin_num = inputs.pin_numbers[p_idx].map(|s| inputs.interner.resolve(s));
        format_pin_net_name(des, pin_num, pin_idx, scratch_name);
        let name_id = inputs.interner.intern(scratch_name);
        (
            CircuitKey::Pin {
                part: part_id,
                pin: pin_idx,
            },
            name_id,
        )
    } else {
        let wire_id = inputs
            .anchor_wire
            .expect("a net with no pins and no labels has at least one wire");
        format_wire_net_name(wire_id, scratch_name);
        let name_id = inputs.interner.intern(scratch_name);
        (CircuitKey::Wire(wire_id), name_id)
    };

    let is_ground_reference = !out_ground.is_empty();
    let (kind, evidence) = if is_ground_reference || has_ground_role_pin {
        (NetKind::Ground, EvidenceTier::Declared)
    } else if has_power_role_or_rail {
        (NetKind::Power, EvidenceTier::Declared)
    } else if has_ground_name_hint {
        (NetKind::Ground, EvidenceTier::Heuristic)
    } else {
        (NetKind::Signal, EvidenceTier::Declared)
    };
    let is_hub =
        matches!(kind, NetKind::Power | NetKind::Ground) || inputs.pins.len() > HUB_PIN_THRESHOLD;

    NetDerived {
        key,
        display_name_id,
        display_label,
        kind,
        evidence,
        flags: NetFlags::new(is_ground_reference, is_hub)
            .with_single_nc_wired(inputs.single_nc_wired),
        has_ground_name_hint,
    }
}

fn compute_pin_order<'a>(pin_count: usize, num_at: impl Fn(usize) -> &'a str) -> SymPinOrder {
    if pin_count <= 1
        || (0..pin_count - 1)
            .all(|i| cmp_pin_number(Some(num_at(i)), Some(num_at(i + 1))) == Ordering::Less)
    {
        SymPinOrder::Identity
    } else if pin_count <= u8::MAX as usize {
        let mut perm: SmallVec<[u8; 8]> = (0..pin_count as u8).collect();
        perm.sort_by(|&a, &b| cmp_pin_number(Some(num_at(a as usize)), Some(num_at(b as usize))));
        if perm.windows(2).all(|w| {
            cmp_pin_number(Some(num_at(w[0] as usize)), Some(num_at(w[1] as usize)))
                == Ordering::Less
        }) {
            SymPinOrder::Perm(perm)
        } else {
            SymPinOrder::NeedsSort
        }
    } else {
        SymPinOrder::NeedsSort
    }
}

/// Resolves a part's effective display value (`PD6`): primary parameter override, else its
/// definition default, or free `part.value` text when `primary_param` is `None`.
/// Returns `(text, optional Arc<str> pointer identity for fast build-time caching)`.
#[inline]
pub(crate) fn resolve_effective_part_value_str<'a>(
    doc: &'a Doc,
    part_id: PartId,
    part: &'a omnia_doc::Part,
    scratch: &'a mut String,
) -> (&'a str, Option<usize>) {
    if let Some(def) = doc.part_def_id(part_id).and_then(|id| doc.part_def(id))
        && let Some(primary) = def.primary_param.as_deref()
        && let Some(val) = doc.resolved_param(part_id, primary)
    {
        return match val {
            ParamValue::Real { raw, .. } => {
                (raw.as_ref(), Some(Arc::as_ptr(raw) as *const () as usize))
            }
            ParamValue::Enum(s) | ParamValue::Text(s) => {
                (s.as_ref(), Some(Arc::as_ptr(s) as *const () as usize))
            }
            ParamValue::Bool(b) => (if *b { "true" } else { "false" }, None),
            ParamValue::Int(n) => {
                scratch.clear();
                let _ = write!(scratch, "{n}");
                (scratch.as_str(), None)
            }
        };
    }
    (
        part.value.as_ref(),
        Some(Arc::as_ptr(&part.value) as *const () as usize),
    )
}

/// Resolves pin `(number, name, role)` at stored pin index `idx` from the authoritative embedded
/// definition (`XD5`, `PD5`, `CK3`), falling back to `sym_def` when unmodelled.
#[inline]
pub(crate) fn resolve_pin_metadata(
    def: Option<&omnia_doc::EmbeddedPartDef>,
    sym_def: Option<&omnia_symbols::SymbolDef>,
    idx: usize,
    interner: &mut Interner,
) -> (Option<StrId>, Option<StrId>, PinRole) {
    if let Some(epin) = def
        .filter(|d| !d.pins.is_empty())
        .and_then(|d| d.pins.get(idx))
    {
        let num = (!epin.number.is_empty()).then(|| interner.intern(&epin.number));
        let name = (!epin.name.is_empty()).then(|| interner.intern(&epin.name));
        (num, name, PinRole::from_doc(epin.role))
    } else if def.is_some_and(|d| !d.pins.is_empty()) {
        (None, None, PinRole::Unspecified)
    } else {
        let num = sym_def
            .and_then(|d| d.pins.get(idx))
            .map(|p| interner.intern(p.number));
        (num, None, PinRole::Unspecified)
    }
}

#[inline]
pub(crate) fn classify_symbol(symbols: &SymbolLibrary, id: SymbolId) -> SymbolClass {
    symbols
        .try_get(id)
        .map_or(SymbolClass::Component, |def| def.class)
}

pub(crate) fn cmp_cd18_net_repr(
    pins_a: &[PinRow],
    labels_a: &[LabelId],
    wire_a: Option<WireSortKey>,
    pins_b: &[PinRow],
    labels_b: &[LabelId],
    wire_b: Option<WireSortKey>,
    key_cols: &PinKeyCols<'_>,
) -> Ordering {
    let group_a = net_group_from_slices(pins_a, labels_a);
    let group_b = net_group_from_slices(pins_b, labels_b);
    group_a.cmp(&group_b).then_with(|| match group_a {
        0 => key_cols.cmp_pins(pins_a[0], pins_b[0]),
        1 => make_label_sort_key(key_cols.doc, labels_a[0])
            .cmp_cd18(&make_label_sort_key(key_cols.doc, labels_b[0])),
        _ => wire_a
            .expect("wire-only net has anchor wire")
            .cmp(&wire_b.expect("wire-only net has anchor wire")),
    })
}

#[inline]
fn net_group_from_slices(pins: &[PinRow], labels: &[LabelId]) -> u8 {
    if !pins.is_empty() {
        0
    } else if !labels.is_empty() {
        1
    } else {
        2
    }
}

impl Circuit {
    #[inline]
    pub(crate) fn pin_key_cols<'a>(&'a self, doc: &'a Doc) -> PinKeyCols<'a> {
        PinKeyCols {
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
        }
    }

    pub(crate) fn cmp_cd18_pin_rows(&self, doc: &Doc, a: PinRow, b: PinRow) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        self.pin_key_cols(doc).cmp_pins(a, b)
    }

    pub(crate) fn cmp_cd18_net_rows(&self, doc: &Doc, a: NetRow, b: NetRow) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let ra = a.index();
        let rb = b.index();
        let pins_a = &self.csr_pin_rows[self.net_pin_ranges[ra].as_usize_range()];
        let pins_b = &self.csr_pin_rows[self.net_pin_ranges[rb].as_usize_range()];
        let labels_a = &self.csr_labels[self.net_label_ranges[ra].as_usize_range()];
        let labels_b = &self.csr_labels[self.net_label_ranges[rb].as_usize_range()];
        let wire_a = if pins_a.is_empty() && labels_a.is_empty() {
            if let Some(&(_, key)) = self.island_anchors.get(&a.0) {
                Some(key)
            } else if let CircuitKey::Wire(wire_id) = self.net_keys[ra] {
                let wire = *doc.wire(wire_id).expect("live anchor wire exists");
                Some(WireSortKey::from_wire(wire_id, wire))
            } else {
                None
            }
        } else {
            None
        };
        let wire_b = if pins_b.is_empty() && labels_b.is_empty() {
            if let Some(&(_, key)) = self.island_anchors.get(&b.0) {
                Some(key)
            } else if let CircuitKey::Wire(wire_id) = self.net_keys[rb] {
                let wire = *doc.wire(wire_id).expect("live anchor wire exists");
                Some(WireSortKey::from_wire(wire_id, wire))
            } else {
                None
            }
        } else {
            None
        };
        let key_cols = self.pin_key_cols(doc);
        cmp_cd18_net_repr(
            pins_a, labels_a, wire_a, pins_b, labels_b, wire_b, &key_cols,
        )
    }
}
