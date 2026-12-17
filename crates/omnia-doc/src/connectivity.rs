//! Incremental geometric and logical connectivity (D2, INV10).
//!
//! Two layers:
//! 1. **Geometric components** over the point map (`Pt -> wire ends, pins and labels`, D2).
//!    Only wires join two points; a pin or label only occupies one, so two abutting pins (or a
//!    pin and a wire end) at the same point share a component. Adding a wire unions the
//!    components at its endpoints (union-by-size) and maintains a per-wire spanning-forest bit
//!    (`context-plan.md` §11.1): wires that join components or extend to a new endpoint are tree
//!    wires, while cycle-closing wires are non-tree. Deleting a non-tree wire returns in O(1)
//!    without search; deleting a tree wire takes an O(1) leaf fast path when an endpoint vanishes,
//!    and otherwise searches along tree edges from both ends (or runs one batched multi-source
//!    search per affected component at transaction commit), promoting a crossing non-tree wire
//!    when a replacement exists or transferring only disconnected pieces.
//! 2. **Logical nets** (`NetId`) over `(Component, LabelText)`. Components carrying the same net
//!    label text share a `NetId`. Label changes and component splits take O(1) fast paths in the
//!    common single-label case and fall back to a label union-find partition of the touched net
//!    only when a net with multiple distinct shorted label texts splits.
//!
//! [`crate::Doc`] owns one and drives it from every insert and remove; [`Connectivity::rebuild`]
//! serves load and is the INV10 test oracle.
//!
//! A [`NetId`] is a handle into the current state only: ids are reused after nets are freed and
//! nets are renumbered when they merge or split. It is valid until the next edit; a holder (for
//! example a net highlight) must re-resolve it from a wire or point after any change.

use std::{borrow::Borrow, cmp::Ordering, collections::VecDeque, mem, sync::Arc};

use rustc_hash::FxHashMap;
use smallvec::{SmallVec, smallvec};

use crate::{
    Label, LabelId, PartId, Pt, Wire, WireId,
    cow::{PagedVec, PtCowMap},
};

/// Identifier of an electrical net (one or more connected components linked by net labels).
///
/// Valid only until the next edit: freed ids are reused and merges and splits renumber nets.
/// Re-resolve it with [`Connectivity::net_of`] or [`Connectivity::net_at`] after any change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NetId(pub u32);

/// A pin, wire or label member of a logical net (`CD2`, `C1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetMember {
    Pin { part: PartId, pin: u32 },
    Wire(WireId),
    Label(LabelId),
}

impl NetMember {
    #[inline]
    const fn sort_key(self) -> (u8, u32, u32) {
        match self {
            Self::Pin { part, pin } => (0, part.0, pin),
            Self::Wire(id) => (1, id.0, 0),
            Self::Label(id) => (2, id.0, 0),
        }
    }
}

impl Ord for NetMember {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

impl PartialOrd for NetMember {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A surviving member whose logical [`NetId`] changed across one transaction (`CD2`, `C1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MovedMember {
    pub member: NetMember,
    pub from: NetId,
    pub to: NetId,
}

/// A post-command logical net whose membership changed, paired with the distinct pre-command
/// nets its surviving members came from (`CD2`, `C1.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetMapping {
    pub net: NetId,
    /// Distinct pre-command `NetId`s in ascending order. Always non-empty; brand-new nets whose
    /// members were all added in this transaction appear only in [`NetDelta::created`].
    pub from: SmallVec<[NetId; 2]>,
}

/// A logical net whose pin, wire and label membership is unchanged across a transaction,
/// paired with its pre-command and post-command [`NetId`]s (`CD2`, `C1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NetRenumber {
    pub from: NetId,
    pub to: NetId,
}

/// Transaction-level logical connectivity delta produced by one `apply`, `undo` or `redo`
/// (`CD2`, `CINV12`, `C1.1`).
///
/// Every list is deterministically sorted and deduplicated:
/// - `retired`: ascending [`NetId`].
/// - `created`: ascending [`NetId`].
/// - `mapping`: ascending `net`, each `from` ascending and deduplicated.
/// - `moved`: ascending [`NetMember`] (pins by `(part, pin)`, wires by id, labels by id).
/// - `labels`: ascending [`LabelId`].
/// - `renumbered`: ascending `from`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetDelta {
    /// Pre-command logical `NetId`s that no longer exist.
    pub retired: Vec<NetId>,
    /// Post-command logical `NetId`s that did not exist before.
    pub created: Vec<NetId>,
    /// Post-command logical nets that gained or lost members and retain at least one surviving
    /// member, paired with the pre-command nets those members came from.
    pub mapping: Vec<NetMapping>,
    /// Surviving pins, wires and labels whose logical net changed (excluding pure `renumbered`
    /// nets and items added or removed by the transaction).
    pub moved: Vec<MovedMember>,
    /// Surviving labels whose text changed across the transaction.
    pub labels: Vec<LabelId>,
    /// Logical nets whose membership is unchanged but whose `NetId` changed.
    pub renumbered: Vec<NetRenumber>,
}

impl NetDelta {
    /// Returns `true` when no logical net membership, `NetId` assignment or label text changed.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.retired.is_empty()
            && self.created.is_empty()
            && self.mapping.is_empty()
            && self.moved.is_empty()
            && self.labels.is_empty()
            && self.renumbered.is_empty()
    }
}

const NET_NONE: u32 = u32::MAX;

/// Reusable scratch state for recording one `Doc` transaction's logical [`NetDelta`].
///
/// Cloning returns an empty recorder so `Doc::fork` copies zero scratch memory.
#[derive(Debug, Default)]
struct DeltaRecorder {
    active: bool,
    tx_gen: u32,
    wire_pre: Vec<(u32, u32)>,
    label_pre: Vec<(u32, u32)>,
    pin_pre: FxHashMap<(PartId, u32), u32>,
    // Generation and original member count. NET_NONE marks a reused free slot;
    // zero marks an appended slot. Every pre-transaction live net has members.
    net_pre: Vec<(u32, u32)>,
    net_slot: Vec<u32>,
    touched_wires: Vec<WireId>,
    touched_labels: Vec<LabelId>,
    touched_pins: Vec<(PartId, u32)>,
    touched_nets: Vec<NetId>,
}

impl Clone for DeltaRecorder {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl DeltaRecorder {
    fn clear(&mut self) {
        self.active = false;
        self.tx_gen = 0;
        self.wire_pre.clear();
        self.label_pre.clear();
        self.pin_pre.clear();
        self.net_pre.clear();
        self.net_slot.clear();
        self.touched_wires.clear();
        self.touched_labels.clear();
        self.touched_pins.clear();
        self.touched_nets.clear();
    }

    fn begin_tx(&mut self) {
        debug_assert!(!self.active, "nested Connectivity transaction");
        let next = self.tx_gen.wrapping_add(1);
        if next == 0 {
            for (g, _) in &mut self.wire_pre {
                *g = 0;
            }
            for (g, _) in &mut self.label_pre {
                *g = 0;
            }
            for (g, _) in &mut self.net_pre {
                *g = 0;
            }
            self.tx_gen = 1;
        } else {
            self.tx_gen = next;
        }
        self.pin_pre.clear();
        self.touched_wires.clear();
        self.touched_labels.clear();
        self.touched_pins.clear();
        self.touched_nets.clear();
        self.active = true;
    }

    fn abort_tx(&mut self) {
        self.active = false;
        self.pin_pre.clear();
        self.touched_wires.clear();
        self.touched_labels.clear();
        self.touched_pins.clear();
        self.touched_nets.clear();
    }

    #[inline]
    fn record_net_before(&mut self, net: NetId, pre_count: u32) {
        let idx = net.0 as usize;
        if idx >= self.net_pre.len() {
            self.net_pre.resize(idx + 1, (0, NET_NONE));
            self.net_slot.resize(idx + 1, 0);
        }
        let slot = &mut self.net_pre[idx];
        if slot.0 != self.tx_gen {
            *slot = (self.tx_gen, pre_count);
            let pos = u32::try_from(self.touched_nets.len()).expect("net count overflow");
            self.net_slot[idx] = pos;
            self.touched_nets.push(net);
        }
    }

    #[inline]
    fn is_net_recorded(&self, net: NetId) -> bool {
        self.net_pre
            .get(net.0 as usize)
            .is_some_and(|&(g, _)| g == self.tx_gen)
    }

    #[inline]
    fn record_wire_before(&mut self, id: WireId, pre_net: Option<NetId>) {
        let idx = id.0 as usize;
        if idx >= self.wire_pre.len() {
            self.wire_pre.resize(idx + 1, (0, NET_NONE));
        }
        let slot = &mut self.wire_pre[idx];
        if slot.0 != self.tx_gen {
            *slot = (self.tx_gen, pre_net.map_or(NET_NONE, |n| n.0));
            self.touched_wires.push(id);
        }
    }

    #[inline]
    fn record_label_before(&mut self, id: LabelId, pre_net: Option<NetId>) {
        let idx = id.0 as usize;
        if idx >= self.label_pre.len() {
            self.label_pre.resize(idx + 1, (0, NET_NONE));
        }
        let slot = &mut self.label_pre[idx];
        if slot.0 != self.tx_gen {
            *slot = (self.tx_gen, pre_net.map_or(NET_NONE, |n| n.0));
            self.touched_labels.push(id);
        }
    }

    #[inline]
    fn record_pin_before(&mut self, part: PartId, pin: u32, pre_net: Option<NetId>) {
        self.pin_pre.entry((part, pin)).or_insert_with(|| {
            self.touched_pins.push((part, pin));
            pre_net.map_or(NET_NONE, |n| n.0)
        });
    }

