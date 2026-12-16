//! Frozen edit-delta results, opaque edit-delta cursors and frozen text handles (`CD14`,
//! `CINV7`, `CINV11`).
//!
//! A `preview` or `apply` with the optional `circuit` request field renders the `since` view for
//! exactly that edit. The delta is rendered from a preview-style circuit update that preserves
//! the pre-edit document lineage, then frozen in the owning session: every page and every
//! referenced text snapshot is stored and paged by its own cursor namespace (`e1_` for pages,
//! `t1_` for text handles, `tc1_` for text pages), distinct from live context cursors (`c1_`).
//! Preview and its matching apply share one result identity, so their `circuit` bytes and
//! cursors are identical. Results are retained while an AK5 idempotency cache entry replays
//! them, and otherwise the newest [`IDEMPOTENCY_CACHE_ENTRIES`] results are kept per session.

use std::{
    borrow::Cow,
    collections::{BTreeMap, VecDeque},
    hash::{Hash, Hasher},
};

use omnia_circuit::{
    Circuit, DEFAULT_BUDGET_BYTES, ElidedInfo, Format, Journal, MAX_VIEWS_PER_REQUEST,
    RenderScratch, RenderedView, TextSliceRowJson, ViewCountsJson, ViewRowJson,
    view::{TextTarget, text::resolve_text_target},
};
use omnia_doc::{Change, Doc, LabelId, PartId};
use omnia_symbols::SymbolLibrary;
use rustc_hash::FxHasher;

use crate::{
    AgentError, ErrorKind, IDEMPOTENCY_CACHE_ENTRIES,
    error::Limit,
    schema::{
        CircuitArgs, ContextArgs, ContextFormat, ContextResult, ContextViewSpec, DocId, Output,
        PreviewId, Response, TextViewArgs,
    },
};

const EDIT_CURSOR_PREFIX: &str = "e1_";
const TEXT_HANDLE_PREFIX: &str = "t1_";
const TEXT_CURSOR_PREFIX: &str = "tc1_";
const TOKEN_VERSION: u8 = 1;
const CIRCUIT_FIELD_OVERHEAD: usize = ",\"circuit\":".len();
const MIN_EDIT_DELTA_VIEW_BYTES: usize = 384;
const MAX_DELTA_PAGES: usize = 100_000;
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Effective format and byte budget resolved from an optional `circuit` request field (`CK10`).
pub(crate) fn resolve_options(args: &CircuitArgs) -> (ContextFormat, usize) {
    let format = args.format.unwrap_or(ContextFormat::Lines);
    let requested = args.budget.map_or(DEFAULT_BUDGET_BYTES, |b| b as usize);
    (format, requested.max(omnia_circuit::MIN_BUDGET_BYTES))
}

/// How a preview/apply request resolves against the retained edit-delta results.
pub(crate) enum DeltaPlan {
    None,
    Existing {
        id: u64,
        page: Box<RenderedView>,
    },
    New {
        format: ContextFormat,
        budget: usize,
        result_id: u64,
    },
}

/// Resolves the optional `circuit` field of a preview/apply request against `store`.
pub(crate) fn plan(
    store: &EditDeltaStore,
    requested: Option<&CircuitArgs>,
    doc_id: DocId,
    preview_id: PreviewId,
) -> DeltaPlan {
    let Some(args) = requested else {
        return DeltaPlan::None;
    };
    let (format, budget) = resolve_options(args);
    if let Some((id, page)) = store.first_page(doc_id, preview_id, format, budget) {
        return DeltaPlan::Existing {
            id,
            page: Box::new(page),
        };
    }
    DeltaPlan::New {
        format,
        budget,
        result_id: identity_result_id(preview_id, format, budget),
    }
}

fn identity_result_id(preview_id: PreviewId, format: ContextFormat, budget: usize) -> u64 {
    let mut hasher = FxHasher::default();
    hasher.write(b"omnia.agent/1 edit delta");
    hasher.write(&preview_id.0.to_le_bytes());
    hasher.write(&[u8::from(matches!(format, ContextFormat::Json))]);
    hasher.write(&(budget as u64).to_le_bytes());
    hasher.finish()
}

/// Remaining serialized bytes available for the `circuit` RenderedView in an edit response.
pub(crate) fn available_for_envelope(
    budget: usize,
    base_response_len: usize,
) -> Result<usize, AgentError> {
    let fixed = base_response_len
        .checked_add(CIRCUIT_FIELD_OVERHEAD)
        .ok_or_else(|| limit_error(budget, budget.saturating_add(1)))?;
    let available = budget.saturating_sub(fixed);
    if available < MIN_EDIT_DELTA_VIEW_BYTES {
        return Err(limit_error(
            budget,
            fixed.saturating_add(MIN_EDIT_DELTA_VIEW_BYTES),
        ));
    }
    Ok(available)
}

/// One frozen edit-delta result owned by a session.
#[derive(Debug)]
pub(crate) struct FrozenEditResult {
    pub(crate) id: u64,
    pub(crate) doc_id: DocId,
    pub(crate) preview_id: PreviewId,
    pub(crate) base_revision: u64,
    pub(crate) format: ContextFormat,
    pub(crate) budget: usize,
    pub(crate) pages: Vec<RenderedView>,
    pub(crate) texts: BTreeMap<String, FrozenText>,
    protection: usize,
}

/// Frozen pages of one document text handle (`CD14`, `CK15`, `CINV7`).
#[derive(Debug)]
pub(crate) struct FrozenText {
    pages: Vec<FrozenTextPage>,
}

#[derive(Debug)]
struct FrozenTextPage {
    offset: usize,
    view: RenderedView,
}

/// Session-scoped storage of frozen edit-delta results (`CD14`).
#[derive(Debug, Default)]
pub(crate) struct EditDeltaStore {
    results: VecDeque<FrozenEditResult>,
}

impl EditDeltaStore {
    /// Returns the first page of a retained result with the same identity, if any.
    pub(crate) fn first_page(
        &self,
        doc_id: DocId,
        preview_id: PreviewId,
        format: ContextFormat,
        budget: usize,
    ) -> Option<(u64, RenderedView)> {
        self.results
            .iter()
            .find(|r| {
                r.doc_id == doc_id
                    && r.preview_id == preview_id
                    && r.format == format
                    && r.budget == budget
            })
            .map(|r| (r.id, r.pages[0].clone()))
    }

