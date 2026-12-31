//! Revision journal of signed circuit facts, bounded ring storage, consolidation, truncation,
//! event classification, and key-churn counters (`CD6`, `CK8`, `CINV4`, `CQ1`, `C1.4`).

use std::{cmp::Ordering, collections::VecDeque, fmt, sync::Arc};

use omnia_doc::{Change, Doc, DocLineage, ItemId, LabelId, NetId, NetMember, PartId};
use omnia_symbols::SymbolLibrary;
use smallvec::SmallVec;

use crate::{
    bindings::Stale,
    facts::{FactKeyRef, FactRef, FactTables, PackedFact, PackedKey},
    graph::{Circuit, NetKind, NetRow},
    intern::IndexTable,
    keys::{CircuitKey, push_ck9_field},
    update::UpdateOutcome,
};

/// `CK8`: maximum number of retained revision entries in the journal ring.
pub const JOURNAL_MAX_REVISIONS: usize = 1_024;

/// `CK8`: maximum total number of signed facts retained across the journal ring.
pub const JOURNAL_MAX_FACTS: usize = 262_144;

/// Which part text field changed in [`Fact::PartField`] (`CD5`, `CD6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PartFieldKind {
    Designator,
    Value,
}

#[inline]
pub(crate) const fn net_kind_rank(kind: NetKind) -> u8 {
    match kind {
        NetKind::Signal => 0,
        NetKind::Power => 1,
        NetKind::Ground => 2,
    }
}

/// Circuit fact stored in the revision journal (`CD6`). Never stores geometry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Fact {
    PinOnNet {
        part: PartId,
        pin: u32,
        key: CircuitKey,
    },
    LabelOnNet {
        label: LabelId,
        key: CircuitKey,
    },
    LabelText {
        label: LabelId,
        text: Arc<str>,
    },
    NetName {
        key: CircuitKey,
        name: Arc<str>,
    },
    NetKind {
        key: CircuitKey,
        kind: NetKind,
    },
    PartField {
        part: PartId,
        field: PartFieldKind,
        value: Arc<str>,
    },
    PartParam {
        part: PartId,
        name: Arc<str>,
        raw: Arc<str>,
    },
    PartDef {
        part: PartId,
        source_id: Arc<str>,
        content_hash: Option<[u8; 32]>,
    },
    Finding {
        id: Arc<str>,
        handles: Vec<Arc<str>>,
    },
}

impl Fact {
    #[inline]
    const fn variant_rank(&self) -> u8 {
        match self {
            Self::PinOnNet { .. } => 0,
            Self::LabelOnNet { .. } => 1,
            Self::LabelText { .. } => 2,
            Self::NetName { .. } => 3,
            Self::NetKind { .. } => 4,
            Self::PartField { .. } => 5,
            Self::PartParam { .. } => 6,
            Self::PartDef { .. } => 7,
            Self::Finding { .. } => 8,
        }
    }

    /// Returns the `CircuitKey` associated with net-scoped facts, if any.
    #[inline]
    pub fn net_key(&self) -> Option<&CircuitKey> {
        match self {
            Self::PinOnNet { key, .. }
            | Self::LabelOnNet { key, .. }
            | Self::NetName { key, .. }
            | Self::NetKind { key, .. } => Some(key),
            _ => None,
        }
    }
}

impl Ord for Fact {
    fn cmp(&self, other: &Self) -> Ordering {
        self.variant_rank()
            .cmp(&other.variant_rank())
            .then_with(|| match (self, other) {
                (
                    Self::PinOnNet {
                        part: pa,
                        pin: pina,
                        key: ka,
                    },
                    Self::PinOnNet {
                        part: pb,
                        pin: pinb,
                        key: kb,
                    },
                ) => (pa.0, *pina).cmp(&(pb.0, *pinb)).then_with(|| ka.cmp(kb)),
                (
                    Self::LabelOnNet { label: la, key: ka },
                    Self::LabelOnNet { label: lb, key: kb },
                ) => la.0.cmp(&lb.0).then_with(|| ka.cmp(kb)),
                (
                    Self::LabelText {
                        label: la,
                        text: ta,
                    },
                    Self::LabelText {
                        label: lb,
                        text: tb,
                    },
                ) => {
                    la.0.cmp(&lb.0)
                        .then_with(|| ta.as_bytes().cmp(tb.as_bytes()))
                }
                (Self::NetName { key: ka, name: na }, Self::NetName { key: kb, name: nb }) => {
                    ka.cmp(kb).then_with(|| na.as_bytes().cmp(nb.as_bytes()))
                }
                (Self::NetKind { key: ka, kind: kda }, Self::NetKind { key: kb, kind: kdb }) => ka
                    .cmp(kb)
                    .then_with(|| net_kind_rank(*kda).cmp(&net_kind_rank(*kdb))),
                (
                    Self::PartField {
                        part: pa,
                        field: fa,
                        value: va,
                    },
                    Self::PartField {
                        part: pb,
                        field: fb,
                        value: vb,
                    },
                ) => {
                    pa.0.cmp(&pb.0)
                        .then_with(|| fa.cmp(fb))
                        .then_with(|| va.as_bytes().cmp(vb.as_bytes()))
                }
                (
                    Self::PartParam {
                        part: pa,
                        name: na,
                        raw: ra,
                    },
                    Self::PartParam {
                        part: pb,
                        name: nb,
                        raw: rb,
                    },
                ) => {
                    pa.0.cmp(&pb.0)
                        .then_with(|| na.as_bytes().cmp(nb.as_bytes()))
                        .then_with(|| ra.as_bytes().cmp(rb.as_bytes()))
                }
                (
                    Self::PartDef {
                        part: pa,
                        source_id: sa,
                        content_hash: ha,
                    },
                    Self::PartDef {
                        part: pb,
                        source_id: sb,
                        content_hash: hb,
                    },
                ) => {
                    pa.0.cmp(&pb.0)
                        .then_with(|| sa.as_bytes().cmp(sb.as_bytes()))
                        .then_with(|| ha.cmp(hb))
                }
                (
                    Self::Finding {
                        id: ia,
                        handles: ha,
                    },
                    Self::Finding {
                        id: ib,
                        handles: hb,
                    },
                ) => ia.as_bytes().cmp(ib.as_bytes()).then_with(|| {
                    ha.iter()
                        .map(|h| h.as_bytes())
                        .cmp(hb.iter().map(|h| h.as_bytes()))
                }),
                _ => unreachable!("same variant rank"),
            })
    }
}

impl PartialOrd for Fact {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Signed fact delta (`+1` asserted, `-1` retracted) in one journal revision (`CD6`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedFact {
    pub fact: Fact,
    pub sign: i8,
}

/// Key-churn metrics tracked across incremental revisions (`CQ1`, `C1.4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyChurn {
    /// Number of non-no-op revisions recorded in the current lineage/build epoch.
    pub revisions_recorded: u64,
    /// Total signed fact records appended across recorded revisions.
    pub total_facts_recorded: u64,
    /// Number of surviving unlabelled pin-keyed nets whose [`CircuitKey::Pin`] changed.
    pub unlabelled_net_rekeys: u64,
    /// Surviving unmoved pins whose `PinOnNet` fact was re-emitted due to an unlabelled net
    /// anchor shift.
    pub unlabelled_pin_fact_churn: u64,
    /// Number of surviving labelled nets whose [`CircuitKey::Label`] changed.
    pub labelled_net_rekeys: u64,
    /// Number of surviving wire-only nets whose [`CircuitKey::Wire`] changed.
    pub wire_net_rekeys: u64,
    /// Number of journal entries evicted due to ring or fact-capacity limits.
    pub evicted_entries: u64,
    /// Number of oversized entries (`facts > max_facts`) stored via the single-entry `CK8` path.
    pub oversized_entries: u64,
}

/// Display identity of a net at one endpoint of a `since` query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetEndpoint {
    pub key: CircuitKey,
    pub name: Arc<str>,
}

impl NetEndpoint {
    /// Appends the net's `lines/1` representation (`CK2`, `CK9`): bare generated `N(...)` names
    /// stay bare, while document label texts use CK9 quoting rules.
    pub fn push_line_name(&self, out: &mut String) {
        match self.key {
            CircuitKey::Label(_) => push_ck9_field(out, &self.name),
            CircuitKey::Pin { .. } | CircuitKey::Wire(_) => out.push_str(&self.name),
        }
    }
}

impl Ord for NetEndpoint {
    fn cmp(&self, other: &Self) -> Ordering {
        self.name
            .as_bytes()
            .cmp(other.name.as_bytes())
            .then_with(|| self.key.cmp(&other.key))
    }
}

impl PartialOrd for NetEndpoint {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Display identity of a pin or label member in `E move` (`CD6`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemberDisplay {
    Pin {
        part: PartId,
        pin: u32,
        designator: Arc<str>,
        pin_number: Option<Arc<str>>,
    },
    Label {
        id: LabelId,
        text: Arc<str>,
    },
}

impl MemberDisplay {
    pub fn push_line_token(&self, out: &mut String) {
        use std::fmt::Write as _;
        match self {
            Self::Pin {
                part: _,
                pin,
                designator,
                pin_number,
            } => {
                push_ck9_field(out, designator);
                match pin_number.as_deref() {
                    Some(num) => {
                        out.push('.');
                        push_ck9_field(out, num);
                    }
                    None => {
                        let _ = write!(out, "#{pin}");
                    }
                }
            }
            Self::Label { id, text: _ } => {
                let _ = write!(out, "label:{}", id.0);
            }
        }
    }

    #[inline]
    fn sort_tuple(&self) -> (u8, u32, u32) {
        match self {
            Self::Pin { part, pin, .. } => (0, part.0, *pin),
            Self::Label { id, .. } => (1, id.0, 0),
        }
    }
}

impl Ord for MemberDisplay {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_tuple().cmp(&other.sort_tuple())
    }
}

impl PartialOrd for MemberDisplay {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Classified `since` event in `CD6` precedence order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalEvent {
    Split {
        from: NetEndpoint,
        to: Vec<NetEndpoint>,
    },
    Merge {
        from: Vec<NetEndpoint>,
        to: NetEndpoint,
    },
    Rename {
        from: NetEndpoint,
        to: NetEndpoint,
    },
    Move {
        member: MemberDisplay,
        from: NetEndpoint,
        to: NetEndpoint,
    },
    Value {
        part: PartId,
        designator: Arc<str>,
        from: Arc<str>,
        to: Arc<str>,
    },
    Param {
        part: PartId,
        designator: Arc<str>,
        name: Arc<str>,
        from: Option<Arc<str>>,
        to: Option<Arc<str>>,
    },
    Def {
        part: PartId,
        designator: Arc<str>,
        from_source_id: Arc<str>,
        from_hash: Option<[u8; 32]>,
        to_source_id: Arc<str>,
        to_hash: Option<[u8; 32]>,
    },
    Designator {
        part: PartId,
        from: Arc<str>,
        to: Arc<str>,
    },
    Label {
        label: LabelId,
        from: Arc<str>,
        to: Arc<str>,
    },
    AddPart {
        part: PartId,
        designator: Arc<str>,
        value: Arc<str>,
    },
    RemovePart {
        part: PartId,
        designator: Arc<str>,
        value: Arc<str>,
    },
    AddLabel {
        label: LabelId,
        text: Arc<str>,
        net: Option<NetEndpoint>,
    },
    RemoveLabel {
        label: LabelId,
        text: Arc<str>,
        net: Option<NetEndpoint>,
    },
    Finding {
        added: bool,
        id: Arc<str>,
        handles: Vec<Arc<str>>,
    },
}

impl JournalEvent {
    /// Formats this event as a `lines/1` `E` record (`CD6`, `CK9`, section 9.2).
    pub fn format_ck9_line(&self, out: &mut String) {
        use std::fmt::Write as _;
        out.clear();
        match self {
            Self::Split { from, to } => {
                out.push_str("E split ");
                from.push_line_name(out);
                out.push_str(" ->");
                for dst in to {
                    out.push(' ');
                    dst.push_line_name(out);
                }
            }
            Self::Merge { from, to } => {
                out.push_str("E merge");
                for src in from {
                    out.push(' ');
                    src.push_line_name(out);
                }
                out.push_str(" -> ");
                to.push_line_name(out);
            }
            Self::Rename { from, to } => {
                out.push_str("E rename ");
                from.push_line_name(out);
                out.push_str(" -> ");
                to.push_line_name(out);
            }
            Self::Move { member, from, to } => {
                out.push_str("E move ");
                member.push_line_token(out);
                out.push(' ');
                from.push_line_name(out);
                out.push_str(" -> ");
                to.push_line_name(out);
            }
            Self::Value {
                part: _,
                designator,
                from,
                to,
            } => {
                out.push_str("E value ");
                push_ck9_field(out, designator);
                out.push(' ');
                push_ck9_field(out, from);
                out.push_str(" -> ");
                push_ck9_field(out, to);
            }
            Self::Param {
                part: _,
                designator,
                name,
                from,
                to,
            } => {
                out.push_str("E param ");
                push_ck9_field(out, designator);
                out.push(' ');
                push_ck9_field(out, name);
                out.push(' ');
                push_ck9_field(out, from.as_deref().unwrap_or(""));
                out.push_str(" -> ");
                push_ck9_field(out, to.as_deref().unwrap_or(""));
            }
            Self::Def {
                part: _,
                designator,
                from_source_id,
                from_hash: _,
                to_source_id,
                to_hash: _,
            } => {
                out.push_str("E def ");
                push_ck9_field(out, designator);
                out.push(' ');
                push_ck9_field(out, from_source_id);
                out.push_str(" -> ");
                push_ck9_field(out, to_source_id);
            }
            Self::Designator { part: _, from, to } => {
                out.push_str("E designator ");
                push_ck9_field(out, from);
                out.push_str(" -> ");
                push_ck9_field(out, to);
            }
            Self::Label { label, from, to } => {
                let _ = write!(out, "E label label:{} ", label.0);
                push_ck9_field(out, from);
                out.push_str(" -> ");
                push_ck9_field(out, to);
            }
            Self::AddPart {
                part,
                designator,
                value,
            } => {
                let _ = write!(out, "E add part:{} ", part.0);
                push_ck9_field(out, designator);
                out.push(' ');
                push_ck9_field(out, value);
            }
            Self::RemovePart {
                part,
                designator,
                value,
            } => {
                let _ = write!(out, "E remove part:{} ", part.0);
                push_ck9_field(out, designator);
                out.push(' ');
                push_ck9_field(out, value);
            }
            Self::AddLabel { label, text, net } => {
                let _ = write!(out, "E add label:{} ", label.0);
                push_ck9_field(out, text);
                if let Some(net) = net {
                    out.push(' ');
                    net.push_line_name(out);
                }
            }
            Self::RemoveLabel { label, text, net } => {
                let _ = write!(out, "E remove label:{} ", label.0);
                push_ck9_field(out, text);
                if let Some(net) = net {
                    out.push(' ');
                    net.push_line_name(out);
                }
            }
            Self::Finding { added, id, handles } => {
                out.push_str("E finding ");
                out.push(if *added { '+' } else { '-' });
                push_ck9_field(out, id);
                for h in handles {
                    out.push(' ');
                    push_ck9_field(out, h);
                }
            }
        }
    }
}

impl fmt::Display for JournalEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = String::new();
        self.format_ck9_line(&mut buf);
        f.write_str(&buf)
    }
}

/// Owned result of [`Journal::since`] or [`Journal::interval`] (`CD6`, `CK8`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Since {
    Delta {
        from: u64,
        to: u64,
        facts: Vec<SignedFact>,
        events: Vec<JournalEvent>,
    },
    Truncated {
        requested: u64,
        base: u64,
        current: u64,
    },
    UnknownRevision {
        requested: u64,
        current: u64,
    },
}

/// Borrowed result of [`Journal::since_with`] / [`Journal::interval_with`] backed by a reusable
/// [`SinceScratch`] to reuse output and index vectors across queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinceView<'a> {
    Delta {
        from: u64,
        to: u64,
        facts: &'a [SignedFact],
        events: &'a [JournalEvent],
    },
    Truncated {
        requested: u64,
        base: u64,
        current: u64,
    },
    UnknownRevision {
        requested: u64,
        current: u64,
    },
}

/// Reusable scratch buffers for [`Journal::since_with`] and [`Journal::interval_with`] (`CB4`,
/// `CINV6`).
///
/// Reuses all `Vec`, heap, reconstruction, and classification buffers across queries so warm calls
/// allocate nothing once capacities settle.
#[derive(Debug, Default)]
pub struct SinceScratch {
    facts: Vec<SignedFact>,
    packed_buf: Vec<PackedFact>,
    packed_facts: Vec<PackedFact>,
    events: Vec<JournalEvent>,
    touched_pkeys: Vec<PackedKey>,
    touched_keys: Vec<CircuitKey>,
    touched_parts: Vec<PartId>,
    touched_labels: Vec<LabelId>,
    r1_nets: Vec<(CircuitKey, usize)>,
    r0_nets: Vec<(CircuitKey, usize)>,
    net_pool: Vec<ScratchReconNet>,
    net_pool_used: usize,
    r1_parts: Vec<(u32, usize)>,
    r0_parts: Vec<(u32, usize)>,
    part_pool: Vec<ScratchReconPart>,
    part_pool_used: usize,
    r1_labels: Vec<(u32, ReconLabel)>,
    r0_labels: Vec<(u32, ReconLabel)>,
    classify_work: ClassifyWork,
    merge_heads: Vec<MergeHead>,
    heap_buf: Vec<usize>,
}

#[derive(Debug)]
struct ClassifyWork {
    empty_arc: Arc<str>,
    member_r0_key: Vec<(MemberKeyTuple, CircuitKey)>,
    member_r1_key: Vec<(MemberKeyTuple, CircuitKey)>,
    used_r0: Vec<bool>,
    used_r1: Vec<bool>,
    group_pairs: Vec<(CircuitKey, MemberKeyTuple)>,
    qualifying: Vec<(NetEndpoint, usize, usize)>,
    param_diff_names: Vec<Arc<str>>,
    split_events: Vec<JournalEvent>,
    merge_events: Vec<JournalEvent>,
    rename_events: Vec<JournalEvent>,
    move_events: Vec<(MemberDisplay, NetEndpoint, NetEndpoint)>,
    value_events: Vec<JournalEvent>,
    param_events: Vec<JournalEvent>,
    def_events: Vec<JournalEvent>,
    designator_events: Vec<JournalEvent>,
    add_part_events: Vec<JournalEvent>,
    remove_part_events: Vec<JournalEvent>,
    label_events: Vec<JournalEvent>,
    add_label_events: Vec<JournalEvent>,
    remove_label_events: Vec<JournalEvent>,
    finding_events: Vec<JournalEvent>,
    endpoint_vec_pool: Vec<Vec<NetEndpoint>>,
    handles_vec_pool: Vec<Vec<Arc<str>>>,
}

impl Default for ClassifyWork {
    fn default() -> Self {
        Self {
            empty_arc: Arc::from(""),
            member_r0_key: Vec::new(),
            member_r1_key: Vec::new(),
            used_r0: Vec::new(),
            used_r1: Vec::new(),
            group_pairs: Vec::new(),
            qualifying: Vec::new(),
            param_diff_names: Vec::new(),
            split_events: Vec::new(),
            merge_events: Vec::new(),
            rename_events: Vec::new(),
            move_events: Vec::new(),
            value_events: Vec::new(),
            param_events: Vec::new(),
            def_events: Vec::new(),
            designator_events: Vec::new(),
            add_part_events: Vec::new(),
            remove_part_events: Vec::new(),
            label_events: Vec::new(),
            add_label_events: Vec::new(),
            remove_label_events: Vec::new(),
            finding_events: Vec::new(),
            endpoint_vec_pool: Vec::new(),
            handles_vec_pool: Vec::new(),
        }
    }
}

impl ClassifyWork {
    fn clear(&mut self) {
        self.member_r0_key.clear();
        self.member_r1_key.clear();
        self.used_r0.clear();
        self.used_r1.clear();
        self.group_pairs.clear();
        self.qualifying.clear();
        self.param_diff_names.clear();
        self.split_events.clear();
        self.merge_events.clear();
        self.rename_events.clear();
        self.move_events.clear();
        self.value_events.clear();
        self.param_events.clear();
        self.def_events.clear();
        self.designator_events.clear();
        self.add_part_events.clear();
        self.remove_part_events.clear();
        self.label_events.clear();
        self.add_label_events.clear();
        self.remove_label_events.clear();
        self.finding_events.clear();
    }

    #[inline]
    fn take_endpoint_vec(&mut self, cap: usize) -> Vec<NetEndpoint> {
        let mut v = self.endpoint_vec_pool.pop().unwrap_or_default();
        v.clear();
        if v.capacity() < cap {
            v.reserve(cap - v.capacity());
        }
        v
    }

    #[inline]
    fn take_handles_vec(&mut self, cap: usize) -> Vec<Arc<str>> {
        let mut v = self.handles_vec_pool.pop().unwrap_or_default();
        v.clear();
        if v.capacity() < cap {
            v.reserve(cap - v.capacity());
        }
        v
    }

    #[inline]
    fn mark_used(&mut self, mk: MemberKeyTuple) {
        if let Ok(idx) = self.member_r0_key.binary_search_by_key(&mk, |&(k, _)| k) {
            self.used_r0[idx] = true;
        }
        if let Ok(idx) = self.member_r1_key.binary_search_by_key(&mk, |&(k, _)| k) {
            self.used_r1[idx] = true;
        }
    }

    #[inline]
    fn is_used_r1(&self, mk: MemberKeyTuple) -> bool {
        self.member_r1_key
            .binary_search_by_key(&mk, |&(k, _)| k)
            .is_ok_and(|idx| self.used_r1[idx])
    }

    #[inline]
    fn is_used_any(&self, mk: MemberKeyTuple) -> bool {
        self.member_r0_key
            .binary_search_by_key(&mk, |&(k, _)| k)
            .is_ok_and(|idx| self.used_r0[idx])
            || self.is_used_r1(mk)
    }

    #[inline]
    fn get_r0_key(&self, mk: MemberKeyTuple) -> Option<&CircuitKey> {
        self.member_r0_key
            .binary_search_by_key(&mk, |&(k, _)| k)
            .ok()
            .map(|idx| &self.member_r0_key[idx].1)
    }

    #[inline]
    fn get_r1_key(&self, mk: MemberKeyTuple) -> Option<&CircuitKey> {
        self.member_r1_key
            .binary_search_by_key(&mk, |&(k, _)| k)
            .ok()
            .map(|idx| &self.member_r1_key[idx].1)
    }
}

#[inline]
const fn member_sort_key(member: NetMember) -> (u8, u32, u32) {
    match member {
        NetMember::Pin { part, pin } => (0, part.0, pin),
        NetMember::Label(id) => (1, id.0, 0),
        NetMember::Wire(id) => (2, id.0, 0),
    }
}

#[inline]
const fn member_from_sort_key(key: (u8, u32, u32)) -> NetMember {
    match key {
        (0, part, pin) => NetMember::Pin {
            part: PartId(part),
            pin,
        },
        (1, id, _) => NetMember::Label(LabelId(id)),
        (_, id, _) => NetMember::Wire(omnia_doc::WireId(id)),
    }
}

impl SinceScratch {
    pub fn new() -> Self {
        Self::default()
    }

    fn clear_for_query(&mut self) {
        self.facts.clear();
        self.packed_buf.clear();
        self.packed_facts.clear();
        for ev in self.events.drain(..) {
            match ev {
                JournalEvent::Split { mut to, .. } => {
                    to.clear();
                    self.classify_work.endpoint_vec_pool.push(to);
                }
                JournalEvent::Merge { mut from, .. } => {
                    from.clear();
                    self.classify_work.endpoint_vec_pool.push(from);
                }
                JournalEvent::Finding { mut handles, .. } => {
                    handles.clear();
                    self.classify_work.handles_vec_pool.push(handles);
                }
                _ => {}
            }
        }
        self.touched_pkeys.clear();
        self.touched_keys.clear();
        self.touched_parts.clear();
        self.touched_labels.clear();
        self.r1_nets.clear();
        self.r0_nets.clear();
        for rn in &mut self.net_pool[..self.net_pool_used] {
            rn.clear();
        }
        self.net_pool_used = 0;
        self.r1_parts.clear();
        self.r0_parts.clear();
        for rp in &mut self.part_pool[..self.part_pool_used] {
            rp.clear();
        }
        self.part_pool_used = 0;
        self.r1_labels.clear();
        self.r0_labels.clear();
        self.classify_work.clear();
        self.merge_heads.clear();
        self.heap_buf.clear();
    }

    fn alloc_net_slot(&mut self) -> usize {
        let idx = self.net_pool_used;
        if idx == self.net_pool.len() {
            self.net_pool.push(ScratchReconNet::default());
        } else {
            self.net_pool[idx].clear();
        }
        self.net_pool_used += 1;
        idx
    }

    fn alloc_part_slot(&mut self) -> usize {
        let idx = self.part_pool_used;
        if idx == self.part_pool.len() {
            self.part_pool.push(ScratchReconPart::default());
        } else {
            self.part_pool[idx].clear();
        }
        self.part_pool_used += 1;
        idx
    }
}

#[derive(Debug, Clone, Default)]
struct ScratchReconNet {
    name: Option<Arc<str>>,
    kind: Option<NetKind>,
    pins: Vec<(u32, u32)>,
    labels: Vec<u32>,
}

impl ScratchReconNet {
    fn clear(&mut self) {
        self.name = None;
        self.kind = None;
        self.pins.clear();
        self.labels.clear();
    }

    fn copy_from(&mut self, other: &Self) {
        self.name = other.name.clone();
        self.kind = other.kind;
        self.pins.clear();
        self.pins.extend_from_slice(&other.pins);
        self.labels.clear();
        self.labels.extend_from_slice(&other.labels);
    }

    fn is_empty_membership(&self) -> bool {
        self.pins.is_empty() && self.labels.is_empty()
    }

    fn has_same_members(&self, other: &Self) -> bool {
        self.pins == other.pins && self.labels == other.labels
    }

    fn endpoint(&self, key: &CircuitKey) -> Option<NetEndpoint> {
        let name = self.name.as_ref()?;
        Some(NetEndpoint {
            key: key.clone(),
            name: Arc::clone(name),
        })
    }
}

#[derive(Debug, Clone, Default)]
struct ScratchReconPart {
    designator: Option<Arc<str>>,
    value: Option<Arc<str>>,
    def: Option<(Arc<str>, Option<[u8; 32]>)>,
    params: Vec<(Arc<str>, Arc<str>)>,
}

impl ScratchReconPart {
    fn clear(&mut self) {
        self.designator = None;
        self.value = None;
        self.def = None;
        self.params.clear();
    }

    fn copy_from(&mut self, other: &Self) {
        self.designator = other.designator.clone();
        self.value = other.value.clone();
        self.def = other.def.clone();
        self.params.clear();
        for (k, v) in &other.params {
            self.params.push((Arc::clone(k), Arc::clone(v)));
        }
    }

    fn is_present(&self) -> bool {
        self.designator.is_some() || self.value.is_some() || self.def.is_some()
    }
}

#[derive(Debug, Clone, Default)]
struct ReconLabel {
    text: Option<Arc<str>>,
    key: Option<CircuitKey>,
}

#[derive(Debug, Clone, Copy)]
struct EntryMeta {
    revision: u64,
    start: usize,
    len: usize,
}

#[derive(Debug, Clone, Default)]
struct TrackedPart {
    live: bool,
    designator: Arc<str>,
    value: Arc<str>,
    def_source_id: Arc<str>,
    def_content_hash: Option<[u8; 32]>,
    params: Vec<(Arc<str>, Arc<str>)>,
    pin_keys: Vec<CircuitKey>,
    pin_numbers: SmallVec<[Option<Arc<str>>; 4]>,
}

#[derive(Debug, Clone)]
struct TrackedLabel {
    live: bool,
    text: Arc<str>,
    key: CircuitKey,
}

/// The key of a slot that names no net.
const NO_KEY: CircuitKey = CircuitKey::Wire(omnia_doc::WireId(0));