    fn record_comp_members_before(
        &mut self,
        comp: &Comp,
        points: &PointStore,
        old_net: NetId,
        wires_len: usize,
        labels_len: usize,
    ) {
        let tx_gen = self.tx_gen;
        let net_raw = old_net.0;
        if !comp.wires.is_empty() {
            if comp.wires.len() > 4 {
                if self.wire_pre.len() < wires_len {
                    self.wire_pre.resize(wires_len, (0, NET_NONE));
                }
                self.touched_wires.reserve(comp.wires.len());
                for &wid in &comp.wires {
                    let slot = &mut self.wire_pre[wid.0 as usize];
                    if slot.0 != tx_gen {
                        *slot = (tx_gen, net_raw);
                        self.touched_wires.push(wid);
                    }
                }
            } else {
                for &wid in &comp.wires {
                    let idx = wid.0 as usize;
                    if idx >= self.wire_pre.len() {
                        self.wire_pre.resize(idx + 1, (0, NET_NONE));
                    }
                    let slot = &mut self.wire_pre[idx];
                    if slot.0 != tx_gen {
                        *slot = (tx_gen, net_raw);
                        self.touched_wires.push(wid);
                    }
                }
            }
        }
        if comp.pin_count > 0 || comp.label_total > 0 {
            if comp.label_total > 0 && self.label_pre.len() < labels_len {
                self.label_pre.resize(labels_len, (0, NET_NONE));
            }
            let mut rem_pins = comp.pin_count;
            let mut rem_labels = comp.label_total;
            for &pt_id in &comp.points {
                let slot = &points.slots[pt_id as usize].as_ref().unwrap().1;
                if rem_pins > 0 && !slot.pins.is_empty() {
                    for &(part, pin) in &slot.pins {
                        self.record_pin_before(part, pin, Some(old_net));
                    }
                    rem_pins -= slot.pins.len() as u32;
                }
                if rem_labels > 0 && !slot.labels.is_empty() {
                    for &lid in &slot.labels {
                        let idx = lid.0 as usize;
                        if idx >= self.label_pre.len() {
                            self.label_pre.resize(idx + 1, (0, NET_NONE));
                        }
                        let lslot = &mut self.label_pre[idx];
                        if lslot.0 != tx_gen {
                            *lslot = (tx_gen, net_raw);
                            self.touched_labels.push(lid);
                        }
                    }
                    rem_labels -= slot.labels.len() as u32;
                }
                if rem_pins == 0 && rem_labels == 0 {
                    break;
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct CompId(u32);

/// High bit of [`WireEntry::comp_idx_and_tree`] stores the geometric spanning-forest bit (§11.1).
const WIRE_IN_TREE_BIT: u32 = 1 << 31;
const WIRE_IDX_MASK: u32 = !WIRE_IN_TREE_BIT;

#[derive(Debug, Clone, Copy)]
struct WireEntry {
    wire: Wire,
    comp: CompId,
    comp_idx_and_tree: u32,
    ends: [u32; 2],
}

impl WireEntry {
    #[inline]
    fn new(wire: Wire, comp: CompId, comp_idx: u32, in_tree: bool, ends: [u32; 2]) -> Self {
        assert!(comp_idx <= WIRE_IDX_MASK, "wire count overflow");
        Self {
            wire,
            comp,
            comp_idx_and_tree: comp_idx | if in_tree { WIRE_IN_TREE_BIT } else { 0 },
            ends,
        }
    }

    #[inline]
    fn comp_idx(self) -> u32 {
        self.comp_idx_and_tree & WIRE_IDX_MASK
    }

    #[inline]
    fn set_comp_idx(&mut self, idx: u32) {
        assert!(idx <= WIRE_IDX_MASK, "wire count overflow");
        self.comp_idx_and_tree = (self.comp_idx_and_tree & WIRE_IN_TREE_BIT) | idx;
    }

    #[inline]
    fn set_comp_idx_checked_caller(&mut self, idx: u32) {
        debug_assert!(idx <= WIRE_IDX_MASK, "wire count overflow");
        self.comp_idx_and_tree = (self.comp_idx_and_tree & WIRE_IN_TREE_BIT) | idx;
    }

    #[inline]
    fn in_tree(self) -> bool {
        (self.comp_idx_and_tree & WIRE_IN_TREE_BIT) != 0
    }

    #[inline]
    fn set_in_tree(&mut self, in_tree: bool) {
        if in_tree {
            self.comp_idx_and_tree |= WIRE_IN_TREE_BIT;
        } else {
            self.comp_idx_and_tree &= WIRE_IDX_MASK;
        }
    }
}

#[derive(Debug, Clone)]
struct LabelEntry {
    at: Pt,
    point_id: u32,
    text: Arc<str>,
}

#[derive(Debug, Clone)]
struct PointSlot {
    comp: CompId,
    comp_idx: u32,
    wires: SmallVec<[WireId; 4]>,
    labels: SmallVec<[LabelId; 2]>,
    pins: SmallVec<[(PartId, u32); 2]>,
}

impl PointSlot {
    fn new(comp: CompId, comp_idx: u32) -> Self {
        Self {
            comp,
            comp_idx,
            wires: SmallVec::new(),
            labels: SmallVec::new(),
            pins: SmallVec::new(),
        }
    }

    /// A point stays in the map while any wire end, label or pin occupies it.
    fn is_empty(&self) -> bool {
        self.wires.is_empty() && self.labels.is_empty() && self.pins.is_empty()
    }
}

// Stable internal point slots keep graph traversal off the hash table. These are not
// document IDs: a slot is recycled only after its last incidence has been removed.
#[derive(Debug, Default, Clone)]
struct PointStore {
    index: PtCowMap<u32>,
    slots: PagedVec<Option<(Pt, PointSlot)>>,
    free: Vec<u32>,
}
impl PointStore {
    fn clear(&mut self) {
        self.index.clear();
        self.slots.clear();
        self.free.clear();
    }
    #[cfg(test)]
    fn len(&self) -> usize {
        self.index.len()
    }
    fn keys(&self) -> impl Iterator<Item = &Pt> {
        self.index.keys()
    }
    fn get(&self, at: &Pt) -> Option<&PointSlot> {
        Some(&self.slots[*self.index.get(at)? as usize].as_ref()?.1)
    }
    fn get_mut(&mut self, at: &Pt) -> Option<&mut PointSlot> {
        Some(&mut self.slots[*self.index.get(at)? as usize].as_mut()?.1)
    }
    fn get_mut_with_id(&mut self, at: &Pt) -> Option<(u32, &mut PointSlot)> {
        let id = *self.index.get(at)?;
        Some((id, &mut self.slots[id as usize].as_mut()?.1))
    }
    fn insert(&mut self, at: Pt, slot: PointSlot) -> u32 {
        assert!(!self.index.contains_key(&at));
        let id = if let Some(id) = self.free.pop() {
            self.slots[id as usize] = Some((at, slot));
            id
        } else {
            let id = u32::try_from(self.slots.len()).expect("point slot space exhausted");
            self.slots.push(Some((at, slot)));
            id
        };
        self.index.insert(at, id);
        id
    }
    fn get_or_insert_with(&mut self, at: Pt, make: impl FnOnce() -> PointSlot) -> &mut PointSlot {
        if let Some(&id) = self.index.get(&at) {
            return &mut self.slots[id as usize].as_mut().unwrap().1;
        }
        let id = self.insert(at, make());
        &mut self.slots[id as usize].as_mut().unwrap().1
    }
    fn remove(&mut self, at: &Pt) -> Option<PointSlot> {
        let id = self.index.remove(at)?;
        self.free.push(id);
        Some(self.slots[id as usize].take()?.1)
    }
}
impl std::ops::Index<&Pt> for PointStore {
    type Output = PointSlot;
    fn index(&self, at: &Pt) -> &PointSlot {
        self.get(at).unwrap()
    }
}

/// Deferred geometric and logical split state accumulated inside one `Doc` transaction (§11.1).
///
/// Cloning returns an empty scratch struct so `Doc::fork()` copies zero scratch memory.
#[derive(Debug, Default)]
struct PendingComp {
    seeds: SmallVec<[u32; 4]>,
    /// True only when this component was clean before a single tree-wire removal and no other
    /// edit touched it since; guarantees the two seeds lie in strictly disjoint subtrees of `T_C`.
    disjoint_pair: bool,
}

#[derive(Debug, Default)]
struct PendingSplits {
    comp_gen: u32,
    comp_stamp: Vec<(u32, u32)>,
    dirty_comps: Vec<CompId>,
    dirty_comp_data: Vec<PendingComp>,
    net_gen: u32,
    net_stamp: Vec<u32>,
    dirty_nets: Vec<NetId>,
}

impl Clone for PendingSplits {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PendingSplits {
    fn clear(&mut self) {
        self.comp_gen = 0;
        self.comp_stamp.clear();
        self.dirty_comps.clear();
        self.dirty_comp_data.clear();
        self.net_gen = 0;
        self.net_stamp.clear();
        self.dirty_nets.clear();
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.dirty_comps.is_empty() && self.dirty_nets.is_empty()
    }

    fn reset(&mut self) {
        if !self.dirty_comps.is_empty() {
            let next = self.comp_gen.wrapping_add(1);
            if next == 0 {
                for (g, _) in &mut self.comp_stamp {
                    *g = 0;
                }
                self.comp_gen = 1;
            } else {
                self.comp_gen = next;
            }
            self.dirty_comps.clear();
            self.dirty_comp_data.clear();
        } else if self.comp_gen == 0 {
            self.comp_gen = 1;
        }
        if !self.dirty_nets.is_empty() {
            let next = self.net_gen.wrapping_add(1);
            if next == 0 {
                self.net_stamp.fill(0);
                self.net_gen = 1;
            } else {
                self.net_gen = next;
            }
            self.dirty_nets.clear();
        } else if self.net_gen == 0 {
            self.net_gen = 1;
        }
    }

    #[inline]
    fn comp_slot(&self, cid: CompId) -> Option<usize> {
        if self.dirty_comps.is_empty() {
            return None;
        }
        self.comp_stamp
            .get(cid.0 as usize)
            .and_then(|&(g, pos)| (g == self.comp_gen).then_some(pos as usize))
    }

    #[inline]
    fn is_comp_dirty(&self, cid: CompId) -> bool {
        self.comp_slot(cid).is_some()
    }

    #[inline]
    fn is_net_dirty(&self, nid: NetId) -> bool {
        if self.dirty_nets.is_empty() {
            return false;
        }
        self.net_stamp
            .get(nid.0 as usize)
            .is_some_and(|&g| g == self.net_gen)
    }

    fn record_split_edge(&mut self, cid: CompId, a: u32, b: u32) {
        if let Some(pos) = self.comp_slot(cid) {
            let entry = &mut self.dirty_comp_data[pos];
            entry.seeds.push(a);
            entry.seeds.push(b);
            entry.disjoint_pair = false;
            return;
        }
        let idx = cid.0 as usize;
        if idx >= self.comp_stamp.len() {
            self.comp_stamp.resize(idx + 1, (0, 0));
        }
        let pos = u32::try_from(self.dirty_comps.len()).expect("dirty comp count overflow");
        self.comp_stamp[idx] = (self.comp_gen, pos);
        self.dirty_comps.push(cid);
        self.dirty_comp_data.push(PendingComp {
            seeds: smallvec![a, b],
            disjoint_pair: true,
        });
    }

    fn add_seed_if_dirty(&mut self, cid: CompId, pt_id: u32) {
        if let Some(pos) = self.comp_slot(cid) {
            let entry = &mut self.dirty_comp_data[pos];
            entry.seeds.push(pt_id);
            entry.disjoint_pair = false;
        }
    }

    fn clear_disjoint_if_dirty(&mut self, cid: CompId) {
        if let Some(pos) = self.comp_slot(cid) {
            self.dirty_comp_data[pos].disjoint_pair = false;
        }
    }

    fn discard_comp(&mut self, cid: CompId) {
        if let Some(pos) = self.comp_slot(cid) {
            self.dirty_comp_data[pos].seeds.clear();
            self.dirty_comp_data[pos].disjoint_pair = false;
            self.comp_stamp[cid.0 as usize] = (0, 0);
        }
    }

    fn merge_dirty_comp(&mut self, keep: CompId, drop: CompId) {
        let Some(drop_pos) = self.comp_slot(drop) else {
            self.clear_disjoint_if_dirty(keep);
            return;
        };
        let drop_seeds = mem::take(&mut self.dirty_comp_data[drop_pos].seeds);
        self.dirty_comp_data[drop_pos].disjoint_pair = false;
        if let Some(keep_pos) = self.comp_slot(keep) {
            let entry = &mut self.dirty_comp_data[keep_pos];
            entry.seeds.extend_from_slice(&drop_seeds);
            entry.disjoint_pair = false;
        } else {
            let idx = keep.0 as usize;
            if idx >= self.comp_stamp.len() {
                self.comp_stamp.resize(idx + 1, (0, 0));
            }
            let pos = u32::try_from(self.dirty_comps.len()).expect("dirty comp count overflow");
            self.comp_stamp[idx] = (self.comp_gen, pos);
            self.dirty_comps.push(keep);
            self.dirty_comp_data.push(PendingComp {
                seeds: drop_seeds,
                disjoint_pair: false,
            });
        }
    }

    fn mark_net_dirty(&mut self, nid: NetId) {
        let idx = nid.0 as usize;
        if idx >= self.net_stamp.len() {
            self.net_stamp.resize(idx + 1, 0);
        }
        if self.net_stamp[idx] != self.net_gen {
            self.net_stamp[idx] = self.net_gen;
            self.dirty_nets.push(nid);
        }
    }
}

type LabelCounts = SmallVec<[(Arc<str>, u32); 1]>;

#[derive(Debug, Clone)]
struct Comp {
    net: NetId,
    net_idx: u32,
    points: SmallVec<[u32; 4]>,
    wires: SmallVec<[WireId; 4]>,
    label_counts: LabelCounts,
    pin_count: u32,
    label_total: u32,
}

impl Comp {
    #[inline]
    fn member_count(&self) -> u32 {
        u32::try_from(self.wires.len()).expect("wire count overflow")
            + self.pin_count
            + self.label_total
    }
}

#[derive(Debug, Clone)]
struct Net {
    comps: SmallVec<[CompId; 4]>,
    label_counts: LabelCounts,
    member_count: u32,
}

#[derive(Debug, Default)]
struct MultiSplitScratch {
    frontiers: Vec<Vec<u32>>,
    cursors: Vec<usize>,
    candidates: Vec<Vec<(WireId, u32)>>,
    cand_cursors: Vec<usize>,
    parent: Vec<u32>,
    group_pending: Vec<u32>,
    group_members: Vec<SmallVec<[u32; 2]>>,
    in_queue: Vec<bool>,
    curr_round: Vec<u32>,
    next_round: Vec<u32>,
    pieces: Vec<Vec<u32>>,
}

impl MultiSplitScratch {
    fn clear(&mut self) {
        for v in &mut self.frontiers {
            v.clear();
        }
        self.cursors.clear();
        for v in &mut self.candidates {
            v.clear();
        }
        self.cand_cursors.clear();
        self.parent.clear();
        self.group_pending.clear();
        for v in &mut self.group_members {
            v.clear();
        }
        self.in_queue.clear();
        self.curr_round.clear();
        self.next_round.clear();
        for v in &mut self.pieces {
            v.clear();
        }
    }
}

/// Incremental schematic connectivity over wires, part pins and net labels (D2, INV10).
///
/// Each live wire belongs to a geometric connected component over the points its ends, pins and
/// labels occupy, and geometric components sharing any net label text belong to the same
/// [`NetId`].
#[derive(Debug, Default)]
pub struct Connectivity {
    wires: PagedVec<Option<WireEntry>>,
    labels: Vec<Option<LabelEntry>>,
    /// World pin positions per part, indexed by part id.
    parts: PagedVec<Option<SmallVec<[Pt; 4]>>>,
    points: PointStore,
    comps: PagedVec<Option<Comp>>,
    free_comps: Vec<u32>,
    nets: PagedVec<Option<Net>>,
    free_nets: Vec<u32>,
    live_nets: usize,
    label_nets: FxHashMap<Arc<str>, NetId>,
    visit_gen: u32,
    point_visited: Vec<u32>,
    split_frontiers: [Vec<u32>; 2],
    split_candidates: [Vec<(WireId, u32)>; 2],
    multi_scratch: MultiSplitScratch,
    pending: PendingSplits,
    delta: DeltaRecorder,
}

impl Clone for Connectivity {
    fn clone(&self) -> Self {
        debug_assert!(
            self.pending.is_empty(),
            "cannot clone Connectivity with pending transaction splits"
        );
        Self {
            wires: self.wires.clone(),
            labels: self.labels.clone(),
            parts: self.parts.clone(),
            points: self.points.clone(),
            comps: self.comps.clone(),
            free_comps: self.free_comps.clone(),
            nets: self.nets.clone(),
            free_nets: self.free_nets.clone(),
            live_nets: self.live_nets,
            label_nets: self.label_nets.clone(),
            visit_gen: 0,
            // Scratch buffers stay empty on fork so cloning copies zero scratch capacity.
            point_visited: Vec::new(),
            split_frontiers: [Vec::new(), Vec::new()],
            split_candidates: [Vec::new(), Vec::new()],
            multi_scratch: MultiSplitScratch::default(),
            pending: PendingSplits::default(),
            delta: DeltaRecorder::default(),
        }
    }
}

impl Connectivity {
    /// Creates an empty connectivity tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Removes all wires, labels, components, and nets while retaining allocated table capacity.
    pub fn clear(&mut self) {
        self.wires.clear();
        self.labels.clear();
        self.parts.clear();
        self.points.clear();
        self.comps.clear();
        self.free_comps.clear();
        self.nets.clear();
        self.free_nets.clear();
        self.live_nets = 0;
        self.label_nets.clear();
        self.visit_gen = 0;
        self.point_visited.clear();
        for frontier in &mut self.split_frontiers {
            frontier.clear();
        }
        for candidates in &mut self.split_candidates {
            candidates.clear();
        }
        self.multi_scratch.clear();
        self.pending.clear();
        self.delta.clear();
    }

    pub(crate) fn begin_tx(&mut self) {
        self.delta.begin_tx();
        self.pending.reset();
    }

    /// Restore transaction-entry net handles after all document inverses have run.
    /// Inverses also record their touches, since they can reuse previously untouched slots.
    pub(crate) fn rollback_tx(&mut self) {
        self.flush_pending();
        let delta = &self.delta;
        let wires = delta
            .touched_wires
            .iter()
            .map(|&id| (delta.wire_pre[id.0 as usize].1, self.net_of(id)));
        let pins = delta
            .touched_pins
            .iter()
            .map(|&(part, pin)| (delta.pin_pre[&(part, pin)], self.net_of_pin(part, pin)));
        let labels = delta
            .touched_labels
            .iter()
            .map(|&id| (delta.label_pre[id.0 as usize].1, self.net_of_label(id)));
        let mut original_ids = FxHashMap::default();
        for (before, after) in wires.chain(pins).chain(labels) {
            if let Some(after) = after.filter(|_| before != NET_NONE) {
                let before = NetId(before);
                let old = original_ids.insert(after, before);
                assert!(
                    old.is_none_or(|old| old == before),
                    "conflicting original net handles"
                );
            }
        }

        // Take all displaced nets before writing their destinations, including swaps.
        let displaced: Vec<_> = original_ids
            .into_iter()
            .filter(|(after, before)| after != before)
            .map(|(after, before)| (before, self.nets[after.0 as usize].take().unwrap()))
            .collect();
        for (before, net) in displaced {
            for &comp in &net.comps {
                self.comps[comp.0 as usize].as_mut().unwrap().net = before;
            }
            for (text, _) in &net.label_counts {
                *self.label_nets.get_mut(text).unwrap() = before;
            }
            let slot = &mut self.nets[before.0 as usize];
            assert!(slot.is_none(), "original net slot is occupied");
            *slot = Some(net);
        }

        // Original free slots are first touched in pop order. The untouched prefix
        // stays in order even when intermediate frees and allocations interleave.
        self.free_nets
            .retain(|&id| !delta.is_net_recorded(NetId(id)));
        let mut original_len = self.nets.len();
        for &id in delta.touched_nets.iter().rev() {
            match delta.net_pre[id.0 as usize].1 {
                NET_NONE => self.free_nets.push(id.0),
                0 => original_len = original_len.min(id.0 as usize),
                _ => {}
            }
        }
        self.nets.truncate(original_len);
        self.delta.abort_tx();
    }

    #[inline]
    fn net_of_label(&self, id: LabelId) -> Option<NetId> {
        let entry = self.labels.get(id.0 as usize)?.as_ref()?;
        let slot = &self.points.slots[entry.point_id as usize].as_ref()?.1;
        let comp = self.comps[slot.comp.0 as usize].as_ref()?;
        Some(comp.net)
    }

    #[inline]
    fn net_of_pin(&self, part: PartId, pin: u32) -> Option<NetId> {
        let pins = self.parts.get(part.0 as usize)?.as_ref()?;
        let &at = pins.get(pin as usize)?;
        self.net_at(at)
    }

    /// Finalises the active transaction and builds the canonical [`NetDelta`] (`CD2`, `CINV12`).
    pub(crate) fn finish_tx(&mut self, changed_labels: Vec<LabelId>) -> NetDelta {
        debug_assert!(self.delta.active, "finish_tx without begin_tx");
        self.flush_pending();
        self.delta.active = false;

        if self.delta.touched_nets.is_empty()
            && self.delta.touched_wires.is_empty()
            && self.delta.touched_labels.is_empty()
            && self.delta.touched_pins.is_empty()
        {
            return NetDelta {
                labels: changed_labels,
                ..NetDelta::default()
            };
        }

        #[derive(Clone, Copy)]
        struct NetStats {
            net: NetId,
            pre_count: Option<u32>,
            post_count: Option<u32>,
            removed_from: u32,
            added_to: u32,
            moved_out: u32,
            moved_in: u32,
        }

        let k = self.delta.touched_nets.len();
        let mut stats: SmallVec<[NetStats; 4]> = SmallVec::with_capacity(k);
        for &net in &self.delta.touched_nets {
            let pre_raw = self.delta.net_pre[net.0 as usize].1;
            let pre_count = (pre_raw != NET_NONE && pre_raw != 0).then_some(pre_raw);
            let post_count = self
                .nets
                .get(net.0 as usize)
                .and_then(|s| s.as_ref())
                .map(|n| n.member_count);
            stats.push(NetStats {
                net,
                pre_count,
                post_count,
                removed_from: 0,
                added_to: 0,
                moved_out: 0,
                moved_in: 0,
            });
        }

        // Accumulate surviving-member transition counts `(pre_idx, post_idx) -> count` with a
        // 1-entry hot cache (covers single-split and single-merge runs with zero hashing).
        let mut last_pair: (u32, u32) = (u32::MAX, u32::MAX);
        let mut last_count: u32 = 0;
        let mut pair_list: SmallVec<[(u32, u32, u32); 4]> = SmallVec::new();
        let mut pair_map: Option<FxHashMap<(u32, u32), usize>> = None;

        let flush_pair = |pair: (u32, u32),
                          count: u32,
                          list: &mut SmallVec<[(u32, u32, u32); 4]>,
                          map: &mut Option<FxHashMap<(u32, u32), usize>>| {
            if count == 0 {
                return;
            }
            if let Some(m) = map.as_mut() {
                if let Some(&idx) = m.get(&pair) {
                    list[idx].2 += count;
                } else {
                    let idx = list.len();
                    list.push((pair.0, pair.1, count));
                    m.insert(pair, idx);
                }
                return;
            }
            if let Some(entry) = list
                .iter_mut()
                .find(|(a, b, _)| *a == pair.0 && *b == pair.1)
            {
                entry.2 += count;
                return;
            }
            list.push((pair.0, pair.1, count));
            if list.len() >= 8 {
                let mut m = FxHashMap::default();
                m.reserve(list.len() * 2);
                for (i, &(a, b, _)) in list.iter().enumerate() {
                    m.insert((a, b), i);
                }
                *map = Some(m);
            }
        };

        // Sort touched member lists by their canonical keys so `raw_moved` is built already sorted.
        // Zero-allocation nearly-sorted fast path handles `swap_remove` displacements and
        // appended tails in linear time, falling back to `sort_unstable_by_key` otherwise.
        sort_mostly_sorted_by_key(&mut self.delta.touched_pins, |&(p, i)| (p.0, i));
        sort_mostly_sorted_by_key(&mut self.delta.touched_wires, |w| w.0);
        sort_mostly_sorted_by_key(&mut self.delta.touched_labels, |l| l.0);

        let mut raw_moved: Vec<MovedMember> = Vec::new();
        let total_touched = self.delta.touched_pins.len()
            + self.delta.touched_wires.len()
            + self.delta.touched_labels.len();
        if total_touched > 64 {
            raw_moved.reserve(total_touched);
        }

        macro_rules! record_member_transition {
            ($member:expr, $pre_raw:expr, $post:expr) => {{
                let pre = ($pre_raw != NET_NONE).then_some(NetId($pre_raw));
                let post = $post;
                match (pre, post) {
                    (None, None) => {}
                    (None, Some(b)) => {
                        debug_assert!(self.delta.is_net_recorded(b));
                        let b_idx = self.delta.net_slot[b.0 as usize] as usize;
                        stats[b_idx].added_to += 1;
                    }
                    (Some(a), None) => {
                        debug_assert!(self.delta.is_net_recorded(a));
                        let a_idx = self.delta.net_slot[a.0 as usize] as usize;
                        stats[a_idx].removed_from += 1;
                    }
                    (Some(a), Some(b)) if a == b => {}
                    (Some(a), Some(b)) => {
                        debug_assert!(self.delta.is_net_recorded(a));
                        debug_assert!(self.delta.is_net_recorded(b));
                        let a_idx = self.delta.net_slot[a.0 as usize];
                        let b_idx = self.delta.net_slot[b.0 as usize];
                        stats[a_idx as usize].moved_out += 1;
                        stats[b_idx as usize].moved_in += 1;
                        if (a_idx, b_idx) == last_pair {
                            last_count += 1;
                        } else {
                            flush_pair(last_pair, last_count, &mut pair_list, &mut pair_map);
                            last_pair = (a_idx, b_idx);
                            last_count = 1;
                        }
                        raw_moved.push(MovedMember {
                            member: $member,
                            from: a,
                            to: b,
                        });
                    }
                }
            }};
        }

        for i in 0..self.delta.touched_pins.len() {
            let (part, pin) = self.delta.touched_pins[i];
            let pre_raw = self.delta.pin_pre[&(part, pin)];
            let post = self.net_of_pin(part, pin);
            record_member_transition!(NetMember::Pin { part, pin }, pre_raw, post);
        }

        let mut last_comp: Option<(CompId, NetId)> = None;
        for i in 0..self.delta.touched_wires.len() {
            let wid = self.delta.touched_wires[i];
            let pre_raw = self.delta.wire_pre[wid.0 as usize].1;
            let post = self
                .wires
                .get(wid.0 as usize)
                .and_then(|s| *s)
                .map(|entry| {
                    if let Some((lc, ln)) = last_comp
                        && lc == entry.comp
                    {
                        ln
                    } else {
                        let net = self.comps[entry.comp.0 as usize].as_ref().unwrap().net;
                        last_comp = Some((entry.comp, net));
                        net
                    }
                });
            record_member_transition!(NetMember::Wire(wid), pre_raw, post);
        }

        for i in 0..self.delta.touched_labels.len() {
            let lid = self.delta.touched_labels[i];
            let pre_raw = self.delta.label_pre[lid.0 as usize].1;
            let post = self.net_of_label(lid);
            record_member_transition!(NetMember::Label(lid), pre_raw, post);
        }

        flush_pair(last_pair, last_count, &mut pair_list, &mut pair_map);

        let mut is_unchanged_pre: SmallVec<[bool; 4]> = smallvec![false; k];
        let mut is_unchanged_post: SmallVec<[bool; 4]> = smallvec![false; k];
        let mut is_staying: SmallVec<[bool; 4]> = smallvec![false; k];

        // Classify same-id nets (`a == b`).
        for (i, s) in stats.iter().enumerate() {
            if let (Some(pre_c), Some(post_c)) = (s.pre_count, s.post_count) {
                debug_assert!(
                    s.removed_from + s.moved_out <= pre_c,
                    "net {:?} lost more members ({} + {}) than pre_count {}",
                    s.net,
                    s.removed_from,
                    s.moved_out,
                    pre_c
                );
                let stayed = pre_c - s.removed_from - s.moved_out;
                debug_assert_eq!(
                    stayed + s.added_to + s.moved_in,
                    post_c,
                    "member conservation mismatch on net {:?}",
                    s.net
                );
                if s.removed_from == 0 && s.moved_out == 0 && s.added_to == 0 && s.moved_in == 0 {
                    is_unchanged_pre[i] = true;
                    is_unchanged_post[i] = true;
                } else if stayed > 0 {
                    is_staying[i] = true;
                }
            }
        }

        // Classify pure renumbers (`Pre[a] == Post[b]` with `a != b`).
        let mut renumbered = Vec::new();
        for &(pre_idx, post_idx, count) in &pair_list {
            let pre_s = &stats[pre_idx as usize];
            let post_s = &stats[post_idx as usize];
            if let (Some(pre_c), Some(post_c)) = (pre_s.pre_count, post_s.post_count)
                && count == pre_c
                && pre_c == post_c
            {
                debug_assert!(!is_staying[pre_idx as usize] && !is_staying[post_idx as usize]);
                is_unchanged_pre[pre_idx as usize] = true;
                is_unchanged_post[post_idx as usize] = true;
                renumbered.push(NetRenumber {
                    from: pre_s.net,
                    to: post_s.net,
                });
            }
        }
        renumbered.sort_unstable_by_key(|r| r.from);

        // Members of purely renumbered nets are reported via `renumbered`, not `moved`.
        if !renumbered.is_empty() {
            let net_slot = &self.delta.net_slot;
            raw_moved.retain(|m| !is_unchanged_pre[net_slot[m.from.0 as usize] as usize]);
        }

        let mut retired = Vec::new();
        let mut created = Vec::new();
        for (i, s) in stats.iter().enumerate() {
            if s.pre_count.is_some() && !is_unchanged_pre[i] && !is_staying[i] {
                retired.push(s.net);
            }
            if s.post_count.is_some() && !is_unchanged_post[i] && !is_staying[i] {
                created.push(s.net);
            }
        }
        retired.sort_unstable();
        created.sort_unstable();

        // Build `mapping`: every changed post-command net with >= 1 surviving pre-command source.
        let mut post_sources: SmallVec<[SmallVec<[NetId; 2]>; 4]> = smallvec![SmallVec::new(); k];
        for (i, &stay) in is_staying.iter().enumerate() {
            if stay {
                post_sources[i].push(stats[i].net);
            }
        }
        for &(pre_idx, post_idx, count) in &pair_list {
            if count > 0 && !is_unchanged_post[post_idx as usize] {
                post_sources[post_idx as usize].push(stats[pre_idx as usize].net);
            }
        }
        let mut mapping = Vec::new();
        for (i, mut from) in post_sources.into_iter().enumerate() {
            if stats[i].post_count.is_some() && !is_unchanged_post[i] && !from.is_empty() {
                from.sort_unstable();
                from.dedup();
                mapping.push(NetMapping {
                    net: stats[i].net,
                    from,
                });
            }
        }
        mapping.sort_unstable_by_key(|m| m.net);

        NetDelta {
            retired,
            created,
            mapping,
            moved: raw_moved,
            labels: changed_labels,
            renumbered,
        }
    }

    /// Number of currently live nets (including label-only single-point nets with no wires yet).
    pub fn net_count(&self) -> usize {
        debug_assert!(self.pending.is_empty(), "query during pending transaction");
        self.live_nets
    }

    /// Returns the [`NetId`] of a live wire, or `None` if `wire` is not registered.
    pub fn net_of(&self, wire: WireId) -> Option<NetId> {
        debug_assert!(self.pending.is_empty(), "query during pending transaction");
        let entry = self.wires.get(wire.0 as usize)?.as_ref()?;
        let comp = self.comps[entry.comp.0 as usize]
            .as_ref()
            .expect("live wire points to freed component");
        Some(comp.net)
    }

    /// Returns the [`NetId`] at `at` if any wire end, pin or label sits there.
    pub fn net_at(&self, at: Pt) -> Option<NetId> {
        debug_assert!(self.pending.is_empty(), "query during pending transaction");
        let slot = self.points.get(&at)?;
        let comp = self.comps[slot.comp.0 as usize]
            .as_ref()
            .expect("live point points to freed component");
        Some(comp.net)
    }

    /// The labels whose point is exactly `at`, read from the point store; empty when none.
    /// Order is unspecified (removal reorders it). Read-only: the store is kept current by
    /// `add_label` and `remove_label` on every insert, remove, move, undo, redo and load.
    pub(crate) fn labels_at(&self, at: Pt) -> &[LabelId] {
        self.points
            .get(&at)
            .map_or(&[], |slot| slot.labels.as_slice())
    }

    /// Replaces `out` with every live wire in `net`. Order is unspecified.
    ///
    /// Allocates nothing when `out` already has enough capacity for the result.
    pub fn net_wires(&self, net: NetId, out: &mut Vec<WireId>) {
        debug_assert!(self.pending.is_empty(), "query during pending transaction");
        out.clear();
        let Some(Some(net_data)) = self.nets.get(net.0 as usize) else {
            return;
        };
        for &cid in &net_data.comps {
            let comp = self.comps[cid.0 as usize]
                .as_ref()
                .expect("live net lists freed component");
            out.extend_from_slice(&comp.wires);
        }
    }

    /// Replaces `out` with the distinct net label texts carried by `net`. Order is unspecified.
    pub fn net_labels(&self, net: NetId, out: &mut Vec<Arc<str>>) {
        debug_assert!(self.pending.is_empty(), "query during pending transaction");
        out.clear();
        let Some(Some(net_data)) = self.nets.get(net.0 as usize) else {
            return;
        };
        for (text, _) in &net_data.label_counts {
            out.push(Arc::clone(text));
        }
    }

    /// Rebuilds connectivity from scratch from live wires, live labels and the world pin
    /// positions of live parts.
    ///
    /// Used after load and as the INV10 property-test oracle. Implemented with an independent
    /// from-scratch BFS rather than calling [`Self::add_wire`]/[`Self::add_label`].
    pub fn rebuild<W, L, LB>(wires: W, labels: L) -> Self
    where
        W: IntoIterator<Item = (WireId, Wire)>,
        L: IntoIterator<Item = (LabelId, LB)>,
        LB: Borrow<Label>,
    {
        Self::rebuild_with_parts(wires, labels, std::iter::empty::<(PartId, Vec<Pt>)>())
    }

    pub fn rebuild_with_parts<W, L, LB, P, PB>(wires: W, labels: L, parts: P) -> Self
    where
        W: IntoIterator<Item = (WireId, Wire)>,
        L: IntoIterator<Item = (LabelId, LB)>,
        LB: Borrow<Label>,
        P: IntoIterator<Item = (PartId, PB)>,
        PB: AsRef<[Pt]>,
    {
        let mut conn = Self::new();
        let blank = || PointSlot::new(CompId(0), 0);

        for (id, wire) in wires {
            assert!(
                wire.a != wire.b && (wire.a.x == wire.b.x || wire.a.y == wire.b.y),
                "invalid wire"
            );
            let idx = id.0 as usize;
            if idx >= conn.wires.len() {
                conn.wires.resize_with(idx + 1, || None);
            }
            assert!(
                conn.wires[idx].is_none(),
                "duplicate WireId {:?} in Connectivity::rebuild",
                id
            );
            conn.wires[idx] = Some(WireEntry::new(wire, CompId(0), 0, false, [0; 2]));
            conn.points.get_or_insert_with(wire.a, blank).wires.push(id);
            if wire.b != wire.a {
                conn.points.get_or_insert_with(wire.b, blank).wires.push(id);
            }
        }

        for (id, label_ref) in labels {
            let label = label_ref.borrow();
            let idx = id.0 as usize;
            if idx >= conn.labels.len() {
                conn.labels.resize_with(idx + 1, || None);
            }
            assert!(
                conn.labels[idx].is_none(),
                "duplicate LabelId {:?} in Connectivity::rebuild",
                id
            );
            conn.points
                .get_or_insert_with(label.at, blank)
                .labels
                .push(id);
            let point_id = conn.points.index[&label.at];
            conn.labels[idx] = Some(LabelEntry {
                at: label.at,
                point_id,
                text: Arc::clone(&label.text),
            });
        }

        for (id, pins) in parts {
            let pins = pins.as_ref();
            let idx = id.0 as usize;
            if idx >= conn.parts.len() {
                conn.parts.resize_with(idx + 1, || None);
            }
            assert!(
                conn.parts[idx].is_none(),
                "duplicate PartId {:?} in Connectivity::rebuild",
                id
            );
            conn.parts[idx] = Some(SmallVec::from_slice(pins));
            for (pin, &at) in pins.iter().enumerate() {
                let pin = u32::try_from(pin).expect("pin index overflow");
                conn.points
                    .get_or_insert_with(at, blank)
                    .pins
                    .push((id, pin));
            }
        }

        for entry in conn.wires.iter_mut().flatten() {
            entry.ends = [
                conn.points.index[&entry.wire.a],
                conn.points.index[&entry.wire.b],
            ];
        }

        // Phase 1: from-scratch BFS over sorted occupied points to discover geometric components
        // deterministically and build an exact spanning tree (`in_tree`) per component (§11.1).
        let mut all_pts: Vec<Pt> = conn.points.keys().copied().collect();
        all_pts.sort_unstable_by_key(|p| (p.x, p.y));
        conn.point_visited.resize(conn.points.slots.len(), 0);
        let stamp = 1u32;
        conn.visit_gen = stamp;
        let mut label_to_comps: FxHashMap<Arc<str>, Vec<CompId>> = FxHashMap::default();
        let mut pt_queue: Vec<u32> = Vec::new();

        for start_pt in all_pts {
            let start_id = conn.points.index[&start_pt] as usize;
            if conn.point_visited[start_id] == stamp {
                continue;
            }
            let comp_id = CompId(u32::try_from(conn.comps.len()).expect("component id overflow"));
            let mut comp_pts = SmallVec::new();
            let mut comp_wires = SmallVec::new();
            let mut comp_labels = LabelCounts::new();
            let mut comp_pin_count = 0u32;
            let mut comp_label_total = 0u32;

            conn.point_visited[start_id] = stamp;
            pt_queue.clear();
            pt_queue.push(start_id as u32);
            let mut q_head = 0usize;

            while q_head < pt_queue.len() {
                let p_id = pt_queue[q_head];
                q_head += 1;
                let comp_pt_idx = u32::try_from(comp_pts.len()).expect("point count overflow");
                comp_pts.push(p_id);

                let slot = &mut conn.points.slots[p_id as usize].as_mut().unwrap().1;
                slot.comp = comp_id;
                slot.comp_idx = comp_pt_idx;
                comp_pin_count += u32::try_from(slot.pins.len()).expect("pin count overflow");
                comp_label_total += u32::try_from(slot.labels.len()).expect("label count overflow");
                for &lid in &slot.labels {
                    let text = &conn.labels[lid.0 as usize].as_ref().unwrap().text;
                    inc_label_count(&mut comp_labels, text, 1);
                }

                for &wid in &slot.wires {
                    let w_entry = conn.wires[wid.0 as usize].as_mut().unwrap();
                    if w_entry.ends[0] == p_id {
                        let w_idx = u32::try_from(comp_wires.len()).expect("wire count overflow");
                        comp_wires.push(wid);
                        w_entry.comp = comp_id;
                        w_entry.set_comp_idx(w_idx);
                    }
                    let other_id = if w_entry.ends[0] == p_id {
                        w_entry.ends[1]
                    } else {
                        w_entry.ends[0]
                    };
                    if other_id != p_id && conn.point_visited[other_id as usize] != stamp {
                        conn.point_visited[other_id as usize] = stamp;
                        w_entry.set_in_tree(true);
                        pt_queue.push(other_id);
                    }
                }
            }

            for (text, _) in &comp_labels {
                label_to_comps
                    .entry(Arc::clone(text))
                    .or_default()
                    .push(comp_id);
            }

            conn.comps.push(Some(Comp {
                net: NetId(0),
                net_idx: 0,
                points: comp_pts,
                wires: comp_wires,
                label_counts: comp_labels,
                pin_count: comp_pin_count,
                label_total: comp_label_total,
            }));
        }

        // Phase 2: from-scratch BFS over (Comp, LabelText) to discover logical nets.
        let num_comps = conn.comps.len();
        let mut comp_visited = vec![false; num_comps];
        let mut label_visited: FxHashMap<Arc<str>, bool> = FxHashMap::default();
        let mut comp_queue = VecDeque::new();

        for start_idx in 0..num_comps {
            if comp_visited[start_idx] {
                continue;
            }
            let net_id = NetId(u32::try_from(conn.nets.len()).expect("net id overflow"));
            let mut net_comps = SmallVec::new();
            let mut net_labels = LabelCounts::new();
            let mut net_member_count = 0u32;

            comp_visited[start_idx] = true;
            comp_queue.push_back(CompId(start_idx as u32));

            while let Some(cid) = comp_queue.pop_front() {
                let net_idx = u32::try_from(net_comps.len()).expect("net comp overflow");
                net_comps.push(cid);
                let comp = conn.comps[cid.0 as usize].as_mut().unwrap();
                comp.net = net_id;
                comp.net_idx = net_idx;
                net_member_count += comp.member_count();

                for (text, count) in &comp.label_counts {
                    inc_label_count(&mut net_labels, text, *count);
                    let seen = label_visited.entry(Arc::clone(text)).or_insert(false);
                    if !*seen {
                        *seen = true;
                        if let Some(adj) = label_to_comps.get(text) {
                            for &other_cid in adj {
                                if !comp_visited[other_cid.0 as usize] {
                                    comp_visited[other_cid.0 as usize] = true;
                                    comp_queue.push_back(other_cid);
                                }
                            }
                        }
                    }
                }
            }

            for (text, _) in &net_labels {
                conn.label_nets.insert(Arc::clone(text), net_id);
            }
            conn.nets.push(Some(Net {
                comps: net_comps,
                label_counts: net_labels,
                member_count: net_member_count,
            }));
            conn.live_nets += 1;
        }

        conn
    }

    /// Registers `id` connecting `wire.a` and `wire.b`.
    ///
    /// If `id` is already present, the previous wire is removed first.
    pub fn add_wire(&mut self, id: WireId, wire: Wire) {
        assert!(
            wire.a != wire.b && (wire.a.x == wire.b.x || wire.a.y == wire.b.y),
            "invalid wire"
        );
        if self
            .wires
            .get(id.0 as usize)
            .and_then(|e| e.as_ref())
            .is_some()
        {
            self.remove_wire(id);
        }

        if self.delta.active {
            self.delta.record_wire_before(id, None);
        }

        let idx = id.0 as usize;
        if idx >= self.wires.len() {
            self.wires.resize_with(idx + 1, || None);
        }

        let end_a = self.points.index.get(&wire.a).copied();
        let end_b = if wire.b == wire.a {
            end_a
        } else {
            self.points.index.get(&wire.b).copied()
        };
        let comp_a = end_a.map(|pt_id| self.points.slots[pt_id as usize].as_ref().unwrap().1.comp);
        let comp_b = end_b.map(|pt_id| self.points.slots[pt_id as usize].as_ref().unwrap().1.comp);

        let (target_comp, ends, in_tree) = match (comp_a, comp_b) {
            (None, None) => {
                // Brand new component (2 points, 1 tree wire, 0 labels) and singleton net.
                let comp_id = self.alloc_comp(Comp {
                    net: NetId(0),
                    net_idx: 0,
                    points: SmallVec::new(),
                    wires: smallvec![id],
                    label_counts: LabelCounts::new(),
                    pin_count: 0,
                    label_total: 0,
                });
                let net_id = self.alloc_net(Net {
                    comps: smallvec![comp_id],
                    label_counts: LabelCounts::new(),
                    member_count: 1,
                });
                self.comps[comp_id.0 as usize].as_mut().unwrap().net = net_id;

                let a_id = self.points.insert(
                    wire.a,
                    PointSlot {
                        wires: smallvec![id],
                        ..PointSlot::new(comp_id, 0)
                    },
                );
                let b_id = if wire.b != wire.a {
                    self.points.insert(
                        wire.b,
                        PointSlot {
                            wires: smallvec![id],
                            ..PointSlot::new(comp_id, 1)
                        },
                    )
                } else {
                    a_id
                };
                self.comps[comp_id.0 as usize].as_mut().unwrap().points = smallvec![a_id, b_id];
                self.wires[idx] = Some(WireEntry::new(wire, comp_id, 0, true, [a_id, b_id]));
                return;
            }
            (Some(ca), None) => {
                // Extend `ca` with `wire.b` (previously unoccupied -> tree wire).
                let a_id = end_a.unwrap();
                self.points.slots[a_id as usize]
                    .as_mut()
                    .unwrap()
                    .1
                    .wires
                    .push(id);
                let comp = self.comps[ca.0 as usize].as_mut().unwrap();
                let net_id = comp.net;
                let pt_idx = u32::try_from(comp.points.len()).expect("point count overflow");
                let w_idx = u32::try_from(comp.wires.len()).expect("wire count overflow");
                comp.wires.push(id);
                if self.delta.active {
                    let mc = self.nets[net_id.0 as usize].as_ref().unwrap().member_count;
                    self.delta.record_net_before(net_id, mc);
                    self.pending.clear_disjoint_if_dirty(ca);
                }
                self.nets[net_id.0 as usize].as_mut().unwrap().member_count += 1;

                let b_id = self.points.insert(
                    wire.b,
                    PointSlot {
                        wires: smallvec![id],
                        ..PointSlot::new(ca, pt_idx)
                    },
                );
                self.comps[ca.0 as usize]
                    .as_mut()
                    .unwrap()
                    .points
                    .push(b_id);
                self.wires[idx] = Some(WireEntry::new(wire, ca, w_idx, true, [a_id, b_id]));
                return;
            }
            (None, Some(cb)) => {
                // Extend `cb` with `wire.a` (previously unoccupied -> tree wire).
                let b_id = end_b.unwrap();
                self.points.slots[b_id as usize]
                    .as_mut()
                    .unwrap()
                    .1
                    .wires
                    .push(id);
                let comp = self.comps[cb.0 as usize].as_mut().unwrap();
                let net_id = comp.net;
                let pt_idx = u32::try_from(comp.points.len()).expect("point count overflow");
                let w_idx = u32::try_from(comp.wires.len()).expect("wire count overflow");
                comp.wires.push(id);
                if self.delta.active {
                    let mc = self.nets[net_id.0 as usize].as_ref().unwrap().member_count;
                    self.delta.record_net_before(net_id, mc);
                    self.pending.clear_disjoint_if_dirty(cb);
                }
                self.nets[net_id.0 as usize].as_mut().unwrap().member_count += 1;

                let a_id = self.points.insert(
                    wire.a,
                    PointSlot {
                        wires: smallvec![id],
                        ..PointSlot::new(cb, pt_idx)
                    },
                );
                self.comps[cb.0 as usize]
                    .as_mut()
                    .unwrap()
                    .points
                    .push(a_id);
                self.wires[idx] = Some(WireEntry::new(wire, cb, w_idx, true, [a_id, b_id]));
                return;
            }
            (Some(ca), Some(cb)) => {
                let a_id = end_a.unwrap();
                let b_id = end_b.unwrap();
                self.points.slots[a_id as usize]
                    .as_mut()
                    .unwrap()
                    .1
                    .wires
                    .push(id);
                if b_id != a_id {
                    self.points.slots[b_id as usize]
                        .as_mut()
                        .unwrap()
                        .1
                        .wires
                        .push(id);
                }
                if ca == cb {
                    // Closes a cycle (or bridges subtrees of a dirty component; flush promotes
                    // if needed). Keep `in_tree = false` so `T_C` remains strictly acyclic.
                    if self.delta.active {
                        self.pending.clear_disjoint_if_dirty(ca);
                    }
                    (ca, [a_id, b_id], false)
                } else {
                    (self.union_comps(ca, cb), [a_id, b_id], true)
                }
            }
        };

        let comp = self.comps[target_comp.0 as usize].as_mut().unwrap();
        let net_id = comp.net;
        let w_idx = u32::try_from(comp.wires.len()).expect("wire count overflow");
        comp.wires.push(id);
        if self.delta.active {
            let mc = self.nets[net_id.0 as usize].as_ref().unwrap().member_count;
            self.delta.record_net_before(net_id, mc);
        }
        self.nets[net_id.0 as usize].as_mut().unwrap().member_count += 1;
        self.wires[idx] = Some(WireEntry::new(wire, target_comp, w_idx, in_tree, ends));
    }

    /// Removes `id` and repairs the touched component (and logical net if split).
    pub fn remove_wire(&mut self, id: WireId) -> Option<Wire> {
        let entry = self.wires.get_mut(id.0 as usize)?.take()?;
        let wire = entry.wire;
        let old_comp = entry.comp;
        let was_in_tree = entry.in_tree();
        let [a_id, b_id] = entry.ends;
        let old_net = self.comps[old_comp.0 as usize].as_ref().unwrap().net;
        if self.delta.active {
            let mc = self.nets[old_net.0 as usize].as_ref().unwrap().member_count;
            self.delta.record_net_before(old_net, mc);
            self.delta.record_wire_before(id, Some(old_net));
        }

        // Remove wire from `old_comp.wires` in O(1).
        self.remove_wire_from_comp(old_comp, entry.comp_idx());
        self.nets[old_net.0 as usize].as_mut().unwrap().member_count -= 1;

        // Remove wire end(s) from `self.points`, pruning empty points without hash lookup unless
        // a point becomes empty.
        let a_alive = self.remove_wire_end_by_id(a_id, wire.a, id, old_comp);
        let b_alive = if b_id == a_id {
            a_alive
        } else {
            self.remove_wire_end_by_id(b_id, wire.b, id, old_comp)
        };

        if self.comps[old_comp.0 as usize]
            .as_ref()
            .unwrap()
            .points
            .is_empty()
        {
            debug_assert!(
                self.comps[old_comp.0 as usize]
                    .as_ref()
                    .unwrap()
                    .wires
                    .is_empty()
            );
            debug_assert!(
                self.comps[old_comp.0 as usize]
                    .as_ref()
                    .unwrap()
                    .label_counts
                    .is_empty()
            );
            debug_assert_eq!(
                self.comps[old_comp.0 as usize]
                    .as_ref()
                    .unwrap()
                    .member_count(),
                0
            );
            self.detach_and_free_empty_comp(old_comp, old_net);
            return Some(wire);
        }

        // Spanning-forest shortcut (§11.1): a non-tree wire closes a cycle and can never split
        // a clean component (and in a dirty component cannot create a new tree in `T_C`).
        if !was_in_tree {
            if self.delta.active && (!a_alive || !b_alive) {
                self.pending.clear_disjoint_if_dirty(old_comp);
            }
            return Some(wire);
        }

        // Leaf fast path: if one endpoint vanished completely (no wires, pins or labels left),
        // removing this tree wire cannot split a clean component. If `old_comp` already has
        // pending splits, seed the surviving endpoint in case the vanished leaf held the sole seed
        // of its subtree.
        if a_id != b_id && (!a_alive || !b_alive) {
            if self.delta.active {
                if a_alive {
                    self.pending.add_seed_if_dirty(old_comp, a_id);
                } else if b_alive {
                    self.pending.add_seed_if_dirty(old_comp, b_id);
                } else {
                    self.pending.clear_disjoint_if_dirty(old_comp);
                }
            }
            return Some(wire);
        }
        if a_id == b_id {
            return Some(wire);
        }

        // Inside a `Doc` transaction, defer split search to `flush_pending` so multi-wire edits
        // run all unions first and execute one batched search per affected component (§11.1).
        if self.delta.active {
            self.pending.record_split_edge(old_comp, a_id, b_id);
            return Some(wire);
        }

        // Immediate mode (direct `Connectivity::remove_wire` outside a `Doc` transaction):
        // 2-ended tree-BFS with replacement promotion.
        if let Some((piece_side, mut piece)) = self.disconnected_piece_tree(a_id, b_id, true) {
            let new_comp = self.extract_single_piece(old_comp, &piece);
            piece.clear();
            self.split_frontiers[piece_side] = piece;
            self.finish_single_comp_split(old_comp, new_comp, old_net, false);
        }

        Some(wire)
    }

    /// Registers net label `id` at `label.at` with `label.text`.
    ///
    /// If `id` is already present, the previous label is removed first.
    pub fn add_label(&mut self, id: LabelId, label: &Label) {
        if self
            .labels
            .get(id.0 as usize)
            .and_then(|e| e.as_ref())
            .is_some()
        {
            self.remove_label(id);
        }

        if self.delta.active {
            self.delta.record_label_before(id, None);
        }

        let idx = id.0 as usize;
        if idx >= self.labels.len() {
            self.labels.resize_with(idx + 1, || None);
        }

        let comp_id = if let Some((point_id, slot)) = self.points.get_mut_with_id(&label.at) {
            slot.labels.push(id);
            let comp_id = slot.comp;
            self.labels[idx] = Some(LabelEntry {
                at: label.at,
                point_id,
                text: Arc::clone(&label.text),
            });
            comp_id
        } else {
            // Brand new point with only this label (no wires yet).
            let comp_id = self.alloc_comp(Comp {
                net: NetId(0),
                net_idx: 0,
                points: SmallVec::new(),
                wires: SmallVec::new(),
                label_counts: smallvec![(Arc::clone(&label.text), 1)],
                pin_count: 0,
                label_total: 1,
            });
            let point_id = self.points.insert(
                label.at,
                PointSlot {
                    labels: smallvec![id],
                    ..PointSlot::new(comp_id, 0)
                },
            );
            self.labels[idx] = Some(LabelEntry {
                at: label.at,
                point_id,
                text: Arc::clone(&label.text),
            });
            self.comps[comp_id.0 as usize]
                .as_mut()
                .unwrap()
                .points
                .push(point_id);
            if let Some(&existing_net) = self.label_nets.get(&label.text) {
                if self.delta.active {
                    let mc = self.nets[existing_net.0 as usize]
                        .as_ref()
                        .unwrap()
                        .member_count;
                    self.delta.record_net_before(existing_net, mc);
                }
                let net = self.nets[existing_net.0 as usize].as_mut().unwrap();
                let net_idx = u32::try_from(net.comps.len()).expect("net comp overflow");
                net.comps.push(comp_id);
                net.member_count += 1;
                inc_label_count(&mut net.label_counts, &label.text, 1);
                let comp = self.comps[comp_id.0 as usize].as_mut().unwrap();
                comp.net = existing_net;
                comp.net_idx = net_idx;
            } else {
                let net_id = self.alloc_net(Net {
                    comps: smallvec![comp_id],
                    label_counts: smallvec![(Arc::clone(&label.text), 1)],
                    member_count: 1,
                });
                self.comps[comp_id.0 as usize].as_mut().unwrap().net = net_id;
                self.label_nets.insert(Arc::clone(&label.text), net_id);
            }
            return;
        };

        let (comp_gained_text, net_c) = {
            let comp = self.comps[comp_id.0 as usize].as_mut().unwrap();
            comp.label_total += 1;
            let gained = inc_label_count(&mut comp.label_counts, &label.text, 1);
            (gained, comp.net)
        };
        if self.delta.active {
            let mc = self.nets[net_c.0 as usize].as_ref().unwrap().member_count;
            self.delta.record_net_before(net_c, mc);
        }
        self.nets[net_c.0 as usize].as_mut().unwrap().member_count += 1;

        if !comp_gained_text {
            let net = self.nets[net_c.0 as usize].as_mut().unwrap();
            inc_label_count(&mut net.label_counts, &label.text, 1);
            return;
        }

        if let Some(&net_t) = self.label_nets.get(&label.text) {
            if net_t == net_c {
                let net = self.nets[net_c.0 as usize].as_mut().unwrap();
                inc_label_count(&mut net.label_counts, &label.text, 1);
            } else {
                let net = self.nets[net_c.0 as usize].as_mut().unwrap();
                inc_label_count(&mut net.label_counts, &label.text, 1);
                self.merge_nets(net_c, net_t);
            }
        } else {
            let net = self.nets[net_c.0 as usize].as_mut().unwrap();
            inc_label_count(&mut net.label_counts, &label.text, 1);
            self.label_nets.insert(Arc::clone(&label.text), net_c);
        }
    }

    /// Removes net label `id` and splits the logical net if the label was bridging components.
    pub fn remove_label(&mut self, id: LabelId) -> Option<Label> {
        let entry = self.labels.get_mut(id.0 as usize)?.take()?;
        let LabelEntry { at, point_id, text } = entry;

        let (comp_id, pt_emptied) = {
            let slot = &mut self.points.slots[point_id as usize]
                .as_mut()
                .expect("label missing from points")
                .1;
            let pos = slot
                .labels
                .iter()
                .position(|&l| l == id)
                .expect("label missing from point slot");
            slot.labels.swap_remove(pos);
            let comp_id = slot.comp;
            let emptied = slot.is_empty();
            if emptied {
                let removed = self.points.remove(&at).unwrap();
                self.remove_point_from_comp(comp_id, removed.comp_idx);
            }
            (comp_id, emptied)
        };
        if pt_emptied && self.delta.active {
            self.pending.clear_disjoint_if_dirty(comp_id);
        }

        let net_c = self.comps[comp_id.0 as usize].as_ref().unwrap().net;
        if self.delta.active {
            let mc = self.nets[net_c.0 as usize].as_ref().unwrap().member_count;
            self.delta.record_net_before(net_c, mc);
            self.delta.record_label_before(id, Some(net_c));
        }

        let (comp_lost_text, comp_empty_pts) = {
            let comp = self.comps[comp_id.0 as usize].as_mut().unwrap();
            comp.label_total -= 1;
            let lost = dec_label_count(&mut comp.label_counts, &text);
            (lost, comp.points.is_empty())
        };

        let net_lost_text = {
            let net = self.nets[net_c.0 as usize].as_mut().unwrap();
            net.member_count -= 1;
            dec_label_count(&mut net.label_counts, &text)
        };
        if net_lost_text {
            self.label_nets.remove(&text);
        }

        if comp_empty_pts {
            debug_assert!(
                self.comps[comp_id.0 as usize]
                    .as_ref()
                    .unwrap()
                    .wires
                    .is_empty()
            );
            debug_assert!(
                self.comps[comp_id.0 as usize]
                    .as_ref()
                    .unwrap()
                    .label_counts
                    .is_empty()
            );
            debug_assert_eq!(
                self.comps[comp_id.0 as usize]
                    .as_ref()
                    .unwrap()
                    .member_count(),
                0
            );
            self.detach_and_free_empty_comp(comp_id, net_c);
            return Some(Label { at, text });
        }

        if comp_lost_text && !net_lost_text {
            let net_label_len = self.nets[net_c.0 as usize]
                .as_ref()
                .unwrap()
                .label_counts
                .len();
            if self.delta.active
                && (self.pending.is_comp_dirty(comp_id)
                    || self.pending.is_net_dirty(net_c)
                    || net_label_len >= 2)
            {
                self.pending.mark_net_dirty(net_c);
            } else if net_label_len == 1 {
                // Fast path: `text` is the only label in `net_c`, so `comp_id` now has no labels
                // and detaches cleanly into its own net in O(1).
                debug_assert!(
                    self.comps[comp_id.0 as usize]
                        .as_ref()
                        .unwrap()
                        .label_counts
                        .is_empty()
                );
                self.detach_comp_to_new_net(comp_id, net_c);
            } else {
                // `net_c` carries >= 2 distinct labels and `text` still connects other components.
                self.re_flood_net(net_c);
            }
        } else if net_lost_text
            && self.delta.active
            && self.nets[net_c.0 as usize].as_ref().unwrap().comps.len() > 1
        {
            // Removing the last occurrence of `text` from a multi-component net (e.g. a net that
            // already had pending splits or lost its only shared label) requires logical repair.
            self.pending.mark_net_dirty(net_c);
        }

        Some(Label { at, text })
    }

    /// Registers the world pin positions of part `id`. Each pin occupies its point like a wire
    /// end without joining it to any other point; coincident pins share that point.
    ///
    /// If `id` is already present, the previous pins are removed first.
    pub fn add_part(&mut self, id: PartId, pins: &[Pt]) {
        if self
            .parts
            .get(id.0 as usize)
            .and_then(|e| e.as_ref())
            .is_some()
        {
            self.remove_part_raw(id);
        }
        let idx = id.0 as usize;
        if idx >= self.parts.len() {
            self.parts.resize_with(idx + 1, || None);
        }
        self.parts[idx] = Some(SmallVec::from_slice(pins));
        for (pin, &at) in pins.iter().enumerate() {
            let pin_idx = u32::try_from(pin).expect("pin index overflow");
            if self.delta.active {
                self.delta.record_pin_before(id, pin_idx, None);
            }
            let pin = (id, pin_idx);
            if let Some(slot) = self.points.get_mut(&at) {
                // An occupied point already belongs to a component; a pin changes nothing else.
                slot.pins.push(pin);
                let comp_id = slot.comp;
                let comp = self.comps[comp_id.0 as usize].as_mut().unwrap();
                comp.pin_count += 1;
                let net_id = comp.net;
                if self.delta.active {
                    let mc = self.nets[net_id.0 as usize].as_ref().unwrap().member_count;
                    self.delta.record_net_before(net_id, mc);
                }
                self.nets[net_id.0 as usize].as_mut().unwrap().member_count += 1;
                continue;
            }
            // A new point with only this pin: a one-point component in its own unlabelled net.
            let comp_id = self.alloc_comp(Comp {
                net: NetId(0),
                net_idx: 0,
                points: SmallVec::new(),
                wires: SmallVec::new(),
                label_counts: LabelCounts::new(),
                pin_count: 1,
                label_total: 0,
            });
            let net_id = self.alloc_net(Net {
                comps: smallvec![comp_id],
                label_counts: LabelCounts::new(),
                member_count: 1,
            });
            self.comps[comp_id.0 as usize].as_mut().unwrap().net = net_id;
            let point_id = self.points.insert(
                at,
                PointSlot {
                    pins: smallvec![pin],
                    ..PointSlot::new(comp_id, 0)
                },
            );
            self.comps[comp_id.0 as usize]
                .as_mut()
                .unwrap()
                .points
                .push(point_id);
        }
    }

    /// Removes the pins of part `id` and returns their world positions.
    ///
    /// A pin never links two points, so removing one cannot split a component: a point that
    /// keeps a wire end, label or other pin is unchanged, and a point left empty had no wire or
    /// label. Outside deferred batches that component was a one-point unlabelled component and is
    /// freed here with its net; inside a deferred batch the point may belong to a dirty component
    /// whose wires were removed earlier in the same transaction.
    pub fn remove_part(&mut self, id: PartId) -> Option<Vec<Pt>> {
        self.remove_part_raw(id).map(SmallVec::into_vec)
    }

    pub(crate) fn remove_part_raw(&mut self, id: PartId) -> Option<SmallVec<[Pt; 4]>> {
        let pins = self.parts.get_mut(id.0 as usize)?.take()?;
        for (pin, &at) in pins.iter().enumerate() {
            let pin_idx = u32::try_from(pin).expect("pin index overflow");
            let pin = (id, pin_idx);
            let (comp_id, emptied) = {
                let slot = self.points.get_mut(&at).expect("pin missing from points");
                let pos = slot
                    .pins
                    .iter()
                    .position(|&p| p == pin)
                    .expect("pin missing from point slot");
                slot.pins.swap_remove(pos);
                (slot.comp, slot.is_empty())
            };
            let net = self.comps[comp_id.0 as usize].as_ref().unwrap().net;
            if self.delta.active {
                let mc = self.nets[net.0 as usize].as_ref().unwrap().member_count;
                self.delta.record_net_before(net, mc);
                self.delta.record_pin_before(id, pin_idx, Some(net));
            }
            self.comps[comp_id.0 as usize].as_mut().unwrap().pin_count -= 1;
            self.nets[net.0 as usize].as_mut().unwrap().member_count -= 1;
            if !emptied {
                continue;
            }
            let removed = self.points.remove(&at).unwrap();
            self.remove_point_from_comp(comp_id, removed.comp_idx);
            if self.delta.active {
                self.pending.clear_disjoint_if_dirty(comp_id);
            }
            let comp = self.comps[comp_id.0 as usize].as_ref().unwrap();
            debug_assert!(
                self.delta.active || comp.points.is_empty(),
                "emptied pin point outside a deferred batch must leave its component empty"
            );
            if comp.points.is_empty() {
                debug_assert!(comp.wires.is_empty());
                debug_assert!(comp.label_counts.is_empty());
                debug_assert_eq!(comp.member_count(), 0);
                self.detach_and_free_empty_comp(comp_id, net);
            }
        }
        Some(pins)
    }

    fn alloc_comp(&mut self, comp: Comp) -> CompId {
        if let Some(id) = self.free_comps.pop() {
            self.comps[id as usize] = Some(comp);
            CompId(id)
        } else {
            let id = u32::try_from(self.comps.len()).expect("component id space exhausted");
            self.comps.push(Some(comp));
            CompId(id)
        }
    }

    fn free_comp(&mut self, id: CompId) -> Comp {
        if self.delta.active {
            self.pending.discard_comp(id);
        }
        let comp = self.comps[id.0 as usize]
            .take()
            .expect("double free of component");
        self.free_comps.push(id.0);
        comp
    }

    fn alloc_net(&mut self, net: Net) -> NetId {
        self.live_nets += 1;
        let (net_id, pre_count) = if let Some(id) = self.free_nets.pop() {
            self.nets[id as usize] = Some(net);
            (NetId(id), NET_NONE)
        } else {
            let id = u32::try_from(self.nets.len()).expect("net id space exhausted");
            self.nets.push(Some(net));
            (NetId(id), 0)
        };
        if self.delta.active {
            self.delta.record_net_before(net_id, pre_count);
        }
        net_id
    }

    fn free_net(&mut self, id: NetId) -> Net {
        debug_assert!(!self.delta.active || self.delta.is_net_recorded(id));
        self.live_nets -= 1;
        let net = self.nets[id.0 as usize].take().expect("double free of net");
        self.free_nets.push(id.0);
        net
    }

    fn remove_wire_from_comp(&mut self, comp_id: CompId, comp_idx: u32) {
        let comp = self.comps[comp_id.0 as usize].as_mut().unwrap();
        let idx = comp_idx as usize;
        comp.wires.swap_remove(idx);
        if let Some(&moved_wire) = comp.wires.get(idx) {
            self.wires[moved_wire.0 as usize]
                .as_mut()
                .unwrap()
                .set_comp_idx(comp_idx);
        }
    }

    fn remove_point_from_comp(&mut self, comp_id: CompId, comp_idx: u32) {
        let comp = self.comps[comp_id.0 as usize].as_mut().unwrap();
        let idx = comp_idx as usize;
        comp.points.swap_remove(idx);
        if let Some(&moved_pt) = comp.points.get(idx) {
            self.points.slots[moved_pt as usize]
                .as_mut()
                .unwrap()
                .1
                .comp_idx = comp_idx;
        }
    }

    fn remove_wire_end_by_id(&mut self, pt_id: u32, at: Pt, id: WireId, comp_id: CompId) -> bool {
        let slot = &mut self.points.slots[pt_id as usize]
            .as_mut()
            .expect("wire end missing")
            .1;
        let pos = slot
            .wires
            .iter()
            .position(|&w| w == id)
            .expect("wire missing from endpoint slot");
        slot.wires.swap_remove(pos);
        if slot.is_empty() {
            let removed = self.points.remove(&at).unwrap();
            self.remove_point_from_comp(comp_id, removed.comp_idx);
            false
        } else {
            true
        }
    }

    fn remove_comp_from_net(&mut self, comp_id: CompId, net_id: NetId) {
        let comp_net_idx = self.comps[comp_id.0 as usize].as_ref().unwrap().net_idx;
        let net = self.nets[net_id.0 as usize].as_mut().unwrap();
        let idx = comp_net_idx as usize;
        net.comps.swap_remove(idx);
        if let Some(&moved_comp) = net.comps.get(idx) {
            self.comps[moved_comp.0 as usize].as_mut().unwrap().net_idx = comp_net_idx;
        }
    }

    fn detach_and_free_empty_comp(&mut self, comp_id: CompId, net_id: NetId) {
        self.remove_comp_from_net(comp_id, net_id);
        self.free_comp(comp_id);
        if self.nets[net_id.0 as usize]
            .as_ref()
            .unwrap()
            .comps
            .is_empty()
        {
            debug_assert!(
                self.nets[net_id.0 as usize]
                    .as_ref()
                    .unwrap()
                    .label_counts
                    .is_empty()
            );
            self.free_net(net_id);
        }
    }

    fn detach_comp_to_new_net(&mut self, comp_id: CompId, old_net: NetId) {
        let comp_mc = self.comps[comp_id.0 as usize]
            .as_ref()
            .unwrap()
            .member_count();
        if self.delta.active {
            let old_mc = self.nets[old_net.0 as usize].as_ref().unwrap().member_count;
            self.delta.record_net_before(old_net, old_mc);
            let comp = self.comps[comp_id.0 as usize].as_ref().unwrap();
            self.delta.record_comp_members_before(
                comp,
                &self.points,
                old_net,
                self.wires.len(),
                self.labels.len(),
            );
        }
        self.remove_comp_from_net(comp_id, old_net);
        self.nets[old_net.0 as usize].as_mut().unwrap().member_count -= comp_mc;
        let new_net = self.alloc_net(Net {
            comps: smallvec![comp_id],
            label_counts: LabelCounts::new(),
            member_count: comp_mc,
        });
        let comp = self.comps[comp_id.0 as usize].as_mut().unwrap();
        comp.net = new_net;
        comp.net_idx = 0;
    }

    fn union_comps(&mut self, ca: CompId, cb: CompId) -> CompId {
        let size_a = {
            let a = self.comps[ca.0 as usize].as_ref().unwrap();
            a.points.len() + a.wires.len()
        };
        let size_b = {
            let b = self.comps[cb.0 as usize].as_ref().unwrap();
            b.points.len() + b.wires.len()
        };
        let (keep, drop) = if size_a >= size_b { (ca, cb) } else { (cb, ca) };

        let net_drop = self.comps[drop.0 as usize].as_ref().unwrap().net;
        let net_keep = self.comps[keep.0 as usize].as_ref().unwrap().net;
        if net_keep != net_drop && self.delta.active {
            let drop_mc = self.nets[net_drop.0 as usize]
                .as_ref()
                .unwrap()
                .member_count;
            let keep_mc = self.nets[net_keep.0 as usize]
                .as_ref()
                .unwrap()
                .member_count;
            self.delta.record_net_before(net_drop, drop_mc);
            self.delta.record_net_before(net_keep, keep_mc);
            let drop_comp = self.comps[drop.0 as usize].as_ref().unwrap();
            self.delta.record_comp_members_before(
                drop_comp,
                &self.points,
                net_drop,
                self.wires.len(),
                self.labels.len(),
            );
        }
        if self.delta.active {
            self.pending.merge_dirty_comp(keep, drop);
        }
        self.remove_comp_from_net(drop, net_drop);
        let drop_comp = self.free_comp(drop);
        let drop_mc = drop_comp.member_count();
        if net_keep != net_drop {
            self.nets[net_drop.0 as usize]
                .as_mut()
                .unwrap()
                .member_count -= drop_mc;
            self.nets[net_keep.0 as usize]
                .as_mut()
                .unwrap()
                .member_count += drop_mc;
        }

        {
            let keep_comp = self.comps[keep.0 as usize].as_mut().unwrap();
            let base_pts = keep_comp.points.len();
            assert!(
                base_pts + drop_comp.points.len() <= u32::MAX as usize,
                "point count overflow"
            );
            for (offset, &pt) in drop_comp.points.iter().enumerate() {
                let slot = &mut self.points.slots[pt as usize].as_mut().unwrap().1;
                slot.comp = keep;
                slot.comp_idx = (base_pts + offset) as u32;
            }
            keep_comp.points.extend(drop_comp.points);

            let base_wires = keep_comp.wires.len();
            assert!(
                base_wires + drop_comp.wires.len() <= WIRE_IDX_MASK as usize,
                "wire count overflow"
            );
            for (offset, &wid) in drop_comp.wires.iter().enumerate() {
                let w = self.wires[wid.0 as usize].as_mut().unwrap();
                w.comp = keep;
                w.set_comp_idx_checked_caller((base_wires + offset) as u32);
            }
            keep_comp.wires.extend(drop_comp.wires);
            keep_comp.pin_count += drop_comp.pin_count;
            keep_comp.label_total += drop_comp.label_total;

            for (text, count) in drop_comp.label_counts {
                inc_label_count(&mut keep_comp.label_counts, &text, count);
            }
        }

        if net_keep != net_drop {
            self.merge_nets(net_keep, net_drop);
        }

        keep
    }

    fn merge_nets(&mut self, na: NetId, nb: NetId) -> NetId {
        if na == nb {
            return na;
        }
        let len_a = self.nets[na.0 as usize].as_ref().unwrap().comps.len();
        let len_b = self.nets[nb.0 as usize].as_ref().unwrap().comps.len();
        let (keep, drop) = if len_a >= len_b { (na, nb) } else { (nb, na) };

        if self.delta.active {
            let keep_mc = self.nets[keep.0 as usize].as_ref().unwrap().member_count;
            let drop_mc = self.nets[drop.0 as usize].as_ref().unwrap().member_count;
            self.delta.record_net_before(keep, keep_mc);
            self.delta.record_net_before(drop, drop_mc);
            if self.pending.is_net_dirty(drop) {
                self.pending.mark_net_dirty(keep);
            }
            let drop_comps = &self.nets[drop.0 as usize].as_ref().unwrap().comps;
            let wires_len = self.wires.len();
            let labels_len = self.labels.len();
            if drop_comps.len() > 8 {
                if self.delta.wire_pre.len() < wires_len {
                    self.delta.wire_pre.resize(wires_len, (0, NET_NONE));
                }
                if self.delta.label_pre.len() < labels_len {
                    self.delta.label_pre.resize(labels_len, (0, NET_NONE));
                }
                self.delta.touched_wires.reserve(drop_comps.len());
                self.delta.touched_labels.reserve(drop_comps.len());
            }
            for &cid in drop_comps {
                let comp = self.comps[cid.0 as usize].as_ref().unwrap();
                self.delta.record_comp_members_before(
                    comp,
                    &self.points,
                    drop,
                    wires_len,
                    labels_len,
                );
            }
        }

        let drop_net = self.free_net(drop);
        let keep_net = self.nets[keep.0 as usize].as_mut().unwrap();
        let base = keep_net.comps.len();
        for (offset, &cid) in drop_net.comps.iter().enumerate() {
            let comp = self.comps[cid.0 as usize].as_mut().unwrap();
            comp.net = keep;
            comp.net_idx = u32::try_from(base + offset).expect("net comp overflow");
        }
        keep_net.comps.extend(drop_net.comps);
        keep_net.member_count += drop_net.member_count;

        for (text, count) in drop_net.label_counts {
            inc_label_count(&mut keep_net.label_counts, &text, count);
            self.label_nets.insert(text, keep);
        }

        keep
    }

    #[inline]
    fn ensure_visit_cap(&mut self) {
        let need = self.points.slots.len();
        if self.point_visited.len() < need {
            self.point_visited.resize(need, 0);
        }
    }

    fn reserve_visit_gens(&mut self, count: u32) -> u32 {
        debug_assert!(count > 0);
        if self.visit_gen > u32::MAX - count {
            self.point_visited.fill(0);
            self.visit_gen = 0;
        }
        let base = self.visit_gen + 1;
        self.visit_gen += count;
        base
    }

    /// Resolves all deferred geometric splits and logical net repairs accumulated during the
    /// current transaction (§11.1 batched search: all unions have already run).
    fn flush_pending(&mut self) {
        if self.pending.is_empty() {
            return;
        }

        // Phase A: resolve dirty geometric components with one search per affected component.
        let dirty_comps = mem::take(&mut self.pending.dirty_comps);
        let mut dirty_data = mem::take(&mut self.pending.dirty_comp_data);

        for (i, &cid) in dirty_comps.iter().enumerate() {
            if self.comps[cid.0 as usize].is_none() {
                continue;
            }
            let entry = &mut dirty_data[i];
            // Keep only live points still belonging to `cid`, deduplicated deterministically.
            entry.seeds.retain(|pt_id| {
                self.points
                    .slots
                    .get(*pt_id as usize)
                    .and_then(|s| s.as_ref())
                    .is_some_and(|(_, slot)| slot.comp == cid)
            });
            if entry.seeds.len() > 1 {
                entry.seeds.sort_unstable();
                entry.seeds.dedup();
            }
            if entry.seeds.len() <= 1 {
                // Every subtree of `T_C` holds a live seed (Theorem 2); <= 1 live seed means `T_C`
                // already has at most one tree, so `cid` is connected and SFI holds.
                continue;
            }

            let old_net = self.comps[cid.0 as usize].as_ref().unwrap().net;
            if entry.seeds.len() == 2 {
                let a = entry.seeds[0];
                let b = entry.seeds[1];
                if let Some((piece_side, mut piece)) =
                    self.disconnected_piece_tree(a, b, entry.disjoint_pair)
                {
                    let new_comp = self.extract_single_piece(cid, &piece);
                    piece.clear();
                    self.split_frontiers[piece_side] = piece;
                    self.finish_single_comp_split(cid, new_comp, old_net, true);
                }
            } else {
                let piece_count = self.disconnected_pieces_multi(&entry.seeds);
                if piece_count > 0 {
                    let pieces = mem::take(&mut self.multi_scratch.pieces);
                    self.extract_multi_pieces_and_repair(cid, old_net, &pieces[..piece_count]);
                    self.multi_scratch.pieces = pieces;
                }
            }
        }

        // Return `dirty_comps` / `dirty_data` storage to `self.pending` for reuse.
        self.pending.dirty_comps = dirty_comps;
        self.pending.dirty_comp_data = dirty_data;
        self.pending.dirty_comps.clear();
        self.pending.dirty_comp_data.clear();
        let next_comp_gen = self.pending.comp_gen.wrapping_add(1);
        if next_comp_gen == 0 {
            for (g, _) in &mut self.pending.comp_stamp {
                *g = 0;
            }
            self.pending.comp_gen = 1;
        } else {
            self.pending.comp_gen = next_comp_gen;
        }

        // Phase B: repair dirty logical nets now that all geometric components are exact.
        let dirty_nets = mem::take(&mut self.pending.dirty_nets);
        for &nid in &dirty_nets {
            if self.nets[nid.0 as usize].is_some() {
                self.re_flood_net(nid);
            }
        }
        self.pending.dirty_nets = dirty_nets;
        self.pending.dirty_nets.clear();
        let next_net_gen = self.pending.net_gen.wrapping_add(1);
        if next_net_gen == 0 {
            self.pending.net_stamp.fill(0);
            self.pending.net_gen = 1;
        } else {
            self.pending.net_gen = next_net_gen;
        }
    }

    /// Two-ended BFS restricted to spanning-tree (`in_tree`) edges with replacement promotion (§11.1).
    ///
    /// Returns `None` if `a_id` and `b_id` stay connected (promoting one crossing non-tree wire
    /// to `in_tree = true` when they lie in different subtrees of `T_C`), or `Some((side, piece))`
    /// with the complete smaller disconnected component.
    fn disconnected_piece_tree(
        &mut self,
        a_id: u32,
        b_id: u32,
        disjoint_pair: bool,
    ) -> Option<(usize, Vec<u32>)> {
        self.ensure_visit_cap();
        let base = self.reserve_visit_gens(2);
        let stamps = [base, base + 1];
        let mut cursors = [0usize; 2];

        for (side, start) in [a_id, b_id].into_iter().enumerate() {
            self.split_frontiers[side].clear();
            self.split_candidates[side].clear();
            self.split_frontiers[side].push(start);
            self.point_visited[start as usize] = stamps[side];
        }

        let mut side = 0usize;
        loop {
            if cursors[side] == self.split_frontiers[side].len() {
                // `side` has explored its entire tree component `T_side`. Any non-tree candidate
                // whose opposite endpoint does not bear `stamps[side]` crosses into `T_{1-side}`
                // and restores a single spanning tree when promoted.
                let my_stamp = stamps[side];
                for &(wid, other) in &self.split_candidates[side] {
                    if self.point_visited[other as usize] != my_stamp {
                        self.wires[wid.0 as usize]
                            .as_mut()
                            .unwrap()
                            .set_in_tree(true);
                        return None;
                    }
                }
                return Some((side, mem::take(&mut self.split_frontiers[side])));
            }

            let p = self.split_frontiers[side][cursors[side]];
            cursors[side] += 1;
            let my_stamp = stamps[side];
            let other_stamp = stamps[1 - side];
            let slot = &self.points.slots[p as usize].as_ref().unwrap().1;

            for &wid in &slot.wires {
                let w = self.wires[wid.0 as usize].as_ref().unwrap();
                let other = if w.ends[0] == p { w.ends[1] } else { w.ends[0] };
                let other_vis = self.point_visited[other as usize];
                if w.in_tree() {
                    if other_vis == other_stamp {
                        // Both seeds already lie in the same spanning tree; no promotion needed.
                        debug_assert!(!disjoint_pair);
                        return None;
                    }
                    if other_vis != my_stamp {
                        self.point_visited[other as usize] = my_stamp;
                        self.split_frontiers[side].push(other);
                    }
                } else if disjoint_pair && other_vis == other_stamp {
                    // `a_id` and `b_id` were guaranteed to lie in disjoint subtrees, so `wid` is
                    // an immediate replacement crossing edge.
                    self.wires[wid.0 as usize]
                        .as_mut()
                        .unwrap()
                        .set_in_tree(true);
                    return None;
                } else if other_vis != my_stamp {
                    self.split_candidates[side].push((wid, other));
                }
            }
            side = 1 - side;
        }
    }

    /// Multi-source round-robin tree-BFS with post-exhaustion replacement promotion (§11.1).
    ///
    /// Explores all `seeds` (`k >= 3`) simultaneously along `in_tree` edges, promoting a crossing
    /// non-tree edge only after a group exhausts its tree frontier (guaranteeing acyclicity).
    /// Extracts every complete smaller disconnected piece into `self.multi_scratch.pieces[..count]`
    /// (reusing warm scratch buffers) and stops as soon as only one active group remains (which
    /// stays in `old_comp` without scanning the rest of the largest piece).
    fn disconnected_pieces_multi(&mut self, seeds: &[u32]) -> usize {
        let k = seeds.len();
        debug_assert!(k >= 2);
        self.ensure_visit_cap();
        let base = self.reserve_visit_gens(u32::try_from(k).expect("seed count overflow"));

        let mut scratch = mem::take(&mut self.multi_scratch);
        if scratch.frontiers.len() < k {
            scratch.frontiers.resize_with(k, Vec::new);
        }
        if scratch.candidates.len() < k {
            scratch.candidates.resize_with(k, Vec::new);
        }
        if scratch.group_members.len() < k {
            scratch.group_members.resize_with(k, SmallVec::new);
        }
        scratch.cursors.clear();
        scratch.cursors.resize(k, 0);
        scratch.cand_cursors.clear();
        scratch.cand_cursors.resize(k, 0);
        scratch.parent.clear();
        scratch.parent.extend(0..k as u32);
        scratch.group_pending.clear();
        scratch.group_pending.resize(k, 1);
        scratch.in_queue.clear();
        scratch.in_queue.resize(k, true);
        scratch.curr_round.clear();
        scratch.curr_round.extend(0..k as u32);
        scratch.next_round.clear();
        if scratch.next_round.capacity() < k {
            scratch
                .next_round
                .reserve(k - scratch.next_round.capacity());
        }

        for (i, &seed) in seeds.iter().enumerate() {
            self.point_visited[seed as usize] = base + i as u32;
            scratch.frontiers[i].clear();
            scratch.frontiers[i].push(seed);
            scratch.candidates[i].clear();
            scratch.group_members[i].clear();
            scratch.group_members[i].push(i as u32);
        }

        #[inline]
        fn dsu_find(parent: &mut [u32], mut x: u32) -> u32 {
            while parent[x as usize] != x {
                let p = parent[x as usize];
                parent[x as usize] = parent[p as usize];
                x = p;
            }
            x
        }

        let mut active_groups = k;
        let mut piece_count = 0usize;

        'outer: while active_groups > 1 && !scratch.curr_round.is_empty() {
            scratch.next_round.clear();
            for round_idx in 0..scratch.curr_round.len() {
                let s = scratch.curr_round[round_idx];
                scratch.in_queue[s as usize] = false;
                if active_groups <= 1 {
                    break 'outer;
                }
                if scratch.cursors[s as usize] >= scratch.frontiers[s as usize].len() {
                    continue;
                }

                let p = scratch.frontiers[s as usize][scratch.cursors[s as usize]];
                scratch.cursors[s as usize] += 1;
                let mut r = dsu_find(&mut scratch.parent, s);
                scratch.group_pending[r as usize] -= 1;

                let slot = &self.points.slots[p as usize].as_ref().unwrap().1;
                for &wid in &slot.wires {
                    let w = self.wires[wid.0 as usize].as_ref().unwrap();
                    let other = if w.ends[0] == p { w.ends[1] } else { w.ends[0] };
                    let vis = self.point_visited[other as usize];
                    let other_src = (vis >= base).then(|| vis - base);

                    if w.in_tree() {
                        if let Some(os) = other_src {
                            let or = dsu_find(&mut scratch.parent, os);
                            if or != r {
                                // Both groups lie in the same spanning tree: merge immediately.
                                let (keep_r, drop_r) = if scratch.group_members[r as usize].len()
                                    >= scratch.group_members[or as usize].len()
                                {
                                    (r, or)
                                } else {
                                    (or, r)
                                };
                                scratch.parent[drop_r as usize] = keep_r;
                                scratch.group_pending[keep_r as usize] +=
                                    scratch.group_pending[drop_r as usize];
                                scratch.group_pending[drop_r as usize] = 0;
                                let moved = mem::take(&mut scratch.group_members[drop_r as usize]);
                                scratch.group_members[keep_r as usize].extend(moved);
                                r = keep_r;
                                active_groups -= 1;
                                if active_groups <= 1 {
                                    break 'outer;
                                }
                            }
                        } else {
                            self.point_visited[other as usize] = base + s;
                            scratch.frontiers[s as usize].push(other);
                            scratch.group_pending[r as usize] += 1;
                        }
                    } else if other_src.is_none_or(|os| dsu_find(&mut scratch.parent, os) != r) {
                        scratch.candidates[s as usize].push((wid, other));
                    }
                }

                // If group `r` exhausted all its frontiers, every vertex reachable via `in_tree`
                // edges from `r`'s seeds is now in `r`. Either promote one crossing non-tree edge
                // or extract `r` as a complete disconnected component.
                if scratch.group_pending[r as usize] == 0 {
                    let mut promoted = false;
                    let members_len = scratch.group_members[r as usize].len();
                    for mi in 0..members_len {
                        let m = scratch.group_members[r as usize][mi] as usize;
                        while scratch.cand_cursors[m] < scratch.candidates[m].len() {
                            let (wid, other) = scratch.candidates[m][scratch.cand_cursors[m]];
                            scratch.cand_cursors[m] += 1;
                            let vis = self.point_visited[other as usize];
                            if vis >= base {
                                let or = dsu_find(&mut scratch.parent, vis - base);
                                if or == r {
                                    continue;
                                }
                                // `other` belongs to another active tree group `or != r`.
                                self.wires[wid.0 as usize]
                                    .as_mut()
                                    .unwrap()
                                    .set_in_tree(true);
                                let (keep_r, drop_r) = if scratch.group_members[or as usize].len()
                                    >= scratch.group_members[r as usize].len()
                                {
                                    (or, r)
                                } else {
                                    (r, or)
                                };
                                scratch.parent[drop_r as usize] = keep_r;
                                scratch.group_pending[keep_r as usize] +=
                                    scratch.group_pending[drop_r as usize];
                                scratch.group_pending[drop_r as usize] = 0;
                                let moved = mem::take(&mut scratch.group_members[drop_r as usize]);
                                scratch.group_members[keep_r as usize].extend(moved);
                                active_groups -= 1;
                                promoted = true;
                                break;
                            } else {
                                // `other` lies in an unvisited subtree (which has its own seed in
                                // another active group). Promote `wid` and continue exploring.
                                self.wires[wid.0 as usize]
                                    .as_mut()
                                    .unwrap()
                                    .set_in_tree(true);
                                self.point_visited[other as usize] = base + m as u32;
                                scratch.frontiers[m].push(other);
                                scratch.group_pending[r as usize] += 1;
                                if m as u32 != s && !scratch.in_queue[m] {
                                    scratch.in_queue[m] = true;
                                    scratch.next_round.push(m as u32);
                                }
                                promoted = true;
                                break;
                            }
                        }
                        if promoted {
                            break;
                        }
                    }

                    if !promoted {
                        if piece_count >= scratch.pieces.len() {
                            scratch.pieces.push(Vec::new());
                        }
                        let piece = &mut scratch.pieces[piece_count];
                        piece.clear();
                        let mut total_pts = 0usize;
                        for &m in &scratch.group_members[r as usize] {
                            total_pts += scratch.frontiers[m as usize].len();
                        }
                        piece.reserve(total_pts);
                        for &m in &scratch.group_members[r as usize] {
                            piece.extend_from_slice(&scratch.frontiers[m as usize]);
                        }
                        piece_count += 1;
                        active_groups -= 1;
                        if active_groups <= 1 {
                            break 'outer;
                        }
                    } else if active_groups <= 1 {
                        break 'outer;
                    }
                }

                if scratch.cursors[s as usize] < scratch.frontiers[s as usize].len()
                    && !scratch.in_queue[s as usize]
                {
                    scratch.in_queue[s as usize] = true;
                    scratch.next_round.push(s);
                }
            }
            mem::swap(&mut scratch.curr_round, &mut scratch.next_round);
        }

        self.multi_scratch = scratch;
        piece_count
    }

    /// Moves `piece` out of `old_comp` into a newly allocated `Comp` (still attached to `old_net`).
    ///
    /// Uses O(|piece|) `swap_remove` for small splits and a single prefetch-friendly linear
    /// compaction pass for large splits (`piece.len() * 4 >= old.points.len()`), keeping `old`
    /// outside `PagedVec` during the loop to avoid repeated `Arc::make_mut` checks.
    fn extract_single_piece(&mut self, old_comp: CompId, piece: &[u32]) -> CompId {
        let mut old = self.comps[old_comp.0 as usize].take().unwrap();
        let old_net = old.net;
        let bulk_compact = piece.len() * 4 >= old.points.len();

        let new_comp = self.alloc_comp(Comp {
            net: old_net,
            net_idx: 0,
            points: SmallVec::new(),
            wires: SmallVec::new(),
            label_counts: LabelCounts::new(),
            pin_count: 0,
            label_total: 0,
        });

        let mut new_points: SmallVec<[u32; 4]> = SmallVec::with_capacity(piece.len());
        let mut new_wires: SmallVec<[WireId; 4]> = SmallVec::with_capacity(piece.len());
        let mut new_label_counts = LabelCounts::new();
        let mut new_pins = 0u32;
        let mut new_labels = 0u32;

        if bulk_compact {
            for &point_id in piece {
                let slot = &mut self.points.slots[point_id as usize].as_mut().unwrap().1;
                slot.comp = new_comp;
                slot.comp_idx = u32::try_from(new_points.len()).expect("point count overflow");
                new_points.push(point_id);
                if !slot.pins.is_empty() {
                    new_pins += u32::try_from(slot.pins.len()).expect("pin count overflow");
                }
                if !slot.labels.is_empty() {
                    new_labels += u32::try_from(slot.labels.len()).expect("label count overflow");
                    for &lid in &slot.labels {
                        let text = &self.labels[lid.0 as usize].as_ref().unwrap().text;
                        inc_label_count(&mut new_label_counts, text, 1);
                    }
                }
                for &wid in &slot.wires {
                    let entry = self.wires[wid.0 as usize].as_mut().unwrap();
                    if entry.ends[0] != point_id {
                        continue;
                    }
                    entry.comp = new_comp;
                    entry
                        .set_comp_idx(u32::try_from(new_wires.len()).expect("wire count overflow"));
                    new_wires.push(wid);
                }
            }

            // Compact `old.points` in one sequential pass; untouched prefixes do zero writes.
            let mut write = 0usize;
            for read in 0..old.points.len() {
                let pt_id = old.points[read];
                let stays = self.points.slots[pt_id as usize].as_ref().unwrap().1.comp == old_comp;
                if stays {
                    if write != read {
                        old.points[write] = pt_id;
                        self.points.slots[pt_id as usize]
                            .as_mut()
                            .unwrap()
                            .1
                            .comp_idx = write as u32;
                    }
                    write += 1;
                }
            }
            old.points.truncate(write);

            // Compact `old.wires` in one sequential pass; untouched prefixes do zero writes.
            let mut write = 0usize;
            for read in 0..old.wires.len() {
                let wid = old.wires[read];
                let stays = self.wires[wid.0 as usize].as_ref().unwrap().comp == old_comp;
                if stays {
                    if write != read {
                        old.wires[write] = wid;
                        self.wires[wid.0 as usize]
                            .as_mut()
                            .unwrap()
                            .set_comp_idx(write as u32);
                    }
                    write += 1;
                }
            }
            old.wires.truncate(write);
        } else {
            for &point_id in piece {
                let slot = &mut self.points.slots[point_id as usize].as_mut().unwrap().1;
                let old_pt_idx = slot.comp_idx;
                slot.comp = new_comp;
                slot.comp_idx = u32::try_from(new_points.len()).expect("point count overflow");
                new_points.push(point_id);
                if !slot.pins.is_empty() {
                    new_pins += u32::try_from(slot.pins.len()).expect("pin count overflow");
                }
                if !slot.labels.is_empty() {
                    new_labels += u32::try_from(slot.labels.len()).expect("label count overflow");
                    for &lid in &slot.labels {
                        let text = &self.labels[lid.0 as usize].as_ref().unwrap().text;
                        inc_label_count(&mut new_label_counts, text, 1);
                    }
                }
                for &wid in &slot.wires {
                    let entry = self.wires[wid.0 as usize].as_mut().unwrap();
                    if entry.ends[0] != point_id {
                        continue;
                    }
                    let old_w_idx = entry.comp_idx();
                    entry.comp = new_comp;
                    entry
                        .set_comp_idx(u32::try_from(new_wires.len()).expect("wire count overflow"));
                    new_wires.push(wid);

                    old.wires.swap_remove(old_w_idx as usize);
                    if let Some(&moved) = old.wires.get(old_w_idx as usize) {
                        self.wires[moved.0 as usize]
                            .as_mut()
                            .unwrap()
                            .set_comp_idx(old_w_idx);
                    }
                }
                old.points.swap_remove(old_pt_idx as usize);
                if let Some(&moved_pt) = old.points.get(old_pt_idx as usize) {
                    self.points.slots[moved_pt as usize]
                        .as_mut()
                        .unwrap()
                        .1
                        .comp_idx = old_pt_idx;
                }
            }
        }

        old.pin_count -= new_pins;
        old.label_total -= new_labels;
        for (text, count) in &new_label_counts {
            for _ in 0..*count {
                dec_label_count(&mut old.label_counts, text);
            }
        }

        let net_idx = {
            let net = self.nets[old_net.0 as usize].as_mut().unwrap();
            let net_idx = u32::try_from(net.comps.len()).expect("net comp overflow");
            net.comps.push(new_comp);
            net_idx
        };

        self.comps[old_comp.0 as usize] = Some(old);
        self.comps[new_comp.0 as usize] = Some(Comp {
            net: old_net,
            net_idx,
            points: new_points,
            wires: new_wires,
            label_counts: new_label_counts,
            pin_count: new_pins,
            label_total: new_labels,
        });

        new_comp
    }

    fn finish_single_comp_split(
        &mut self,
        old_comp: CompId,
        new_comp: CompId,
        old_net: NetId,
        defer_reflood: bool,
    ) {
        let c1_has_labels = !self.comps[old_comp.0 as usize]
            .as_ref()
            .unwrap()
            .label_counts
            .is_empty();
        let c2_has_labels = !self.comps[new_comp.0 as usize]
            .as_ref()
            .unwrap()
            .label_counts
            .is_empty();

        if !c2_has_labels {
            self.detach_comp_to_new_net(new_comp, old_net);
        } else if !c1_has_labels {
            self.detach_comp_to_new_net(old_comp, old_net);
        } else if self.nets[old_net.0 as usize]
            .as_ref()
            .unwrap()
            .label_counts
            .len()
            >= 2
        {
            if defer_reflood {
                self.pending.mark_net_dirty(old_net);
            } else {
                self.re_flood_net(old_net);
            }
        }
    }

    /// Extracts all disconnected pieces of a multi-source split out of `old_comp`, compacting
    /// `old_comp` once, and detaches/repairs `old_net`.
    fn extract_multi_pieces_and_repair(
        &mut self,
        old_comp: CompId,
        old_net: NetId,
        pieces: &[Vec<u32>],
    ) {
        let mut old = self.comps[old_comp.0 as usize].take().unwrap();
        let total_moved_pts: usize = pieces.iter().map(Vec::len).sum();
        let bulk_compact = total_moved_pts * 4 >= old.points.len();
        let mut new_comps: SmallVec<[CompId; 4]> = SmallVec::with_capacity(pieces.len());

        for piece in pieces {
            let new_comp = self.alloc_comp(Comp {
                net: old_net,
                net_idx: 0,
                points: SmallVec::new(),
                wires: SmallVec::new(),
                label_counts: LabelCounts::new(),
                pin_count: 0,
                label_total: 0,
            });
            let mut new_points: SmallVec<[u32; 4]> = SmallVec::with_capacity(piece.len());
            let mut new_wires: SmallVec<[WireId; 4]> = SmallVec::with_capacity(piece.len());
            let mut new_label_counts = LabelCounts::new();
            let mut new_pins = 0u32;
            let mut new_labels = 0u32;

            for &point_id in piece {
                let slot = &mut self.points.slots[point_id as usize].as_mut().unwrap().1;
                let old_pt_idx = slot.comp_idx;
                slot.comp = new_comp;
                slot.comp_idx = u32::try_from(new_points.len()).expect("point count overflow");
                new_points.push(point_id);
                if !slot.pins.is_empty() {
                    new_pins += u32::try_from(slot.pins.len()).expect("pin count overflow");
                }
                if !slot.labels.is_empty() {
                    new_labels += u32::try_from(slot.labels.len()).expect("label count overflow");
                    for &lid in &slot.labels {
                        let text = &self.labels[lid.0 as usize].as_ref().unwrap().text;
                        inc_label_count(&mut new_label_counts, text, 1);
                    }
                }
                for &wid in &slot.wires {
                    let entry = self.wires[wid.0 as usize].as_mut().unwrap();
                    if entry.ends[0] != point_id {
                        continue;
                    }
                    let old_w_idx = entry.comp_idx();
                    entry.comp = new_comp;
                    entry
                        .set_comp_idx(u32::try_from(new_wires.len()).expect("wire count overflow"));
                    new_wires.push(wid);
                    if !bulk_compact {
                        old.wires.swap_remove(old_w_idx as usize);
                        if let Some(&moved) = old.wires.get(old_w_idx as usize) {
                            self.wires[moved.0 as usize]
                                .as_mut()
                                .unwrap()
                                .set_comp_idx(old_w_idx);
                        }
                    }
                }
                if !bulk_compact {
                    old.points.swap_remove(old_pt_idx as usize);
                    if let Some(&moved_pt) = old.points.get(old_pt_idx as usize) {
                        self.points.slots[moved_pt as usize]
                            .as_mut()
                            .unwrap()
                            .1
                            .comp_idx = old_pt_idx;
                    }
                }
            }

            old.pin_count -= new_pins;
            old.label_total -= new_labels;
            for (text, count) in &new_label_counts {
                for _ in 0..*count {
                    dec_label_count(&mut old.label_counts, text);
                }
            }

            let net_idx = {
                let net = self.nets[old_net.0 as usize].as_mut().unwrap();
                let net_idx = u32::try_from(net.comps.len()).expect("net comp overflow");
                net.comps.push(new_comp);
                net_idx
            };
            self.comps[new_comp.0 as usize] = Some(Comp {
                net: old_net,
                net_idx,
                points: new_points,
                wires: new_wires,
                label_counts: new_label_counts,
                pin_count: new_pins,
                label_total: new_labels,
            });
            new_comps.push(new_comp);
        }

        if bulk_compact {
            let mut write = 0usize;
            for read in 0..old.points.len() {
                let pt_id = old.points[read];
                if self.points.slots[pt_id as usize].as_ref().unwrap().1.comp == old_comp {
                    if write != read {
                        old.points[write] = pt_id;
                        self.points.slots[pt_id as usize]
                            .as_mut()
                            .unwrap()
                            .1
                            .comp_idx = write as u32;
                    }
                    write += 1;
                }
            }
            old.points.truncate(write);

            let mut write = 0usize;
            for read in 0..old.wires.len() {
                let wid = old.wires[read];
                if self.wires[wid.0 as usize].as_ref().unwrap().comp == old_comp {
                    if write != read {
                        old.wires[write] = wid;
                        self.wires[wid.0 as usize]
                            .as_mut()
                            .unwrap()
                            .set_comp_idx(write as u32);
                    }
                    write += 1;
                }
            }
            old.wires.truncate(write);
        }

        self.comps[old_comp.0 as usize] = Some(old);

        // Detach every unlabelled piece immediately; if the net carries >= 2 distinct labels,
        // schedule a single logical re-flood for Phase B.
        for &nc in &new_comps {
            if self.comps[nc.0 as usize]
                .as_ref()
                .unwrap()
                .label_counts
                .is_empty()
            {
                self.detach_comp_to_new_net(nc, old_net);
            }
        }
        let old_unlabelled = self.comps[old_comp.0 as usize]
            .as_ref()
            .unwrap()
            .label_counts
            .is_empty();
        if old_unlabelled && self.nets[old_net.0 as usize].as_ref().unwrap().comps.len() > 1 {
            self.detach_comp_to_new_net(old_comp, old_net);
        }
        if self.nets[old_net.0 as usize]
            .as_ref()
            .unwrap()
            .label_counts
            .len()
            >= 2
        {
            self.pending.mark_net_dirty(old_net);
        }
    }

    /// Re-partitions `net_id`'s geometric components into connected logical nets using a single
    /// union-find over the net's distinct label texts (usually `m = 2`, avoiding bipartite graph
    /// construction, `FxHashMap` hashing and `Arc::clone` in the component loop).
    fn re_flood_net(&mut self, net_id: NetId) {
        if self.delta.active {
            let mc = self.nets[net_id.0 as usize].as_ref().unwrap().member_count;
            self.delta.record_net_before(net_id, mc);
        }
        let net_ref = self.nets[net_id.0 as usize].as_mut().unwrap();
        let all_comps = mem::take(&mut net_ref.comps);
        let orig_labels = mem::take(&mut net_ref.label_counts);
        let orig_mc = net_ref.member_count;
        net_ref.member_count = 0;

        if all_comps.len() <= 1 {
            let mut label_counts = LabelCounts::new();
            let mut member_count = 0u32;
            if let Some(&cid) = all_comps.first() {
                let comp = self.comps[cid.0 as usize].as_mut().unwrap();
                comp.net = net_id;
                comp.net_idx = 0;
                member_count = comp.member_count();
                for (text, count) in &comp.label_counts {
                    inc_label_count(&mut label_counts, text, *count);
                    self.label_nets.insert(Arc::clone(text), net_id);
                }
            }
            let net = self.nets[net_id.0 as usize].as_mut().unwrap();
            net.comps = all_comps;
            net.label_counts = label_counts;
            net.member_count = member_count;
            return;
        }

        let m = orig_labels.len();
        if m == 0 {
            // Every component is unlabelled: keep the largest on `net_id` and detach the rest.
            let mut best_pos = 0usize;
            let mut best_mc = 0u32;
            for (pos, &cid) in all_comps.iter().enumerate() {
                let mc = self.comps[cid.0 as usize].as_ref().unwrap().member_count();
                if mc > best_mc {
                    best_mc = mc;
                    best_pos = pos;
                }
            }
            let wires_len = self.wires.len();
            let labels_len = self.labels.len();
            let keep_cid = all_comps[best_pos];
            {
                let comp = self.comps[keep_cid.0 as usize].as_mut().unwrap();
                comp.net = net_id;
                comp.net_idx = 0;
                let net = self.nets[net_id.0 as usize].as_mut().unwrap();
                net.comps = smallvec![keep_cid];
                net.label_counts = LabelCounts::new();
                net.member_count = comp.member_count();
            }
            for (pos, &cid) in all_comps.iter().enumerate() {
                if pos == best_pos {
                    continue;
                }
                let mc = {
                    let comp = self.comps[cid.0 as usize].as_ref().unwrap();
                    if self.delta.active {
                        self.delta.record_comp_members_before(
                            comp,
                            &self.points,
                            net_id,
                            wires_len,
                            labels_len,
                        );
                    }
                    comp.member_count()
                };
                let new_net = self.alloc_net(Net {
                    comps: smallvec![cid],
                    label_counts: LabelCounts::new(),
                    member_count: mc,
                });
                let comp = self.comps[cid.0 as usize].as_mut().unwrap();
                comp.net = new_net;
                comp.net_idx = 0;
            }
            return;
        }

        // Map label texts to `0..m`: linear scan with `Arc::ptr_eq` fast path for small `m`,
        // borrowed `FxHashMap<&str, usize>` for large `m`.
        let label_map: Option<FxHashMap<&str, usize>> = if m > 8 {
            let mut map = FxHashMap::default();
            map.reserve(m * 2);
            for (i, (text, _)) in orig_labels.iter().enumerate() {
                map.insert(text.as_ref(), i);
            }
            Some(map)
        } else {
            None
        };

        let find_label = |text: &Arc<str>| -> usize {
            if let Some(ref map) = label_map {
                map[text.as_ref()]
            } else {
                for (i, (existing, _)) in orig_labels.iter().enumerate() {
                    if Arc::ptr_eq(existing, text) || existing.as_ref() == text.as_ref() {
                        return i;
                    }
                }
                unreachable!("component label missing from net.label_counts")
            }
        };

        #[inline]
        fn uf_find(parent: &mut [u32], mut x: u32) -> u32 {
            while parent[x as usize] != x {
                let p = parent[x as usize];
                parent[x as usize] = parent[p as usize];
                x = p;
            }
            x
        }

        let mut parent: SmallVec<[u32; 8]> = (0..m as u32).collect();
        let mut distinct_roots = m;
        let mut unlabelled_count = 0usize;

        // Pass 1: union co-occurring label texts across `all_comps`.
        for &cid in &all_comps {
            let comp = self.comps[cid.0 as usize].as_ref().unwrap();
            if comp.label_counts.is_empty() {
                unlabelled_count += 1;
            } else if comp.label_counts.len() >= 2 {
                let r0 = uf_find(&mut parent, find_label(&comp.label_counts[0].0) as u32);
                for (text, _) in &comp.label_counts[1..] {
                    let ri = uf_find(&mut parent, find_label(text) as u32);
                    if ri != r0 {
                        parent[ri as usize] = r0;
                        distinct_roots -= 1;
                    }
                }
            }
        }

        // Fast exit: the net stayed one connected logical group.
        if distinct_roots == 1 && unlabelled_count == 0 {
            let net = self.nets[net_id.0 as usize].as_mut().unwrap();
            net.comps = all_comps;
            net.label_counts = orig_labels;
            net.member_count = orig_mc;
            return;
        }

        // Assign dense group indices `0..distinct_roots` in deterministic `orig_labels` order.
        let mut label_group: SmallVec<[u32; 8]> = smallvec![0; m];
        let mut root_to_group: SmallVec<[u32; 8]> = smallvec![u32::MAX; m];
        let mut next_group = 0u32;
        for i in 0..m {
            let r = uf_find(&mut parent, i as u32) as usize;
            if root_to_group[r] == u32::MAX {
                root_to_group[r] = next_group;
                next_group += 1;
            }
            label_group[i] = root_to_group[r];
        }
        debug_assert_eq!(next_group as usize, distinct_roots);

        struct Group {
            comps: SmallVec<[CompId; 4]>,
            label_counts: LabelCounts,
            member_count: u32,
        }
        let est_cap = if all_comps.len() > 8 {
            all_comps.len() / distinct_roots + 4
        } else {
            0
        };
        let mut groups: SmallVec<[Group; 4]> = (0..distinct_roots)
            .map(|_| Group {
                comps: if est_cap > 4 {
                    SmallVec::with_capacity(est_cap)
                } else {
                    SmallVec::new()
                },
                label_counts: LabelCounts::new(),
                member_count: 0,
            })
            .collect();

        // Pass 2: bucket components into their label group (or `unlabelled`).
        let mut unlabelled: SmallVec<[CompId; 4]> = SmallVec::with_capacity(unlabelled_count);
        for &cid in &all_comps {
            let comp = self.comps[cid.0 as usize].as_ref().unwrap();
            if comp.label_counts.is_empty() {
                unlabelled.push(cid);
            } else {
                let g = label_group[find_label(&comp.label_counts[0].0)] as usize;
                groups[g].comps.push(cid);
                groups[g].member_count += comp.member_count();
            }
        }
        drop(label_map);

        // Move each `(text, total_count)` from `orig_labels` once into its group (zero cloning).
        for (i, pair) in orig_labels.into_iter().enumerate() {
            groups[label_group[i] as usize].label_counts.push(pair);
        }

        // Keep the largest labelled group on `net_id` (tie-break lowest group index) to minimise
        // `comp.net` writes and `DeltaRecorder` member recording.
        let mut keep_g = 0usize;
        for (g, grp) in groups.iter().enumerate().skip(1) {
            if grp.member_count > groups[keep_g].member_count {
                keep_g = g;
            }
        }

        let wires_len = self.wires.len();
        let labels_len = self.labels.len();
        for (g, grp) in groups.into_iter().enumerate() {
            if g == keep_g {
                for (idx, &cid) in grp.comps.iter().enumerate() {
                    let comp = self.comps[cid.0 as usize].as_mut().unwrap();
                    comp.net = net_id;
                    comp.net_idx = u32::try_from(idx).expect("net comp overflow");
                }
                let net = self.nets[net_id.0 as usize].as_mut().unwrap();
                net.comps = grp.comps;
                net.label_counts = grp.label_counts;
                net.member_count = grp.member_count;
            } else {
                if self.delta.active {
                    if grp.comps.len() > 8 {
                        if self.delta.wire_pre.len() < wires_len {
                            self.delta.wire_pre.resize(wires_len, (0, NET_NONE));
                        }
                        if self.delta.label_pre.len() < labels_len {
                            self.delta.label_pre.resize(labels_len, (0, NET_NONE));
                        }
                        self.delta.touched_wires.reserve(grp.comps.len());
                        self.delta.touched_labels.reserve(grp.comps.len());
                    }
                    for &cid in &grp.comps {
                        let comp = self.comps[cid.0 as usize].as_ref().unwrap();
                        self.delta.record_comp_members_before(
                            comp,
                            &self.points,
                            net_id,
                            wires_len,
                            labels_len,
                        );
                    }
                }
                let new_net = self.alloc_net(Net {
                    comps: SmallVec::new(),
                    label_counts: LabelCounts::new(),
                    member_count: 0,
                });
                for (idx, &cid) in grp.comps.iter().enumerate() {
                    let comp = self.comps[cid.0 as usize].as_mut().unwrap();
                    comp.net = new_net;
                    comp.net_idx = u32::try_from(idx).expect("net comp overflow");
                }
                for (text, _) in &grp.label_counts {
                    self.label_nets.insert(Arc::clone(text), new_net);
                }
                let net = self.nets[new_net.0 as usize].as_mut().unwrap();
                net.comps = grp.comps;
                net.label_counts = grp.label_counts;
                net.member_count = grp.member_count;
            }
        }

        for cid in unlabelled {
            let mc = {
                let comp = self.comps[cid.0 as usize].as_ref().unwrap();
                if self.delta.active {
                    self.delta.record_comp_members_before(
                        comp,
                        &self.points,
                        net_id,
                        wires_len,
                        labels_len,
                    );
                }
                comp.member_count()
            };
            let new_net = self.alloc_net(Net {
                comps: smallvec![cid],
                label_counts: LabelCounts::new(),
                member_count: mc,
            });
            let comp = self.comps[cid.0 as usize].as_mut().unwrap();
            comp.net = new_net;
            comp.net_idx = 0;
        }
    }
}

/// Increments `text` in `counts` by `delta`. Returns `true` if `text` was newly inserted.
fn inc_label_count(counts: &mut LabelCounts, text: &Arc<str>, delta: u32) -> bool {
    for (existing, count) in counts.iter_mut() {
        if Arc::ptr_eq(existing, text) || existing.as_ref() == text.as_ref() {
            *count += delta;
            return false;
        }
    }
    counts.push((Arc::clone(text), delta));
    true
}

/// Decrements `text` in `counts` by 1. Returns `true` if `text`'s count hit 0 and was removed.
fn dec_label_count(counts: &mut LabelCounts, text: &Arc<str>) -> bool {
    if let Some(pos) = counts
        .iter()
        .position(|(existing, _)| Arc::ptr_eq(existing, text) || existing.as_ref() == text.as_ref())
    {
        if counts[pos].1 > 1 {
            counts[pos].1 -= 1;
            false
        } else {
            counts.swap_remove(pos);
            true
        }
    } else {
        false
    }
}

/// Zero-allocation adaptive sort for touched member lists in `finish_tx`.
///
/// Component member lists are typically ascending except for a handful of displaced elements
/// (high elements moved toward the front by `swap_remove`, or small elements appended at the
/// back). Resolves up to 16 displaced elements in one in-place linear scan + merge with zero
/// heap allocation, and falls back to `sort_unstable_by_key` otherwise.
fn sort_mostly_sorted_by_key<T: Copy, K: Ord>(s: &mut [T], mut key: impl FnMut(&T) -> K) {
    let n = s.len();
    if n <= 1 {
        return;
    }
    // If the slice is mostly descending (e.g. a split piece collected in reverse BFS order,
    // possibly with a few `swap_remove`-displaced elements at the front), reversing turns it
    // into a mostly-ascending slice handled in-place below.
    if n >= 8 && key(&s[n / 4]) > key(&s[(3 * n) / 4]) {
        s.reverse();
    }
    let Some(inv) = (0..n - 1).find(|&i| key(&s[i]) > key(&s[i + 1])) else {
        return;
    };
    const MAX_OUTLIERS: usize = 16;
    // Decide whether `s[inv]` is a high outlier (e.g. from `swap_remove`) or `s[inv + 1]` is a
    // low outlier (e.g. appended at the tail). Checking a 17-element lookahead handles multiple
    // interleaved high outliers (such as `[..., 19997, 10004, 19998, 10005, ...]`).
    let inv_key = key(&s[inv]);
    let lookahead_end = (inv + MAX_OUTLIERS + 2).min(n);
    let below_count = ((inv + 1)..lookahead_end)
        .filter(|&j| key(&s[j]) < inv_key)
        .count();
    let is_high_outlier = inv_key > key(&s[n - 1])
        || (lookahead_end - (inv + 1) > MAX_OUTLIERS / 2 && below_count > MAX_OUTLIERS / 2);
    if !is_high_outlier {
        // Low-outlier case (e.g. small ids appended at the tail).
        let mut outliers = [s[0]; MAX_OUTLIERS];
        let mut k = 0usize;
        let mut kept = inv + 1;
        let mut last_key = inv_key;
        let mut i = inv + 1;
        while i < n {
            let elem = s[i];
            let ek = key(&elem);
            if ek >= last_key {
                if kept != i {
                    s[kept] = elem;
                }
                kept += 1;
                last_key = ek;
            } else if k < MAX_OUTLIERS {
                outliers[k] = elem;
                k += 1;
            } else {
                // `kept + k == i`: restore the exact multiset before fallback sort.
                s[kept..kept + k].copy_from_slice(&outliers[..k]);
                s.sort_unstable_by_key(key);
                return;
            }
            i += 1;
        }
        debug_assert_eq!(kept + k, n);
        outliers[..k].sort_unstable_by_key(&mut key);
        let mut a = kept;
        let mut b = k;
        let mut out = n;
        while b > 0 {
            out -= 1;
            if a > 0 && key(&s[a - 1]) > key(&outliers[b - 1]) {
                a -= 1;
                s[out] = s[a];
            } else {
                b -= 1;
                s[out] = outliers[b];
            }
        }
    } else {
        // High-outlier case (e.g. `swap_remove` moved large ids near the front).
        let mut outliers = [s[0]; MAX_OUTLIERS];
        let mut k = 0usize;
        let mut kept_start = n - 1;
        let mut min_key = key(&s[n - 1]);
        let mut i = n - 1;
        while i > 0 {
            i -= 1;
            let elem = s[i];
            let ek = key(&elem);
            if ek <= min_key {
                kept_start -= 1;
                if kept_start != i {
                    s[kept_start] = elem;
                }
                min_key = ek;
            } else if k < MAX_OUTLIERS {
                outliers[k] = elem;
                k += 1;
            } else {
                // `kept_start - (i + 1) == k`: restore the exact multiset before fallback sort.
                s[i + 1..kept_start].copy_from_slice(&outliers[..k]);
                s.sort_unstable_by_key(key);
                return;
            }
        }
        debug_assert_eq!(kept_start, k);
        outliers[..k].sort_unstable_by_key(&mut key);
        let mut a = k;
        let mut b = 0usize;
        let mut out = 0usize;
        while b < k {
            if a < n && key(&s[a]) < key(&outliers[b]) {
                s[out] = s[a];
                a += 1;
            } else {
                s[out] = outliers[b];
                b += 1;
            }
            out += 1;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn pt(x: i32, y: i32) -> Pt {
        Pt { x, y }
    }

    fn w(ax: i32, ay: i32, bx: i32, by: i32) -> Wire {
        Wire {
            a: pt(ax, ay),
            b: pt(bx, by),
        }
    }

    fn lbl(x: i32, y: i32, text: &str) -> Label {
        Label {
            at: pt(x, y),
            text: Arc::from(text),
        }
    }

    pub(crate) fn assert_invariants(c: &Connectivity) {
        assert!(
            c.pending.is_empty(),
            "pending splits must be flushed before invariants hold"
        );
        let free: BTreeSet<_> = c.points.free.iter().copied().collect();
        assert_eq!(free.len(), c.points.free.len());
        for (id, entry) in c.points.slots.iter().enumerate() {
            let id = u32::try_from(id).expect("point slot fits u32");
            if let Some((at, _)) = entry {
                assert_eq!(c.points.index.get(at), Some(&id));
                assert!(!free.contains(&id));
            } else {
                assert!(free.contains(&id));
            }
        }
        assert_eq!(c.points.index.len() + free.len(), c.points.slots.len());
        for entry in c.wires.iter().flatten() {
            assert_eq!(
                entry.ends,
                [c.points.index[&entry.wire.a], c.points.index[&entry.wire.b]]
            );
        }
        let mut points = BTreeSet::new();
        let mut wires = BTreeSet::new();
        let mut comps = BTreeSet::new();
        for (ni, net) in c
            .nets
            .iter()
            .enumerate()
            .filter_map(|(i, n)| n.as_ref().map(|n| (i, n)))
        {
            let mut counts = LabelCounts::new();
            let mut net_members = 0u32;
            for (ci, &cid) in net.comps.iter().enumerate() {
                assert!(comps.insert(cid.0));
                let comp = c.comps[cid.0 as usize].as_ref().unwrap();
                assert_eq!((comp.net, comp.net_idx), (NetId(ni as u32), ci as u32));
                assert!(!comp.points.is_empty(), "live comp must have >= 1 point");
                let mut local = LabelCounts::new();
                let mut local_pins = 0u32;
                let mut local_labels = 0u32;
                for (pi, &point_id) in comp.points.iter().enumerate() {
                    let at = c.points.slots[point_id as usize].as_ref().unwrap().0;
                    assert!(points.insert((at.x, at.y)));
                    let slot = &c.points[&at];
                    assert!(!slot.is_empty());
                    assert_eq!((slot.comp, slot.comp_idx), (cid, pi as u32));
                    for &id in &slot.wires {
                        let w = &c.wires[id.0 as usize].as_ref().unwrap().wire;
                        assert!(at == w.a || at == w.b);
                    }
                    for &id in &slot.labels {
                        let l = c.labels[id.0 as usize].as_ref().unwrap();
                        assert_eq!(at, l.at);
                        assert_eq!(l.point_id, point_id);
                        inc_label_count(&mut local, &l.text, 1);
                        local_labels += 1;
                    }
                    for &(id, pin) in &slot.pins {
                        assert_eq!(c.parts[id.0 as usize].as_ref().unwrap()[pin as usize], at);
                        local_pins += 1;
                    }
                }
                assert_eq!(comp.pin_count, local_pins);
                assert_eq!(comp.label_total, local_labels);
                net_members += comp.member_count();
                local.sort();
                let mut expected = comp.label_counts.clone();
                expected.sort();
                assert_eq!(local, expected);
                for (text, n) in &local {
                    inc_label_count(&mut counts, text, *n);
                }
                let mut tree_wire_count = 0usize;
                for (wi, &id) in comp.wires.iter().enumerate() {
                    assert!(wires.insert(id.0));
                    let w = c.wires[id.0 as usize].as_ref().unwrap();
                    assert_eq!((w.comp, w.comp_idx()), (cid, wi as u32));
                    if w.in_tree() {
                        tree_wire_count += 1;
                    }
                    for at in [w.wire.a, w.wire.b] {
                        assert!(c.points[&at].wires.contains(&id));
                    }
                }
                // Spanning-Forest Invariant (SFI): in_tree wires form a spanning tree of comp.points.
                assert_eq!(
                    tree_wire_count + 1,
                    comp.points.len(),
                    "SFI violated on comp {cid:?}: tree_wires={tree_wire_count}, points={}",
                    comp.points.len()
                );
                let mut visited_pts = BTreeSet::new();
                let mut q = VecDeque::new();
                let root = comp.points[0];
                visited_pts.insert(root);
                q.push_back(root);
                while let Some(u) = q.pop_front() {
                    let slot = &c.points.slots[u as usize].as_ref().unwrap().1;
                    for &wid in &slot.wires {
                        let we = c.wires[wid.0 as usize].as_ref().unwrap();
                        if !we.in_tree() {
                            continue;
                        }
                        let v = if we.ends[0] == u {
                            we.ends[1]
                        } else {
                            we.ends[0]
                        };
                        assert_eq!(
                            c.points.slots[v as usize].as_ref().unwrap().1.comp,
                            cid,
                            "tree wire crosses component boundary"
                        );
                        if visited_pts.insert(v) {
                            q.push_back(v);
                        }
                    }
                }
                assert_eq!(
                    visited_pts.len(),
                    comp.points.len(),
                    "SFI violated on comp {cid:?}: tree wires do not span all {} points (visited {})",
                    comp.points.len(),
                    visited_pts.len()
                );
            }
            assert_eq!(net.member_count, net_members);
            counts.sort();
            let mut expected = net.label_counts.clone();
            expected.sort();
            assert_eq!(counts, expected);
            for (text, _) in &counts {
                assert_eq!(c.label_nets.get(text), Some(&NetId(ni as u32)));
            }
        }
        assert_eq!(points.len(), c.points.len());
        assert_eq!(wires.len(), c.wires.iter().flatten().count());
        assert_eq!(comps.len(), c.comps.iter().flatten().count());
        assert_eq!(c.live_nets, c.nets.iter().flatten().count());
        for (i, l) in c
            .labels
            .iter()
            .enumerate()
            .filter_map(|(i, l)| l.as_ref().map(|l| (i, l)))
        {
            assert!(c.points[&l.at].labels.contains(&LabelId(i as u32)));
            assert_eq!(l.point_id, c.points.index[&l.at]);
        }
        for (i, pins) in c
            .parts
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.as_ref().map(|p| (i, p)))
        {
            for (pin, at) in pins.iter().enumerate() {
                assert!(c.points[at].pins.contains(&(PartId(i as u32), pin as u32)));
            }
        }
        assert_eq!(
            c.free_comps.iter().copied().collect::<BTreeSet<_>>(),
            c.comps
                .iter()
                .enumerate()
                .filter_map(|(i, c)| c.is_none().then_some(i as u32))
                .collect()
        );
        assert_eq!(
            c.free_nets.iter().copied().collect::<BTreeSet<_>>(),
            c.nets
                .iter()
                .enumerate()
                .filter_map(|(i, n)| n.is_none().then_some(i as u32))
                .collect()
        );
    }

    pub(crate) fn assert_partitions(a: &Connectivity, b: &Connectivity) {
        assert_invariants(a);
        assert_invariants(b);
        assert_eq!(a.net_count(), b.net_count());
        let mut forward = BTreeMap::new();
        let mut reverse = BTreeMap::new();
        assert_eq!(a.points.len(), b.points.len());
        let mut cf = BTreeMap::new();
        let mut cr = BTreeMap::new();
        for &at in a.points.keys() {
            let ac = a.points[&at].comp.0;
            let bc = b.points[&at].comp.0;
            assert_eq!(*cf.entry(ac).or_insert(bc), bc);
            assert_eq!(*cr.entry(bc).or_insert(ac), ac);
            let x = a.net_at(at).unwrap();
            let y = b.net_at(at).unwrap();
            assert_eq!(*forward.entry(x).or_insert(y), y);
            assert_eq!(*reverse.entry(y).or_insert(x), x);
        }
    }

    /// Compares two `Connectivity` instances up to `NetId` isomorphism:
    /// - every live wire maps to a valid `NetId`, dead wires return `None`
    /// - the partition of live wires into nets and each net's label set match identically
    /// - `net_at` agrees on every live point
    fn assert_connectivity_eq(
        inc: &Connectivity,
        oracle: &Connectivity,
        all_wires: &[WireId],
        live_wires: &BTreeMap<u32, Wire>,
        live_labels: &BTreeMap<u32, Label>,
    ) {
        assert_partitions(inc, oracle);
        assert_eq!(inc.net_count(), oracle.net_count(), "net_count mismatch");

        let mut inc_buf = Vec::new();
        let mut orc_buf = Vec::new();
        let mut inc_lbls = Vec::new();
        let mut orc_lbls = Vec::new();

        for &wid in all_wires {
            let is_live = live_wires.contains_key(&wid.0);
            let inc_net = inc.net_of(wid);
            let orc_net = oracle.net_of(wid);
            assert_eq!(inc_net.is_some(), is_live, "live mismatch for {wid:?}");
            assert_eq!(orc_net.is_some(), is_live, "oracle mismatch for {wid:?}");
            if let (Some(ni), Some(no)) = (inc_net, orc_net) {
                inc.net_wires(ni, &mut inc_buf);
                oracle.net_wires(no, &mut orc_buf);
                inc_buf.sort_unstable_by_key(|id| id.0);
                orc_buf.sort_unstable_by_key(|id| id.0);
                // No duplicates in net_wires.
                let mut dedup_inc = inc_buf.clone();
                dedup_inc.dedup();
                assert_eq!(dedup_inc.len(), inc_buf.len(), "duplicate wires in net");
                assert_eq!(inc_buf, orc_buf, "net_wires mismatch for {wid:?}");

                inc.net_labels(ni, &mut inc_lbls);
                oracle.net_labels(no, &mut orc_lbls);
                inc_lbls.sort_unstable();
                orc_lbls.sort_unstable();
                assert_eq!(inc_lbls, orc_lbls, "net_labels mismatch for {wid:?}");
            }
        }

        // Check `net_at` equivalence at every label and wire endpoint.
        let mut all_pts = BTreeSet::new();
        for wire in live_wires.values() {
            all_pts.insert((wire.a.x, wire.a.y));
            all_pts.insert((wire.b.x, wire.b.y));
        }
        for label in live_labels.values() {
            all_pts.insert((label.at.x, label.at.y));
        }
        for (x, y) in all_pts {
            let p = pt(x, y);
            let ni = inc.net_at(p).expect("live point missing net_at in inc");
            let no = oracle
                .net_at(p)
                .expect("live point missing net_at in oracle");
            inc.net_wires(ni, &mut inc_buf);
            oracle.net_wires(no, &mut orc_buf);
            inc_buf.sort_unstable_by_key(|id| id.0);
            orc_buf.sort_unstable_by_key(|id| id.0);
            assert_eq!(inc_buf, orc_buf, "net_at wires mismatch at {p:?}");

            inc.net_labels(ni, &mut inc_lbls);
            oracle.net_labels(no, &mut orc_lbls);
            inc_lbls.sort_unstable();
            orc_lbls.sort_unstable();
            assert_eq!(inc_lbls, orc_lbls, "net_at labels mismatch at {p:?}");
        }
    }

    // ---- Durable INV10 regressions (PR27 follow-up) ----
    //
    // The oracle below is written from the test's own live-item model: it builds
    // point adjacency, floods geometric components, then floods component/label
    // bipartite groups. It never calls `Connectivity::rebuild*` and never reads
    // internal slots, component ids, or ordering, so a cached-slot, frontier, or
    // transfer bug cannot be mirrored by construction. `assert_invariants` is
    // the pre-existing reciprocal-index checker and is called in addition.

    fn grid_pt(i: usize) -> Pt {
        pt((i % 16) as i32, (i / 16) as i32)
    }

    fn assert_against_independent_model(
        c: &Connectivity,
        wires: &BTreeMap<u32, Wire>,
        labels: &BTreeMap<u32, Label>,
        parts: &BTreeMap<u32, Vec<Pt>>,
        probe_wire_ids: &[u32],
    ) {
        assert_invariants(c);
        let key = |p: Pt| (p.x, p.y);
        let mut occupied: BTreeSet<(i32, i32)> = BTreeSet::new();
        for wire in wires.values() {
            occupied.insert(key(wire.a));
            occupied.insert(key(wire.b));
        }
        for label in labels.values() {
            occupied.insert(key(label.at));
        }
        for pins in parts.values() {
            for &at in pins {
                occupied.insert(key(at));
            }
        }
        // Geometric flood from scratch over point adjacency.
        let mut adj: BTreeMap<(i32, i32), BTreeSet<(i32, i32)>> =
            occupied.iter().map(|&p| (p, BTreeSet::new())).collect();
        for wire in wires.values() {
            adj.get_mut(&key(wire.a)).unwrap().insert(key(wire.b));
            adj.get_mut(&key(wire.b)).unwrap().insert(key(wire.a));
        }
        let mut geom: BTreeMap<(i32, i32), usize> = BTreeMap::new();
        let mut ncomp = 0usize;
        for &start in &occupied {
            if geom.contains_key(&start) {
                continue;
            }
            let mut queue = VecDeque::from([start]);
            geom.insert(start, ncomp);
            while let Some(p) = queue.pop_front() {
                for &n in &adj[&p] {
                    if let std::collections::btree_map::Entry::Vacant(e) = geom.entry(n) {
                        e.insert(ncomp);
                        queue.push_back(n);
                    }
                }
            }
            ncomp += 1;
        }
        // Logical flood over (component, label-text) bipartite adjacency.
        let mut comp_texts: Vec<BTreeSet<String>> = vec![BTreeSet::new(); ncomp];
        let mut text_comps: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        for label in labels.values() {
            let ci = geom[&key(label.at)];
            let text = label.text.to_string();
            comp_texts[ci].insert(text.clone());
            text_comps.entry(text).or_default().insert(ci);
        }
        let mut logical_of_comp: Vec<Option<usize>> = vec![None; ncomp];
        let mut nnet = 0usize;
        for start in 0..ncomp {
            if logical_of_comp[start].is_some() {
                continue;
            }
            let mut queue = VecDeque::from([start]);
            logical_of_comp[start] = Some(nnet);
            let mut seen_texts: BTreeSet<String> = BTreeSet::new();
            while let Some(ci) = queue.pop_front() {
                for text in &comp_texts[ci] {
                    if seen_texts.insert(text.clone()) {
                        for &other in &text_comps[text] {
                            if logical_of_comp[other].is_none() {
                                logical_of_comp[other] = Some(nnet);
                                queue.push_back(other);
                            }
                        }
                    }
                }
            }
            nnet += 1;
        }
        assert_eq!(c.net_count(), nnet, "independent net_count mismatch");
        // NetId mapping must be a bijection from independent logical groups.
        let mut group_net: BTreeMap<usize, NetId> = BTreeMap::new();
        let mut net_group: BTreeMap<NetId, usize> = BTreeMap::new();
        for &p in &occupied {
            let group = logical_of_comp[geom[&p]].unwrap();
            let net = c
                .net_at(pt(p.0, p.1))
                .expect("occupied point has no net_at");
            assert_eq!(*group_net.entry(group).or_insert(net), net);
            assert_eq!(*net_group.entry(net).or_insert(group), group);
        }
        for &p in &[(999, 999), (-999, 999), (999, -999)] {
            if !occupied.contains(&p) {
                assert_eq!(c.net_at(pt(p.0, p.1)), None);
            }
        }
        // Expected members per logical group, computed once per group.
        let mut group_wires: BTreeMap<usize, BTreeSet<u32>> = BTreeMap::new();
        for (&id, wire) in wires {
            let group = logical_of_comp[geom[&key(wire.a)]].unwrap();
            group_wires.entry(group).or_default().insert(id);
        }
        let mut group_labels: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
        for label in labels.values() {
            let group = logical_of_comp[geom[&key(label.at)]].unwrap();
            group_labels
                .entry(group)
                .or_default()
                .insert(label.text.to_string());
        }
        for (&group, &net) in &group_net {
            let mut out = Vec::new();
            c.net_wires(net, &mut out);
            let actual: BTreeSet<u32> = out.iter().map(|id| id.0).collect();
            assert_eq!(out.len(), actual.len(), "duplicate wires in net_wires");
            assert_eq!(actual, group_wires.get(&group).cloned().unwrap_or_default());
            let mut texts = Vec::new();
            c.net_labels(net, &mut texts);
            let actual_texts: BTreeSet<String> = texts.iter().map(|t| t.to_string()).collect();
            assert_eq!(texts.len(), actual_texts.len(), "duplicate net labels");
            assert_eq!(
                actual_texts,
                group_labels.get(&group).cloned().unwrap_or_default()
            );
        }
        for &id in probe_wire_ids {
            match wires.get(&id) {
                Some(wire) => {
                    let group = logical_of_comp[geom[&key(wire.a)]].unwrap();
                    assert_eq!(c.net_of(WireId(id)), Some(group_net[&group]));
                    assert_eq!(c.net_of(WireId(id)), c.net_at(wire.a));
                    assert_eq!(c.net_of(WireId(id)), c.net_at(wire.b));
                }
                None => assert_eq!(c.net_of(WireId(id)), None),
            }
        }
    }

    fn m_add_wire(c: &mut Connectivity, wires: &mut BTreeMap<u32, Wire>, id: u32, wire: Wire) {
        c.add_wire(WireId(id), wire);
        wires.insert(id, wire);
    }
    fn m_remove_wire(c: &mut Connectivity, wires: &mut BTreeMap<u32, Wire>, id: u32) {
        assert_eq!(c.remove_wire(WireId(id)), wires.remove(&id));
    }
    fn m_add_label(c: &mut Connectivity, labels: &mut BTreeMap<u32, Label>, id: u32, label: Label) {
        c.add_label(LabelId(id), &label);
        labels.insert(id, label);
    }
    fn m_remove_label(c: &mut Connectivity, labels: &mut BTreeMap<u32, Label>, id: u32) {
        assert_eq!(c.remove_label(LabelId(id)), labels.remove(&id));
    }
    fn m_add_part(
        c: &mut Connectivity,
        parts: &mut BTreeMap<u32, Vec<Pt>>,
        id: u32,
        pins: Vec<Pt>,
    ) {
        c.add_part(PartId(id), &pins);
        parts.insert(id, pins);
    }
    fn m_remove_part(c: &mut Connectivity, parts: &mut BTreeMap<u32, Vec<Pt>>, id: u32) {
        assert_eq!(c.remove_part(PartId(id)), parts.remove(&id));
    }

    struct SeededRng(u64);
    impl SeededRng {
        fn next_u64(&mut self) -> u64 {
            // xorshift64*: deterministic, no new dependency.
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next_u64() % n as u64) as usize
        }
    }

    #[test]
    fn inv10_seeded_large_ids_against_independent_oracle() {
        // 256 wire ids (16x the committed proptest's id space), 64 label ids,
        // 32 part ids, 600 steps/config. Three configs keep debug runtime in
        // seconds while covering shared-text merging and unique-text geometry:
        // unique texts cannot hide a geometric split behind a logical union.
        let probe: Vec<u32> = (0..256).collect();
        for (seed, unique_labels) in [
            (0x9E37_79B9_7F4A_7C15u64, true),
            (0xD1B5_4A32_D192_ED03u64, false),
            (0x2545_F491_4F6C_DD1Du64, false),
        ] {
            let mut rng = SeededRng(seed);
            let mut c = Connectivity::new();
            let mut wires: BTreeMap<u32, Wire> = BTreeMap::new();
            let mut labels: BTreeMap<u32, Label> = BTreeMap::new();
            let mut parts: BTreeMap<u32, Vec<Pt>> = BTreeMap::new();
            for step in 0..600usize {
                match rng.below(16) {
                    0..=6 => {
                        let a = rng.below(256);
                        let b = if rng.below(2) == 0 {
                            (a / 16) * 16 + (a % 16 + 1 + rng.below(15)) % 16
                        } else {
                            (a % 16) + 16 * ((a / 16 + 1 + rng.below(15)) % 16)
                        };
                        let id = rng.below(256) as u32;
                        m_add_wire(
                            &mut c,
                            &mut wires,
                            id,
                            Wire {
                                a: grid_pt(a),
                                b: grid_pt(b),
                            },
                        );
                    }
                    7..=8 => {
                        let id = rng.below(256) as u32;
                        m_remove_wire(&mut c, &mut wires, id);
                    }
                    9..=10 => {
                        let id = rng.below(64) as u32;
                        let text = if unique_labels {
                            format!("U{id}")
                        } else {
                            format!("N{}", rng.below(12))
                        };
                        m_add_label(
                            &mut c,
                            &mut labels,
                            id,
                            Label {
                                at: grid_pt(rng.below(256)),
                                text: text.into(),
                            },
                        );
                    }
                    11 => {
                        let id = rng.below(64) as u32;
                        m_remove_label(&mut c, &mut labels, id);
                    }
                    12 => {
                        let id = rng.below(32) as u32;
                        let first = grid_pt(rng.below(256));
                        let second = grid_pt(rng.below(256));
                        // Duplicate a pin in place: coincident pins share a point.
                        let pins = vec![first, second, first];
                        m_add_part(&mut c, &mut parts, id, pins);
                    }
                    13 => {
                        let id = rng.below(32) as u32;
                        m_remove_part(&mut c, &mut parts, id);
                    }
                    14 => {
                        if step % 79 == 0 {
                            c.clear();
                            wires.clear();
                            labels.clear();
                            parts.clear();
                        } else {
                            // Rebuild-as-restore baseline, then keep editing
                            // incrementally; the oracle stays independent.
                            c = Connectivity::rebuild_with_parts(
                                wires.iter().map(|(&i, &w)| (WireId(i), w)),
                                labels.iter().map(|(&i, l)| (LabelId(i), l)),
                                parts.iter().map(|(&i, p)| (PartId(i), p)),
                            );
                        }
                    }
                    _ => {
                        let id = rng.below(256) as u32;
                        m_remove_wire(&mut c, &mut wires, id);
                    }
                }
                assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
            }
        }
    }

    #[test]
    fn split_both_frontiers_restore_parallel_and_cycle() {
        let probe: Vec<u32> = (0..220).collect();
        let mut c = Connectivity::new();
        let (mut wires, mut labels, mut parts) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        for i in 0..64u32 {
            m_add_wire(&mut c, &mut wires, i, w(i as i32, 0, i as i32 + 1, 0));
        }
        // Pin-only ends and distinct end labels survive every bridge removal.
        m_add_part(&mut c, &mut parts, 0, vec![pt(0, 0), pt(64, 0), pt(0, 0)]);
        m_add_label(&mut c, &mut labels, 0, lbl(0, 0, "LEFT"));
        m_add_label(&mut c, &mut labels, 1, lbl(64, 0, "RIGHT"));
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        // Middle, near-left (small A piece) and near-right (small B piece)
        // bridges, each removed and restored reversed, repeatedly.
        for bridge in [32u32, 1, 62, 32, 1, 62] {
            let wire = wires[&bridge];
            m_remove_wire(&mut c, &mut wires, bridge);
            assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
            assert!(c.net_at(pt(0, 0)).is_some(), "pin-only end must stay live");
            assert!(c.net_at(pt(64, 0)).is_some());
            m_add_wire(
                &mut c,
                &mut wires,
                bridge,
                Wire {
                    a: wire.b,
                    b: wire.a,
                },
            );
            assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        }
        // Parallel edges over segment 10..11: connectivity survives until the
        // last parallel edge is removed, then restores.
        m_add_wire(&mut c, &mut wires, 100, w(10, 0, 11, 0));
        m_add_wire(&mut c, &mut wires, 101, w(11, 0, 10, 0));
        for id in [10u32, 100, 101] {
            m_remove_wire(&mut c, &mut wires, id);
            assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        }
        for id in [10u32, 100, 101] {
            m_add_wire(&mut c, &mut wires, id, w(10, 0, 11, 0));
            assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        }
        // Cycle: removing one rectangle edge must not split; removing the
        // opposite edge must; restoring both must rejoin.
        for (id, wire) in [
            (200u32, w(100, 0, 110, 0)),
            (201, w(110, 0, 110, 10)),
            (202, w(110, 10, 100, 10)),
            (203, w(100, 10, 100, 0)),
        ] {
            m_add_wire(&mut c, &mut wires, id, wire);
        }
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        m_remove_wire(&mut c, &mut wires, 201);
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        assert_eq!(c.net_of(WireId(200)), c.net_of(WireId(202)));
        m_remove_wire(&mut c, &mut wires, 203);
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        assert_ne!(c.net_of(WireId(200)), c.net_of(WireId(202)));
    }

    #[test]
    fn high_degree_slot_reuse_and_live_replacement() {
        let probe: Vec<u32> = (0..260).collect();
        let mut c = Connectivity::new();
        let (mut wires, mut labels, mut parts) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        // Two hubs with 40 spokes each: point adjacency far beyond the inline
        // SmallVec capacities, joined by a single bridge.
        for i in 0..40u32 {
            m_add_wire(&mut c, &mut wires, i, w(0, 0, i as i32 + 1, 0));
            m_add_wire(&mut c, &mut wires, 100 + i, w(200, 0, 200, i as i32 + 1));
        }
        m_add_wire(&mut c, &mut wires, 200, w(0, 0, 200, 0));
        m_add_label(&mut c, &mut labels, 0, lbl(0, 0, "HUB-A"));
        m_add_part(&mut c, &mut parts, 0, vec![pt(0, 0), pt(200, 0), pt(0, 0)]);
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        for _ in 0..3 {
            m_remove_wire(&mut c, &mut wires, 200);
            assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
            m_add_wire(&mut c, &mut wires, 200, w(200, 0, 0, 0));
            assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        }
        // Live replacement of the same wire/label/part ids at new geometry.
        for round in 0..4i32 {
            m_add_wire(&mut c, &mut wires, 200, w(round, 50, round + 10, 50));
            m_add_label(&mut c, &mut labels, 0, lbl(round, 50, "MOVED"));
            m_add_part(&mut c, &mut parts, 0, vec![pt(round, 50)]);
            assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        }
        // Free every point of a chain, then build elsewhere: internal slots
        // are recycled and reciprocal indices are checked by the oracle.
        for round in 0..5i32 {
            for i in 0..12u32 {
                m_add_wire(
                    &mut c,
                    &mut wires,
                    210 + i,
                    w(300 + i as i32, round * 20, 301 + i as i32, round * 20),
                );
            }
            assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
            for i in 0..12u32 {
                m_remove_wire(&mut c, &mut wires, 210 + i);
            }
            assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        }
    }

    #[test]
    fn unique_labels_do_not_hide_geometric_splits_at_large_ids() {
        let probe: Vec<u32> = (0..256).collect();
        let mut c = Connectivity::new();
        let (mut wires, mut labels, parts) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        m_add_wire(&mut c, &mut wires, 200, w(0, 0, 10, 0));
        m_add_wire(&mut c, &mut wires, 201, w(100, 0, 110, 0));
        m_add_label(&mut c, &mut labels, 60, lbl(0, 0, "ONLY-A"));
        m_add_label(&mut c, &mut labels, 61, lbl(100, 0, "ONLY-B"));
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        assert_ne!(c.net_of(WireId(200)), c.net_of(WireId(201)));
        // Same text merges logically; replacing it back splits again.
        m_add_label(&mut c, &mut labels, 61, lbl(100, 0, "ONLY-A"));
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        assert_eq!(c.net_of(WireId(200)), c.net_of(WireId(201)));
        m_add_label(&mut c, &mut labels, 61, lbl(100, 0, "ONLY-B"));
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        assert_ne!(c.net_of(WireId(200)), c.net_of(WireId(201)));
    }

    #[test]
    fn stamp_wrap_across_repeated_splits_and_cycle_meeting() {
        let probe: Vec<u32> = (0..64).collect();
        let mut c = Connectivity::new();
        let (mut wires, labels, parts) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        for i in 0..24u32 {
            m_add_wire(&mut c, &mut wires, i, w(i as i32, 0, i as i32 + 1, 0));
        }
        // Two stamps are reserved per split search; start just below wrap so
        // successive searches cross u32::MAX between and within searches.
        c.visit_gen = u32::MAX - 3;
        for bridge in [12u32, 6, 18, 3, 21, 12] {
            if wires.contains_key(&bridge) {
                m_remove_wire(&mut c, &mut wires, bridge);
            } else {
                m_add_wire(
                    &mut c,
                    &mut wires,
                    bridge,
                    w(bridge as i32, 0, bridge as i32 + 1, 0),
                );
            }
            assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        }
        // A cycle meeting (no split) also consumes stamps across the wrap.
        for (id, wire) in [
            (40u32, w(100, 0, 110, 0)),
            (41, w(110, 0, 110, 10)),
            (42, w(110, 10, 100, 10)),
            (43, w(100, 10, 100, 0)),
        ] {
            m_add_wire(&mut c, &mut wires, id, wire);
        }
        c.visit_gen = u32::MAX - 1;
        m_remove_wire(&mut c, &mut wires, 41);
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        assert_eq!(c.net_of(WireId(40)), c.net_of(WireId(42)));
    }

    #[test]
    #[should_panic(expected = "invalid wire")]
    fn rejects_zero_length_wire() {
        Connectivity::new().add_wire(WireId(0), w(0, 0, 0, 0));
    }

    #[test]
    fn crossing_wires_do_not_connect_and_cycle_remove_stays_connected() {
        let mut c = Connectivity::new();
        let w0 = WireId(0);
        let w1 = WireId(1);
        c.add_wire(w0, w(-100, 0, 100, 0));
        c.add_wire(w1, w(0, -100, 0, 100));
        assert_ne!(c.net_of(w0), c.net_of(w1));

        // Build a 4-wire loop around (0,0)-(10,10); removing one wire keeps all remaining 3 connected.
        let l0 = WireId(2);
        let l1 = WireId(3);
        let l2 = WireId(4);
        let l3 = WireId(5);
        c.add_wire(l0, w(0, 0, 10, 0));
        c.add_wire(l1, w(10, 0, 10, 10));
        c.add_wire(l2, w(10, 10, 0, 10));
        c.add_wire(l3, w(0, 10, 0, 0));
        assert_eq!(c.net_of(l0), c.net_of(l1));
        assert_eq!(c.net_of(l1), c.net_of(l2));
        assert_eq!(c.net_of(l2), c.net_of(l3));
        assert_ne!(c.net_of(l0), c.net_of(w0));
        assert_ne!(c.net_of(l0), c.net_of(w1));

        c.remove_wire(l1);
        assert_eq!(c.net_of(l1), None);
        assert_eq!(c.net_of(l0), c.net_of(l2));
        assert_eq!(c.net_of(l2), c.net_of(l3));

        // Removing the opposite wire splits the chain into (l0) and (l2).
        c.remove_wire(l3);
        assert_ne!(c.net_of(l0), c.net_of(l2));
        let mut buf = Vec::new();
        c.net_wires(c.net_of(l0).unwrap(), &mut buf);
        assert_eq!(buf, vec![l0]);
        c.net_wires(c.net_of(l2).unwrap(), &mut buf);
        assert_eq!(buf, vec![l2]);
    }

    #[test]
    fn missing_ids_duplicate_ids_and_parallel_wires() {
        let mut c = Connectivity::new();
        assert_eq!(c.remove_wire(WireId(99)), None);
        assert_eq!(c.remove_label(LabelId(99)), None);
        assert_eq!(c.net_of(WireId(99)), None);
        assert_eq!(c.net_at(pt(0, 0)), None);

        let mut buf = vec![WireId(1)];
        c.net_wires(NetId(99), &mut buf);
        assert!(buf.is_empty());

        // Parallel wires between same endpoints stay connected when one is removed.
        c.add_wire(WireId(0), w(0, 0, 10, 0));
        c.add_wire(WireId(1), w(0, 0, 10, 0));
        assert_eq!(c.net_of(WireId(0)), c.net_of(WireId(1)));
        c.remove_wire(WireId(0));
        assert_eq!(c.net_of(WireId(0)), None);
        assert!(c.net_of(WireId(1)).is_some());

        // Re-adding an existing WireId replaces it cleanly.
        c.add_wire(WireId(1), w(100, 0, 110, 0));
        assert_eq!(c.net_at(pt(0, 0)), None);
        assert!(c.net_at(pt(100, 0)).is_some());

        c.clear();
        assert_eq!(c.net_count(), 0);
        assert_eq!(c.net_of(WireId(1)), None);
    }

    #[test]
    fn net_labels_join_and_split_nets_including_shorted_multi_labels() {
        let mut c = Connectivity::new();
        let w0 = WireId(0);
        let w1 = WireId(1);
        let w2 = WireId(2);
        c.add_wire(w0, w(0, 0, 10, 0));
        c.add_wire(w1, w(100, 0, 110, 0));
        c.add_wire(w2, w(200, 0, 210, 0));
        assert_ne!(c.net_of(w0), c.net_of(w1));

        // Two unconnected wires given the same label share a NetId.
        let la = LabelId(0);
        let lb = LabelId(1);
        c.add_label(la, &lbl(0, 0, "VCC"));
        c.add_label(lb, &lbl(100, 0, "VCC"));
        assert_eq!(c.net_of(w0), c.net_of(w1));

        // Removing one label separates them again.
        c.remove_label(la);
        assert_ne!(c.net_of(w0), c.net_of(w1));

        // Multi-label bridge: w0 gets "A", w1 gets "B", w2 gets both "A" and "B" via bridge wire.
        c.add_label(LabelId(2), &lbl(0, 0, "A"));
        c.add_label(LabelId(3), &lbl(200, 0, "A"));
        let l_bridge = LabelId(4);
        c.add_label(l_bridge, &lbl(210, 0, "B"));
        c.add_label(LabelId(5), &lbl(100, 0, "B"));
        assert_eq!(c.net_of(w0), c.net_of(w1));
        assert_eq!(c.net_of(w0), c.net_of(w2));

        // Removing l_bridge disconnects w1 ("B") from {w0, w2} ("A").
        c.remove_label(l_bridge);
        assert_eq!(c.net_of(w0), c.net_of(w2));
        assert_ne!(c.net_of(w0), c.net_of(w1));
    }

    #[test]
    fn label_before_wire_and_split_leaving_labels_at_both_ends() {
        let mut c = Connectivity::new();
        c.add_label(LabelId(0), &lbl(0, 0, "N1"));
        c.add_label(LabelId(1), &lbl(10, 0, "N2"));
        c.add_label(LabelId(2), &lbl(50, 0, "N2"));
        c.add_wire(WireId(0), w(0, 0, 10, 0));
        c.add_wire(WireId(1), w(50, 0, 60, 0));
        assert_eq!(c.net_of(WireId(0)), c.net_of(WireId(1)));

        // Removing WireId(0) leaves (0,0) with "N1" and (10,0) with "N2" in separate nets.
        c.remove_wire(WireId(0));
        assert_ne!(c.net_at(pt(0, 0)), c.net_at(pt(10, 0)));
        assert_eq!(c.net_at(pt(10, 0)), c.net_of(WireId(1)));
    }

    #[test]
    fn split_search_reuses_slots_frontiers_and_preserves_the_oracle() {
        fn check(c: &Connectivity) {
            let wires: BTreeMap<_, _> = c
                .wires
                .iter()
                .enumerate()
                .filter_map(|(i, e)| e.map(|e| (i as u32, e.wire)))
                .collect();
            let labels: BTreeMap<_, _> = c
                .labels
                .iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    e.as_ref().map(|e| {
                        (
                            i as u32,
                            Label {
                                at: e.at,
                                text: e.text.clone(),
                            },
                        )
                    })
                })
                .collect();
            let oracle = Connectivity::rebuild_with_parts(
                wires.iter().map(|(&i, &w)| (WireId(i), w)),
                labels.iter().map(|(&i, l)| (LabelId(i), l)),
                c.parts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| p.as_ref().map(|p| (PartId(i as u32), p))),
            );
            assert_connectivity_eq(
                c,
                &oracle,
                &wires.keys().map(|&i| WireId(i)).collect::<Vec<_>>(),
                &wires,
                &labels,
            );
        }
        let mut c = Connectivity::new();
        // Reverse direction swaps the smaller side; pin-only ends remain live after removal.
        for reverse in [false, true] {
            c.clear();
            for i in 0..32 {
                c.add_wire(WireId(i), w(i as i32, 0, i as i32 + 1, 0));
            }
            c.add_part(PartId(0), &[pt(0, 0), pt(32, 0), pt(32, 0)]);
            for i in 0..8 {
                c.add_wire(WireId(40 + i), w(32, 0, 32, i as i32 + 1));
                c.add_label(
                    LabelId(i),
                    &lbl(32, i as i32 + 1, if i % 2 == 0 { "A" } else { "B" }),
                );
            }
            c.add_label(LabelId(9), &lbl(0, 0, "A"));
            c.add_label(LabelId(10), &lbl(15, 0, "B"));
            for id in [0, 15, 31, 40, 47] {
                let wire = c.remove_wire(WireId(id)).unwrap();
                check(&c);
                let restored = if reverse {
                    Wire {
                        a: wire.b,
                        b: wire.a,
                    }
                } else {
                    wire
                };
                c.add_wire(WireId(id), restored);
                check(&c);
            }
            // Free endpoint slots, reuse them elsewhere, then replace live wire and part IDs.
            c.remove_wire(WireId(47));
            check(&c);
            c.remove_label(LabelId(7));
            check(&c);
            c.add_wire(WireId(47), w(-10, 0, -9, 0));
            check(&c);
            c.add_wire(WireId(47), w(32, 0, 32, 8));
            check(&c);
            c.add_part(PartId(0), &[pt(-10, 0)]);
            check(&c);
            // Alternate path causes a search meeting; the existing component is unchanged.
            c.add_wire(WireId(80), w(0, 0, 32, 0));
            let component = c.wires[15].unwrap().comp;
            let before = c.comps[component.0 as usize]
                .as_ref()
                .unwrap()
                .points
                .clone();
            c.remove_wire(WireId(15));
            check(&c);
            assert_eq!(
                before,
                c.comps[component.0 as usize].as_ref().unwrap().points
            );
        }
    }

    #[test]
    fn visit_gen_wraparound_works() {
        let mut c = Connectivity::new();
        c.add_wire(WireId(0), w(0, 0, 10, 0));
        c.add_wire(WireId(1), w(10, 0, 10, 10));
        c.add_wire(WireId(2), w(10, 10, 0, 10));
        c.add_wire(WireId(3), w(0, 10, 0, 0));
        // WireId(3) closed the cycle so it is non-tree; removing it skips search without bumping visit_gen.
        assert!(!c.wires[3].unwrap().in_tree());
        c.visit_gen = u32::MAX - 1;
        c.remove_wire(WireId(3));
        assert_eq!(c.visit_gen, u32::MAX - 1);
        // Re-add WireId(3) as non-tree chord, then remove tree wire WireId(1) so tree search runs
        // across u32::MAX wraparound and promotes WireId(3) into the spanning forest.
        c.add_wire(WireId(3), w(0, 10, 0, 0));
        assert!(c.wires[1].unwrap().in_tree());
        assert!(!c.wires[3].unwrap().in_tree());
        c.remove_wire(WireId(1));
        assert_eq!(c.visit_gen, 2);
        assert!(c.wires[3].unwrap().in_tree());
        assert_eq!(c.net_of(WireId(0)), c.net_of(WireId(2)));
        // Removing promoted tree wire WireId(3) searches again and splits the cycle into two nets.
        c.remove_wire(WireId(3));
        assert_eq!(c.visit_gen, 4);
        assert_ne!(c.net_of(WireId(0)), c.net_of(WireId(2)));
        assert_invariants(&c);
    }

    #[test]
    fn net_wires_allocates_nothing_with_capacity() {
        let mut c = Connectivity::new();
        for i in 0..50 {
            c.add_wire(WireId(i), w(i as i32 * 10, 0, (i + 1) as i32 * 10, 0));
        }
        let net = c.net_of(WireId(0)).unwrap();
        let mut out = Vec::with_capacity(64);
        let ptr_before = out.as_ptr();
        let cap_before = out.capacity();
        c.net_wires(net, &mut out);
        assert_eq!(out.len(), 50);
        assert_eq!(out.as_ptr(), ptr_before);
        assert_eq!(out.capacity(), cap_before);
    }

    #[derive(Debug, Clone)]
    enum Edit {
        AddWire {
            ax: i32,
            ay: i32,
            len: i32,
            horiz: bool,
        },
        RemoveWire(usize),
        AddLabel {
            x: i32,
            y: i32,
            name: u8,
        },
        RemoveLabel(usize),
    }

    fn edit_strategy() -> impl Strategy<Value = Edit> {
        prop_oneof![
            4 => (-4i32..=4, -4i32..=4, 1i32..=3, any::<bool>()).prop_map(
                |(ax, ay, len, horiz)| Edit::AddWire { ax, ay, len, horiz }
            ),
            2 => (0usize..128).prop_map(Edit::RemoveWire),
            2 => (-4i32..=4, -4i32..=4, 0u8..5).prop_map(|(x, y, name)| Edit::AddLabel {
                x,
                y,
                name,
            }),
            1 => (0usize..128).prop_map(Edit::RemoveLabel),
        ]
    }

    proptest! {
        #![proptest_config(crate::proptest_config(256))]

        /// INV10: after every add/remove step, incremental connectivity equals a from-scratch rebuild.
        #[test]
        fn inv10_incremental_equals_rebuild_over_random_sequences(
            edits in prop::collection::vec(edit_strategy(), 1..200)
        ) {
            let mut inc = Connectivity::new();
            let mut live_wires: BTreeMap<u32, Wire> = BTreeMap::new();
            let mut live_wire_ids: Vec<u32> = Vec::new();
            let mut all_wires: Vec<WireId> = Vec::new();
            let mut live_labels: BTreeMap<u32, Label> = BTreeMap::new();
            let mut live_label_ids: Vec<u32> = Vec::new();
            let mut next_wire_id = 0u32;
            let mut next_label_id = 0u32;
            let mut parts = BTreeMap::<u32,Vec<Pt>>::new();
            let names = ["VCC", "GND", "CLK", "SDA", "SCL"];

            for (step, edit) in edits.into_iter().enumerate() {
                let id=PartId((step % 12) as u32);
                if step % 3 == 0 { inc.remove_part(id); parts.remove(&id.0); } else { let pins=vec![pt((step%7) as i32,0),pt(0,(step%5) as i32)]; inc.add_part(id,&pins); parts.insert(id.0,pins); }
                match edit {
                    Edit::AddWire { ax, ay, len, horiz } => {
                        let a = pt(ax, ay);
                        let b = if horiz { pt(ax + len, ay) } else { pt(ax, ay + len) };
                        let wire = Wire { a, b };
                        let id = WireId(next_wire_id % 16);
                        next_wire_id += 1;
                        inc.add_wire(id, wire);
                        live_wires.insert(id.0, wire);
                        if !live_wire_ids.contains(&id.0) {live_wire_ids.push(id.0);}
                        if !all_wires.contains(&id) {all_wires.push(id);}
                    }
                    Edit::RemoveWire(pick) => {
                        if !live_wire_ids.is_empty() {
                            let idx = pick % live_wire_ids.len();
                            let raw = live_wire_ids.swap_remove(idx);
                            let expected = live_wires.remove(&raw);
                            assert_eq!(inc.remove_wire(WireId(raw)), expected);
                        }
                    }
                    Edit::AddLabel { x, y, name } => {
                        let label = lbl(x, y, names[name as usize]);
                        let id = LabelId(next_label_id % 16);
                        next_label_id += 1;
                        inc.add_label(id, &label);
                        live_labels.insert(id.0, label);
                        if !live_label_ids.contains(&id.0) {live_label_ids.push(id.0);}
                    }
                    Edit::RemoveLabel(pick) => {
                        if !live_label_ids.is_empty() {
                            let idx = pick % live_label_ids.len();
                            let raw = live_label_ids.swap_remove(idx);
                            let expected = live_labels.remove(&raw);
                            assert_eq!(inc.remove_label(LabelId(raw)), expected);
                        }
                    }
                }

                let oracle = Connectivity::rebuild_with_parts(
                    live_wires.iter().map(|(&id, &w)| (WireId(id), w)),
                    live_labels.iter().map(|(&id, l)| (LabelId(id), l)),
                    parts.iter().map(|(&id,pins)|(PartId(id),pins)),
                );
                assert_connectivity_eq(&inc, &oracle, &all_wires, &live_wires, &live_labels);
            }
        }
    }

    // ---- C5.2 Spanning-forest replacement promotion & batched search (INV10 / CINV12) ----

    fn capture_connectivity_partition(c: &Connectivity) -> BTreeMap<NetId, BTreeSet<NetMember>> {
        let mut partition: BTreeMap<NetId, BTreeSet<NetMember>> = BTreeMap::new();
        for (i, w) in c.wires.iter().enumerate() {
            if w.is_some() {
                let wid = WireId(i as u32);
                let net = c.net_of(wid).expect("live wire has net");
                partition
                    .entry(net)
                    .or_default()
                    .insert(NetMember::Wire(wid));
            }
        }
        for (i, l) in c.labels.iter().enumerate() {
            if let Some(entry) = l {
                let lid = LabelId(i as u32);
                let net = c.net_at(entry.at).expect("live label has net");
                partition
                    .entry(net)
                    .or_default()
                    .insert(NetMember::Label(lid));
            }
        }
        for (i, pins) in c.parts.iter().enumerate() {
            if let Some(pins) = pins {
                let pid = PartId(i as u32);
                for (pin_idx, &at) in pins.iter().enumerate() {
                    let net = c.net_at(at).expect("live pin has net");
                    partition.entry(net).or_default().insert(NetMember::Pin {
                        part: pid,
                        pin: pin_idx as u32,
                    });
                }
            }
        }
        assert_eq!(partition.len(), c.net_count());
        partition
    }

    fn assert_strictly_ascending<T: Ord + std::fmt::Debug>(slice: &[T], name: &str) {
        for pair in slice.windows(2) {
            assert!(
                pair[0] < pair[1],
                "{name} must be strictly ascending & deduplicated: {pair:?}"
            );
        }
    }

    /// Independent CINV12 checker for a single `Connectivity` transaction (`begin_tx` -> `finish_tx`).
    fn assert_tx_cinv12(
        pre: &BTreeMap<NetId, BTreeSet<NetMember>>,
        post: &BTreeMap<NetId, BTreeSet<NetMember>>,
        delta: &NetDelta,
    ) {
        assert_strictly_ascending(&delta.retired, "net_delta.retired");
        assert_strictly_ascending(&delta.created, "net_delta.created");
        assert_strictly_ascending(
            &delta.labels.iter().map(|id| id.0).collect::<Vec<_>>(),
            "net_delta.labels",
        );
        assert_strictly_ascending(
            &delta.renumbered.iter().map(|r| r.from).collect::<Vec<_>>(),
            "net_delta.renumbered",
        );
        assert_strictly_ascending(
            &delta.moved.iter().map(|m| m.member).collect::<Vec<_>>(),
            "net_delta.moved",
        );
        assert_strictly_ascending(
            &delta.mapping.iter().map(|m| m.net).collect::<Vec<_>>(),
            "net_delta.mapping",
        );
        for m in &delta.mapping {
            assert!(!m.from.is_empty());
            assert_strictly_ascending(&m.from, "mapping.from");
        }
        for r in &delta.renumbered {
            assert_ne!(r.from, r.to);
        }
        for mv in &delta.moved {
            assert_ne!(mv.from, mv.to);
        }

        // Full CINV12 replay: applying delta to `pre` must reproduce exact `post` partition & NetIds.
        let mut pre_of: BTreeMap<NetMember, NetId> = BTreeMap::new();
        for (&net, members) in pre {
            for &m in members {
                pre_of.insert(m, net);
            }
        }
        let mut post_of: BTreeMap<NetMember, NetId> = BTreeMap::new();
        for (&net, members) in post {
            for &m in members {
                post_of.insert(m, net);
            }
        }
        let mut sim = pre.clone();
        // Step 1: remove removed members from their pre nets.
        for (&m, &from) in &pre_of {
            if !post_of.contains_key(&m) {
                assert!(sim.get_mut(&from).unwrap().remove(&m));
            }
        }
        // Step 2: lift `moved` members out of their pre nets.
        let mut in_transit = Vec::with_capacity(delta.moved.len());
        for &MovedMember { member, from, to } in &delta.moved {
            assert!(pre_of.contains_key(&member) && post_of.contains_key(&member));
            assert!(
                sim.get_mut(&from)
                    .unwrap_or_else(|| panic!("moved from net {from:?} missing"))
                    .remove(&member),
                "moved member {member:?} not in pre net {from:?}"
            );
            in_transit.push((member, to));
        }
        // Step 3: retire empty pre nets.
        for &net in &delta.retired {
            let members = sim
                .remove(&net)
                .unwrap_or_else(|| panic!("retired net {net:?} missing"));
            assert!(members.is_empty(), "retired net {net:?} not empty");
        }
        // Step 4: simultaneously remap `renumbered` nets.
        let mut renum_entries = Vec::with_capacity(delta.renumbered.len());
        for &NetRenumber { from, to } in &delta.renumbered {
            let members = sim
                .remove(&from)
                .unwrap_or_else(|| panic!("renumbered from net {from:?} missing"));
            assert!(!members.is_empty());
            renum_entries.push((to, members));
        }
        for (to, members) in renum_entries {
            assert!(
                sim.insert(to, members).is_none(),
                "renumbered target {to:?} collided"
            );
        }
        // Step 5: create newly allocated nets.
        for &net in &delta.created {
            assert!(
                sim.insert(net, BTreeSet::new()).is_none(),
                "created net {net:?} collided"
            );
        }
        // Step 6: place `moved` and newly added members into their post nets.
        for (member, to) in in_transit {
            assert!(sim.get_mut(&to).unwrap().insert(member));
        }
        for (&m, &to) in &post_of {
            if !pre_of.contains_key(&m) {
                assert!(sim.get_mut(&to).unwrap().insert(m));
            }
        }
        assert_eq!(
            sim, *post,
            "CINV12 replay must reproduce exact post partition and NetIds\ndelta={delta:?}"
        );

        // Verify exact `renumbered` and `mapping` minimality (matching `tests/net_delta.rs`).
        let mut expected_renumbered = Vec::new();
        let mut unchanged_post = BTreeSet::new();
        for (&pre_id, pre_members) in pre {
            for (&post_id, post_members) in post {
                if pre_members == post_members {
                    unchanged_post.insert(post_id);
                    if pre_id != post_id {
                        expected_renumbered.push(NetRenumber {
                            from: pre_id,
                            to: post_id,
                        });
                    }
                    break;
                }
            }
        }
        expected_renumbered.sort_unstable_by_key(|r| r.from);
        assert_eq!(
            delta.renumbered, expected_renumbered,
            "net_delta.renumbered mismatch"
        );

        let mut expected_mapping = Vec::new();
        for (&post_id, post_members) in post {
            if unchanged_post.contains(&post_id) {
                continue;
            }
            let mut from: SmallVec<[NetId; 2]> = SmallVec::new();
            for &m in post_members {
                if let Some(&pre_net) = pre_of.get(&m) {
                    from.push(pre_net);
                }
            }
            if !from.is_empty() {
                from.sort_unstable();
                from.dedup();
                expected_mapping.push(NetMapping { net: post_id, from });
            }
        }
        expected_mapping.sort_unstable_by_key(|m| m.net);
        assert_eq!(
            delta.mapping, expected_mapping,
            "net_delta.mapping mismatch"
        );
    }

    /// C5.2 / context-plan.md §11.1: the two-delete cycle case on 4-wire cycles, long cycles,
    /// and multi-chord parallel loops. Verifies `in_tree` bit, O(1) non-tree skip, replacement
    /// promotion on tree-wire delete, and splitting on the second delete (INV10 + SFI).
    #[test]
    fn inv10_two_delete_cycle_spanning_forest_promotion() {
        // 1. Minimal 4-wire cycle: build e0, e1, e2 (tree) + e3 (non-tree chord).
        let mut c = Connectivity::new();
        let (mut wires, labels, parts) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        m_add_wire(&mut c, &mut wires, 0, w(0, 0, 10, 0));
        m_add_wire(&mut c, &mut wires, 1, w(10, 0, 10, 10));
        m_add_wire(&mut c, &mut wires, 2, w(10, 10, 0, 10));
        m_add_wire(&mut c, &mut wires, 3, w(0, 10, 0, 0));
        assert!(c.wires[0].unwrap().in_tree());
        assert!(c.wires[1].unwrap().in_tree());
        assert!(c.wires[2].unwrap().in_tree());
        assert!(!c.wires[3].unwrap().in_tree());
        let probe: Vec<u32> = (0..100).collect();
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);

        // Delete tree edge e1 first: must promote non-tree chord e3 to in_tree = true, stay 1 net.
        m_remove_wire(&mut c, &mut wires, 1);
        assert!(c.wires[3].unwrap().in_tree(), "chord e3 must be promoted");
        assert_eq!(c.net_count(), 1);
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);

        // Delete promoted edge e3 second: must split into two nets {e0} and {e2}!
        m_remove_wire(&mut c, &mut wires, 3);
        assert_eq!(c.net_count(), 2);
        assert_ne!(c.net_of(WireId(0)), c.net_of(WireId(2)));
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);