    pub(crate) fn insert(&mut self, result: FrozenEditResult) {
        self.results.push_back(result);
        self.trim_unprotected();
    }

    pub(crate) fn protect(&mut self, id: u64) {
        if let Some(result) = self.results.iter_mut().find(|r| r.id == id) {
            result.protection = result.protection.saturating_add(1);
        }
    }

    pub(crate) fn unprotect(&mut self, id: u64) {
        if let Some(result) = self.results.iter_mut().find(|r| r.id == id) {
            result.protection = result.protection.saturating_sub(1);
        }
        self.trim_unprotected();
    }

    fn trim_unprotected(&mut self) {
        let cap = usize::try_from(IDEMPOTENCY_CACHE_ENTRIES).unwrap_or(usize::MAX);
        while self.results.iter().filter(|r| r.protection == 0).count() > cap {
            let Some(pos) = self.results.iter().position(|r| r.protection == 0) else {
                break;
            };
            self.results.remove(pos);
        }
    }

    /// Drops every retained result for a closed document (`CD14`).
    pub(crate) fn remove_doc(&mut self, doc_id: DocId) {
        self.results.retain(|r| r.doc_id != doc_id);
    }

    fn get(&self, id: u64) -> Option<&FrozenEditResult> {
        self.results.iter().find(|r| r.id == id)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.results.len()
    }

    #[cfg(test)]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.results
            .iter()
            .map(|r| {
                r.pages
                    .iter()
                    .map(|p| serde_json::to_vec(p).expect("view serializes").len())
                    .sum::<usize>()
                    + r.texts
                        .values()
                        .flat_map(|t| &t.pages)
                        .map(|p| serde_json::to_vec(&p.view).expect("view serializes").len())
                        .sum::<usize>()
            })
            .sum()
    }
}

/// Whether `args` addresses a frozen edit-delta cursor, frozen text cursor or text handle.
pub(crate) fn is_frozen_context_args(args: &ContextArgs) -> bool {
    args.views.iter().any(is_frozen_view)
}

fn is_frozen_view(view: &ContextViewSpec) -> bool {
    match view {
        ContextViewSpec::Cursor(token) => {
            token.starts_with(EDIT_CURSOR_PREFIX) || token.starts_with(TEXT_CURSOR_PREFIX)
        }
        ContextViewSpec::Text(t) => t.of.starts_with(TEXT_HANDLE_PREFIX),
        _ => false,
    }
}