/// The name current state keeps for `row`. A label net is named by its label text, so it shares
/// the key's `Arc` and the text can leave with the history that named it; every other name is
/// interned.
/// Returns the `Arc<str>` for `row`'s CK2 display name without interning document label texts in
/// `FactTables` (`CK8`): for labelled nets, clones the winning display label's `Arc<str>` directly
/// from `doc` (zero copy); for unlabelled nets, interns the generated `N(...)` name in `arcs`.
fn net_name_arc(arcs: &mut FactTables, circuit: &Circuit, doc: &Doc, row: NetRow) -> Arc<str> {
    if let Some(lid) = circuit.net_display_label(row)
        && let Some(label) = doc.label(lid)
    {
        return Arc::clone(&label.text);
    }
    let display = circuit.net_display_name(row);
    match circuit.net_key(row) {
        CircuitKey::Label(text) if text.as_ref() == display => Arc::clone(text),
        CircuitKey::Label(_) => Arc::from(display),
        CircuitKey::Pin { .. } | CircuitKey::Wire(_) => arcs.intern(display),
    }
}

impl Default for TrackedLabel {
    fn default() -> Self {
        Self {
            live: false,
            text: Arc::from(""),
            key: CircuitKey::Wire(omnia_doc::WireId(0)),
        }
    }
}

#[derive(Debug, Clone)]
struct TrackedNet {
    /// The key this slot is indexed under in [`CurrentFactState`].
    key: CircuitKey,
    has_net_facts: bool,
    name: Arc<str>,
    kind: NetKind,
    pins: SmallVec<[(PartId, u32); 2]>,
    labels: Vec<LabelId>,
}