        // 2. Non-tree delete first skips search (visit_gen unchanged), then second delete splits.
        c.clear();
        wires.clear();
        for (id, wire) in [
            (0u32, w(0, 0, 10, 0)),
            (1, w(10, 0, 10, 10)),
            (2, w(10, 10, 0, 10)),
            (3, w(0, 10, 0, 0)),
        ] {
            m_add_wire(&mut c, &mut wires, id, wire);
        }
        let gen_before = c.visit_gen;
        m_remove_wire(&mut c, &mut wires, 3);
        assert_eq!(
            c.visit_gen, gen_before,
            "removing non-tree edge must skip BFS"
        );
        assert_eq!(c.net_count(), 1);
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        m_remove_wire(&mut c, &mut wires, 1);
        assert_eq!(c.net_count(), 2);
        assert_ne!(c.net_of(WireId(0)), c.net_of(WireId(2)));
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);

        // 3. Long 64-wire ring with 2 extra chords: remove 3 tree wires one by one (promoting
        //    the 3 chords one by one), then remove a 4th wire to trigger the split.
        c.clear();
        wires.clear();
        for i in 0..63u32 {
            m_add_wire(&mut c, &mut wires, i, w(i as i32, 0, i as i32 + 1, 0));
        }
        // Close ring + 2 interior chords (all 3 non-tree).
        m_add_wire(&mut c, &mut wires, 63, w(63, 0, 0, 0));
        m_add_wire(&mut c, &mut wires, 64, w(10, 0, 40, 0));
        m_add_wire(&mut c, &mut wires, 65, w(20, 0, 50, 0));
        assert!(!c.wires[63].unwrap().in_tree());
        assert!(!c.wires[64].unwrap().in_tree());
        assert!(!c.wires[65].unwrap().in_tree());
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);

        for cut in [5u32, 15, 25, 35, 45, 55, 63, 64, 65] {
            if wires.contains_key(&cut) {
                m_remove_wire(&mut c, &mut wires, cut);
                assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
            }
        }
    }

    /// C5.2 / context-plan.md §11.1: two-delete cycle case through `Doc::apply`, `undo`, `redo`,
    /// both sequentially (two Delete commands) and batched (two wires in one Delete command),
    /// verifying `INV10` and `CINV12`.
    #[test]
    fn cinv12_two_delete_cycle_doc_apply_undo_redo() {
        use crate::{Command, Doc, ItemId};

        let mut doc = Doc::new();
        let ch = doc
            .apply(Command::AddWires(vec![
                w(0, 0, 100, 0),
                w(100, 0, 100, 100),
                w(100, 100, 0, 100),
                w(0, 100, 0, 0),
            ]))
            .unwrap();
        let mut horiz = Vec::new();
        let mut vert = Vec::new();
        for &id in &ch.added {
            let ItemId::Wire(wid) = id else {
                panic!("expected wire");
            };
            let wire = *doc.wire(wid).unwrap();
            if wire.a.y == wire.b.y {
                horiz.push(wid);
            } else {
                vert.push(wid);
            }
        }
        assert_eq!(horiz.len(), 2);
        assert_eq!(vert.len(), 2);
        // Pick the non-tree chord and the opposite edge from the rectangle so deleting the tree
        // edge first promotes the chord, and deleting the promoted edge splits the two parallel
        // remaining edges into 2 nets.
        let (cut_tree, cut_chord, keep_a, keep_b) = {
            let chord = [horiz[0], horiz[1], vert[0], vert[1]]
                .into_iter()
                .find(|&wid| !doc.connectivity.wires[wid.0 as usize].unwrap().in_tree())
                .expect("rectangle has exactly one non-tree chord");
            if chord == vert[0] || chord == vert[1] {
                let other_v = if chord == vert[0] { vert[1] } else { vert[0] };
                (other_v, chord, horiz[0], horiz[1])
            } else {
                let other_h = if chord == horiz[0] {
                    horiz[1]
                } else {
                    horiz[0]
                };
                (other_h, chord, vert[0], vert[1])
            }
        };
        assert!(
            doc.connectivity.wires[cut_tree.0 as usize]
                .unwrap()
                .in_tree()
        );
        assert!(
            !doc.connectivity.wires[cut_chord.0 as usize]
                .unwrap()
                .in_tree()
        );
        assert_eq!(doc.net_count(), 1);
        assert_invariants(&doc.connectivity);

        // Case A: sequential delete of tree edge `cut_tree` (promotes chord `cut_chord`, no split),
        // then delete of promoted `cut_chord` (splits into 2 nets), then undo twice, redo twice.
        let pre1 = capture_connectivity_partition(&doc.connectivity);
        let ch1 = doc
            .apply(Command::Delete {
                items: vec![ItemId::Wire(cut_tree)],
                with_wires: false,
            })
            .unwrap();
        let post1 = capture_connectivity_partition(&doc.connectivity);
        assert_invariants(&doc.connectivity);
        assert_tx_cinv12(&pre1, &post1, &ch1.net_delta);
        assert_eq!(doc.net_count(), 1);
        assert!(
            doc.connectivity.wires[cut_chord.0 as usize]
                .unwrap()
                .in_tree(),
            "chord must be promoted to spanning forest"
        );
        assert_eq!(doc.net_of(keep_a), doc.net_of(keep_b));

        let pre2 = post1;
        let ch2 = doc
            .apply(Command::Delete {
                items: vec![ItemId::Wire(cut_chord)],
                with_wires: false,
            })
            .unwrap();
        let post2 = capture_connectivity_partition(&doc.connectivity);
        assert_invariants(&doc.connectivity);
        assert_tx_cinv12(&pre2, &post2, &ch2.net_delta);
        assert_eq!(doc.net_count(), 2);
        assert_ne!(doc.net_of(keep_a), doc.net_of(keep_b));
        assert!(ch2.nets_changed);
        assert_eq!(ch2.net_delta.created.len(), 1);

        // Undo second delete -> merges back to 1 net; undo first -> all 4 wires back.
        let pre_u1 = post2;
        let ch_u1 = doc.undo().unwrap();
        let post_u1 = capture_connectivity_partition(&doc.connectivity);
        assert_invariants(&doc.connectivity);
        assert_tx_cinv12(&pre_u1, &post_u1, &ch_u1.net_delta);
        assert_eq!(doc.net_count(), 1);

        let pre_u2 = post_u1;
        let ch_u2 = doc.undo().unwrap();
        let post_u2 = capture_connectivity_partition(&doc.connectivity);
        assert_invariants(&doc.connectivity);
        assert_tx_cinv12(&pre_u2, &post_u2, &ch_u2.net_delta);
        assert_eq!(doc.net_count(), 1);

        // Case B: single batched Delete removing BOTH opposite edges of the cycle at once.
        let pre_b = post_u2;
        let ch_b = doc
            .apply(Command::Delete {
                items: vec![ItemId::Wire(cut_tree), ItemId::Wire(cut_chord)],
                with_wires: false,
            })
            .unwrap();
        let post_b = capture_connectivity_partition(&doc.connectivity);
        assert_invariants(&doc.connectivity);
        assert_tx_cinv12(&pre_b, &post_b, &ch_b.net_delta);
        assert_eq!(doc.net_count(), 2);
        assert_ne!(doc.net_of(keep_a), doc.net_of(keep_b));

        // Undo + redo of batched delete.
        let ch_bu = doc.undo().unwrap();
        let post_bu = capture_connectivity_partition(&doc.connectivity);
        assert_invariants(&doc.connectivity);
        assert_tx_cinv12(&post_b, &post_bu, &ch_bu.net_delta);
        assert_eq!(doc.net_count(), 1);

        let ch_br = doc.redo().unwrap();
        let post_br = capture_connectivity_partition(&doc.connectivity);
        assert_invariants(&doc.connectivity);
        assert_tx_cinv12(&post_bu, &post_br, &ch_br.net_delta);
        assert_eq!(doc.net_count(), 2);

        // Case C: refused Batch with pending splits rolls back cleanly without altering nets.
        let _ = doc.undo().unwrap();
        let pre_refused = capture_connectivity_partition(&doc.connectivity);
        let refused = doc.apply(Command::Batch(vec![
            Command::Delete {
                items: vec![ItemId::Wire(cut_tree), ItemId::Wire(cut_chord)],
                with_wires: false,
            },
            // Missing wire id forces rollback after pending splits were recorded.
            Command::Delete {
                items: vec![ItemId::Wire(WireId(9999))],
                with_wires: false,
            },
        ]));
        assert!(refused.is_err());
        assert_invariants(&doc.connectivity);
        assert_eq!(
            capture_connectivity_partition(&doc.connectivity),
            pre_refused
        );
    }

    /// C5.2: batched transactions directly on `Connectivity`: multi-wire delete on a chain,
    /// multi-wire delete on a cycle with replacement promotion, union + delete in one tx,
    /// leaf removal on a dirty comp, and rollback flushing pending state cleanly.
    #[test]
    fn inv10_cinv12_batched_tx_multi_delete_and_rollback() {
        let probe: Vec<u32> = (0..120).collect();
        let mut c = Connectivity::new();
        let (mut wires, mut labels, mut parts) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        // Build a 40-wire chain with 3 chords and labels at intervals.
        for i in 0..40u32 {
            m_add_wire(&mut c, &mut wires, i, w(i as i32, 0, i as i32 + 1, 0));
        }
        m_add_wire(&mut c, &mut wires, 40, w(5, 0, 15, 0));
        m_add_wire(&mut c, &mut wires, 41, w(15, 0, 25, 0));
        m_add_wire(&mut c, &mut wires, 42, w(25, 0, 35, 0));
        m_add_label(&mut c, &mut labels, 0, lbl(0, 0, "A"));
        m_add_label(&mut c, &mut labels, 1, lbl(20, 0, "B"));
        m_add_label(&mut c, &mut labels, 2, lbl(40, 0, "A"));
        m_add_part(&mut c, &mut parts, 0, vec![pt(10, 0), pt(30, 0)]);
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);

        // Batch 1: delete 6 wires across the chain + chords AND add a bridging wire in one tx.
        let pre = capture_connectivity_partition(&c);
        c.begin_tx();
        for id in [3u32, 10, 18, 22, 30, 41] {
            m_remove_wire(&mut c, &mut wires, id);
        }
        m_add_wire(&mut c, &mut wires, 50, w(4, 0, 12, 0));
        // Also remove a leaf wire from the dirty component to test leaf-seed preservation.
        m_remove_wire(&mut c, &mut wires, 0);
        let delta = c.finish_tx(Vec::new());
        let post = capture_connectivity_partition(&c);
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        assert_tx_cinv12(&pre, &post, &delta);

        // Batch 2: rollback mid-transaction (removing then re-adding wires, as `Doc::apply` does
        // on a refused batch) flushes pending state and restores original NetIds cleanly.
        let pre_rb = capture_connectivity_partition(&c);
        c.begin_tx();
        let r7 = c.remove_wire(WireId(7)).unwrap();
        let r14 = c.remove_wire(WireId(14)).unwrap();
        let r28 = c.remove_wire(WireId(28)).unwrap();
        c.add_wire(WireId(28), r28);
        c.add_wire(WireId(14), r14);
        c.add_wire(WireId(7), r7);
        c.rollback_tx();
        assert!(c.pending.is_empty());
        assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
        assert_eq!(capture_connectivity_partition(&c), pre_rb);
    }

    #[derive(Debug, Clone)]
    enum BatchOp {
        AddWire {
            id: u8,
            ax: i32,
            ay: i32,
            len: i32,
            horiz: bool,
        },
        RemoveWire(u8),
        AddLabel {
            id: u8,
            at: u8,
            name: u8,
        },
        RemoveLabel(u8),
        AddPart {
            id: u8,
            p0: u8,
            p1: u8,
        },
        RemovePart(u8),
    }

    fn batch_op_strategy() -> impl Strategy<Value = BatchOp> {
        prop_oneof![
            5 => (0u8..32, 0i32..5, 0i32..5, 1i32..=3, any::<bool>()).prop_map(
                |(id, ax, ay, len, horiz)| BatchOp::AddWire {
                    id,
                    ax,
                    ay,
                    len,
                    horiz,
                }
            ),
            5 => (0u8..32).prop_map(BatchOp::RemoveWire),
            2 => (0u8..12, 0u8..25, 0u8..5).prop_map(|(id, at, name)| BatchOp::AddLabel {
                id,
                at,
                name,
            }),
            2 => (0u8..12).prop_map(BatchOp::RemoveLabel),
            1 => (0u8..6, 0u8..25, 0u8..25).prop_map(|(id, p0, p1)| BatchOp::AddPart {
                id,
                p0,
                p1,
            }),
            1 => (0u8..6).prop_map(BatchOp::RemovePart),
        ]
    }

    proptest! {
        #![proptest_config(crate::proptest_config(256))]

        /// INV10 + CINV12: batched transactions (mixed wire/label/part adds & removes, multi-wire
        /// deletes on cycles and chains) maintain spanning-forest invariant, match independent
        /// oracle, and produce exact `NetDelta` transitions.
        #[test]
        fn inv10_cinv12_proptest_batched_transactions_and_cycles(
            batches in prop::collection::vec(
                prop::collection::vec(batch_op_strategy(), 1..12),
                1..40,
            )
        ) {
            let names = ["VCC", "GND", "CLK", "SDA", "SCL"];
            let pt5 = |i: u8| pt((i % 5) as i32, (i / 5) as i32);
            let probe: Vec<u32> = (0..32).collect();

            let mut c = Connectivity::new();
            let mut wires: BTreeMap<u32, Wire> = BTreeMap::new();
            let mut labels: BTreeMap<u32, Label> = BTreeMap::new();
            let mut parts: BTreeMap<u32, Vec<Pt>> = BTreeMap::new();

            for ops in batches {
                let pre = capture_connectivity_partition(&c);
                c.begin_tx();
                for op in ops {
                    match op {
                        BatchOp::AddWire { id, ax, ay, len, horiz } => {
                            let wa = pt(ax, ay);
                            let wb = if horiz { pt(ax + len, ay) } else { pt(ax, ay + len) };
                            m_add_wire(&mut c, &mut wires, id as u32, Wire { a: wa, b: wb });
                        }
                        BatchOp::RemoveWire(id) => {
                            m_remove_wire(&mut c, &mut wires, id as u32);
                        }
                        BatchOp::AddLabel { id, at, name } => {
                            let p = pt5(at);
                            m_add_label(&mut c, &mut labels, id as u32, lbl(p.x, p.y, names[name as usize]));
                        }
                        BatchOp::RemoveLabel(id) => {
                            m_remove_label(&mut c, &mut labels, id as u32);
                        }
                        BatchOp::AddPart { id, p0, p1 } => {
                            m_add_part(&mut c, &mut parts, id as u32, vec![pt5(p0), pt5(p1)]);
                        }
                        BatchOp::RemovePart(id) => {
                            m_remove_part(&mut c, &mut parts, id as u32);
                        }
                    }
                }
                let delta = c.finish_tx(Vec::new());
                let post = capture_connectivity_partition(&c);
                assert_against_independent_model(&c, &wires, &labels, &parts, &probe);
                assert_tx_cinv12(&pre, &post, &delta);
            }
        }
    }

    #[test]
    fn sort_mostly_sorted_matches_unstable_sort() {
        let check = |input: Vec<u32>| {
            let mut got = input.clone();
            let mut expected = input;
            sort_mostly_sorted_by_key(&mut got, |&x| x);
            expected.sort_unstable();
            assert_eq!(got, expected);
        };
        check(vec![]);
        check(vec![42]);
        check(vec![1, 2]);
        check(vec![2, 1]);
        check((0..100).collect());
        // High-outlier `swap_remove` pattern (`cb1_doc_chain_20k_add` shape).
        let mut swap_removed: Vec<u32> = (9998..19999).collect();
        swap_removed.swap_remove(4);
        swap_removed.swap_remove(4);
        check(swap_removed);
        // Interleaved high-outlier `swap_remove` pattern (`cb1_doc_chain_20k_add` exact shape).
        let mut interleaved_high: Vec<u32> =
            vec![9998, 9999, 10000, 10001, 10002, 10003, 19997, 10004, 19998];
        interleaved_high.extend(10005..=19996);
        check(interleaved_high);
        // Low-outlier appended tail pattern.
        let mut appended: Vec<u32> = (10..500).collect();
        appended.extend([3, 7, 1, 9, 2]);
        check(appended);
        // High-outlier bailout (> 16 displaced elements).
        let mut many_high: Vec<u32> = (0..100).collect();
        for i in 0..20 {
            many_high.swap_remove(i);
        }
        check(many_high);
        // Low-outlier bailout (> 16 low elements at the end).
        let mut many_low: Vec<u32> = (50..150).collect();
        many_low.extend((0..20).rev());
        check(many_low);
        // Reversed, descending-with-front-outliers (`cb1_doc_chain_20k_add` shape), and duplicates.
        check((0..64).rev().collect());
        let mut desc_swap: Vec<u32> = vec![20001, 0];
        desc_swap.extend((1..1000).rev());
        check(desc_swap);
        check(vec![5, 5, 1, 5, 3, 3, 9, 2, 2, 0]);
    }
}