/// Checks the syntax and MAC of every frozen token in `args` without consulting a store, so a
/// malformed token is a `schema_violation` even when its document is closed (`CK12`, `CD14`).
pub(crate) fn validate_frozen_tokens(args: &ContextArgs) -> Result<(), AgentError> {
    for (i, view) in args.views.iter().enumerate() {
        match view {
            ContextViewSpec::Cursor(token) if token.starts_with(EDIT_CURSOR_PREFIX) => {
                if decode_edit_cursor(token).is_none() {
                    return Err(invalid_edit_cursor(i));
                }
            }
            ContextViewSpec::Cursor(token) if token.starts_with(TEXT_CURSOR_PREFIX) => {
                if decode_text_cursor(token).is_none() {
                    return Err(invalid_text_cursor(&format!("/params/views/{i}/cursor")));
                }
            }
            ContextViewSpec::Text(t) if t.of.starts_with(TEXT_HANDLE_PREFIX) => {
                if decode_text_handle(&t.of).is_none() {
                    return Err(invalid_text_handle(i));
                }
                if let Some(cursor) = &t.cursor
                    && decode_text_cursor(cursor).is_none()
                {
                    return Err(invalid_text_cursor(&format!(
                        "/params/views/{i}/text/cursor"
                    )));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The effective `context` budget (`CK10`, `CK15`): the request's, or the default, raised to the
/// minimum.
fn effective_context_budget(args: &ContextArgs) -> usize {
    args.budget
        .map_or(DEFAULT_BUDGET_BYTES, |b| b as usize)
        .max(omnia_circuit::MIN_BUDGET_BYTES)
}

/// One requested view of a `context` call that addresses frozen edit-delta results.
enum Slot {
    /// A frozen page, and the stub that replaces it when it does not fit its share (`CK10`).
    Frozen {
        page: Box<RenderedView>,
        stub: Box<RenderedView>,
        stubbed: bool,
    },
    /// A live view, rendered by `context::run` in the budget the frozen views leave.
    Live,
}

/// A `context` request with at least one frozen view, resolved except for its live views
/// (`CD14`, `CK10`, `CINV11`).
pub(crate) struct FrozenContext {
    slots: Vec<Slot>,
    effective_budget: usize,
}

impl FrozenContext {
    /// Indices of the live views, in request order.
    pub(crate) fn live_indices(&self) -> Vec<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| matches!(s, Slot::Live).then_some(i))
            .collect()
    }

    /// `args` restricted to its live views, in order.
    pub(crate) fn live_args(&self, args: &ContextArgs) -> ContextArgs {
        let mut live = args.clone();
        live.views = self
            .live_indices()
            .into_iter()
            .map(|i| args.views[i].clone())
            .collect();
        live
    }

    /// Chooses which frozen pages fit their equal share (`CK10`): views run in request order,
    /// each gets an equal share of what is left, and a share a view does not use passes on. A
    /// live view reserves its share. A frozen page larger than its share is replaced by a stub
    /// whose cursor runs it alone; a lone frozen view is never stubbed. Returns the bytes the
    /// chosen frozen views take, which the live views must leave free.
    pub(crate) fn plan(&mut self, doc_id: DocId) -> usize {
        let n = self.slots.len();
        let mut remaining = self
            .effective_budget
            .saturating_sub(empty_context_len(doc_id));
        let mut reserved = 0usize;
        for i in 0..n {
            let share = remaining / (n - i);
            let used = match &mut self.slots[i] {
                Slot::Frozen {
                    page,
                    stub,
                    stubbed,
                } => {
                    let full = view_len(page) + 1;
                    *stubbed = n > 1 && full > share;
                    let used = if *stubbed { view_len(stub) + 1 } else { full };
                    reserved = reserved.saturating_add(used);
                    used
                }
                Slot::Live => share,
            };
            remaining = remaining.saturating_sub(used);
        }
        reserved
    }

    /// Merges the frozen views with `live` (the live views in order) and enforces `CINV11` on
    /// the fully serialized response. Frozen pages are stubbed from the last one back until the
    /// response fits; if it still does not, the request is refused with the budget it needs.
    pub(crate) fn assemble(
        mut self,
        doc_id: DocId,
        revision: u64,
        live: Vec<RenderedView>,
    ) -> Result<ContextResult, AgentError> {
        let n = self.slots.len();
        loop {
            let mut live_iter = live.iter();
            let views: Vec<RenderedView> = self
                .slots
                .iter()
                .map(|slot| match slot {
                    Slot::Frozen {
                        page,
                        stub,
                        stubbed,
                    } => {
                        if *stubbed {
                            (**stub).clone()
                        } else {
                            (**page).clone()
                        }
                    }
                    Slot::Live => live_iter
                        .next()
                        .cloned()
                        .expect("one rendered view per live slot"),
                })
                .collect();
            let result = ContextResult { views };
            let len = Response::new(
                Some(doc_id),
                Some(revision),
                Ok(Output::Context(result.clone())),
            )
            .expect("context response is document-scoped")
            .to_json()
            .len();
            if len <= self.effective_budget {
                return Ok(result);
            }
            let next = (n > 1)
                .then(|| {
                    self.slots.iter_mut().rev().find_map(|slot| match slot {
                        Slot::Frozen { stubbed, .. } if !*stubbed => Some(stubbed),
                        _ => None,
                    })
                })
                .flatten();
            match next {
                Some(stubbed) => *stubbed = true,
                None => return Err(limit_error(self.effective_budget, len)),
            }
        }
    }
}

/// Resolves the frozen views of a `context` request. Returns `None` when no view uses the
/// frozen namespaces; the caller then renders the request as live views only.
pub(crate) fn prepare_context(
    store: &EditDeltaStore,
    doc_id: DocId,
    args: &ContextArgs,
) -> Option<Result<FrozenContext, AgentError>> {
    if !is_frozen_context_args(args) {
        return None;
    }
    Some(prepare_frozen(store, doc_id, args))
}

fn prepare_frozen(
    store: &EditDeltaStore,
    doc_id: DocId,
    args: &ContextArgs,
) -> Result<FrozenContext, AgentError> {
    if args.views.len() > MAX_VIEWS_PER_REQUEST {
        return Err(AgentError::new(ErrorKind::LimitExceeded {
            limit: Limit::ContextViews,
            value: u64::try_from(args.views.len()).unwrap_or(u64::MAX),
        }));
    }
    if let Some(budget) = args.budget
        && budget as usize > omnia_circuit::MAX_BUDGET_BYTES
    {
        return Err(AgentError::new(ErrorKind::LimitExceeded {
            limit: Limit::ContextBudget,
            value: u64::from(budget),
        }));
    }
    validate_frozen_tokens(args)?;
    let mut slots = Vec::with_capacity(args.views.len());
    for (i, view) in args.views.iter().enumerate() {
        let slot = match view {
            ContextViewSpec::Cursor(token) if token.starts_with(EDIT_CURSOR_PREFIX) => {
                let page = resolve_page(store, doc_id, token, i)?;
                let stub = stub_view(&page, token.clone());
                Slot::Frozen {
                    page: Box::new(page),
                    stub: Box::new(stub),
                    stubbed: false,
                }
            }
            ContextViewSpec::Cursor(token) if token.starts_with(TEXT_CURSOR_PREFIX) => {
                let (result_id, target, offset) = decode_text_cursor(token)
                    .ok_or_else(|| invalid_text_cursor(&format!("/params/views/{i}/cursor")))?;
                let page = resolve_text_page(store, doc_id, result_id, target, offset as usize)?;
                let stub = stub_view(&page, token.clone());
                Slot::Frozen {
                    page: Box::new(page),
                    stub: Box::new(stub),
                    stubbed: false,
                }
            }
            ContextViewSpec::Text(t) if t.of.starts_with(TEXT_HANDLE_PREFIX) => {
                let (page, result_id, target, offset) = resolve_text(store, doc_id, t, i)?;
                let next = encode_text_cursor(
                    result_id,
                    target,
                    u32::try_from(offset).unwrap_or(u32::MAX),
                );
                let stub = stub_view(&page, next);
                Slot::Frozen {
                    page: Box::new(page),
                    stub: Box::new(stub),
                    stubbed: false,
                }
            }
            _ => Slot::Live,
        };
        slots.push(slot);
    }
    Ok(FrozenContext {
        slots,
        effective_budget: effective_context_budget(args),
    })
}

/// Serialized length of an empty `context` response, with the widest revision (`CINV11`).
fn empty_context_len(doc_id: DocId) -> usize {
    Response::new(
        Some(doc_id),
        Some(u64::MAX),
        Ok(Output::Context(ContextResult { views: Vec::new() })),
    )
    .expect("context response is document-scoped")
    .to_json()
    .len()
}

fn view_len(view: &RenderedView) -> usize {
    serde_json::to_vec(view).map_or(usize::MAX, |v| v.len())
}

/// The `CK10` "not run" stub for a frozen page: one elision whose cursor runs the page alone,
/// in the page's own format, matching the stub `omnia-circuit` draws for a live view.
fn stub_view(page: &RenderedView, next: String) -> RenderedView {
    let name = page.view.clone();
    let counts = ViewCountsJson {
        shown: Some(0),
        ..ViewCountsJson::default()
    };
    let elided = Some(ElidedInfo {
        count: 1,
        next: next.clone(),
    });
    if page.lines.is_some() {
        RenderedView {
            view: name.clone(),
            revision: page.revision,
            counts,
            elided,
            lines: Some(vec![
                format!("# lines/1 {name}: . elided ; tokens after the tag are data"),
                format!("= {name} rev={} elided=1", page.revision),
                format!(". 1 view elided; next {name} cursor={next}"),
            ]),
            rows: None,
        }
    } else {
        RenderedView {
            view: name,
            revision: page.revision,
            counts,
            elided,
            lines: None,
            rows: Some(Vec::new()),
        }
    }
}

fn resolve_page(
    store: &EditDeltaStore,
    doc_id: DocId,
    token: &str,
    index: usize,
) -> Result<RenderedView, AgentError> {
    let Some((result_id, base_revision, page_index)) = decode_edit_cursor(token) else {
        return Err(invalid_edit_cursor(index));
    };
    let Some(result) = store.get(result_id) else {
        return Err(stale_cursor());
    };
    if result.doc_id != doc_id || result.base_revision != base_revision {
        return Err(stale_cursor());
    }
    result
        .pages
        .get(page_index as usize)
        .cloned()
        .ok_or_else(stale_cursor)
}

fn resolve_text_page(
    store: &EditDeltaStore,
    doc_id: DocId,
    result_id: u64,
    target: TextTarget,
    offset: usize,
) -> Result<RenderedView, AgentError> {
    let Some(result) = store.get(result_id) else {
        return Err(stale_cursor());
    };
    if result.doc_id != doc_id {
        return Err(stale_cursor());
    }
    let Some(frozen) = result.texts.get(&target.format_handle()) else {
        return Err(stale_cursor());
    };
    frozen
        .pages
        .iter()
        .find(|p| p.offset == offset)
        .map(|p| p.view.clone())
        .ok_or_else(stale_cursor)
}

fn resolve_text(
    store: &EditDeltaStore,
    doc_id: DocId,
    args: &TextViewArgs,
    index: usize,
) -> Result<(RenderedView, u64, TextTarget, usize), AgentError> {
    let Some((result_id, target)) = decode_text_handle(&args.of) else {
        return Err(invalid_text_handle(index));
    };
    if store.get(result_id).is_none() {
        return Err(stale_cursor());
    }
    let offset = if let Some(cursor) = &args.cursor {
        let path = format!("/params/views/{index}/text/cursor");
        let Some((cursor_result, cursor_target, offset)) = decode_text_cursor(cursor) else {
            return Err(invalid_text_cursor(&path));
        };
        if cursor_result != result_id || cursor_target != target {
            if store.get(cursor_result).is_none() {
                return Err(stale_cursor());
            }
            return Err(schema_violation(
                &path,
                "text cursor does not match requested handle",
            ));
        }
        offset as usize
    } else {
        0
    };
    let page = resolve_text_page(store, doc_id, result_id, target, offset)?;
    Ok((page, result_id, target, offset))
}

fn invalid_edit_cursor(index: usize) -> AgentError {
    schema_violation(
        &format!("/params/views/{index}/cursor"),
        "invalid edit-delta cursor",
    )
}

fn invalid_text_handle(index: usize) -> AgentError {
    schema_violation(
        &format!("/params/views/{index}/text/of"),
        "invalid frozen text handle",
    )
}

fn invalid_text_cursor(path: &str) -> AgentError {
    schema_violation(path, "invalid frozen text cursor")
}

/// A preview/apply request for one frozen circuit delta.
pub(crate) struct DeltaBuild<'a> {
    pub(crate) doc_before: &'a Doc,
    pub(crate) doc_after: &'a Doc,
    pub(crate) change: &'a Change,
    pub(crate) symbols: &'a SymbolLibrary,
    pub(crate) doc_id: DocId,
    pub(crate) preview_id: PreviewId,
    pub(crate) base_revision: u64,
    pub(crate) format: ContextFormat,
    pub(crate) budget: usize,
    pub(crate) available_view_bytes: usize,
    pub(crate) result_id: u64,
}

/// Builds and freezes the `since` delta for one edit, with every page already prepared.
pub(crate) fn build(delta: &DeltaBuild<'_>) -> Result<FrozenEditResult, AgentError> {
    if delta.available_view_bytes < MIN_EDIT_DELTA_VIEW_BYTES {
        return Err(limit_error(
            delta.budget,
            delta
                .budget
                .saturating_sub(delta.available_view_bytes)
                .saturating_add(MIN_EDIT_DELTA_VIEW_BYTES),
        ));
    }
    let mut circuit = Circuit::build(delta.doc_before, delta.symbols);
    let mut journal = Journal::open(&circuit, delta.doc_before);
    let is_no_op =
        delta.change.dirty.is_none() && delta.change.revision == delta.doc_before.revision();
    if !is_no_op
        && !journal.update_preview(&mut circuit, delta.doc_after, delta.symbols, delta.change)
    {
        return Err(AgentError::with_message(
            ErrorKind::Internal,
            "preview circuit transition could not be recorded incrementally",
        ));
    }

    let format = Format::from(delta.format);
    let mut scratch = RenderScratch::new();
    let mut page_budget = delta.available_view_bytes;
    for _ in 0..16 {
        match render_pages(delta, &circuit, &journal, format, page_budget, &mut scratch) {
            Ok(rendered) => {
                if rendered.max_page_bytes <= delta.available_view_bytes {
                    let max_text_view_bytes = max_frozen_text_view_bytes(delta);
                    let mut texts = BTreeMap::new();
                    for (handle, full) in rendered.texts {
                        let Some(target) = TextTarget::parse_handle(&handle) else {
                            continue;
                        };
                        let pages = freeze_text_pages(
                            delta.result_id,
                            delta.change.revision,
                            delta.format,
                            target,
                            &full,
                            max_text_view_bytes,
                        )?;
                        texts.insert(handle, FrozenText { pages });
                    }
                    return Ok(FrozenEditResult {
                        id: delta.result_id,
                        doc_id: delta.doc_id,
                        preview_id: delta.preview_id,
                        base_revision: delta.base_revision,
                        format: delta.format,
                        budget: delta.budget,
                        pages: rendered.pages,
                        texts,
                        protection: 0,
                    });
                }
                let overflow = rendered.max_page_bytes - delta.available_view_bytes;
                let shrink = overflow.saturating_add(64);
                if page_budget <= shrink + MIN_EDIT_DELTA_VIEW_BYTES {
                    break;
                }
                page_budget -= shrink;
            }
            Err(PageError::TooSmall) => break,
            Err(PageError::Render(message)) => {
                return Err(AgentError::with_message(ErrorKind::Internal, message));
            }
        }
    }
    Err(limit_error(delta.budget, delta.budget.saturating_add(1)))
}

fn max_frozen_text_view_bytes(delta: &DeltaBuild<'_>) -> usize {
    let base = Response::new(
        Some(delta.doc_id),
        Some(u64::MAX),
        Ok(Output::Context(ContextResult { views: Vec::new() })),
    )
    .expect("context response is document-scoped")
    .to_json()
    .len();
    delta.budget.saturating_sub(base)
}

enum PageError {
    Render(String),
    TooSmall,
}

struct RenderedPages {
    pages: Vec<RenderedView>,
    texts: BTreeMap<String, String>,
    max_page_bytes: usize,
}

fn render_pages(
    delta: &DeltaBuild<'_>,
    circuit: &Circuit,
    journal: &Journal,
    format: Format,
    page_budget: usize,
    scratch: &mut RenderScratch,
) -> Result<RenderedPages, PageError> {
    let mut pages = Vec::new();
    let mut texts = BTreeMap::new();
    let mut next_live: Option<String> = None;
    let mut max_bytes = 0usize;
    loop {
        if pages.len() >= MAX_DELTA_PAGES {
            return Err(PageError::Render(
                "edit-delta pagination did not terminate".into(),
            ));
        }
        let page = circuit
            .render_since_structured(
                journal,
                delta.base_revision,
                format,
                next_live.as_deref(),
                page_budget,
                scratch,
            )
            .map_err(|err| PageError::Render(err.to_string()))?
            .ok_or_else(|| {
                PageError::Render("structured since rendering returned no view".into())
            })?;
        let live_next = page.elided.as_ref().map(|e| e.next.clone());
        if let Some(live) = live_next.as_deref()
            && let Some((prev_ev, prev_sub, next_ev, next_sub)) =
                progress_positions(next_live.as_deref(), live)
            && (next_ev, next_sub) <= (prev_ev, prev_sub)
        {
            return Err(PageError::TooSmall);
        }
        let page_index = u32::try_from(pages.len()).map_err(|_| PageError::TooSmall)?;
        let rewritten = rewrite_page(
            page,
            delta,
            circuit,
            delta.result_id,
            page_index,
            live_next.as_deref(),
        );
        let bytes = serde_json::to_vec(&rewritten)
            .map_err(|e| PageError::Render(e.to_string()))?
            .len();
        max_bytes = max_bytes.max(bytes);
        pages.push(rewritten);
        let Some(live) = live_next else {
            break;
        };
        next_live = Some(live);
    }
    // Collect the frozen text snapshots once all pages have been rewritten.
    for page in &pages {
        collect_frozen_texts(page, delta, circuit, &mut texts);
    }
    Ok(RenderedPages {
        pages,
        texts,
        max_page_bytes: max_bytes,
    })
}

fn progress_positions(previous: Option<&str>, next: &str) -> Option<(usize, usize, usize, usize)> {
    let (prev_ev, prev_sub) = match previous {
        Some(token) => decode_since_position(token)?,
        None => (0, 0),
    };
    let (next_ev, next_sub) = decode_since_position(next)?;
    Some((prev_ev, prev_sub, next_ev, next_sub))
}

fn decode_since_position(token: &str) -> Option<(usize, usize)> {
    let payload = omnia_circuit::CursorPayload::decode(token).ok()?;
    match payload.target {
        omnia_circuit::CursorTarget::Since {
            event_pos, sub_pos, ..
        } => Some((event_pos as usize, sub_pos as usize)),
        _ => None,
    }
}

fn rewrite_page(
    mut page: RenderedView,
    delta: &DeltaBuild<'_>,
    circuit: &Circuit,
    result_id: u64,
    page_index: u32,
    live_next: Option<&str>,
) -> RenderedView {
    let frozen_next =
        live_next.map(|_| encode_edit_cursor(result_id, delta.base_revision, page_index + 1));
    if let Some(elided) = page.elided.as_mut()
        && let Some(frozen) = &frozen_next
    {
        elided.next = frozen.clone();
    }
    if let Some(lines) = page.lines.as_mut() {
        for line in lines {
            if let Some(live) = live_next
                && let Some(frozen) = &frozen_next
                && line.starts_with(". ")
                && line.ends_with(live)
            {
                let keep = line.len() - live.len();
                line.truncate(keep);
                line.push_str(frozen);
            }
            *line = rewrite_line_text_handles(line, delta, circuit);
        }
    }
    if let Some(rows) = page.rows.as_mut() {
        let mut value = serde_json::to_value(&*rows).expect("rows serialize");
        rewrite_json_text_handles(&mut value, delta, circuit);
        *rows = serde_json::from_value(value).expect("rows round-trip");
    }
    page
}

fn resolve_frozen_text(circuit: &Circuit, doc: &Doc, target: TextTarget) -> Option<String> {
    resolve_text_target(circuit, doc, target)
        .ok()
        .map(str::to_owned)
}

fn rewrite_line_text_handles(line: &str, delta: &DeltaBuild<'_>, circuit: &Circuit) -> String {
    let ranges = find_line_text_handles(line);
    if ranges.is_empty() {
        return line.to_owned();
    }
    let mut out = String::with_capacity(line.len());
    let mut copied = 0usize;
    for (start, end) in ranges {
        out.push_str(&line[copied..start]);
        let handle = &line[start..end];
        if let Some(target) = TextTarget::parse_handle(handle)
            && resolve_frozen_text(circuit, delta.doc_after, target).is_some()
        {
            out.push_str(&encode_text_handle(delta.result_id, target));
        } else {
            out.push_str(handle);
        }
        copied = end;
    }
    out.push_str(&line[copied..]);
    out
}

/// Byte ranges of `(text:<handle>)` handles outside CK9 quoted strings.
fn find_line_text_handles(line: &str) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut ranges = Vec::new();
    let mut i = 0usize;
    let mut in_quote = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quote = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_quote = true;
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"(text:") {
            let start = i + "(text:".len();
            if let Some(end_rel) = line[start..].find(')') {
                let end = start + end_rel;
                ranges.push((start, end));
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    ranges
}

fn rewrite_json_text_handles(
    value: &mut serde_json::Value,
    delta: &DeltaBuild<'_>,
    circuit: &Circuit,
) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if key == "handle"
                    && let Some(handle) = child.as_str()
                    && let Some(target) = TextTarget::parse_handle(handle)
                    && resolve_frozen_text(circuit, delta.doc_after, target).is_some()
                {
                    *child = serde_json::Value::String(encode_text_handle(delta.result_id, target));
                    continue;
                }
                rewrite_json_text_handles(child, delta, circuit);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                rewrite_json_text_handles(item, delta, circuit);
            }
        }
        _ => {}
    }
}