impl Default for TrackedNet {
    fn default() -> Self {
        Self {
            key: CircuitKey::Wire(omnia_doc::WireId(0)),
            has_net_facts: false,
            name: Arc::from(""),
            kind: NetKind::Signal,
            pins: SmallVec::new(),
            labels: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct RetiredPinNumbers {
    rev: u64,
    part: PartId,
    numbers: SmallVec<[Option<Arc<str>>; 4]>,
}

/// `NetId` -> key at the recorded revision. Net ids are small reused arena ids.
#[derive(Debug, Clone, Default)]
struct NetKeys(Vec<Option<CircuitKey>>);

impl NetKeys {
    fn get(&self, id: NetId) -> Option<&CircuitKey> {
        self.0.get(id.0 as usize)?.as_ref()
    }

    fn insert(&mut self, id: NetId, key: CircuitKey) -> Option<CircuitKey> {
        let idx = id.0 as usize;
        if idx >= self.0.len() {
            self.0.resize(idx + 1, None);
        }
        self.0[idx].replace(key)
    }

    fn remove(&mut self, id: NetId) -> Option<CircuitKey> {
        self.0.get_mut(id.0 as usize)?.take()
    }
}

/// One membership change of a tracked net, ordered so each net's changes apply in one merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct MemberOp {
    slot: u32,
    is_label: bool,
    /// `(part, pin)`, or `(label, 0)`.
    member: (u32, u32),
    add: bool,
}

/// Applies `ops` (sorted by member, each member at most once) to the sorted `members`.
fn apply_sorted_ops<T: Copy>(
    members: &mut impl SortedMembers<T>,
    ops: &[MemberOp],
    merged: &mut Vec<T>,
    key_of: impl Fn(T) -> (u32, u32),
    item_of: impl Fn((u32, u32)) -> T,
) {
    // A few changes shift less than a merge copies.
    if ops.len() <= 8 {
        for op in ops {
            let found = members
                .as_slice()
                .binary_search_by_key(&op.member, |&m| key_of(m));
            match found {
                Ok(at) if !op.add => members.remove_at(at),
                Err(at) if op.add => members.insert_at(at, item_of(op.member)),
                _ => {}
            }
        }
        return;
    }
    merged.clear();
    let old = members.as_slice();
    let mut at = 0usize;
    for op in ops {
        let place = at + old[at..].partition_point(|&m| key_of(m) < op.member);
        merged.extend_from_slice(&old[at..place]);
        let present = old.get(place).is_some_and(|&m| key_of(m) == op.member);
        if op.add {
            merged.push(item_of(op.member));
        }
        at = place + usize::from(present);
    }
    merged.extend_from_slice(&old[at..]);
    members.replace_with(merged);
}

trait SortedMembers<T> {
    fn as_slice(&self) -> &[T];
    fn insert_at(&mut self, at: usize, item: T);
    fn remove_at(&mut self, at: usize);
    fn replace_with(&mut self, items: &[T]);
}

impl<T: Copy> SortedMembers<T> for Vec<T> {
    fn as_slice(&self) -> &[T] {
        self
    }
    fn insert_at(&mut self, at: usize, item: T) {
        self.insert(at, item);
    }
    fn remove_at(&mut self, at: usize) {
        self.remove(at);
    }
    fn replace_with(&mut self, items: &[T]) {
        self.clear();
        self.extend_from_slice(items);
    }
}

impl<T: Copy> SortedMembers<T> for SmallVec<[T; 2]> {
    fn as_slice(&self) -> &[T] {
        self
    }
    fn insert_at(&mut self, at: usize, item: T) {
        self.insert(at, item);
    }
    fn remove_at(&mut self, at: usize) {
        self.remove(at);
    }
    fn replace_with(&mut self, items: &[T]) {
        self.clear();
        self.extend_from_slice(items);
    }
}

#[derive(Debug, Clone)]
struct CurrentFactState {
    parts: Vec<TrackedPart>,
    labels: Vec<TrackedLabel>,
    net_id_to_key: NetKeys,
    /// Key -> index in `tracked_nets`.
    net_index: IndexTable,
    tracked_nets: Vec<TrackedNet>,
    /// Free slots without label storage, and free slots that kept some (`CB9`).
    free_net_slots: Vec<usize>,
    free_label_net_slots: Vec<usize>,
    arcs: FactTables,
    empty_arc: Arc<str>,
    /// Pin numbers of deleted or modified parts retained while those revisions stay in the journal,
    /// so historical `interval(r0, r1)` queries still resolve `R3.2` after `R3` is removed later.
    retired_pin_numbers: VecDeque<RetiredPinNumbers>,
}

impl Default for CurrentFactState {
    fn default() -> Self {
        Self {
            parts: Vec::new(),
            labels: Vec::new(),
            net_id_to_key: NetKeys::default(),
            net_index: IndexTable::default(),
            tracked_nets: Vec::new(),
            free_net_slots: Vec::new(),
            free_label_net_slots: Vec::new(),
            arcs: FactTables::default(),
            empty_arc: Arc::from(""),
            retired_pin_numbers: VecDeque::new(),
        }
    }
}

impl CurrentFactState {
    fn net_slot(&self, key: &CircuitKey) -> Option<usize> {
        self.net_index
            .find(IndexTable::hash_of(key), |slot| {
                &self.tracked_nets[slot as usize].key == key
            })
            .map(|slot| slot as usize)
    }

    /// Indexes the unindexed `slot` under `key`, which no other slot holds.
    fn index_net(&mut self, key: &CircuitKey, slot: usize) {
        self.tracked_nets[slot].key = key.clone();
        self.net_index.insert_new(
            IndexTable::hash_of(key),
            u32::try_from(slot).expect("tracked net overflow"),
        );
    }

    /// Drops `slot` from the index and returns it to the free list.
    fn release_net(&mut self, slot: usize) {
        let hash = IndexTable::hash_of(&self.tracked_nets[slot].key);
        self.net_index.remove(hash, |s| s as usize == slot);
        // A free slot owns no payload: its label key and name leave with their history.
        self.tracked_nets[slot].key = NO_KEY;
        self.tracked_nets[slot].name = Arc::clone(&self.empty_arc);
        if self.tracked_nets[slot].labels.capacity() > 0 {
            self.free_label_net_slots.push(slot);
        } else {
            self.free_net_slots.push(slot);
        }
    }
}

#[derive(Debug, Default, Clone)]
struct RecordScratch {
    delta: Vec<SignedFact>,
    mark_gen: u32,
    net_mark: Vec<u32>,
    touched_nets: Vec<NetRow>,
    touched_keys: Vec<CircuitKey>,
    moved_pins: Vec<(PartId, u32)>,
    moved_labels: Vec<LabelId>,
    renumbered_keys: Vec<(NetId, CircuitKey)>,
    retired_old_keys: Vec<(NetId, CircuitKey)>,
    new_params: Vec<(Arc<str>, Arc<str>)>,
    unmoved_surviving_pins_tmp: Vec<u32>,
    member_ops: Vec<MemberOp>,
    member_adds: Vec<MemberOp>,
    merged_pins: Vec<(PartId, u32)>,
    merged_labels: Vec<LabelId>,
}

impl RecordScratch {
    fn pre_sized() -> Self {
        Self {
            delta: Vec::with_capacity(64),
            touched_nets: Vec::with_capacity(32),
            touched_keys: Vec::with_capacity(32),
            moved_pins: Vec::with_capacity(32),
            moved_labels: Vec::with_capacity(16),
            renumbered_keys: Vec::with_capacity(16),
            retired_old_keys: Vec::with_capacity(16),
            new_params: Vec::with_capacity(16),
            unmoved_surviving_pins_tmp: Vec::with_capacity(16),
            member_ops: Vec::with_capacity(64),
            member_adds: Vec::with_capacity(32),
            ..Self::default()
        }
    }

    fn begin_marks(&mut self, net_cap: usize) {
        self.delta.clear();
        self.touched_nets.clear();
        self.touched_keys.clear();
        self.moved_pins.clear();
        self.moved_labels.clear();
        self.renumbered_keys.clear();
        self.retired_old_keys.clear();
        self.new_params.clear();
        self.unmoved_surviving_pins_tmp.clear();
        self.member_ops.clear();
        self.member_adds.clear();

        let mut stamp = self.mark_gen.wrapping_add(1);
        if stamp == 0 {
            self.net_mark.fill(0);
            stamp = 1;
        }
        self.mark_gen = stamp;
        if self.net_mark.len() < net_cap {
            self.net_mark.resize(net_cap, 0);
        }
    }

    /// Lists `key` for name and kind reconciliation, skipping an immediate repeat.
    #[inline]
    fn touch_key(&mut self, key: &CircuitKey) {
        if self.touched_keys.last() != Some(key) {
            self.touched_keys.push(key.clone());
        }
    }

    /// Appends the two facts of a member changing net, lower fact first, so that a large re-key
    /// arrives already in order.
    #[inline]
    fn push_rekey(&mut self, retracted: Fact, asserted: Fact) {
        let retract = SignedFact {
            fact: retracted,
            sign: -1,
        };
        let assert = SignedFact {
            fact: asserted,
            sign: 1,
        };
        if assert.fact < retract.fact {
            self.delta.push(assert);
            self.delta.push(retract);
        } else {
            self.delta.push(retract);
            self.delta.push(assert);
        }
    }

    #[inline]
    fn mark_net(&mut self, row: NetRow) {
        let idx = row.index();
        if idx >= self.net_mark.len() {
            self.net_mark.resize(idx + 1, 0);
        }
        if self.net_mark[idx] != self.mark_gen {
            self.net_mark[idx] = self.mark_gen;
            self.touched_nets.push(row);
        }
    }
}

/// Bounded revision journal of signed circuit facts (`CD6`, `CK8`, `CINV4`, `CQ1`).
#[derive(Debug, Clone)]
pub struct Journal {
    lineage: DocLineage,
    base_revision: u64,
    revision: u64,
    max_revisions: usize,
    max_facts: usize,

    // Preallocated flat circular ring for normal entries (`len <= max_facts`).
    facts_ring: Vec<PackedFact>,
    ring_head: usize,
    ring_len: usize,
    entries: VecDeque<EntryMeta>,

    // Exceptional single-entry storage when an edit exceeds `max_facts` (`CK8`, `CINV6`).
    oversized_entry: Option<(u64, Vec<SignedFact>)>,

    current: CurrentFactState,
    churn: KeyChurn,
    scratch: RecordScratch,
}

impl Journal {
    /// Opens a journal initialized from `circuit` and `doc` using `CK8` limits (`1,024`
    /// revisions, `262,144` facts preallocated).
    pub fn open(circuit: &Circuit, doc: &Doc) -> Self {
        Self::with_limits(circuit, doc, JOURNAL_MAX_REVISIONS, JOURNAL_MAX_FACTS)
    }

    /// Opens a journal with explicit capacity limits (`max_revisions >= 1`, `max_facts >= 1`).
    pub fn with_limits(
        circuit: &Circuit,
        doc: &Doc,
        max_revisions: usize,
        max_facts: usize,
    ) -> Self {
        let max_revisions = max_revisions.max(1);
        let max_facts = max_facts.max(1);
        let facts_ring = vec![PackedFact::VACANT; max_facts];

        let mut journal = Self {
            lineage: circuit.lineage(),
            base_revision: circuit.revision(),
            revision: circuit.revision(),
            max_revisions,
            max_facts,
            facts_ring,
            ring_head: 0,
            ring_len: 0,
            entries: VecDeque::with_capacity(max_revisions),
            oversized_entry: None,
            current: CurrentFactState {
                retired_pin_numbers: VecDeque::with_capacity(64),
                ..CurrentFactState::default()
            },
            churn: KeyChurn::default(),
            scratch: RecordScratch::pre_sized(),
        };
        journal.seed_current(circuit, doc);
        journal
    }

    /// Resets the journal to match a freshly built or rebuilt `(circuit, doc)` state, setting
    /// `base_revision` to `circuit.revision()` (`CK8`, `CD6`, `CD18`).
    pub fn reset(&mut self, circuit: &Circuit, doc: &Doc) {
        self.clear_ring();
        self.lineage = circuit.lineage();
        self.base_revision = circuit.revision();
        self.revision = circuit.revision();
        self.seed_current(circuit, doc);
    }

    /// Frees anything `meta`'s slots hold out of line.
    fn release_entry(&mut self, meta: EntryMeta) {
        for offset in 0..meta.len {
            let idx = (meta.start + offset) % self.max_facts;
            self.current.arcs.release(&self.facts_ring[idx]);
            self.facts_ring[idx] = PackedFact::VACANT;
        }
    }

    fn clear_ring(&mut self) {
        while let Some(meta) = self.entries.pop_front() {
            self.release_entry(meta);
        }
        self.ring_head = 0;
        self.ring_len = 0;
        self.oversized_entry = None;
        self.current.retired_pin_numbers.clear();
    }

    #[inline]
    pub const fn lineage(&self) -> DocLineage {
        self.lineage
    }

    /// Earliest revision from which `since(r)` is answerable (`base <= r <= now`, `CK8`).
    #[inline]
    pub const fn base_revision(&self) -> u64 {
        self.base_revision
    }

    /// Current revision stored in the journal (`now`).
    #[inline]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    #[inline]
    pub fn retained_revisions(&self) -> usize {
        if self.oversized_entry.is_some() {
            1
        } else {
            self.entries.len()
        }
    }

    #[inline]
    pub fn retained_facts(&self) -> usize {
        if let Some((_, ref facts)) = self.oversized_entry {
            facts.len()
        } else {
            self.ring_len
        }
    }

    #[inline]
    pub const fn churn(&self) -> KeyChurn {
        self.churn
    }

    /// Updates `circuit` via `Circuit::update` and records the revision transition into `self`
    /// (`CD5`, `CD6`, `CK8`, `CD18`).
    pub fn update(
        &mut self,
        circuit: &mut Circuit,
        doc: &Doc,
        symbols: &SymbolLibrary,
        change: &Change,
    ) {
        let outcome = circuit.update_inner(doc, symbols, change);
        self.record_with_outcome(circuit, doc, change, outcome);
    }

    /// Updates `circuit` and records one preview fork transition, keeping the circuit and
    /// journal lineage of the pre-edit document (`AD3`, `CD14`). Returns `false` when the
    /// transition is not a valid one-step incremental update; on failure the caller must not use
    /// the mutated circuit for a delta.
    pub fn update_preview(
        &mut self,
        circuit: &mut Circuit,
        doc: &Doc,
        symbols: &SymbolLibrary,
        change: &Change,
    ) -> bool {
        if self.lineage != circuit.lineage()
            || self.revision != circuit.revision()
            || Some(doc.revision()) != self.revision.checked_add(1)
            || change.revision != doc.revision()
        {
            return false;
        }
        if !circuit.update_preview(doc, symbols, change) {
            return false;
        }
        if self.lineage != circuit.lineage()
            || Some(circuit.revision()) != self.revision.checked_add(1)
            || circuit.revision() != doc.revision()
        {
            return false;
        }
        self.record_incremental(circuit, doc, change, circuit.revision());
        true
    }

    /// Records a transition after `circuit` has already been updated for `change`.
    pub fn record(&mut self, circuit: &Circuit, doc: &Doc, change: &Change) {
        let doc_lineage = doc.lineage();
        let doc_rev = doc.revision();
        if self.lineage != doc_lineage
            || circuit.lineage() != doc_lineage
            || change.lineage != doc_lineage
        {
            self.reset(circuit, doc);
            return;
        }
        if change.dirty.is_none()
            && change.revision == doc_rev
            && doc_rev == self.revision
            && circuit.revision() == doc_rev
        {
            return;
        }
        if circuit.revision() != doc_rev
            || change.revision != doc_rev
            || Some(doc_rev) != self.revision.checked_add(1)
        {
            self.reset(circuit, doc);
            return;
        }
        self.record_incremental(circuit, doc, change, doc_rev);
    }

    fn record_with_outcome(
        &mut self,
        circuit: &Circuit,
        doc: &Doc,
        change: &Change,
        outcome: UpdateOutcome,
    ) {
        match outcome {
            UpdateOutcome::NoOp => {}
            UpdateOutcome::Rebuilt => self.reset(circuit, doc),
            UpdateOutcome::Incremental => {
                if self.lineage != circuit.lineage()
                    || Some(circuit.revision()) != self.revision.checked_add(1)
                {
                    self.reset(circuit, doc);
                    return;
                }
                self.record_incremental(circuit, doc, change, circuit.revision());
            }
        }
    }

    /// Computes the full sorted fact set directly from `(circuit, doc)` without consulting the
    /// journal (`CINV4` snapshot oracle).
    pub fn snapshot_facts(circuit: &Circuit, doc: &Doc) -> Vec<Fact> {
        let mut facts = Vec::new();
        for part_row in circuit.part_rows() {
            let part_id = circuit.part_id(part_row);
            let des = Arc::from(circuit.part_designator(part_row));
            let val = Arc::from(circuit.part_value(part_row));
            facts.push(Fact::PartField {
                part: part_id,
                field: PartFieldKind::Designator,
                value: des,
            });
            facts.push(Fact::PartField {
                part: part_id,
                field: PartFieldKind::Value,
                value: val,
            });
            let (source_id, content_hash) = doc_part_def_info(doc, part_id);
            facts.push(Fact::PartDef {
                part: part_id,
                source_id,
                content_hash,
            });
            if let Some(params) = doc.part_params(part_id) {
                for (name, param_val) in params {
                    facts.push(Fact::PartParam {
                        part: part_id,
                        name: Arc::clone(name),
                        raw: Arc::from(param_val.display_text().as_ref()),
                    });
                }
            }
            for pin_row in circuit.part_pin_rows(part_row) {
                let pin_idx = circuit.pin_index(pin_row);
                let net_row = circuit.pin_net_row(pin_row);
                let key = circuit.net_key(net_row).clone();
                facts.push(Fact::PinOnNet {
                    part: part_id,
                    pin: pin_idx,
                    key,
                });
            }
        }

        for net_row in circuit.net_rows() {
            let key = circuit.net_key(net_row).clone();
            let name = Arc::from(circuit.net_display_name(net_row));
            let kind = circuit.net_kind(net_row);
            facts.push(Fact::NetName {
                key: key.clone(),
                name,
            });
            facts.push(Fact::NetKind {
                key: key.clone(),
                kind,
            });
            for &label_id in circuit.net_labels(net_row) {
                let label = doc.label(label_id).expect("live label exists");
                facts.push(Fact::LabelOnNet {
                    label: label_id,
                    key: key.clone(),
                });
                facts.push(Fact::LabelText {
                    label: label_id,
                    text: Arc::clone(&label.text),
                });
            }
        }

        facts.sort_unstable();
        facts.dedup();
        facts
    }

    fn seed_current(&mut self, circuit: &Circuit, doc: &Doc) {
        // Drop every tracked part and label, keeping the columns' capacity: a slot the new state
        // does not fill must not keep the old state's payloads.
        self.current.parts.clear();
        self.current.labels.clear();
        let net_count = circuit.net_count();
        self.current.net_id_to_key.0.clear();
        self.current.net_index = IndexTable::with_capacity(net_count);
        self.current.tracked_nets.clear();
        self.current.tracked_nets.reserve_exact(net_count);
        self.current.free_net_slots.clear();
        self.current.free_label_net_slots.clear();
        self.current.arcs.clear();
        // Distinct strings: net names, then designators, values and pin numbers.
        self.current
            .arcs
            .reserve(net_count + circuit.part_count() + 256);
        self.current.retired_pin_numbers.clear();
        let part_slots = circuit.part_id_to_row.len();
        self.current
            .parts
            .reserve_exact(part_slots.saturating_sub(self.current.parts.len()));
        let label_slots = circuit.label_id_to_net.len();
        self.current
            .labels
            .reserve_exact(label_slots.saturating_sub(self.current.labels.len()));

        for part_row in circuit.part_rows() {
            let part_id = circuit.part_id(part_row);
            let idx = part_id.0 as usize;
            if idx >= self.current.parts.len() {
                self.current
                    .parts
                    .resize_with(idx + 1, TrackedPart::default);
            }
            let new_des = self.current.arcs.intern(circuit.part_designator(part_row));
            let new_val = self.current.arcs.intern(circuit.part_value(part_row));
            let (source_id, content_hash) = doc_part_def_info_interned(
                doc,
                part_id,
                &mut self.current.arcs,
                &self.current.empty_arc,
            );
            let tp = &mut self.current.parts[idx];
            tp.live = true;
            tp.designator = new_des;
            tp.value = new_val;
            tp.def_source_id = source_id;
            tp.def_content_hash = content_hash;
            tp.params.clear();
            if let Some(params) = doc.part_params(part_id) {
                for (name, val) in params {
                    let raw = self.current.arcs.intern(val.display_text().as_ref());
                    self.current.parts[idx].params.push((Arc::clone(name), raw));
                }
            }
            self.current.parts[idx].pin_keys.clear();
            self.current.parts[idx]
                .pin_keys
                .reserve_exact(circuit.part_pin_rows(part_row).len());
            self.current.parts[idx].pin_numbers.clear();
            for pin_row in circuit.part_pin_rows(part_row) {
                let net_row = circuit.pin_net_row(pin_row);
                let key = circuit.net_key(net_row).clone();
                let num = circuit
                    .pin_number(pin_row)
                    .map(|n| self.current.arcs.intern(n));
                let tp = &mut self.current.parts[idx];
                tp.pin_keys.push(key);
                tp.pin_numbers.push(num);
            }
        }

        for net_row in circuit.net_rows() {
            let doc_net_id = circuit.net_doc_id(net_row);
            let key = circuit.net_key(net_row).clone();
            let name = net_name_arc(&mut self.current.arcs, circuit, doc, net_row);
            let kind = circuit.net_kind(net_row);

            self.current.net_id_to_key.insert(doc_net_id, key.clone());
            let slot_idx = self.alloc_tracked_net_slot();
            let tn = &mut self.current.tracked_nets[slot_idx];
            tn.has_net_facts = true;
            tn.name = name;
            tn.kind = kind;
            tn.pins.clear();
            tn.pins.extend_from_slice(circuit.net_pins(net_row));
            tn.pins.sort_unstable_by_key(|&(p, pin)| (p.0, pin));
            tn.labels.clear();
            tn.labels.extend_from_slice(circuit.net_labels(net_row));
            tn.labels.sort_unstable_by_key(|l| l.0);
            self.current.index_net(&key, slot_idx);

            for &label_id in circuit.net_labels(net_row) {
                let l_idx = label_id.0 as usize;
                if l_idx >= self.current.labels.len() {
                    self.current
                        .labels
                        .resize_with(l_idx + 1, TrackedLabel::default);
                }
                let label = doc.label(label_id).expect("live label exists");
                let tl = &mut self.current.labels[l_idx];
                tl.live = true;
                tl.text = Arc::clone(&label.text);
                tl.key = key.clone();
            }
        }
    }

    fn alloc_tracked_net_slot(&mut self) -> usize {
        self.alloc_tracked_net_slot_pref(false)
    }

    fn alloc_tracked_net_slot_pref(&mut self, prefer_labels: bool) -> usize {
        let (preferred, other) = if prefer_labels {
            (
                &mut self.current.free_label_net_slots,
                &mut self.current.free_net_slots,
            )
        } else {
            (
                &mut self.current.free_net_slots,
                &mut self.current.free_label_net_slots,
            )
        };
        if let Some(slot) = preferred.pop().or_else(|| other.pop()) {
            let tn = &mut self.current.tracked_nets[slot];
            tn.has_net_facts = false;
            tn.pins.clear();
            tn.labels.clear();
            slot
        } else {
            let slot = self.current.tracked_nets.len();
            self.current.tracked_nets.push(TrackedNet::default());
            slot
        }
    }

    fn get_or_create_tracked_net_slot(&mut self, key: &CircuitKey) -> usize {
        self.tracked_net_slot_pref(key, false)
    }

    fn tracked_net_slot_pref(&mut self, key: &CircuitKey, prefer_labels: bool) -> usize {
        if let Some(slot) = self.current.net_slot(key) {
            return slot;
        }
        let slot = self.alloc_tracked_net_slot_pref(prefer_labels);
        self.current.index_net(key, slot);
        slot
    }

    fn add_pin_to_tracked_net(&mut self, key: &CircuitKey, part: PartId, pin: u32) {
        let slot = self.get_or_create_tracked_net_slot(key);
        let pins = &mut self.current.tracked_nets[slot].pins;
        let pos = pins.partition_point(|&(p, pi)| (p.0, pi) < (part.0, pin));
        if pins.get(pos) != Some(&(part, pin)) {
            pins.insert(pos, (part, pin));
        }
    }

    fn remove_pin_from_tracked_net(&mut self, key: &CircuitKey, part: PartId, pin: u32) {
        if let Some(slot) = self.current.net_slot(key) {
            let pins = &mut self.current.tracked_nets[slot].pins;
            if let Ok(pos) = pins.binary_search_by_key(&(part.0, pin), |&(p, pi)| (p.0, pi)) {
                pins.remove(pos);
            }
        }
    }

    fn add_label_to_tracked_net(&mut self, key: &CircuitKey, label: LabelId) {
        let slot = self.tracked_net_slot_pref(key, true);
        let labels = &mut self.current.tracked_nets[slot].labels;
        let pos = labels.partition_point(|&l| l.0 < label.0);
        if labels.get(pos) != Some(&label) {
            labels.insert(pos, label);
        }
    }

    fn remove_label_from_tracked_net(&mut self, key: &CircuitKey, label: LabelId) {
        if let Some(slot) = self.current.net_slot(key) {
            let labels = &mut self.current.tracked_nets[slot].labels;
            if let Ok(pos) = labels.binary_search_by_key(&label.0, |l| l.0) {
                labels.remove(pos);
            }
        }
    }

    /// Applies the staged membership changes, one merge per tracked net and member kind.
    fn apply_member_ops(&mut self) {
        let mut ops = std::mem::take(&mut self.scratch.member_ops);
        // Removals and additions were each listed in member order, so a bulk re-key between two
        // nets concatenates into sorted order and the sort only has to confirm it.
        let adds = &mut self.scratch.member_adds;
        if adds.first() < ops.first() {
            std::mem::swap(adds, &mut ops);
        }
        ops.append(adds);
        ops.sort_unstable();
        let mut start = 0usize;
        while start < ops.len() {
            let head = ops[start];
            let mut end = start + 1;
            while end < ops.len()
                && ops[end].slot == head.slot
                && ops[end].is_label == head.is_label
            {
                end += 1;
            }
            let tracked = &mut self.current.tracked_nets[head.slot as usize];
            if head.is_label {
                apply_sorted_ops(
                    &mut tracked.labels,
                    &ops[start..end],
                    &mut self.scratch.merged_labels,
                    |label| (label.0, 0),
                    |(label, _)| LabelId(label),
                );
            } else {
                apply_sorted_ops(
                    &mut tracked.pins,
                    &ops[start..end],
                    &mut self.scratch.merged_pins,
                    |(part, pin)| (part.0, pin),
                    |(part, pin)| (PartId(part), pin),
                );
            }
            start = end;
        }
        ops.clear();
        self.scratch.member_ops = ops;
    }

    fn record_incremental(
        &mut self,
        circuit: &Circuit,
        doc: &Doc,
        change: &Change,
        doc_revision: u64,
    ) {
        self.scratch.begin_marks(circuit.net_count());

        // Track moved pins/labels for CQ1 churn classification (distinguishing explicit moves from
        // surviving pins whose net re-keyed). Skip wire-only updates when the circuit saw no moved
        // pin or label.
        if circuit.derived_revision != Some(doc_revision) || circuit.derived_has_moved_pin_or_label
        {
            for &moved in &change.net_delta.moved {
                match moved.member {
                    NetMember::Pin { part, pin } => {
                        self.scratch.moved_pins.push((part, pin));
                    }
                    NetMember::Label(label_id) => {
                        self.scratch.moved_labels.push(label_id);
                    }
                    // Wires are not facts; `mapping` and `retired` name the nets they changed.
                    NetMember::Wire(_) => continue,
                }
                if let Some(row) = circuit.net_row_by_doc_id(moved.to) {
                    self.scratch.mark_net(row);
                }
                if let Some(old_key) = self.current.net_id_to_key.get(moved.from) {
                    self.scratch.touch_key(old_key);
                }
            }
            self.scratch
                .moved_pins
                .sort_unstable_by_key(|&(p, pin)| (p.0, pin));
            self.scratch.moved_labels.sort_unstable_by_key(|l| l.0);
        }

        // 1. Removals (must run before additions in case a batch frees and reuses an id slot).
        for &item in &change.removed {
            match item {
                ItemId::Part(part_id) => {
                    let idx = part_id.0 as usize;
                    if idx < self.current.parts.len() && self.current.parts[idx].live {
                        let old_des = Arc::clone(&self.current.parts[idx].designator);
                        let old_val = Arc::clone(&self.current.parts[idx].value);
                        let old_src = Arc::clone(&self.current.parts[idx].def_source_id);
                        let old_hash = self.current.parts[idx].def_content_hash;

                        self.scratch.delta.push(SignedFact {
                            fact: Fact::PartField {
                                part: part_id,
                                field: PartFieldKind::Designator,
                                value: old_des,
                            },
                            sign: -1,
                        });
                        self.scratch.delta.push(SignedFact {
                            fact: Fact::PartField {
                                part: part_id,
                                field: PartFieldKind::Value,
                                value: old_val,
                            },
                            sign: -1,
                        });
                        self.scratch.delta.push(SignedFact {
                            fact: Fact::PartDef {
                                part: part_id,
                                source_id: old_src,
                                content_hash: old_hash,
                            },
                            sign: -1,
                        });
                        for (pname, praw) in self.current.parts[idx].params.drain(..) {
                            self.scratch.delta.push(SignedFact {
                                fact: Fact::PartParam {
                                    part: part_id,
                                    name: pname,
                                    raw: praw,
                                },
                                sign: -1,
                            });
                        }
                        let pin_count = self.current.parts[idx].pin_keys.len();
                        for pin_idx in 0..pin_count {
                            let old_key = self.current.parts[idx].pin_keys[pin_idx].clone();
                            self.scratch.touched_keys.push(old_key.clone());
                            self.remove_pin_from_tracked_net(&old_key, part_id, pin_idx as u32);
                            self.scratch.delta.push(SignedFact {
                                fact: Fact::PinOnNet {
                                    part: part_id,
                                    pin: pin_idx as u32,
                                    key: old_key,
                                },
                                sign: -1,
                            });
                        }
                        self.current.parts[idx].pin_keys.clear();
                        let old_nums = std::mem::take(&mut self.current.parts[idx].pin_numbers);
                        if old_nums.iter().any(Option::is_some) {
                            self.current
                                .retired_pin_numbers
                                .push_back(RetiredPinNumbers {
                                    rev: doc_revision,
                                    part: part_id,
                                    numbers: old_nums,
                                });
                        }
                        self.current.parts[idx].live = false;
                    }
                }
                ItemId::Label(label_id) => {
                    let l_idx = label_id.0 as usize;
                    if l_idx < self.current.labels.len() && self.current.labels[l_idx].live {
                        let old_text = Arc::clone(&self.current.labels[l_idx].text);
                        let old_key = self.current.labels[l_idx].key.clone();
                        self.scratch.touched_keys.push(old_key.clone());
                        self.remove_label_from_tracked_net(&old_key, label_id);
                        self.scratch.delta.push(SignedFact {
                            fact: Fact::LabelOnNet {
                                label: label_id,
                                key: old_key,
                            },
                            sign: -1,
                        });
                        self.scratch.delta.push(SignedFact {
                            fact: Fact::LabelText {
                                label: label_id,
                                text: old_text,
                            },
                            sign: -1,
                        });
                        let dead = &mut self.current.labels[l_idx];
                        dead.live = false;
                        dead.text = Arc::clone(&self.current.empty_arc);
                        dead.key = NO_KEY;
                    }
                }
                ItemId::Wire(_) => {}
            }
        }

        // 2. Apply retired and renumbered NetIds in `net_id_to_key` (capturing old keys before
        // overwrite).
        for &net_id in &change.net_delta.retired {
            if let Some(old_key) = self.current.net_id_to_key.remove(net_id) {
                self.scratch.touched_keys.push(old_key.clone());
                self.scratch.retired_old_keys.push((net_id, old_key));
            }
        }
        for &ren in &change.net_delta.renumbered {
            if let Some(key) = self.current.net_id_to_key.remove(ren.from) {
                self.scratch.renumbered_keys.push((ren.to, key));
            }
        }
        for i in 0..self.scratch.renumbered_keys.len() {
            let (to_id, key) = self.scratch.renumbered_keys[i].clone();
            self.current.net_id_to_key.insert(to_id, key);
        }

        // 3. Mark all post-edit touched nets in `circuit`.
        for &net_id in &change.net_delta.created {
            if let Some(row) = circuit.net_row_by_doc_id(net_id) {
                self.scratch.mark_net(row);
            }
        }
        for entry in &change.net_delta.mapping {
            if let Some(row) = circuit.net_row_by_doc_id(entry.net) {
                self.scratch.mark_net(row);
            }
        }
        for &item in &change.added {
            match item {
                ItemId::Part(part_id) => {
                    if let Some(part_row) = circuit.part_row(part_id) {
                        for pin_row in circuit.part_pin_rows(part_row) {
                            self.scratch.mark_net(circuit.pin_net_row(pin_row));
                        }
                    }
                }
                ItemId::Label(label_id) => {
                    if let Some(label) = doc.label(label_id)
                        && let Some(net_id) = doc.net_at(label.at)
                        && let Some(row) = circuit.net_row_by_doc_id(net_id)
                    {
                        self.scratch.mark_net(row);
                    }
                }
                ItemId::Wire(wire_id) => {
                    if let Some(net_id) = doc.net_of(wire_id)
                        && let Some(row) = circuit.net_row_by_doc_id(net_id)
                    {
                        self.scratch.mark_net(row);
                    }
                }
            }
        }
        for &part_id in change.edited_parts.iter().chain(change.modified.iter()) {
            if let Some(part_row) = circuit.part_row(part_id) {
                for pin_row in circuit.part_pin_rows(part_row) {
                    self.scratch.mark_net(circuit.pin_net_row(pin_row));
                }
            }
        }
        for &label_id in change
            .modified_labels
            .iter()
            .chain(change.net_delta.labels.iter())
        {
            if let Some(label) = doc.label(label_id)
                && let Some(net_id) = doc.net_at(label.at)
                && let Some(row) = circuit.net_row_by_doc_id(net_id)
            {
                self.scratch.mark_net(row);
            }
        }
        for &wire_id in &change.modified_wires {
            if let Some(net_id) = doc.net_of(wire_id)
                && let Some(row) = circuit.net_row_by_doc_id(net_id)
            {
                self.scratch.mark_net(row);
            }
        }

        // 4. Additions (parts and labels).
        for &item in &change.added {
            match item {
                ItemId::Part(part_id) => {
                    let part_row = circuit.part_row(part_id).expect("added part in circuit");
                    let idx = part_id.0 as usize;
                    if idx >= self.current.parts.len() {
                        self.current
                            .parts
                            .resize_with(idx + 1, TrackedPart::default);
                    }
                    let new_des = self.current.arcs.intern(circuit.part_designator(part_row));
                    let new_val = self.current.arcs.intern(circuit.part_value(part_row));
                    let (new_src, new_hash) = doc_part_def_info_interned(
                        doc,
                        part_id,
                        &mut self.current.arcs,
                        &self.current.empty_arc,
                    );

                    self.scratch.delta.push(SignedFact {
                        fact: Fact::PartField {
                            part: part_id,
                            field: PartFieldKind::Designator,
                            value: Arc::clone(&new_des),
                        },
                        sign: 1,
                    });
                    self.scratch.delta.push(SignedFact {
                        fact: Fact::PartField {
                            part: part_id,
                            field: PartFieldKind::Value,
                            value: Arc::clone(&new_val),
                        },
                        sign: 1,
                    });
                    self.scratch.delta.push(SignedFact {
                        fact: Fact::PartDef {
                            part: part_id,
                            source_id: Arc::clone(&new_src),
                            content_hash: new_hash,
                        },
                        sign: 1,
                    });

                    self.current.parts[idx].live = true;
                    self.current.parts[idx].designator = new_des;
                    self.current.parts[idx].value = new_val;
                    self.current.parts[idx].def_source_id = new_src;
                    self.current.parts[idx].def_content_hash = new_hash;
                    self.current.parts[idx].params.clear();
                    if let Some(params) = doc.part_params(part_id) {
                        for (name, val) in params {
                            let raw = self.current.arcs.intern(val.display_text().as_ref());
                            self.scratch.delta.push(SignedFact {
                                fact: Fact::PartParam {
                                    part: part_id,
                                    name: Arc::clone(name),
                                    raw: Arc::clone(&raw),
                                },
                                sign: 1,
                            });
                            self.current.parts[idx].params.push((Arc::clone(name), raw));
                        }
                    }
                    self.current.parts[idx].pin_keys.clear();
                    self.current.parts[idx].pin_numbers.clear();
                    for pin_row in circuit.part_pin_rows(part_row) {
                        let pin_idx = circuit.pin_index(pin_row);
                        let net_row = circuit.pin_net_row(pin_row);
                        let new_key = circuit.net_key(net_row).clone();
                        let num = circuit
                            .pin_number(pin_row)
                            .map(|n| self.current.arcs.intern(n));
                        self.scratch.touched_keys.push(new_key.clone());
                        self.current.parts[idx].pin_keys.push(new_key.clone());
                        self.current.parts[idx].pin_numbers.push(num);
                        self.add_pin_to_tracked_net(&new_key, part_id, pin_idx);
                        self.scratch.delta.push(SignedFact {
                            fact: Fact::PinOnNet {
                                part: part_id,
                                pin: pin_idx,
                                key: new_key,
                            },
                            sign: 1,
                        });
                    }
                }
                ItemId::Label(label_id) => {
                    let label = doc.label(label_id).expect("added label in doc");
                    let net_id = doc.net_at(label.at).expect("added label has net");
                    let net_row = circuit
                        .net_row_by_doc_id(net_id)
                        .expect("added label net in circuit");
                    let new_key = circuit.net_key(net_row).clone();
                    let l_idx = label_id.0 as usize;
                    if l_idx >= self.current.labels.len() {
                        self.current
                            .labels
                            .resize_with(l_idx + 1, TrackedLabel::default);
                    }
                    self.current.labels[l_idx].live = true;
                    self.current.labels[l_idx].text = Arc::clone(&label.text);
                    self.current.labels[l_idx].key = new_key.clone();
                    self.scratch.touched_keys.push(new_key.clone());
                    self.add_label_to_tracked_net(&new_key, label_id);
                    self.scratch.delta.push(SignedFact {
                        fact: Fact::LabelOnNet {
                            label: label_id,
                            key: new_key,
                        },
                        sign: 1,
                    });
                    self.scratch.delta.push(SignedFact {
                        fact: Fact::LabelText {
                            label: label_id,
                            text: Arc::clone(&label.text),
                        },
                        sign: 1,
                    });
                }
                ItemId::Wire(_) => {}
            }
        }

        // 5. Surviving part edits (`edited_parts` and `modified`).
        for &part_id in change.edited_parts.iter().chain(change.modified.iter()) {
            let Some(part_row) = circuit.part_row(part_id) else {
                continue;
            };
            let idx = part_id.0 as usize;
            let new_des = circuit.part_designator(part_row);
            if self.current.parts[idx].designator.as_ref() != new_des {
                let old_des = Arc::clone(&self.current.parts[idx].designator);
                let new_arc = self.current.arcs.intern(new_des);
                self.scratch.delta.push(SignedFact {
                    fact: Fact::PartField {
                        part: part_id,
                        field: PartFieldKind::Designator,
                        value: old_des,
                    },
                    sign: -1,
                });
                self.scratch.delta.push(SignedFact {
                    fact: Fact::PartField {
                        part: part_id,
                        field: PartFieldKind::Designator,
                        value: Arc::clone(&new_arc),
                    },
                    sign: 1,
                });
                self.current.parts[idx].designator = new_arc;
            }
            let new_val = circuit.part_value(part_row);
            if self.current.parts[idx].value.as_ref() != new_val {
                let old_val = Arc::clone(&self.current.parts[idx].value);
                let new_arc = self.current.arcs.intern(new_val);
                self.scratch.delta.push(SignedFact {
                    fact: Fact::PartField {
                        part: part_id,
                        field: PartFieldKind::Value,
                        value: old_val,
                    },
                    sign: -1,
                });
                self.scratch.delta.push(SignedFact {
                    fact: Fact::PartField {
                        part: part_id,
                        field: PartFieldKind::Value,
                        value: Arc::clone(&new_arc),
                    },
                    sign: 1,
                });
                self.current.parts[idx].value = new_arc;
            }
        }
        for &part_id in &change.modified {
            let idx = part_id.0 as usize;
            if idx >= self.current.parts.len() || !self.current.parts[idx].live {
                continue;
            }
            let (new_src, new_hash) = doc_part_def_info_interned(
                doc,
                part_id,
                &mut self.current.arcs,
                &self.current.empty_arc,
            );
            if self.current.parts[idx].def_source_id != new_src
                || self.current.parts[idx].def_content_hash != new_hash
            {
                let old_src = Arc::clone(&self.current.parts[idx].def_source_id);
                let old_hash = self.current.parts[idx].def_content_hash;
                self.scratch.delta.push(SignedFact {
                    fact: Fact::PartDef {
                        part: part_id,
                        source_id: old_src,
                        content_hash: old_hash,
                    },
                    sign: -1,
                });
                self.scratch.delta.push(SignedFact {
                    fact: Fact::PartDef {
                        part: part_id,
                        source_id: Arc::clone(&new_src),
                        content_hash: new_hash,
                    },
                    sign: 1,
                });
                self.current.parts[idx].def_source_id = new_src;
                self.current.parts[idx].def_content_hash = new_hash;
            }
            self.scratch.new_params.clear();
            if let Some(params) = doc.part_params(part_id) {
                for (name, val) in params {
                    let raw = self.current.arcs.intern(val.display_text().as_ref());
                    self.scratch.new_params.push((Arc::clone(name), raw));
                }
            }
            if self.current.parts[idx].params != self.scratch.new_params {
                diff_sorted_params(
                    part_id,
                    &self.current.parts[idx].params,
                    &self.scratch.new_params,
                    &mut self.scratch.delta,
                );
                self.current.parts[idx].params.clear();
                self.current.parts[idx]
                    .params
                    .append(&mut self.scratch.new_params);
            }
        }

        // 6. Surviving label text edits.
        for &label_id in change
            .modified_labels
            .iter()
            .chain(change.net_delta.labels.iter())
        {
            let l_idx = label_id.0 as usize;
            if l_idx >= self.current.labels.len() || !self.current.labels[l_idx].live {
                continue;
            }
            let Some(label) = doc.label(label_id) else {
                continue;
            };
            if self.current.labels[l_idx].text != label.text {
                let old_text = Arc::clone(&self.current.labels[l_idx].text);
                self.scratch.delta.push(SignedFact {
                    fact: Fact::LabelText {
                        label: label_id,
                        text: old_text,
                    },
                    sign: -1,
                });
                self.scratch.delta.push(SignedFact {
                    fact: Fact::LabelText {
                        label: label_id,
                        text: Arc::clone(&label.text),
                    },
                    sign: 1,
                });
                self.current.labels[l_idx].text = Arc::clone(&label.text);
            }
        }

        // 7. Reconcile membership (`PinOnNet` and `LabelOnNet`) on every touched post-edit net
        // whose record changed (`CD5` backdates the rest), and record CQ1 key-churn counters for
        // surviving nets.
        for ti in 0..self.scratch.touched_nets.len() {
            let net_row = self.scratch.touched_nets[ti];
            if circuit.net_changed_at(net_row) != doc_revision {
                continue;
            }
            let doc_net_id = circuit.net_doc_id(net_row);
            let new_key = circuit.net_key(net_row).clone();
            self.scratch.touch_key(&new_key);

            let prev_key_for_net_id = self
                .current
                .net_id_to_key
                .insert(doc_net_id, new_key.clone());
            let mut surviving_unmoved_pin_rekeys: u64 = 0;
            let mut new_slot = None;

            if let Some(ref prev_key) = prev_key_for_net_id {
                self.scratch.touch_key(prev_key);
            }

            for &(part_id, pin_idx) in circuit.net_pins(net_row) {
                let p_idx = part_id.0 as usize;
                let old_key = &self.current.parts[p_idx].pin_keys[pin_idx as usize];
                if old_key != &new_key {
                    let old_key_owned = old_key.clone();
                    let was_explicitly_moved = self
                        .scratch
                        .moved_pins
                        .binary_search_by_key(&(part_id.0, pin_idx), |&(p, pi)| (p.0, pi))
                        .is_ok();
                    if !was_explicitly_moved && prev_key_for_net_id.as_ref() == Some(&old_key_owned)
                    {
                        surviving_unmoved_pin_rekeys += 1;
                    }
                    self.scratch.touch_key(&old_key_owned);
                    let member = (part_id.0, pin_idx);
                    if let Some(slot) = self.current.net_slot(&old_key_owned) {
                        self.scratch.member_ops.push(MemberOp {
                            slot: slot as u32,
                            is_label: false,
                            member,
                            add: false,
                        });
                    }
                    let slot = *new_slot
                        .get_or_insert_with(|| self.get_or_create_tracked_net_slot(&new_key));
                    self.scratch.member_adds.push(MemberOp {
                        slot: slot as u32,
                        is_label: false,
                        member,
                        add: true,
                    });
                    self.current.parts[p_idx].pin_keys[pin_idx as usize] = new_key.clone();
                    self.scratch.push_rekey(
                        Fact::PinOnNet {
                            part: part_id,
                            pin: pin_idx,
                            key: old_key_owned,
                        },
                        Fact::PinOnNet {
                            part: part_id,
                            pin: pin_idx,
                            key: new_key.clone(),
                        },
                    );
                }
            }

            // Labels that re-key together come from one net: look its slot up once.
            let mut old_slot: Option<(CircuitKey, Option<usize>)> = None;
            for &label_id in circuit.net_labels(net_row) {
                let l_idx = label_id.0 as usize;
                let old_key = &self.current.labels[l_idx].key;
                if old_key != &new_key {
                    let old_key_owned = old_key.clone();
                    self.scratch.touch_key(&old_key_owned);
                    if old_slot.as_ref().is_none_or(|(k, _)| k != &old_key_owned) {
                        let slot = self.current.net_slot(&old_key_owned);
                        old_slot = Some((old_key_owned.clone(), slot));
                    }
                    let member = (label_id.0, 0);
                    if let Some((_, Some(slot))) = old_slot {
                        self.scratch.member_ops.push(MemberOp {
                            slot: slot as u32,
                            is_label: true,
                            member,
                            add: false,
                        });
                    }
                    let slot =
                        *new_slot.get_or_insert_with(|| self.tracked_net_slot_pref(&new_key, true));
                    self.scratch.member_adds.push(MemberOp {
                        slot: slot as u32,
                        is_label: true,
                        member,
                        add: true,
                    });
                    self.current.labels[l_idx].key = new_key.clone();
                    self.scratch.push_rekey(
                        Fact::LabelOnNet {
                            label: label_id,
                            key: old_key_owned,
                        },
                        Fact::LabelOnNet {
                            label: label_id,
                            key: new_key.clone(),
                        },
                    );
                }
            }

            // CQ1 key-churn accounting when a surviving `NetId` changed its `CircuitKey`.
            if let Some(prev_key) = prev_key_for_net_id
                && prev_key != new_key
            {
                match (&prev_key, &new_key) {
                    (CircuitKey::Pin { .. }, CircuitKey::Pin { .. }) => {
                        self.churn.unlabelled_net_rekeys += 1;
                        self.churn.unlabelled_pin_fact_churn += surviving_unmoved_pin_rekeys;
                    }
                    (CircuitKey::Label(_), CircuitKey::Label(_)) => {
                        self.churn.labelled_net_rekeys += 1;
                    }
                    (CircuitKey::Wire(_), CircuitKey::Wire(_)) => {
                        self.churn.wire_net_rekeys += 1;
                    }
                    _ => {}
                }
            }
        }
        self.apply_member_ops();

        // 8. Reconcile `NetName` and `NetKind` across all touched `CircuitKey`s.
        self.scratch.touched_keys.sort_unstable();
        self.scratch.touched_keys.dedup();
        for ki in 0..self.scratch.touched_keys.len() {
            let key = self.scratch.touched_keys[ki].clone();
            let old_slot = self.current.net_slot(&key);
            let new_row = circuit.net_by_key(&key).map(|r| r.row());

            let old_state = old_slot.and_then(|s| {
                let tn = &self.current.tracked_nets[s];
                tn.has_net_facts.then(|| (Arc::clone(&tn.name), tn.kind))
            });
            let new_state = new_row.map(|row| {
                let name_str = circuit.net_display_name(row);
                let name = match old_state.as_ref() {
                    Some((old_name, _)) if old_name.as_ref() == name_str => Arc::clone(old_name),
                    _ => net_name_arc(&mut self.current.arcs, circuit, doc, row),
                };
                (name, circuit.net_kind(row))
            });

            match (old_state, new_state) {
                (Some((old_name, old_kind)), Some((new_name, new_kind))) => {
                    let slot = old_slot.expect("old_slot exists");
                    if old_name != new_name {
                        self.scratch.delta.push(SignedFact {
                            fact: Fact::NetName {
                                key: key.clone(),
                                name: old_name,
                            },
                            sign: -1,
                        });
                        self.scratch.delta.push(SignedFact {
                            fact: Fact::NetName {
                                key: key.clone(),
                                name: Arc::clone(&new_name),
                            },
                            sign: 1,
                        });
                        self.current.tracked_nets[slot].name = new_name;
                    }
                    if old_kind != new_kind {
                        self.scratch.delta.push(SignedFact {
                            fact: Fact::NetKind {
                                key: key.clone(),
                                kind: old_kind,
                            },
                            sign: -1,
                        });
                        self.scratch.delta.push(SignedFact {
                            fact: Fact::NetKind {
                                key,
                                kind: new_kind,
                            },
                            sign: 1,
                        });
                        self.current.tracked_nets[slot].kind = new_kind;
                    }
                }
                (Some((old_name, old_kind)), None) => {
                    let slot = old_slot.expect("old_slot exists");
                    self.scratch.delta.push(SignedFact {
                        fact: Fact::NetName {
                            key: key.clone(),
                            name: old_name,
                        },
                        sign: -1,
                    });
                    self.scratch.delta.push(SignedFact {
                        fact: Fact::NetKind {
                            key: key.clone(),
                            kind: old_kind,
                        },
                        sign: -1,
                    });
                    self.current.tracked_nets[slot].has_net_facts = false;
                    if self.current.tracked_nets[slot].pins.is_empty()
                        && self.current.tracked_nets[slot].labels.is_empty()
                    {
                        self.current.release_net(slot);
                    }
                }
                (None, Some((new_name, new_kind))) => {
                    let slot = self.get_or_create_tracked_net_slot(&key);
                    self.scratch.delta.push(SignedFact {
                        fact: Fact::NetName {
                            key: key.clone(),
                            name: Arc::clone(&new_name),
                        },
                        sign: 1,
                    });
                    self.scratch.delta.push(SignedFact {
                        fact: Fact::NetKind {
                            key,
                            kind: new_kind,
                        },
                        sign: 1,
                    });
                    let tn = &mut self.current.tracked_nets[slot];
                    tn.has_net_facts = true;
                    tn.name = new_name;
                    tn.kind = new_kind;
                }
                (None, None) => {
                    if let Some(slot) = old_slot
                        && self.current.tracked_nets[slot].pins.is_empty()
                        && self.current.tracked_nets[slot].labels.is_empty()
                    {
                        self.current.release_net(slot);
                    }
                }
            }
        }

        // 9. Sort, coalesce opposing signs, and append to the bounded ring (`CD6`, `CK8`).
        coalesce_signed_facts(&mut self.scratch.delta);
        self.push_entry(doc_revision);
        // Keys of this revision now live in current state or the ring, not in scratch.
        self.scratch.touched_keys.clear();
        self.scratch.renumbered_keys.clear();
        self.scratch.retired_old_keys.clear();
        self.scratch.new_params.clear();
    }

    fn push_entry(&mut self, rev: u64) {
        let entry_len = self.scratch.delta.len();
        self.revision = rev;
        self.churn.revisions_recorded += 1;
        self.churn.total_facts_recorded += entry_len as u64;

        // Oversized path (`CK8`, `CINV6`): store alone and evict all older entries.
        if entry_len > self.max_facts {
            self.evict_all_to_before(rev);
            let mut owned = Vec::with_capacity(entry_len);
            owned.append(&mut self.scratch.delta);
            self.oversized_entry = Some((rev, owned));
            self.base_revision = rev.saturating_sub(1);
            self.churn.oversized_entries += 1;
            return;
        }

        // If an oversized entry was previously held alone, the next edit evicts it (`CK8`).
        if let Some((over_rev, _)) = self.oversized_entry.take() {
            self.base_revision = over_rev;
            self.churn.evicted_entries += 1;
            self.prune_retired_pin_numbers();
        }

        // Evict oldest entries until both `entries.len() < max_revisions` and
        // `ring_len + entry_len <= max_facts`.
        while self.entries.len() >= self.max_revisions || self.ring_len + entry_len > self.max_facts
        {
            if !self.evict_oldest() {
                break;
            }
        }

        let start = (self.ring_head + self.ring_len) % self.max_facts;
        for (i, item) in self.scratch.delta.drain(..).enumerate() {
            let idx = (start + i) % self.max_facts;
            self.facts_ring[idx] = self.current.arcs.pack(item);
        }
        self.ring_len += entry_len;
        self.entries.push_back(EntryMeta {
            revision: rev,
            start,
            len: entry_len,
        });
    }

    fn evict_all_to_before(&mut self, new_rev: u64) {
        if let Some((over_rev, _)) = self.oversized_entry.take() {
            self.churn.evicted_entries += 1;
            let _ = over_rev;
        }
        while let Some(meta) = self.entries.pop_front() {
            self.release_entry(meta);
            self.churn.evicted_entries += 1;
        }
        self.ring_head = 0;
        self.ring_len = 0;
        self.base_revision = new_rev.saturating_sub(1);
        self.prune_retired_pin_numbers();
    }

    fn evict_oldest(&mut self) -> bool {
        let Some(meta) = self.entries.pop_front() else {
            return false;
        };
        self.release_entry(meta);
        self.ring_head = (self.ring_head + meta.len) % self.max_facts;
        self.ring_len -= meta.len;
        self.churn.evicted_entries += 1;

        self.base_revision = if let Some(next_oldest) = self.entries.front() {
            next_oldest.revision.saturating_sub(1)
        } else {
            meta.revision
        };
        self.prune_retired_pin_numbers();
        true
    }

    fn prune_retired_pin_numbers(&mut self) {
        while let Some(front) = self.current.retired_pin_numbers.front() {
            if front.rev <= self.base_revision {
                self.current.retired_pin_numbers.pop_front();
            } else {
                break;
            }
        }
    }

    fn entry_meta_at(&self, rev: u64) -> Option<EntryMeta> {
        let first_rev = self.entries.front()?.revision;
        if rev < first_rev {
            return None;
        }
        let idx = (rev - first_rev) as usize;
        let meta = self.entries.get(idx).copied()?;
        debug_assert_eq!(meta.revision, rev);
        Some(meta)
    }

    fn ring_slot(&self, meta: EntryMeta, offset: usize) -> &PackedFact {
        &self.facts_ring[(meta.start + offset) % self.max_facts]
    }

    /// Copies a contiguous or wrapped ring entry directly into `out`.
    fn copy_ring_entry(&self, meta: EntryMeta, out: &mut Vec<PackedFact>) {
        if meta.len == 0 {
            return;
        }
        let end = meta.start + meta.len;
        if end <= self.max_facts {
            out.extend_from_slice(&self.facts_ring[meta.start..end]);
        } else {
            out.extend_from_slice(&self.facts_ring[meta.start..self.max_facts]);
            out.extend_from_slice(&self.facts_ring[..end - self.max_facts]);
        }
    }

    /// Returns the consolidated signed fact diff over `(r0, r1]` if `base <= r0 <= r1 <= now`.
    pub fn consolidate_facts(&self, r0: u64, r1: u64) -> Option<Vec<SignedFact>> {
        if r1 > self.revision || r0 < self.base_revision || r0 > r1 {
            return None;
        }
        let mut out = Vec::new();
        let mut packed_buf = Vec::new();
        let mut packed_out = Vec::new();
        let mut heads = Vec::new();
        let mut heap = Vec::new();
        if let Some(oversized) = self.consolidate_packed_facts_into(
            r0,
            r1,
            &mut packed_out,
            &mut packed_buf,
            &mut heads,
            &mut heap,
        ) {
            out.extend(oversized.iter().cloned());
        } else {
            out.reserve(packed_out.len());
            for pf in &packed_out {
                out.push(self.current.arcs.unpack(pf));
            }
        }
        Some(out)
    }

    /// Consolidates consolidated [`PackedFact`]s over `(r0, r1]` into `packed_out` in canonical
    /// `Fact` order. Returns `Some(oversized)` when the interval contains a retained oversized
    /// entry outside the packed ring.
    fn consolidate_packed_facts_into<'a>(
        &'a self,
        r0: u64,
        r1: u64,
        packed_out: &mut Vec<PackedFact>,
        packed_buf: &mut Vec<PackedFact>,
        heads_buf: &mut Vec<MergeHead>,
        heap_buf: &mut Vec<usize>,
    ) -> Option<&'a [SignedFact]> {
        packed_out.clear();
        heads_buf.clear();
        heap_buf.clear();
        if r0 == r1 {
            return None;
        }
        if let Some((over_rev, ref facts)) = self.oversized_entry {
            if r0 < over_rev && over_rev <= r1 {
                return Some(facts.as_slice());
            }
            return None;
        }

        let k = (r1 - r0) as usize;
        if k == 1 {
            if let Some(meta) = self.entry_meta_at(r1) {
                self.copy_ring_entry(meta, packed_out);
            }
            return None;
        }

        let front = self.entries.front()?;
        let first_rev = front.revision;
        let start_rev = r0 + 1;
        let first_idx = start_rev.saturating_sub(first_rev) as usize;
        let end_idx = ((r1 + 1).saturating_sub(first_rev) as usize).min(self.entries.len());
        let first_idx = first_idx.min(end_idx);

        let mut total_facts = 0usize;
        for meta in self.entries.range(first_idx..end_idx) {
            total_facts += meta.len;
        }
        if total_facts == 0 {
            return None;
        }

        // For large revision spans with moderate fact counts (the common `since` workload), a
        // contiguous L1-friendly copy + `sort_unstable_by` + linear coalesce beats a k-way
        // pointer-chasing min-heap over scattered ring slots.
        if k > 8 && (total_facts <= 16_384 || total_facts <= k * 8) {
            packed_buf.clear();
            packed_buf.reserve(total_facts);
            for meta in self.entries.range(first_idx..end_idx) {
                self.copy_ring_entry(*meta, packed_buf);
            }
            packed_buf.sort_unstable_by(|a, b| self.current.arcs.cmp(a, b));
            let mut i = 0usize;
            while i < packed_buf.len() {
                let first = packed_buf[i];
                let mut net_sign = i32::from(first.sign);
                let mut j = i + 1;
                while j < packed_buf.len()
                    && self.current.arcs.cmp(&packed_buf[j], &first) == Ordering::Equal
                {
                    net_sign += i32::from(packed_buf[j].sign);
                    j += 1;
                }
                if net_sign != 0 {
                    debug_assert!(net_sign == 1 || net_sign == -1);
                    let mut merged = first;
                    merged.sign = net_sign as i8;
                    packed_out.push(merged);
                }
                i = j;
            }
            return None;
        }

        // O(F log k) k-way merge using a retained binary min-heap of stream indices.
        for &meta in self.entries.range(first_idx..end_idx) {
            if meta.len > 0 {
                let stream_idx = heads_buf.len();
                heads_buf.push(MergeHead { meta, offset: 0 });
                self.merge_heap_push(heap_buf, heads_buf, stream_idx);
            }
        }

        while let Some(first_stream) = self.merge_heap_pop(heap_buf, heads_buf) {
            let first =
                *self.ring_slot(heads_buf[first_stream].meta, heads_buf[first_stream].offset);
            let mut net_sign = i32::from(first.sign);

            let head = &mut heads_buf[first_stream];
            head.offset += 1;
            if head.offset < head.meta.len {
                self.merge_heap_push(heap_buf, heads_buf, first_stream);
            }

            while let Some(&peek_stream) = heap_buf.first() {
                let peek_head = heads_buf[peek_stream];
                let peek = self.ring_slot(peek_head.meta, peek_head.offset);
                if self.current.arcs.cmp(peek, &first) != Ordering::Equal {
                    break;
                }
                net_sign += i32::from(peek.sign);
                let same_stream = self
                    .merge_heap_pop(heap_buf, heads_buf)
                    .expect("peeked heap item");
                let h = &mut heads_buf[same_stream];
                h.offset += 1;
                if h.offset < h.meta.len {
                    self.merge_heap_push(heap_buf, heads_buf, same_stream);
                }
            }

            if net_sign != 0 {
                debug_assert!(net_sign == 1 || net_sign == -1);
                let mut merged = first;
                merged.sign = net_sign as i8;
                packed_out.push(merged);
            }
        }
        None
    }

