//! `lines/1` (`CK9`) and JSON (`CD7`, `CD10`) view rendering, `CK10`/`CK15` byte-budget
//! allocation, record splitting, elision cursors, and strict `CK9` parser (`CINV7`, `CINV9`).

use std::{borrow::Cow, fmt::Write as _};

use omnia_doc::Doc;
use omnia_symbols::SymbolLibrary;
use serde::{Deserialize, Serialize};

use crate::{
    graph::{Circuit, NetRow, PartRow, PinRow},
    journal::{Journal, JournalEvent, SinceScratch, SinceView},
    keys::{CircuitKey, push_ck9_field, write_ck9_quoted},
    stream,
};

use super::view::{
    Entity, Format, INLINE_MEMBER_LIMIT, MAX_BUDGET_BYTES, MAX_VIEWS_PER_REQUEST, MIN_BUDGET_BYTES,
    MIN_VIEW_SHARE_BYTES, RenderBudget, Rendered, STRING_TRUNCATE_THRESHOLD, ViewContext,
    ViewError, ViewRequest, ViewSpec,
    check::{CheckNetEvidenceJson, CheckRowJson, ResolvedCheck, eval_share_net, resolve_check},
    cursor::{CursorEntity, CursorPayload, CursorTarget, TextTarget},
    findings::{
        FindingItem, FindingRowJson, collect_filtered_findings_indices_with, evidence_tier_str,
        resolve_finding_filter,
    },
    focus::{
        FocusRowJson, FocusScratch, FocusStep, collect_focus_steps_with, resolve_focus_root,
        validate_focus_depth,
    },
    handle::{json_encoded_string_len, parse_ck9_field_prefix, parse_ck9_quoted_prefix},
    net::{
        NetMemberJson, NetRowJson, build_member_json_with, format_member_pin_token, net_kind_str,
        resolve_net_handle,
    },
    net_by_cd18_rank, net_cd18_rank,
    outline::{
        PartRowJson, PinNetJson, TextTruncationJson, cmp_part_outline_order,
        format_net_key_bounded_into, format_net_name_budgeted, format_part_outline_line,
        part_symbol_name,
    },
    path::{
        GraphNode, PathScratch, PathStepJson, resolve_path_endpoint, shortest_non_hub_path_with,
    },
    since::{
        NetEndpointJson, SINCE_LINES_TOKEN_CAP, SinceLineToken, SinceRowJson,
        build_since_json_frags, build_since_line_tokens_with, event_all_strings_within,
        event_to_json_with, query_since_with,
    },
    summary::{SummaryRowJson, SummaryScratch, collect_summary_into},
    text::{
        TextTruncation, fit_document_string_cow, fit_document_string_into, parse_and_resolve_text,
        resolve_text_target, slice_text_page, split_utf8_chunks, write_ck9_possibly_truncated,
    },
};

const OUTER_ENVELOPE_RESERVE: usize = 96;
const VIEW_WRAPPER_RESERVE: usize = 88;
const PER_VIEW_ELISION_RESERVE: usize = 240;

/// Structured counts object per rendered view (section 9.3, `CD10`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ViewCountsJson {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nets: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hubs: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rails: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hops: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier0: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier1: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier2: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier3: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<usize>,
}

/// Elision metadata `{count, next}` on a budgeted view page (`CD8`, `CK15`, section 9.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElidedInfo {
    pub count: usize,
    pub next: String,
}

/// JSON row inside a rendered JSON view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ViewRowJson {
    Focus(FocusRowJson),
    Path(PathStepJson),
    Part(PartRowJson),
    Net(NetRowJson),
    Since(SinceRowJson),
    Finding(FindingRowJson),
    Check(CheckRowJson),
    Summary(SummaryRowJson),
    Text(TextSliceRowJson),
}

/// JSON row for the `text` view (`CK15`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSliceRowJson {
    pub kind: Cow<'static, str>,
    pub handle: String,
    pub offset: usize,
    pub total_bytes: usize,
    pub text: String,
}

/// Single rendered view (`CD10`, section 9.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedView {
    pub view: String,
    pub revision: u64,
    pub counts: ViewCountsJson,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elided: Option<ElidedInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<ViewRowJson>>,
}

/// Full structured rendered document (`CD10`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RenderedDocument {
    pub views: Vec<RenderedView>,
}

/// Zero-allocation byte-counting `Write` sink for measuring JSON payload sizes (`CINV6`).
struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    #[inline]
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Output-object and string/vector free lists shared across [`RenderScratch`] passes (`CINV6`).
///
/// Recycled vectors are drained via `.pop()` so LIFO `take_*` calls return buffers in the same
/// order (and with identical capacities) across repeated warm passes.
#[derive(Debug, Clone, Default)]
pub(crate) struct ScratchPool {
    strings: Vec<String>,
    lines_vecs: Vec<Vec<String>>,
    rows_vecs: Vec<Vec<ViewRowJson>>,
    pin_net_vecs: Vec<Vec<PinNetJson>>,
    member_vecs: Vec<Vec<NetMemberJson>>,
    trunc_vecs: Vec<Vec<TextTruncationJson>>,
    since_ep_vecs: Vec<Vec<NetEndpointJson>>,
    check_ev_vecs: Vec<Vec<CheckNetEvidenceJson>>,
}

impl ScratchPool {
    #[inline]
    pub(crate) fn take_string(&mut self) -> String {
        // Keep >= 512B buffers reserved for large step/pin lines and prefer >= 128B buffers for
        // headers/cursors so small < 128B recycled strings don't reallocate on cursor encoding.
        if let Some(pos) = self
            .strings
            .iter()
            .rposition(|s| s.capacity() >= 128 && s.capacity() < 512)
            .or_else(|| self.strings.iter().rposition(|s| s.capacity() < 512))
        {
            let mut s = self.strings.swap_remove(pos);
            s.clear();
            s
        } else if let Some(mut s) = self.strings.pop() {
            s.clear();
            s
        } else {
            String::with_capacity(128)
        }
    }

    #[inline]
    pub(crate) fn clone_str(&mut self, src: &str) -> String {
        let pos = if src.len() < 512 {
            self.strings
                .iter()
                .rposition(|s| s.capacity() >= src.len() && s.capacity() < 512)
                .or_else(|| self.strings.iter().rposition(|s| s.capacity() >= src.len()))
        } else {
            self.strings.iter().rposition(|s| s.capacity() >= src.len())
        };
        let mut s = if let Some(idx) = pos {
            let mut pooled = self.strings.swap_remove(idx);
            pooled.clear();
            pooled
        } else if let Some(mut pooled) = self.strings.pop() {
            pooled.clear();
            pooled
        } else {
            String::with_capacity(src.len().max(128))
        };
        s.push_str(src);
        s
    }

    #[inline]
    pub(crate) fn recycle_string(&mut self, mut s: String) {
        s.clear();
        self.strings.push(s);
    }

    #[inline]
    pub(crate) fn take_lines_vec(&mut self) -> Vec<String> {
        if let Some(mut v) = self.lines_vecs.pop() {
            v.clear();
            v
        } else {
            Vec::new()
        }
    }

    #[inline]
    pub(crate) fn recycle_lines_vec(&mut self, mut v: Vec<String>) {
        while let Some(s) = v.pop() {
            self.recycle_string(s);
        }
        self.lines_vecs.push(v);
    }

    #[inline]
    pub(crate) fn take_rows_vec(&mut self) -> Vec<ViewRowJson> {
        if let Some(mut v) = self.rows_vecs.pop() {
            v.clear();
            v
        } else {
            Vec::new()
        }
    }

    #[inline]
    pub(crate) fn take_pin_net_vec(&mut self) -> Vec<PinNetJson> {
        if let Some(mut v) = self.pin_net_vecs.pop() {
            v.clear();
            v
        } else {
            Vec::new()
        }
    }

    #[inline]
    pub(crate) fn take_member_vec(&mut self) -> Vec<NetMemberJson> {
        self.take_member_vec_min_cap(0)
    }

    #[inline]
    pub(crate) fn take_member_vec_min_cap(&mut self, min_cap: usize) -> Vec<NetMemberJson> {
        let pos = if min_cap > 0 {
            self.member_vecs
                .iter()
                .rposition(|v| v.capacity() >= min_cap)
        } else {
            self.member_vecs.iter().rposition(|v| v.capacity() == 0)
        };
        let mut v = if let Some(idx) = pos {
            self.member_vecs.swap_remove(idx)
        } else if min_cap == 0 && !self.member_vecs.is_empty() {
            Vec::new()
        } else {
            self.member_vecs.pop().unwrap_or_default()
        };
        v.clear();
        v
    }

    #[inline]
    pub(crate) fn take_trunc_vec(&mut self) -> Vec<TextTruncationJson> {
        if let Some(mut v) = self.trunc_vecs.pop() {
            v.clear();
            v
        } else {
            Vec::new()
        }
    }

    #[inline]
    pub(crate) fn recycle_trunc_vec(&mut self, mut v: Vec<TextTruncationJson>) {
        while let Some(t) = v.pop() {
            self.recycle_string(t.handle);
        }
        self.trunc_vecs.push(v);
    }

    #[inline]
    pub(crate) fn take_ep_vec(&mut self) -> Vec<NetEndpointJson> {
        if let Some(mut v) = self.since_ep_vecs.pop() {
            v.clear();
            v
        } else {
            Vec::new()
        }
    }

    #[inline]
    pub(crate) fn recycle_ep(&mut self, ep: NetEndpointJson) {
        self.recycle_string(ep.key);
        self.recycle_string(ep.name);
    }

    #[inline]
    pub(crate) fn recycle_ep_vec(&mut self, mut v: Vec<NetEndpointJson>) {
        while let Some(ep) = v.pop() {
            self.recycle_ep(ep);
        }
        self.since_ep_vecs.push(v);
    }

    #[inline]
    pub(crate) fn take_check_ev_vec(&mut self) -> Vec<CheckNetEvidenceJson> {
        if let Some(mut v) = self.check_ev_vecs.pop() {
            v.clear();
            v
        } else {
            Vec::new()
        }
    }

    #[inline]
    pub(crate) fn recycle_part_row(&mut self, mut p: PartRowJson) {
        self.recycle_string(p.id);
        if let Some(k) = p.key {
            self.recycle_string(k);
        }
        self.recycle_string(p.designator);
        self.recycle_string(p.symbol);
        self.recycle_string(p.value);
        while let Some(pn) = p.pins.pop() {
            self.recycle_string(pn.pin);
            self.recycle_string(pn.net);
            self.recycle_string(pn.net_key);
            self.recycle_trunc_vec(pn.text_handles);
        }
        self.pin_net_vecs.push(p.pins);
        self.recycle_trunc_vec(p.text_handles);
    }

    #[inline]
    pub(crate) fn recycle_net_member(&mut self, m: NetMemberJson) {
        self.recycle_string(m.handle);
        self.recycle_string(m.part);
        self.recycle_string(m.designator);
        self.recycle_string(m.pin);
        self.recycle_trunc_vec(m.text_handles);
    }

    #[inline]
    pub(crate) fn recycle_member_vec(&mut self, mut v: Vec<NetMemberJson>) {
        while let Some(m) = v.pop() {
            self.recycle_net_member(m);
        }
        self.member_vecs.push(v);
    }

    fn recycle_since_row(&mut self, row: SinceRowJson) {
        match row {
            SinceRowJson::Truncated { message, .. } => self.recycle_string(message),
            SinceRowJson::Split {
                key,
                from,
                to,
                text_handles,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_ep(from);
                self.recycle_ep_vec(to);
                self.recycle_trunc_vec(text_handles);
            }
            SinceRowJson::Merge {
                key,
                from,
                to,
                text_handles,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_ep_vec(from);
                self.recycle_ep(to);
                self.recycle_trunc_vec(text_handles);
            }
            SinceRowJson::Rename {
                key,
                from,
                to,
                text_handles,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_ep(from);
                self.recycle_ep(to);
                self.recycle_trunc_vec(text_handles);
            }
            SinceRowJson::Move {
                key,
                member,
                from,
                to,
                text_handles,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(member);
                self.recycle_ep(from);
                self.recycle_ep(to);
                self.recycle_trunc_vec(text_handles);
            }
            SinceRowJson::Value {
                key,
                part,
                designator,
                from,
                to,
                text_handles,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(part);
                self.recycle_string(designator);
                self.recycle_string(from);
                self.recycle_string(to);
                self.recycle_trunc_vec(text_handles);
            }
            SinceRowJson::Param {
                key,
                part,
                designator,
                name,
                from,
                to,
                text_handles,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(part);
                self.recycle_string(designator);
                self.recycle_string(name);
                if let Some(f) = from {
                    self.recycle_string(f);
                }
                if let Some(t) = to {
                    self.recycle_string(t);
                }
                self.recycle_trunc_vec(text_handles);
            }
            SinceRowJson::Def {
                key,
                part,
                designator,
                from_source_id,
                to_source_id,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(part);
                self.recycle_string(designator);
                self.recycle_string(from_source_id);
                self.recycle_string(to_source_id);
            }
            SinceRowJson::Designator {
                key,
                part,
                from,
                to,
                text_handles,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(part);
                self.recycle_string(from);
                self.recycle_string(to);
                self.recycle_trunc_vec(text_handles);
            }
            SinceRowJson::Label {
                key,
                label,
                from,
                to,
                text_handles,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(label);
                self.recycle_string(from);
                self.recycle_string(to);
                self.recycle_trunc_vec(text_handles);
            }
            SinceRowJson::AddPart {
                key,
                part,
                designator,
                value,
                text_handles,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(part);
                self.recycle_string(designator);
                self.recycle_string(value);
                self.recycle_trunc_vec(text_handles);
            }
            SinceRowJson::RemovePart {
                key,
                part,
                designator,
                value,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(part);
                self.recycle_string(designator);
                self.recycle_string(value);
            }
            SinceRowJson::AddLabel {
                key,
                label,
                text,
                net,
                text_handles,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(label);
                self.recycle_string(text);
                if let Some(n) = net {
                    self.recycle_ep(n);
                }
                self.recycle_trunc_vec(text_handles);
            }
            SinceRowJson::RemoveLabel {
                key,
                label,
                text,
                net,
                ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(label);
                self.recycle_string(text);
                if let Some(n) = net {
                    self.recycle_ep(n);
                }
            }
            SinceRowJson::Finding {
                key, id, handles, ..
            } => {
                if let Some(k) = key {
                    self.recycle_string(k);
                }
                self.recycle_string(id);
                self.recycle_lines_vec(handles);
            }
        }
    }

    fn recycle_row(&mut self, row: ViewRowJson) {
        match row {
            ViewRowJson::Focus(FocusRowJson::Part(p))
            | ViewRowJson::Path(PathStepJson::Part(p)) => {
                self.recycle_part_row(p);
            }
            ViewRowJson::Part(p) => self.recycle_part_row(p),
            ViewRowJson::Focus(FocusRowJson::Net {
                key,
                name,
                summary,
                members,
                text_handles,
                ..
            }) => {
                self.recycle_string(key);
                self.recycle_string(name);
                self.recycle_string(summary);
                self.recycle_member_vec(members);
                self.recycle_trunc_vec(text_handles);
            }
            ViewRowJson::Path(PathStepJson::Net { key, name, .. }) => {
                self.recycle_string(key);
                self.recycle_string(name);
            }
            ViewRowJson::Net(n) => {
                self.recycle_string(n.key);
                self.recycle_string(n.name);
                self.recycle_lines_vec(n.aliases);
                self.recycle_member_vec(n.members);
                self.recycle_trunc_vec(n.text_handles);
            }
            ViewRowJson::Since(s) => self.recycle_since_row(s),
            ViewRowJson::Finding(f) => {
                if let Some(k) = f.key {
                    self.recycle_string(k);
                }
                self.recycle_string(f.id);
                self.recycle_string(f.evidence);
                self.recycle_lines_vec(f.handles);
            }
            ViewRowJson::Check(mut c) => {
                if let Some(k) = c.key {
                    self.recycle_string(k);
                }
                self.recycle_string(c.left);
                self.recycle_string(c.right);
                while let Some(ev) = c.evidence_nets.pop() {
                    self.recycle_string(ev.name);
                    self.recycle_string(ev.key);
                }
                self.check_ev_vecs.push(c.evidence_nets);
            }
            ViewRowJson::Summary(SummaryRowJson::Rail { name, key, .. })
            | ViewRowJson::Summary(SummaryRowJson::TopNet { name, key, .. }) => {
                self.recycle_string(name);
                self.recycle_string(key);
            }
            ViewRowJson::Summary(SummaryRowJson::FindingSummary { .. }) => {}
            ViewRowJson::Text(t) => {
                self.recycle_string(t.handle);
                self.recycle_string(t.text);
            }
        }
    }

    pub(crate) fn recycle_doc(&mut self, doc: &mut RenderedDocument) {
        while let Some(mut v) = doc.views.pop() {
            self.recycle_string(v.view);
            if let Some(el) = v.elided {
                self.recycle_string(el.next);
            }
            if let Some(lines) = v.lines.take() {
                self.recycle_lines_vec(lines);
            }
            if let Some(mut rows) = v.rows.take() {
                while let Some(row) = rows.pop() {
                    self.recycle_row(row);
                }
                self.rows_vecs.push(rows);
            }
        }
    }
}

/// Caller-owned reusable scratch buffers for zero-allocation warm view queries and rendering
/// (`CB9`, `CINV6`, section 12).
#[derive(Debug)]
pub struct RenderScratch {
    pub(crate) pool: ScratchPool,
    doc: RenderedDocument,
    prepared: Vec<PreparedView>,
    since: SinceScratch,
    since_line_tokens: Vec<SinceLineToken>,
    focus: FocusScratch,
    focus_steps: Vec<FocusStep>,
    path: PathScratch,
    path_steps: Vec<GraphNode>,
    summary: SummaryScratch,
    summary_entries: Vec<SummaryEntry>,
    finding_indices: Vec<usize>,
    finding_pieces: Vec<FindingPiece>,
    part_order: Vec<PartRow>,
    part_frags: Vec<(usize, usize)>,
    pin_buf: Vec<PinRow>,
    net_members_buf: Vec<NetMemberJson>,
    net_aliases_buf: Vec<String>,
    net_alias_truncs: Vec<Option<TextTruncation>>,
    net_base_truncs: Vec<TextTruncationJson>,
    net_probe_truncs: Vec<TextTruncationJson>,
    net_item_indices: Vec<usize>,
    check_ev_nets: Vec<(&'static str, NetRow)>,
    check_all_ev: Vec<CheckNetEvidenceJson>,
    row_scratch: Vec<u8>,
    cursor_raw: Vec<u8>,
    work_str: String,
    work_str2: String,
    work_str3: String,
}

impl Default for RenderScratch {
    fn default() -> Self {
        Self {
            pool: ScratchPool::default(),
            doc: RenderedDocument::default(),
            prepared: Vec::new(),
            since: SinceScratch::new(),
            since_line_tokens: Vec::new(),
            focus: FocusScratch::default(),
            focus_steps: Vec::new(),
            path: PathScratch::default(),
            path_steps: Vec::new(),
            summary: SummaryScratch::default(),
            summary_entries: Vec::new(),
            finding_indices: Vec::new(),
            finding_pieces: Vec::new(),
            part_order: Vec::new(),
            part_frags: Vec::new(),
            pin_buf: Vec::new(),
            net_members_buf: Vec::new(),
            net_aliases_buf: Vec::new(),
            net_alias_truncs: Vec::new(),
            net_base_truncs: Vec::new(),
            net_probe_truncs: Vec::new(),
            net_item_indices: Vec::new(),
            check_ev_nets: Vec::new(),
            check_all_ev: Vec::new(),
            row_scratch: Vec::with_capacity(512),
            cursor_raw: Vec::with_capacity(44),
            work_str: String::with_capacity(128),
            work_str2: String::with_capacity(64),
            work_str3: String::with_capacity(64),
        }
    }
}

impl RenderScratch {
    /// Creates an empty [`RenderScratch`] buffer set (`CINV6`).
    pub fn new() -> Self {
        Self::default()
    }
}

/// Resolved effective request budget (`CK10`, `CK15`).
pub(crate) fn resolve_effective_budget(budget: RenderBudget) -> Result<usize, ViewError> {
    match budget {
        RenderBudget::Unlimited => Ok(usize::MAX),
        RenderBudget::BytesWithEnvelope {
            bytes,
            envelope_reserve,
        } => {
            if envelope_reserve > crate::view::MAX_ENVELOPE_RESERVE {
                return Err(ViewError::EnvelopeReserveTooLarge {
                    reserve: envelope_reserve,
                    max: crate::view::MAX_ENVELOPE_RESERVE,
                });
            }
            resolve_effective_budget(RenderBudget::Bytes(bytes))
                .map(|total| total - envelope_reserve)
        }
        RenderBudget::Bytes(b) => {
            if b > MAX_BUDGET_BYTES {
                return Err(ViewError::BudgetExceeded {
                    requested: b,
                    max: MAX_BUDGET_BYTES,
                });
            }
            Ok(b.max(MIN_BUDGET_BYTES))
        }
    }
}

/// Validated, pre-resolved view job ready for budget allocation and rendering.
#[derive(Debug)]
enum PreparedView {
    Summary {
        item_pos: usize,
    },
    Outline {
        limit: Option<usize>,
        part_pos: usize,
        pin_pos: usize,
    },
    Net {
        net_row: NetRow,
        alias_pos: usize,
        member_pos: usize,
        include_header: bool,
    },
    Focus {
        root: Entity,
        depth: u8,
        step_pos: usize,
        sub_pos: usize,
    },
    Since {
        from_rev: u64,
        event_pos: usize,
        sub_pos: usize,
    },
    Findings {
        tier: Option<u8>,
        handle: Option<Entity>,
        finding_pos: usize,
        sub_pos: usize,
    },
    Path {
        from: Entity,
        to: Entity,
        step_pos: usize,
        sub_pos: usize,
    },
    Check {
        resolved: ResolvedCheck,
        step_pos: usize,
    },
    Text {
        target: TextTarget,
        offset: usize,
    },
    /// A view rendered outside the circuit (`ViewSpec::Fixed`), placed by the share loop.
    Fixed,
}

impl PreparedView {
    fn name(&self) -> &'static str {
        match self {
            Self::Summary { .. } => "summary",
            Self::Outline { .. } => "outline",
            Self::Net { .. } => "net",
            Self::Focus { .. } => "focus",
            Self::Since { .. } => "since",
            Self::Findings { .. } => "findings",
            Self::Path { .. } => "path",
            Self::Check { .. } => "check",
            Self::Text { .. } => "text",
            Self::Fixed => "fixed",
        }
    }

    fn initial_cursor_into(&self, circuit: &Circuit, raw: &mut Vec<u8>, out: &mut String) {
        let target = match self {
            Self::Summary { item_pos } => CursorTarget::Summary {
                item_pos: *item_pos as u32,
            },
            Self::Outline {
                limit,
                part_pos,
                pin_pos,
            } => CursorTarget::Outline {
                limit: limit.map(|l| l.min(u32::MAX as usize) as u32),
                part_pos: *part_pos as u32,
                pin_pos: *pin_pos as u32,
            },
            Self::Net {
                net_row,
                alias_pos,
                member_pos,
                include_header,
            } => CursorTarget::Net {
                net_rank: net_cd18_rank(circuit, *net_row),
                alias_pos: *alias_pos as u32,
                member_pos: *member_pos as u32,
                include_header: *include_header,
            },
            Self::Focus {
                root,
                depth,
                step_pos,
                sub_pos,
            } => CursorTarget::Focus {
                root: CursorEntity::from_entity(circuit, *root),
                depth: *depth,
                step_pos: *step_pos as u32,
                sub_pos: *sub_pos as u32,
            },
            Self::Since {
                from_rev,
                event_pos,
                sub_pos,
            } => CursorTarget::Since {
                from_rev: *from_rev,
                event_pos: *event_pos as u32,
                sub_pos: *sub_pos as u32,
            },
            Self::Findings {
                tier,
                handle,
                finding_pos,
                sub_pos,
            } => CursorTarget::Findings {
                tier: *tier,
                handle: handle.map(|e| CursorEntity::from_entity(circuit, e)),
                finding_pos: *finding_pos as u32,
                sub_pos: *sub_pos as u32,
            },
            Self::Path {
                from,
                to,
                step_pos,
                sub_pos,
            } => CursorTarget::Path {
                from: CursorEntity::from_entity(circuit, *from),
                to: CursorEntity::from_entity(circuit, *to),
                step_pos: *step_pos as u32,
                sub_pos: *sub_pos as u32,
            },
            Self::Check { resolved, step_pos } => match resolved {
                ResolvedCheck::PinOnNet {
                    pin, target_net, ..
                } => CursorTarget::CheckPinOnNet {
                    part: circuit.pin_part_id(*pin),
                    pin: circuit.pin_index(*pin),
                    net_rank: net_cd18_rank(circuit, *target_net),
                    step_pos: *step_pos as u32,
                },
                ResolvedCheck::ShareNet { a, b, .. } => CursorTarget::CheckShareNet {
                    a: CursorEntity::from_entity(circuit, *a),
                    b: CursorEntity::from_entity(circuit, *b),
                    step_pos: *step_pos as u32,
                },
            },
            Self::Text { target, offset } => CursorTarget::Text {
                target: *target,
                byte_offset: *offset as u32,
            },
            // A fixed view carries its own stub, so the share loop never asks it for a cursor.
            Self::Fixed => return,
        };
        CursorPayload::new(circuit, target).encode_into(raw, out);
    }
}

fn prepare_view(
    ctx: &RenderEnv<'_>,
    spec: &ViewSpec,
    cursor_raw: &mut Vec<u8>,
) -> Result<PreparedView, ViewError> {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    match spec {
        ViewSpec::Outline { limit } => Ok(PreparedView::Outline {
            limit: *limit,
            part_pos: 0,
            pin_pos: 0,
        }),
        ViewSpec::Net { name } => {
            let net_row = resolve_net_handle(circuit, name)?;
            Ok(PreparedView::Net {
                net_row,
                alias_pos: 0,
                member_pos: 0,
                include_header: true,
            })
        }
        ViewSpec::Focus { at, depth } => {
            let d = validate_focus_depth(*depth)?;
            let root = resolve_focus_root(circuit, at)?;
            Ok(PreparedView::Focus {
                root,
                depth: d,
                step_pos: 0,
                sub_pos: 0,
            })
        }
        ViewSpec::Since { revision } => {
            if *revision > circuit.revision() {
                return Err(ViewError::UnknownRevision {
                    requested: *revision,
                    current: circuit.revision(),
                });
            }
            Ok(PreparedView::Since {
                from_rev: *revision,
                event_pos: 0,
                sub_pos: 0,
            })
        }
        ViewSpec::Findings { tier, handle } => {
            let ent = resolve_finding_filter(circuit, doc, handle.as_deref())?;
            Ok(PreparedView::Findings {
                tier: *tier,
                handle: ent,
                finding_pos: 0,
                sub_pos: 0,
            })
        }
        ViewSpec::Path { from, to } => {
            let from_e = resolve_path_endpoint(circuit, from)?;
            let to_e = resolve_path_endpoint(circuit, to)?;
            Ok(PreparedView::Path {
                from: from_e,
                to: to_e,
                step_pos: 0,
                sub_pos: 0,
            })
        }
        ViewSpec::Check(query) => {
            let resolved = resolve_check(circuit, query)?;
            Ok(PreparedView::Check {
                resolved,
                step_pos: 0,
            })
        }
        ViewSpec::Text { of, cursor } => {
            let (target, _) = parse_and_resolve_text(circuit, doc, of)?;
            let offset = if let Some(tok) = cursor {
                let decoded = CursorPayload::decode_checked_with_buf(circuit, tok, cursor_raw)?;
                match decoded.target {
                    CursorTarget::Text {
                        target: ct,
                        byte_offset,
                    } if ct == target => byte_offset as usize,
                    _ => {
                        return Err(ViewError::InvalidCursor {
                            reason: "text cursor does not match requested handle",
                        });
                    }
                }
            } else {
                0
            };
            Ok(PreparedView::Text { target, offset })
        }
        ViewSpec::Cursor { cursor } => {
            let decoded = CursorPayload::decode_checked_with_buf(circuit, cursor, cursor_raw)?;
            prepared_from_cursor(circuit, decoded.target)
        }
        ViewSpec::Fixed { .. } => Ok(PreparedView::Fixed),
    }
}