fn collect_frozen_texts(
    page: &RenderedView,
    delta: &DeltaBuild<'_>,
    circuit: &Circuit,
    texts: &mut BTreeMap<String, String>,
) {
    if let Some(lines) = &page.lines {
        for line in lines {
            for (start, end) in find_line_text_handles(line) {
                let token = &line[start..end];
                if let Some((result_id, target)) = decode_text_handle(token)
                    && result_id == delta.result_id
                    && let Some(text) = resolve_frozen_text(circuit, delta.doc_after, target)
                {
                    texts.insert(target.format_handle(), text);
                }
            }
        }
    }
    if let Some(rows) = &page.rows {
        let value = serde_json::to_value(rows).expect("rows serialize");
        collect_json_texts(&value, delta, circuit, texts);
    }
}

fn collect_json_texts(
    value: &serde_json::Value,
    delta: &DeltaBuild<'_>,
    circuit: &Circuit,
    texts: &mut BTreeMap<String, String>,
) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                if key == "handle"
                    && let Some(token) = child.as_str()
                    && let Some((result_id, target)) = decode_text_handle(token)
                    && result_id == delta.result_id
                    && let Some(text) = resolve_frozen_text(circuit, delta.doc_after, target)
                {
                    texts.insert(target.format_handle(), text);
                    continue;
                }
                collect_json_texts(child, delta, circuit, texts);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_json_texts(item, delta, circuit, texts);
            }
        }
        _ => {}
    }
}