    #[inline]
    fn cmp_merge_streams(&self, heads_buf: &[MergeHead], a: usize, b: usize) -> Ordering {
        let ha = heads_buf[a];
        let hb = heads_buf[b];
        let fa = self.ring_slot(ha.meta, ha.offset);
        let fb = self.ring_slot(hb.meta, hb.offset);
        self.current.arcs.cmp(fa, fb).then_with(|| a.cmp(&b))
    }

    fn merge_heap_push(&self, heap: &mut Vec<usize>, heads_buf: &[MergeHead], stream_idx: usize) {
        heap.push(stream_idx);
        let mut idx = heap.len() - 1;
        while idx > 0 {
            let parent = (idx - 1) / 2;
            if self.cmp_merge_streams(heads_buf, heap[idx], heap[parent]) == Ordering::Less {
                heap.swap(idx, parent);
                idx = parent;
            } else {
                break;
            }
        }
    }

    fn merge_heap_pop(&self, heap: &mut Vec<usize>, heads_buf: &[MergeHead]) -> Option<usize> {
        if heap.is_empty() {
            return None;
        }
        let top = heap.swap_remove(0);
        let len = heap.len();
        let mut idx = 0;
        loop {
            let left = idx * 2 + 1;
            if left >= len {
                break;
            }
            let right = left + 1;
            let smallest = if right < len
                && self.cmp_merge_streams(heads_buf, heap[right], heap[left]) == Ordering::Less
            {
                right
            } else {
                left
            };
            if self.cmp_merge_streams(heads_buf, heap[smallest], heap[idx]) == Ordering::Less {
                heap.swap(idx, smallest);
                idx = smallest;
            } else {
                break;
            }
        }
        Some(top)
    }

    /// Queries changes between `revision` and `self.revision()` (`CD6`, `CK8`).
    pub fn since(&self, revision: u64) -> Since {
        self.interval(revision, self.revision)
    }

    /// Queries changes between `revision` and `self.revision()` after verifying `(doc.lineage(),
    /// doc.revision())` matches (`CINV5`, `CD18`).
    pub fn since_checked(&self, doc: &Doc, revision: u64) -> Result<Since, Stale> {
        if self.lineage != doc.lineage() || self.revision != doc.revision() {
            return Err(Stale {
                circuit_lineage: self.lineage,
                circuit_revision: self.revision,
                doc_lineage: doc.lineage(),
                doc_revision: doc.revision(),
            });
        }
        Ok(self.since(revision))
    }

    /// Scratch-backed path for [`Journal::since`] (`CB4`), reusing `scratch`'s retained `Vec`
    /// storage.
    pub fn since_with<'s>(&self, revision: u64, scratch: &'s mut SinceScratch) -> SinceView<'s> {
        self.interval_with_mode(revision, self.revision, true, scratch)
    }

    /// Scratch-backed `since` path for views that inspect only [`JournalEvent`]s without unpacking
    /// consolidated `facts` (`CB4`).
    pub(crate) fn since_events_with<'s>(
        &self,
        revision: u64,
        scratch: &'s mut SinceScratch,
    ) -> SinceView<'s> {
        self.interval_with_mode(revision, self.revision, false, scratch)
    }

    /// Queries the consolidated diff and classified events over `(r0, r1]` (`CD6`, `CINV4`).
    pub fn interval(&self, r0: u64, r1: u64) -> Since {
        let mut scratch = SinceScratch::new();
        match self.interval_with(r0, r1, &mut scratch) {
            SinceView::Delta { from, to, .. } => Since::Delta {
                from,
                to,
                facts: scratch.facts,
                events: scratch.events,
            },
            SinceView::Truncated {
                requested,
                base,
                current,
            } => Since::Truncated {
                requested,
                base,
                current,
            },
            SinceView::UnknownRevision { requested, current } => {
                Since::UnknownRevision { requested, current }
            }
        }
    }

    /// Scratch-backed path for [`Journal::interval`] (`CD6`, `CINV4`), reusing `scratch`'s
    /// retained `Vec` storage.
    pub fn interval_with<'s>(
        &self,
        r0: u64,
        r1: u64,
        scratch: &'s mut SinceScratch,
    ) -> SinceView<'s> {
        self.interval_with_mode(r0, r1, true, scratch)
    }

    fn interval_with_mode<'s>(
        &self,
        r0: u64,
        r1: u64,
        emit_facts: bool,
        scratch: &'s mut SinceScratch,
    ) -> SinceView<'s> {
        if r1 > self.revision {
            return SinceView::UnknownRevision {
                requested: r1,
                current: self.revision,
            };
        }
        if r0 > self.revision {
            return SinceView::UnknownRevision {
                requested: r0,
                current: self.revision,
            };
        }
        if r0 < self.base_revision {
            return SinceView::Truncated {
                requested: r0,
                base: self.base_revision,
                current: self.revision,
            };
        }
        if r0 > r1 {
            return SinceView::UnknownRevision {
                requested: r0,
                current: self.revision,
            };
        }

        scratch.clear_for_query();
        if r0 == r1 {
            return SinceView::Delta {
                from: r0,
                to: r1,
                facts: &scratch.facts,
                events: &scratch.events,
            };
        }

        if let Some(oversized) = self.consolidate_packed_facts_into(
            r0,
            r1,
            &mut scratch.packed_facts,
            &mut scratch.packed_buf,
            &mut scratch.merge_heads,
            &mut scratch.heap_buf,
        ) {
            if emit_facts {
                scratch.facts.extend(oversized.iter().cloned());
            }
            if !oversized.is_empty() {
                self.reconstruct_and_classify_core(r0, r1, Some(oversized), scratch);
            }
        } else {
            if emit_facts {
                scratch.facts.reserve(scratch.packed_facts.len());
                for pf in &scratch.packed_facts {
                    scratch.facts.push(self.current.arcs.unpack(pf));
                }
            }
            if !scratch.packed_facts.is_empty() {
                self.reconstruct_and_classify_core(r0, r1, None, scratch);
            }
        }

        SinceView::Delta {
            from: r0,
            to: r1,
            facts: &scratch.facts,
            events: &scratch.events,
        }
    }

    fn reconstruct_and_classify_core(
        &self,
        _r0: u64,
        r1: u64,
        oversized: Option<&[SignedFact]>,
        scratch: &mut SinceScratch,
    ) {
        // 1. Collect touched keys, parts, and labels from consolidated diff `D`.
        if let Some(facts) = oversized {
            for sf in facts {
                match sf.fact.as_ref() {
                    FactRef::PinOnNet { part, key, .. } => {
                        scratch.touched_keys.push(key.to_circuit_key());
                        scratch.touched_parts.push(part);
                    }
                    FactRef::LabelOnNet { label, key } => {
                        scratch.touched_keys.push(key.to_circuit_key());
                        scratch.touched_labels.push(label);
                    }
                    FactRef::LabelText { label, .. } => {
                        scratch.touched_labels.push(label);
                    }
                    FactRef::NetName { key, .. } | FactRef::NetKind { key, .. } => {
                        scratch.touched_keys.push(key.to_circuit_key());
                    }
                    FactRef::PartField { part, .. }
                    | FactRef::PartParam { part, .. }
                    | FactRef::PartDef { part, .. } => {
                        scratch.touched_parts.push(part);
                    }
                    FactRef::Finding { .. } => {}
                }
            }
            scratch.touched_keys.sort_unstable();
            scratch.touched_keys.dedup();
        } else {
            for pf in &scratch.packed_facts {
                match self.current.arcs.packed_ref(pf) {
                    FactRef::PinOnNet { part, .. } => {
                        scratch.touched_pkeys.push(FactTables::pack_key_of(pf));
                        scratch.touched_parts.push(part);
                    }
                    FactRef::LabelOnNet { label, .. } => {
                        scratch.touched_pkeys.push(FactTables::pack_key_of(pf));
                        scratch.touched_labels.push(label);
                    }
                    FactRef::LabelText { label, .. } => {
                        scratch.touched_labels.push(label);
                    }
                    FactRef::NetName { .. } | FactRef::NetKind { .. } => {
                        scratch.touched_pkeys.push(FactTables::pack_key_of(pf));
                    }
                    FactRef::PartField { part, .. }
                    | FactRef::PartParam { part, .. }
                    | FactRef::PartDef { part, .. } => {
                        scratch.touched_parts.push(part);
                    }
                    FactRef::Finding { .. } => {}
                }
            }
            scratch
                .touched_pkeys
                .sort_unstable_by(|a, b| self.current.arcs.cmp_packed_key(a, b));
            scratch.touched_pkeys.dedup();
            for i in 0..scratch.touched_pkeys.len() {
                let key = self
                    .current
                    .arcs
                    .unpack_packed_key(scratch.touched_pkeys[i]);
                if scratch.touched_keys.last() != Some(&key) {
                    scratch.touched_keys.push(key);
                }
            }
        }
        scratch.touched_parts.sort_unstable_by_key(|p| p.0);
        scratch.touched_parts.dedup_by_key(|p| p.0);
        scratch.touched_labels.sort_unstable_by_key(|l| l.0);
        scratch.touched_labels.dedup_by_key(|l| l.0);

        // 2. Seed `r1_nets` from `current` (in sorted `touched_keys` order), then reverse
        // `(r1 + 1)..=now` if `r1 < now` (`CD6`).
        for ki in 0..scratch.touched_keys.len() {
            let slot_idx = scratch.alloc_net_slot();
            let key = scratch.touched_keys[ki].clone();
            if let Some(tracked_slot) = self.current.net_slot(&key) {
                let tn = &self.current.tracked_nets[tracked_slot];
                let rn = &mut scratch.net_pool[slot_idx];
                if tn.has_net_facts {
                    rn.name = Some(Arc::clone(&tn.name));
                    rn.kind = Some(tn.kind);
                }
                for &(part, pin) in &tn.pins {
                    rn.pins.push((part.0, pin));
                }
                for &label in &tn.labels {
                    rn.labels.push(label.0);
                }
                // `tn.pins` and `tn.labels` are already sorted in `CurrentFactState`.
            }
            scratch.r1_nets.push((key, slot_idx));
        }

        if r1 < self.revision {
            for rev in ((r1 + 1)..=self.revision).rev() {
                self.reverse_entry_nets_only(rev, &scratch.r1_nets, &mut scratch.net_pool);
            }
        }

        // 3. Build `r0_nets` by reversing `D` onto a pooled copy of `r1_nets`.
        for i in 0..scratch.r1_nets.len() {
            let r0_slot = scratch.alloc_net_slot();
            let (k, r1_slot) = (scratch.r1_nets[i].0.clone(), scratch.r1_nets[i].1);
            let (src_pool, dst_pool) = scratch.net_pool.split_at_mut(r0_slot);
            dst_pool[0].copy_from(&src_pool[r1_slot]);
            scratch.r0_nets.push((k, r0_slot));
        }
        if let Some(facts) = oversized {
            reverse_fact_slice_nets_only(facts, &scratch.r0_nets, &mut scratch.net_pool);
        } else {
            reverse_packed_slice_nets_only(
                &scratch.packed_facts,
                &self.current.arcs,
                &scratch.r0_nets,
                &mut scratch.net_pool,
            );
        }

        // Include any parts/labels appearing in the reconstructed endpoint nets (e.g. stationary
        // members on split/moved nets) so we have their display metadata at both endpoints.
        for &(_, slot) in scratch.r1_nets.iter().chain(scratch.r0_nets.iter()) {
            let rn = &scratch.net_pool[slot];
            for &(part, _) in &rn.pins {
                scratch.touched_parts.push(PartId(part));
            }
            for &label in &rn.labels {
                scratch.touched_labels.push(LabelId(label));
            }
        }
        scratch.touched_parts.sort_unstable_by_key(|p| p.0);
        scratch.touched_parts.dedup_by_key(|p| p.0);
        scratch.touched_labels.sort_unstable_by_key(|l| l.0);
        scratch.touched_labels.dedup_by_key(|l| l.0);

        // 4. Seed and reverse touched parts and labels at `r1` and `r0`.
        // When `r1 == self.revision` (`since` queries), `r1` parts and labels read directly from
        // `self.current` without pooling or cloning a second copy.
        let at_current = r1 == self.revision;
        if at_current {
            for pi in 0..scratch.touched_parts.len() {
                let part_id = scratch.touched_parts[pi];
                let slot_idx = scratch.alloc_part_slot();
                if let Some(tp) = self.current.parts.get(part_id.0 as usize)
                    && tp.live
                {
                    let rp = &mut scratch.part_pool[slot_idx];
                    seed_recon_part_from_tracked(rp, tp);
                }
                scratch.r0_parts.push((part_id.0, slot_idx));
            }
            for &label_id in &scratch.touched_labels {
                let mut rl = ReconLabel::default();
                if let Some(tl) = self.current.labels.get(label_id.0 as usize)
                    && tl.live
                {
                    rl.text = Some(Arc::clone(&tl.text));
                    rl.key = Some(tl.key.clone());
                }
                scratch.r0_labels.push((label_id.0, rl));
            }
        } else {
            for pi in 0..scratch.touched_parts.len() {
                let part_id = scratch.touched_parts[pi];
                let slot_idx = scratch.alloc_part_slot();
                if let Some(tp) = self.current.parts.get(part_id.0 as usize)
                    && tp.live
                {
                    let rp = &mut scratch.part_pool[slot_idx];
                    seed_recon_part_from_tracked(rp, tp);
                }
                scratch.r1_parts.push((part_id.0, slot_idx));
            }
            for &label_id in &scratch.touched_labels {
                let mut rl = ReconLabel::default();
                if let Some(tl) = self.current.labels.get(label_id.0 as usize)
                    && tl.live
                {
                    rl.text = Some(Arc::clone(&tl.text));
                    rl.key = Some(tl.key.clone());
                }
                scratch.r1_labels.push((label_id.0, rl));
            }

            for rev in ((r1 + 1)..=self.revision).rev() {
                self.reverse_entry_parts_and_labels(
                    rev,
                    &scratch.r1_parts,
                    &mut scratch.part_pool,
                    &mut scratch.r1_labels,
                );
            }

            for i in 0..scratch.r1_parts.len() {
                let r0_slot = scratch.alloc_part_slot();
                let (p, r1_slot) = scratch.r1_parts[i];
                let (src_pool, dst_pool) = scratch.part_pool.split_at_mut(r0_slot);
                dst_pool[0].copy_from(&src_pool[r1_slot]);
                scratch.r0_parts.push((p, r0_slot));
            }
            scratch.r0_labels.extend(scratch.r1_labels.iter().cloned());
        }

        if let Some(facts) = oversized {
            reverse_fact_slice_parts_and_labels(
                facts,
                &scratch.r0_parts,
                &mut scratch.part_pool,
                &mut scratch.r0_labels,
            );
        } else {
            reverse_packed_slice_parts_and_labels(
                &scratch.packed_facts,
                &self.current.arcs,
                &scratch.r0_parts,
                &mut scratch.part_pool,
                &mut scratch.r0_labels,
            );
        }

        // 5. Classify events in CD6 precedence order.
        let views = EndpointViews {
            r0_nets: &scratch.r0_nets,
            r1_nets: &scratch.r1_nets,
            net_pool: &scratch.net_pool,
            r0_parts: &scratch.r0_parts,
            r1_parts: &scratch.r1_parts,
            part_pool: &scratch.part_pool,
            r0_labels: &scratch.r0_labels,
            r1_labels: &scratch.r1_labels,
            current_parts: at_current.then_some(self.current.parts.as_slice()),
            current_labels: at_current.then_some(self.current.labels.as_slice()),
        };
        let diff = match oversized {
            Some(facts) => DiffSlice::Signed(facts),
            None => DiffSlice::Packed {
                facts: &scratch.packed_facts,
                arcs: &self.current.arcs,
            },
        };
        classify_events(
            diff,
            &scratch.touched_parts,
            &scratch.touched_labels,
            &views,
            |part, pin| self.resolve_pin_number(part, pin, r1),
            &mut scratch.classify_work,
            &mut scratch.events,
        );
    }

    fn resolve_pin_number(&self, part: PartId, pin: u32, at_rev: u64) -> Option<Arc<str>> {
        // Retired/overwritten snapshots can only exist for revisions strictly after `at_rev`.
        if at_rev < self.revision {
            for entry in &self.current.retired_pin_numbers {
                if entry.part == part && entry.rev > at_rev {
                    return entry.numbers.get(pin as usize).and_then(Clone::clone);
                }
            }
        }
        self.current
            .parts
            .get(part.0 as usize)
            .filter(|tp| tp.live)
            .and_then(|tp| tp.pin_numbers.get(pin as usize))
            .and_then(Clone::clone)
    }

    fn reverse_entry_nets_only(
        &self,
        rev: u64,
        nets: &[(CircuitKey, usize)],
        net_pool: &mut [ScratchReconNet],
    ) {
        if let Some((over_rev, ref facts)) = self.oversized_entry {
            if over_rev == rev {
                reverse_fact_slice_nets_only(facts, nets, net_pool);
            }
            return;
        }
        let Some(meta) = self.entry_meta_at(rev) else {
            return;
        };
        // Undo `+1` first, then `-1` so single-valued NetName/NetKind never collide.
        for sign_pass in [1i8, -1i8] {
            for off in 0..meta.len {
                let pf = self.ring_slot(meta, off);
                if pf.sign == sign_pass {
                    apply_net_fact_reverse_ref(
                        self.current.arcs.packed_ref(pf),
                        pf.sign,
                        nets,
                        net_pool,
                    );
                }
            }
        }
    }

    fn reverse_entry_parts_and_labels(
        &self,
        rev: u64,
        parts: &[(u32, usize)],
        part_pool: &mut [ScratchReconPart],
        labels: &mut [(u32, ReconLabel)],
    ) {
        if let Some((over_rev, ref facts)) = self.oversized_entry {
            if over_rev == rev {
                reverse_fact_slice_parts_and_labels(facts, parts, part_pool, labels);
            }
            return;
        }
        let Some(meta) = self.entry_meta_at(rev) else {
            return;
        };
        for sign_pass in [1i8, -1i8] {
            let mut part_cursor = 0usize;
            let mut label_cursor = 0usize;
            for off in 0..meta.len {
                let pf = self.ring_slot(meta, off);
                if pf.sign == sign_pass {
                    apply_part_label_fact_reverse_cursor(
                        self.current.arcs.packed_ref(pf),
                        pf.sign,
                        parts,
                        part_pool,
                        labels,
                        &mut part_cursor,
                        &mut label_cursor,
                    );
                }
            }
        }
    }
}

#[inline]
fn sorted_vec_insert<T: Ord>(v: &mut Vec<T>, item: T) {
    if let Err(pos) = v.binary_search(&item) {
        v.insert(pos, item);
    }
}

#[inline]
fn sorted_vec_remove<T: Ord>(v: &mut Vec<T>, item: &T) {
    if let Ok(pos) = v.binary_search(item) {
        v.remove(pos);
    }
}

#[inline]
fn sorted_kv_insert(v: &mut Vec<(Arc<str>, Arc<str>)>, key: Arc<str>, val: Arc<str>) {
    match v.binary_search_by(|(k, _)| k.as_bytes().cmp(key.as_bytes())) {
        Ok(pos) => v[pos].1 = val,
        Err(pos) => v.insert(pos, (key, val)),
    }
}

#[inline]
fn sorted_kv_get<'a>(v: &'a [(Arc<str>, Arc<str>)], key: &str) -> Option<&'a Arc<str>> {
    v.binary_search_by(|(k, _)| k.as_bytes().cmp(key.as_bytes()))
        .ok()
        .map(|pos| &v[pos].1)
}

#[inline]
fn sorted_kv_remove_if_eq(v: &mut Vec<(Arc<str>, Arc<str>)>, key: &str, expected: &str) {
    if let Ok(pos) = v.binary_search_by(|(k, _)| k.as_bytes().cmp(key.as_bytes()))
        && v[pos].1.as_ref() == expected
    {
        v.remove(pos);
    }
}

#[inline]
fn seed_recon_part_from_tracked(rp: &mut ScratchReconPart, tp: &TrackedPart) {
    rp.designator = Some(Arc::clone(&tp.designator));
    rp.value = Some(Arc::clone(&tp.value));
    rp.def = Some((Arc::clone(&tp.def_source_id), tp.def_content_hash));
    for (name, raw) in &tp.params {
        sorted_kv_insert(&mut rp.params, Arc::clone(name), Arc::clone(raw));
    }
}

#[inline]
fn lookup_net_slot(nets: &[(CircuitKey, usize)], key: &CircuitKey) -> Option<usize> {
    nets.binary_search_by(|(k, _)| k.cmp(key))
        .ok()
        .map(|idx| nets[idx].1)
}

#[inline]
fn lookup_net_slot_ref(nets: &[(CircuitKey, usize)], key: FactKeyRef<'_>) -> Option<usize> {
    nets.binary_search_by(|(k, _)| key.cmp_circuit_key(k).reverse())
        .ok()
        .map(|idx| nets[idx].1)
}

#[inline]
fn lookup_part_slot(parts: &[(u32, usize)], id: u32) -> Option<usize> {
    parts
        .binary_search_by_key(&id, |&(k, _)| k)
        .ok()
        .map(|idx| parts[idx].1)
}

#[inline]
fn lookup_label(labels: &[(u32, ReconLabel)], id: u32) -> Option<&ReconLabel> {
    labels
        .binary_search_by_key(&id, |&(k, _)| k)
        .ok()
        .map(|idx| &labels[idx].1)
}