fn prepared_from_cursor(
    circuit: &Circuit,
    target: CursorTarget,
) -> Result<PreparedView, ViewError> {
    match target {
        CursorTarget::Outline {
            limit,
            part_pos,
            pin_pos,
        } => Ok(PreparedView::Outline {
            limit: limit.map(|l| l as usize),
            part_pos: part_pos as usize,
            pin_pos: pin_pos as usize,
        }),
        CursorTarget::Net {
            net_rank,
            alias_pos,
            member_pos,
            include_header,
        } => {
            let net_row = net_by_cd18_rank(circuit, net_rank).ok_or(ViewError::InvalidCursor {
                reason: "net rank out of range",
            })?;
            Ok(PreparedView::Net {
                net_row,
                alias_pos: alias_pos as usize,
                member_pos: member_pos as usize,
                include_header,
            })
        }
        CursorTarget::Focus {
            root,
            depth,
            step_pos,
            sub_pos,
        } => {
            let entity = root.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                reason: "focus entity missing",
            })?;
            Ok(PreparedView::Focus {
                root: entity,
                depth,
                step_pos: step_pos as usize,
                sub_pos: sub_pos as usize,
            })
        }
        CursorTarget::Since {
            from_rev,
            event_pos,
            sub_pos,
        } => Ok(PreparedView::Since {
            from_rev,
            event_pos: event_pos as usize,
            sub_pos: sub_pos as usize,
        }),
        CursorTarget::Findings {
            tier,
            handle,
            finding_pos,
            sub_pos,
        } => {
            let ent = match handle {
                Some(ce) => Some(ce.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                    reason: "findings handle entity missing",
                })?),
                None => None,
            };
            Ok(PreparedView::Findings {
                tier,
                handle: ent,
                finding_pos: finding_pos as usize,
                sub_pos: sub_pos as usize,
            })
        }
        CursorTarget::Path {
            from,
            to,
            step_pos,
            sub_pos,
        } => {
            let fe = from.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                reason: "path from entity missing",
            })?;
            let te = to.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                reason: "path to entity missing",
            })?;
            Ok(PreparedView::Path {
                from: fe,
                to: te,
                step_pos: step_pos as usize,
                sub_pos: sub_pos as usize,
            })
        }
        CursorTarget::CheckPinOnNet {
            part,
            pin,
            net_rank,
            step_pos,
        } => {
            let pin_row = circuit.pin_row(part, pin).ok_or(ViewError::InvalidCursor {
                reason: "check pin missing",
            })?;
            let target_net =
                net_by_cd18_rank(circuit, net_rank).ok_or(ViewError::InvalidCursor {
                    reason: "check net rank out of range",
                })?;
            let pin_net = circuit.pin_net_row(pin_row);
            Ok(PreparedView::Check {
                resolved: ResolvedCheck::PinOnNet {
                    pin: pin_row,
                    pin_net,
                    target_net,
                    matched: pin_net == target_net,
                },
                step_pos: step_pos as usize,
            })
        }
        CursorTarget::CheckShareNet { a, b, step_pos } => {
            let ea = a.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                reason: "check entity missing",
            })?;
            let eb = b.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                reason: "check entity missing",
            })?;
            Ok(PreparedView::Check {
                resolved: eval_share_net(circuit, ea, eb),
                step_pos: step_pos as usize,
            })
        }
        CursorTarget::Summary { item_pos } => Ok(PreparedView::Summary {
            item_pos: item_pos as usize,
        }),
        CursorTarget::Text {
            target,
            byte_offset,
        } => Ok(PreparedView::Text {
            target,
            offset: byte_offset as usize,
        }),
    }
}

struct RenderEnv<'a> {
    circuit: &'a Circuit,
    doc: &'a Doc,
    symbols: &'a SymbolLibrary,
    journal: Option<&'a Journal>,
    findings: &'a [FindingItem],
    outline_cache: Option<&'a mut crate::view::OutlineCache>,
}

fn write_rendered_doc_bytes(
    doc_doc: &RenderedDocument,
    format: Format,
    out: &mut Vec<u8>,
) -> Rendered {
    out.clear();
    let mut any_elided = false;
    for v in &doc_doc.views {
        if v.elided.is_some() {
            any_elided = true;
        }
    }

    match format {
        Format::Lines => {
            let mut first = true;
            for v in &doc_doc.views {
                if let Some(lines) = &v.lines {
                    for line in lines {
                        if !first {
                            out.push(b'\n');
                        }
                        first = false;
                        out.extend_from_slice(line.as_bytes());
                    }
                }
            }
            let mut counter = ByteCounter(0);
            serde_json::to_writer(&mut counter, doc_doc).expect("JSON serialization cannot fail");
            Rendered {
                views: doc_doc.views.len() as u8,
                elided: any_elided,
                bytes: out.len(),
                json_channel_bytes: counter.0,
            }
        }
        Format::Json => {
            serde_json::to_writer(&mut *out, doc_doc).expect("JSON serialization cannot fail");
            Rendered {
                views: doc_doc.views.len() as u8,
                elided: any_elided,
                bytes: out.len(),
                json_channel_bytes: out.len(),
            }
        }
    }
}

/// Serves a request for just the whole-sheet JSON `outline` under no byte budget without
/// building owned rows (`CB6`). Returns `None` for any other request, or when a long string needs
/// the general renderer.
fn try_whole_outline_json(
    ctx: &mut ViewContext<'_>,
    req: &ViewRequest,
    out: &mut Vec<u8>,
) -> Option<Rendered> {
    if req.format != Format::Json || req.budget != RenderBudget::Unlimited {
        return None;
    }
    let [ViewSpec::Outline { limit }] = req.views.as_slice() else {
        return None;
    };
    let total = ctx.circuit.part_count();
    if limit.is_some_and(|limit| limit < total) {
        return None;
    }
    let cached = ctx.outline_cache.as_deref().filter(|cache| {
        cache.lineage() == ctx.circuit.lineage() && cache.revision() == ctx.circuit.revision()
    });
    // Without a current cache the general renderer sorts the parts.
    let order = cached?.ordered_parts();
    if !stream::write_whole_outline_json(ctx.circuit, ctx.symbols, order, out) {
        return None;
    }
    Some(Rendered {
        views: 1,
        elided: false,
        bytes: out.len(),
        json_channel_bytes: out.len(),
    })
}

pub(crate) fn render_views_inner(
    ctx: &mut ViewContext<'_>,
    req: &ViewRequest,
    out: &mut Vec<u8>,
) -> Result<Rendered, ViewError> {
    ctx.check_fresh()?;
    if let Some(rendered) = try_whole_outline_json(ctx, req, out) {
        return Ok(rendered);
    }
    if let Some(scratch) = ctx.scratch.take() {
        let mut env = RenderEnv {
            circuit: ctx.circuit,
            doc: ctx.doc,
            symbols: ctx.symbols,
            journal: ctx.journal,
            findings: ctx.findings,
            outline_cache: ctx.outline_cache.as_deref_mut(),
        };
        let r = render_views_into_scratch(&mut env, req, scratch);
        let rendered = r.map(|()| write_rendered_doc_bytes(&scratch.doc, req.format, out));
        scratch.pool.recycle_doc(&mut scratch.doc);
        ctx.scratch = Some(scratch);
        rendered
    } else {
        let mut scratch = RenderScratch::new();
        let mut env = RenderEnv {
            circuit: ctx.circuit,
            doc: ctx.doc,
            symbols: ctx.symbols,
            journal: ctx.journal,
            findings: ctx.findings,
            outline_cache: ctx.outline_cache.as_deref_mut(),
        };
        render_views_into_scratch(&mut env, req, &mut scratch)?;
        Ok(write_rendered_doc_bytes(&scratch.doc, req.format, out))
    }
}

pub(crate) fn render_views_structured_inner(
    ctx: &mut ViewContext<'_>,
    req: &ViewRequest,
) -> Result<RenderedDocument, ViewError> {
    ctx.check_fresh()?;
    if let Some(scratch) = ctx.scratch.take() {
        let mut env = RenderEnv {
            circuit: ctx.circuit,
            doc: ctx.doc,
            symbols: ctx.symbols,
            journal: ctx.journal,
            findings: ctx.findings,
            outline_cache: ctx.outline_cache.as_deref_mut(),
        };
        let r = render_views_into_scratch(&mut env, req, scratch);
        let doc_res =
            r.map(|()| std::mem::replace(&mut scratch.doc, RenderedDocument { views: Vec::new() }));
        if doc_res.is_err() {
            scratch.pool.recycle_doc(&mut scratch.doc);
        }
        ctx.scratch = Some(scratch);
        doc_res
    } else {
        let mut scratch = RenderScratch::new();
        let mut env = RenderEnv {
            circuit: ctx.circuit,
            doc: ctx.doc,
            symbols: ctx.symbols,
            journal: ctx.journal,
            findings: ctx.findings,
            outline_cache: ctx.outline_cache.as_deref_mut(),
        };
        render_views_into_scratch(&mut env, req, &mut scratch)?;
        Ok(scratch.doc)
    }
}

fn render_views_into_scratch(
    ctx: &mut RenderEnv<'_>,
    req: &ViewRequest,
    scratch: &mut RenderScratch,
) -> Result<(), ViewError> {
    if req.views.len() > MAX_VIEWS_PER_REQUEST {
        return Err(ViewError::TooManyViews {
            count: req.views.len(),
            max: MAX_VIEWS_PER_REQUEST,
        });
    }

    let total_budget = resolve_effective_budget(req.budget)?;

    scratch.prepared.clear();
    if req.views.is_empty() {
        scratch.prepared.push(PreparedView::Summary { item_pos: 0 });
    } else {
        for spec in &req.views {
            let pv = prepare_view(ctx, spec, &mut scratch.cursor_raw)?;
            scratch.prepared.push(pv);
        }
    }

    if let Some(cache) = ctx.outline_cache.as_deref_mut()
        && scratch
            .prepared
            .iter()
            .any(|p| matches!(p, PreparedView::Outline { .. }))
    {
        cache.sync(ctx.circuit, ctx.doc, ctx.symbols);
    }

    let n = scratch.prepared.len();
    let is_unlimited = total_budget == usize::MAX;
    let mut remaining_pool = if is_unlimited {
        usize::MAX
    } else {
        // CK10: reserve the envelope, every view's stub and the separators between views
        // before computing shares, so a share is exactly what that view may spend.
        total_budget
            .saturating_sub(OUTER_ENVELOPE_RESERVE)
            .saturating_sub(n * PER_VIEW_ELISION_RESERVE)
            .saturating_sub(n.saturating_sub(1))
    };

    scratch.pool.recycle_doc(&mut scratch.doc);

    for idx in 0..n {
        let remaining_views = n - idx;
        let view_budget = if is_unlimited {
            usize::MAX
        } else {
            PER_VIEW_ELISION_RESERVE + (remaining_pool / remaining_views)
        };

        let pv = &scratch.prepared[idx];
        let view = if let Some(ViewSpec::Fixed { page, stub }) = req.views.get(idx) {
            // CK10, CD14: a fixed page runs when its share meets CK15's minimum and holds it.
            let fits = is_unlimited
                || (view_budget >= MIN_VIEW_SHARE_BYTES
                    && view_channel_cost(page, req.format) <= view_budget);
            if fits {
                (**page).clone()
            } else {
                let bytes = view_channel_cost(stub, req.format);
                if !is_unlimited && bytes > view_budget {
                    return Err(ViewError::FixedViewTooLarge {
                        index: idx,
                        bytes,
                        share: view_budget,
                    });
                }
                (**stub).clone()
            }
        } else if !is_unlimited && view_budget < MIN_VIEW_SHARE_BYTES {
            render_elided_stub(
                ctx.circuit,
                pv,
                req.format,
                &mut scratch.cursor_raw,
                &mut scratch.pool,
            )
        } else {
            render_single_view(ctx, idx, view_budget, req.format, scratch)?
        };

        if !is_unlimited {
            let actual_cost = view_channel_cost(&view, req.format);
            // Total remaining across all views including the current view's reserved stub.
            let total_left_before = remaining_pool + remaining_views * PER_VIEW_ELISION_RESERVE;
            let total_left_after = total_left_before.saturating_sub(actual_cost);
            let future_reserves = (remaining_views - 1) * PER_VIEW_ELISION_RESERVE;
            remaining_pool = total_left_after.saturating_sub(future_reserves);
        }

        scratch.doc.views.push(view);
    }

    Ok(())
}

pub(crate) fn render_since_standalone_inner(
    circuit: &Circuit,
    journal: &Journal,
    revision: u64,
    budget: RenderBudget,
    format: Format,
    cursor: Option<&str>,
    out: &mut Vec<u8>,
) -> Result<Rendered, ViewError> {
    let mut scratch = RenderScratch::new();
    render_since_with_inner(
        circuit,
        journal,
        revision,
        budget,
        (format, cursor),
        &mut scratch,
        out,
    )
}

pub(crate) fn render_since_with_inner(
    circuit: &Circuit,
    journal: &Journal,
    revision: u64,
    budget: RenderBudget,
    opts: (Format, Option<&str>),
    scratch: &mut RenderScratch,
    out: &mut Vec<u8>,
) -> Result<Rendered, ViewError> {
    let (format, cursor) = opts;
    let total_budget = resolve_effective_budget(budget)?;
    let (from_rev, event_pos, sub_pos) = if let Some(tok) = cursor {
        let decoded =
            CursorPayload::decode_checked_with_buf(circuit, tok, &mut scratch.cursor_raw)?;
        match decoded.target {
            CursorTarget::Since {
                from_rev,
                event_pos,
                sub_pos,
            } => (from_rev, event_pos as usize, sub_pos as usize),
            _ => {
                return Err(ViewError::InvalidCursor {
                    reason: "expected since cursor",
                });
            }
        }
    } else {
        (revision, 0, 0)
    };

    let view_budget = if total_budget == usize::MAX {
        usize::MAX
    } else {
        total_budget.saturating_sub(OUTER_ENVELOPE_RESERVE)
    };
    scratch.pool.recycle_doc(&mut scratch.doc);
    let view = render_since_inner(
        circuit,
        journal,
        None,
        (from_rev, event_pos, sub_pos),
        (format, view_budget),
        scratch,
        (format == Format::Json && cursor.is_none() && total_budget == usize::MAX).then_some(out),
    )?;

    let Some(view) = view else {
        return Ok(Rendered {
            views: 1,
            elided: false,
            bytes: out.len(),
            json_channel_bytes: out.len(),
        });
    };

    scratch.doc.views.push(view);
    let rendered = write_rendered_doc_bytes(&scratch.doc, format, out);
    scratch.pool.recycle_doc(&mut scratch.doc);
    Ok(rendered)
}

/// Renders one structured `since` page directly at `view_budget` without the request-level
/// minimum clamp or a `Doc`, for frozen edit-delta pages (`CD14`, `CINV7`).
pub(crate) fn render_since_structured_with_inner(
    circuit: &Circuit,
    journal: &Journal,
    revision: u64,
    format: Format,
    cursor: Option<&str>,
    view_budget: usize,
    scratch: &mut RenderScratch,
) -> Result<Option<RenderedView>, ViewError> {
    let (from_rev, event_pos, sub_pos) = if let Some(tok) = cursor {
        let decoded =
            CursorPayload::decode_checked_with_buf(circuit, tok, &mut scratch.cursor_raw)?;
        match decoded.target {
            CursorTarget::Since {
                from_rev,
                event_pos,
                sub_pos,
            } => (from_rev, event_pos as usize, sub_pos as usize),
            _ => {
                return Err(ViewError::InvalidCursor {
                    reason: "expected since cursor",
                });
            }
        }
    } else {
        (revision, 0, 0)
    };
    scratch.pool.recycle_doc(&mut scratch.doc);
    render_since_inner(
        circuit,
        journal,
        None,
        (from_rev, event_pos, sub_pos),
        (format, view_budget),
        scratch,
        None,
    )
}

fn view_channel_cost(view: &RenderedView, format: Format) -> usize {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, view).expect("JSON serialization cannot fail");
    match format {
        Format::Lines => {
            let text_len = view.lines.as_ref().map_or(0, |lines| {
                lines.iter().map(String::len).sum::<usize>() + lines.len().saturating_sub(1)
            });
            text_len.max(counter.0)
        }
        Format::Json => counter.0,
    }
}

fn render_elided_stub(
    circuit: &Circuit,
    pv: &PreparedView,
    format: Format,
    cursor_raw: &mut Vec<u8>,
    pool: &mut ScratchPool,
) -> RenderedView {
    let mut cursor = pool.take_string();
    pv.initial_cursor_into(circuit, cursor_raw, &mut cursor);
    let rev = circuit.revision();
    let name = pv.name();

    match format {
        Format::Lines => {
            let mut legend = pool.take_string();
            let _ = write!(
                legend,
                "# lines/1 {name}: . elided ; tokens after the tag are data"
            );
            let mut header = pool.take_string();
            let _ = write!(header, "= {name} rev={rev} elided=1");
            let mut elision_line = pool.take_string();
            let _ = write!(elision_line, ". 1 view elided; next {name} cursor={cursor}");
            let mut lines = pool.take_lines_vec();
            lines.push(legend);
            lines.push(header);
            lines.push(elision_line);
            RenderedView {
                view: pool.clone_str(name),
                revision: rev,
                counts: ViewCountsJson {
                    shown: Some(0),
                    ..ViewCountsJson::default()
                },
                elided: Some(ElidedInfo {
                    count: 1,
                    next: cursor,
                }),
                lines: Some(lines),
                rows: None,
            }
        }
        Format::Json => RenderedView {
            view: pool.clone_str(name),
            revision: rev,
            counts: ViewCountsJson {
                shown: Some(0),
                ..ViewCountsJson::default()
            },
            elided: Some(ElidedInfo {
                count: 1,
                next: cursor,
            }),
            lines: None,
            rows: Some(pool.take_rows_vec()),
        },
    }
}

fn render_single_view(
    ctx: &RenderEnv<'_>,
    pv_idx: usize,
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> Result<RenderedView, ViewError> {
    match scratch.prepared[pv_idx] {
        PreparedView::Summary { item_pos } => Ok(render_summary_view(
            ctx.circuit,
            ctx.findings,
            item_pos,
            view_budget,
            format,
            scratch,
        )),
        PreparedView::Outline {
            limit,
            part_pos,
            pin_pos,
        } => Ok(render_outline_view(
            ctx,
            limit,
            part_pos,
            pin_pos,
            view_budget,
            format,
            scratch,
        )),
        PreparedView::Net {
            net_row,
            alias_pos,
            member_pos,
            include_header,
        } => Ok(render_net_view_impl(
            ctx,
            net_row,
            (alias_pos, member_pos, include_header),
            view_budget,
            format,
            scratch,
        )),
        PreparedView::Focus {
            root,
            depth,
            step_pos,
            sub_pos,
        } => Ok(render_focus_view(
            ctx,
            (root, depth, step_pos, sub_pos),
            view_budget,
            format,
            scratch,
        )),
        PreparedView::Since {
            from_rev,
            event_pos,
            sub_pos,
        } => {
            let journal = ctx.journal.ok_or(ViewError::UnknownRevision {
                requested: from_rev,
                current: ctx.circuit.revision(),
            })?;
            render_since_view(
                ctx.circuit,
                journal,
                ctx.findings,
                (from_rev, event_pos, sub_pos),
                view_budget,
                format,
                scratch,
            )
        }
        PreparedView::Findings {
            tier,
            handle,
            finding_pos,
            sub_pos,
        } => Ok(render_findings_view(
            ctx,
            (tier, handle),
            (finding_pos, sub_pos),
            view_budget,
            format,
            scratch,
        )),
        PreparedView::Path {
            from,
            to,
            step_pos,
            sub_pos,
        } => Ok(render_path_view(
            ctx,
            (from, to),
            (step_pos, sub_pos),
            view_budget,
            format,
            scratch,
        )),
        PreparedView::Check { step_pos, .. } => {
            let resolved = match &scratch.prepared[pv_idx] {
                PreparedView::Check { resolved, .. } => resolved.clone(),
                _ => unreachable!(),
            };
            Ok(render_check_view(
                ctx.circuit,
                &resolved,
                step_pos,
                view_budget,
                format,
                scratch,
            ))
        }
        PreparedView::Text { target, offset } => render_text_view(
            ctx.circuit,
            ctx.doc,
            target,
            offset,
            view_budget,
            format,
            scratch,
        ),
        PreparedView::Fixed => unreachable!("fixed views are placed by the share loop"),
    }
}

#[derive(Default)]
struct LinesAccumulator {
    lines: Vec<String>,
    text_bytes: usize,
    json_bytes: usize,
}

impl LinesAccumulator {
    fn from_pool(base_wrapper_bytes: usize, pool: &mut ScratchPool) -> Self {
        Self {
            lines: pool.take_lines_vec(),
            text_bytes: 0,
            json_bytes: base_wrapper_bytes,
        }
    }

    fn line_added_cost(&self, line: &str) -> (usize, usize) {
        let t_add = line.len() + usize::from(!self.lines.is_empty());
        let j_add = json_encoded_string_len(line) + usize::from(!self.lines.is_empty());
        (t_add, j_add)
    }

    fn fits_with_reserve(&self, line: &str, reserve: usize, budget: usize) -> bool {
        if budget == usize::MAX {
            return true;
        }
        let (t_add, j_add) = self.line_added_cost(line);
        (self.text_bytes + t_add + reserve) <= budget
            && (self.json_bytes + j_add + reserve) <= budget
    }

    fn push(&mut self, line: String) {
        let (t_add, j_add) = self.line_added_cost(&line);
        self.text_bytes += t_add;
        self.json_bytes += j_add;
        self.lines.push(line);
    }

    fn replace_header(&mut self, header_idx: usize, new_header: &str) {
        let old_len = self.lines[header_idx].len();
        self.lines[header_idx].clear();
        self.lines[header_idx].push_str(new_header);
        let diff = new_header.len() as isize - old_len as isize;
        self.text_bytes = (self.text_bytes as isize + diff) as usize;
        self.json_bytes = (self.json_bytes as isize + diff) as usize;
    }
}

fn measure_json_row<T: Serialize>(row: &T, _scratch: &mut Vec<u8>) -> usize {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, row).expect("JSON serialization cannot fail");
    counter.0
}

const ELISION_LINE_RESERVE: usize = 132;
const JSON_ELISION_RESERVE: usize = 128;

#[inline]
fn compute_field_budget(view_budget: usize, divisor: usize) -> usize {
    if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 256)
            / divisor.max(1)
    }
}

/// Partitions `all_items` into contiguous `[start..end)` fragments whose serialized JSON row fits
/// within `first_cap` (fragment 0) and `subsequent_cap` (later fragments), advancing at least
/// one element per fragment (`CK15`).
pub(crate) fn partition_slice_fragments<T: Clone, R: Serialize>(
    all_items: &[T],
    first_cap: usize,
    subsequent_cap: usize,
    scratch: &mut Vec<u8>,
    mut build_probe: impl FnMut(Vec<T>, usize, bool) -> R,
) -> Vec<(usize, usize)> {
    let total = all_items.len();
    if total == 0 {
        return vec![(0, 0)];
    }
    let mut frags = Vec::new();
    let mut start = 0usize;
    while start < total {
        let cap = if frags.is_empty() {
            first_cap
        } else {
            subsequent_cap
        };
        let is_first = frags.is_empty();
        let mut items = Vec::new();
        let mut end = start;
        while end < total {
            items.push(all_items[end].clone());
            let row = build_probe(items.clone(), total, is_first);
            let sz = measure_json_row(&row, scratch);
            if sz > cap && end > start {
                items.pop();
                break;
            }
            end += 1;
        }
        if end == start {
            end = start + 1;
        }
        frags.push((start, end));
        start = end;
    }
    frags
}

/// Zero-allocation slice partitioning variant reusing `frags_out` (`CINV6`, `CK15`).
pub(crate) fn partition_slice_fragments_into<T>(
    all_items: &[T],
    caps: (usize, usize),
    frags_out: &mut Vec<(usize, usize)>,
    mut measure_slice: impl FnMut(&[T], usize, bool) -> usize,
) {
    frags_out.clear();
    let total = all_items.len();
    if total == 0 {
        frags_out.push((0, 0));
        return;
    }
    let (first_cap, subsequent_cap) = caps;
    let mut start = 0usize;
    while start < total {
        let is_first = frags_out.is_empty();
        let cap = if is_first { first_cap } else { subsequent_cap };
        let mut end = start;
        while end < total {
            let sz = measure_slice(&all_items[start..=end], total, is_first);
            if sz > cap && end > start {
                break;
            }
            end += 1;
        }
        if end == start {
            end = start + 1;
        }
        frags_out.push((start, end));
        start = end;
    }
}

#[derive(Serialize)]
struct NetRowJsonProbe<'a> {
    kind: &'static str,
    key: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    part: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    of: Option<u32>,
    name: &'a str,
    net_kind: &'static str,
    pins: usize,
    hub: bool,
    ground_reference: bool,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    aliases: &'a [String],
    members: &'a [NetMemberJson],
    #[serde(skip_serializing_if = "<[TextTruncationJson]>::is_empty")]
    text_handles: &'a [TextTruncationJson],
}

#[derive(Serialize)]
#[serde(tag = "row_type", rename_all = "lowercase")]
enum FocusRowProbe<'a> {
    Net {
        kind: &'static str,
        key: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        part: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
        name: &'a str,
        net_kind: &'static str,
        pins: usize,
        hub: bool,
        ground_reference: bool,
        summary: &'a str,
        #[serde(skip_serializing_if = "<[NetMemberJson]>::is_empty")]
        members: &'a [NetMemberJson],
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        members_truncated: bool,
        #[serde(skip_serializing_if = "<[TextTruncationJson]>::is_empty")]
        text_handles: &'a [TextTruncationJson],
    },
}

#[derive(Serialize)]
struct CheckRowJsonProbe<'a> {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    part: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    of: Option<u32>,
    mode: &'static str,
    matched: bool,
    left: &'a str,
    right: &'a str,
    evidence_nets: &'a [CheckNetEvidenceJson],
}