fn freeze_text_pages(
    result_id: u64,
    post_revision: u64,
    format: crate::schema::ContextFormat,
    target: TextTarget,
    full: &str,
    max_view_bytes: usize,
) -> Result<Vec<FrozenTextPage>, AgentError> {
    let format = Format::from(format);
    let frozen_handle = encode_text_handle(result_id, target);
    let spec = FrozenTextSpec {
        result_id,
        post_revision,
        format,
        target,
        frozen_handle: &frozen_handle,
        full,
    };
    let total_bytes = full.len();
    let mut pages = Vec::new();
    let mut offset = 0usize;
    loop {
        let (page, next) = render_one_frozen_text_page(&spec, offset, max_view_bytes)?;
        pages.push(FrozenTextPage { offset, view: page });
        match next {
            Some(next) if next > offset && next <= total_bytes => offset = next,
            Some(_) => {
                return Err(AgentError::with_message(
                    ErrorKind::Internal,
                    "frozen text pagination did not make progress",
                ));
            }
            None => return Ok(pages),
        }
    }
}

#[derive(Clone, Copy)]
struct FrozenTextSpec<'a> {
    result_id: u64,
    post_revision: u64,
    format: Format,
    target: TextTarget,
    frozen_handle: &'a str,
    full: &'a str,
}