fn reverse_fact_slice_nets_only(
    facts: &[SignedFact],
    nets: &[(CircuitKey, usize)],
    net_pool: &mut [ScratchReconNet],
) {
    for sign_pass in [1i8, -1i8] {
        for sf in facts {
            if sf.sign == sign_pass {
                apply_net_fact_reverse_ref(sf.fact.as_ref(), sf.sign, nets, net_pool);
            }
        }
    }
}

fn reverse_packed_slice_nets_only(
    facts: &[PackedFact],
    arcs: &FactTables,
    nets: &[(CircuitKey, usize)],
    net_pool: &mut [ScratchReconNet],
) {
    for sign_pass in [1i8, -1i8] {
        for pf in facts {
            if pf.sign == sign_pass {
                apply_net_fact_reverse_ref(arcs.packed_ref(pf), pf.sign, nets, net_pool);
            }
        }
    }
}

fn reverse_fact_slice_parts_and_labels(
    facts: &[SignedFact],
    parts: &[(u32, usize)],
    part_pool: &mut [ScratchReconPart],
    labels: &mut [(u32, ReconLabel)],
) {
    for sign_pass in [1i8, -1i8] {
        let mut part_cursor = 0usize;
        let mut label_cursor = 0usize;
        for sf in facts {
            if sf.sign == sign_pass {
                apply_part_label_fact_reverse_cursor(
                    sf.fact.as_ref(),
                    sf.sign,
                    parts,
                    part_pool,
                    labels,
                    &mut part_cursor,
                    &mut label_cursor,
                );
            }
        }
    }
}

fn reverse_packed_slice_parts_and_labels(
    facts: &[PackedFact],
    arcs: &FactTables,
    parts: &[(u32, usize)],
    part_pool: &mut [ScratchReconPart],
    labels: &mut [(u32, ReconLabel)],
) {
    for sign_pass in [1i8, -1i8] {
        let mut part_cursor = 0usize;
        let mut label_cursor = 0usize;
        for pf in facts {
            if pf.sign == sign_pass {
                apply_part_label_fact_reverse_cursor(
                    arcs.packed_ref(pf),
                    pf.sign,
                    parts,
                    part_pool,
                    labels,
                    &mut part_cursor,
                    &mut label_cursor,
                );
            }
        }
    }
}

fn apply_net_fact_reverse_ref(
    fact: FactRef<'_>,
    sign: i8,
    nets: &[(CircuitKey, usize)],
    net_pool: &mut [ScratchReconNet],
) {
    match fact {
        FactRef::PinOnNet { part, pin, key } => {
            if let Some(slot) = lookup_net_slot_ref(nets, key) {
                let rn = &mut net_pool[slot];
                if sign > 0 {
                    sorted_vec_remove(&mut rn.pins, &(part.0, pin));
                } else {
                    sorted_vec_insert(&mut rn.pins, (part.0, pin));
                }
            }
        }
        FactRef::LabelOnNet { label, key } => {
            if let Some(slot) = lookup_net_slot_ref(nets, key) {
                let rn = &mut net_pool[slot];
                if sign > 0 {
                    sorted_vec_remove(&mut rn.labels, &label.0);
                } else {
                    sorted_vec_insert(&mut rn.labels, label.0);
                }
            }
        }
        FactRef::NetName { key, name } => {
            if let Some(slot) = lookup_net_slot_ref(nets, key) {
                let rn = &mut net_pool[slot];
                if sign > 0 {
                    if rn.name.as_ref() == Some(name) {
                        rn.name = None;
                    }
                } else {
                    rn.name = Some(Arc::clone(name));
                }
            }
        }
        FactRef::NetKind { key, kind } => {
            if let Some(slot) = lookup_net_slot_ref(nets, key) {
                let rn = &mut net_pool[slot];
                if sign > 0 {
                    if rn.kind == Some(kind) {
                        rn.kind = None;
                    }
                } else {
                    rn.kind = Some(kind);
                }
            }
        }
        _ => {}
    }
}

#[inline]
fn find_part_slot_cursor(parts: &[(u32, usize)], id: u32, cursor: &mut usize) -> Option<usize> {
    if *cursor > 0 && (*cursor >= parts.len() || id < parts[*cursor].0) {
        *cursor = parts.partition_point(|&(k, _)| k < id);
    }
    while *cursor < parts.len() && parts[*cursor].0 < id {
        *cursor += 1;
    }
    if *cursor < parts.len() && parts[*cursor].0 == id {
        Some(parts[*cursor].1)
    } else {
        None
    }
}

#[inline]
fn find_label_mut_cursor<'a>(
    labels: &'a mut [(u32, ReconLabel)],
    id: u32,
    cursor: &mut usize,
) -> Option<&'a mut ReconLabel> {
    if *cursor > 0 && (*cursor >= labels.len() || id < labels[*cursor].0) {
        *cursor = labels.partition_point(|&(k, _)| k < id);
    }
    while *cursor < labels.len() && labels[*cursor].0 < id {
        *cursor += 1;
    }
    if *cursor < labels.len() && labels[*cursor].0 == id {
        Some(&mut labels[*cursor].1)
    } else {
        None
    }
}

fn apply_part_label_fact_reverse_cursor(
    fact: FactRef<'_>,
    sign: i8,
    parts: &[(u32, usize)],
    part_pool: &mut [ScratchReconPart],
    labels: &mut [(u32, ReconLabel)],
    part_cursor: &mut usize,
    label_cursor: &mut usize,
) {
    match fact {
        FactRef::PartField { part, field, value } => {
            if let Some(slot) = find_part_slot_cursor(parts, part.0, part_cursor) {
                let rp = &mut part_pool[slot];
                let slot_ref = match field {
                    PartFieldKind::Designator => &mut rp.designator,
                    PartFieldKind::Value => &mut rp.value,
                };
                if sign > 0 {
                    if slot_ref.as_ref() == Some(value) {
                        *slot_ref = None;
                    }
                } else {
                    *slot_ref = Some(Arc::clone(value));
                }
            }
        }
        FactRef::PartParam { part, name, raw } => {
            if let Some(slot) = find_part_slot_cursor(parts, part.0, part_cursor) {
                let rp = &mut part_pool[slot];
                if sign > 0 {
                    sorted_kv_remove_if_eq(&mut rp.params, name, raw);
                } else {
                    sorted_kv_insert(&mut rp.params, Arc::clone(name), Arc::clone(raw));
                }
            }
        }
        FactRef::PartDef {
            part,
            source_id,
            content_hash,
        } => {
            if let Some(slot) = find_part_slot_cursor(parts, part.0, part_cursor) {
                let rp = &mut part_pool[slot];
                if sign > 0 {
                    if rp
                        .def
                        .as_ref()
                        .is_some_and(|(s, h)| s == source_id && *h == content_hash)
                    {
                        rp.def = None;
                    }
                } else {
                    rp.def = Some((Arc::clone(source_id), content_hash));
                }
            }
        }
        FactRef::LabelText { label, text } => {
            if let Some(rl) = find_label_mut_cursor(labels, label.0, label_cursor) {
                if sign > 0 {
                    if rl.text.as_ref() == Some(text) {
                        rl.text = None;
                    }
                } else {
                    rl.text = Some(Arc::clone(text));
                }
            }
        }
        FactRef::LabelOnNet { label, key } => {
            if let Some(rl) = find_label_mut_cursor(labels, label.0, label_cursor) {
                if sign > 0 {
                    if rl.key.as_ref().is_some_and(|k| key.eq_circuit_key(k)) {
                        rl.key = None;
                    }
                } else {
                    rl.key = Some(key.to_circuit_key());
                }
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy)]
enum PartViewRef<'a> {
    Tracked(&'a TrackedPart),
    Recon(&'a ScratchReconPart),
}

impl<'a> PartViewRef<'a> {
    #[inline]
    fn designator(&self) -> Option<&'a Arc<str>> {
        match self {
            Self::Tracked(tp) => Some(&tp.designator),
            Self::Recon(rp) => rp.designator.as_ref(),
        }
    }

    #[inline]
    fn value(&self) -> Option<&'a Arc<str>> {
        match self {
            Self::Tracked(tp) => Some(&tp.value),
            Self::Recon(rp) => rp.value.as_ref(),
        }
    }

    #[inline]
    fn params(&self) -> &'a [(Arc<str>, Arc<str>)] {
        match self {
            Self::Tracked(tp) => &tp.params,
            Self::Recon(rp) => &rp.params,
        }
    }

    #[inline]
    fn def(&self) -> Option<(&'a Arc<str>, Option<[u8; 32]>)> {
        match self {
            Self::Tracked(tp) => Some((&tp.def_source_id, tp.def_content_hash)),
            Self::Recon(rp) => rp.def.as_ref().map(|(s, h)| (s, *h)),
        }
    }
}

#[derive(Clone, Copy)]
enum LabelViewRef<'a> {
    Tracked(&'a TrackedLabel),
    Recon(&'a ReconLabel),
}

impl<'a> LabelViewRef<'a> {
    #[inline]
    fn text(&self) -> Option<&'a Arc<str>> {
        match self {
            Self::Tracked(tl) => Some(&tl.text),
            Self::Recon(rl) => rl.text.as_ref(),
        }
    }

    #[inline]
    fn key(&self) -> Option<&'a CircuitKey> {
        match self {
            Self::Tracked(tl) => Some(&tl.key),
            Self::Recon(rl) => rl.key.as_ref(),
        }
    }
}

struct EndpointViews<'a> {
    r0_nets: &'a [(CircuitKey, usize)],
    r1_nets: &'a [(CircuitKey, usize)],
    net_pool: &'a [ScratchReconNet],
    r0_parts: &'a [(u32, usize)],
    r1_parts: &'a [(u32, usize)],
    part_pool: &'a [ScratchReconPart],
    r0_labels: &'a [(u32, ReconLabel)],
    r1_labels: &'a [(u32, ReconLabel)],
    current_parts: Option<&'a [TrackedPart]>,
    current_labels: Option<&'a [TrackedLabel]>,
}

impl<'a> EndpointViews<'a> {
    #[inline]
    fn r0_net(&self, key: &CircuitKey) -> Option<&'a ScratchReconNet> {
        lookup_net_slot(self.r0_nets, key).map(|s| &self.net_pool[s])
    }

    #[inline]
    fn r1_net(&self, key: &CircuitKey) -> Option<&'a ScratchReconNet> {
        lookup_net_slot(self.r1_nets, key).map(|s| &self.net_pool[s])
    }

    #[inline]
    fn r0_part(&self, id: u32) -> Option<&'a ScratchReconPart> {
        lookup_part_slot(self.r0_parts, id).map(|s| &self.part_pool[s])
    }

    #[inline]
    fn r1_part_des(&self, id: u32) -> Option<&'a Arc<str>> {
        if let Some(cur) = self.current_parts {
            cur.get(id as usize)
                .filter(|tp| tp.live)
                .map(|tp| &tp.designator)
        } else {
            lookup_part_slot(self.r1_parts, id).and_then(|s| self.part_pool[s].designator.as_ref())
        }
    }

    #[inline]
    fn r1_label_text(&self, id: u32) -> Option<&'a Arc<str>> {
        if let Some(cur) = self.current_labels {
            cur.get(id as usize).filter(|tl| tl.live).map(|tl| &tl.text)
        } else {
            lookup_label(self.r1_labels, id).and_then(|rl| rl.text.as_ref())
        }
    }

    #[inline]
    fn r0_part_at(&self, touched_idx: usize) -> Option<&'a ScratchReconPart> {
        let rp = &self.part_pool[self.r0_parts[touched_idx].1];
        rp.is_present().then_some(rp)
    }

    #[inline]
    fn r1_part_at(&self, touched_idx: usize, part_id: PartId) -> Option<PartViewRef<'a>> {
        if let Some(cur) = self.current_parts {
            cur.get(part_id.0 as usize)
                .filter(|tp| tp.live)
                .map(PartViewRef::Tracked)
        } else {
            let rp = &self.part_pool[self.r1_parts[touched_idx].1];
            rp.is_present().then_some(PartViewRef::Recon(rp))
        }
    }

    #[inline]
    fn r0_label_at(&self, touched_idx: usize) -> Option<&'a ReconLabel> {
        let rl = &self.r0_labels[touched_idx].1;
        rl.text.is_some().then_some(rl)
    }

    #[inline]
    fn r1_label_at(&self, touched_idx: usize, label_id: LabelId) -> Option<LabelViewRef<'a>> {
        if let Some(cur) = self.current_labels {
            cur.get(label_id.0 as usize)
                .filter(|tl| tl.live)
                .map(LabelViewRef::Tracked)
        } else {
            let rl = &self.r1_labels[touched_idx].1;
            rl.text.is_some().then_some(LabelViewRef::Recon(rl))
        }
    }
}

enum DiffSlice<'a> {
    Packed {
        facts: &'a [PackedFact],
        arcs: &'a FactTables,
    },
    Signed(&'a [SignedFact]),
}

type MemberKeyTuple = (u8, u32, u32);

fn classify_events(
    diff: DiffSlice<'_>,
    touched_parts: &[PartId],
    touched_labels: &[LabelId],
    views: &EndpointViews<'_>,
    pin_number_at_r1: impl Fn(PartId, u32) -> Option<Arc<str>>,
    work: &mut ClassifyWork,
    events_out: &mut Vec<JournalEvent>,
) {
    // Build sorted member -> key maps for surviving and moved members at r0 and r1.
    for (k, slot) in views.r0_nets {
        let rn = &views.net_pool[*slot];
        for &(part, pin) in &rn.pins {
            work.member_r0_key.push(((0, part, pin), k.clone()));
        }
        for &label in &rn.labels {
            work.member_r0_key.push(((1, label, 0), k.clone()));
        }
    }
    work.member_r0_key.sort_unstable_by_key(|&(mk, _)| mk);
    work.used_r0.resize(work.member_r0_key.len(), false);

    for (k, slot) in views.r1_nets {
        let rn = &views.net_pool[*slot];
        for &(part, pin) in &rn.pins {
            work.member_r1_key.push(((0, part, pin), k.clone()));
        }
        for &label in &rn.labels {
            work.member_r1_key.push(((1, label, 0), k.clone()));
        }
    }
    work.member_r1_key.sort_unstable_by_key(|&(mk, _)| mk);
    work.used_r1.resize(work.member_r1_key.len(), false);

    // 1. Split (`CD6` rule 1): one before-key whose members now lie in >= 2 after-keys, each
    // holding >= 2 of them or the original key (stationary membership on original key).
    for (k_before, slot0) in views.r0_nets {
        let rn0 = &views.net_pool[*slot0];
        if rn0.is_empty_membership() {
            continue;
        }
        work.group_pairs.clear();
        for &(part, pin) in &rn0.pins {
            let mk = (0, part, pin);
            if let Some(k_after) = work.get_r1_key(mk) {
                work.group_pairs.push((k_after.clone(), mk));
            }
        }
        for &label in &rn0.labels {
            let mk = (1, label, 0);
            if let Some(k_after) = work.get_r1_key(mk) {
                work.group_pairs.push((k_after.clone(), mk));
            }
        }
        work.group_pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0));

        work.qualifying.clear();
        let mut run_start = 0usize;
        while run_start < work.group_pairs.len() {
            let k_after = &work.group_pairs[run_start].0;
            let mut run_end = run_start + 1;
            while run_end < work.group_pairs.len() && &work.group_pairs[run_end].0 == k_after {
                run_end += 1;
            }
            let len = run_end - run_start;
            let qualifies = len >= 2 || (k_after == k_before && len > 0);
            if qualifies && let Some(ep) = views.r1_net(k_after).and_then(|rn| rn.endpoint(k_after))
            {
                work.qualifying.push((ep, run_start, run_end));
            }
            run_start = run_end;
        }

        if work.qualifying.len() >= 2 {
            let Some(from_ep) = rn0.endpoint(k_before) else {
                continue;
            };
            work.qualifying.sort_by(|a, b| a.0.cmp(&b.0));
            let q_len = work.qualifying.len();
            let mut to_eps = work.take_endpoint_vec(q_len);
            for qi in 0..q_len {
                let (ep, rs, re) = work.qualifying[qi].clone();
                for gi in rs..re {
                    let mk = work.group_pairs[gi].1;
                    work.mark_used(mk);
                }
                to_eps.push(ep);
            }
            work.split_events.push(JournalEvent::Split {
                from: from_ep,
                to: to_eps,
            });
        }
    }
    work.split_events.sort_by(|a, b| {
        let (JournalEvent::Split { from: fa, .. }, JournalEvent::Split { from: fb, .. }) = (a, b)
        else {
            unreachable!()
        };
        fa.cmp(fb)
    });
    events_out.append(&mut work.split_events);

    // 2. Merge (`CD6` rule 2): two or more before-keys, each contributing >= 2 unused members, now
    // share one after-key.
    for (k_after, slot1) in views.r1_nets {
        let rn1 = &views.net_pool[*slot1];
        if rn1.is_empty_membership() {
            continue;
        }
        work.group_pairs.clear();
        for &(part, pin) in &rn1.pins {
            let mk = (0, part, pin);
            if !work.is_used_any(mk)
                && let Some(k_before) = work.get_r0_key(mk)
            {
                work.group_pairs.push((k_before.clone(), mk));
            }
        }
        for &label in &rn1.labels {
            let mk = (1, label, 0);
            if !work.is_used_any(mk)
                && let Some(k_before) = work.get_r0_key(mk)
            {
                work.group_pairs.push((k_before.clone(), mk));
            }
        }
        work.group_pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0));

        work.qualifying.clear();
        let mut run_start = 0usize;
        while run_start < work.group_pairs.len() {
            let k_before = &work.group_pairs[run_start].0;
            let mut run_end = run_start + 1;
            while run_end < work.group_pairs.len() && &work.group_pairs[run_end].0 == k_before {
                run_end += 1;
            }
            if (run_end - run_start) >= 2
                && let Some(ep) = views.r0_net(k_before).and_then(|rn| rn.endpoint(k_before))
            {
                work.qualifying.push((ep, run_start, run_end));
            }
            run_start = run_end;
        }

        if work.qualifying.len() >= 2 {
            let Some(to_ep) = rn1.endpoint(k_after) else {
                continue;
            };
            work.qualifying.sort_by(|a, b| a.0.cmp(&b.0));
            let q_len = work.qualifying.len();
            let mut from_eps = work.take_endpoint_vec(q_len);
            for qi in 0..q_len {
                let (ep, rs, re) = work.qualifying[qi].clone();
                for gi in rs..re {
                    let mk = work.group_pairs[gi].1;
                    work.mark_used(mk);
                }
                from_eps.push(ep);
            }
            work.merge_events.push(JournalEvent::Merge {
                from: from_eps,
                to: to_ep,
            });
        }
    }
    work.merge_events.sort_by(|a, b| {
        let (JournalEvent::Merge { to: ta, .. }, JournalEvent::Merge { to: tb, .. }) = (a, b)
        else {
            unreachable!()
        };
        ta.cmp(tb)
    });
    events_out.append(&mut work.merge_events);

    // 3. Rename (`CD6` rule 3): a net whose members are unchanged (non-empty) while its key or
    // display name changed (`CTC-key-04`, `CTC-key-05`).
    for (k_before, slot0) in views.r0_nets {
        let rn0 = &views.net_pool[*slot0];
        if rn0.is_empty_membership() {
            continue;
        }
        // Skip if any member of `rn0` was already consumed by split/merge.
        let any_used = rn0
            .pins
            .iter()
            .any(|&(part, pin)| work.is_used_any((0, part, pin)))
            || rn0
                .labels
                .iter()
                .any(|&label| work.is_used_any((1, label, 0)));
        if any_used {
            continue;
        }

        let first_mk = if let Some(&(part, pin)) = rn0.pins.first() {
            (0, part, pin)
        } else if let Some(&label) = rn0.labels.first() {
            (1, label, 0)
        } else {
            continue;
        };
        let Some(k_after) = work.get_r1_key(first_mk).cloned() else {
            continue;
        };
        let Some(rn1) = views.r1_net(&k_after) else {
            continue;
        };
        if !rn0.has_same_members(rn1) {
            continue;
        }
        // If the key itself changed, require `k_before` to have vanished and `k_after` to be new
        // so label-swaps across two surviving keys classify as individual moves.
        if k_before != &k_after {
            let k_before_now_empty = views
                .r1_net(k_before)
                .is_none_or(ScratchReconNet::is_empty_membership);
            let k_after_was_empty = views
                .r0_net(&k_after)
                .is_none_or(ScratchReconNet::is_empty_membership);
            if !(k_before_now_empty && k_after_was_empty) {
                continue;
            }
        }
        let Some(from_ep) = rn0.endpoint(k_before) else {
            continue;
        };
        let Some(to_ep) = rn1.endpoint(&k_after) else {
            continue;
        };
        if from_ep != to_ep {
            for &(part, pin) in &rn0.pins {
                work.mark_used((0, part, pin));
            }
            for &label in &rn0.labels {
                work.mark_used((1, label, 0));
            }
            work.rename_events.push(JournalEvent::Rename {
                from: from_ep,
                to: to_ep,
            });
        }
    }
    work.rename_events.sort_by(|a, b| {
        let (JournalEvent::Rename { from: fa, to: ta }, JournalEvent::Rename { from: fb, to: tb }) =
            (a, b)
        else {
            unreachable!()
        };
        fa.cmp(fb).then_with(|| ta.cmp(tb))
    });
    events_out.append(&mut work.rename_events);

    // 4. Move (`CD6` rule 4): any remaining member whose key changed, one event per member.
    for idx in 0..work.member_r0_key.len() {
        if work.used_r0[idx] {
            continue;
        }
        let (mk, ref k_before) = work.member_r0_key[idx];
        let Some(k_after) = work.get_r1_key(mk) else {
            continue;
        };
        if k_before == k_after {
            continue;
        }
        let Some(from_ep) = views.r0_net(k_before).and_then(|rn| rn.endpoint(k_before)) else {
            continue;
        };
        let Some(to_ep) = views.r1_net(k_after).and_then(|rn| rn.endpoint(k_after)) else {
            continue;
        };
        let display = match member_from_sort_key(mk) {
            NetMember::Pin { part, pin } => {
                let des = views
                    .r1_part_des(part.0)
                    .or_else(|| views.r0_part(part.0).and_then(|rp| rp.designator.as_ref()))
                    .cloned()
                    .unwrap_or_else(|| Arc::clone(&work.empty_arc));
                let pin_number = pin_number_at_r1(part, pin);
                MemberDisplay::Pin {
                    part,
                    pin,
                    designator: des,
                    pin_number,
                }
            }
            NetMember::Label(id) => {
                let text = views
                    .r1_label_text(id.0)
                    .or_else(|| lookup_label(views.r0_labels, id.0).and_then(|rl| rl.text.as_ref()))
                    .cloned()
                    .unwrap_or_else(|| Arc::clone(&work.empty_arc));
                MemberDisplay::Label { id, text }
            }
            NetMember::Wire(_) => unreachable!("wires are not journaled"),
        };
        work.move_events.push((display, from_ep, to_ep));
    }
    let _ = member_sort_key;
    work.move_events.sort_by(|a, b| a.0.cmp(&b.0));
    for (member, from, to) in work.move_events.drain(..) {
        events_out.push(JournalEvent::Move { member, from, to });
    }

    // 5. Field and lifecycle events (`CD6` rule 5): `value`, `param`, `def`, `designator`,
    // `label`, `add`, `remove`, `finding`.
    for (pi, &part_id) in touched_parts.iter().enumerate() {
        let p0 = views.r0_part_at(pi);
        let p1 = views.r1_part_at(pi, part_id);
        match (p0, p1) {
            (None, Some(rp1)) => {
                work.add_part_events.push(JournalEvent::AddPart {
                    part: part_id,
                    designator: rp1
                        .designator()
                        .cloned()
                        .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                    value: rp1
                        .value()
                        .cloned()
                        .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                });
            }
            (Some(rp0), None) => {
                work.remove_part_events.push(JournalEvent::RemovePart {
                    part: part_id,
                    designator: rp0
                        .designator
                        .clone()
                        .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                    value: rp0
                        .value
                        .clone()
                        .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                });
            }
            (Some(rp0), Some(rp1)) => {
                let val1 = rp1.value();
                if rp0.value.as_ref() != val1 {
                    work.value_events.push(JournalEvent::Value {
                        part: part_id,
                        designator: rp1
                            .designator()
                            .cloned()
                            .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                        from: rp0
                            .value
                            .clone()
                            .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                        to: val1.cloned().unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                    });
                }
                let params1 = rp1.params();
                if rp0.params.as_slice() != params1 {
                    let des1 = rp1
                        .designator()
                        .cloned()
                        .unwrap_or_else(|| Arc::clone(&work.empty_arc));
                    work.param_diff_names.clear();
                    for (name, _) in rp0.params.iter().chain(params1.iter()) {
                        work.param_diff_names.push(Arc::clone(name));
                    }
                    work.param_diff_names
                        .sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                    work.param_diff_names.dedup();
                    for ni in 0..work.param_diff_names.len() {
                        let name = &work.param_diff_names[ni];
                        let v0 = sorted_kv_get(&rp0.params, name);
                        let v1 = sorted_kv_get(params1, name);
                        if v0 != v1 {
                            work.param_events.push(JournalEvent::Param {
                                part: part_id,
                                designator: Arc::clone(&des1),
                                name: Arc::clone(name),
                                from: v0.cloned(),
                                to: v1.cloned(),
                            });
                        }
                    }
                }
                let def0 = rp0.def.as_ref().map(|(s, h)| (s, *h));
                let def1 = rp1.def();
                if def0 != def1
                    && let (Some((s0, h0)), Some((s1, h1))) = (def0, def1)
                {
                    work.def_events.push(JournalEvent::Def {
                        part: part_id,
                        designator: rp1
                            .designator()
                            .cloned()
                            .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                        from_source_id: Arc::clone(s0),
                        from_hash: h0,
                        to_source_id: Arc::clone(s1),
                        to_hash: h1,
                    });
                }
                let des0_ref = rp0.designator.as_ref();
                let des1_ref = rp1.designator();
                if des0_ref != des1_ref {
                    work.designator_events.push(JournalEvent::Designator {
                        part: part_id,
                        from: des0_ref
                            .cloned()
                            .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                        to: des1_ref
                            .cloned()
                            .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                    });
                }
            }
            (None, None) => {}
        }
    }

    for (li, &label_id) in touched_labels.iter().enumerate() {
        let l0 = views.r0_label_at(li);
        let l1 = views.r1_label_at(li, label_id);
        match (l0, l1) {
            (None, Some(rl1)) => {
                let net = rl1
                    .key()
                    .and_then(|k| views.r1_net(k).and_then(|rn| rn.endpoint(k)));
                work.add_label_events.push(JournalEvent::AddLabel {
                    label: label_id,
                    text: rl1
                        .text()
                        .cloned()
                        .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                    net,
                });
            }
            (Some(rl0), None) => {
                let net = rl0
                    .key
                    .as_ref()
                    .and_then(|k| views.r0_net(k).and_then(|rn| rn.endpoint(k)));
                work.remove_label_events.push(JournalEvent::RemoveLabel {
                    label: label_id,
                    text: rl0
                        .text
                        .clone()
                        .unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                    net,
                });
            }
            (Some(rl0), Some(rl1)) => {
                let t0 = rl0.text.as_ref();
                let t1 = rl1.text();
                if t0 != t1 {
                    work.label_events.push(JournalEvent::Label {
                        label: label_id,
                        from: t0.cloned().unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                        to: t1.cloned().unwrap_or_else(|| Arc::clone(&work.empty_arc)),
                    });
                }
            }
            (None, None) => {}
        }
    }

    match diff {
        DiffSlice::Packed { facts, arcs } => {
            for pf in facts {
                if let FactRef::Finding { id, handles } = arcs.packed_ref(pf) {
                    let mut pooled = work.take_handles_vec(handles.len());
                    pooled.extend(handles.iter().cloned());
                    work.finding_events.push(JournalEvent::Finding {
                        added: pf.sign > 0,
                        id: Arc::clone(id),
                        handles: pooled,
                    });
                }
            }
        }
        DiffSlice::Signed(facts) => {
            for sf in facts {
                if let FactRef::Finding { id, handles } = sf.fact.as_ref() {
                    let mut pooled = work.take_handles_vec(handles.len());
                    pooled.extend(handles.iter().cloned());
                    work.finding_events.push(JournalEvent::Finding {
                        added: sf.sign > 0,
                        id: Arc::clone(id),
                        handles: pooled,
                    });
                }
            }
        }
    }

    events_out.append(&mut work.value_events);
    events_out.append(&mut work.param_events);
    events_out.append(&mut work.def_events);
    events_out.append(&mut work.designator_events);
    events_out.append(&mut work.label_events);
    events_out.append(&mut work.add_part_events);
    events_out.append(&mut work.add_label_events);
    events_out.append(&mut work.remove_part_events);
    events_out.append(&mut work.remove_label_events);
    events_out.append(&mut work.finding_events);
}