/// Emits one `PartRow` step (`P` line and/or `+` pin continuations) into `acc` respecting
/// `view_budget`, returning `(step_started_here, next_pin_pos)`.
fn emit_part_step_lines(
    ctx: &RenderEnv<'_>,
    part_row: PartRow,
    start_pin: usize,
    field_budget: usize,
    view_budget: usize,
    acc: &mut LinesAccumulator,
    scratch: &mut RenderScratch,
) -> (bool, Option<usize>) {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    scratch.pin_buf.clear();
    scratch.pin_buf.extend(circuit.part_pin_rows(part_row));
    let mut cur_pin = start_pin;
    let mut started = false;

    if cur_pin == 0 {
        let has_long =
            format_part_outline_line(circuit, doc, symbols, part_row, &mut scratch.work_str);
        let unsplit_fits_now = !has_long
            && acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget);
        if unsplit_fits_now && (view_budget == usize::MAX || scratch.work_str.len() <= 512) {
            acc.push(scratch.pool.clone_str(&scratch.work_str));
            return (true, None);
        }
        let unsplit_fits_fresh = !has_long
            && (view_budget == usize::MAX
                || VIEW_WRAPPER_RESERVE
                    + 180
                    + ELISION_LINE_RESERVE
                    + scratch
                        .work_str
                        .len()
                        .max(json_encoded_string_len(&scratch.work_str))
                    <= view_budget)
            && scratch.work_str.len() <= 512;
        if acc.lines.len() > 2 && unsplit_fits_fresh {
            return (false, Some(0));
        }

        build_budgeted_part_header(
            circuit,
            symbols,
            part_row,
            field_budget,
            &mut scratch.work_str,
        );
        if !scratch.pin_buf.is_empty() {
            scratch.work_str.push_str(" |");
        }
        while cur_pin < scratch.pin_buf.len() {
            let before_len = scratch.work_str.len();
            scratch.work_str.push(' ');
            push_pin_net_pair_budgeted(
                circuit,
                scratch.pin_buf[cur_pin],
                field_budget,
                &mut scratch.work_str,
            );
            let line_cap_ok =
                view_budget == usize::MAX || (cur_pin == 0 || scratch.work_str.len() <= 512);
            if !line_cap_ok
                || !acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
            {
                scratch.work_str.truncate(before_len);
                break;
            }
            cur_pin += 1;
        }
        let header_fits =
            acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget);
        let must_emit_first = acc.lines.len() == 2;
        if (scratch.pin_buf.is_empty() && (header_fits || must_emit_first))
            || (!scratch.pin_buf.is_empty() && (cur_pin > 0 || must_emit_first))
        {
            if cur_pin == 0 && !scratch.pin_buf.is_empty() && must_emit_first {
                scratch.work_str.push(' ');
                push_pin_net_pair_budgeted(
                    circuit,
                    scratch.pin_buf[0],
                    field_budget,
                    &mut scratch.work_str,
                );
                cur_pin = 1;
            }
            acc.push(scratch.pool.clone_str(&scratch.work_str));
            started = true;
        } else {
            return (false, Some(0));
        }
    }

    while cur_pin < scratch.pin_buf.len() {
        scratch.work_str.clear();
        scratch.work_str.push('+');
        let start_p = cur_pin;
        while cur_pin < scratch.pin_buf.len() {
            let before_len = scratch.work_str.len();
            scratch.work_str.push(' ');
            push_pin_net_pair_budgeted(
                circuit,
                scratch.pin_buf[cur_pin],
                field_budget,
                &mut scratch.work_str,
            );
            let over_len = view_budget != usize::MAX && scratch.work_str.len() > 512;
            if cur_pin > start_p
                && (over_len
                    || !acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget))
            {
                scratch.work_str.truncate(before_len);
                break;
            }
            cur_pin += 1;
        }
        if acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
            || acc.lines.len() == 2
        {
            acc.push(scratch.pool.clone_str(&scratch.work_str));
            started = true;
        } else {
            return (started, Some(start_p));
        }
    }

    (started, None)
}

/// Packs one `PartRowJson` (or a `part n of m` fragment) for JSON views, returning
/// `Ok((row, next_pin_pos))` when admitted or `Err(stop_pin)` if the page has no room.
///
/// `tag_overhead` accounts for adjacent serde enum wrapper tags when `PartRowJson` is embedded
/// inside `FocusRowJson::Part` (`18` B for `"row_type":"part",`) or `PathStepJson::Part` (`19` B
/// for `"path_role":"part",`), keeping `CINV7` budgets exact.
fn fit_part_step_json(
    circuit: &Circuit,
    symbols: &SymbolLibrary,
    part_row: PartRow,
    cur_pin: usize,
    ctx_budget: (usize, usize, bool),
    tag_overhead: usize,
    scratch: &mut RenderScratch,
) -> Result<(PartRowJson, Option<usize>), usize> {
    let (used, view_budget, page_is_empty) = ctx_budget;
    let field_budget = compute_field_budget(view_budget, 8);
    let mut base_row =
        build_part_row_json_with(circuit, symbols, part_row, field_budget, &mut scratch.pool);
    let total_pins = base_row.pins.len();
    let full_len = measure_json_row(&base_row, &mut scratch.row_scratch) + tag_overhead;
    let sep = usize::from(!page_is_empty);

    if cur_pin == 0
        && (view_budget == usize::MAX
            || used + sep + full_len + JSON_ELISION_RESERVE <= view_budget)
    {
        return Ok((base_row, None));
    }
    if cur_pin == 0
        && !page_is_empty
        && VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + full_len <= view_budget
    {
        scratch.pool.recycle_part_row(base_row);
        return Err(0);
    }
    if total_pins == 0 {
        if page_is_empty {
            return Ok((base_row, None));
        }
        scratch.pool.recycle_part_row(base_row);
        return Err(0);
    }

    let first_cap = view_budget.saturating_sub(used + sep + JSON_ELISION_RESERVE + tag_overhead);
    let sub_cap =
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + tag_overhead);
    partition_part_pin_fragments_into(
        &base_row,
        first_cap,
        sub_cap,
        &mut scratch.row_scratch,
        &mut scratch.part_frags,
    );
    let frag_idx = scratch
        .part_frags
        .iter()
        .position(|&(s, _)| s == cur_pin)
        .unwrap_or_else(|| {
            scratch
                .part_frags
                .iter()
                .position(|&(s, e)| cur_pin >= s && cur_pin < e)
                .unwrap_or(0)
        });
    let (_, frag_end) = scratch.part_frags[frag_idx];
    let total_frags = scratch.part_frags.len();
    base_row.key = Some(scratch.pool.clone_str(&base_row.id));
    base_row.part = Some((frag_idx + 1) as u32);
    base_row.of = Some(total_frags as u32);
    // Keep only `[cur_pin..frag_end]` without allocating a new `Vec`, recycling dropped pins.
    while base_row.pins.len() > frag_end {
        if let Some(pn) = base_row.pins.pop() {
            scratch.pool.recycle_string(pn.pin);
            scratch.pool.recycle_string(pn.net);
            scratch.pool.recycle_string(pn.net_key);
            scratch.pool.recycle_trunc_vec(pn.text_handles);
        }
    }
    if cur_pin > 0 {
        for pn in base_row.pins.drain(..cur_pin) {
            scratch.pool.recycle_string(pn.pin);
            scratch.pool.recycle_string(pn.net);
            scratch.pool.recycle_string(pn.net_key);
            scratch.pool.recycle_trunc_vec(pn.text_handles);
        }
    }
    let frag_len = measure_json_row(&base_row, &mut scratch.row_scratch) + tag_overhead;
    if page_is_empty || used + sep + frag_len + JSON_ELISION_RESERVE <= view_budget {
        let next_pin = (frag_end < total_pins).then_some(frag_end);
        Ok((base_row, next_pin))
    } else {
        scratch.pool.recycle_part_row(base_row);
        Err(cur_pin)
    }
}

/// Fixed worst-case CK9+JSON byte ceiling per finding token under bounded budgets (`CK15`).
/// Small enough that every `F`/`E`/`+` line stays `<= 512` bytes and request-independent.
const FINDING_LINES_TOKEN_CAP: usize = 380;
/// JSON-encoded byte caps per finding `id` / handle chunk when a single item must be split (`CK15`).
/// Bounded so the largest single fragment fits inside `MIN_VIEW_SHARE_BYTES` (`2,048` B).
const JSON_FINDING_ID_CHUNK_CAP: usize = 650;
const JSON_FINDING_HANDLE_CHUNK_CAP: usize = 650;
const JSON_FINDING_PACK_CAP: usize = 1_550;

fn resolve_alias_text_target(
    circuit: &Circuit,
    doc: &Doc,
    net_row: NetRow,
    cand: &str,
) -> Option<TextTarget> {
    circuit
        .net_labels(net_row)
        .iter()
        .copied()
        .find(|&lid| doc.label(lid).is_some_and(|l| l.text.as_ref() == cand))
        .map(TextTarget::LabelText)
}

#[derive(Debug, Clone, Copy)]
enum FindingPiece {
    IdWhole,
    IdFrag {
        offset: usize,
        len: usize,
        part: u32,
        of: u32,
    },
    HandleWhole(usize),
    HandleFrag {
        h_idx: usize,
        offset: usize,
        len: usize,
        part: u32,
        of: u32,
    },
}

fn push_utf8_chunk_spans<F>(s: &str, max_json_escaped_bytes: usize, mut push: F)
where
    F: FnMut(usize, usize, u32, u32),
{
    let total_chunks = split_utf8_chunks_count(s, max_json_escaped_bytes) as u32;
    let mut part = 1u32;
    let mut start = 0usize;
    let bytes = s.as_bytes();
    while start < bytes.len() {
        let mut end = start;
        let mut used = 0usize;
        for ch in s[start..].chars() {
            let mut ch_buf = [0u8; 4];
            let ch_str = ch.encode_utf8(&mut ch_buf);
            let esc_len = super::view::text::ck9_field_json_escaped_len(ch_str).saturating_sub(4);
            let add = esc_len.max(ch.len_utf8());
            if used + add > max_json_escaped_bytes && end > start {
                break;
            }
            used += add;
            end += ch.len_utf8();
        }
        if end == start {
            if let Some(ch) = s[start..].chars().next() {
                end = start + ch.len_utf8();
            } else {
                break;
            }
        }
        push(start, end - start, part, total_chunks);
        part += 1;
        start = end;
    }
}

fn split_utf8_chunks_count(s: &str, max_bytes: usize) -> usize {
    if s.is_empty() {
        return 0;
    }
    let mut count = 0usize;
    let mut start = 0usize;
    while start < s.len() {
        let mut end = start;
        let mut used = 0usize;
        for ch in s[start..].chars() {
            let mut ch_buf = [0u8; 4];
            let ch_str = ch.encode_utf8(&mut ch_buf);
            let esc_len = super::view::text::ck9_field_json_escaped_len(ch_str).saturating_sub(4);
            let add = esc_len.max(ch.len_utf8());
            if used + add > max_bytes && end > start {
                break;
            }
            used += add;
            end += ch.len_utf8();
        }
        if end == start {
            if let Some(ch) = s[start..].chars().next() {
                end = start + ch.len_utf8();
            } else {
                break;
            }
        }
        count += 1;
        start = end;
    }
    count
}

fn build_finding_line_pieces_into<S: AsRef<str>>(
    id: &str,
    handles: &[S],
    view_budget: usize,
    pieces: &mut Vec<FindingPiece>,
) {
    pieces.clear();
    if view_budget == usize::MAX
        || super::view::text::ck9_field_json_escaped_len(id) <= FINDING_LINES_TOKEN_CAP
    {
        pieces.push(FindingPiece::IdWhole);
    } else {
        push_utf8_chunk_spans(id, FINDING_LINES_TOKEN_CAP - 24, |offset, len, part, of| {
            pieces.push(FindingPiece::IdFrag {
                offset,
                len,
                part,
                of,
            });
        });
    }

    for (h_idx, h) in handles.iter().enumerate() {
        let h = h.as_ref();
        if view_budget == usize::MAX
            || super::view::text::ck9_field_json_escaped_len(h) <= FINDING_LINES_TOKEN_CAP
        {
            pieces.push(FindingPiece::HandleWhole(h_idx));
        } else {
            push_utf8_chunk_spans(h, FINDING_LINES_TOKEN_CAP - 24, |offset, len, part, of| {
                pieces.push(FindingPiece::HandleFrag {
                    h_idx,
                    offset,
                    len,
                    part,
                    of,
                });
            });
        }
    }
}

fn push_finding_piece_ck9<S: AsRef<str>>(
    out: &mut String,
    id: &str,
    handles: &[S],
    piece: FindingPiece,
) {
    match piece {
        FindingPiece::IdWhole => push_ck9_field(out, id),
        FindingPiece::HandleWhole(h_idx) => push_ck9_field(out, handles[h_idx].as_ref()),
        FindingPiece::IdFrag {
            offset,
            len,
            part,
            of,
        } => {
            let _ = write_ck9_quoted(out, &id[offset..offset + len]);
            let _ = write!(out, "+id({part}/{of})");
        }
        FindingPiece::HandleFrag {
            h_idx,
            offset,
            len,
            part,
            of,
        } => {
            let h = handles[h_idx].as_ref();
            let _ = write_ck9_quoted(out, &h[offset..offset + len]);
            let _ = write!(out, "+part({part}/{of})");
        }
    }
}

/// Emits `F <id> <sev> <ev> [handles...]` or `E finding <added|cleared> <id> [handles...]` plus
/// `+` continuation lines without ever truncating `id` or any handle (`CK15`, `CINV7`).
fn emit_finding_lines_common<S: AsRef<str>>(
    prefix_before_id: &str,
    suffix_after_id: &str,
    finding: (&str, &[S], &[FindingPiece]),
    start_sub: usize,
    view_budget: usize,
    acc: &mut LinesAccumulator,
    scratch: &mut RenderScratch,
) -> (bool, Option<usize>) {
    let (id, handles, pieces) = finding;
    scratch.work_str.clear();
    let mut cur_sub = start_sub;
    let mut started = false;
    let total = pieces.len();

    if cur_sub == 0 {
        scratch.work_str.push_str(prefix_before_id);
        push_finding_piece_ck9(&mut scratch.work_str, id, handles, pieces[0]);
        scratch.work_str.push_str(suffix_after_id);
        let mut whole_fits_len = view_budget == usize::MAX || scratch.work_str.len() <= 512;
        if whole_fits_len {
            for &piece in &pieces[1..] {
                scratch.work_str.push(' ');
                push_finding_piece_ck9(&mut scratch.work_str, id, handles, piece);
                if view_budget != usize::MAX && scratch.work_str.len() > 512 {
                    whole_fits_len = false;
                    break;
                }
            }
        }
        if whole_fits_len
            && acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
        {
            acc.push(scratch.pool.clone_str(&scratch.work_str));
            return (true, None);
        }
        if whole_fits_len
            && acc.lines.len() > 2
            && (view_budget == usize::MAX
                || VIEW_WRAPPER_RESERVE
                    + 180
                    + ELISION_LINE_RESERVE
                    + scratch
                        .work_str
                        .len()
                        .max(json_encoded_string_len(&scratch.work_str))
                    <= view_budget)
        {
            return (false, Some(0));
        }

        scratch.work_str.clear();
        scratch.work_str.push_str(prefix_before_id);
        push_finding_piece_ck9(&mut scratch.work_str, id, handles, pieces[0]);
        scratch.work_str.push_str(suffix_after_id);
        cur_sub = 1;
        while cur_sub < total {
            let before = scratch.work_str.len();
            scratch.work_str.push(' ');
            push_finding_piece_ck9(&mut scratch.work_str, id, handles, pieces[cur_sub]);
            let over = view_budget != usize::MAX && scratch.work_str.len() > 512;
            if over || !acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
            {
                scratch.work_str.truncate(before);
                break;
            }
            cur_sub += 1;
        }
        if acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
            || acc.lines.len() == 2
        {
            acc.push(scratch.pool.clone_str(&scratch.work_str));
            started = true;
        } else {
            return (false, Some(0));
        }
    }

    while cur_sub < total {
        scratch.work_str.clear();
        scratch.work_str.push('+');
        let line_start = cur_sub;
        while cur_sub < total {
            let before = scratch.work_str.len();
            scratch.work_str.push(' ');
            push_finding_piece_ck9(&mut scratch.work_str, id, handles, pieces[cur_sub]);
            let over = view_budget != usize::MAX && scratch.work_str.len() > 512;
            if cur_sub > line_start
                && (over
                    || !acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget))
            {
                scratch.work_str.truncate(before);
                break;
            }
            cur_sub += 1;
        }
        if acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
            || acc.lines.len() == 2
        {
            acc.push(scratch.pool.clone_str(&scratch.work_str));
            started = true;
        } else {
            return (started, Some(line_start));
        }
    }

    (started, None)
}

#[derive(Clone)]
struct FindingJsonFrag {
    part: u32,
    of: u32,
    id: String,
    id_part: Option<u32>,
    id_of: Option<u32>,
    handles: Vec<String>,
    handle_part: Option<u32>,
    handle_of: Option<u32>,
}

fn build_finding_json_frags<Row: Serialize>(
    id: &str,
    handles: &[String],
    scratch: &mut Vec<u8>,
    mut make_probe: impl FnMut(
        String,
        Option<u32>,
        Option<u32>,
        Vec<String>,
        Option<u32>,
        Option<u32>,
    ) -> Row,
) -> Vec<FindingJsonFrag> {
    let id_chunks: Vec<&str> = if json_encoded_string_len(id) <= JSON_FINDING_ID_CHUNK_CAP {
        vec![id]
    } else {
        split_utf8_chunks(id, JSON_FINDING_ID_CHUNK_CAP)
    };
    let id_is_split = id_chunks.len() > 1;
    let id_of = id_is_split.then_some(id_chunks.len() as u32);
    let fixed_id = if id_is_split { "" } else { id };

    // Partition handles into whole-handle runs (packed up to `JSON_FINDING_PACK_CAP`) and
    // individually split UTF-8 chunks for oversized single handles.
    let mut handle_batches: Vec<(Vec<String>, Option<u32>, Option<u32>)> = Vec::new();
    let mut whole_run: Vec<String> = Vec::new();

    let mut flush_whole_run = |run: &mut Vec<String>,
                               out: &mut Vec<(Vec<String>, Option<u32>, Option<u32>)>,
                               scratch: &mut Vec<u8>| {
        if run.is_empty() {
            return;
        }
        let slices = partition_slice_fragments(
            run,
            JSON_FINDING_PACK_CAP,
            JSON_FINDING_PACK_CAP,
            scratch,
            |items, tot, _| {
                let _ = tot;
                make_probe(fixed_id.to_owned(), None, None, items, None, None)
            },
        );
        for (s, e) in slices {
            out.push((run[s..e].to_vec(), None, None));
        }
        run.clear();
    };

    for h in handles {
        if json_encoded_string_len(h) <= JSON_FINDING_HANDLE_CHUNK_CAP {
            whole_run.push(h.clone());
        } else {
            flush_whole_run(&mut whole_run, &mut handle_batches, scratch);
            let h_chunks = split_utf8_chunks(h, JSON_FINDING_HANDLE_CHUNK_CAP);
            let h_tot = h_chunks.len() as u32;
            for (idx, hc) in h_chunks.into_iter().enumerate() {
                handle_batches.push((vec![hc.to_owned()], Some((idx + 1) as u32), Some(h_tot)));
            }
        }
    }
    flush_whole_run(&mut whole_run, &mut handle_batches, scratch);

    let mut out = Vec::new();
    if id_is_split {
        for (idx, ic) in id_chunks.into_iter().enumerate() {
            out.push(FindingJsonFrag {
                part: 0,
                of: 0,
                id: ic.to_owned(),
                id_part: Some((idx + 1) as u32),
                id_of,
                handles: Vec::new(),
                handle_part: None,
                handle_of: None,
            });
        }
        for (hs, hp, ho) in handle_batches {
            out.push(FindingJsonFrag {
                part: 0,
                of: 0,
                id: String::new(),
                id_part: None,
                id_of: None,
                handles: hs,
                handle_part: hp,
                handle_of: ho,
            });
        }
    } else if handle_batches.is_empty() {
        out.push(FindingJsonFrag {
            part: 1,
            of: 1,
            id: id.to_owned(),
            id_part: None,
            id_of: None,
            handles: Vec::new(),
            handle_part: None,
            handle_of: None,
        });
    } else {
        for (hs, hp, ho) in handle_batches {
            out.push(FindingJsonFrag {
                part: 0,
                of: 0,
                id: id.to_owned(),
                id_part: None,
                id_of: None,
                handles: hs,
                handle_part: hp,
                handle_of: ho,
            });
        }
    }

    let tot = out.len() as u32;
    for (idx, f) in out.iter_mut().enumerate() {
        f.part = (idx + 1) as u32;
        f.of = tot;
    }
    out
}

// ---------------------------------------------------------------------------
// 1. `outline` view
// ---------------------------------------------------------------------------

#[inline]
fn outline_ordered_len(ctx: &RenderEnv<'_>, scratch: &mut RenderScratch) -> (bool, usize) {
    if let Some(cache) = ctx.outline_cache.as_deref()
        && cache.lineage() == ctx.circuit.lineage()
        && cache.revision() == ctx.circuit.revision()
    {
        return (true, cache.ordered_parts().len());
    }
    scratch.part_order.clear();
    scratch.part_order.extend(ctx.circuit.part_rows());
    scratch
        .part_order
        .sort_unstable_by(|&a, &b| cmp_part_outline_order(ctx.circuit, ctx.doc, ctx.symbols, a, b));
    (false, scratch.part_order.len())
}

#[inline]
fn outline_ordered_at(
    ctx: &RenderEnv<'_>,
    scratch: &RenderScratch,
    using_cache: bool,
    idx: usize,
) -> PartRow {
    if using_cache {
        ctx.outline_cache.as_deref().unwrap().ordered_parts()[idx]
    } else {
        scratch.part_order[idx]
    }
}