fn render_one_frozen_text_page(
    spec: &FrozenTextSpec<'_>,
    offset: usize,
    max_view_bytes: usize,
) -> Result<(RenderedView, Option<usize>), AgentError> {
    let FrozenTextSpec {
        result_id,
        post_revision,
        format,
        target,
        frozen_handle,
        full,
    } = *spec;
    let total_bytes = full.len();
    let mut slice_budget = max_view_bytes.saturating_sub(420).max(1);
    for _ in 0..16 {
        let offset = offset.min(total_bytes);
        let offset = if full.is_char_boundary(offset) {
            offset
        } else {
            (0..offset)
                .rev()
                .find(|&i| full.is_char_boundary(i))
                .unwrap_or(0)
        };
        let rem = &full[offset..];
        let taken = longest_utf8_prefix(rem, slice_budget);
        let end = offset + taken;
        let next = (end < total_bytes).then(|| {
            (
                total_bytes - end,
                encode_text_cursor(result_id, target, u32::try_from(end).unwrap_or(u32::MAX)),
            )
        });
        let page = build_text_page(TextPageArgs {
            post_revision,
            frozen_handle,
            full,
            start: offset,
            end,
            format,
            cont: next,
        });
        match fit_text_page(page, max_view_bytes, &mut slice_budget) {
            Some(page) => return Ok((page, (end < total_bytes).then_some(end))),
            None => {
                if slice_budget <= 1 {
                    break;
                }
                slice_budget = slice_budget.saturating_sub(64).max(1);
            }
        }
    }
    Err(AgentError::with_message(
        ErrorKind::Internal,
        "frozen text page did not fit",
    ))
}

struct TextPageArgs<'a> {
    post_revision: u64,
    frozen_handle: &'a str,
    full: &'a str,
    start: usize,
    end: usize,
    format: Format,
    cont: Option<(usize, String)>,
}