#[derive(Debug, Clone, Copy)]
struct MergeHead {
    meta: EntryMeta,
    offset: usize,
}

#[inline]
fn doc_part_def_info(doc: &Doc, part_id: PartId) -> (Arc<str>, Option<[u8; 32]>) {
    if let Some(def_id) = doc.part_def_id(part_id)
        && let Some(def) = doc.part_def(def_id)
    {
        (Arc::clone(&def.source_id), def.content_hash)
    } else {
        (Arc::from(""), None)
    }
}

#[inline]
fn doc_part_def_info_interned(
    doc: &Doc,
    part_id: PartId,
    arcs: &mut FactTables,
    empty_arc: &Arc<str>,
) -> (Arc<str>, Option<[u8; 32]>) {
    if let Some(def_id) = doc.part_def_id(part_id)
        && let Some(def) = doc.part_def(def_id)
    {
        (arcs.intern(&def.source_id), def.content_hash)
    } else {
        (Arc::clone(empty_arc), None)
    }
}

fn diff_sorted_params(
    part: PartId,
    old: &[(Arc<str>, Arc<str>)],
    new: &[(Arc<str>, Arc<str>)],
    out: &mut Vec<SignedFact>,
) {
    let mut i = 0usize;
    let mut j = 0usize;
    while i < old.len() && j < new.len() {
        match old[i].0.as_bytes().cmp(new[j].0.as_bytes()) {
            Ordering::Less => {
                out.push(SignedFact {
                    fact: Fact::PartParam {
                        part,
                        name: Arc::clone(&old[i].0),
                        raw: Arc::clone(&old[i].1),
                    },
                    sign: -1,
                });
                i += 1;
            }
            Ordering::Greater => {
                out.push(SignedFact {
                    fact: Fact::PartParam {
                        part,
                        name: Arc::clone(&new[j].0),
                        raw: Arc::clone(&new[j].1),
                    },
                    sign: 1,
                });
                j += 1;
            }
            Ordering::Equal => {
                if old[i].1 != new[j].1 {
                    out.push(SignedFact {
                        fact: Fact::PartParam {
                            part,
                            name: Arc::clone(&old[i].0),
                            raw: Arc::clone(&old[i].1),
                        },
                        sign: -1,
                    });
                    out.push(SignedFact {
                        fact: Fact::PartParam {
                            part,
                            name: Arc::clone(&new[j].0),
                            raw: Arc::clone(&new[j].1),
                        },
                        sign: 1,
                    });
                }
                i += 1;
                j += 1;
            }
        }
    }
    while i < old.len() {
        out.push(SignedFact {
            fact: Fact::PartParam {
                part,
                name: Arc::clone(&old[i].0),
                raw: Arc::clone(&old[i].1),
            },
            sign: -1,
        });
        i += 1;
    }
    while j < new.len() {
        out.push(SignedFact {
            fact: Fact::PartParam {
                part,
                name: Arc::clone(&new[j].0),
                raw: Arc::clone(&new[j].1),
            },
            sign: 1,
        });
        j += 1;
    }
}