fn render_outline_view(
    ctx: &RenderEnv<'_>,
    limit: Option<usize>,
    start_part_pos: usize,
    start_pin_pos: usize,
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> RenderedView {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    let rev = circuit.revision();

    let (using_cache, total_parts) = outline_ordered_len(ctx, scratch);
    let max_end = match limit {
        Some(l) => start_part_pos.saturating_add(l).min(total_parts),
        None => total_parts,
    };

    let field_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 128) / 5
    };

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, &mut scratch.pool);
            acc.push(scratch.pool.clone_str(
                "# lines/1 outline: P designator symbol value | pin:net ... ; tokens after the tag are data",
            ));
            let header_idx = acc.lines.len();
            let mut header_str = scratch.pool.take_string();
            let _ = write!(
                header_str,
                "= outline rev={rev} parts={total_parts} shown={total_parts}"
            );
            if start_pin_pos > 0 && start_part_pos < total_parts {
                let first_pr = outline_ordered_at(ctx, scratch, using_cache, start_part_pos);
                let pid = circuit.part_id(first_pr).0;
                let _ = write!(header_str, " continuing=part:{pid}");
            }
            acc.push(header_str);

            let mut shown_parts = 0usize;
            let mut cur_part = start_part_pos;
            let mut cur_pin = start_pin_pos;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur_part < max_end {
                let part_row = outline_ordered_at(ctx, scratch, using_cache, cur_part);
                scratch.pin_buf.clear();
                scratch.pin_buf.extend(circuit.part_pin_rows(part_row));
                let mut part_advanced = false;

                // Fast path from OutlineCache when starting at pin 0 and no long strings.
                if cur_pin == 0
                    && let Some(cache) = ctx.outline_cache.as_deref()
                    && !cache.part_has_long_field(part_row)
                    && let Some(cached) = cache.cached_line(part_row)
                {
                    if acc.fits_with_reserve(cached, ELISION_LINE_RESERVE, view_budget) {
                        acc.push(scratch.pool.clone_str(cached));
                        shown_parts += 1;
                        cur_part += 1;
                        continue;
                    }
                    let single_page_fits = view_budget == usize::MAX
                        || VIEW_WRAPPER_RESERVE
                            + 180
                            + ELISION_LINE_RESERVE
                            + cached.len().max(json_encoded_string_len(cached))
                            <= view_budget;
                    if acc.lines.len() > 2 && single_page_fits {
                        next_cursor = Some((cur_part, 0));
                        break;
                    }
                }

                // Slow / budgeted / split path.
                if cur_pin == 0 {
                    let has_long = format_part_outline_line(
                        circuit,
                        doc,
                        symbols,
                        part_row,
                        &mut scratch.work_str,
                    );
                    if !has_long
                        && acc.fits_with_reserve(
                            &scratch.work_str,
                            ELISION_LINE_RESERVE,
                            view_budget,
                        )
                    {
                        acc.push(scratch.pool.clone_str(&scratch.work_str));
                        shown_parts += 1;
                        cur_part += 1;
                        continue;
                    }
                    let single_page_fits = !has_long
                        && (view_budget == usize::MAX
                            || VIEW_WRAPPER_RESERVE
                                + 180
                                + ELISION_LINE_RESERVE
                                + scratch
                                    .work_str
                                    .len()
                                    .max(json_encoded_string_len(&scratch.work_str))
                                <= view_budget);
                    if acc.lines.len() > 2 && single_page_fits {
                        next_cursor = Some((cur_part, 0));
                        break;
                    }

                    build_budgeted_part_header(
                        circuit,
                        symbols,
                        part_row,
                        field_budget,
                        &mut scratch.work_str,
                    );
                    if !scratch.pin_buf.is_empty() {
                        scratch.work_str.push_str(" |");
                    }
                    while cur_pin < scratch.pin_buf.len() {
                        let before_len = scratch.work_str.len();
                        scratch.work_str.push(' ');
                        push_pin_net_pair_budgeted(
                            circuit,
                            scratch.pin_buf[cur_pin],
                            field_budget,
                            &mut scratch.work_str,
                        );
                        if !acc.fits_with_reserve(
                            &scratch.work_str,
                            ELISION_LINE_RESERVE,
                            view_budget,
                        ) {
                            scratch.work_str.truncate(before_len);
                            break;
                        }
                        cur_pin += 1;
                    }

                    let header_fits =
                        acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget);
                    let must_emit_first = acc.lines.len() == 2;
                    if (scratch.pin_buf.is_empty() && (header_fits || must_emit_first))
                        || (!scratch.pin_buf.is_empty() && (cur_pin > 0 || must_emit_first))
                    {
                        if cur_pin == 0 && !scratch.pin_buf.is_empty() && must_emit_first {
                            scratch.work_str.push(' ');
                            push_pin_net_pair_budgeted(
                                circuit,
                                scratch.pin_buf[0],
                                field_budget,
                                &mut scratch.work_str,
                            );
                            cur_pin = 1;
                        }
                        acc.push(scratch.pool.clone_str(&scratch.work_str));
                        shown_parts += 1;
                        part_advanced = true;
                    } else {
                        next_cursor = Some((cur_part, 0));
                        break;
                    }
                }

                // Emit `+ <pins...>` continuation lines if pins remain on this part.
                while cur_pin < scratch.pin_buf.len() {
                    scratch.work_str.clear();
                    scratch.work_str.push('+');
                    let start_p = cur_pin;
                    while cur_pin < scratch.pin_buf.len() {
                        let before_len = scratch.work_str.len();
                        scratch.work_str.push(' ');
                        push_pin_net_pair_budgeted(
                            circuit,
                            scratch.pin_buf[cur_pin],
                            field_budget,
                            &mut scratch.work_str,
                        );
                        if cur_pin > start_p
                            && (!acc.fits_with_reserve(
                                &scratch.work_str,
                                ELISION_LINE_RESERVE,
                                view_budget,
                            ) || scratch.work_str.len() > 512)
                        {
                            scratch.work_str.truncate(before_len);
                            break;
                        }
                        cur_pin += 1;
                    }
                    if acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
                        || acc.lines.len() == 2
                    {
                        if !part_advanced {
                            shown_parts += 1;
                            part_advanced = true;
                        }
                        acc.push(scratch.pool.clone_str(&scratch.work_str));
                    } else {
                        cur_pin = start_p;
                        next_cursor = Some((cur_part, cur_pin));
                        break;
                    }
                }

                if next_cursor.is_some() {
                    break;
                }
                cur_part += 1;
                cur_pin = 0;
            }

            if next_cursor.is_none() && cur_part < total_parts {
                next_cursor = Some((cur_part, 0));
            }

            // Update exact `shown` count in `=` header in place.
            scratch.work_str.clear();
            let _ = write!(
                scratch.work_str,
                "= outline rev={rev} parts={total_parts} shown={shown_parts}"
            );
            if start_pin_pos > 0 && start_part_pos < total_parts {
                let first_pr = outline_ordered_at(ctx, scratch, using_cache, start_part_pos);
                let pid = circuit.part_id(first_pr).0;
                let _ = write!(scratch.work_str, " continuing=part:{pid}");
            }
            acc.replace_header(header_idx, &scratch.work_str);

            let elided = if let Some((np, npin)) = next_cursor {
                let remaining = total_parts.saturating_sub(np);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Outline {
                        limit: limit.map(|l| l.min(u32::MAX as usize) as u32),
                        part_pos: np as u32,
                        pin_pos: npin as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                let mut el_line = scratch.pool.take_string();
                let _ = write!(
                    el_line,
                    ". {remaining} more parts; next outline cursor={cursor}"
                );
                acc.push(el_line);
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: scratch.pool.clone_str("outline"),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(total_parts),
                    shown: Some(shown_parts),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = scratch.pool.take_rows_vec();
            let mut used = VIEW_WRAPPER_RESERVE;
            let mut cur_part = start_part_pos;
            let mut cur_pin = start_pin_pos;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur_part < max_end {
                let part_row = outline_ordered_at(ctx, scratch, using_cache, cur_part);
                let total_pins = circuit.part_pin_rows(part_row).len();
                let mut base_row = build_part_row_json_with(
                    circuit,
                    symbols,
                    part_row,
                    field_budget,
                    &mut scratch.pool,
                );

                // Rows are only measured to fit a budget.
                let full_len = if view_budget == usize::MAX {
                    0
                } else {
                    measure_json_row(&base_row, &mut scratch.row_scratch)
                };
                let sep = usize::from(!rows.is_empty());
                if cur_pin == 0
                    && (view_budget == usize::MAX
                        || used + sep + full_len + JSON_ELISION_RESERVE <= view_budget)
                {
                    used += sep + full_len;
                    rows.push(ViewRowJson::Part(base_row));
                    cur_part += 1;
                    continue;
                }

                // Need to split pins or stop cleanly at a record boundary.
                if cur_pin == 0
                    && !rows.is_empty()
                    && VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + full_len <= view_budget
                {
                    scratch.pool.recycle_part_row(base_row);
                    next_cursor = Some((cur_part, 0));
                    break;
                }
                if total_pins == 0 {
                    if rows.is_empty() {
                        used += full_len;
                        rows.push(ViewRowJson::Part(base_row));
                        cur_part += 1;
                        continue;
                    } else {
                        scratch.pool.recycle_part_row(base_row);
                        next_cursor = Some((cur_part, 0));
                        break;
                    }
                }

                let slice_budget = if view_budget == usize::MAX {
                    usize::MAX
                } else {
                    view_budget.saturating_sub(used + sep + JSON_ELISION_RESERVE)
                };
                partition_part_pin_fragments_into(
                    &base_row,
                    slice_budget,
                    view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE),
                    &mut scratch.row_scratch,
                    &mut scratch.part_frags,
                );
                let frag_idx = scratch
                    .part_frags
                    .iter()
                    .position(|&(s, _)| s == cur_pin)
                    .unwrap_or_else(|| {
                        scratch
                            .part_frags
                            .iter()
                            .position(|&(s, e)| cur_pin >= s && cur_pin < e)
                            .unwrap_or(0)
                    });
                let (_, frag_end) = scratch.part_frags[frag_idx];
                let total_frags = scratch.part_frags.len();

                base_row.key = Some(scratch.pool.clone_str(&base_row.id));
                base_row.part = Some((frag_idx + 1) as u32);
                base_row.of = Some(total_frags as u32);
                while base_row.pins.len() > frag_end {
                    if let Some(pn) = base_row.pins.pop() {
                        scratch.pool.recycle_string(pn.pin);
                        scratch.pool.recycle_string(pn.net);
                        scratch.pool.recycle_string(pn.net_key);
                        scratch.pool.recycle_trunc_vec(pn.text_handles);
                    }
                }
                if cur_pin > 0 {
                    for pn in base_row.pins.drain(..cur_pin) {
                        scratch.pool.recycle_string(pn.pin);
                        scratch.pool.recycle_string(pn.net);
                        scratch.pool.recycle_string(pn.net_key);
                        scratch.pool.recycle_trunc_vec(pn.text_handles);
                    }
                }
                let frag_len = measure_json_row(&base_row, &mut scratch.row_scratch);

                if rows.is_empty() || used + sep + frag_len + JSON_ELISION_RESERVE <= view_budget {
                    used += sep + frag_len;
                    rows.push(ViewRowJson::Part(base_row));
                    if frag_end < total_pins {
                        next_cursor = Some((cur_part, frag_end));
                        break;
                    } else {
                        cur_part += 1;
                        cur_pin = 0;
                    }
                } else {
                    scratch.pool.recycle_part_row(base_row);
                    next_cursor = Some((cur_part, cur_pin));
                    break;
                }
            }

            if next_cursor.is_none() && cur_part < total_parts {
                next_cursor = Some((cur_part, 0));
            }

            let shown_rows = rows.len();
            let elided = next_cursor.map(|(np, npin)| {
                let remaining = total_parts.saturating_sub(np);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Outline {
                        limit: limit.map(|l| l.min(u32::MAX as usize) as u32),
                        part_pos: np as u32,
                        pin_pos: npin as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: scratch.pool.clone_str("outline"),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(total_parts),
                    shown: Some(shown_rows),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

fn partition_part_pin_fragments_into(
    base: &PartRowJson,
    first_budget: usize,
    subsequent_budget: usize,
    scratch: &mut Vec<u8>,
    frags: &mut Vec<(usize, usize)>,
) {
    frags.clear();
    let total = base.pins.len();
    if total == 0 {
        frags.push((0, 0));
        return;
    }
    let mut start = 0usize;
    let mut probe = PartRowJson {
        kind: base.kind.clone(),
        id: base.id.clone(),
        key: Some(base.id.clone()),
        part: Some(1),
        of: Some(total as u32),
        designator: base.designator.clone(),
        symbol: base.symbol.clone(),
        value: base.value.clone(),
        pins: Vec::new(),
        text_handles: base.text_handles.clone(),
    };

    while start < total {
        let cap = if frags.is_empty() {
            first_budget
        } else {
            subsequent_budget
        };
        probe.pins.clear();
        let mut end = start;
        while end < total {
            probe.pins.push(base.pins[end].clone());
            let sz = measure_json_row(&probe, scratch);
            if sz > cap && end > start {
                probe.pins.pop();
                break;
            }
            end += 1;
        }
        if end == start {
            end = start + 1;
        }
        frags.push((start, end));
        start = end;
    }
}

fn build_budgeted_part_header(
    circuit: &Circuit,
    symbols: &SymbolLibrary,
    row: PartRow,
    field_budget: usize,
    out: &mut String,
) {
    out.clear();
    let part_id = circuit.part_id(row);
    let des = circuit.part_designator(row);
    let sym = part_symbol_name(circuit, symbols, row);
    let val = circuit.part_value(row);

    let (des_text, des_trunc) =
        fit_document_string_cow(des, TextTarget::PartDesignator(part_id), field_budget);
    let (val_text, val_trunc) =
        fit_document_string_cow(val, TextTarget::PartValue(part_id), field_budget);

    out.push_str("P ");
    write_ck9_possibly_truncated(out, &des_text, des_trunc.as_ref());
    out.push(' ');
    push_ck9_field(out, sym);
    out.push(' ');
    write_ck9_possibly_truncated(out, &val_text, val_trunc.as_ref());
}

fn push_pin_net_pair_budgeted(
    circuit: &Circuit,
    pin_row: PinRow,
    field_budget: usize,
    out: &mut String,
) {
    match circuit.pin_line_label(pin_row) {
        Some(label) => push_ck9_field(out, label),
        None => {
            let _ = write!(out, "#{}", circuit.pin_index(pin_row));
        }
    }
    out.push(':');
    let net_row = circuit.pin_net_row(pin_row);
    format_net_name_budgeted(circuit, net_row, field_budget, out);
}

fn build_part_row_json_with(
    circuit: &Circuit,
    symbols: &SymbolLibrary,
    row: PartRow,
    field_budget: usize,
    pool: &mut ScratchPool,
) -> PartRowJson {
    let part_id = circuit.part_id(row);
    let des = circuit.part_designator(row);
    let sym = pool.clone_str(part_symbol_name(circuit, symbols, row));
    let val = circuit.part_value(row);

    let mut text_handles = pool.take_trunc_vec();
    let mut des_text = pool.take_string();
    if let Some(t) = fit_document_string_into(
        des,
        TextTarget::PartDesignator(part_id),
        field_budget,
        &mut des_text,
    ) {
        text_handles.push(TextTruncationJson::from_trunc("designator", &t));
    }
    let mut val_text = pool.take_string();
    if let Some(t) = fit_document_string_into(
        val,
        TextTarget::PartValue(part_id),
        field_budget,
        &mut val_text,
    ) {
        text_handles.push(TextTruncationJson::from_trunc("value", &t));
    }

    let mut pins = pool.take_pin_net_vec();
    for pin_row in circuit.part_pin_rows(row) {
        let pin_idx = circuit.pin_index(pin_row);
        let mut pin_label = pool.take_string();
        match circuit.pin_number(pin_row) {
            Some(num) => pin_label.push_str(num),
            None => {
                let _ = write!(pin_label, "#{pin_idx}");
            }
        }
        let net_row = circuit.pin_net_row(pin_row);
        let mut pin_handles = pool.take_trunc_vec();
        let mut net_name = pool.take_string();
        if let Some(t) =
            fit_net_display_for_json_into(circuit, net_row, field_budget, &mut net_name)
        {
            pin_handles.push(TextTruncationJson::from_trunc("net", &t));
        }
        let mut net_key = pool.take_string();
        if let Some(t) = format_net_key_bounded_into(circuit, net_row, field_budget, &mut net_key) {
            pin_handles.push(TextTruncationJson::from_trunc("net_key", &t));
        }
        pins.push(PinNetJson {
            pin: pin_label,
            index: pin_idx,
            net: net_name,
            net_key,
            text_handles: pin_handles,
        });
    }

    let mut id = pool.take_string();
    let _ = write!(id, "part:{}", part_id.0);
    PartRowJson {
        kind: Cow::Borrowed("part"),
        id,
        key: None,
        part: None,
        of: None,
        designator: des_text,
        symbol: sym,
        value: val_text,
        pins,
        text_handles,
    }
}

fn fit_net_display_for_json_into(
    circuit: &Circuit,
    net_row: NetRow,
    field_budget: usize,
    out: &mut String,
) -> Option<TextTruncation> {
    out.clear();
    let raw = circuit.net_display_name(net_row);
    match circuit.net_key(net_row) {
        CircuitKey::Label(_) => {
            if let Some(lid) = circuit.net_labels(net_row).first().copied() {
                fit_document_string_into(raw, TextTarget::LabelText(lid), field_budget, out)
            } else {
                out.push_str(raw);
                None
            }
        }
        CircuitKey::Pin { part, pin } => {
            if (raw.len() > STRING_TRUNCATE_THRESHOLD
                || json_encoded_string_len(raw) > field_budget)
                && let Some(part_row) = circuit.part_row(*part)
            {
                let des = circuit.part_designator(part_row);
                let (des_text, trunc) = fit_document_string_cow(
                    des,
                    TextTarget::PartDesignator(*part),
                    field_budget.saturating_sub(16),
                );
                out.push_str("N(");
                out.push_str(des_text.as_ref());
                if let Some(pin_row) = circuit.pin_row(*part, *pin)
                    && let Some(num) = circuit.pin_number(pin_row)
                {
                    out.push('.');
                    out.push_str(num);
                } else {
                    let _ = write!(out, "#{pin}");
                }
                out.push(')');
                trunc
            } else {
                out.push_str(raw);
                None
            }
        }
        CircuitKey::Wire(_) => {
            out.push_str(raw);
            None
        }
    }
}

// ---------------------------------------------------------------------------
// 2. `net` view
// ---------------------------------------------------------------------------

fn collect_net_aliases_into(
    circuit: &Circuit,
    doc: &Doc,
    net_row: NetRow,
    field_budget: usize,
    texts: &mut Vec<String>,
    truncs: &mut Vec<Option<TextTruncation>>,
    pool: &mut ScratchPool,
) {
    while let Some(s) = texts.pop() {
        pool.recycle_string(s);
    }
    truncs.clear();
    for c in circuit.net_candidate_names(net_row) {
        let mut s = pool.take_string();
        let t = if let Some(target) = resolve_alias_text_target(circuit, doc, net_row, c) {
            fit_document_string_into(c, target, field_budget, &mut s)
        } else {
            s.push_str(c);
            None
        };
        texts.push(s);
        truncs.push(t);
    }
}

fn render_net_view_impl(
    ctx: &RenderEnv<'_>,
    net_row: NetRow,
    pos: (usize, usize, bool),
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> RenderedView {
    let (start_alias_pos, start_member_pos, include_header) = pos;
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let rev = circuit.revision();
    let pin_rows = circuit.net_pin_rows(net_row);
    let total_pins = pin_rows.len();
    let alias_count = circuit.net_candidate_name_ids(net_row).len();
    let is_hub = circuit.net_is_hub(net_row);
    let is_ground_ref = circuit.net_is_ground_reference(net_row);
    let kind_str = net_kind_str(circuit.net_kind(net_row));

    let field_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 128) / 2
    };

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, &mut scratch.pool);
            acc.push(scratch.pool.clone_str(
                "# lines/1 net: N name key kind pins [hub] ; A alias ; M members ; tokens after the tag are data",
            ));
            let header_idx = acc.lines.len();
            let mut h = scratch.pool.take_string();
            let _ = write!(
                h,
                "= net rev={rev} pins={total_pins} aliases={alias_count} shown={total_pins}"
            );
            acc.push(h);

            if include_header {
                scratch.work_str.clear();
                scratch.work_str.push_str("N ");
                format_net_name_budgeted(circuit, net_row, field_budget, &mut scratch.work_str);
                scratch.work_str.push(' ');
                format_net_key_bounded_into(circuit, net_row, field_budget, &mut scratch.work_str2);
                scratch.work_str.push_str(&scratch.work_str2);
                let _ = write!(scratch.work_str, " {kind_str} {total_pins}");
                if is_hub {
                    scratch.work_str.push_str(" hub");
                }
                acc.push(scratch.pool.clone_str(&scratch.work_str));
            }

            let mut cur_alias = start_alias_pos.min(alias_count);
            let mut stop_at_alias = false;
            if cur_alias < alias_count {
                for cand in circuit.net_candidate_names(net_row).skip(cur_alias) {
                    let (c_text, c_trunc) = if let Some(target) =
                        resolve_alias_text_target(circuit, doc, net_row, cand)
                    {
                        fit_document_string_cow(cand, target, field_budget)
                    } else {
                        (Cow::Borrowed(cand), None)
                    };
                    scratch.work_str.clear();
                    scratch.work_str.push_str("A ");
                    write_ck9_possibly_truncated(&mut scratch.work_str, &c_text, c_trunc.as_ref());
                    if acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
                        || (acc.lines.len() == 2 && cur_alias == start_alias_pos)
                    {
                        acc.push(scratch.pool.clone_str(&scratch.work_str));
                        cur_alias += 1;
                    } else {
                        stop_at_alias = true;
                        break;
                    }
                }
            }

            let mut cur = start_member_pos;
            let mut shown_members = 0usize;

            if !stop_at_alias {
                while cur < total_pins {
                    scratch.work_str.clear();
                    scratch.work_str.push('M');
                    let line_start = cur;
                    while cur < total_pins && (cur - line_start) < INLINE_MEMBER_LIMIT {
                        let before_len = scratch.work_str.len();
                        scratch.work_str.push(' ');
                        format_member_pin_token(
                            circuit,
                            pin_rows[cur],
                            field_budget,
                            &mut scratch.work_str,
                        );
                        if cur > line_start
                            && !acc.fits_with_reserve(
                                &scratch.work_str,
                                ELISION_LINE_RESERVE,
                                view_budget,
                            )
                        {
                            scratch.work_str.truncate(before_len);
                            break;
                        }
                        cur += 1;
                    }
                    let must_emit = shown_members == 0 && cur > line_start && acc.lines.len() == 2;
                    if acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
                        || must_emit
                    {
                        shown_members += cur - line_start;
                        acc.push(scratch.pool.clone_str(&scratch.work_str));
                    } else {
                        cur = line_start;
                        break;
                    }
                }
            }

            scratch.work_str.clear();
            let _ = write!(
                scratch.work_str,
                "= net rev={rev} pins={total_pins} aliases={alias_count} shown={shown_members}"
            );
            acc.replace_header(header_idx, &scratch.work_str);

            let rem_aliases = alias_count.saturating_sub(cur_alias);
            let rem_members = total_pins.saturating_sub(cur);
            let remaining = rem_aliases + rem_members;
            let elided = if remaining > 0 {
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Net {
                        net_rank: net_cd18_rank(circuit, net_row),
                        alias_pos: cur_alias as u32,
                        member_pos: cur as u32,
                        include_header: false,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                let mut el_line = scratch.pool.take_string();
                if rem_aliases > 0 {
                    let _ = write!(
                        el_line,
                        ". {remaining} more items ({rem_aliases} aliases, {rem_members} members); next net cursor={cursor}"
                    );
                } else {
                    let _ = write!(
                        el_line,
                        ". {rem_members} more members; next net cursor={cursor}"
                    );
                }
                acc.push(el_line);
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: scratch.pool.clone_str("net"),
                revision: rev,
                counts: ViewCountsJson {
                    pins: Some(total_pins),
                    shown: Some(shown_members),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            scratch.net_base_truncs.clear();
            let mut key_str = scratch.pool.take_string();
            if let Some(t) =
                format_net_key_bounded_into(circuit, net_row, field_budget, &mut key_str)
            {
                scratch
                    .net_base_truncs
                    .push(TextTruncationJson::from_trunc("key", &t));
            }
            let mut name_str = scratch.pool.take_string();
            if let Some(t) =
                fit_net_display_for_json_into(circuit, net_row, field_budget, &mut name_str)
            {
                scratch
                    .net_base_truncs
                    .push(TextTruncationJson::from_trunc("name", &t));
            }
            collect_net_aliases_into(
                circuit,
                doc,
                net_row,
                field_budget,
                &mut scratch.net_aliases_buf,
                &mut scratch.net_alias_truncs,
                &mut scratch.pool,
            );
            while let Some(m) = scratch.net_members_buf.pop() {
                scratch.pool.recycle_net_member(m);
            }
            if scratch.net_members_buf.capacity() < pin_rows.len() {
                let smaller = std::mem::replace(
                    &mut scratch.net_members_buf,
                    scratch.pool.take_member_vec_min_cap(pin_rows.len()),
                );
                scratch.pool.recycle_member_vec(smaller);
            }
            for &pr in pin_rows {
                scratch.net_members_buf.push(build_member_json_with(
                    circuit,
                    pr,
                    field_budget,
                    &mut scratch.pool,
                ));
            }

            let a_len = scratch.net_aliases_buf.len();
            let m_len = scratch.net_members_buf.len();
            let total_items = a_len + m_len;
            let start_pos = start_alias_pos.min(a_len) + start_member_pos.min(m_len);

            let build_slice_handles = |s: usize,
                                       e: usize,
                                       base_truncs: &[TextTruncationJson],
                                       alias_truncs: &[Option<TextTruncation>],
                                       pool: &mut ScratchPool|
             -> Vec<TextTruncationJson> {
                let mut h = pool.take_trunc_vec();
                if s == 0 {
                    for bt in base_truncs {
                        h.push(TextTruncationJson {
                            field: bt.field.clone(),
                            handle: pool.clone_str(&bt.handle),
                            total_bytes: bt.total_bytes,
                            preview_bytes: bt.preview_bytes,
                            omitted_bytes: bt.omitted_bytes,
                        });
                    }
                }
                for tr in alias_truncs[s.min(a_len)..e.min(a_len)].iter().flatten() {
                    h.push(TextTruncationJson {
                        field: pool.clone_str("alias"),
                        handle: pool.clone_str(&tr.handle),
                        total_bytes: tr.total_bytes,
                        preview_bytes: tr.preview_bytes,
                        omitted_bytes: tr.omitted_bytes,
                    });
                }
                h
            };

            let base_cap = if view_budget == usize::MAX {
                usize::MAX
            } else {
                view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE)
            };

            let (slice_end, part_num, of_num) = if total_items == 0 {
                (0, None, None)
            } else if view_budget == usize::MAX {
                (total_items, None, None)
            } else {
                scratch.net_item_indices.clear();
                scratch.net_item_indices.extend(0..total_items);
                let net_base_truncs = &scratch.net_base_truncs;
                let net_alias_truncs = &scratch.net_alias_truncs;
                let net_aliases_buf = &scratch.net_aliases_buf;
                let net_members_buf = &scratch.net_members_buf;
                let net_probe_truncs = &mut scratch.net_probe_truncs;
                let key_ref = key_str.as_str();
                let name_ref = name_str.as_str();
                let mut probe_scratch = Vec::new();
                std::mem::swap(&mut probe_scratch, &mut scratch.row_scratch);
                partition_slice_fragments_into(
                    &scratch.net_item_indices,
                    (base_cap, base_cap),
                    &mut scratch.part_frags,
                    |slice, total, _| {
                        let s = slice.first().copied().unwrap_or(0);
                        let e = slice.last().map_or(s, |&x| x + 1);
                        net_probe_truncs.clear();
                        if s == 0 {
                            net_probe_truncs.extend(net_base_truncs.iter().cloned());
                        }
                        for tr in net_alias_truncs[s.min(a_len)..e.min(a_len)]
                            .iter()
                            .flatten()
                        {
                            net_probe_truncs.push(TextTruncationJson::from_trunc("alias", tr));
                        }
                        let probe = NetRowJsonProbe {
                            kind: "net",
                            key: key_ref,
                            part: Some(1),
                            of: Some(total as u32),
                            name: name_ref,
                            net_kind: kind_str,
                            pins: total_pins,
                            hub: is_hub,
                            ground_reference: is_ground_ref,
                            aliases: &net_aliases_buf[s.min(a_len)..e.min(a_len)],
                            members: &net_members_buf
                                [s.saturating_sub(a_len)..e.saturating_sub(a_len)],
                            text_handles: net_probe_truncs,
                        };
                        measure_json_row(&probe, &mut probe_scratch)
                    },
                );
                std::mem::swap(&mut probe_scratch, &mut scratch.row_scratch);
                if scratch.part_frags.len() <= 1 && start_pos == 0 {
                    (total_items, None, None)
                } else {
                    let frag_idx = scratch
                        .part_frags
                        .iter()
                        .position(|&(s, _)| s == start_pos)
                        .unwrap_or_else(|| {
                            scratch
                                .part_frags
                                .iter()
                                .position(|&(s, e)| start_pos >= s && start_pos < e)
                                .unwrap_or(0)
                        });
                    let (_, end) = scratch.part_frags[frag_idx];
                    (
                        end,
                        Some((frag_idx + 1) as u32),
                        Some(scratch.part_frags.len() as u32),
                    )
                }
            };

            let text_handles = build_slice_handles(
                start_pos,
                slice_end,
                &scratch.net_base_truncs,
                &scratch.net_alias_truncs,
                &mut scratch.pool,
            );
            let a_start = start_pos.min(a_len);
            let a_end = slice_end.min(a_len);
            let mut aliases_slice = scratch.pool.take_lines_vec();
            for (idx, s) in scratch.net_aliases_buf.drain(..).enumerate() {
                if idx >= a_start && idx < a_end {
                    aliases_slice.push(s);
                } else {
                    scratch.pool.recycle_string(s);
                }
            }
            let m_start = start_pos.saturating_sub(a_len).min(m_len);
            let m_end = slice_end.saturating_sub(a_len).min(m_len);
            let mut members_slice = scratch
                .pool
                .take_member_vec_min_cap(m_end.saturating_sub(m_start));
            for (idx, m) in scratch.net_members_buf.drain(..).enumerate() {
                if idx >= m_start && idx < m_end {
                    members_slice.push(m);
                } else {
                    scratch.pool.recycle_net_member(m);
                }
            }
            let shown_members = members_slice.len();

            let row = NetRowJson {
                kind: Cow::Borrowed("net"),
                key: key_str,
                part: part_num,
                of: of_num,
                name: name_str,
                net_kind: Cow::Borrowed(kind_str),
                pins: total_pins,
                hub: is_hub,
                ground_reference: is_ground_ref,
                aliases: aliases_slice,
                members: members_slice,
                text_handles,
            };

            let elided = if slice_end < total_items {
                let remaining = total_items - slice_end;
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Net {
                        net_rank: net_cd18_rank(circuit, net_row),
                        alias_pos: slice_end.min(a_len) as u32,
                        member_pos: slice_end.saturating_sub(a_len) as u32,
                        include_header: false,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            let mut rows = scratch.pool.take_rows_vec();
            rows.push(ViewRowJson::Net(row));
            RenderedView {
                view: scratch.pool.clone_str("net"),
                revision: rev,
                counts: ViewCountsJson {
                    pins: Some(total_pins),
                    shown: Some(shown_members),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 3. `focus` view
// ---------------------------------------------------------------------------

fn render_focus_view(
    ctx: &RenderEnv<'_>,
    target: (Entity, u8, usize, usize),
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> RenderedView {
    let (root, depth, start_step, start_sub) = target;
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    let rev = circuit.revision();

    let (part_cnt, net_cnt) = collect_focus_steps_with(
        circuit,
        doc,
        symbols,
        root,
        depth,
        &mut scratch.focus_steps,
        &mut scratch.focus,
    );
    let total_steps = scratch.focus_steps.len();
    scratch.work_str3.clear();
    root.write_typed_handle(circuit, &mut scratch.work_str3);
    let field_budget = compute_field_budget(view_budget, 8);

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, &mut scratch.pool);
            acc.push(scratch.pool.clone_str(
                "# lines/1 focus: P part ... ; N net name key kind pins [hub] ; M members ; tokens after the tag are data",
            ));
            let header_idx = acc.lines.len();
            scratch.work_str2.clear();
            if start_sub > 0
                && start_step < total_steps
                && let FocusStep::Part(pr) = scratch.focus_steps[start_step]
            {
                let _ = write!(
                    scratch.work_str2,
                    " continuing=part:{}",
                    circuit.part_id(pr).0
                );
            }
            let mut h = scratch.pool.take_string();
            let _ = write!(
                h,
                "= focus rev={rev} root={} depth={depth} parts={part_cnt} nets={net_cnt} shown={total_steps}{}",
                scratch.work_str3, scratch.work_str2
            );
            acc.push(h);

            let mut cur = start_step;
            let mut cur_sub = start_sub;
            let mut shown = 0usize;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total_steps {
                match scratch.focus_steps[cur] {
                    FocusStep::Part(pr) => {
                        let (started, stop_pin) = emit_part_step_lines(
                            ctx,
                            pr,
                            cur_sub,
                            field_budget,
                            view_budget,
                            &mut acc,
                            scratch,
                        );
                        if started {
                            shown += 1;
                        }
                        if let Some(np) = stop_pin {
                            next_cursor = Some((cur, np));
                            break;
                        }
                        cur += 1;
                        cur_sub = 0;
                    }
                    FocusStep::Net(nr) => {
                        let pin_rows = circuit.net_pin_rows(nr);
                        let pin_count = pin_rows.len();
                        let is_hub = circuit.net_is_hub(nr);
                        let inline_cap = if is_hub {
                            0
                        } else {
                            pin_count.min(INLINE_MEMBER_LIMIT)
                        };

                        let mut m_idx = cur_sub.saturating_sub(usize::from(cur_sub > 0));
                        let mut step_started = false;
                        if cur_sub == 0 {
                            let kind_str = net_kind_str(circuit.net_kind(nr));
                            scratch.work_str.clear();
                            scratch.work_str.push_str("N ");
                            format_net_name_budgeted(
                                circuit,
                                nr,
                                field_budget,
                                &mut scratch.work_str,
                            );
                            scratch.work_str.push(' ');
                            format_net_key_bounded_into(
                                circuit,
                                nr,
                                field_budget,
                                &mut scratch.work_str2,
                            );
                            scratch.work_str.push_str(&scratch.work_str2);
                            let _ = write!(scratch.work_str, " {kind_str} {pin_count}");
                            if is_hub {
                                scratch.work_str.push_str(" hub");
                            }
                            if !acc.fits_with_reserve(
                                &scratch.work_str,
                                ELISION_LINE_RESERVE,
                                view_budget,
                            ) && acc.lines.len() > 2
                            {
                                next_cursor = Some((cur, 0));
                                break;
                            }
                            acc.push(scratch.pool.clone_str(&scratch.work_str));
                            shown += 1;
                            step_started = true;
                        }

                        let mut stopped_mid = false;
                        while m_idx < inline_cap {
                            scratch.work_str.clear();
                            scratch.work_str.push('M');
                            let chunk_start = m_idx;
                            while m_idx < inline_cap {
                                let before = scratch.work_str.len();
                                scratch.work_str.push(' ');
                                format_member_pin_token(
                                    circuit,
                                    pin_rows[m_idx],
                                    field_budget,
                                    &mut scratch.work_str,
                                );
                                let over_cap =
                                    view_budget != usize::MAX && scratch.work_str.len() > 512;
                                if m_idx > chunk_start
                                    && (over_cap
                                        || !acc.fits_with_reserve(
                                            &scratch.work_str,
                                            ELISION_LINE_RESERVE,
                                            view_budget,
                                        ))
                                {
                                    scratch.work_str.truncate(before);
                                    break;
                                }
                                m_idx += 1;
                            }
                            if acc.fits_with_reserve(
                                &scratch.work_str,
                                ELISION_LINE_RESERVE,
                                view_budget,
                            ) || acc.lines.len() == 2
                            {
                                acc.push(scratch.pool.clone_str(&scratch.work_str));
                                if !step_started {
                                    shown += 1;
                                    step_started = true;
                                }
                            } else {
                                next_cursor = Some((cur, chunk_start + 1));
                                stopped_mid = true;
                                break;
                            }
                        }
                        if stopped_mid {
                            break;
                        }
                        cur += 1;
                        cur_sub = 0;
                    }
                }
            }

            scratch.work_str2.clear();
            if start_sub > 0
                && start_step < total_steps
                && let FocusStep::Part(pr) = scratch.focus_steps[start_step]
            {
                let _ = write!(
                    scratch.work_str2,
                    " continuing=part:{}",
                    circuit.part_id(pr).0
                );
            }
            scratch.work_str.clear();
            let _ = write!(
                scratch.work_str,
                "= focus rev={rev} root={} depth={depth} parts={part_cnt} nets={net_cnt} shown={shown}{}",
                scratch.work_str3, scratch.work_str2
            );
            acc.replace_header(header_idx, &scratch.work_str);

            let elided = next_cursor.map(|(step_p, sub_p)| {
                let remaining = total_steps.saturating_sub(step_p);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Focus {
                        root: CursorEntity::from_entity(circuit, root),
                        depth,
                        step_pos: step_p as u32,
                        sub_pos: sub_p as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                let mut el_line = scratch.pool.take_string();
                let _ = write!(
                    el_line,
                    ". {remaining} more items; next focus cursor={cursor}"
                );
                acc.push(el_line);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: scratch.pool.clone_str("focus"),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(part_cnt),
                    nets: Some(net_cnt),
                    depth: Some(depth),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = scratch.pool.take_rows_vec();
            let mut used = VIEW_WRAPPER_RESERVE;
            let mut cur = start_step;
            let mut cur_sub = start_sub;
            let mut next_cursor: Option<(usize, usize)> = None;
            // `FocusRowJson::Part` adds `"row_type":"part",` (18 bytes) on top of `PartRowJson`.
            const FOCUS_PART_TAG_OVERHEAD: usize = 18;

            while cur < total_steps {
                match scratch.focus_steps[cur] {
                    FocusStep::Part(pr) => {
                        match fit_part_step_json(
                            circuit,
                            symbols,
                            pr,
                            cur_sub,
                            (used, view_budget, rows.is_empty()),
                            FOCUS_PART_TAG_OVERHEAD,
                            scratch,
                        ) {
                            Ok((part_row, next_pin)) => {
                                let sep = usize::from(!rows.is_empty());
                                let sz = measure_json_row(&part_row, &mut scratch.row_scratch)
                                    + FOCUS_PART_TAG_OVERHEAD;
                                used += sep + sz;
                                rows.push(ViewRowJson::Focus(FocusRowJson::Part(part_row)));
                                if let Some(np) = next_pin {
                                    next_cursor = Some((cur, np));
                                    break;
                                }
                                cur += 1;
                                cur_sub = 0;
                            }
                            Err(stop_pin) => {
                                next_cursor = Some((cur, stop_pin));
                                break;
                            }
                        }
                    }
                    FocusStep::Net(nr) => {
                        let pin_rows = circuit.net_pin_rows(nr);
                        let pin_count = pin_rows.len();
                        let is_hub = circuit.net_is_hub(nr);
                        let is_ground_ref = circuit.net_is_ground_reference(nr);
                        let kind_str = net_kind_str(circuit.net_kind(nr));
                        let mut step_handles = scratch.pool.take_trunc_vec();
                        let mut key_str = scratch.pool.take_string();
                        if let Some(t) =
                            format_net_key_bounded_into(circuit, nr, field_budget, &mut key_str)
                            && cur_sub == 0
                        {
                            step_handles.push(TextTruncationJson::from_trunc("key", &t));
                        }
                        let mut name_str = scratch.pool.take_string();
                        if let Some(t) =
                            fit_net_display_for_json_into(circuit, nr, field_budget, &mut name_str)
                            && cur_sub == 0
                        {
                            step_handles.push(TextTruncationJson::from_trunc("name", &t));
                        }
                        while let Some(m) = scratch.net_members_buf.pop() {
                            scratch.pool.recycle_net_member(m);
                        }
                        let members_truncated = if is_hub {
                            pin_count > 0
                        } else {
                            let cap = pin_count.min(INLINE_MEMBER_LIMIT);
                            if scratch.net_members_buf.capacity() < cap {
                                let smaller = std::mem::replace(
                                    &mut scratch.net_members_buf,
                                    scratch.pool.take_member_vec_min_cap(cap),
                                );
                                scratch.pool.recycle_member_vec(smaller);
                            }
                            for &pr in &pin_rows[..cap] {
                                scratch.net_members_buf.push(build_member_json_with(
                                    circuit,
                                    pr,
                                    field_budget,
                                    &mut scratch.pool,
                                ));
                            }
                            pin_count > INLINE_MEMBER_LIMIT
                        };
                        let mut summary = scratch.pool.take_string();
                        let _ = write!(summary, "{name_str} ({pin_count} pins)");
                        let total_m = scratch.net_members_buf.len();
                        let m_start = cur_sub.saturating_sub(usize::from(cur_sub > 0));

                        // Construct probe/unsplit row using Vec swap on `members` to check size
                        // cleanly without allocating or cloning strings when unsplit fits!
                        let mut empty_members = scratch.pool.take_member_vec();
                        std::mem::swap(&mut empty_members, &mut scratch.net_members_buf);
                        let unsplit = FocusRowJson::Net {
                            kind: Cow::Borrowed("net"),
                            key: key_str,
                            part: None,
                            of: None,
                            name: name_str,
                            net_kind: Cow::Borrowed(kind_str),
                            pins: pin_count,
                            hub: is_hub,
                            ground_reference: is_ground_ref,
                            summary,
                            members: empty_members,
                            members_truncated,
                            text_handles: step_handles,
                        };
                        let full_sz = measure_json_row(&unsplit, &mut scratch.row_scratch);
                        let sep = usize::from(!rows.is_empty());

                        if cur_sub == 0
                            && (view_budget == usize::MAX
                                || used + sep + full_sz + JSON_ELISION_RESERVE <= view_budget)
                        {
                            used += sep + full_sz;
                            rows.push(ViewRowJson::Focus(unsplit));
                            cur += 1;
                            cur_sub = 0;
                            continue;
                        }
                        if cur_sub == 0
                            && !rows.is_empty()
                            && VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + full_sz <= view_budget
                        {
                            scratch.pool.recycle_row(ViewRowJson::Focus(unsplit));
                            next_cursor = Some((cur, 0));
                            break;
                        }
                        if total_m == 0 || m_start >= total_m {
                            if rows.is_empty() {
                                used += full_sz;
                                rows.push(ViewRowJson::Focus(unsplit));
                                cur += 1;
                                cur_sub = 0;
                                continue;
                            }
                            scratch.pool.recycle_row(ViewRowJson::Focus(unsplit));
                            next_cursor = Some((cur, cur_sub));
                            break;
                        }

                        // Need to fragment members across pages: move members back to buffer and
                        // partition cleanly.
                        let (key_str, name_str, summary, step_handles) = match unsplit {
                            FocusRowJson::Net {
                                key,
                                name,
                                summary,
                                mut members,
                                text_handles,
                                ..
                            } => {
                                std::mem::swap(&mut members, &mut scratch.net_members_buf);
                                scratch.pool.recycle_member_vec(members);
                                (key, name, summary, text_handles)
                            }
                            _ => unreachable!(),
                        };

                        let sub_cap =
                            view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE);
                        let key_ref = key_str.as_str();
                        let name_ref = name_str.as_str();
                        let summary_ref = summary.as_str();
                        let handles_ref = step_handles.as_slice();
                        let mut dummy_scratch = Vec::new();
                        partition_slice_fragments_into(
                            &scratch.net_members_buf,
                            (sub_cap, sub_cap),
                            &mut scratch.part_frags,
                            |slice, tot, _| {
                                let probe = FocusRowProbe::Net {
                                    kind: "net",
                                    key: key_ref,
                                    part: Some(1),
                                    of: Some(tot as u32),
                                    name: name_ref,
                                    net_kind: kind_str,
                                    pins: pin_count,
                                    hub: is_hub,
                                    ground_reference: is_ground_ref,
                                    summary: summary_ref,
                                    members: slice,
                                    members_truncated,
                                    text_handles: handles_ref,
                                };
                                measure_json_row(&probe, &mut dummy_scratch)
                            },
                        );
                        let frag_idx = scratch
                            .part_frags
                            .iter()
                            .position(|&(s, _)| s == m_start)
                            .unwrap_or_else(|| {
                                scratch
                                    .part_frags
                                    .iter()
                                    .position(|&(s, e)| m_start >= s && m_start < e)
                                    .unwrap_or(0)
                            });
                        let (_, frag_end) = scratch.part_frags[frag_idx];
                        let total_frags = scratch.part_frags.len();
                        let mut frag_members = scratch
                            .pool
                            .take_member_vec_min_cap(frag_end.saturating_sub(m_start));
                        for (idx, m) in scratch.net_members_buf.drain(..).enumerate() {
                            if idx >= m_start && idx < frag_end {
                                frag_members.push(m);
                            } else {
                                scratch.pool.recycle_net_member(m);
                            }
                        }
                        let frag_row = FocusRowJson::Net {
                            kind: Cow::Borrowed("net"),
                            key: key_str,
                            part: (total_frags > 1).then_some((frag_idx + 1) as u32),
                            of: (total_frags > 1).then_some(total_frags as u32),
                            name: name_str,
                            net_kind: Cow::Borrowed(kind_str),
                            pins: pin_count,
                            hub: is_hub,
                            ground_reference: is_ground_ref,
                            summary,
                            members: frag_members,
                            members_truncated,
                            text_handles: step_handles,
                        };
                        let frag_sz = measure_json_row(&frag_row, &mut scratch.row_scratch);
                        if rows.is_empty()
                            || used + sep + frag_sz + JSON_ELISION_RESERVE <= view_budget
                        {
                            used += sep + frag_sz;
                            rows.push(ViewRowJson::Focus(frag_row));
                            if frag_end < total_m {
                                next_cursor = Some((cur, frag_end + 1));
                                break;
                            }
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            scratch.pool.recycle_row(ViewRowJson::Focus(frag_row));
                            next_cursor = Some((cur, cur_sub));
                            break;
                        }
                    }
                }
            }

            let shown = rows.len();
            let elided = next_cursor.map(|(step_p, sub_p)| {
                let remaining = total_steps.saturating_sub(step_p);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Focus {
                        root: CursorEntity::from_entity(circuit, root),
                        depth,
                        step_pos: step_p as u32,
                        sub_pos: sub_p as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: scratch.pool.clone_str("focus"),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(part_cnt),
                    nets: Some(net_cnt),
                    depth: Some(depth),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 4. `since` view
// ---------------------------------------------------------------------------

fn render_since_view(
    circuit: &Circuit,
    journal: &Journal,
    findings: &[FindingItem],
    pos: (u64, usize, usize),
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> Result<RenderedView, ViewError> {
    render_since_inner(
        circuit,
        journal,
        Some(findings),
        pos,
        (format, view_budget),
        scratch,
        None,
    )
    .map(|opt| opt.expect("non-streaming since always yields a RenderedView"))
}

fn render_since_inner(
    circuit: &Circuit,
    journal: &Journal,
    findings: Option<&[FindingItem]>,
    pos: (u64, usize, usize),
    opts: (Format, usize),
    scratch: &mut RenderScratch,
    stream_out: Option<&mut Vec<u8>>,
) -> Result<Option<RenderedView>, ViewError> {
    let (from_rev, start_event_pos, start_sub_pos) = pos;
    let (format, view_budget) = opts;
    let (requested, base, current) =
        match query_since_with(circuit, journal, from_rev, &mut scratch.since)? {
            SinceView::UnknownRevision { requested, current } => {
                return Err(ViewError::UnknownRevision { requested, current });
            }
            SinceView::Truncated {
                requested,
                base,
                current,
            } => (requested, base, current),
            SinceView::Delta {
                from, to, events, ..
            } => {
                if let Some(out) = stream_out
                    && stream::write_whole_since_delta_json(to, events, out)
                {
                    return Ok(None);
                }
                let mut delta_scratch = SinceDeltaScratch {
                    pool: &mut scratch.pool,
                    tokens: &mut scratch.since_line_tokens,
                    row_scratch: &mut scratch.row_scratch,
                    cursor_raw: &mut scratch.cursor_raw,
                    work_str: &mut scratch.work_str,
                };
                return Ok(Some(render_since_delta(
                    circuit,
                    (from, to),
                    events,
                    (start_event_pos, start_sub_pos),
                    view_budget,
                    format,
                    &mut delta_scratch,
                )));
            }
        };
    let findings = findings.unwrap_or_else(|| circuit.all_findings());
    Ok(Some(render_since_truncated(
        circuit,
        findings,
        (requested, base, current),
        start_sub_pos,
        view_budget,
        format,
        scratch,
    )))
}

struct SinceDeltaScratch<'a> {
    pool: &'a mut ScratchPool,
    tokens: &'a mut Vec<SinceLineToken>,
    row_scratch: &'a mut Vec<u8>,
    cursor_raw: &'a mut Vec<u8>,
    work_str: &'a mut String,
}

fn render_since_delta(
    circuit: &Circuit,
    rev_range: (u64, u64),
    events: &[JournalEvent],
    pos: (usize, usize),
    view_budget: usize,
    format: Format,
    scratch: &mut SinceDeltaScratch<'_>,
) -> RenderedView {
    let (from, to) = rev_range;
    let (start_event_pos, start_sub_pos) = pos;
    let total_events = events.len();
    let field_budget = compute_field_budget(view_budget, 6);
    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, scratch.pool);
            acc.push(
                scratch
                    .pool
                    .clone_str("# lines/1 since: E kind ... ; tokens after the tag are data"),
            );
            let header_idx = acc.lines.len();
            let cont_suffix = if start_sub_pos > 0 {
                " continuing=since"
            } else {
                ""
            };
            let mut h = scratch.pool.take_string();
            let _ = write!(
                h,
                "= since rev={to} from={from} to={to} events={total_events} shown={total_events}{cont_suffix}"
            );
            acc.push(h);

            let mut cur = start_event_pos;
            let mut cur_sub = start_sub_pos;
            let mut shown = 0usize;
            let mut next_cursor: Option<(usize, usize)> = None;

            let short_cap = if view_budget == usize::MAX {
                STRING_TRUNCATE_THRESHOLD
            } else {
                let eff = field_budget.min(SINCE_LINES_TOKEN_CAP);
                (eff.saturating_sub(32) / 18).min(32)
            };
            while cur < total_events {
                if cur_sub == 0
                    && short_cap > 0
                    && !matches!(events[cur], JournalEvent::Finding { .. })
                    && event_all_strings_within(&events[cur], short_cap)
                {
                    events[cur].format_ck9_line(scratch.work_str);
                    if (view_budget == usize::MAX || scratch.work_str.len() <= 512)
                        && acc.fits_with_reserve(
                            scratch.work_str,
                            ELISION_LINE_RESERVE,
                            view_budget,
                        )
                    {
                        acc.push(scratch.pool.clone_str(scratch.work_str));
                        shown += 1;
                        cur += 1;
                        continue;
                    }
                }
                let min_prefix = build_since_line_tokens_with(
                    circuit,
                    events,
                    cur,
                    field_budget,
                    view_budget,
                    scratch.tokens,
                    scratch.pool,
                );
                let (started, stop_sub) = emit_since_tokens_lines(
                    scratch.tokens,
                    min_prefix,
                    cur_sub,
                    view_budget,
                    &mut acc,
                    scratch.work_str,
                    scratch.pool,
                );
                if started {
                    shown += 1;
                }
                if let Some(ns) = stop_sub {
                    next_cursor = Some((cur, ns));
                    break;
                }
                cur += 1;
                cur_sub = 0;
            }

            scratch.work_str.clear();
            let _ = write!(
                scratch.work_str,
                "= since rev={to} from={from} to={to} events={total_events} shown={shown}{cont_suffix}"
            );
            acc.replace_header(header_idx, scratch.work_str);

            let elided = next_cursor.map(|(ev_p, sub_p)| {
                let remaining = total_events.saturating_sub(ev_p);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: from,
                        event_pos: ev_p as u32,
                        sub_pos: sub_p as u32,
                    },
                )
                .encode_into(scratch.cursor_raw, &mut cursor);
                let mut el_line = scratch.pool.take_string();
                let _ = write!(
                    el_line,
                    ". {remaining} more events; next since cursor={cursor}"
                );
                acc.push(el_line);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: scratch.pool.clone_str("since"),
                revision: to,
                counts: ViewCountsJson {
                    events: Some(total_events),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = scratch.pool.take_rows_vec();
            let mut used = VIEW_WRAPPER_RESERVE;
            let mut cur = start_event_pos;
            let mut cur_sub = start_sub_pos;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total_events {
                let row = event_to_json_with(circuit, events, cur, field_budget, scratch.pool);
                let full_sz = measure_json_row(&row, scratch.row_scratch);
                let sep = usize::from(!rows.is_empty());
                if cur_sub == 0
                    && (view_budget == usize::MAX
                        || used + sep + full_sz + JSON_ELISION_RESERVE <= view_budget)
                {
                    used += sep + full_sz;
                    rows.push(ViewRowJson::Since(row));
                    cur += 1;
                    cur_sub = 0;
                    continue;
                }
                if cur_sub == 0
                    && !rows.is_empty()
                    && VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + full_sz <= view_budget
                {
                    scratch.pool.recycle_row(ViewRowJson::Since(row));
                    next_cursor = Some((cur, 0));
                    break;
                }

                scratch.work_str.clear();
                let _ = write!(scratch.work_str, "since:{from}:{cur}");
                let key_str = scratch.work_str.as_str();
                match row {
                    SinceRowJson::Finding {
                        added, id, handles, ..
                    } => {
                        let frags = build_finding_json_frags(
                            &id,
                            &handles,
                            scratch.row_scratch,
                            |fid, ip, io, hs, hp, ho| SinceRowJson::Finding {
                                added,
                                key: Some(key_str.to_owned()),
                                part: Some(1),
                                of: Some(1),
                                id: fid,
                                id_part: ip,
                                id_of: io,
                                handles: hs,
                                handle_part: hp,
                                handle_of: ho,
                            },
                        );
                        scratch.pool.recycle_string(id);
                        scratch.pool.recycle_lines_vec(handles);
                        let frag = &frags[cur_sub.min(frags.len().saturating_sub(1))];
                        let mut f_handles = scratch.pool.take_lines_vec();
                        for h in &frag.handles {
                            f_handles.push(scratch.pool.clone_str(h));
                        }
                        let frag_row = SinceRowJson::Finding {
                            added,
                            key: Some(scratch.pool.clone_str(key_str)),
                            part: Some(frag.part),
                            of: Some(frag.of),
                            id: scratch.pool.clone_str(&frag.id),
                            id_part: frag.id_part,
                            id_of: frag.id_of,
                            handles: f_handles,
                            handle_part: frag.handle_part,
                            handle_of: frag.handle_of,
                        };
                        let sz = measure_json_row(&frag_row, scratch.row_scratch);
                        if rows.is_empty() || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                        {
                            used += sep + sz;
                            rows.push(ViewRowJson::Since(frag_row));
                            if cur_sub + 1 < frags.len() {
                                next_cursor = Some((cur, cur_sub + 1));
                                break;
                            }
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            scratch.pool.recycle_row(ViewRowJson::Since(frag_row));
                            next_cursor = Some((cur, cur_sub));
                            break;
                        }
                    }
                    other => {
                        let frags = build_since_json_frags(other, key_str, scratch.row_scratch);
                        let frag_row = frags[cur_sub.min(frags.len().saturating_sub(1))].clone();
                        let sz = measure_json_row(&frag_row, scratch.row_scratch);
                        if rows.is_empty() || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                        {
                            used += sep + sz;
                            rows.push(ViewRowJson::Since(frag_row));
                            if cur_sub + 1 < frags.len() {
                                next_cursor = Some((cur, cur_sub + 1));
                                break;
                            }
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            scratch.pool.recycle_row(ViewRowJson::Since(frag_row));
                            next_cursor = Some((cur, cur_sub));
                            break;
                        }
                    }
                }
            }

            let shown = rows.len();
            let elided = next_cursor.map(|(ev_p, sub_p)| {
                let remaining = total_events.saturating_sub(ev_p);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: from,
                        event_pos: ev_p as u32,
                        sub_pos: sub_p as u32,
                    },
                )
                .encode_into(scratch.cursor_raw, &mut cursor);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: scratch.pool.clone_str("since"),
                revision: to,
                counts: ViewCountsJson {
                    events: Some(total_events),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

fn render_since_truncated(
    circuit: &Circuit,
    findings: &[FindingItem],
    revs: (u64, u64, u64),
    start_item_pos: usize,
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> RenderedView {
    let (requested, base, current) = revs;
    collect_summary_into(circuit, findings, &mut scratch.summary);

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, &mut scratch.pool);
            acc.push(scratch.pool.clone_str(
                "# lines/1 since: E event ... ; truncated falls back to summary ; tokens after the tag are data",
            ));
            let mut h = scratch.pool.take_string();
            let _ = write!(
                h,
                "= since rev={current} requested={requested} base={base} status=\"history truncated at {base}\""
            );
            acc.push(h);
            let next_pos = append_summary_lines_paged(
                circuit,
                start_item_pos,
                &mut acc,
                view_budget,
                false,
                scratch,
            );
            let elided = next_pos.map(|(rem, npos)| {
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: requested,
                        event_pos: 0,
                        sub_pos: npos as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                let mut el_line = scratch.pool.take_string();
                let _ = write!(el_line, ". {rem} more items; next since cursor={cursor}");
                acc.push(el_line);
                ElidedInfo {
                    count: rem,
                    next: cursor,
                }
            });
            RenderedView {
                view: scratch.pool.clone_str("since"),
                revision: current,
                counts: ViewCountsJson {
                    parts: Some(scratch.summary.parts),
                    pins: Some(scratch.summary.pins),
                    nets: Some(scratch.summary.nets),
                    hubs: Some(scratch.summary.hubs),
                    rails: Some(scratch.summary.rails.len()),
                    truncated: Some(1),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = scratch.pool.take_rows_vec();
            let mut used = VIEW_WRAPPER_RESERVE;
            if start_item_pos == 0 {
                let mut msg = scratch.pool.take_string();
                let _ = write!(msg, "history truncated at {base}");
                let marker = ViewRowJson::Since(SinceRowJson::Truncated {
                    message: msg,
                    requested,
                    base,
                    current,
                });
                used += measure_json_row(&marker, &mut scratch.row_scratch);
                rows.push(marker);
            }
            let next_pos = append_summary_json_paged(
                circuit,
                start_item_pos,
                &mut rows,
                &mut used,
                view_budget,
                scratch,
            );
            let elided = next_pos.map(|(rem, npos)| {
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: requested,
                        event_pos: 0,
                        sub_pos: npos as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                ElidedInfo {
                    count: rem,
                    next: cursor,
                }
            });
            RenderedView {
                view: scratch.pool.clone_str("since"),
                revision: current,
                counts: ViewCountsJson {
                    parts: Some(scratch.summary.parts),
                    pins: Some(scratch.summary.pins),
                    nets: Some(scratch.summary.nets),
                    hubs: Some(scratch.summary.hubs),
                    rails: Some(scratch.summary.rails.len()),
                    truncated: Some(1),
                    shown: Some(rows.len()),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

fn emit_since_tokens_lines(
    tokens: &[SinceLineToken],
    min_prefix: usize,
    start_sub: usize,
    view_budget: usize,
    acc: &mut LinesAccumulator,
    line_buf: &mut String,
    pool: &mut ScratchPool,
) -> (bool, Option<usize>) {
    let total = tokens.len();
    line_buf.clear();
    let mut cur_sub = start_sub;
    let mut started = false;

    if cur_sub == 0 {
        for (i, tok) in tokens.iter().enumerate() {
            if i > 0 {
                line_buf.push(' ');
            }
            tok.write_ck9(line_buf);
            if view_budget != usize::MAX && line_buf.len() > 512 {
                break;
            }
        }
        let whole_len_ok = view_budget == usize::MAX || line_buf.len() <= 512;
        if whole_len_ok && acc.fits_with_reserve(line_buf, ELISION_LINE_RESERVE, view_budget) {
            acc.push(pool.clone_str(line_buf));
            return (true, None);
        }
        let fresh_fits = whole_len_ok
            && (view_budget == usize::MAX
                || VIEW_WRAPPER_RESERVE
                    + 180
                    + ELISION_LINE_RESERVE
                    + line_buf.len().max(json_encoded_string_len(line_buf))
                    <= view_budget);
        if acc.lines.len() > 2 && fresh_fits {
            return (false, Some(0));
        }

        line_buf.clear();
        let prefix_end = min_prefix.min(total);
        for (i, tok) in tokens[..prefix_end].iter().enumerate() {
            if i > 0 {
                line_buf.push(' ');
            }
            tok.write_ck9(line_buf);
        }
        cur_sub = prefix_end;
        while cur_sub < total {
            let before = line_buf.len();
            line_buf.push(' ');
            tokens[cur_sub].write_ck9(line_buf);
            let over = view_budget != usize::MAX && line_buf.len() > 512;
            if over || !acc.fits_with_reserve(line_buf, ELISION_LINE_RESERVE, view_budget) {
                line_buf.truncate(before);
                break;
            }
            cur_sub += 1;
        }
        if acc.fits_with_reserve(line_buf, ELISION_LINE_RESERVE, view_budget)
            || acc.lines.len() == 2
        {
            acc.push(pool.clone_str(line_buf));
            started = true;
        } else {
            return (false, Some(0));
        }
    }

    while cur_sub < total {
        line_buf.clear();
        line_buf.push('+');
        let line_start = cur_sub;
        while cur_sub < total {
            let before = line_buf.len();
            line_buf.push(' ');
            tokens[cur_sub].write_ck9(line_buf);
            let over = view_budget != usize::MAX && line_buf.len() > 512;
            if cur_sub > line_start
                && (over || !acc.fits_with_reserve(line_buf, ELISION_LINE_RESERVE, view_budget))
            {
                line_buf.truncate(before);
                break;
            }
            cur_sub += 1;
        }
        if acc.fits_with_reserve(line_buf, ELISION_LINE_RESERVE, view_budget)
            || acc.lines.len() == 2
        {
            acc.push(pool.clone_str(line_buf));
            started = true;
        } else {
            return (started, Some(line_start));
        }
    }

    (started, None)
}

// ---------------------------------------------------------------------------
// 5. `findings` view
// ---------------------------------------------------------------------------

fn render_findings_view(
    ctx: &RenderEnv<'_>,
    filter: (Option<u8>, Option<Entity>),
    pos: (usize, usize),
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> RenderedView {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    let findings = ctx.findings;
    let (tier, handle) = filter;
    let (start_pos, start_sub) = pos;
    let rev = circuit.revision();
    let pre_sorted = circuit.is_pre_sorted_findings(findings);
    collect_filtered_findings_indices_with(
        circuit,
        doc,
        symbols,
        findings,
        (pre_sorted, tier, handle),
        &mut scratch.work_str,
        &mut scratch.finding_indices,
    );
    let total = scratch.finding_indices.len();

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, &mut scratch.pool);
            acc.push(scratch.pool.clone_str(
                "# lines/1 findings: F id severity evidence handles ... ; tokens after the tag are data",
            ));
            let header_idx = acc.lines.len();
            let cont_suffix = if start_sub > 0 {
                " continuing=finding"
            } else {
                ""
            };
            let mut h = scratch.pool.take_string();
            let _ = write!(
                h,
                "= findings rev={rev} total={total} shown={total}{cont_suffix}"
            );
            acc.push(h);

            let mut cur = start_pos;
            let mut cur_sub = start_sub;
            let mut shown = 0usize;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total {
                let f = &findings[scratch.finding_indices[cur]];
                build_finding_line_pieces_into(
                    &f.id,
                    &f.handles,
                    view_budget,
                    &mut scratch.finding_pieces,
                );
                let pieces = std::mem::take(&mut scratch.finding_pieces);
                scratch.work_str2.clear();
                let _ = write!(
                    scratch.work_str2,
                    " {} {}",
                    f.severity.as_str(),
                    evidence_tier_str(f.evidence)
                );
                let mut suffix_buf = scratch.pool.take_string();
                std::mem::swap(&mut suffix_buf, &mut scratch.work_str2);
                let (started, stop_sub) = emit_finding_lines_common(
                    "F ",
                    &suffix_buf,
                    (&f.id, &f.handles, &pieces),
                    cur_sub,
                    view_budget,
                    &mut acc,
                    scratch,
                );
                scratch.pool.recycle_string(suffix_buf);
                scratch.finding_pieces = pieces;
                if started {
                    shown += 1;
                }
                if let Some(ns) = stop_sub {
                    next_cursor = Some((cur, ns));
                    break;
                }
                cur += 1;
                cur_sub = 0;
            }

            scratch.work_str.clear();
            let _ = write!(
                scratch.work_str,
                "= findings rev={rev} total={total} shown={shown}{cont_suffix}"
            );
            acc.replace_header(header_idx, &scratch.work_str);

            let elided = next_cursor.map(|(fp, sp)| {
                let remaining = total.saturating_sub(fp);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Findings {
                        tier,
                        handle: handle.map(|e| CursorEntity::from_entity(circuit, e)),
                        finding_pos: fp as u32,
                        sub_pos: sp as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                let mut el_line = scratch.pool.take_string();
                let _ = write!(
                    el_line,
                    ". {remaining} more findings; next findings cursor={cursor}"
                );
                acc.push(el_line);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: scratch.pool.clone_str("findings"),
                revision: rev,
                counts: ViewCountsJson {
                    total: Some(total),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = scratch.pool.take_rows_vec();
            let mut used = VIEW_WRAPPER_RESERVE;
            let mut cur = start_pos;
            let mut cur_sub = start_sub;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total {
                let f = &findings[scratch.finding_indices[cur]];
                let mut f_handles = scratch.pool.take_lines_vec();
                for h in &f.handles {
                    f_handles.push(scratch.pool.clone_str(h));
                }
                let unsplit = FindingRowJson {
                    kind: Cow::Borrowed("finding"),
                    key: None,
                    part: None,
                    of: None,
                    id: scratch.pool.clone_str(&f.id),
                    id_part: None,
                    id_of: None,
                    tier: f.tier,
                    severity: f.severity,
                    evidence: scratch.pool.clone_str(evidence_tier_str(f.evidence)),
                    handles: f_handles,
                    handle_part: None,
                    handle_of: None,
                };
                let full_sz = measure_json_row(&unsplit, &mut scratch.row_scratch);
                let sep = usize::from(!rows.is_empty());

                if cur_sub == 0
                    && (view_budget == usize::MAX
                        || used + sep + full_sz + JSON_ELISION_RESERVE <= view_budget)
                {
                    used += sep + full_sz;
                    rows.push(ViewRowJson::Finding(unsplit));
                    cur += 1;
                    cur_sub = 0;
                    continue;
                }
                if cur_sub == 0
                    && !rows.is_empty()
                    && VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + full_sz <= view_budget
                {
                    scratch.pool.recycle_row(ViewRowJson::Finding(unsplit));
                    next_cursor = Some((cur, 0));
                    break;
                }
                scratch.pool.recycle_row(ViewRowJson::Finding(unsplit));

                scratch.work_str.clear();
                let _ = write!(scratch.work_str, "finding:{cur}");
                let key_str = scratch.work_str.as_str();
                let ev_static = evidence_tier_str(f.evidence);
                let frags = build_finding_json_frags(
                    &f.id,
                    &f.handles,
                    &mut scratch.row_scratch,
                    |fid, ip, io, hs, hp, ho| FindingRowJson {
                        kind: Cow::Borrowed("finding"),
                        key: Some(key_str.to_owned()),
                        part: Some(1),
                        of: Some(1),
                        id: fid,
                        id_part: ip,
                        id_of: io,
                        tier: f.tier,
                        severity: f.severity,
                        evidence: ev_static.to_owned(),
                        handles: hs,
                        handle_part: hp,
                        handle_of: ho,
                    },
                );
                let frag = &frags[cur_sub.min(frags.len().saturating_sub(1))];
                let mut frag_handles = scratch.pool.take_lines_vec();
                for h in &frag.handles {
                    frag_handles.push(scratch.pool.clone_str(h));
                }
                let frag_row = FindingRowJson {
                    kind: Cow::Borrowed("finding"),
                    key: Some(scratch.pool.clone_str(key_str)),
                    part: Some(frag.part),
                    of: Some(frag.of),
                    id: scratch.pool.clone_str(&frag.id),
                    id_part: frag.id_part,
                    id_of: frag.id_of,
                    tier: f.tier,
                    severity: f.severity,
                    evidence: scratch.pool.clone_str(ev_static),
                    handles: frag_handles,
                    handle_part: frag.handle_part,
                    handle_of: frag.handle_of,
                };
                let frag_sz = measure_json_row(&frag_row, &mut scratch.row_scratch);
                if rows.is_empty() || used + sep + frag_sz + JSON_ELISION_RESERVE <= view_budget {
                    used += sep + frag_sz;
                    rows.push(ViewRowJson::Finding(frag_row));
                    if cur_sub + 1 < frags.len() {
                        next_cursor = Some((cur, cur_sub + 1));
                        break;
                    }
                    cur += 1;
                    cur_sub = 0;
                } else {
                    scratch.pool.recycle_row(ViewRowJson::Finding(frag_row));
                    next_cursor = Some((cur, cur_sub));
                    break;
                }
            }
            let shown = rows.len();
            let elided = next_cursor.map(|(fp, sp)| {
                let remaining = total.saturating_sub(fp);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Findings {
                        tier,
                        handle: handle.map(|e| CursorEntity::from_entity(circuit, e)),
                        finding_pos: fp as u32,
                        sub_pos: sp as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: scratch.pool.clone_str("findings"),
                revision: rev,
                counts: ViewCountsJson {
                    total: Some(total),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 6. `path` view
// ---------------------------------------------------------------------------

fn render_path_view(
    ctx: &RenderEnv<'_>,
    endpoints: (Entity, Entity),
    pos: (usize, usize),
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> RenderedView {
    let (from, to) = endpoints;
    let (start_step, start_sub) = pos;
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    let rev = circuit.revision();

    let (found, hops) = shortest_non_hub_path_with(
        circuit,
        doc,
        symbols,
        from,
        to,
        &mut scratch.path_steps,
        &mut scratch.path,
    );
    let total_steps = scratch.path_steps.len();
    scratch.work_str2.clear();
    from.write_typed_handle(circuit, &mut scratch.work_str2);
    scratch.work_str3.clear();
    to.write_typed_handle(circuit, &mut scratch.work_str3);
    let field_budget = compute_field_budget(view_budget, 8);

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, &mut scratch.pool);
            acc.push(scratch.pool.clone_str(
                "# lines/1 path: P part ... ; N net name key kind pins ; tokens after the tag are data",
            ));
            let header_idx = acc.lines.len();
            let mut cont_suffix = scratch.pool.take_string();
            if start_sub > 0
                && start_step < total_steps
                && let GraphNode::Part(pr) = scratch.path_steps[start_step]
            {
                let _ = write!(cont_suffix, " continuing=part:{}", circuit.part_id(pr).0);
            }
            let mut h = scratch.pool.take_string();
            let _ = write!(
                h,
                "= path rev={rev} found={found} hops={hops} steps={total_steps} shown={total_steps} from={} to={}{}",
                scratch.work_str2, scratch.work_str3, cont_suffix
            );
            acc.push(h);

            let mut cur = start_step;
            let mut cur_sub = start_sub;
            let mut shown = 0usize;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total_steps {
                match scratch.path_steps[cur] {
                    GraphNode::Part(pr) => {
                        let (started, stop_pin) = emit_part_step_lines(
                            ctx,
                            pr,
                            cur_sub,
                            field_budget,
                            view_budget,
                            &mut acc,
                            scratch,
                        );
                        if started {
                            shown += 1;
                        }
                        if let Some(np) = stop_pin {
                            next_cursor = Some((cur, np));
                            break;
                        }
                        cur += 1;
                        cur_sub = 0;
                    }
                    GraphNode::Net(nr) => {
                        let pin_count = circuit.net_pins(nr).len();
                        let kind_str = net_kind_str(circuit.net_kind(nr));
                        scratch.work_str.clear();
                        scratch.work_str.push_str("N ");
                        format_net_name_budgeted(circuit, nr, field_budget, &mut scratch.work_str);
                        scratch.work_str.push(' ');
                        let mut key_tmp = scratch.pool.take_string();
                        format_net_key_bounded_into(circuit, nr, field_budget, &mut key_tmp);
                        scratch.work_str.push_str(&key_tmp);
                        scratch.pool.recycle_string(key_tmp);
                        let _ = write!(scratch.work_str, " {kind_str} {pin_count}");
                        if circuit.net_is_hub(nr) {
                            scratch.work_str.push_str(" hub");
                        }
                        if acc.fits_with_reserve(
                            &scratch.work_str,
                            ELISION_LINE_RESERVE,
                            view_budget,
                        ) || acc.lines.len() == 2
                        {
                            acc.push(scratch.pool.clone_str(&scratch.work_str));
                            shown += 1;
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            next_cursor = Some((cur, 0));
                            break;
                        }
                    }
                }
            }

            scratch.work_str.clear();
            let _ = write!(
                scratch.work_str,
                "= path rev={rev} found={found} hops={hops} steps={total_steps} shown={shown} from={} to={}{}",
                scratch.work_str2, scratch.work_str3, cont_suffix
            );
            scratch.pool.recycle_string(cont_suffix);
            acc.replace_header(header_idx, &scratch.work_str);

            let elided = next_cursor.map(|(sp, subp)| {
                let remaining = total_steps.saturating_sub(sp);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Path {
                        from: CursorEntity::from_entity(circuit, from),
                        to: CursorEntity::from_entity(circuit, to),
                        step_pos: sp as u32,
                        sub_pos: subp as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                let mut el_line = scratch.pool.take_string();
                let _ = write!(
                    el_line,
                    ". {remaining} more steps; next path cursor={cursor}"
                );
                acc.push(el_line);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: scratch.pool.clone_str("path"),
                revision: rev,
                counts: ViewCountsJson {
                    found: Some(usize::from(found)),
                    hops: Some(hops),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = scratch.pool.take_rows_vec();
            let mut used = VIEW_WRAPPER_RESERVE;
            let mut cur = start_step;
            let mut cur_sub = start_sub;
            let mut next_cursor: Option<(usize, usize)> = None;
            // `PathStepJson::Part` adds `"path_role":"part",` (19 bytes) on top of `PartRowJson`.
            const PATH_PART_TAG_OVERHEAD: usize = 19;

            while cur < total_steps {
                match scratch.path_steps[cur] {
                    GraphNode::Part(pr) => {
                        match fit_part_step_json(
                            circuit,
                            symbols,
                            pr,
                            cur_sub,
                            (used, view_budget, rows.is_empty()),
                            PATH_PART_TAG_OVERHEAD,
                            scratch,
                        ) {
                            Ok((part_row, next_pin)) => {
                                let sep = usize::from(!rows.is_empty());
                                let sz = measure_json_row(&part_row, &mut scratch.row_scratch)
                                    + PATH_PART_TAG_OVERHEAD;
                                used += sep + sz;
                                rows.push(ViewRowJson::Path(PathStepJson::Part(part_row)));
                                if let Some(np) = next_pin {
                                    next_cursor = Some((cur, np));
                                    break;
                                }
                                cur += 1;
                                cur_sub = 0;
                            }
                            Err(stop_pin) => {
                                next_cursor = Some((cur, stop_pin));
                                break;
                            }
                        }
                    }
                    GraphNode::Net(nr) => {
                        let mut key = scratch.pool.take_string();
                        format_net_key_bounded_into(circuit, nr, field_budget, &mut key);
                        let mut name = scratch.pool.take_string();
                        fit_net_display_for_json_into(circuit, nr, field_budget, &mut name);
                        let step_json = PathStepJson::Net {
                            kind: Cow::Borrowed("net"),
                            key,
                            name,
                            net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
                            pins: circuit.net_pins(nr).len(),
                            hub: circuit.net_is_hub(nr),
                        };
                        let sz = measure_json_row(&step_json, &mut scratch.row_scratch);
                        let sep = usize::from(!rows.is_empty());
                        if rows.is_empty()
                            || view_budget == usize::MAX
                            || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                        {
                            used += sep + sz;
                            rows.push(ViewRowJson::Path(step_json));
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            scratch.pool.recycle_row(ViewRowJson::Path(step_json));
                            next_cursor = Some((cur, 0));
                            break;
                        }
                    }
                }
            }
            let shown = rows.len();
            let elided = next_cursor.map(|(sp, subp)| {
                let remaining = total_steps.saturating_sub(sp);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Path {
                        from: CursorEntity::from_entity(circuit, from),
                        to: CursorEntity::from_entity(circuit, to),
                        step_pos: sp as u32,
                        sub_pos: subp as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: scratch.pool.clone_str("path"),
                revision: rev,
                counts: ViewCountsJson {
                    found: Some(usize::from(found)),
                    hops: Some(hops),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 7. `check` view
// ---------------------------------------------------------------------------

fn render_check_view(
    circuit: &Circuit,
    resolved: &ResolvedCheck,
    start_step: usize,
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> RenderedView {
    let rev = circuit.revision();
    let field_budget = compute_field_budget(view_budget, 6);

    let bound_entity_handle = |ent: Entity, out: &mut String| {
        out.clear();
        match ent {
            Entity::Net(nr) => {
                format_net_key_bounded_into(circuit, nr, field_budget, out);
            }
            other => other.write_typed_handle(circuit, out),
        }
    };

    let mut left_h = scratch.pool.take_string();
    let mut right_h = scratch.pool.take_string();
    scratch.check_ev_nets.clear();
    let (mode, matched): (&'static str, bool) = match resolved {
        ResolvedCheck::PinOnNet {
            pin,
            pin_net,
            target_net,
            matched,
        } => {
            scratch.check_ev_nets.push(("pin_net", *pin_net));
            if pin_net != target_net {
                scratch.check_ev_nets.push(("target_net", *target_net));
            }
            bound_entity_handle(Entity::Pin(*pin), &mut left_h);
            bound_entity_handle(Entity::Net(*target_net), &mut right_h);
            ("pin_on_net", *matched)
        }
        ResolvedCheck::ShareNet {
            a,
            b,
            shared_nets,
            matched,
        } => {
            for &nr in shared_nets {
                scratch.check_ev_nets.push(("shared", nr));
            }
            bound_entity_handle(*a, &mut left_h);
            bound_entity_handle(*b, &mut right_h);
            ("share_net", *matched)
        }
    };

    let total_ev = scratch.check_ev_nets.len();

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, &mut scratch.pool);
            acc.push(scratch.pool.clone_str(
                "# lines/1 check: N net key kind pins [hub] ; tokens after the tag are data",
            ));
            let answer = if matched { "yes" } else { "no" };
            let mut h = scratch.pool.take_string();
            let _ = write!(
                h,
                "= check rev={rev} match={answer} mode={mode} left={left_h} right={right_h}"
            );
            acc.push(h);
            scratch.pool.recycle_string(left_h);
            scratch.pool.recycle_string(right_h);

            let mut cur = start_step;
            let mut shown = 0usize;
            while cur < total_ev {
                let (_, nr) = scratch.check_ev_nets[cur];
                scratch.work_str.clear();
                scratch.work_str.push_str("N ");
                format_net_name_budgeted(circuit, nr, field_budget, &mut scratch.work_str);
                scratch.work_str.push(' ');
                format_net_key_bounded_into(circuit, nr, field_budget, &mut scratch.work_str2);
                scratch.work_str.push_str(&scratch.work_str2);
                let _ = write!(
                    scratch.work_str,
                    " {} {}",
                    net_kind_str(circuit.net_kind(nr)),
                    circuit.net_pins(nr).len()
                );
                if circuit.net_is_hub(nr) {
                    scratch.work_str.push_str(" hub");
                }
                if shown == 0
                    || acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
                {
                    acc.push(scratch.pool.clone_str(&scratch.work_str));
                    shown += 1;
                    cur += 1;
                } else {
                    break;
                }
            }
            let elided = if cur < total_ev {
                let remaining = total_ev - cur;
                let target = match resolved {
                    ResolvedCheck::PinOnNet {
                        pin, target_net, ..
                    } => CursorTarget::CheckPinOnNet {
                        part: circuit.pin_part_id(*pin),
                        pin: circuit.pin_index(*pin),
                        net_rank: net_cd18_rank(circuit, *target_net),
                        step_pos: cur as u32,
                    },
                    ResolvedCheck::ShareNet { a, b, .. } => CursorTarget::CheckShareNet {
                        a: CursorEntity::from_entity(circuit, *a),
                        b: CursorEntity::from_entity(circuit, *b),
                        step_pos: cur as u32,
                    },
                };
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(circuit, target)
                    .encode_into(&mut scratch.cursor_raw, &mut cursor);
                let mut el_line = scratch.pool.take_string();
                let _ = write!(
                    el_line,
                    ". {remaining} more nets; next check cursor={cursor}"
                );
                acc.push(el_line);
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };
            RenderedView {
                view: scratch.pool.clone_str("check"),
                revision: rev,
                counts: ViewCountsJson {
                    matched: Some(usize::from(matched)),
                    nets: Some(total_ev),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            while let Some(ev) = scratch.check_all_ev.pop() {
                scratch.pool.recycle_string(ev.name);
                scratch.pool.recycle_string(ev.key);
            }
            for &(role, nr) in &scratch.check_ev_nets {
                let mut name = scratch.pool.take_string();
                fit_net_display_for_json_into(circuit, nr, field_budget, &mut name);
                let mut key = scratch.pool.take_string();
                format_net_key_bounded_into(circuit, nr, field_budget, &mut key);
                scratch.check_all_ev.push(CheckNetEvidenceJson {
                    role: Cow::Borrowed(role),
                    name,
                    key,
                    net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
                    pins: circuit.net_pins(nr).len(),
                    hub: circuit.net_is_hub(nr),
                });
            }
            let base_cap = view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE);
            scratch.work_str.clear();
            let _ = write!(scratch.work_str, "check:{mode}:{left_h}:{right_h}");
            let (slice_end, key_opt, part_num, of_num) = if total_ev == 0 {
                (0, None, None, None)
            } else if view_budget == usize::MAX {
                (total_ev, None, None, None)
            } else {
                let check_key_ref = scratch.work_str.as_str();
                let left_ref = left_h.as_str();
                let right_ref = right_h.as_str();
                let mut dummy_scratch = Vec::new();
                partition_slice_fragments_into(
                    &scratch.check_all_ev,
                    (base_cap, base_cap),
                    &mut scratch.part_frags,
                    |items, tot, _| {
                        let probe = CheckRowJsonProbe {
                            kind: "check",
                            key: Some(check_key_ref),
                            part: Some(1),
                            of: Some(tot as u32),
                            mode,
                            matched,
                            left: left_ref,
                            right: right_ref,
                            evidence_nets: items,
                        };
                        measure_json_row(&probe, &mut dummy_scratch)
                    },
                );
                if scratch.part_frags.len() <= 1 && start_step == 0 {
                    (total_ev, None, None, None)
                } else {
                    let frag_idx = scratch
                        .part_frags
                        .iter()
                        .position(|&(s, _)| s == start_step)
                        .unwrap_or_else(|| {
                            scratch
                                .part_frags
                                .iter()
                                .position(|&(s, e)| start_step >= s && start_step < e)
                                .unwrap_or(0)
                        });
                    let (_, end) = scratch.part_frags[frag_idx];
                    (
                        end,
                        Some(scratch.pool.clone_str(check_key_ref)),
                        Some((frag_idx + 1) as u32),
                        Some(scratch.part_frags.len() as u32),
                    )
                }
            };
            let mut ev_slice = scratch.pool.take_check_ev_vec();
            for (idx, ev) in scratch.check_all_ev.drain(..).enumerate() {
                if idx >= start_step && idx < slice_end {
                    ev_slice.push(ev);
                } else {
                    scratch.pool.recycle_string(ev.name);
                    scratch.pool.recycle_string(ev.key);
                }
            }
            let shown_nets = ev_slice.len();
            let row = CheckRowJson {
                kind: Cow::Borrowed("check"),
                key: key_opt,
                part: part_num,
                of: of_num,
                mode: Cow::Borrowed(mode),
                matched,
                left: left_h,
                right: right_h,
                evidence_nets: ev_slice,
            };
            let elided = if slice_end < total_ev {
                let remaining = total_ev - slice_end;
                let target = match resolved {
                    ResolvedCheck::PinOnNet {
                        pin, target_net, ..
                    } => CursorTarget::CheckPinOnNet {
                        part: circuit.pin_part_id(*pin),
                        pin: circuit.pin_index(*pin),
                        net_rank: net_cd18_rank(circuit, *target_net),
                        step_pos: slice_end as u32,
                    },
                    ResolvedCheck::ShareNet { a, b, .. } => CursorTarget::CheckShareNet {
                        a: CursorEntity::from_entity(circuit, *a),
                        b: CursorEntity::from_entity(circuit, *b),
                        step_pos: slice_end as u32,
                    },
                };
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(circuit, target)
                    .encode_into(&mut scratch.cursor_raw, &mut cursor);
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };
            let mut rows = scratch.pool.take_rows_vec();
            rows.push(ViewRowJson::Check(row));
            RenderedView {
                view: scratch.pool.clone_str("check"),
                revision: rev,
                counts: ViewCountsJson {
                    matched: Some(usize::from(matched)),
                    nets: Some(total_ev),
                    shown: Some(shown_nets),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 8. `summary` view
// ---------------------------------------------------------------------------

fn render_summary_view(
    circuit: &Circuit,
    findings: &[FindingItem],
    item_pos: usize,
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> RenderedView {
    let rev = circuit.revision();
    collect_summary_into(circuit, findings, &mut scratch.summary);

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, &mut scratch.pool);
            acc.push(scratch.pool.clone_str(
                "# lines/1 summary: N name key kind pins [hub] ; F tier count ; tokens after the tag are data",
            ));
            let next_pos =
                append_summary_lines_paged(circuit, item_pos, &mut acc, view_budget, true, scratch);
            let elided = next_pos.map(|(rem, npos)| {
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Summary {
                        item_pos: npos as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                let mut el_line = scratch.pool.take_string();
                let _ = write!(el_line, ". {rem} more items; next summary cursor={cursor}");
                acc.push(el_line);
                ElidedInfo {
                    count: rem,
                    next: cursor,
                }
            });
            RenderedView {
                view: scratch.pool.clone_str("summary"),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(scratch.summary.parts),
                    pins: Some(scratch.summary.pins),
                    nets: Some(scratch.summary.nets),
                    hubs: Some(scratch.summary.hubs),
                    rails: Some(scratch.summary.rails.len()),
                    tier0: Some(scratch.summary.finding_counts.tier0),
                    tier1: Some(scratch.summary.finding_counts.tier1),
                    tier2: Some(scratch.summary.finding_counts.tier2),
                    tier3: Some(scratch.summary.finding_counts.tier3),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = scratch.pool.take_rows_vec();
            let mut used = VIEW_WRAPPER_RESERVE;
            let next_pos = append_summary_json_paged(
                circuit,
                item_pos,
                &mut rows,
                &mut used,
                view_budget,
                scratch,
            );
            let elided = next_pos.map(|(rem, npos)| {
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Summary {
                        item_pos: npos as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                ElidedInfo {
                    count: rem,
                    next: cursor,
                }
            });
            RenderedView {
                view: scratch.pool.clone_str("summary"),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(scratch.summary.parts),
                    pins: Some(scratch.summary.pins),
                    nets: Some(scratch.summary.nets),
                    hubs: Some(scratch.summary.hubs),
                    rails: Some(scratch.summary.rails.len()),
                    tier0: Some(scratch.summary.finding_counts.tier0),
                    tier1: Some(scratch.summary.finding_counts.tier1),
                    tier2: Some(scratch.summary.finding_counts.tier2),
                    tier3: Some(scratch.summary.finding_counts.tier3),
                    shown: Some(rows.len()),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum SummaryEntry {
    Rail(NetRow),
    TopNet(NetRow),
    TierCount(u8, usize),
    FindingSummary,
}

fn collect_summary_entries_into(
    sum: &SummaryScratch,
    format: Format,
    entries: &mut Vec<SummaryEntry>,
) {
    entries.clear();
    for &nr in &sum.rails {
        entries.push(SummaryEntry::Rail(nr));
    }
    for &nr in &sum.top_non_hub_nets {
        entries.push(SummaryEntry::TopNet(nr));
    }
    match format {
        Format::Lines => {
            for (tier, count) in [
                (0u8, sum.finding_counts.tier0),
                (1, sum.finding_counts.tier1),
                (2, sum.finding_counts.tier2),
                (3, sum.finding_counts.tier3),
            ] {
                entries.push(SummaryEntry::TierCount(tier, count));
            }
        }
        Format::Json => {
            entries.push(SummaryEntry::FindingSummary);
        }
    }
}

fn format_summary_net_line(
    circuit: &Circuit,
    nr: NetRow,
    field_budget: usize,
    is_rail: bool,
    out: &mut String,
    key_buf: &mut String,
) {
    out.clear();
    out.push_str("N ");
    format_net_name_budgeted(circuit, nr, field_budget, out);
    out.push(' ');
    format_net_key_bounded_into(circuit, nr, field_budget, key_buf);
    out.push_str(key_buf);
    let _ = write!(
        out,
        " {} {}",
        net_kind_str(circuit.net_kind(nr)),
        circuit.net_pins(nr).len()
    );
    if is_rail && circuit.net_is_hub(nr) {
        out.push_str(" hub");
    }
}

fn append_summary_lines_paged(
    circuit: &Circuit,
    item_pos: usize,
    acc: &mut LinesAccumulator,
    view_budget: usize,
    emit_header: bool,
    scratch: &mut RenderScratch,
) -> Option<(usize, usize)> {
    let rev = circuit.revision();
    let field_budget = compute_field_budget(view_budget, 6);
    if emit_header {
        let mut h = scratch.pool.take_string();
        let _ = write!(
            h,
            "= summary rev={rev} parts={} pins={} nets={} hubs={} rails={} top_nets={} findings={}",
            scratch.summary.parts,
            scratch.summary.pins,
            scratch.summary.nets,
            scratch.summary.hubs,
            scratch.summary.rails.len(),
            scratch.summary.top_non_hub_nets.len(),
            scratch.summary.finding_counts.total()
        );
        acc.push(h);
    }

    collect_summary_entries_into(
        &scratch.summary,
        Format::Lines,
        &mut scratch.summary_entries,
    );
    let total = scratch.summary_entries.len();
    let mut cur = item_pos.min(total);
    let mut emitted_here = 0usize;

    while cur < total {
        match scratch.summary_entries[cur] {
            SummaryEntry::Rail(nr) => {
                format_summary_net_line(
                    circuit,
                    nr,
                    field_budget,
                    true,
                    &mut scratch.work_str,
                    &mut scratch.work_str2,
                );
            }
            SummaryEntry::TopNet(nr) => {
                format_summary_net_line(
                    circuit,
                    nr,
                    field_budget,
                    false,
                    &mut scratch.work_str,
                    &mut scratch.work_str2,
                );
            }
            SummaryEntry::TierCount(tier, count) => {
                scratch.work_str.clear();
                let _ = write!(scratch.work_str, "F tier{tier} info declared {count}");
            }
            SummaryEntry::FindingSummary => unreachable!("Lines uses TierCount entries"),
        }
        if emitted_here == 0
            || acc.fits_with_reserve(&scratch.work_str, ELISION_LINE_RESERVE, view_budget)
        {
            acc.push(scratch.pool.clone_str(&scratch.work_str));
            emitted_here += 1;
            cur += 1;
        } else {
            return Some((total - cur, cur));
        }
    }
    None
}

fn append_summary_json_paged(
    circuit: &Circuit,
    item_pos: usize,
    rows: &mut Vec<ViewRowJson>,
    used: &mut usize,
    view_budget: usize,
    scratch: &mut RenderScratch,
) -> Option<(usize, usize)> {
    let field_budget = compute_field_budget(view_budget, 6);
    collect_summary_entries_into(&scratch.summary, Format::Json, &mut scratch.summary_entries);
    let total = scratch.summary_entries.len();
    let mut cur = item_pos.min(total);

    while cur < total {
        let row = match scratch.summary_entries[cur] {
            SummaryEntry::Rail(nr) => {
                let mut name = scratch.pool.take_string();
                fit_net_display_for_json_into(circuit, nr, field_budget, &mut name);
                let mut key = scratch.pool.take_string();
                format_net_key_bounded_into(circuit, nr, field_budget, &mut key);
                SummaryRowJson::Rail {
                    name,
                    key,
                    net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
                    pins: circuit.net_pins(nr).len(),
                    hub: circuit.net_is_hub(nr),
                    ground_reference: circuit.net_is_ground_reference(nr),
                }
            }
            SummaryEntry::TopNet(nr) => {
                let mut name = scratch.pool.take_string();
                fit_net_display_for_json_into(circuit, nr, field_budget, &mut name);
                let mut key = scratch.pool.take_string();
                format_net_key_bounded_into(circuit, nr, field_budget, &mut key);
                SummaryRowJson::TopNet {
                    name,
                    key,
                    net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
                    pins: circuit.net_pins(nr).len(),
                    hub: false,
                }
            }
            SummaryEntry::FindingSummary => SummaryRowJson::FindingSummary {
                tier0: scratch.summary.finding_counts.tier0,
                tier1: scratch.summary.finding_counts.tier1,
                tier2: scratch.summary.finding_counts.tier2,
                tier3: scratch.summary.finding_counts.tier3,
                total: scratch.summary.finding_counts.total(),
            },
            SummaryEntry::TierCount(..) => unreachable!("Json uses FindingSummary entry"),
        };
        let sz = measure_json_row(&row, &mut scratch.row_scratch);
        let sep = usize::from(!rows.is_empty());
        if rows.is_empty()
            || view_budget == usize::MAX
            || *used + sep + sz + JSON_ELISION_RESERVE <= view_budget
        {
            *used += sep + sz;
            rows.push(ViewRowJson::Summary(row));
            cur += 1;
        } else {
            scratch.pool.recycle_row(ViewRowJson::Summary(row));
            return Some((total - cur, cur));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 9. `text` view (`CK15`, `CTC-view-03`, `CTC-view-05`)
// ---------------------------------------------------------------------------

fn write_text_target_handle(target: TextTarget, out: &mut String) {
    out.clear();
    match target {
        TextTarget::PartDesignator(id) => {
            let _ = write!(out, "part:{}:designator", id.0);
        }
        TextTarget::PartValue(id) => {
            let _ = write!(out, "part:{}:value", id.0);
        }
        TextTarget::LabelText(id) => {
            let _ = write!(out, "label:{}:text", id.0);
        }
    }
}

fn render_text_view(
    circuit: &Circuit,
    doc: &omnia_doc::Doc,
    target: TextTarget,
    offset: usize,
    view_budget: usize,
    format: Format,
    scratch: &mut RenderScratch,
) -> Result<RenderedView, ViewError> {
    let rev = circuit.revision();
    let full = resolve_text_target(circuit, doc, target)?;
    let mut handle = scratch.pool.take_string();
    write_text_target_handle(target, &mut handle);
    let total_bytes = full.len();

    let slice_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        // Reserve room for `#`, `=`, `S text <handle> <offset> <total> `, JSON wrapper, and `.` elision.
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 200)
    };

    let (start, end, cont) = slice_text_page(circuit, target, full, offset, slice_budget);
    let slice = &full[start..end];

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, &mut scratch.pool);
            acc.push(scratch.pool.clone_str(
                "# lines/1 text: S text handle offset total slice ; tokens after the tag are data",
            ));
            let mut h_line = scratch.pool.take_string();
            let _ = write!(
                h_line,
                "= text rev={rev} handle={handle} offset={start} total={total_bytes} bytes={}",
                slice.len()
            );
            acc.push(h_line);
            let mut s_line = scratch.pool.take_string();
            let _ = write!(s_line, "S text {handle} {start} {total_bytes} ");
            scratch.pool.recycle_string(handle);
            let _ = crate::keys::write_ck9_quoted(&mut s_line, slice);
            acc.push(s_line);

            let elided = cont.map(|(remaining, cursor)| {
                let mut el_line = scratch.pool.take_string();
                let _ = write!(
                    el_line,
                    ". {remaining} more bytes; next text cursor={cursor}"
                );
                acc.push(el_line);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            Ok(RenderedView {
                view: scratch.pool.clone_str("text"),
                revision: rev,
                counts: ViewCountsJson {
                    total: Some(total_bytes),
                    shown: Some(slice.len()),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            })
        }
        Format::Json => {
            let row = TextSliceRowJson {
                kind: Cow::Borrowed("text"),
                handle,
                offset: start,
                total_bytes,
                text: scratch.pool.clone_str(slice),
            };
            let elided = cont.map(|(remaining, cursor)| ElidedInfo {
                count: remaining,
                next: cursor,
            });
            let mut rows = scratch.pool.take_rows_vec();
            rows.push(ViewRowJson::Text(row));
            Ok(RenderedView {
                view: scratch.pool.clone_str("text"),
                revision: rev,
                counts: ViewCountsJson {
                    total: Some(total_bytes),
                    shown: Some(slice.len()),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            })
        }
    }
}

// ===========================================================================
// Strict `CK9` (`lines/1`) Parser for `CINV9` and `CTC-inj-01`
// ===========================================================================

/// Parsed CK9 field: full text, a `CK15`-truncated preview with `text` handle, or a numbered
/// `+id`/`+part` continuation fragment (`CK15`, `CINV7`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedField {
    Text(String),
    Truncated {
        preview: String,
        omitted_bytes: usize,
        handle: String,
    },
    Fragment {
        text: String,
        part: u32,
        of: u32,
        is_id: bool,
    },
}

/// Parsed CK9 pin reference (`<des>.<num>` or `<des>#<idx>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedPinRef {
    Number {
        designator: ParsedField,
        number: ParsedField,
    },
    Index {
        designator: ParsedField,
        index: u32,
    },
}

/// Parsed pin-to-net pair in a `P` or `+` line (`<pin>:<net>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPinNet {
    pub pin: ParsedField,
    pub net: ParsedField,
}

/// Parsed `lines/1` record (`CK9`, section 9.2, `CINV9`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedLine {
    Legend(String),
    Header {
        view: String,
        tokens: Vec<String>,
    },
    Part {
        designator: ParsedField,
        symbol: ParsedField,
        value: ParsedField,
        pins: Vec<ParsedPinNet>,
    },
    Net {
        name: ParsedField,
        key: String,
        kind: String,
        pins: usize,
        hub: bool,
    },
    Alias(ParsedField),
    Members(Vec<ParsedPinRef>),
    Event {
        kind: String,
        tokens: Vec<String>,
    },
    Finding {
        id: ParsedField,
        severity: String,
        evidence: String,
        handles: Vec<ParsedField>,
    },
    Structure(Vec<String>),
    Continuation(Vec<ParsedPinNet>),
    ContinuationFields(Vec<ParsedField>),
    Elision {
        raw: String,
        cursor: Option<String>,
    },
}

/// Error returned by [`parse_lines`] when a line violates the `CK9` grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseLineError {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for ParseLineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseLineError {}

/// Parses `lines/1` text back into typed [`ParsedLine`] records, enforcing `CK9` ASCII-only
/// printable characters, valid tags, and unambiguous quoting (`CINV9`, `CTC-inj-01`).
pub fn parse_lines(input: &str) -> Result<Vec<ParsedLine>, ParseLineError> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let mut records = Vec::new();
    let mut expect_part_cont = false;
    let mut last_data_tag: Option<&'static str> = None;
    for (idx, line) in input.split('\n').enumerate() {
        let line_no = idx + 1;
        if line.is_empty() {
            return Err(ParseLineError {
                line: line_no,
                message: "empty line in lines/1 output".to_owned(),
            });
        }
        if !line.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
            return Err(ParseLineError {
                line: line_no,
                message: "non-printable-ASCII byte in lines/1 output".to_owned(),
            });
        }

        let (tag, rest) = match line.split_once(' ') {
            Some((t, r)) => (t, r),
            None => (line, ""),
        };
        let parsed = match tag {
            "#" => {
                last_data_tag = None;
                expect_part_cont = false;
                ParsedLine::Legend(rest.to_owned())
            }
            "=" => {
                last_data_tag = None;
                let mut parts = split_ck9_space_tokens(rest, line_no)?;
                if parts.is_empty() {
                    return Err(ParseLineError {
                        line: line_no,
                        message: "header missing view name".to_owned(),
                    });
                }
                let view = parts.remove(0);
                expect_part_cont = parts.iter().any(|t| t.starts_with("continuing=part:"));
                ParsedLine::Header {
                    view,
                    tokens: parts,
                }
            }
            "P" => {
                last_data_tag = Some("P");
                parse_part_line(rest, line_no)?
            }
            "N" => {
                last_data_tag = Some("N");
                parse_net_line(rest, line_no)?
            }
            "A" => {
                last_data_tag = Some("A");
                let (field, rem) =
                    parse_ck9_possibly_truncated_prefix(rest).ok_or_else(|| ParseLineError {
                        line: line_no,
                        message: "invalid A alias field".to_owned(),
                    })?;
                if !rem.trim().is_empty() {
                    return Err(ParseLineError {
                        line: line_no,
                        message: "trailing tokens on A line".to_owned(),
                    });
                }
                ParsedLine::Alias(field)
            }
            "M" => {
                last_data_tag = Some("M");
                parse_members_line(rest, line_no)?
            }
            "E" => {
                last_data_tag = Some("E");
                let mut tokens = split_ck9_space_tokens(rest, line_no)?;
                if tokens.is_empty() {
                    return Err(ParseLineError {
                        line: line_no,
                        message: "E line missing event kind".to_owned(),
                    });
                }
                let kind = tokens.remove(0);
                ParsedLine::Event { kind, tokens }
            }
            "F" => {
                last_data_tag = Some("F");
                parse_finding_line(rest, line_no)?
            }
            "S" => {
                last_data_tag = Some("S");
                ParsedLine::Structure(split_ck9_space_tokens(rest, line_no)?)
            }
            "+" => {
                let is_part_cont =
                    last_data_tag == Some("P") || (last_data_tag.is_none() && expect_part_cont);
                if is_part_cont {
                    let mut pins = Vec::new();
                    for tok in split_ck9_space_tokens(rest, line_no)? {
                        pins.push(parse_pin_net_token(&tok, line_no)?);
                    }
                    ParsedLine::Continuation(pins)
                } else {
                    let mut fields = Vec::new();
                    for tok in split_ck9_space_tokens(rest, line_no)? {
                        if tok == "->" {
                            fields.push(ParsedField::Text(tok));
                        } else {
                            fields.push(parse_net_field_exact(&tok, line_no)?);
                        }
                    }
                    ParsedLine::ContinuationFields(fields)
                }
            }
            "." => {
                let cursor = rest.split_once("cursor=").map(|(_, c)| c.trim().to_owned());
                ParsedLine::Elision {
                    raw: rest.to_owned(),
                    cursor,
                }
            }
            other => {
                return Err(ParseLineError {
                    line: line_no,
                    message: format!("unknown record tag `{other}`"),
                });
            }
        };
        records.push(parsed);
    }
    Ok(records)
}

fn parse_part_line(rest: &str, line_no: usize) -> Result<ParsedLine, ParseLineError> {
    let tokens = split_ck9_space_tokens(rest, line_no)?;
    if tokens.len() < 3 {
        return Err(ParseLineError {
            line: line_no,
            message: "P line requires designator, symbol, and value".to_owned(),
        });
    }
    let designator = parse_field_exact(&tokens[0], line_no)?;
    let symbol = parse_field_exact(&tokens[1], line_no)?;
    let value = parse_field_exact(&tokens[2], line_no)?;
    let mut pins = Vec::new();
    if tokens.len() > 3 {
        if tokens[3] != "|" {
            return Err(ParseLineError {
                line: line_no,
                message: "expected `|` before pin:net pairs on P line".to_owned(),
            });
        }
        for tok in &tokens[4..] {
            pins.push(parse_pin_net_token(tok, line_no)?);
        }
    }
    Ok(ParsedLine::Part {
        designator,
        symbol,
        value,
        pins,
    })
}

fn parse_net_line(rest: &str, line_no: usize) -> Result<ParsedLine, ParseLineError> {
    let tokens = split_ck9_space_tokens(rest, line_no)?;
    if tokens.len() < 4 {
        return Err(ParseLineError {
            line: line_no,
            message: "N line requires name, key, kind, and pins".to_owned(),
        });
    }
    let name = parse_net_field_exact(&tokens[0], line_no)?;
    let key = tokens[1].clone();
    let kind = tokens[2].clone();
    let pins: usize = tokens[3].parse().map_err(|_| ParseLineError {
        line: line_no,
        message: "invalid pin count on N line".to_owned(),
    })?;
    let hub = match tokens.get(4).map(String::as_str) {
        Some("hub") if tokens.len() == 5 => true,
        None => false,
        Some(other) => {
            return Err(ParseLineError {
                line: line_no,
                message: format!("unexpected trailing token `{other}` on N line"),
            });
        }
    };
    Ok(ParsedLine::Net {
        name,
        key,
        kind,
        pins,
        hub,
    })
}

fn parse_members_line(rest: &str, line_no: usize) -> Result<ParsedLine, ParseLineError> {
    let tokens = split_ck9_space_tokens(rest, line_no)?;
    let mut members = Vec::with_capacity(tokens.len());
    for tok in tokens {
        members.push(parse_pin_ref_token(&tok, line_no)?);
    }
    Ok(ParsedLine::Members(members))
}

fn parse_finding_line(rest: &str, line_no: usize) -> Result<ParsedLine, ParseLineError> {
    let tokens = split_ck9_space_tokens(rest, line_no)?;
    if tokens.len() < 3 {
        return Err(ParseLineError {
            line: line_no,
            message: "F line requires id, severity, and evidence".to_owned(),
        });
    }
    let id = parse_field_exact(&tokens[0], line_no)?;
    let severity = tokens[1].clone();
    let evidence = tokens[2].clone();
    let mut handles = Vec::new();
    for tok in &tokens[3..] {
        handles.push(parse_field_exact(tok, line_no)?);
    }
    Ok(ParsedLine::Finding {
        id,
        severity,
        evidence,
        handles,
    })
}

fn parse_pin_net_token(tok: &str, line_no: usize) -> Result<ParsedPinNet, ParseLineError> {
    let (pin, after_pin) = if let Some(idx_str) = tok.strip_prefix('#') {
        let end = idx_str
            .bytes()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(idx_str.len());
        let p_str = &tok[..1 + end];
        (ParsedField::Text(p_str.to_owned()), &tok[1 + end..])
    } else {
        parse_ck9_possibly_truncated_prefix(tok).ok_or_else(|| ParseLineError {
            line: line_no,
            message: format!("invalid pin token in `{tok}`"),
        })?
    };
    let net_slice = after_pin.strip_prefix(':').ok_or_else(|| ParseLineError {
        line: line_no,
        message: format!("missing `:` in pin:net token `{tok}`"),
    })?;
    let net = parse_net_field_exact(net_slice, line_no)?;
    Ok(ParsedPinNet { pin, net })
}

fn parse_pin_ref_token(tok: &str, line_no: usize) -> Result<ParsedPinRef, ParseLineError> {
    let (des, rest) = parse_ck9_possibly_truncated_prefix(tok).ok_or_else(|| ParseLineError {
        line: line_no,
        message: format!("invalid designator in member token `{tok}`"),
    })?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let num = parse_field_exact(after_dot, line_no)?;
        return Ok(ParsedPinRef::Number {
            designator: des,
            number: num,
        });
    }
    if let Some(after_hash) = rest.strip_prefix('#') {
        let index: u32 = after_hash.parse().map_err(|_| ParseLineError {
            line: line_no,
            message: format!("invalid pin index in member token `{tok}`"),
        })?;
        return Ok(ParsedPinRef::Index {
            designator: des,
            index,
        });
    }
    Err(ParseLineError {
        line: line_no,
        message: format!("invalid pin ref `{tok}`"),
    })
}

fn parse_net_field_exact(tok: &str, line_no: usize) -> Result<ParsedField, ParseLineError> {
    if tok.starts_with("N(") && tok.ends_with(')') {
        return Ok(ParsedField::Text(tok.to_owned()));
    }
    parse_field_exact(tok, line_no)
}

fn parse_field_exact(tok: &str, line_no: usize) -> Result<ParsedField, ParseLineError> {
    let (field, rem) = parse_ck9_possibly_truncated_prefix(tok).ok_or_else(|| ParseLineError {
        line: line_no,
        message: format!("invalid CK9 field `{tok}`"),
    })?;
    if !rem.is_empty() {
        return Err(ParseLineError {
            line: line_no,
            message: format!("trailing characters `{rem}` in field `{tok}`"),
        });
    }
    Ok(field)
}

fn parse_ck9_possibly_truncated_prefix(s: &str) -> Option<(ParsedField, &str)> {
    if s.starts_with('"') {
        let (text, rem) = parse_ck9_quoted_prefix(s)?;
        if let Some(after_plus) = rem.strip_prefix('+') {
            if let Some((is_id, after_tag)) = after_plus
                .strip_prefix("id(")
                .map(|r| (true, r))
                .or_else(|| after_plus.strip_prefix("part(").map(|r| (false, r)))
                && let Some(close_idx) = after_tag.find(')')
                && let Some((p_str, of_str)) = after_tag[..close_idx].split_once('/')
                && let (Ok(part), Ok(of)) = (p_str.parse::<u32>(), of_str.parse::<u32>())
                && part >= 1
                && part <= of
            {
                return Some((
                    ParsedField::Fragment {
                        text,
                        part,
                        of,
                        is_id,
                    },
                    &after_tag[close_idx + 1..],
                ));
            }
            let digits_end = after_plus
                .bytes()
                .position(|b| !b.is_ascii_digit())
                .unwrap_or(after_plus.len());
            if digits_end > 0 {
                let omitted_bytes: usize = after_plus[..digits_end].parse().ok()?;
                let after_digits = &after_plus[digits_end..];
                if let Some(after_open) = after_digits.strip_prefix("(text:")
                    && let Some(close_idx) = after_open.find(')')
                {
                    let handle = after_open[..close_idx].to_owned();
                    return Some((
                        ParsedField::Truncated {
                            preview: text,
                            omitted_bytes,
                            handle,
                        },
                        &after_open[close_idx + 1..],
                    ));
                }
            }
        }
        return Some((ParsedField::Text(text), rem));
    }

    let (bare, rem) = parse_ck9_field_prefix(s)?;
    Some((ParsedField::Text(bare), rem))
}

/// Splits a record body by ASCII spaces outside CK9 quotes and `N(...)` generated names.
fn split_ck9_space_tokens(s: &str, line_no: usize) -> Result<Vec<String>, ParseLineError> {
    let bytes = s.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut in_quotes = false;
        while i < bytes.len() {
            let b = bytes[i];
            if in_quotes {
                if b == b'\\' {
                    i += 2;
                    if i > bytes.len() {
                        return Err(ParseLineError {
                            line: line_no,
                            message: "unterminated escape in quoted token".to_owned(),
                        });
                    }
                    continue;
                }
                if b == b'"' {
                    in_quotes = false;
                }
                i += 1;
            } else if b == b'"' {
                in_quotes = true;
                i += 1;
            } else if b == b' ' {
                break;
            } else {
                i += 1;
            }
        }
        if in_quotes {
            return Err(ParseLineError {
                line: line_no,
                message: "unterminated quoted token".to_owned(),
            });
        }
        tokens.push(s[start..i].to_owned());
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use omnia_doc::Doc;
    use omnia_symbols::SymbolLibrary;

    use super::*;

    fn reassemble_since_finding_lines(lines: &[String]) -> Vec<(bool, String, Vec<String>)> {
        let parsed = parse_lines(&lines.join("\n")).expect("since finding lines/1 must parse");
        let mut out: Vec<(bool, String, Vec<String>)> = Vec::new();
        let mut id_buf = String::new();
        let mut handle_buf = String::new();

        for pl in parsed {
            match pl {
                ParsedLine::Event { kind, tokens } if kind == "finding" => {
                    let added = match tokens[0].as_str() {
                        "added" => true,
                        "cleared" => false,
                        other => panic!("unexpected finding action `{other}`"),
                    };
                    out.push((added, String::new(), Vec::new()));
                    let cur = out.last_mut().unwrap();
                    let id_field = parse_field_exact(&tokens[1], 1).expect("valid finding id");
                    match id_field {
                        ParsedField::Text(s) => cur.1 = s,
                        ParsedField::Fragment {
                            text,
                            part,
                            of,
                            is_id: true,
                        } => {
                            id_buf.push_str(&text);
                            if part == of {
                                cur.1 = std::mem::take(&mut id_buf);
                            }
                        }
                        other => panic!("unexpected finding event id: {other:?}"),
                    }
                    for tok in &tokens[2..] {
                        match parse_field_exact(tok, 1).expect("valid finding handle") {
                            ParsedField::Text(s) => cur.2.push(s),
                            ParsedField::Fragment {
                                text,
                                part,
                                of,
                                is_id: false,
                            } => {
                                handle_buf.push_str(&text);
                                if part == of {
                                    cur.2.push(std::mem::take(&mut handle_buf));
                                }
                            }
                            other => panic!("unexpected finding event handle: {other:?}"),
                        }
                    }
                }
                ParsedLine::ContinuationFields(fields) => {
                    let cur = out.last_mut().expect("continuation follows finding event");
                    for f in fields {
                        match f {
                            ParsedField::Text(s) => cur.2.push(s),
                            ParsedField::Fragment {
                                text,
                                part,
                                of,
                                is_id: true,
                            } => {
                                id_buf.push_str(&text);
                                if part == of {
                                    cur.1 = std::mem::take(&mut id_buf);
                                }
                            }
                            ParsedField::Fragment {
                                text,
                                part,
                                of,
                                is_id: false,
                            } => {
                                handle_buf.push_str(&text);
                                if part == of {
                                    cur.2.push(std::mem::take(&mut handle_buf));
                                }
                            }
                            other => {
                                panic!("unexpected since finding continuation field: {other:?}")
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(id_buf.is_empty());
        assert!(handle_buf.is_empty());
        out
    }

    fn reassemble_since_finding_json(rows: &[ViewRowJson]) -> Vec<(bool, String, Vec<String>)> {
        let mut out: Vec<(bool, String, Vec<String>)> = Vec::new();
        let mut active_key: Option<String> = None;
        let mut id_buf = String::new();
        let mut handle_buf = String::new();

        for r in rows {
            let ViewRowJson::Since(SinceRowJson::Finding {
                added,
                key,
                id,
                id_part,
                id_of,
                handles,
                handle_part,
                handle_of,
                ..
            }) = r
            else {
                continue;
            };
            let same_group = matches!((&active_key, key), (Some(p), Some(c)) if p == c);
            if !same_group {
                active_key = key.clone();
                out.push((*added, String::new(), Vec::new()));
            }
            let cur = out.last_mut().unwrap();
            match (id_part, id_of) {
                (None, None) => {
                    if cur.1.is_empty() && !id.is_empty() {
                        cur.1 = id.clone();
                    }
                }
                (Some(p), Some(tot)) => {
                    id_buf.push_str(id);
                    if p == tot {
                        cur.1 = std::mem::take(&mut id_buf);
                    }
                }
                other => panic!("unexpected since id_part/id_of: {other:?}"),
            }
            match (handle_part, handle_of) {
                (None, None) => cur.2.extend(handles.clone()),
                (Some(p), Some(tot)) => {
                    assert_eq!(handles.len(), 1);
                    handle_buf.push_str(&handles[0]);
                    if p == tot {
                        cur.2.push(std::mem::take(&mut handle_buf));
                    }
                }
                other => panic!("unexpected since handle_part/handle_of: {other:?}"),
            }
        }
        assert!(id_buf.is_empty());
        assert!(handle_buf.is_empty());
        out
    }

    #[test]
    fn since_finding_events_long_ids_and_handles_both_formats() {
        let doc = Doc::new();
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(&doc, &symbols);

        let h_600 = format!("net:\"{}\"", "N".repeat(600));
        let id_600 = "R".repeat(600);
        let h_1100 = format!("net:\"{}\"", "Q".repeat(1_100));
        let id_4500 = "I".repeat(4_500);
        let h_4500 = format!("net:\"{}\"", "H".repeat(4_500));

        let events = vec![
            JournalEvent::Finding {
                added: true,
                id: Arc::from("finding.since.h600"),
                handles: vec![Arc::from(h_600.as_str()), Arc::from("part:0")],
            },
            JournalEvent::Finding {
                added: false,
                id: Arc::from(id_600.as_str()),
                handles: vec![Arc::from("part:0")],
            },
            JournalEvent::Finding {
                added: true,
                id: Arc::from("finding.since.h1100"),
                handles: vec![Arc::from(h_1100.as_str()), Arc::from(h_1100.as_str())],
            },
            JournalEvent::Finding {
                added: true,
                id: Arc::from(id_4500.as_str()),
                handles: vec![Arc::from(h_4500.as_str())],
            },
        ];
        let expected: Vec<(bool, String, Vec<String>)> = vec![
            (
                true,
                "finding.since.h600".to_owned(),
                vec![h_600, "part:0".to_owned()],
            ),
            (false, id_600, vec!["part:0".to_owned()]),
            (
                true,
                "finding.since.h1100".to_owned(),
                vec![h_1100.clone(), h_1100],
            ),
            (true, id_4500, vec![h_4500]),
        ];

        let collect_since = |budget: usize, format: Format| -> (Vec<RenderedView>, usize) {
            let mut scratch = RenderScratch::new();
            let mut cur_pos = (0usize, 0usize);
            let mut pages = Vec::new();
            loop {
                let mut delta_scratch = SinceDeltaScratch {
                    pool: &mut scratch.pool,
                    tokens: &mut scratch.since_line_tokens,
                    row_scratch: &mut scratch.row_scratch,
                    cursor_raw: &mut scratch.cursor_raw,
                    work_str: &mut scratch.work_str,
                };
                let rv = render_since_delta(
                    &circuit,
                    (0, 0),
                    &events,
                    cur_pos,
                    budget,
                    format,
                    &mut delta_scratch,
                );
                if budget != usize::MAX {
                    let encoded = serde_json::to_vec(&rv).unwrap();
                    assert!(
                        encoded.len() <= budget,
                        "since finding page exceeded budget: {} > {budget}",
                        encoded.len()
                    );
                    if let Some(lines) = &rv.lines {
                        assert!(lines.join("\n").len() <= budget);
                        for line in lines {
                            assert!(line.len() <= 512, "line > 512 bytes: {}", line.len());
                        }
                    }
                }
                let next = rv.elided.as_ref().map(|e| e.next.clone());
                pages.push(rv);
                if let Some(tok) = next {
                    let payload = CursorPayload::decode_checked(&circuit, &tok).unwrap();
                    let CursorTarget::Since {
                        event_pos, sub_pos, ..
                    } = payload.target
                    else {
                        panic!("expected Since cursor");
                    };
                    cur_pos = (event_pos as usize, sub_pos as usize);
                } else {
                    break;
                }
                assert!(pages.len() < 100);
            }
            let count = pages.len();
            (pages, count)
        };

        let bounded_view_budget = 4096 - OUTER_ENVELOPE_RESERVE;
        let (unb_l, unb_l_cnt) = collect_since(usize::MAX, Format::Lines);
        assert_eq!(unb_l_cnt, 1);
        let unb_l_all: Vec<String> = unb_l.into_iter().flat_map(|v| v.lines.unwrap()).collect();
        assert_eq!(reassemble_since_finding_lines(&unb_l_all), expected);

        let (unb_j, unb_j_cnt) = collect_since(usize::MAX, Format::Json);
        assert_eq!(unb_j_cnt, 1);
        let unb_j_all: Vec<ViewRowJson> = unb_j.into_iter().flat_map(|v| v.rows.unwrap()).collect();
        assert_eq!(reassemble_since_finding_json(&unb_j_all), expected);

        let (paged_l, paged_l_cnt) = collect_since(bounded_view_budget, Format::Lines);
        assert!(paged_l_cnt >= 4);
        let paged_l_all: Vec<String> = paged_l.into_iter().flat_map(|v| v.lines.unwrap()).collect();
        assert_eq!(reassemble_since_finding_lines(&paged_l_all), expected);

        let (paged_j, paged_j_cnt) = collect_since(bounded_view_budget, Format::Json);
        assert!(paged_j_cnt >= 4);
        let paged_j_all: Vec<ViewRowJson> =
            paged_j.into_iter().flat_map(|v| v.rows.unwrap()).collect();
        assert_eq!(reassemble_since_finding_json(&paged_j_all), expected);
    }

    #[test]
    fn cb4_whole_since_streaming_bytes_equal_structured_serialization() {
        use std::sync::Arc;

        use omnia_doc::{Doc, LabelId, PartId, WireId};
        use omnia_symbols::SymbolLibrary;

        use crate::journal::{MemberDisplay, NetEndpoint};

        let doc = Doc::new();
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(&doc, &symbols);

        let ep_pin = NetEndpoint {
            key: CircuitKey::Pin {
                part: PartId(3),
                pin: 1,
            },
            name: Arc::from("N(R3.2)"),
        };
        let ep_wire = NetEndpoint {
            key: CircuitKey::Wire(WireId(7)),
            name: Arc::from("N(wire:7)"),
        };
        let ep_lbl = NetEndpoint {
            key: CircuitKey::Label(Arc::from("A\"B\\C\nD")),
            name: Arc::from("A\"B\\C\nD"),
        };

        let events = vec![
            JournalEvent::Split {
                from: ep_pin.clone(),
                to: vec![ep_wire.clone(), ep_lbl.clone()],
            },
            JournalEvent::Merge {
                from: vec![ep_pin.clone(), ep_wire.clone()],
                to: ep_lbl.clone(),
            },
            JournalEvent::Rename {
                from: ep_pin.clone(),
                to: ep_lbl.clone(),
            },
            JournalEvent::Move {
                member: MemberDisplay::Pin {
                    part: PartId(3),
                    pin: 0,
                    designator: Arc::from("R\"1"),
                    pin_number: Some(Arc::from("A")),
                },
                from: ep_pin.clone(),
                to: ep_wire.clone(),
            },
            JournalEvent::Move {
                member: MemberDisplay::Pin {
                    part: PartId(4),
                    pin: 2,
                    designator: Arc::from("U1"),
                    pin_number: None,
                },
                from: ep_wire.clone(),
                to: ep_lbl.clone(),
            },
            JournalEvent::Move {
                member: MemberDisplay::Label {
                    id: LabelId(9),
                    text: Arc::from("VCC"),
                },
                from: ep_lbl.clone(),
                to: ep_pin.clone(),
            },
            JournalEvent::Value {
                part: PartId(5),
                designator: Arc::from("R5"),
                from: Arc::from("1k"),
                to: Arc::from("4.7k\t\"quoted\""),
            },
            JournalEvent::Param {
                part: PartId(6),
                designator: Arc::from("C1"),
                name: Arc::from("temp"),
                from: None,
                to: Some(Arc::from("85C")),
            },
            JournalEvent::Param {
                part: PartId(6),
                designator: Arc::from("C1"),
                name: Arc::from("tol"),
                from: Some(Arc::from("5%")),
                to: None,
            },
            JournalEvent::Def {
                part: PartId(7),
                designator: Arc::from("U2"),
                from_source_id: Arc::from("lib:old"),
                from_hash: None,
                to_source_id: Arc::from("lib:new"),
                to_hash: Some([0xAB; 32]),
            },
            JournalEvent::Designator {
                part: PartId(8),
                from: Arc::from("R1"),
                to: Arc::from("R10"),
            },
            JournalEvent::Label {
                label: LabelId(2),
                from: Arc::from("net_a"),
                to: Arc::from("net\\b"),
            },
            JournalEvent::AddPart {
                part: PartId(10),
                designator: Arc::from("L1"),
                value: Arc::from("10u"),
            },
            JournalEvent::RemovePart {
                part: PartId(11),
                designator: Arc::from("D1"),
                value: Arc::from("1N4148"),
            },
            JournalEvent::AddLabel {
                label: LabelId(12),
                text: Arc::from("SIG"),
                net: Some(ep_lbl.clone()),
            },
            JournalEvent::AddLabel {
                label: LabelId(13),
                text: Arc::from("FLOAT"),
                net: None,
            },
            JournalEvent::RemoveLabel {
                label: LabelId(14),
                text: Arc::from("OLD"),
                net: Some(ep_pin.clone()),
            },
            JournalEvent::RemoveLabel {
                label: LabelId(15),
                text: Arc::from("GONE"),
                net: None,
            },
            JournalEvent::Finding {
                added: true,
                id: Arc::from("erc:pin.unconnected"),
                handles: vec![Arc::from("R1.1"), Arc::from("U1.2")],
            },
            JournalEvent::Finding {
                added: false,
                id: Arc::from("erc:net.no_pins"),
                handles: vec![],
            },
        ];

        // 1. JSON byte-for-byte identity against serde_json RenderedDocument serialization.
        let mut streamed_json = Vec::new();
        assert!(stream::write_whole_since_delta_json(
            42,
            &events,
            &mut streamed_json
        ));

        let mut scratch = RenderScratch::new();
        let mut delta_scratch = SinceDeltaScratch {
            pool: &mut scratch.pool,
            tokens: &mut scratch.since_line_tokens,
            row_scratch: &mut scratch.row_scratch,
            cursor_raw: &mut scratch.cursor_raw,
            work_str: &mut scratch.work_str,
        };
        let rv = render_since_delta(
            &circuit,
            (10, 42),
            &events,
            (0, 0),
            usize::MAX,
            Format::Json,
            &mut delta_scratch,
        );
        scratch.doc.views.push(rv);
        let mut structured_json = Vec::new();
        let _ = write_rendered_doc_bytes(&scratch.doc, Format::Json, &mut structured_json);
        assert_eq!(streamed_json, structured_json);

        // 2. Lines fast-path CK9 byte identity for every non-Finding event.
        for (i, ev) in events.iter().enumerate() {
            if matches!(ev, JournalEvent::Finding { .. }) {
                continue;
            }
            let mut fast = String::new();
            ev.format_ck9_line(&mut fast);

            let mut tokens = Vec::new();
            let mut pool = ScratchPool::default();
            let _ = build_since_line_tokens_with(
                &circuit,
                &events,
                i,
                usize::MAX,
                usize::MAX,
                &mut tokens,
                &mut pool,
            );
            let mut tokenized = String::new();
            for (ti, tok) in tokens.iter().enumerate() {
                if ti > 0 {
                    tokenized.push(' ');
                }
                tok.write_ck9(&mut tokenized);
            }
            assert_eq!(fast, tokenized, "line mismatch for event {ev:?}");
        }
    }

    #[test]
    fn cb4_budgeted_since_lines_fast_path_matches_general_token_path() {
        use std::sync::Arc;

        use omnia_doc::{Command, ItemId, Label, Orient, PartId, Pt, TextField, Wire};
        use omnia_symbols::SymbolLibrary;

        use crate::journal::{Journal, MemberDisplay, NetEndpoint};

        let mut doc = Doc::new();
        let symbols = SymbolLibrary::builtin();
        let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        let step = 2_540_000i32;

        // Live part with 23x 0x1f control chars: `ck9_field_json_escaped_len` = 4 + 7*23 = 165.
        let ctrl_23: Arc<str> = Arc::from("\x1f".repeat(23).as_str());
        let p_ctrl = match doc
            .apply(symbols.place_command(
                sym,
                Pt { x: 0, y: 0 },
                Orient::IDENTITY,
                Arc::clone(&ctrl_23),
                Arc::clone(&ctrl_23),
            ))
            .unwrap()
            .added[..]
        {
            [ItemId::Part(id)] => id,
            ref other => panic!("expected placed part, got {other:?}"),
        };

        // Live part with 2x 0x1f control chars wired to form a live `CircuitKey::Pin` net.
        let ctrl_2: Arc<str> = Arc::from("\x1f\x1f");
        let p_pin = match doc
            .apply(symbols.place_command(
                sym,
                Pt { x: 8 * step, y: 0 },
                Orient::IDENTITY,
                Arc::clone(&ctrl_2),
                Arc::from("10k"),
            ))
            .unwrap()
            .added[..]
        {
            [ItemId::Part(id)] => id,
            ref other => panic!("expected placed part, got {other:?}"),
        };
        let pin_a = doc.pins(p_pin).unwrap()[0];
        let pin_b = doc.pins(p_pin).unwrap()[1];
        doc.apply(Command::AddWires(vec![Wire {
            a: pin_a,
            b: Pt {
                x: pin_a.x - step,
                y: pin_a.y,
            },
        }]))
        .unwrap();
        doc.apply(Command::AddLabel(Label {
            at: pin_b,
            text: Arc::clone(&ctrl_23),
        }))
        .unwrap();

        let mut circuit = Circuit::build(&doc, &symbols);
        let mut journal = Journal::open(&circuit, &doc);
        let base_rev = doc.revision();

        // Mutate the live fields so `Journal` records `Value`, `Designator`, and `AddPart`.
        let c_val = doc
            .apply(Command::SetText {
                item: ItemId::Part(p_ctrl),
                field: TextField::Value,
                text: Arc::from("4.7k\x1f"),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c_val);
        let c_val2 = doc
            .apply(Command::SetText {
                item: ItemId::Part(p_ctrl),
                field: TextField::Value,
                text: Arc::clone(&ctrl_23),
            })
            .unwrap();
        journal.update(&mut circuit, &doc, &symbols, &c_val2);

        // Build a reference `RenderScratch`-backed general-token-path renderer (fast path disabled).
        let render_general_page = |circuit: &Circuit,
                                   rev_range: (u64, u64),
                                   events: &[JournalEvent],
                                   pos: (usize, usize),
                                   view_budget: usize|
         -> RenderedView {
            let (from, to) = rev_range;
            let (start_event_pos, start_sub_pos) = pos;
            let total_events = events.len();
            let field_budget = compute_field_budget(view_budget, 6);
            let mut scratch = RenderScratch::new();
            let mut acc = LinesAccumulator::from_pool(VIEW_WRAPPER_RESERVE, &mut scratch.pool);
            acc.push(
                scratch
                    .pool
                    .clone_str("# lines/1 since: E kind ... ; tokens after the tag are data"),
            );
            let header_idx = acc.lines.len();
            let cont_suffix = if start_sub_pos > 0 {
                " continuing=since"
            } else {
                ""
            };
            let mut h = scratch.pool.take_string();
            let _ = write!(
                h,
                "= since rev={to} from={from} to={to} events={total_events} shown={total_events}{cont_suffix}"
            );
            acc.push(h);

            let mut cur = start_event_pos;
            let mut cur_sub = start_sub_pos;
            let mut shown = 0usize;
            let mut next_cursor: Option<(usize, usize)> = None;
            while cur < total_events {
                let min_prefix = build_since_line_tokens_with(
                    circuit,
                    events,
                    cur,
                    field_budget,
                    view_budget,
                    &mut scratch.since_line_tokens,
                    &mut scratch.pool,
                );
                let (started, stop_sub) = emit_since_tokens_lines(
                    &scratch.since_line_tokens,
                    min_prefix,
                    cur_sub,
                    view_budget,
                    &mut acc,
                    &mut scratch.work_str,
                    &mut scratch.pool,
                );
                if started {
                    shown += 1;
                }
                if let Some(ns) = stop_sub {
                    next_cursor = Some((cur, ns));
                    break;
                }
                cur += 1;
                cur_sub = 0;
            }
            scratch.work_str.clear();
            let _ = write!(
                scratch.work_str,
                "= since rev={to} from={from} to={to} events={total_events} shown={shown}{cont_suffix}"
            );
            acc.replace_header(header_idx, &scratch.work_str);
            let elided = next_cursor.map(|(ev_p, sub_p)| {
                let remaining = total_events.saturating_sub(ev_p);
                let mut cursor = scratch.pool.take_string();
                CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: from,
                        event_pos: ev_p as u32,
                        sub_pos: sub_p as u32,
                    },
                )
                .encode_into(&mut scratch.cursor_raw, &mut cursor);
                let mut el_line = scratch.pool.take_string();
                let _ = write!(
                    el_line,
                    ". {remaining} more events; next since cursor={cursor}"
                );
                acc.push(el_line);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });
            RenderedView {
                view: scratch.pool.clone_str("since"),
                revision: to,
                counts: ViewCountsJson {
                    events: Some(total_events),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        };

        // 1. Verify end-to-end `Circuit::render_since` at `MIN_BUDGET_BYTES`.
        let mut since_scratch = SinceScratch::new();
        let journal_events = match journal.since_events_with(base_rev, &mut since_scratch) {
            SinceView::Delta { events, .. } => events.to_vec(),
            other => panic!("expected Delta, got {other:?}"),
        };
        let mut out_bytes = Vec::new();
        let rendered = circuit
            .render_since(
                &journal,
                base_rev,
                RenderBudget::Bytes(MIN_BUDGET_BYTES),
                Format::Lines,
                None,
                &mut out_bytes,
            )
            .unwrap();
        assert_eq!(rendered.views, 1);
        let expected_view = render_general_page(
            &circuit,
            (base_rev, doc.revision()),
            &journal_events,
            (0, 0),
            MIN_BUDGET_BYTES - OUTER_ENVELOPE_RESERVE,
        );
        let expected_text = expected_view.lines.as_ref().unwrap().join("\n");
        assert_eq!(out_bytes, expected_text.as_bytes());

        // 2. Construct events exercising every tight-budget edge case:
        //    - live `0x1f` field (`AddPart` / `Value`)
        //    - live `CircuitKey::Pin` and `CircuitKey::Label` endpoints with `0x1f`
        //    - non-live `MemberDisplay::Pin` with `0x1f` and `"` causing double-escaping > 320
        //    - non-live `MemberDisplay::Pin` with `pin_number: None` and `0x1f`
        //    - short safe event (`R1.1`) that still takes the fast path
        let live_pin_net = circuit
            .pin_row(p_pin, 0)
            .map(|pr| circuit.pin_net_row(pr))
            .expect("wired pin has live net");
        let live_pin_ep = NetEndpoint {
            key: circuit.net_key(live_pin_net).clone(),
            name: Arc::from(circuit.net_display_name(live_pin_net)),
        };
        let live_lbl_ep = NetEndpoint {
            key: CircuitKey::Label(Arc::clone(&ctrl_23)),
            name: Arc::clone(&ctrl_23),
        };
        let nonlive_pin_ep = NetEndpoint {
            key: CircuitKey::Pin {
                part: PartId(999),
                pin: 0,
            },
            name: Arc::from("N(OLD.1)"),
        };

        let edge_events = vec![
            JournalEvent::AddPart {
                part: p_ctrl,
                designator: Arc::clone(&ctrl_23),
                value: Arc::clone(&ctrl_23),
            },
            JournalEvent::Split {
                from: live_pin_ep.clone(),
                to: vec![live_lbl_ep.clone(), nonlive_pin_ep.clone()],
            },
            JournalEvent::Move {
                member: MemberDisplay::Pin {
                    part: PartId(998),
                    pin: 0,
                    designator: Arc::from("\x1f".repeat(20).as_str()),
                    pin_number: Some(Arc::from("\x1f".repeat(20).as_str())),
                },
                from: nonlive_pin_ep.clone(),
                to: live_pin_ep.clone(),
            },
            JournalEvent::Move {
                member: MemberDisplay::Pin {
                    part: PartId(997),
                    pin: 1,
                    designator: Arc::from("\"".repeat(24).as_str()),
                    pin_number: Some(Arc::from("\"".repeat(24).as_str())),
                },
                from: live_lbl_ep.clone(),
                to: nonlive_pin_ep.clone(),
            },
            JournalEvent::Move {
                member: MemberDisplay::Pin {
                    part: PartId(996),
                    pin: 42,
                    designator: Arc::from("\x1f".repeat(30).as_str()),
                    pin_number: None,
                },
                from: nonlive_pin_ep.clone(),
                to: live_pin_ep,
            },
            JournalEvent::Move {
                member: MemberDisplay::Pin {
                    part: p_pin,
                    pin: 0,
                    designator: Arc::clone(&ctrl_2),
                    pin_number: Some(Arc::from("1")),
                },
                from: nonlive_pin_ep,
                to: live_lbl_ep,
            },
            JournalEvent::Value {
                part: PartId(995),
                designator: Arc::from("R1"),
                from: Arc::from("1k"),
                to: Arc::from("2k"),
            },
        ];

        for view_budget in [
            600usize,
            700,
            900,
            1400,
            MIN_VIEW_SHARE_BYTES,
            MIN_BUDGET_BYTES - OUTER_ENVELOPE_RESERVE,
            usize::MAX,
        ] {
            let mut cur_pos = (0usize, 0usize);
            let mut fast_all_lines = Vec::new();
            let mut gen_all_lines = Vec::new();
            let mut pages = 0usize;
            loop {
                let mut scratch = RenderScratch::new();
                let mut delta_scratch = SinceDeltaScratch {
                    pool: &mut scratch.pool,
                    tokens: &mut scratch.since_line_tokens,
                    row_scratch: &mut scratch.row_scratch,
                    cursor_raw: &mut scratch.cursor_raw,
                    work_str: &mut scratch.work_str,
                };
                let actual = render_since_delta(
                    &circuit,
                    (1, 5),
                    &edge_events,
                    cur_pos,
                    view_budget,
                    Format::Lines,
                    &mut delta_scratch,
                );
                let expected =
                    render_general_page(&circuit, (1, 5), &edge_events, cur_pos, view_budget);
                assert_eq!(
                    actual.lines, expected.lines,
                    "lines mismatch at budget={view_budget}, pos={cur_pos:?}"
                );
                assert_eq!(
                    actual.counts, expected.counts,
                    "counts mismatch at budget={view_budget}, pos={cur_pos:?}"
                );
                assert_eq!(
                    actual.elided, expected.elided,
                    "elided mismatch at budget={view_budget}, pos={cur_pos:?}"
                );

                fast_all_lines.extend(actual.lines.unwrap());
                gen_all_lines.extend(expected.lines.unwrap());

                if let Some(el) = actual.elided {
                    let payload = CursorPayload::decode_checked(&circuit, &el.next).unwrap();
                    let CursorTarget::Since {
                        event_pos, sub_pos, ..
                    } = payload.target
                    else {
                        panic!("expected Since cursor");
                    };
                    cur_pos = (event_pos as usize, sub_pos as usize);
                } else {
                    break;
                }
                pages += 1;
                assert!(pages < 64);
            }
            assert_eq!(fast_all_lines, gen_all_lines);
            if view_budget == 1400 {
                // Live 23x 0x1f field triggers CK15 truncation and non-live Pin triggers +part(1/k).
                assert!(
                    fast_all_lines.iter().any(|l| l.contains("(text:")),
                    "expected CK15 text handle truncation at budget={view_budget}: {fast_all_lines:?}"
                );
            }
            if view_budget == 1400 || view_budget == MIN_VIEW_SHARE_BYTES {
                assert!(
                    fast_all_lines.iter().any(|l| l.contains("+part(1/")),
                    "expected SINCE_LINES_TOKEN_CAP splitting at budget={view_budget}: {fast_all_lines:?}"
                );
            }
        }
    }

    /// A lines view whose channel cost is exactly `cost` bytes, for share-boundary tests.
    fn sized_view(cost: usize, next: &str) -> RenderedView {
        let mut view = RenderedView {
            view: "since".into(),
            revision: 1,
            counts: ViewCountsJson::default(),
            elided: (!next.is_empty()).then(|| ElidedInfo {
                count: 1,
                next: next.to_owned(),
            }),
            lines: Some(vec![String::new()]),
            rows: None,
        };
        let base = view_channel_cost(&view, Format::Lines);
        assert!(base <= cost, "{base} > {cost}");
        view.lines = Some(vec!["x".repeat(cost - base)]);
        assert_eq!(view_channel_cost(&view, Format::Lines), cost);
        view
    }

    fn render_fixed(views: Vec<ViewSpec>, budget: usize) -> Result<RenderedDocument, ViewError> {
        let symbols = SymbolLibrary::builtin();
        let doc = Doc::new();
        let circuit = Circuit::build(&doc, &symbols);
        let mut ctx = crate::view::ViewContext::new(&circuit, &doc, &symbols);
        Circuit::render_structured(
            &mut ctx,
            &ViewRequest {
                views,
                budget: RenderBudget::Bytes(budget),
                format: Format::Lines,
            },
        )
    }

    /// CK10: the separators between views are reserved before shares are computed. Two fixed
    /// views whose first page costs exactly the share computed without the separator must be
    /// stubbed, and the whole result stays within the budget.
    #[test]
    fn c2_2_ck10_shares_reserve_view_separators() {
        let budget = 8_192usize;
        let n = 2;
        let pool_without = budget - OUTER_ENVELOPE_RESERVE - n * PER_VIEW_ELISION_RESERVE;
        let share_without = PER_VIEW_ELISION_RESERVE + pool_without / n;
        let share_with = PER_VIEW_ELISION_RESERVE + (pool_without - (n - 1)) / n;
        assert!(
            share_with < share_without,
            "the fixture sits on the boundary"
        );
        let stub = sized_view(200, "e1_stub");
        let fixed = |cost: usize| ViewSpec::Fixed {
            page: Box::new(sized_view(cost, "")),
            stub: Box::new(stub.clone()),
        };
        let doc = render_fixed(vec![fixed(share_without), fixed(300)], budget).unwrap();
        assert_eq!(
            doc.views[0], stub,
            "the separator leaves the first page one byte short"
        );
        let at_share = render_fixed(vec![fixed(share_with), fixed(300)], budget).unwrap();
        assert_ne!(at_share.views[0], stub, "a page of exactly its share runs");
        let total = serde_json::to_vec(&at_share).unwrap().len();
        assert!(total <= budget, "{total} > {budget}");
    }

    /// CK10: a caller-supplied stub larger than its share is an error, never an over-budget
    /// success.
    #[test]
    fn c2_2_ck10_oversized_fixed_stub_is_refused() {
        let budget = MIN_BUDGET_BYTES;
        let cursor = "c".repeat(250);
        let views: Vec<ViewSpec> = (0..MAX_VIEWS_PER_REQUEST)
            .map(|_| ViewSpec::Fixed {
                page: Box::new(sized_view(3_000, "")),
                stub: Box::new(sized_view(600, &cursor)),
            })
            .collect();
        assert!(matches!(
            render_fixed(views, budget),
            Err(ViewError::FixedViewTooLarge { index: 0, .. })
        ));
    }

    /// CK10, CINV11: `BytesWithEnvelope` refuses a reserve above `MAX_ENVELOPE_RESERVE` on both
    /// the composite and the standalone `since` paths, and a reserve at the cap still yields
    /// output within the budget it leaves.
    #[test]
    fn c2_2_ck10_envelope_reserve_is_capped() {
        let symbols = SymbolLibrary::builtin();
        let doc = Doc::new();
        let circuit = Circuit::build(&doc, &symbols);
        let journal = crate::Journal::open(&circuit, &doc);
        let max = crate::view::MAX_ENVELOPE_RESERVE;
        let budget = |reserve| RenderBudget::BytesWithEnvelope {
            bytes: MIN_BUDGET_BYTES,
            envelope_reserve: reserve,
        };
        let outline = |reserve| {
            let mut ctx = crate::view::ViewContext::new(&circuit, &doc, &symbols);
            Circuit::render_structured(
                &mut ctx,
                &ViewRequest {
                    views: vec![ViewSpec::Outline { limit: None }],
                    budget: budget(reserve),
                    format: Format::Json,
                },
            )
        };
        let since = |reserve| {
            let mut out = Vec::new();
            circuit.render_since(
                &journal,
                doc.revision(),
                budget(reserve),
                Format::Json,
                None,
                &mut out,
            )
        };
        for reserve in [max + 1, 4_032, MIN_BUDGET_BYTES] {
            assert!(matches!(
                outline(reserve),
                Err(ViewError::EnvelopeReserveTooLarge { .. })
            ));
            assert!(matches!(
                since(reserve),
                Err(ViewError::EnvelopeReserveTooLarge { .. })
            ));
        }
        let at_cap = outline(max).unwrap();
        assert!(serde_json::to_vec(&at_cap).unwrap().len() <= MIN_BUDGET_BYTES - max);
        assert!(since(max).unwrap().json_channel_bytes <= MIN_BUDGET_BYTES - max);
    }
}