fn build_text_page(args: TextPageArgs<'_>) -> RenderedView {
    let TextPageArgs {
        post_revision,
        frozen_handle,
        full,
        start,
        end,
        format,
        cont,
    } = args;
    let slice = &full[start..end];
    let total_bytes = full.len();
    let rev = post_revision;
    let elided = cont.map(|(remaining, cursor)| ElidedInfo {
        count: remaining,
        next: cursor,
    });
    match format {
        Format::Lines => {
            let mut lines = Vec::new();
            lines.push(
                "# lines/1 text: S text handle offset total slice ; tokens after the tag are data"
                    .to_owned(),
            );
            lines.push(format!(
                "= text rev={rev} handle={frozen_handle} offset={start} total={total_bytes} bytes={}",
                slice.len()
            ));
            let mut s_line = format!("S text {frozen_handle} {start} {total_bytes} ");
            let _ = omnia_circuit::write_ck9_quoted(&mut s_line, slice);
            lines.push(s_line);
            if let Some(elided) = &elided {
                lines.push(format!(
                    ". {} more bytes; next text cursor={}",
                    elided.count, elided.next
                ));
            }
            RenderedView {
                view: "text".into(),
                revision: rev,
                counts: ViewCountsJson {
                    total: Some(total_bytes),
                    shown: Some(slice.len()),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(lines),
                rows: None,
            }
        }
        Format::Json => RenderedView {
            view: "text".into(),
            revision: rev,
            counts: ViewCountsJson {
                total: Some(total_bytes),
                shown: Some(slice.len()),
                ..ViewCountsJson::default()
            },
            elided,
            lines: None,
            rows: Some(vec![ViewRowJson::Text(TextSliceRowJson {
                kind: Cow::Borrowed("text"),
                handle: frozen_handle.to_owned(),
                offset: start,
                total_bytes,
                text: slice.to_owned(),
            })]),
        },
    }
}

fn fit_text_page(
    page: RenderedView,
    max_view_bytes: usize,
    slice_budget: &mut usize,
) -> Option<RenderedView> {
    let len = serde_json::to_vec(&page).ok()?.len();
    if len <= max_view_bytes {
        Some(page)
    } else {
        let overflow = len - max_view_bytes;
        *slice_budget = slice_budget
            .saturating_sub(overflow.saturating_add(64))
            .max(1);
        None
    }
}

fn longest_utf8_prefix(raw: &str, max_channel_bytes: usize) -> usize {
    let mut ck9_json_cost = 4usize;
    let mut json_cost = 2usize;
    let mut best = 0usize;
    for (idx, ch) in raw.char_indices() {
        let next_end = idx + ch.len_utf8();
        let add_ck9_json = match ch {
            '\\' | '"' => 4,
            ' '..='~' => 1,
            other => 5 + hex_len(other as u32),
        };
        let add_json = match ch {
            '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
            c if (c as u32) < 0x20 => 6,
            _ => ch.len_utf8(),
        };
        let next_worst = (ck9_json_cost + add_ck9_json).max(json_cost + add_json);
        if next_worst > max_channel_bytes && best > 0 {
            break;
        }
        ck9_json_cost += add_ck9_json;
        json_cost += add_json;
        best = next_end;
    }
    best
}

fn hex_len(v: u32) -> usize {
    if v == 0 {
        1
    } else {
        ((32 - v.leading_zeros()) as usize).div_ceil(4)
    }
}

fn schema_violation(path: &str, message: &str) -> AgentError {
    AgentError::with_message(
        ErrorKind::SchemaViolation { path: path.into() },
        format!("schema violation: {message}"),
    )
}

pub(crate) fn stale_cursor_error() -> AgentError {
    stale_cursor()
}

fn stale_cursor() -> AgentError {
    AgentError::with_message(
        ErrorKind::StaleCursor,
        "edit-delta cursor is no longer retained",
    )
}

fn limit_error(budget: usize, required: usize) -> AgentError {
    AgentError::new(ErrorKind::LimitExceeded {
        limit: Limit::ContextBudget,
        value: u64::try_from(required.max(budget.saturating_add(1))).unwrap_or(u64::MAX),
    })
}

fn encode_edit_cursor(result_id: u64, base_revision: u64, page_index: u32) -> String {
    let mut body = Vec::with_capacity(21);
    body.push(TOKEN_VERSION);
    body.extend_from_slice(&result_id.to_le_bytes());
    body.extend_from_slice(&base_revision.to_le_bytes());
    body.extend_from_slice(&page_index.to_le_bytes());
    finish_token(EDIT_CURSOR_PREFIX, body)
}

fn decode_edit_cursor(token: &str) -> Option<(u64, u64, u32)> {
    let body = decode_token(EDIT_CURSOR_PREFIX, token)?;
    if body.len() != 21 || body[0] != TOKEN_VERSION {
        return None;
    }
    let result_id = u64::from_le_bytes(body[1..9].try_into().ok()?);
    let base_revision = u64::from_le_bytes(body[9..17].try_into().ok()?);
    let page_index = u32::from_le_bytes(body[17..21].try_into().ok()?);
    Some((result_id, base_revision, page_index))
}

fn encode_text_handle(result_id: u64, target: TextTarget) -> String {
    let (tag, id) = target_tag(target);
    let mut body = Vec::with_capacity(14);
    body.push(TOKEN_VERSION);
    body.extend_from_slice(&result_id.to_le_bytes());
    body.push(tag);
    body.extend_from_slice(&id.to_le_bytes());
    finish_token(TEXT_HANDLE_PREFIX, body)
}

fn decode_text_handle(token: &str) -> Option<(u64, TextTarget)> {
    let body = decode_token(TEXT_HANDLE_PREFIX, token)?;
    if body.len() != 14 || body[0] != TOKEN_VERSION {
        return None;
    }
    let result_id = u64::from_le_bytes(body[1..9].try_into().ok()?);
    let tag = body[9];
    let id = u32::from_le_bytes(body[10..14].try_into().ok()?);
    let target = target_from_tag(tag, id)?;
    Some((result_id, target))
}

fn encode_text_cursor(result_id: u64, target: TextTarget, offset: u32) -> String {
    let (tag, id) = target_tag(target);
    let mut body = Vec::with_capacity(18);
    body.push(TOKEN_VERSION);
    body.extend_from_slice(&result_id.to_le_bytes());
    body.push(tag);
    body.extend_from_slice(&id.to_le_bytes());
    body.extend_from_slice(&offset.to_le_bytes());
    finish_token(TEXT_CURSOR_PREFIX, body)
}

fn decode_text_cursor(token: &str) -> Option<(u64, TextTarget, u32)> {
    let body = decode_token(TEXT_CURSOR_PREFIX, token)?;
    if body.len() != 18 || body[0] != TOKEN_VERSION {
        return None;
    }
    let result_id = u64::from_le_bytes(body[1..9].try_into().ok()?);
    let tag = body[9];
    let id = u32::from_le_bytes(body[10..14].try_into().ok()?);
    let offset = u32::from_le_bytes(body[14..18].try_into().ok()?);
    let target = target_from_tag(tag, id)?;
    Some((result_id, target, offset))
}

fn target_tag(target: TextTarget) -> (u8, u32) {
    match target {
        TextTarget::PartDesignator(id) => (0, id.0),
        TextTarget::PartValue(id) => (1, id.0),
        TextTarget::LabelText(id) => (2, id.0),
    }
}

fn target_from_tag(tag: u8, id: u32) -> Option<TextTarget> {
    match tag {
        0 => Some(TextTarget::PartDesignator(PartId(id))),
        1 => Some(TextTarget::PartValue(PartId(id))),
        2 => Some(TextTarget::LabelText(LabelId(id))),
        _ => None,
    }
}

fn finish_token(prefix: &str, body: Vec<u8>) -> String {
    let mut hasher = FxHasher::default();
    body.hash(&mut hasher);
    let mac = (hasher.finish() as u32).to_le_bytes();
    let mut all = body;
    all.extend_from_slice(&mac);
    let mut out = String::with_capacity(prefix.len() + all.len() * 4 / 3 + 1);
    out.push_str(prefix);
    b64_encode_into(&all, &mut out);
    out
}

fn decode_token(prefix: &str, token: &str) -> Option<Vec<u8>> {
    let encoded = token.strip_prefix(prefix)?;
    let all = b64_decode(encoded)?;
    if all.len() < 5 {
        return None;
    }
    let (body, mac) = all.split_at(all.len() - 4);
    let mut hasher = FxHasher::default();
    body.hash(&mut hasher);
    let expected = (hasher.finish() as u32).to_le_bytes();
    if mac != expected {
        return None;
    }
    Some(body.to_vec())
}

fn b64_encode_into(bytes: &[u8], out: &mut String) {
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | bytes[i + 2] as u32;
        out.push(B64[((n >> 18) & 63) as usize] as char);
        out.push(B64[((n >> 12) & 63) as usize] as char);
        out.push(B64[((n >> 6) & 63) as usize] as char);
        out.push(B64[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = bytes.len() - i;
    if rem == 1 {
        let n = (bytes[i] as u32) << 16;
        out.push(B64[((n >> 18) & 63) as usize] as char);
        out.push(B64[((n >> 12) & 63) as usize] as char);
    } else if rem == 2 {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
        out.push(B64[((n >> 18) & 63) as usize] as char);
        out.push(B64[((n >> 12) & 63) as usize] as char);
        out.push(B64[((n >> 6) & 63) as usize] as char);
    }
}

fn b64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for ch in input.bytes() {
        let val = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        } as u32;
        acc = (acc << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    if bits >= 6 || (acc & ((1 << bits) - 1)) != 0 {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use omnia_circuit::ViewCountsJson;
    use omnia_doc::{Command, Label as DocLabel, Pt};

    use super::*;

    fn result(id: u64, doc_id: DocId, preview_id: PreviewId) -> FrozenEditResult {
        FrozenEditResult {
            id,
            doc_id,
            preview_id,
            base_revision: 1,
            format: ContextFormat::Lines,
            budget: DEFAULT_BUDGET_BYTES,
            pages: vec![RenderedView {
                view: "since".into(),
                revision: 2,
                counts: ViewCountsJson::default(),
                elided: None,
                lines: Some(vec!["E".into()]),
                rows: None,
            }],
            texts: BTreeMap::new(),
            protection: 0,
        }
    }

    #[test]
    fn opaque_tokens_round_trip_and_reject_tampering() {
        let token = encode_edit_cursor(42, 7, 3);
        assert!(token.starts_with(EDIT_CURSOR_PREFIX));
        assert_eq!(decode_edit_cursor(&token), Some((42, 7, 3)));
        let mut bad = token.clone();
        bad.push('A');
        assert_eq!(decode_edit_cursor(&bad), None);
        assert_eq!(decode_edit_cursor("c1_abc"), None);

        let target = TextTarget::PartValue(PartId(5));
        let handle = encode_text_handle(42, target);
        assert!(handle.starts_with(TEXT_HANDLE_PREFIX));
        assert_eq!(decode_text_handle(&handle), Some((42, target)));
        let cursor = encode_text_cursor(42, target, 1024);
        assert!(cursor.starts_with(TEXT_CURSOR_PREFIX));
        assert_eq!(decode_text_cursor(&cursor), Some((42, target, 1024)));
    }

    #[test]
    fn retention_keeps_protected_results_and_caps_unprotected_by_creation_order() {
        let mut store = EditDeltaStore::default();
        let id1 = 1;
        store.insert(result(id1, DocId(1), PreviewId(1)));
        store.protect(id1);
        for i in 0..300u64 {
            let id = i + 2;
            store.insert(result(id, DocId(1), PreviewId(i + 2)));
        }
        assert!(store.get(id1).is_some());
        assert!(store.get(1).is_some());
        assert!(store.get(2).is_none(), "oldest unprotected result evicted");
        assert_eq!(store.len(), 257);
        assert!(store.retained_bytes() > 0);
        store.unprotect(id1);
        assert!(store.get(id1).is_none());
        assert_eq!(store.len(), 256);
        store.remove_doc(DocId(1));
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn c2_2_diagnostics_retained_memory_and_page_preparation_cost() {
        let doc_before = Doc::new();
        let mut doc_after = doc_before.fork();
        let labels: Vec<Command> = (0..260)
            .map(|i| {
                Command::AddLabel(DocLabel {
                    at: Pt {
                        x: (i % 20) * omnia_doc::GRID_NM,
                        y: (i / 20) * omnia_doc::GRID_NM,
                    },
                    text: format!("N{i}\"\\→").into(),
                })
            })
            .collect();
        let change = doc_after.apply(Command::Batch(labels)).unwrap();
        let symbols = SymbolLibrary::builtin();
        for format in [ContextFormat::Lines, ContextFormat::Json] {
            let delta = DeltaBuild {
                doc_before: &doc_before,
                doc_after: &doc_after,
                change: &change,
                symbols: &symbols,
                doc_id: DocId(1),
                preview_id: PreviewId(1),
                base_revision: 0,
                format,
                budget: omnia_circuit::MAX_BUDGET_BYTES,
                available_view_bytes: 8_000,
                result_id: 7,
            };
            let start = std::time::Instant::now();
            let built = build(&delta).expect("diagnostic delta builds");
            let elapsed = start.elapsed();
            let retained: usize = built
                .pages
                .iter()
                .map(|p| serde_json::to_vec(p).unwrap().len())
                .sum::<usize>()
                + built
                    .texts
                    .values()
                    .flat_map(|t| &t.pages)
                    .map(|p| serde_json::to_vec(&p.view).unwrap().len())
                    .sum::<usize>();
            println!(
                "C2.2 diagnostics format={format:?} pages={} retained_bytes={} page_prep_us={}",
                built.pages.len(),
                retained,
                elapsed.as_micros()
            );
            assert!(built.pages.len() >= 2);
            assert!(retained > 0);
        }
    }
}