fn coalesce_signed_facts(facts: &mut Vec<SignedFact>) {
    if facts.is_empty() {
        return;
    }
    facts.sort_unstable_by(|a, b| a.fact.cmp(&b.fact).then_with(|| a.sign.cmp(&b.sign)));
    let mut write = 0usize;
    let mut read = 0usize;
    while read < facts.len() {
        let mut net_sign = i32::from(facts[read].sign);
        let mut next = read + 1;
        while next < facts.len() && facts[next].fact == facts[read].fact {
            net_sign += i32::from(facts[next].sign);
            next += 1;
        }
        if net_sign != 0 {
            debug_assert!(net_sign == 1 || net_sign == -1);
            if write != read {
                facts.swap(write, read);
            }
            facts[write].sign = net_sign as i8;
            write += 1;
        }
        read = next;
    }
    facts.truncate(write);
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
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

    fn lpt(x: i32, y: i32) -> Pt {
        Pt {
            x: x * STEP,
            y: y * STEP,
        }
    }

    fn pt(x: i32, y: i32) -> Pt {
        Pt { x, y }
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

    #[derive(Debug, Clone, Default)]
    struct ReconNet {
        name: Option<Arc<str>>,
        pins: BTreeSet<(u32, u32)>,
        labels: BTreeSet<u32>,
    }

    #[derive(Debug, Clone, Default)]
    struct ReconPart {
        designator: Option<Arc<str>>,
        value: Option<Arc<str>>,
        def: Option<(Arc<str>, Option<[u8; 32]>)>,
        params: BTreeMap<Arc<str>, Arc<str>>,
    }

    impl ReconPart {
        fn is_present(&self) -> bool {
            self.designator.is_some() || self.value.is_some() || self.def.is_some()
        }
    }

    /// Independent full-snapshot state built directly from `Circuit::build(&doc, &symbols)` for
    /// both `CINV4` oracles.
    #[derive(Debug, Clone)]
    struct EndpointSnapshot {
        facts: BTreeSet<Fact>,
        nets: BTreeMap<CircuitKey, ReconNet>,
        parts: BTreeMap<u32, ReconPart>,
        labels: BTreeMap<u32, ReconLabel>,
        pin_numbers: BTreeMap<(u32, u32), Option<Arc<str>>>,
    }

    impl EndpointSnapshot {
        fn capture(doc: &Doc, symbols: &SymbolLibrary) -> Self {
            let circuit = Circuit::build(doc, symbols);
            let facts: BTreeSet<Fact> =
                Journal::snapshot_facts(&circuit, doc).into_iter().collect();
            let mut nets: BTreeMap<CircuitKey, ReconNet> = BTreeMap::new();
            let mut parts: BTreeMap<u32, ReconPart> = BTreeMap::new();
            let mut labels: BTreeMap<u32, ReconLabel> = BTreeMap::new();
            let mut pin_numbers: BTreeMap<(u32, u32), Option<Arc<str>>> = BTreeMap::new();

            for part_row in circuit.part_rows() {
                let part_id = circuit.part_id(part_row);
                let (source_id, content_hash) = doc_part_def_info(doc, part_id);
                let mut params = BTreeMap::new();
                if let Some(p) = doc.part_params(part_id) {
                    for (name, val) in p {
                        params.insert(Arc::clone(name), Arc::from(val.display_text().as_ref()));
                    }
                }
                parts.insert(
                    part_id.0,
                    ReconPart {
                        designator: Some(Arc::from(circuit.part_designator(part_row))),
                        value: Some(Arc::from(circuit.part_value(part_row))),
                        def: Some((source_id, content_hash)),
                        params,
                    },
                );
                for pin_row in circuit.part_pin_rows(part_row) {
                    let pin_idx = circuit.pin_index(pin_row);
                    pin_numbers.insert(
                        (part_id.0, pin_idx),
                        circuit.pin_number(pin_row).map(Arc::from),
                    );
                }
            }

            for net_row in circuit.net_rows() {
                let key = circuit.net_key(net_row).clone();
                let mut pins = BTreeSet::new();
                for &(part, pin) in circuit.net_pins(net_row) {
                    pins.insert((part.0, pin));
                }
                let mut net_labels = BTreeSet::new();
                for &label_id in circuit.net_labels(net_row) {
                    net_labels.insert(label_id.0);
                    let label = doc.label(label_id).expect("live label");
                    labels.insert(
                        label_id.0,
                        ReconLabel {
                            text: Some(Arc::clone(&label.text)),
                            key: Some(key.clone()),
                        },
                    );
                }
                nets.insert(
                    key,
                    ReconNet {
                        name: Some(Arc::from(circuit.net_display_name(net_row))),
                        pins,
                        labels: net_labels,
                    },
                );
            }

            Self {
                facts,
                nets,
                parts,
                labels,
                pin_numbers,
            }
        }
    }

    fn oracle_fact_diff(before: &EndpointSnapshot, after: &EndpointSnapshot) -> Vec<SignedFact> {
        let mut out = Vec::new();
        for f in before.facts.difference(&after.facts) {
            out.push(SignedFact {
                fact: f.clone(),
                sign: -1,
            });
        }
        for f in after.facts.difference(&before.facts) {
            out.push(SignedFact {
                fact: f.clone(),
                sign: 1,
            });
        }
        coalesce_signed_facts(&mut out);
        out
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum OracleMember {
        Pin(u32, u32),
        Label(u32),
    }

    fn oracle_endpoint(key: &CircuitKey, net: &ReconNet) -> Option<NetEndpoint> {
        Some(NetEndpoint {
            key: key.clone(),
            name: Arc::clone(net.name.as_ref()?),
        })
    }

    fn oracle_net_members(net: &ReconNet) -> Vec<OracleMember> {
        let mut members = Vec::with_capacity(net.pins.len() + net.labels.len());
        for &(part, pin) in &net.pins {
            members.push(OracleMember::Pin(part, pin));
        }
        for &label in &net.labels {
            members.push(OracleMember::Label(label));
        }
        members
    }

    /// Independent CINV4 event-classification oracle over two complete [`EndpointSnapshot`]s.
    ///
    /// Applies the `CD6` classification rules directly to the full before/after endpoint
    /// memberships, part fields, and labels without sharing `classify_events`.
    fn oracle_classify_events(
        before: &EndpointSnapshot,
        after: &EndpointSnapshot,
    ) -> Vec<JournalEvent> {
        let mut before_owner: BTreeMap<OracleMember, CircuitKey> = BTreeMap::new();
        for (key, net) in &before.nets {
            for member in oracle_net_members(net) {
                before_owner.insert(member, key.clone());
            }
        }
        let mut after_owner: BTreeMap<OracleMember, CircuitKey> = BTreeMap::new();
        for (key, net) in &after.nets {
            for member in oracle_net_members(net) {
                after_owner.insert(member, key.clone());
            }
        }

        let mut consumed: BTreeSet<OracleMember> = BTreeSet::new();
        let mut out: Vec<JournalEvent> = Vec::new();

        // Rule 1 (`CD6`): split when one before-net's surviving members land in >= 2 after-nets,
        // each holding >= 2 of its members or remaining on the original key.
        let mut splits: Vec<JournalEvent> = Vec::new();
        for (k_before, net0) in &before.nets {
            let members0 = oracle_net_members(net0);
            if members0.is_empty() {
                continue;
            }
            let mut by_after: BTreeMap<CircuitKey, Vec<OracleMember>> = BTreeMap::new();
            for member in members0 {
                if let Some(k_after) = after_owner.get(&member) {
                    by_after.entry(k_after.clone()).or_default().push(member);
                }
            }
            let mut branches: Vec<(NetEndpoint, Vec<OracleMember>)> = Vec::new();
            for (k_after, group) in by_after {
                let qualifies = group.len() >= 2 || (&k_after == k_before && !group.is_empty());
                if qualifies
                    && let Some(ep) = after
                        .nets
                        .get(&k_after)
                        .and_then(|n| oracle_endpoint(&k_after, n))
                {
                    branches.push((ep, group));
                }
            }
            if branches.len() >= 2
                && let Some(from_ep) = oracle_endpoint(k_before, net0)
            {
                branches.sort_by(|a, b| a.0.cmp(&b.0));
                let mut to_eps = Vec::with_capacity(branches.len());
                for (ep, group) in branches {
                    consumed.extend(group);
                    to_eps.push(ep);
                }
                splits.push(JournalEvent::Split {
                    from: from_ep,
                    to: to_eps,
                });
            }
        }
        splits.sort_by(|a, b| match (a, b) {
            (JournalEvent::Split { from: fa, .. }, JournalEvent::Split { from: fb, .. }) => {
                fa.cmp(fb)
            }
            _ => unreachable!(),
        });
        out.extend(splits);

        // Rule 2 (`CD6`): merge when >= 2 before-nets each contribute >= 2 unused members to one
        // after-net.
        let mut merges: Vec<JournalEvent> = Vec::new();
        for (k_after, net1) in &after.nets {
            let members1 = oracle_net_members(net1);
            if members1.is_empty() {
                continue;
            }
            let mut by_before: BTreeMap<CircuitKey, Vec<OracleMember>> = BTreeMap::new();
            for member in members1 {
                if !consumed.contains(&member)
                    && let Some(k_before) = before_owner.get(&member)
                {
                    by_before.entry(k_before.clone()).or_default().push(member);
                }
            }
            let mut sources: Vec<(NetEndpoint, Vec<OracleMember>)> = Vec::new();
            for (k_before, group) in by_before {
                if group.len() >= 2
                    && let Some(ep) = before
                        .nets
                        .get(&k_before)
                        .and_then(|n| oracle_endpoint(&k_before, n))
                {
                    sources.push((ep, group));
                }
            }
            if sources.len() >= 2
                && let Some(to_ep) = oracle_endpoint(k_after, net1)
            {
                sources.sort_by(|a, b| a.0.cmp(&b.0));
                let mut from_eps = Vec::with_capacity(sources.len());
                for (ep, group) in sources {
                    consumed.extend(group);
                    from_eps.push(ep);
                }
                merges.push(JournalEvent::Merge {
                    from: from_eps,
                    to: to_ep,
                });
            }
        }
        merges.sort_by(|a, b| match (a, b) {
            (JournalEvent::Merge { to: ta, .. }, JournalEvent::Merge { to: tb, .. }) => ta.cmp(tb),
            _ => unreachable!(),
        });
        out.extend(merges);

        // Rule 3 (`CD6`): rename when a before-net keeps identical members and changes key or
        // display endpoint, provided key swaps don't steal from surviving keys.
        let mut renames: Vec<JournalEvent> = Vec::new();
        for (k_before, net0) in &before.nets {
            let members0 = oracle_net_members(net0);
            if members0.is_empty() || members0.iter().any(|m| consumed.contains(m)) {
                continue;
            }
            let Some(k_after) = after_owner.get(&members0[0]) else {
                continue;
            };
            let Some(net1) = after.nets.get(k_after) else {
                continue;
            };
            if net0.pins != net1.pins || net0.labels != net1.labels {
                continue;
            }
            if k_before != k_after {
                let k_before_vacated = after
                    .nets
                    .get(k_before)
                    .is_none_or(|n| n.pins.is_empty() && n.labels.is_empty());
                let k_after_fresh = before
                    .nets
                    .get(k_after)
                    .is_none_or(|n| n.pins.is_empty() && n.labels.is_empty());
                if !(k_before_vacated && k_after_fresh) {
                    continue;
                }
            }
            if let (Some(from_ep), Some(to_ep)) = (
                oracle_endpoint(k_before, net0),
                oracle_endpoint(k_after, net1),
            ) && from_ep != to_ep
            {
                consumed.extend(members0);
                renames.push(JournalEvent::Rename {
                    from: from_ep,
                    to: to_ep,
                });
            }
        }
        renames.sort_by(|a, b| match (a, b) {
            (
                JournalEvent::Rename { from: fa, to: ta },
                JournalEvent::Rename { from: fb, to: tb },
            ) => fa.cmp(fb).then_with(|| ta.cmp(tb)),
            _ => unreachable!(),
        });
        out.extend(renames);

        // Rule 4 (`CD6`): remaining unconsumed surviving members whose net key changed are moves.
        let mut moves: Vec<(MemberDisplay, NetEndpoint, NetEndpoint)> = Vec::new();
        for (&member, k_before) in &before_owner {
            if consumed.contains(&member) {
                continue;
            }
            let Some(k_after) = after_owner.get(&member) else {
                continue;
            };
            if k_before == k_after {
                continue;
            }
            let Some(from_ep) = before
                .nets
                .get(k_before)
                .and_then(|n| oracle_endpoint(k_before, n))
            else {
                continue;
            };
            let Some(to_ep) = after
                .nets
                .get(k_after)
                .and_then(|n| oracle_endpoint(k_after, n))
            else {
                continue;
            };
            let display = match member {
                OracleMember::Pin(part, pin) => {
                    let designator = after
                        .parts
                        .get(&part)
                        .and_then(|p| p.designator.as_ref())
                        .or_else(|| before.parts.get(&part).and_then(|p| p.designator.as_ref()))
                        .cloned()
                        .unwrap_or_else(|| Arc::from(""));
                    let pin_number = after.pin_numbers.get(&(part, pin)).and_then(Clone::clone);
                    MemberDisplay::Pin {
                        part: PartId(part),
                        pin,
                        designator,
                        pin_number,
                    }
                }
                OracleMember::Label(id) => {
                    let text = after
                        .labels
                        .get(&id)
                        .and_then(|l| l.text.as_ref())
                        .or_else(|| before.labels.get(&id).and_then(|l| l.text.as_ref()))
                        .cloned()
                        .unwrap_or_else(|| Arc::from(""));
                    MemberDisplay::Label {
                        id: LabelId(id),
                        text,
                    }
                }
            };
            moves.push((display, from_ep, to_ep));
        }
        moves.sort_by(|a, b| a.0.cmp(&b.0));
        for (member, from, to) in moves {
            out.push(JournalEvent::Move { member, from, to });
        }

        // Rule 5 (`CD6`): part field/lifecycle, label text/lifecycle, and findings.
        let mut all_parts: BTreeSet<u32> = before.parts.keys().copied().collect();
        all_parts.extend(after.parts.keys().copied());
        let mut value_events = Vec::new();
        let mut param_events = Vec::new();
        let mut def_events = Vec::new();
        let mut designator_events = Vec::new();
        let mut add_part_events = Vec::new();
        let mut remove_part_events = Vec::new();

        for part_raw in all_parts {
            let part = PartId(part_raw);
            let p0 = before.parts.get(&part_raw).filter(|p| p.is_present());
            let p1 = after.parts.get(&part_raw).filter(|p| p.is_present());
            match (p0, p1) {
                (None, Some(rp1)) => {
                    add_part_events.push(JournalEvent::AddPart {
                        part,
                        designator: rp1.designator.clone().unwrap_or_else(|| Arc::from("")),
                        value: rp1.value.clone().unwrap_or_else(|| Arc::from("")),
                    });
                }
                (Some(rp0), None) => {
                    remove_part_events.push(JournalEvent::RemovePart {
                        part,
                        designator: rp0.designator.clone().unwrap_or_else(|| Arc::from("")),
                        value: rp0.value.clone().unwrap_or_else(|| Arc::from("")),
                    });
                }
                (Some(rp0), Some(rp1)) => {
                    let des0 = rp0.designator.clone().unwrap_or_else(|| Arc::from(""));
                    let des1 = rp1.designator.clone().unwrap_or_else(|| Arc::from(""));
                    if rp0.value != rp1.value {
                        value_events.push(JournalEvent::Value {
                            part,
                            designator: Arc::clone(&des1),
                            from: rp0.value.clone().unwrap_or_else(|| Arc::from("")),
                            to: rp1.value.clone().unwrap_or_else(|| Arc::from("")),
                        });
                    }
                    if rp0.params != rp1.params {
                        let mut names: BTreeSet<&Arc<str>> = rp0.params.keys().collect();
                        names.extend(rp1.params.keys());
                        let mut sorted_names: Vec<&Arc<str>> = names.into_iter().collect();
                        sorted_names.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                        for name in sorted_names {
                            let v0 = rp0.params.get(name);
                            let v1 = rp1.params.get(name);
                            if v0 != v1 {
                                param_events.push(JournalEvent::Param {
                                    part,
                                    designator: Arc::clone(&des1),
                                    name: Arc::clone(name),
                                    from: v0.cloned(),
                                    to: v1.cloned(),
                                });
                            }
                        }
                    }
                    if rp0.def != rp1.def
                        && let (Some((s0, h0)), Some((s1, h1))) = (&rp0.def, &rp1.def)
                    {
                        def_events.push(JournalEvent::Def {
                            part,
                            designator: Arc::clone(&des1),
                            from_source_id: Arc::clone(s0),
                            from_hash: *h0,
                            to_source_id: Arc::clone(s1),
                            to_hash: *h1,
                        });
                    }
                    if des0 != des1 {
                        designator_events.push(JournalEvent::Designator {
                            part,
                            from: des0,
                            to: des1,
                        });
                    }
                }
                (None, None) => {}
            }
        }

        let mut all_labels: BTreeSet<u32> = before.labels.keys().copied().collect();
        all_labels.extend(after.labels.keys().copied());
        let mut label_events = Vec::new();
        let mut add_label_events = Vec::new();
        let mut remove_label_events = Vec::new();
        for label_raw in all_labels {
            let label = LabelId(label_raw);
            let l0 = before.labels.get(&label_raw).filter(|l| l.text.is_some());
            let l1 = after.labels.get(&label_raw).filter(|l| l.text.is_some());
            match (l0, l1) {
                (None, Some(rl1)) => {
                    let net = rl1
                        .key
                        .as_ref()
                        .and_then(|k| after.nets.get(k).and_then(|n| oracle_endpoint(k, n)));
                    add_label_events.push(JournalEvent::AddLabel {
                        label,
                        text: rl1.text.clone().unwrap_or_else(|| Arc::from("")),
                        net,
                    });
                }
                (Some(rl0), None) => {
                    let net = rl0
                        .key
                        .as_ref()
                        .and_then(|k| before.nets.get(k).and_then(|n| oracle_endpoint(k, n)));
                    remove_label_events.push(JournalEvent::RemoveLabel {
                        label,
                        text: rl0.text.clone().unwrap_or_else(|| Arc::from("")),
                        net,
                    });
                }
                (Some(rl0), Some(rl1)) => {
                    if rl0.text != rl1.text {
                        label_events.push(JournalEvent::Label {
                            label,
                            from: rl0.text.clone().unwrap_or_else(|| Arc::from("")),
                            to: rl1.text.clone().unwrap_or_else(|| Arc::from("")),
                        });
                    }
                }
                (None, None) => {}
            }
        }

        let mut finding_diffs: Vec<(&Fact, bool)> = Vec::new();
        for fact in before.facts.difference(&after.facts) {
            if matches!(fact, Fact::Finding { .. }) {
                finding_diffs.push((fact, false));
            }
        }
        for fact in after.facts.difference(&before.facts) {
            if matches!(fact, Fact::Finding { .. }) {
                finding_diffs.push((fact, true));
            }
        }
        finding_diffs.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
        let finding_events: Vec<JournalEvent> = finding_diffs
            .into_iter()
            .map(|(fact, added)| match fact {
                Fact::Finding { id, handles } => JournalEvent::Finding {
                    added,
                    id: Arc::clone(id),
                    handles: handles.clone(),
                },
                _ => unreachable!(),
            })
            .collect();

        out.extend(value_events);
        out.extend(param_events);
        out.extend(def_events);
        out.extend(designator_events);
        out.extend(label_events);
        out.extend(add_part_events);
        out.extend(add_label_events);
        out.extend(remove_part_events);
        out.extend(remove_label_events);
        out.extend(finding_events);
        out
    }

    fn current_facts_of(journal: &Journal) -> Vec<Fact> {
        let mut out = Vec::new();
        for (idx, tp) in journal.current.parts.iter().enumerate() {
            if !tp.live {
                continue;
            }
            let part = PartId(idx as u32);
            out.push(Fact::PartField {
                part,
                field: PartFieldKind::Designator,
                value: Arc::clone(&tp.designator),
            });
            out.push(Fact::PartField {
                part,
                field: PartFieldKind::Value,
                value: Arc::clone(&tp.value),
            });
            out.push(Fact::PartDef {
                part,
                source_id: Arc::clone(&tp.def_source_id),
                content_hash: tp.def_content_hash,
            });
            for (name, raw) in &tp.params {
                out.push(Fact::PartParam {
                    part,
                    name: Arc::clone(name),
                    raw: Arc::clone(raw),
                });
            }
            for (pin_idx, key) in tp.pin_keys.iter().enumerate() {
                out.push(Fact::PinOnNet {
                    part,
                    pin: pin_idx as u32,
                    key: key.clone(),
                });
            }
        }
        for (idx, tl) in journal.current.labels.iter().enumerate() {
            if !tl.live {
                continue;
            }
            let label = LabelId(idx as u32);
            out.push(Fact::LabelOnNet {
                label,
                key: tl.key.clone(),
            });
            out.push(Fact::LabelText {
                label,
                text: Arc::clone(&tl.text),
            });
        }
        for tn in &journal.current.tracked_nets {
            if !tn.has_net_facts {
                continue;
            }
            let key = if let Some(&label_id) = tn.labels.first() {
                let mut best: Option<&str> = None;
                for &lid in &tn.labels {
                    let t = journal.current.labels[lid.0 as usize].text.as_ref();
                    if best.is_none_or(|b| t.as_bytes() < b.as_bytes()) {
                        best = Some(t);
                    }
                }
                let _ = label_id;
                CircuitKey::Label(Arc::from(best.expect("label text")))
            } else if let Some(&(part, pin)) = tn.pins.first() {
                journal.current.parts[part.0 as usize].pin_keys[pin as usize].clone()
            } else {
                // Wire-only net: recover key from `net_id_to_key`? We just verify via snapshot.
                continue;
            };
            out.push(Fact::NetName {
                key: key.clone(),
                name: Arc::clone(&tn.name),
            });
            out.push(Fact::NetKind { key, kind: tn.kind });
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    // ---- CK8 payload reclaim ----

    /// Applies `command`, records it, and checks `CINV4` over the one retained revision.
    fn record_and_check(
        doc: &mut Doc,
        circuit: &mut Circuit,
        journal: &mut Journal,
        symbols: &SymbolLibrary,
        command: Command,
    ) {
        let before = Journal::snapshot_facts(circuit, doc);
        let revision = journal.revision();
        let change = doc.apply(command).expect("edit applies");
        circuit.update(doc, symbols, &change);
        journal.record(circuit, doc, &change);
        let after = Journal::snapshot_facts(circuit, doc);
        let diff = journal
            .consolidate_facts(revision, journal.revision())
            .expect("the newest revision is retained");
        for signed in &diff {
            let (has, lacks) = if signed.sign > 0 {
                (&after, &before)
            } else {
                (&before, &after)
            };
            assert!(has.contains(&signed.fact) && !lacks.contains(&signed.fact));
        }
        let changed = after.iter().filter(|f| !before.contains(f)).count()
            + before.iter().filter(|f| !after.contains(f)).count();
        assert_eq!(diff.len(), changed);
    }

    fn set_text(item: ItemId, field: TextField, text: &str) -> Command {
        Command::SetText {
            item,
            field,
            text: Arc::from(text),
        }
    }

    /// `CK8`: a label text leaves the journal with the last retained fact naming it, whether the
    /// label was a secondary name or the net's key, and whether it was renamed or deleted.
    #[test]
    fn ck8_evicted_label_texts_are_reclaimed_while_the_journal_lives() {
        for (secondary, delete) in [(true, false), (false, false), (true, true), (false, true)] {
            let symbols = SymbolLibrary::builtin();
            let mut doc = Doc::new();
            let part = place_symbol(
                &mut doc,
                &symbols,
                "Resistor-IEEE-Standard",
                pt(0, 0),
                Orient::IDENTITY,
                "R1",
                "10k",
            );
            let pin = doc.pins(part).unwrap()[0];
            if secondary {
                add_label(&mut doc, pin, "AAA primary");
            }
            let label = add_label(&mut doc, pin, "zz original");
            let mut circuit = Circuit::build(&doc, &symbols);
            let mut journal = Journal::with_limits(&circuit, &doc, 1, JOURNAL_MAX_FACTS);
            let original = Arc::downgrade(&doc.label(label).unwrap().text);

            let mut edit = |doc: &mut Doc, journal: &mut Journal, command| {
                record_and_check(doc, &mut circuit, journal, &symbols, command);
            };
            if delete {
                edit(
                    &mut doc,
                    &mut journal,
                    Command::Delete {
                        items: vec![ItemId::Label(label)],
                        with_wires: false,
                    },
                );
            }
            let mut settled = 0;
            for round in 0..40 {
                let command = if delete {
                    set_text(
                        ItemId::Part(part),
                        TextField::Value,
                        if round % 2 == 0 { "1k" } else { "2k" },
                    )
                } else {
                    set_text(
                        ItemId::Label(label),
                        TextField::Label,
                        &format!("zz rename {round}"),
                    )
                };
                edit(&mut doc, &mut journal, command);
                if round == 3 {
                    settled = journal.current.arcs.table_slots().0;
                }
            }
            assert!(
                journal.current.arcs.table_slots().0 <= settled,
                "freed string entries are reused"
            );

            drop(doc);
            drop(circuit);
            assert_eq!(
                original.strong_count(),
                0,
                "secondary={secondary} delete={delete}"
            );
            assert_eq!(journal.retained_revisions(), 1);
        }
    }

    /// Weak handles to every `LabelText` payload that `since` returns for the newest revision.
    fn since_label_payloads(journal: &Journal, text: &str) -> Vec<std::sync::Weak<str>> {
        let Since::Delta { facts, .. } = journal.since(journal.revision() - 1) else {
            panic!("the newest revision is retained");
        };
        facts
            .iter()
            .filter_map(|signed| match &signed.fact {
                Fact::LabelText { text: payload, .. } if payload.as_ref() == text => {
                    Some(Arc::downgrade(payload))
                }
                _ => None,
            })
            .collect()
    }

    /// `CK8`: a part value holding the same text as a label, set before or after the label exists,
    /// does not pin the label's payload.
    #[test]
    fn ck8_label_text_shared_with_a_part_value_is_still_reclaimed() {
        const SHARED: &str = "zz shared text";
        for (secondary, value_first) in [(false, false), (false, true), (true, false), (true, true)]
        {
            let symbols = SymbolLibrary::builtin();
            let mut doc = Doc::new();
            let part = place_symbol(
                &mut doc,
                &symbols,
                "Resistor-IEEE-Standard",
                pt(0, 0),
                Orient::IDENTITY,
                "R1",
                "10k",
            );
            let pin = doc.pins(part).unwrap()[0];
            if secondary {
                add_label(&mut doc, pin, "AAA primary");
            }
            let mut circuit = Circuit::build(&doc, &symbols);
            let mut journal = Journal::with_limits(&circuit, &doc, 1, JOURNAL_MAX_FACTS);
            let mut edit = |doc: &mut Doc, journal: &mut Journal, command| {
                record_and_check(doc, &mut circuit, journal, &symbols, command);
            };
            let value = |text: &str| set_text(ItemId::Part(part), TextField::Value, text);

            if value_first {
                edit(&mut doc, &mut journal, value(SHARED));
            }
            edit(
                &mut doc,
                &mut journal,
                Command::AddLabel(Label {
                    at: pin,
                    text: Arc::from(SHARED),
                }),
            );
            let (label, original) = doc
                .labels()
                .find(|(_, l)| l.text.as_ref() == SHARED)
                .map(|(id, l)| (id, Arc::downgrade(&l.text)))
                .expect("label was added");
            let mut returned = since_label_payloads(&journal, SHARED);
            if !value_first {
                edit(&mut doc, &mut journal, value(SHARED));
            }
            edit(
                &mut doc,
                &mut journal,
                set_text(ItemId::Label(label), TextField::Label, "zz renamed"),
            );
            returned.extend(since_label_payloads(&journal, SHARED));
            assert_eq!(returned.len(), 2, "assertion and retraction were both read");
            edit(&mut doc, &mut journal, value("22k"));
            edit(&mut doc, &mut journal, value("33k"));

            drop(doc);
            drop(circuit);
            let case = format!("secondary={secondary} value_first={value_first}");
            assert_eq!(original.strong_count(), 0, "label payload, {case}");
            for payload in returned {
                assert_eq!(payload.strong_count(), 0, "since payload, {case}");
            }
            assert_eq!(journal.retained_revisions(), 1);
        }
    }

    /// `CK8`: resetting to a state without a label drops the old state's payloads, both from the
    /// ring and from tracked current state.
    #[test]
    fn ck8_reset_drops_payloads_of_labels_the_new_state_lacks() {
        for keep_a_part in [false, true] {
            let symbols = SymbolLibrary::builtin();
            let mut doc = Doc::new();
            let part = place_symbol(
                &mut doc,
                &symbols,
                "Resistor-IEEE-Standard",
                pt(0, 0),
                Orient::IDENTITY,
                "R1",
                "10k",
            );
            let pin = doc.pins(part).unwrap()[0];
            let mut circuit = Circuit::build(&doc, &symbols);
            let mut journal = Journal::open(&circuit, &doc);
            for text in ["zz key", "zzz secondary"] {
                record_and_check(
                    &mut doc,
                    &mut circuit,
                    &mut journal,
                    &symbols,
                    Command::AddLabel(Label {
                        at: pin,
                        text: Arc::from(text),
                    }),
                );
            }
            let payloads: Vec<_> = doc
                .labels()
                .map(|(_, label)| Arc::downgrade(&label.text))
                .collect();
            assert_eq!(payloads.len(), 2);

            let mut replacement = Doc::new();
            if keep_a_part {
                place_symbol(
                    &mut replacement,
                    &symbols,
                    "Resistor-IEEE-Standard",
                    pt(0, 0),
                    Orient::IDENTITY,
                    "R1",
                    "10k",
                );
            }
            let rebuilt = Circuit::build(&replacement, &symbols);
            journal.reset(&rebuilt, &replacement);
            drop(doc);
            drop(circuit);
            for payload in payloads {
                assert_eq!(payload.strong_count(), 0, "keep_a_part={keep_a_part}");
            }
            assert_eq!(journal.retained_revisions(), 0);
        }
    }

    /// `CK8`: definition hashes are held only while a retained fact names them.
    #[test]
    fn ck8_evicted_definition_hashes_are_reclaimed() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let def = modelled_resistor_def(&symbols, "1k");
        let change = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: def.symbol,
                    at: lpt(0, 0),
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R1"),
                    value: Arc::from("1k"),
                },
                local_pins: def.local_pins.clone(),
                local_bounds: def.local_bounds,
                def: PlaceDef::Embed(Arc::clone(&def)),
                params: Params::new(),
            })
            .expect("modelled part places");
        let ItemId::Part(modelled) = change.added[0] else {
            panic!("expected a part");
        };
        let other = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(12, 0),
            Orient::IDENTITY,
            "R2",
            "10k",
        );
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::with_limits(&circuit, &doc, 1, JOURNAL_MAX_FACTS);

        for revision in 1..=40u8 {
            let from = doc.part_def_id(modelled).expect("modelled");
            let mut next = doc.part_def(from).expect("definition").clone();
            next.source_id = Arc::from(format!("omnia:resistor:rev{revision}"));
            next.content_hash = Some([revision.wrapping_add(0x40); 32]);
            record_and_check(
                &mut doc,
                &mut circuit,
                &mut journal,
                &symbols,
                Command::UpdatePartDef {
                    from,
                    to: Arc::new(next),
                },
            );
            // The retained revision retracts one hash and asserts another.
            assert_eq!(journal.current.arcs.live_hashes(), 2);
        }
        record_and_check(
            &mut doc,
            &mut circuit,
            &mut journal,
            &symbols,
            set_text(ItemId::Part(other), TextField::Value, "22k"),
        );
        assert_eq!(journal.current.arcs.live_hashes(), 0);
        assert!(
            journal.current.arcs.table_slots().1 <= 3,
            "freed hash entries are reused"
        );
    }

    // ---- CTC scenarios ----

    #[test]
    fn ctc_key_01_single_pin_leaves_net_is_move_not_split() {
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
        let r2 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            pt(6 * STEP, 0),
            Orient::IDENTITY,
            "R2",
            "10k",
        );
        let p_r1_2 = doc.pins(r1).unwrap()[1];
        let p_r2_1 = doc.pins(r2).unwrap()[0];
        let w = add_wire(&mut doc, p_r1_2, p_r2_1);

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let r_before = doc.revision();
        let snap_before = EndpointSnapshot::capture(&doc, &symbols);

        let change = doc
            .apply(Command::Delete {
                items: vec![ItemId::Wire(w)],
                with_wires: false,
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &change);
        let snap_after = EndpointSnapshot::capture(&doc, &symbols);

        let r1_p2_net = circuit.net_of_pin(r1, 1).unwrap();
        assert_eq!(
            circuit.net_key(r1_p2_net.row()),
            &CircuitKey::Pin { part: r1, pin: 1 }
        );
        assert_eq!(circuit.net_display_name(r1_p2_net.row()), "N(R1.2)");

        let r2_p1_net = circuit.net_of_pin(r2, 0).unwrap();
        assert_eq!(
            circuit.net_key(r2_p1_net.row()),
            &CircuitKey::Pin { part: r2, pin: 0 }
        );
        assert_eq!(circuit.net_display_name(r2_p1_net.row()), "N(R2.1)");

        let Since::Delta { facts, events, .. } = journal.since(r_before) else {
            panic!("expected Since::Delta");
        };
        assert_eq!(facts, oracle_fact_diff(&snap_before, &snap_after));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].to_string(), "E move R2.1 N(R1.2) -> N(R2.1)");
        assert_eq!(events, oracle_classify_events(&snap_before, &snap_after));
    }

    #[test]
    fn ctc_key_02_move_unrelated_part_leaves_vcc_unchanged_and_since_empty() {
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
        let _r2 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(20, 0),
            Orient::IDENTITY,
            "R2",
            "1k",
        );
        let p_r1_1 = doc.pins(r1).unwrap()[0];
        add_label(&mut doc, p_r1_1, "VCC");

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let r_before = doc.revision();

        let change = doc
            .apply(Command::Move {
                items: vec![ItemId::Part(_r2)],
                delta: lpt(0, 4),
                follow: FollowPolicy::new(true, 10, false).unwrap(),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &change);

        let vcc_row = circuit
            .net_by_key(&CircuitKey::Label(Arc::from("VCC")))
            .expect("VCC key intact")
            .row();
        assert_eq!(circuit.net_display_name(vcc_row), "VCC");

        let Since::Delta { facts, events, .. } = journal.since(r_before) else {
            panic!("expected Since::Delta");
        };
        assert!(facts.is_empty());
        assert!(events.is_empty());
    }

    #[test]
    fn ctc_key_06_split_with_stationary_member_and_later_edits() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        // R1 horizontal at (0,0) -> R1.2 is at (4*STEP, 0).
        let r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(0, 0),
            Orient::IDENTITY,
            "R1",
            "10k",
        );
        // R2 and R3 vertical (`R90`) at x=8*STEP and x=16*STEP so R2.1 and R3.1 drop cleanly to
        // the y=0 bus without shorting through R2.2.
        let r2 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(8, 8),
            Orient::ROT_90,
            "R2",
            "10k",
        );
        let r3 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(16, 8),
            Orient::ROT_90,
            "R3",
            "10k",
        );
        let p_r1_2 = doc.pins(r1).unwrap()[1];
        let p_r2_1 = doc.pins(r2).unwrap()[0];
        let p_r3_1 = doc.pins(r3).unwrap()[0];
        let corner = pt(p_r1_2.x, p_r2_1.y);
        // Vertical wire w1 connects R1.2 to the R2.1--R3.1 horizontal bus at `p_r2_1.y`.
        let w1 = add_wire(&mut doc, p_r1_2, corner);
        add_wire(&mut doc, corner, p_r2_1);
        add_wire(&mut doc, p_r2_1, p_r3_1);

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let r0 = doc.revision();
        let snap0 = EndpointSnapshot::capture(&doc, &symbols);

        // Delete the first wire: R1.2 stays on net:pin:0.1 (N(R1.2)); R2.1 and R3.1 form N(R2.1).
        let change1 = doc
            .apply(Command::Delete {
                items: vec![ItemId::Wire(w1)],
                with_wires: false,
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &change1);
        let r1_rev = doc.revision();
        let snap1 = EndpointSnapshot::capture(&doc, &symbols);

        let Since::Delta { facts, events, .. } = journal.since(r0) else {
            panic!("expected Since::Delta");
        };
        assert_eq!(facts, oracle_fact_diff(&snap0, &snap1));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].to_string(), "E split N(R1.2) -> N(R1.2) N(R2.1)");
        assert_eq!(events, oracle_classify_events(&snap0, &snap1));

        // Perform later edits beyond the queried endpoint r1_rev (rename R2, move R3, delete R2)
        // and re-check historical interval (r0, r1_rev].
        let c_ren = doc
            .apply(Command::SetText {
                item: ItemId::Part(r2),
                field: TextField::Designator,
                text: Arc::from("R99"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c_ren);

        let c_del = doc
            .apply(Command::Delete {
                items: vec![ItemId::Part(r2)],
                with_wires: false,
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c_del);

        let Since::Delta {
            facts: hist_facts,
            events: hist_events,
            ..
        } = journal.interval(r0, r1_rev)
        else {
            panic!("expected historical Delta");
        };
        assert_eq!(hist_facts, oracle_fact_diff(&snap0, &snap1));
        assert_eq!(hist_events, oracle_classify_events(&snap0, &snap1));
        assert_eq!(
            hist_events[0].to_string(),
            "E split N(R1.2) -> N(R1.2) N(R2.1)"
        );
    }

    #[test]
    fn ctc_key_07_two_pins_move_to_existing_net_one_to_third_key_are_moves_and_later_edits() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        // Existing destination net K1 (`N(R0.1)`) with a single member R0.1, placed first so it
        // keeps anchor `N(R0.1)` after R1.1 and R2.1 join it.
        let r0_part = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(24, -16),
            Orient::IDENTITY,
            "R0",
            "10k",
        );
        // Original net K0: R1.1, R2.1, R3.1 (all `ROT_90`, sharing the same pin-0 y coordinate).
        let r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(0, 0),
            Orient::ROT_90,
            "R1",
            "10k",
        );
        let r2 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(8, 0),
            Orient::ROT_90,
            "R2",
            "10k",
        );
        let r3 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(16, 0),
            Orient::ROT_90,
            "R3",
            "10k",
        );
        let p_r1 = doc.pins(r1).unwrap()[0];
        let p_r1_other = doc.pins(r1).unwrap()[1];
        let bus_y = if p_r1.y < p_r1_other.y {
            lpt(0, -16).y
        } else {
            lpt(0, 16).y
        };
        if doc.pins(r0_part).unwrap()[0].y != bus_y {
            let delta_y = bus_y - doc.pins(r0_part).unwrap()[0].y;
            doc.apply(Command::Move {
                items: vec![ItemId::Part(r0_part)],
                delta: pt(0, delta_y),
                follow: FollowPolicy::new(false, 10, false).unwrap(),
            })
            .unwrap();
        }
        let p_r2 = doc.pins(r2).unwrap()[0];
        let p_r3 = doc.pins(r3).unwrap()[0];
        let p_r0 = doc.pins(r0_part).unwrap()[0];
        let w1 = add_wire(&mut doc, p_r1, p_r2);
        let w2 = add_wire(&mut doc, p_r2, p_r3);
        add_wire(&mut doc, pt(p_r1.x, bus_y), p_r0);

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let r0 = doc.revision();
        let snap0 = EndpointSnapshot::capture(&doc, &symbols);

        // Batch: break K0 (`w1`, `w2`), move R1.1 and R2.1 onto existing 1-member net `N(R0.1)`,
        // and leave R3.1 alone on a third key `N(R3.1)` (no member stays on K0 `N(R1.1)`).
        let batch = Command::Batch(vec![
            Command::Delete {
                items: vec![ItemId::Wire(w1), ItemId::Wire(w2)],
                with_wires: false,
            },
            Command::AddWires(vec![
                Wire {
                    a: p_r1,
                    b: pt(p_r1.x, bus_y),
                },
                Wire {
                    a: p_r2,
                    b: pt(p_r2.x, bus_y),
                },
            ]),
        ]);
        let c1 = doc.apply(batch).unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c1);
        let r1_rev = doc.revision();
        let snap1 = EndpointSnapshot::capture(&doc, &symbols);

        let Since::Delta { facts, events, .. } = journal.since(r0) else {
            panic!("expected Delta");
        };
        assert_eq!(facts, oracle_fact_diff(&snap0, &snap1));
        assert_eq!(events, oracle_classify_events(&snap0, &snap1));
        // Neither split nor merge applies: 3 individual `move` events (R1.1 -> N(R0.1),
        // R2.1 -> N(R0.1), R3.1 -> N(R3.1)).
        assert_eq!(events.len(), 3);
        assert!(
            events
                .iter()
                .all(|e| matches!(e, JournalEvent::Move { .. }))
        );

        // Perform later edits beyond `r1_rev` (connect R3.1 to N(R0.1) too, then rename R1) and
        // re-check historical classification for `(r0, r1_rev]`.
        let p_r3_now = doc.pins(r3).unwrap()[0];
        let c2 = doc
            .apply(Command::AddWires(vec![Wire {
                a: p_r3_now,
                b: pt(p_r3_now.x, bus_y),
            }]))
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c2);

        let c_more = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Designator,
                text: Arc::from("R9"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c_more);

        let Since::Delta {
            facts: hf,
            events: he,
            ..
        } = journal.interval(r0, r1_rev)
        else {
            panic!("expected historical Delta");
        };
        assert_eq!(hf, oracle_fact_diff(&snap0, &snap1));
        assert_eq!(he, oracle_classify_events(&snap0, &snap1));
        assert_eq!(he.len(), 3);
        assert!(he.iter().all(|e| matches!(e, JournalEvent::Move { .. })));
    }

    #[test]
    fn ctc_since_01_rewire_r3_pin_2_to_gnd_single_move_event() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let r3 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(0, 0),
            Orient::IDENTITY,
            "R3",
            "10k",
        );
        let r4 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(12, 0),
            Orient::IDENTITY,
            "R4",
            "1k",
        );
        let p_r4_1 = doc.pins(r4).unwrap()[0];
        add_label(&mut doc, p_r4_1, "GND");

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let r_before = doc.revision();

        let change = doc
            .apply(Command::AddWires(vec![Wire {
                a: doc.pins(r3).unwrap()[1],
                b: doc.pins(r4).unwrap()[0],
            }]))
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &change);

        let Since::Delta { events, .. } = journal.since(r_before) else {
            panic!("expected Delta");
        };
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].to_string(), "E move R3.2 N(R3.2) -> GND");
    }

    #[test]
    fn ctc_since_02_edit_then_undo_consolidates_empty() {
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
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let r0 = doc.revision();

        let c1 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("4k7"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c1);

        let c2 = doc.undo().unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c2);

        let Since::Delta { facts, events, .. } = journal.since(r0) else {
            panic!("expected Delta");
        };
        assert!(facts.is_empty());
        assert!(events.is_empty());
    }

    #[test]
    fn ctc_since_03_1100_edits_since_rev_1_is_truncated_never_partial() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(0, 0),
            Orient::IDENTITY,
            "R1",
            "0",
        );
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        assert_eq!(journal.base_revision(), 1);

        for i in 1..=1_100u64 {
            let change = doc
                .apply(Command::SetText {
                    item: ItemId::Part(r1),
                    field: TextField::Value,
                    text: Arc::from(format!("{i}k")),
                })
                .unwrap();
            journal.update(&mut circuit, &doc, &symbols, &change);
        }

        assert_eq!(journal.retained_revisions(), JOURNAL_MAX_REVISIONS);
        let expected_base = journal.revision() - (JOURNAL_MAX_REVISIONS as u64);
        assert_eq!(journal.base_revision(), expected_base);

        match journal.since(1) {
            Since::Truncated {
                requested: 1,
                base,
                current,
            } => {
                assert_eq!(base, expected_base);
                assert_eq!(current, 1_101);
            }
            other => panic!("expected Truncated, got {other:?}"),
        }
        assert!(matches!(journal.since(expected_base), Since::Delta { .. }));
        assert!(matches!(
            journal.since(expected_base - 1),
            Since::Truncated { .. }
        ));
    }

    #[test]
    fn ctc_since_04_base_boundaries_after_open_rebuild_and_eviction() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(0, 0),
            Orient::IDENTITY,
            "R1",
            "0",
        );
        // Advance document to revision 42 before opening Circuit & Journal.
        for i in 1..=41 {
            doc.apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from(format!("v{i}")),
            })
            .unwrap();
        }
        assert_eq!(doc.revision(), 42);

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::with_limits(&circuit, &doc, 4, 1_024);
        assert_eq!(journal.base_revision(), 42);

        // One edit at rev 43: `since 42` answers; `since 41` is truncated at 42; `since 44` is
        // unknown_revision.
        let c43 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("v43"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c43);
        assert_eq!(journal.revision(), 43);
        match journal.since(42) {
            Since::Delta { events, .. } => {
                assert_eq!(events.len(), 1);
                assert_eq!(events[0].to_string(), "E value R1 v41 -> v43");
            }
            other => panic!("expected Delta at base=42, got {other:?}"),
        }
        assert!(matches!(
            journal.since(41),
            Since::Truncated {
                requested: 41,
                base: 42,
                current: 43
            }
        ));
        assert!(matches!(
            journal.since(44),
            Since::UnknownRevision {
                requested: 44,
                current: 43
            }
        ));

        // Fill journal (capacity 4) past eviction: revs 44, 45, 46, 47 -> 43 is evicted, base = 43.
        for rev in 44..=47 {
            let c = doc
                .apply(Command::SetText {
                    item: ItemId::Part(r1),
                    field: TextField::Value,
                    text: Arc::from(format!("v{rev}")),
                })
                .unwrap();
            journal.update(&mut circuit, &doc, &symbols, &c);
        }
        assert_eq!(journal.base_revision(), 43);
        assert!(matches!(journal.since(43), Since::Delta { .. }));
        assert!(matches!(
            journal.since(42),
            Since::Truncated {
                requested: 42,
                base: 43,
                current: 47
            }
        ));

        // Rebuild boundary: apply a change directly to `doc` without passing it to `journal`, then
        // apply another change and pass only the second change -> triggers `Rebuilt` and resets
        // `base_revision` to the rebuilt revision!
        doc.apply(Command::SetText {
            item: ItemId::Part(r1),
            field: TextField::Value,
            text: Arc::from("skipped48"),
        })
        .unwrap();
        let c49 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("rebuilt49"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c49);
        assert_eq!(journal.revision(), 49);
        assert_eq!(journal.base_revision(), 49);
        assert!(matches!(
            journal.since(48),
            Since::Truncated {
                requested: 48,
                base: 49,
                current: 49
            }
        ));
        match journal.since(49) {
            Since::Delta { facts, events, .. } => {
                assert!(facts.is_empty());
                assert!(events.is_empty());
            }
            other => panic!("expected empty Delta at rebuilt base=49, got {other:?}"),
        }

        // First edit after rebuild is answerable from `base = 49`.
        let c50 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: Arc::from("after_rebuild50"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c50);
        match journal.since(49) {
            Since::Delta { events, .. } => {
                assert_eq!(events.len(), 1);
                assert_eq!(
                    events[0].to_string(),
                    "E value R1 rebuilt49 -> after_rebuild50"
                );
            }
            other => panic!("expected Delta from base=49, got {other:?}"),
        }
    }

    #[test]
    fn ctc_since_05_secondary_label_rename_emits_label_event_key_and_name_unchanged() {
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
        let p_r1_1 = doc.pins(r1).unwrap()[0];
        let p_r1_2 = doc.pins(r1).unwrap()[1];
        let l_a = add_label(&mut doc, p_r1_1, "A");
        let l_z1 = add_label(&mut doc, p_r1_2, "Z1");
        add_wire(&mut doc, p_r1_1, p_r1_2);
        let _ = l_a;

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let r0 = doc.revision();
        let key_before = circuit
            .net_key(circuit.net_of_pin(r1, 0).unwrap().row())
            .clone();
        let name_before = circuit
            .net_display_name(circuit.net_of_pin(r1, 0).unwrap().row())
            .to_owned();

        let c1 = doc
            .apply(Command::SetText {
                item: ItemId::Label(l_z1),
                field: TextField::Label,
                text: Arc::from("Z2"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c1);

        let row_after = circuit.net_of_pin(r1, 0).unwrap().row();
        assert_eq!(circuit.net_key(row_after), &key_before);
        assert_eq!(circuit.net_display_name(row_after), name_before);

        let Since::Delta { events, .. } = journal.since(r0) else {
            panic!("expected Delta");
        };
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].to_string(),
            format!("E label label:{} Z1 -> Z2", l_z1.0)
        );
    }

    #[test]
    fn ctc_since_06_oversized_edit_over_262144_pin_facts_answers_alone_and_evicts_next() {
        // Use 1,025 unmodelled 256-pin parts (`262,400 > 262,144` pin facts) in one `Batch`.
        let symbols = SymbolLibrary::builtin();
        let sym_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        // 16×16 local pin grid (256 pins) fits inside 15×15 lattice steps; 33×33 parts spaced by
        // 18 lattice steps stays within `[-300, +300]` steps (well inside K1 `±1,000,000,000` nm).
        let mut local_pins = Vec::with_capacity(256);
        for py in 0..16i32 {
            for px in 0..16i32 {
                local_pins.push(lpt(px, py));
            }
        }
        let local_bounds = rect(-STEP, -STEP, 16 * STEP, 16 * STEP);

        let mut doc = Doc::new();
        let anchor_res = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(-360, -360),
            Orient::IDENTITY,
            "R0",
            "10k",
        );
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        assert_eq!(journal.max_facts, JOURNAL_MAX_FACTS);

        // Record one normal edit first so we can verify it gets evicted by the oversized edit.
        let c1 = doc
            .apply(Command::SetText {
                item: ItemId::Part(anchor_res),
                field: TextField::Value,
                text: Arc::from("22k"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c1);
        let rev_before_oversized = doc.revision();
        assert_eq!(journal.base_revision(), 1);

        // One Batch placing 1,025 parts × 256 pins = 262,400 pin facts (> JOURNAL_MAX_FACTS = 262,144).
        let mut cmds = Vec::with_capacity(1_025);
        for idx in 0..1_025i32 {
            let gx = (idx % 33) - 16;
            let gy = (idx / 33) - 16;
            cmds.push(Command::PlacePart {
                part: Part {
                    symbol: sym_id,
                    at: lpt(gx * 18, gy * 18),
                    orient: Orient::IDENTITY,
                    designator: Arc::from(format!("U{idx}")),
                    value: Arc::from("1"),
                },
                local_pins: local_pins.clone(),
                local_bounds,
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            });
        }
        let c_big = doc.apply(Command::Batch(cmds)).unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c_big);

        let big_rev = doc.revision();
        assert_eq!(journal.base_revision(), rev_before_oversized);
        assert_eq!(journal.churn().oversized_entries, 1);
        assert!(journal.retained_facts() > JOURNAL_MAX_FACTS);

        // Older revision before `rev_before_oversized` is truncated at `rev_before_oversized`.
        assert!(matches!(
            journal.since(1),
            Since::Truncated {
                requested: 1,
                base,
                current,
            } if base == rev_before_oversized && current == big_rev
        ));

        // The oversized edit's own `since(rev_before_oversized)` answers with all > 262,144 pin facts!
        match journal.since(rev_before_oversized) {
            Since::Delta { facts, events, .. } => {
                let pin_fact_count = facts
                    .iter()
                    .filter(|sf| matches!(sf.fact, Fact::PinOnNet { .. }))
                    .count();
                assert!(
                    pin_fact_count > JOURNAL_MAX_FACTS,
                    "expected > 262,144 pin facts, got {pin_fact_count}"
                );
                assert_eq!(
                    events
                        .iter()
                        .filter(|e| matches!(e, JournalEvent::AddPart { .. }))
                        .count(),
                    1_025
                );
            }
            other => panic!("expected Delta for oversized edit, got {other:?}"),
        }

        // Next ordinary edit evicts the oversized entry and advances `base` to `big_rev`.
        let c_next = doc
            .apply(Command::SetText {
                item: ItemId::Part(anchor_res),
                field: TextField::Value,
                text: Arc::from("47k"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c_next);
        assert_eq!(journal.base_revision(), big_rev);
        assert!(matches!(
            journal.since(rev_before_oversized),
            Since::Truncated {
                base,
                ..
            } if base == big_rev
        ));
        match journal.since(big_rev) {
            Since::Delta { events, .. } => {
                assert_eq!(events.len(), 1);
                assert_eq!(events[0].to_string(), "E value R0 22k -> 47k");
            }
            other => panic!("expected Delta after oversized eviction, got {other:?}"),
        }
    }

    #[test]
    fn cq1_key_churn_counters_track_unlabelled_anchor_shifts_vs_moves() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(0, 0),
            Orient::ROT_90,
            "R1",
            "10k",
        );
        let r2 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(8, 0),
            Orient::ROT_90,
            "R2",
            "10k",
        );
        let r3 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(16, 0),
            Orient::ROT_90,
            "R3",
            "10k",
        );
        let p_r1_1 = doc.pins(r1).unwrap()[0];
        let p_r2_1 = doc.pins(r2).unwrap()[0];
        let p_r3_1 = doc.pins(r3).unwrap()[0];
        add_wire(&mut doc, p_r1_1, p_r2_1);
        add_wire(&mut doc, p_r2_1, p_r3_1);

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);

        // Rename R1 -> R9: anchor shifts from R1.2 to R2.1 without any pin moving NetIds!
        // All 3 surviving pins (R1.2, R2.1, R3.1) stay on the net and emit churn PinOnNet facts.
        let c1 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Designator,
                text: Arc::from("R9"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c1);

        let churn = journal.churn();
        assert_eq!(churn.unlabelled_net_rekeys, 1);
        assert_eq!(churn.unlabelled_pin_fact_churn, 3);
    }

    // ---- T5.1 Random Generator + CINV4 Property Tests ----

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
        AddGlobalLabel {
            x: i32,
            y: i32,
            net: u8,
            shape: u8,
            orient: u8,
        },
        SetLabelKind {
            pick_label: usize,
            global: bool,
            shape: u8,
            orient: u8,
        },
        Move {
            pick: usize,
            count: usize,
            dx: i32,
            dy: i32,
            follow: u8,
        },
        Transform {
            pick: usize,
            dx: i32,
            dy: i32,
            px: i32,
            py: i32,
            orient: u8,
            follow: u8,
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
            pick_part: usize,
            pick_label: usize,
            is_label: bool,
            is_des: bool,
            text_idx: u8,
        },
        SetParam {
            pick_part: usize,
            primary: bool,
            reset: bool,
            val_idx: u8,
        },
        UpdatePartDef {
            pick_def: usize,
            default_idx: u8,
        },
        Paste {
            x: i32,
            y: i32,
        },
        Undo,
        Redo,
    }

    fn gen_step_strategy() -> impl Strategy<Value = GenStep> {
        prop_oneof![
            4 => (-12..=12i32, -12..=12i32, 0..8u8, 0..4u8, prop::bool::weighted(0.05))
                .prop_map(|(x, y, orient, kind, invalid_oob)| GenStep::PlacePart {
                    x, y, orient, kind, invalid_oob,
                }),
            3 => (-12..=12i32, -12..=12i32, 0..8u8, 0..8u8, prop::option::of(0..4u8))
                .prop_map(|(x, y, orient, kind, override_val)| GenStep::PlaceModelled {
                    x, y, orient, kind, override_val,
                }),
            4 => (-12..=12i32, -12..=12i32, 1..=8i32, any::<bool>(), prop::bool::weighted(0.05))
                .prop_map(|(x, y, len, horiz, bad_diag)| GenStep::AddWires {
                    x, y, len, horiz, bad_diag,
                }),
            3 => (-12..=12i32, -12..=12i32, 0..6u8)
                .prop_map(|(x, y, net)| GenStep::AddLabel { x, y, net }),
            2 => (-12..=12i32, -12..=12i32, 0..6u8, 0..5u8, 0..8u8).prop_map(
                |(x, y, net, shape, orient)| GenStep::AddGlobalLabel {
                    x,
                    y,
                    net,
                    shape,
                    orient,
                },
            ),
            2 => (0..16usize, any::<bool>(), 0..5u8, 0..8u8).prop_map(
                |(pick_label, global, shape, orient)| GenStep::SetLabelKind {
                    pick_label,
                    global,
                    shape,
                    orient,
                },
            ),
            3 => (0..16usize, 1..=3usize, -4..=4i32, -4..=4i32, 0..3u8)
                .prop_map(|(pick, count, dx, dy, follow)| GenStep::Move {
                    pick, count, dx, dy, follow,
                }),
            2 => (0..16usize, -3..=3i32, -3..=3i32, -4..=4i32, -4..=4i32, 0..8u8, 0..3u8)
                .prop_map(|(pick, dx, dy, px, py, orient, follow)| GenStep::Transform {
                    pick, dx, dy, px, py, orient, follow,
                }),
            2 => (0..16usize, -3..=3i32)
                .prop_map(|(pick, offset)| GenStep::DragSegment { pick, offset }),
            2 => (0..16usize, 1..=2usize, any::<bool>())
                .prop_map(|(pick, count, with_wires)| GenStep::Delete {
                    pick, count, with_wires,
                }),
            3 => (0..16usize, 0..16usize, any::<bool>(), any::<bool>(), 0..8u8)
                .prop_map(|(pick_part, pick_label, is_label, is_des, text_idx)| GenStep::SetText {
                    pick_part, pick_label, is_label, is_des, text_idx,
                }),
            2 => (0..16usize, any::<bool>(), prop::bool::weighted(0.25), 0..4u8)
                .prop_map(|(pick_part, primary, reset, val_idx)| GenStep::SetParam {
                    pick_part, primary, reset, val_idx,
                }),
            2 => (0..8usize, 0..4u8)
                .prop_map(|(pick_def, default_idx)| GenStep::UpdatePartDef {
                    pick_def, default_idx,
                }),
            1 => (-8..=8i32, -8..=8i32).prop_map(|(x, y)| GenStep::Paste { x, y }),
            2 => Just(GenStep::Undo),
            1 => Just(GenStep::Redo),
        ]
    }

    fn orient_from_u8(v: u8) -> Orient {
        Orient::ALL[(v as usize) % Orient::ALL.len()]
    }

    fn follow_policy(v: u8) -> FollowPolicy {
        match v % 3 {
            0 => FollowPolicy::new(false, 10, false).unwrap(),
            1 => FollowPolicy::new(true, 10, false).unwrap(),
            _ => FollowPolicy::new(true, 10, true).unwrap(),
        }
    }

    fn label_text_for(net: u8) -> Arc<str> {
        match net % 6 {
            0 => Arc::from("VCC"),
            1 => Arc::from("GND"),
            2 => Arc::from("0"),
            3 => Arc::from("AGND"),
            4 => Arc::from("CLK_IN"),
            _ => Arc::from("BUS.A"),
        }
    }

    fn build_cmd(
        doc: &Doc,
        symbols: &SymbolLibrary,
        res_def_10k: &Arc<EmbeddedPartDef>,
        res_def_22k: &Arc<EmbeddedPartDef>,
        step: GenStep,
        des_counter: &mut u32,
    ) -> Option<Command> {
        let mut live: Vec<ItemId> = Vec::new();
        for (id, _) in doc.parts() {
            live.push(ItemId::Part(id));
        }
        for (id, _) in doc.wires() {
            live.push(ItemId::Wire(id));
        }
        for (id, _) in doc.labels() {
            live.push(ItemId::Label(id));
        }
        let wires: Vec<WireId> = doc.wires().map(|(id, _)| id).collect();
        let parts: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
        let labels: Vec<LabelId> = doc.labels().map(|(id, _)| id).collect();

        Some(match step {
            GenStep::PlacePart {
                x,
                y,
                orient,
                kind,
                invalid_oob,
            } => {
                let at = if invalid_oob {
                    pt(i32::MAX / 2, i32::MAX / 2)
                } else {
                    lpt(x, y)
                };
                let o = orient_from_u8(orient);
                match kind % 4 {
                    0 => Command::PlacePart {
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
                    },
                    1 => symbols.place_command(
                        symbols.by_name("Ground-COM-General").unwrap(),
                        at,
                        o,
                        Arc::from(""),
                        Arc::from(""),
                    ),
                    2 => symbols.place_command(
                        symbols.by_name("Resistor-IEEE-Standard").unwrap(),
                        at,
                        o,
                        Arc::from("R3"),
                        Arc::from("4k7"),
                    ),
                    _ => {
                        let des = format!("R{des_counter}");
                        *des_counter += 1;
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
            GenStep::PlaceModelled {
                x,
                y,
                orient,
                kind,
                override_val,
            } => {
                let base = if kind.is_multiple_of(2) {
                    res_def_10k
                } else {
                    res_def_22k
                };
                let existing: Vec<PartDefId> = doc.part_defs().map(|(id, _)| id).collect();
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
                    params.insert(Arc::from("resistance"), real_param(raw, Some("ohm")));
                    val = Arc::from(raw);
                }
                let des = format!("R{des_counter}");
                *des_counter += 1;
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
            GenStep::AddWires {
                x,
                y,
                len,
                horiz,
                bad_diag,
            } => {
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
            GenStep::AddGlobalLabel {
                x,
                y,
                net,
                shape,
                orient,
            } => Command::AddGlobalLabel {
                at: lpt(x, y),
                text: label_text_for(net),
                shape: omnia_doc::GlobalLabelShape::ALL[usize::from(shape) % 5],
                orient: orient_from_u8(orient),
            },
            GenStep::SetLabelKind {
                pick_label,
                global,
                shape,
                orient,
            } => {
                if labels.is_empty() {
                    return None;
                }
                let kind = if global {
                    omnia_doc::LabelKind::Global {
                        shape: omnia_doc::GlobalLabelShape::ALL[usize::from(shape) % 5],
                        orient: orient_from_u8(orient),
                    }
                } else {
                    omnia_doc::LabelKind::Local
                };
                Command::SetLabelKind {
                    label: labels[pick_label % labels.len()],
                    kind,
                }
            }
            GenStep::Move {
                pick,
                count,
                dx,
                dy,
                follow,
            } => {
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
            GenStep::Transform {
                pick,
                dx,
                dy,
                px,
                py,
                orient,
                follow,
            } => {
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
            GenStep::Delete {
                pick,
                count,
                with_wires,
            } => {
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
            GenStep::SetText {
                pick_part,
                pick_label,
                is_label,
                is_des,
                text_idx,
            } => {
                if is_label {
                    if labels.is_empty() {
                        return None;
                    }
                    Command::SetText {
                        item: ItemId::Label(labels[pick_label % labels.len()]),
                        field: TextField::Label,
                        text: label_text_for(text_idx),
                    }
                } else {
                    if parts.is_empty() {
                        return None;
                    }
                    let field = if is_des {
                        TextField::Designator
                    } else {
                        TextField::Value
                    };
                    let text: Arc<str> = match (is_des, text_idx % 5) {
                        (true, 0) => Arc::from("R3"),
                        (true, 1) => Arc::from("r3"),
                        (true, 2) => Arc::from("R9"),
                        (true, 3) => Arc::from("U1"),
                        (true, _) => Arc::from("R1"),
                        (false, 0) => Arc::from("1k"),
                        (false, 1) => Arc::from("4.7k"),
                        (false, 2) => Arc::from("10k"),
                        (false, 3) => Arc::from("47k"),
                        (false, _) => Arc::from("100k"),
                    };
                    Command::SetText {
                        item: ItemId::Part(parts[pick_part % parts.len()]),
                        field,
                        text,
                    }
                }
            }
            GenStep::SetParam {
                pick_part,
                primary,
                reset,
                val_idx,
            } => {
                if parts.is_empty() {
                    return None;
                }
                let part = parts[pick_part % parts.len()];
                let name = if primary {
                    Arc::from("resistance")
                } else {
                    Arc::from("tc1")
                };
                let value = if reset {
                    None
                } else if primary {
                    let raw = match val_idx % 4 {
                        0 => "1k",
                        1 => "4.7k",
                        2 => "22k",
                        _ => "100k",
                    };
                    Some(real_param(raw, Some("ohm")))
                } else {
                    let raw = match val_idx % 4 {
                        0 => "0",
                        1 => "0.001",
                        2 => "-0.002",
                        _ => "0.005",
                    };
                    Some(real_param(raw, None))
                };
                Command::SetParam { part, name, value }
            }
            GenStep::UpdatePartDef {
                pick_def,
                default_idx,
            } => {
                let defs: Vec<PartDefId> = doc.part_defs().map(|(id, _)| id).collect();
                if defs.is_empty() {
                    return None;
                }
                let from = defs[pick_def % defs.len()];
                let def = doc.part_def(from).unwrap();
                let mut next = def.clone();
                if let Some(spec) = next
                    .params
                    .iter_mut()
                    .find(|p| p.name.as_ref() == "resistance")
                {
                    let raw = match default_idx % 4 {
                        0 => "2.2k",
                        1 => "10k",
                        2 => "33k",
                        _ => "68k",
                    };
                    spec.default = real_param(raw, Some("ohm"));
                    next.source_id = Arc::from(format!("omnia:resistor:{raw}"));
                    next.content_hash = Some([default_idx.wrapping_add(0x20); 32]);
                } else {
                    next.source_id = Arc::from(format!("legacy:rev:{}", default_idx));
                }
                Command::UpdatePartDef {
                    from,
                    to: Arc::new(next),
                }
            }
            GenStep::Paste { x, y } => {
                if live.is_empty() {
                    return None;
                }
                let idx = (x.unsigned_abs() as usize) % live.len();
                let clip = doc.copy(&[live[idx]]);
                Command::Paste {
                    clip,
                    at: lpt(x, y),
                }
            }
            GenStep::Undo | GenStep::Redo => return None,
        })
    }

    fn run_cinv4_sequence(steps: Vec<GenStep>, max_revisions: usize, max_facts: usize) {
        let symbols = SymbolLibrary::builtin();
        let res_def_10k = modelled_resistor_def(&symbols, "10k");
        let res_def_22k = modelled_resistor_def(&symbols, "22k");
        let mut doc = Doc::new();
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::with_limits(&circuit, &doc, max_revisions, max_facts);

        let mut snapshots: BTreeMap<u64, EndpointSnapshot> = BTreeMap::new();
        snapshots.insert(doc.revision(), EndpointSnapshot::capture(&doc, &symbols));
        let mut des_counter = 10u32;

        for step in steps {
            let change_opt = match step {
                GenStep::Undo => doc.undo(),
                GenStep::Redo => doc.redo(),
                other => {
                    let Some(cmd) = build_cmd(
                        &doc,
                        &symbols,
                        &res_def_10k,
                        &res_def_22k,
                        other,
                        &mut des_counter,
                    ) else {
                        continue;
                    };
                    doc.apply(cmd).ok()
                }
            };
            let Some(change) = change_opt else {
                continue;
            };
            journal.update(&mut circuit, &doc, &symbols, &change);

            let cur_rev = doc.revision();
            let snap = EndpointSnapshot::capture(&doc, &symbols);

            // Check live current state against fresh build snapshot.
            let fresh_facts: Vec<Fact> = snap.facts.iter().cloned().collect();
            assert_eq!(Journal::snapshot_facts(&circuit, &doc), fresh_facts);
            // Also check `current_facts_of` on non-wire-only facts is a subset of `fresh_facts`.
            let tracked = current_facts_of(&journal);
            for f in &tracked {
                assert!(
                    snap.facts.contains(f),
                    "tracked current fact missing from fresh snapshot: {f:?}"
                );
            }

            snapshots.entry(cur_rev).or_insert(snap);
        }

        // Now verify BOTH CINV4 oracles across all retained `(r0, r1)` pairs (and truncated check).
        let base = journal.base_revision();
        let now = journal.revision();
        assert!(base <= now);

        if base > 0 {
            assert!(matches!(
                journal.since(base - 1),
                Since::Truncated { base: b, .. } if b == base
            ));
        }
        assert!(matches!(
            journal.since(now + 1),
            Since::UnknownRevision { current, .. } if current == now
        ));

        for r0 in base..=now {
            for r1 in r0..=now {
                let snap0 = snapshots.get(&r0).expect("snapshot at r0");
                let snap1 = snapshots.get(&r1).expect("snapshot at r1");

                // Oracle 1: consolidated fact diff == diff of two full snapshots.
                let expected_facts = oracle_fact_diff(snap0, snap1);
                let got_facts = journal
                    .consolidate_facts(r0, r1)
                    .expect("retained interval");
                assert_eq!(
                    got_facts, expected_facts,
                    "CINV4 fact diff mismatch on ({r0}, {r1}] (base={base}, now={now})"
                );

                // Oracle 2: classified events == independent full-snapshot oracle.
                let expected_events = oracle_classify_events(snap0, snap1);
                let Since::Delta {
                    facts,
                    events,
                    from,
                    to,
                } = journal.interval(r0, r1)
                else {
                    panic!("expected Delta for retained ({r0}, {r1}]");
                };
                assert_eq!(from, r0);
                assert_eq!(to, r1);
                assert_eq!(facts, expected_facts);
                assert_eq!(
                    events, expected_events,
                    "CINV4 event classification mismatch on ({r0}, {r1}] (base={base}, now={now})"
                );
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn cinv4_both_oracles_hold_over_t5_1_random_sequences(
            steps in prop::collection::vec(gen_step_strategy(), 1..30)
        ) {
            run_cinv4_sequence(steps, JOURNAL_MAX_REVISIONS, JOURNAL_MAX_FACTS);
        }

        #[test]
        fn cinv4_both_oracles_hold_with_ring_evictions(
            steps in prop::collection::vec(gen_step_strategy(), 8..35)
        ) {
            run_cinv4_sequence(steps, 6, 48);
        }
    }

    #[test]
    fn cinv4_edit_then_undo_in_random_batch_consolidates_to_nothing() {
        let symbols = SymbolLibrary::builtin();
        let res_def = modelled_resistor_def(&symbols, "10k");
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
        let c_mod = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: res_def.symbol,
                    at: lpt(12, 0),
                    orient: Orient::IDENTITY,
                    designator: Arc::from("R2"),
                    value: Arc::from("10k"),
                },
                local_pins: res_def.local_pins.clone(),
                local_bounds: res_def.local_bounds,
                def: PlaceDef::Embed(Arc::clone(&res_def)),
                params: Params::new(),
            })
            .unwrap();
        let r2 = match c_mod.added[..] {
            [ItemId::Part(id)] => id,
            _ => unreachable!(),
        };
        let p_r1_2 = doc.pins(r1).unwrap()[1];
        let l1 = add_label(&mut doc, p_r1_2, "N1");

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);

        let cmds = vec![
            Command::AddWires(vec![Wire {
                a: doc.pins(r1).unwrap()[1],
                b: doc.pins(r2).unwrap()[0],
            }]),
            Command::SetParam {
                part: r2,
                name: Arc::from("tc1"),
                value: Some(real_param("0.002", None)),
            },
            Command::SetText {
                item: ItemId::Label(l1),
                field: TextField::Label,
                text: Arc::from("N2"),
            },
            Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Designator,
                text: Arc::from("R9"),
            },
        ];

        for cmd in cmds {
            let r_before = doc.revision();
            let c_do = doc.apply(cmd).unwrap();
            journal.update(&mut circuit, &doc, &symbols, &c_do);
            assert!(
                !matches!(journal.since(r_before), Since::Delta { ref facts, .. } if facts.is_empty()),
                "forward edit should record non-empty facts"
            );

            let c_undo = doc.undo().unwrap();
            journal.update(&mut circuit, &doc, &symbols, &c_undo);
            let Since::Delta { facts, events, .. } = journal.since(r_before) else {
                panic!("expected Delta");
            };
            assert!(
                facts.is_empty(),
                "edit+undo facts must consolidate to empty"
            );
            assert!(
                events.is_empty(),
                "edit+undo events must consolidate to empty"
            );
        }
    }

    #[test]
    fn since_checked_enforces_lineage_and_revision_cinv5() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let _r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(0, 0),
            Orient::IDENTITY,
            "R1",
            "10k",
        );
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        assert!(journal.since_checked(&doc, doc.revision()).is_ok());

        let fork = doc.fork();
        assert!(journal.since_checked(&fork, fork.revision()).is_err());

        let ch1 = doc
            .apply(Command::AddLabel(Label {
                at: lpt(0, 0),
                text: Arc::from("VCC"),
            }))
            .unwrap();
        assert!(journal.since_checked(&doc, 0).is_err());

        journal.update(&mut circuit, &doc, &symbols, &ch1);
        let ch2 = doc
            .apply(Command::AddLabel(Label {
                at: lpt(4, 0),
                text: Arc::from("GND"),
            }))
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &ch2);
        assert_eq!(
            journal.interval(2, 1),
            Since::UnknownRevision {
                requested: 2,
                current: journal.revision(),
            }
        );
    }

    #[test]
    fn merge_rename_and_record_after_circuit_update_match_oracles() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let r1 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(0, 0),
            Orient::ROT_90,
            "R1",
            "10k",
        );
        let r2 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(8, 0),
            Orient::ROT_90,
            "R2",
            "10k",
        );
        let r3 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(16, 0),
            Orient::ROT_90,
            "R3",
            "10k",
        );
        let r4 = place_symbol(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            lpt(24, 0),
            Orient::ROT_90,
            "R4",
            "10k",
        );
        let p1 = doc.pins(r1).unwrap()[0];
        let p2 = doc.pins(r2).unwrap()[0];
        let p3 = doc.pins(r3).unwrap()[0];
        let p4 = doc.pins(r4).unwrap()[0];
        // Two 2-pin unlabelled nets: N(R1.1)={R1.1, R2.1}, N(R3.1)={R3.1, R4.1}.
        add_wire(&mut doc, p1, p2);
        add_wire(&mut doc, p3, p4);

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut scratch = SinceScratch::new();

        // 1. Rename N(R1.1) -> N(R2.1) by renaming R1 -> R9 (using `circuit.update` + `journal.record`).
        let r_before_ren = doc.revision();
        let c_ren = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Designator,
                text: Arc::from("R9"),
            })
            .unwrap();
        circuit.update(&doc, &symbols, &c_ren);
        journal.record(&circuit, &doc, &c_ren);

        match journal.since_with(r_before_ren, &mut scratch) {
            SinceView::Delta { events, .. } => {
                assert!(
                    events
                        .iter()
                        .any(|e| e.to_string() == "E rename N(R1.1) -> N(R2.1)"),
                    "expected rename event, got {events:?}"
                );
            }
            other => panic!("expected Delta, got {other:?}"),
        }

        // 2. Merge N(R2.1) and N(R3.1) into N(R2.1) via wire p2--p3.
        let r_before_merge = doc.revision();
        let c_merge = doc
            .apply(Command::AddWires(vec![Wire { a: p2, b: p3 }]))
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c_merge);

        match journal.since_with(r_before_merge, &mut scratch) {
            SinceView::Delta { events, .. } => {
                assert_eq!(events.len(), 1);
                assert_eq!(events[0].to_string(), "E merge N(R2.1) N(R3.1) -> N(R2.1)");
            }
            other => panic!("expected Delta, got {other:?}"),
        }
    }

    #[test]
    fn consolidate_packed_facts_empty_and_out_of_range_spans_do_not_panic() {
        let mut doc = Doc::new();
        let symbols = SymbolLibrary::builtin();
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);

        // Advance journal by two revisions so `entries` is non-empty at revisions 1..=2.
        let c1 = doc
            .apply(Command::AddWires(vec![Wire {
                a: lpt(0, 0),
                b: lpt(2, 0),
            }]))
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c1);
        let c2 = doc
            .apply(Command::AddWires(vec![Wire {
                a: lpt(4, 0),
                b: lpt(6, 0),
            }]))
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c2);

        let mut packed_out = Vec::new();
        let mut packed_buf = Vec::new();
        let mut heads_buf = Vec::new();
        let mut heap_buf = Vec::new();

        // Out-of-range high span where `start_rev > first_rev + entries.len()` (`first_idx > end_idx` before clamp).
        let res = journal.consolidate_packed_facts_into(
            100,
            200,
            &mut packed_out,
            &mut packed_buf,
            &mut heads_buf,
            &mut heap_buf,
        );
        assert!(res.is_none());
        assert!(packed_out.is_empty());

        // Equal span `r0 == r1`.
        let res_eq = journal.consolidate_packed_facts_into(
            1,
            1,
            &mut packed_out,
            &mut packed_buf,
            &mut heads_buf,
            &mut heap_buf,
        );
        assert!(res_eq.is_none());
        assert!(packed_out.is_empty());
    }

    /// C2.2, CD14: a preview-fork transition keeps the pre-edit lineage and journals the edit.
    #[test]
    fn c2_2_update_preview_keeps_pre_edit_lineage_and_records_the_edit() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        add_label(&mut doc, lpt(0, 0), "A");
        let before_lineage = doc.lineage();
        let before_revision = doc.revision();

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut fork = doc.fork();
        let change = fork
            .apply(Command::AddLabel(Label {
                at: lpt(4, 0),
                text: Arc::from("B"),
            }))
            .expect("add label succeeds");
        assert_ne!(fork.lineage(), before_lineage, "a fork has its own lineage");

        assert!(journal.update_preview(&mut circuit, &fork, &symbols, &change));
        assert_eq!(
            circuit.lineage(),
            before_lineage,
            "CD14: pre-edit lineage kept"
        );
        assert_eq!(journal.lineage(), before_lineage);
        assert_eq!(circuit.revision(), before_revision + 1);
        assert_eq!(journal.revision(), before_revision + 1);
        assert!(
            matches!(journal.since(before_revision), Since::Delta { from, to, .. }
                if from == before_revision && to == before_revision + 1),
            "the previewed edit is in the journal"
        );
    }

    /// C2.2: a transition that is not exactly one step is refused, so a caller never builds a
    /// delta from a rebuilt circuit.
    #[test]
    fn c2_2_update_preview_refuses_a_non_incremental_transition() {
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        add_label(&mut doc, lpt(0, 0), "A");
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut fork = doc.fork();
        add_label(&mut fork, lpt(2, 0), "B");
        let second = fork
            .apply(Command::AddLabel(Label {
                at: lpt(4, 0),
                text: Arc::from("C"),
            }))
            .expect("add label succeeds");
        assert!(!journal.update_preview(&mut circuit, &fork, &symbols, &second));

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut fork = doc.fork();
        add_label(&mut fork, lpt(2, 0), "B");
        let skip = fork
            .apply(Command::AddLabel(Label {
                at: lpt(4, 0),
                text: Arc::from("C"),
            }))
            .expect("add label succeeds");
        assert!(!circuit.update_preview(&fork, &symbols, &skip));
    }

    /// C2.2, CINV7: frozen since-pages rendered at a small budget concatenate to the rows of
    /// one unpaged render of the same delta.
    #[test]
    fn c2_2_render_since_structured_pages_reassemble_the_delta() {
        let symbols = SymbolLibrary::builtin();
        let doc = Doc::new();
        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let mut fork = doc.fork();
        let labels: Vec<Command> = (0..120)
            .map(|i| {
                Command::AddLabel(Label {
                    at: lpt(i % 20, i / 20),
                    text: Arc::from(format!("N{i}\"\\→").as_str()),
                })
            })
            .collect();
        let change = fork
            .apply(Command::Batch(labels))
            .expect("add labels succeeds");
        assert!(journal.update_preview(&mut circuit, &fork, &symbols, &change));

        let mut scratch = crate::RenderScratch::new();
        let whole = circuit
            .render_since_structured(
                &journal,
                doc.revision(),
                crate::Format::Json,
                None,
                crate::MAX_BUDGET_BYTES * 64,
                &mut scratch,
            )
            .expect("renders")
            .expect("a delta");
        assert!(
            whole.elided.is_none(),
            "the large budget holds the whole delta"
        );

        let mut rows = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            let page = circuit
                .render_since_structured(
                    &journal,
                    doc.revision(),
                    crate::Format::Json,
                    cursor.as_deref(),
                    2_048,
                    &mut scratch,
                )
                .expect("renders")
                .expect("a page");
            assert!(
                serde_json::to_vec(&page).unwrap().len() <= 2_048,
                "page within budget"
            );
            rows.extend(page.rows.clone().unwrap_or_default());
            pages += 1;
            assert!(pages < 500, "paging terminates");
            match page.elided {
                Some(e) => cursor = Some(e.next),
                None => break,
            }
        }
        assert!(pages > 1, "the small budget pages the delta");
        assert_eq!(
            rows,
            whole.rows.unwrap(),
            "CINV7: pages reassemble the delta"
        );
    }
}
