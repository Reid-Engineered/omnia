//! The service core (A1.5): sessions, revisions, idempotency and dispatch (mcp-plan.md sections
//! 5, 11 and 14).
//!
//! [`AgentService::handle`] answers one decoded [`Request`] for one session with one
//! [`Response`]. It is synchronous and deterministic (AD1): the same session state and request
//! give the same response bytes. Requests to a document run one at a time, since `handle` takes
//! `&mut self` (AD4).
//!
//! - **Commands only** (AD2, AINV1). Edits reach a document only through [`DocHost::apply`],
//!   `undo` and `redo`, which forward to `Doc::apply`, `Doc::undo` and `Doc::redo`; reads,
//!   `validate` and `preview` only borrow the document (AINV3).
//! - **Revisions** (AD4, AINV6). `validate`, `preview`, `apply`, `apply_job`, `undo` and `redo` are refused
//!   with `stale_revision {expected, actual}` unless `expected_revision` is the document's
//!   revision, before anything else about the edit is looked at. Every response about an open
//!   document carries its `doc_id` and its revision after the request.
//! - **Preview equals commit** (AD3, AINV2). `preview` and `validate` apply the request's one
//!   `Command` to a fork. `apply` does the same first, so the diff is computed and every refusal
//!   is found before the live document is touched (AINV4), and then commits the same command.
//! - **Idempotency** (section 11.2, AK5, AINV7). A keyed request is answered from the session's
//!   cache when its key was seen with the same canonical request, and refused with
//!   `idempotency_conflict` when the key was seen with another. A success or a non-retryable
//!   failure is stored; a retryable failure (`stale_revision`, `user_gesture_in_progress`) is
//!   not, since it applied nothing and the caller is invited to retry. The cache keeps the
//!   newest AK5 entries; the oldest is evicted first.
//! - **Undo and redo** (section 11.4). They need `expected_revision` too, so an agent can only
//!   undo a step it can prove is on top (ATC-edit-06).
//!
//! Errors are in envelope space: a `schema_violation` from the read layer points at
//! `/params/...`. [`in_form`] rewrites a response for the MCP arguments form, where the leading
//! `/params` is dropped (section 9.1).
//!
//! `open`, `save` and `close` enforce the configured [`Policy`] (AD7, AINV9, AINV12): file paths
//! are canonicalised inside the configured [`Roots`], writes are staged through a sibling
//! temporary file, and tier 3 effects (overwriting a file or discarding unsaved changes) require
//! a matching approval echo.

use std::{
    collections::{BTreeMap, VecDeque},
    hash::Hasher,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use omnia_doc::{Change, Doc, prefs::WiringPrefs};
use omnia_symbols::SymbolLibrary;
use rustc_hash::FxHasher;

use crate::{
    AgentError, Catalog, ErrorKind, IDEMPOTENCY_CACHE_ENTRIES, MAX_OPEN_DOCUMENTS, OpName,
    Operation, Output, Request, Response,
    approval::{ApprovalStore, GuardedEffect, Policy},
    context::{self, CircuitState},
    diff, edit_delta,
    edit_delta::{DeltaBuild, EditDeltaStore},
    error::Limit,
    files::{self, Roots},
    host::{DocHandle, DocHost, HeadlessHost},
    jobs::{CallContext, CancelReason, CancelToken, JobRegistry, NoopProgress},
    ops, plan_tools, preview, read, render,
    schema::{
        ApplyArgs, ChangeDto, ChangeResult, CloseArgs, CloseResult, ContextArgs, Diff, DocId,
        DocInfo, EditArgs, EditResult, JobId, JobPhase, JobState, KeyArgs, OpenArgs, PreviewId,
        PreviewResult, Progress, RequestStatus, RevArgs, SaveArgs, SaveResult, SimMeasureArgs,
        SimResultsArgs, SimRunArgs, StoredResponse, ValidateResult,
    },
    sim::{self, NgspiceStartupTracker, SimRunJob, SimRunRecord},
};

/// A session: one transport connection (section 11.1). Issued by
/// [`AgentService::open_session`] and never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(u64);

impl SessionId {
    /// Numeric identifier of this session on the wire (A4.4).
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// The wire form a request arrived in (section 9.1), which decides how error pointers read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// `{op, params, idempotency_key?}`: pointers start at the envelope (`/params/cursor`).
    Envelope,
    /// MCP tool arguments: pointers start at the params (`/cursor`).
    Arguments,
}

/// Summary metadata of a document bound into an [`AgentService`] session (A4.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionDoc {
    pub doc_id: DocId,
    pub handle: DocHandle,
    pub path: Option<PathBuf>,
    pub saved_revision: u64,
}

/// An open document of a session (section 11.1).
#[derive(Debug)]
struct DocEntry {
    handle: DocHandle,
    /// Canonical path on disk (from `open` or last `save`), if backed by a file.
    path: Option<PathBuf>,
    /// The revision at open or last save; the document is dirty when its revision differs.
    saved_revision: u64,
    /// Derived circuit model, revision journal, and outline cache (`C2.1`), initialized lazily
    /// when a host binds a handle before check-out.
    circuit: Option<CircuitState>,
}

/// One stored keyed request (section 11.2).
#[derive(Debug, Clone)]
struct CacheEntry {
    key: String,
    /// [`request_hash`] of the canonical request.
    request: u64,
    op: OpName,
    response: Response,
    /// Frozen edit-delta result referenced by `response`, protected while replayable (`CD14`).
    edit_result_id: Option<u64>,
}

/// The idempotency cache of one session: at most AK5 entries, oldest first.
#[derive(Debug, Default)]
struct IdempotencyCache {
    entries: VecDeque<CacheEntry>,
}

impl IdempotencyCache {
    fn get(&self, key: &str) -> Option<&CacheEntry> {
        self.entries.iter().find(|e| e.key == key)
    }

    /// Stores an entry for a key the cache does not hold, evicting the oldest when full.
    fn insert(&mut self, entry: CacheEntry) -> Option<CacheEntry> {
        debug_assert!(self.get(&entry.key).is_none());
        let capacity = usize::try_from(IDEMPOTENCY_CACHE_ENTRIES).unwrap_or(usize::MAX);
        let mut evicted = None;
        while self.entries.len() >= capacity {
            evicted = self.entries.pop_front();
        }
        self.entries.push_back(entry);
        evicted
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

#[derive(Debug, Default)]
struct Session {
    docs: BTreeMap<DocId, DocEntry>,
    /// The next `doc_id`; ids start at `d1` and are never reused (section 11.1).
    next_doc: u64,
    /// WK10 defaults (section 11.1).
    prefs: WiringPrefs,
    cache: IdempotencyCache,
    approvals: ApprovalStore,
    /// The session's jobs (section 11.5); hosts enqueue, [`AgentService::poll_job`] advances.
    jobs: JobRegistry,
    /// Document handles targeted by editing jobs so committed changes update `DocEntry.circuit`.
    job_targets: BTreeMap<JobId, DocHandle>,
    /// Completed and in-flight simulation runs owned by this session (`S4.1`, `SD14`).
    sim_runs: BTreeMap<JobId, SimRunRecord>,
    /// Frozen edit-delta results and their opaque cursors (`CD14`).
    edit_deltas: EditDeltaStore,
    /// Result id created or reused by the last dispatch, attached to a keyed response.
    last_edit_result_id: Option<u64>,
}

/// An open document resolved for one request.
#[derive(Debug, Clone, Copy)]
struct Target {
    doc_id: DocId,
    handle: DocHandle,
    /// The revision when the request started.
    revision: u64,
}

/// Which way a revision-checked history step goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Undo,
    Redo,
}

/// The transport-neutral agent service (AD1).
#[derive(Debug)]
pub struct AgentService<H: DocHost = HeadlessHost> {
    host: H,
    policy: Policy,
    symbols: Arc<SymbolLibrary>,
    catalog: Catalog,
    sessions: BTreeMap<SessionId, Session>,
    next_session: u64,
    /// Tracks in-flight `ngspice` startup threads so `Drop` reaps bounded handshakes on EOF
    /// with zero orphaned worker subprocesses (`SINV5`, `SK11`).
    ngspice_startups: NgspiceStartupTracker,
}

impl<H: DocHost> Drop for AgentService<H> {
    fn drop(&mut self) {
        // Cancel every active job across all sessions and drop them first so any `Starting`
        // slots transition to `Cancelled` before waiting for in-flight `ngspice` startup threads.
        for s in self.sessions.values_mut() {
            for state in s.jobs.list() {
                if !state.state.is_terminal() {
                    let _ = s.jobs.cancel(state.job_id, CancelReason::System);
                }
            }
        }
        self.sessions.clear();
        self.ngspice_startups.join_all();
    }
}

impl<H: DocHost> AgentService<H> {
    /// A service over `host` with `policy` and the built-in symbol library.
    pub fn new(host: H, policy: Policy) -> Self {
        Self::with_symbols(host, policy, SymbolLibrary::builtin())
    }

    /// A service over `host` and `policy` that places and names parts from `symbols` (AD11).
    pub fn with_symbols(host: H, policy: Policy, symbols: Arc<SymbolLibrary>) -> Self {
        Self {
            host,
            policy,
            symbols,
            catalog: Catalog::current(),
            sessions: BTreeMap::new(),
            next_session: 1,
            ngspice_startups: NgspiceStartupTracker::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn ngspice_startups(&self) -> NgspiceStartupTracker {
        self.ngspice_startups.clone()
    }

    /// The configured file-root and approval policy (AD7, section 12.1).
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// The capability catalog, which is also the dispatch table (AINV11).
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// The symbol library.
    pub fn symbols(&self) -> &Arc<SymbolLibrary> {
        &self.symbols
    }

    /// The document host.
    pub fn host(&self) -> &H {
        &self.host
    }

    /// The document host, for the host's own edits (in app mode, the person's). Those go
    /// through `DocHost` too, and advance the revision every agent request is checked against.
    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    /// Starts a session.
    pub fn open_session(&mut self) -> SessionId {
        let id = SessionId(self.next_session);
        self.next_session += 1;
        self.sessions.insert(
            id,
            Session {
                next_doc: 1,
                ..Session::default()
            },
        );
        id
    }

    /// Ends a session and drops its documents from the host. False if there was no such
    /// session.
    pub fn close_session(&mut self, session: SessionId) -> bool {
        let Some(mut s) = self.sessions.remove(&session) else {
            return false;
        };
        // Jobs die with the session; cancel active ones by system first so detached
        // background work holding a token stops cooperatively (section 11.5).
        for state in s.jobs.list() {
            if !state.state.is_terminal() {
                let _ = s.jobs.cancel(state.job_id, CancelReason::System);
            }
        }
        for entry in s.docs.values() {
            // A handle the host no longer holds has nothing left to release.
            let _ = self.host.remove(entry.handle);
        }
        true
    }

    /// The host handle of an open document.
    pub fn doc_handle(&self, session: SessionId, doc_id: DocId) -> Option<DocHandle> {
        self.sessions
            .get(&session)?
            .docs
            .get(&doc_id)
            .map(|e| e.handle)
    }

    /// An open document, read-only.
    pub fn document(&self, session: SessionId, doc_id: DocId) -> Option<&Doc> {
        self.host.doc(self.doc_handle(session, doc_id)?).ok()
    }

    /// Binds an already-existing host document handle into `session` (A4.4, mcp-plan.md 11.6.1),
    /// assigning a monotonic, never-reused [`DocId`] (`d1`, `d2`, ...) and enforcing `AK6`.
    ///
    /// If `handle` is already bound in `session`, returns its existing [`DocId`].
    pub fn bind_doc(
        &mut self,
        session: SessionId,
        handle: DocHandle,
        path: Option<PathBuf>,
        saved_revision: u64,
    ) -> Result<DocId, AgentError> {
        if let Some(existing) = self.doc_id_for_handle(session, handle) {
            return Ok(existing);
        }
        self.check_open_capacity(session)?;
        let circuit = self
            .host
            .doc(handle)
            .ok()
            .map(|doc| CircuitState::new(doc, &self.symbols));
        let s = self.session_mut(session);
        let doc_id = DocId(s.next_doc);
        s.next_doc += 1;
        s.docs.insert(
            doc_id,
            DocEntry {
                handle,
                path,
                saved_revision,
                circuit,
            },
        );
        Ok(doc_id)
    }

    /// Unbinds `handle` from `session` without removing it from the host (A4.4: user closed a
    /// tab in app mode), cancelling any pending jobs targeting `handle` by system.
    pub fn unbind_handle(&mut self, session: SessionId, handle: DocHandle) -> Option<DocId> {
        let doc_id = self.doc_id_for_handle(session, handle)?;
        let s = self.session_mut(session);
        s.docs.remove(&doc_id);
        s.edit_deltas.remove_doc(doc_id);
        s.jobs.cancel_document(handle);
        s.job_targets.retain(|_, h| *h != handle);
        s.sim_runs.retain(|_, r| r.doc_id != doc_id);
        Some(doc_id)
    }

    /// Updates the stored path and `saved_revision` for `handle` in `session` when the host
    /// saves a bound tab outside an agent `save` call (A4.4).
    pub fn mark_handle_saved(
        &mut self,
        session: SessionId,
        handle: DocHandle,
        path: Option<PathBuf>,
        saved_revision: u64,
    ) -> bool {
        let Some(s) = self.sessions.get_mut(&session) else {
            return false;
        };
        let Some(entry) = s.docs.values_mut().find(|e| e.handle == handle) else {
            return false;
        };
        if let Some(path) = path {
            entry.path = Some(path);
        }
        entry.saved_revision = saved_revision;
        true
    }

    /// The [`DocId`] bound to `handle` in `session`, if any.
    pub fn doc_id_for_handle(&self, session: SessionId, handle: DocHandle) -> Option<DocId> {
        self.sessions
            .get(&session)?
            .docs
            .iter()
            .find_map(|(&doc_id, entry)| (entry.handle == handle).then_some(doc_id))
    }

    /// Every document currently bound in `session`, in canonical [`DocId`] order.
    pub fn session_docs(&self, session: SessionId) -> Vec<SessionDoc> {
        self.sessions.get(&session).map_or_else(Vec::new, |s| {
            s.docs
                .iter()
                .map(|(&doc_id, entry)| SessionDoc {
                    doc_id,
                    handle: entry.handle,
                    path: entry.path.clone(),
                    saved_revision: entry.saved_revision,
                })
                .collect()
        })
    }

    /// Answers one request for `session`, with error pointers in envelope space.
    pub fn handle(&mut self, session: SessionId, req: &Request) -> Response {
        let cancel = CancelToken::new();
        let mut sink = NoopProgress;
        let mut cx = CallContext::new(&cancel, &mut sink);
        self.handle_cx(session, req, &mut cx)
    }

    /// Answers one request with the caller's cancellation and progress context (A3.2,
    /// section 11.5): a job started by the request reports through `cx.progress`, and
    /// `cx.cancel` is its cooperative cancel token.
    pub fn handle_cx(
        &mut self,
        session: SessionId,
        req: &Request,
        cx: &mut CallContext<'_>,
    ) -> Response {
        if !self.sessions.contains_key(&session) {
            return failure(
                None,
                None,
                AgentError::with_message(ErrorKind::Internal, "no such session"),
            );
        }
        if let Some(s) = self.sessions.get_mut(&session) {
            s.last_edit_result_id = None;
        }
        if cx.is_cancelled() {
            return failure(None, None, AgentError::new(ErrorKind::Cancelled));
        }
        match req.idempotency_key() {
            None => self.dispatch(session, req.op(), cx),
            Some(key) => self.keyed(session, key, req, cx),
        }
    }

    /// Answers one request that arrived in `form` (see [`in_form`]).
    pub fn handle_in(&mut self, session: SessionId, req: &Request, form: Form) -> Response {
        in_form(self.handle(session, req), form)
    }

    /// Answers one request that arrived in `form`, with the caller's context (A3.2).
    pub fn handle_in_cx(
        &mut self,
        session: SessionId,
        req: &Request,
        form: Form,
        cx: &mut CallContext<'_>,
    ) -> Response {
        in_form(self.handle_cx(session, req, cx), form)
    }

    /// The session's job registry, for hosts that enqueue long work (A3.3 and later).
    pub fn jobs_mut(&mut self, session: SessionId) -> Option<&mut JobRegistry> {
        self.sessions.get_mut(&session).map(|s| &mut s.jobs)
    }

    /// One job's state in `session` (`job_not_found` for an unknown id).
    pub fn job_status(&self, session: SessionId, job_id: JobId) -> Result<JobState, AgentError> {
        let s = self
            .sessions
            .get(&session)
            .ok_or_else(|| AgentError::with_message(ErrorKind::Internal, "no such session"))?;
        s.jobs.status(job_id)
    }

    /// Every job in `session`, in `JobId` order (empty for an unknown session).
    pub fn list_jobs(&self, session: SessionId) -> Vec<JobState> {
        self.sessions
            .get(&session)
            .map_or_else(Vec::new, |s| s.jobs.list())
    }

    /// Advances `session`'s next active job by one step (D8 headless loop), reporting
    /// progress through `cx`. Returns the job's new state, or `None` when no steppable
    /// job is active.
    pub fn poll_job(&mut self, session: SessionId, cx: &mut CallContext<'_>) -> Option<JobState> {
        let (state, handle, change) = {
            let s = self.sessions.get_mut(&session)?;
            let state = s.jobs.step_next_with_sink(&mut self.host, cx.progress)?;
            let handle = if state.state.is_terminal() {
                s.job_targets.remove(&state.job_id)
            } else {
                None
            };
            let change = if state.state == JobPhase::Succeeded {
                s.jobs.last_change(state.job_id).ok().flatten().cloned()
            } else {
                None
            };
            (state, handle, change)
        };
        if let (Some(handle), Some(change)) = (handle, change) {
            self.update_circuits_for_handle(handle, &change);
        }
        Some(state)
    }

    /// Registers `doc` as an open document of `session` (`new` and `open`), refusing a
    /// session that already has AK6 documents open.
    pub(crate) fn adopt(
        &mut self,
        session: SessionId,
        doc: Doc,
        path: Option<PathBuf>,
    ) -> Result<(DocId, u64), AgentError> {
        let revision = doc.revision();
        self.check_open_capacity(session)?;
        let circuit = Some(CircuitState::new(&doc, &self.symbols));
        let handle = self.host.insert(doc)?;
        let s = self.session_mut(session);
        let doc_id = DocId(s.next_doc);
        s.next_doc += 1;
        s.docs.insert(
            doc_id,
            DocEntry {
                handle,
                path,
                saved_revision: revision,
                circuit,
            },
        );
        Ok((doc_id, revision))
    }

    fn check_open_capacity(&self, session: SessionId) -> Result<(), AgentError> {
        let s = self
            .sessions
            .get(&session)
            .ok_or_else(|| AgentError::with_message(ErrorKind::Internal, "no such session"))?;
        let open = s.docs.len();
        if open >= usize::try_from(MAX_OPEN_DOCUMENTS).unwrap_or(usize::MAX) {
            return Err(AgentError::new(ErrorKind::LimitExceeded {
                limit: Limit::OpenDocuments,
                value: u64::try_from(open).unwrap_or(u64::MAX) + 1,
            }));
        }
        Ok(())
    }

    fn session(&self, session: SessionId) -> &Session {
        self.sessions
            .get(&session)
            .expect("handle checked the session")
    }

    fn session_mut(&mut self, session: SessionId) -> &mut Session {
        self.sessions
            .get_mut(&session)
            .expect("handle checked the session")
    }

    /// Section 11.2: replay, conflict, or run and store.
    fn keyed(
        &mut self,
        session: SessionId,
        key: &str,
        req: &Request,
        cx: &mut CallContext<'_>,
    ) -> Response {
        let hash = request_hash(req);
        if let Some(entry) = self.session(session).cache.get(key) {
            return if entry.request == hash {
                entry.response.clone()
            } else {
                failure(None, None, AgentError::new(ErrorKind::IdempotencyConflict))
            };
        }
        let response = self.dispatch(session, req.op(), cx);
        let edit_result_id = self
            .sessions
            .get_mut(&session)
            .and_then(|s| s.last_edit_result_id.take());
        let store = match response.outcome() {
            Ok(_) => true,
            Err(error) => !error.retryable(),
        };
        if store {
            if let Some(id) = edit_result_id {
                self.session_mut(session).edit_deltas.protect(id);
            }
            let evicted = self.session_mut(session).cache.insert(CacheEntry {
                key: key.to_owned(),
                request: hash,
                op: req.op().name(),
                response: response.clone(),
                edit_result_id,
            });
            if let Some(id) = evicted.and_then(|entry| entry.edit_result_id) {
                self.session_mut(session).edit_deltas.unprotect(id);
            }
        }
        response
    }

    /// The dispatch half of the catalog. Exhaustive, with no wildcard arm.
    fn dispatch(
        &mut self,
        session: SessionId,
        op: &Operation,
        cx: &mut CallContext<'_>,
    ) -> Response {
        match op {
            Operation::Capabilities(_) => success(
                None,
                None,
                Output::Capabilities(Box::new(self.catalog.clone())),
            ),
            Operation::New(_) => match self.adopt(session, Doc::new(), None) {
                Ok((doc_id, revision)) => success(
                    Some(doc_id),
                    Some(revision),
                    Output::Document(DocInfo {
                        path: None,
                        dirty: false,
                    }),
                ),
                Err(e) => failure(None, None, e),
            },
            Operation::Open(a) => self.open(session, a),
            Operation::Save(a) => self.on_doc(session, a.doc_id, |svc, t| svc.save(session, t, a)),
            Operation::Close(a) => {
                self.on_doc(session, a.doc_id, |svc, t| svc.close(session, t, a))
            }
            Operation::Inspect(a) => self.on_doc(session, a.doc_id, |svc, t| {
                read::inspect(svc.host.doc(t.handle)?, &svc.symbols, a).map(Output::Inspect)
            }),
            Operation::Query(a) => self.on_doc(session, a.doc_id, |svc, t| {
                read::query(svc.host.doc(t.handle)?, &svc.symbols, a).map(Output::Query)
            }),
            Operation::Nets(a) => self.on_doc(session, a.doc_id, |svc, t| {
                read::nets(svc.host.doc(t.handle)?, a).map(Output::Nets)
            }),
            Operation::Validate(a) => {
                self.on_doc(session, a.doc_id, |svc, t| svc.validate(session, t, a))
            }
            Operation::Preview(a) => {
                self.on_doc(session, a.doc_id, |svc, t| svc.preview(session, t, a))
            }
            Operation::ApplyJob(a) => {
                self.on_doc(session, a.doc_id, |svc, t| svc.apply_job(session, t, a, cx))
            }
            Operation::Apply(a) => {
                self.on_doc(session, a.doc_id, |svc, t| svc.apply(session, t, a))
            }
            Operation::Undo(a) => {
                self.on_doc(session, a.doc_id, |svc, t| svc.step(t, a, Step::Undo))
            }
            Operation::Redo(a) => {
                self.on_doc(session, a.doc_id, |svc, t| svc.step(t, a, Step::Redo))
            }
            Operation::RequestStatus(a) => success(
                None,
                None,
                Output::RequestStatus(self.request_status(session, a)),
            ),
            Operation::Route(a) => self.on_doc(session, a.doc_id, |svc, t| {
                Ok(Output::Route(plan_tools::route(svc.host.doc(t.handle)?, a)))
            }),
            Operation::Snap(a) => self.on_doc(session, a.doc_id, |svc, t| {
                plan_tools::snap(svc.host.doc(t.handle)?, a).map(Output::Snap)
            }),
            Operation::Hit(a) => self.on_doc(session, a.doc_id, |svc, t| {
                plan_tools::hit(svc.host.doc(t.handle)?, a).map(Output::Hit)
            }),
            Operation::RenderSvg(a) => self.on_doc(session, a.doc_id, |svc, t| {
                render::render_svg(svc.host.doc(t.handle)?, &svc.symbols, a).map(Output::RenderSvg)
            }),
            // Wired by A3.2 over the session's A3.1 job registry.
            Operation::JobStatus(a) => match self.session(session).jobs.status(a.job_id) {
                Ok(state) => success(None, None, Output::Job(state)),
                Err(e) => failure(None, None, e),
            },
            Operation::JobCancel(a) => match self
                .session_mut(session)
                .jobs
                .cancel(a.job_id, CancelReason::Client)
            {
                Ok(state) => success(None, None, Output::Job(state)),
                Err(e) => failure(None, None, e),
            },
            Operation::SimErc(a) => self.on_doc(session, a.doc_id, |svc, t| {
                sim::sim_erc(svc.host.doc(t.handle)?, &svc.symbols).map(Output::SimErc)
            }),
            Operation::SimRun(a) => {
                self.on_doc(session, a.doc_id, |svc, t| svc.sim_run(session, t, a, cx))
            }
            Operation::SimResults(a) => {
                self.on_doc(session, a.doc_id, |svc, t| svc.sim_results(session, t, a))
            }
            Operation::SimMeasure(a) => {
                self.on_doc(session, a.doc_id, |svc, t| svc.sim_measure(session, t, a))
            }
            Operation::Context(a) => {
                // CD14: a well-formed frozen token for a document this session closed is
                // `stale_cursor`; a malformed one is `schema_violation`; a document id the
                // session never opened is `document_not_found`.
                if edit_delta::is_frozen_context_args(a)
                    && self.target(session, a.doc_id).is_err()
                    && a.doc_id.0 < self.session(session).next_doc
                {
                    let err = edit_delta::validate_frozen_tokens(a)
                        .err()
                        .unwrap_or_else(edit_delta::stale_cursor_error);
                    return failure(Some(a.doc_id), None, err);
                }
                self.on_doc(session, a.doc_id, |svc, t| svc.context(session, t, a))
            }
        }
    }

    /// Resolves `doc_id`, runs `f`, and answers with the document's id and its revision after
    /// `f` (the revision it had, if `f` closed it). An unknown `doc_id` is `document_not_found`
    /// with neither.
    fn on_doc(
        &mut self,
        session: SessionId,
        doc_id: DocId,
        f: impl FnOnce(&mut Self, Target) -> Result<Output, AgentError>,
    ) -> Response {
        let target = match self.target(session, doc_id) {
            Ok(t) => t,
            Err(e) => return failure(None, None, e),
        };
        let outcome = f(self, target);
        let revision = self
            .host
            .doc(target.handle)
            .map_or(target.revision, Doc::revision);
        respond(Some(doc_id), Some(revision), outcome)
    }

    fn target(&self, session: SessionId, doc_id: DocId) -> Result<Target, AgentError> {
        let entry = self
            .session(session)
            .docs
            .get(&doc_id)
            .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))?;
        let revision = self.host.doc(entry.handle)?.revision();
        Ok(Target {
            doc_id,
            handle: entry.handle,
            revision,
        })
    }

    /// AD4: refuses a mutation, or a forecast of one, at any other revision.
    fn at_revision(t: Target, expected: u64) -> Result<(), AgentError> {
        if expected == t.revision {
            Ok(())
        } else {
            Err(AgentError::new(ErrorKind::StaleRevision {
                expected,
                actual: t.revision,
            }))
        }
    }

    /// INV5, AINV13: no mutation while a person's gesture is in progress.
    fn no_gesture(&self, t: Target) -> Result<(), AgentError> {
        if self.host.gesture_active(t.handle) {
            Err(AgentError::new(ErrorKind::UserGestureInProgress))
        } else {
            Ok(())
        }
    }

    fn validate(
        &mut self,
        session: SessionId,
        t: Target,
        a: &EditArgs,
    ) -> Result<Output, AgentError> {
        Self::at_revision(t, a.expected_revision)?;
        let cmd = ops::to_command(&a.operations, &self.symbols, &self.session(session).prefs)?;
        let (_, change) = preview::run(self.host.doc(t.handle)?, cmd)?;
        Ok(Output::Validated(ValidateResult {
            base_revision: t.revision,
            change: (&change).into(),
        }))
    }

    fn preview(
        &mut self,
        session: SessionId,
        t: Target,
        a: &EditArgs,
    ) -> Result<Output, AgentError> {
        Self::at_revision(t, a.expected_revision)?;
        let prefs = self.session(session).prefs;
        let cmd = ops::to_command(&a.operations, &self.symbols, &prefs)?;
        let preview_id = preview::preview_id(t.doc_id, t.revision, &a.operations, &prefs);
        let plan = edit_delta::plan(
            &self.session(session).edit_deltas,
            a.circuit.as_ref(),
            t.doc_id,
            preview_id,
        );
        let doc = self.host.doc(t.handle)?;
        let (after, change) = preview::run(doc, cmd)?;
        let diff = diff::diff(doc, &after, &change, &self.symbols)?;
        let change_dto: ChangeDto = (&change).into();
        let circuit = match plan {
            edit_delta::DeltaPlan::None => None,
            edit_delta::DeltaPlan::Existing { page, .. } => Some(*page),
            edit_delta::DeltaPlan::New {
                format,
                budget,
                result_id,
            } => {
                let available = edit_delta::available_for_envelope(
                    budget,
                    delta_envelope_len(t, preview_id, &change_dto, &diff, change.revision),
                )?;
                let built = edit_delta::build(&DeltaBuild {
                    doc_before: doc,
                    doc_after: &after,
                    change: &change,
                    symbols: &self.symbols,
                    doc_id: t.doc_id,
                    preview_id,
                    base_revision: t.revision,
                    format,
                    budget,
                    available_view_bytes: available,
                    result_id,
                })?;
                let page = built.pages[0].clone();
                self.session_mut(session).edit_deltas.insert(built);
                Some(page)
            }
        };
        Ok(Output::Preview(PreviewResult {
            preview_id,
            base_revision: t.revision,
            change: change_dto,
            diff,
            circuit,
        }))
    }

    fn apply_job(
        &mut self,
        session: SessionId,
        t: Target,
        a: &EditArgs,
        cx: &mut CallContext<'_>,
    ) -> Result<Output, AgentError> {
        self.no_gesture(t)?;
        Self::at_revision(t, a.expected_revision)?;
        let symbols = self.symbols.clone();
        let s = self.sessions.get_mut(&session).expect("checked session");
        let prefs = s.prefs;
        let operations = a.operations.clone();
        let total = operations.len() as u64 + 1;
        let id = s.jobs.enqueue_on_doc_with_cancel(
            &self.host,
            t.handle,
            Some(crate::schema::Progress::new(0, Some(total), "steps")),
            cx.cancel,
            move |fork| crate::batch::BatchJob::new(fork, operations, symbols, prefs),
        )?;
        s.job_targets.insert(id, t.handle);
        cx.report(crate::schema::Progress::new(0, Some(total), "steps"));
        Ok(Output::JobStarted(s.jobs.status(id)?))
    }

    fn apply(
        &mut self,
        session: SessionId,
        t: Target,
        a: &ApplyArgs,
    ) -> Result<Output, AgentError> {
        self.no_gesture(t)?;
        Self::at_revision(t, a.expected_revision)?;
        let prefs = self.session(session).prefs;
        let preview_id = preview::preview_id(t.doc_id, t.revision, &a.operations, &prefs);
        if let Some(id) = a.preview_id
            && id != preview_id
        {
            return Err(AgentError::new(ErrorKind::PreviewMismatch));
        }
        let cmd = ops::to_command(&a.operations, &self.symbols, &prefs)?;
        let plan = edit_delta::plan(
            &self.session(session).edit_deltas,
            a.circuit.as_ref(),
            t.doc_id,
            preview_id,
        );
        // The preview first (AD3): every refusal and the diff before the live document moves.
        let doc = self.host.doc(t.handle)?;
        let (after, forecast) = preview::run(doc, cmd.clone())?;
        let diff = diff::diff(doc, &after, &forecast, &self.symbols)?;
        let doc_lineage = doc.lineage();
        let forecast_dto: ChangeDto = (&forecast).into();
        let mut pending = None;
        let mut existing_id = None;
        let circuit = match plan {
            edit_delta::DeltaPlan::None => None,
            edit_delta::DeltaPlan::Existing { id, page } => {
                existing_id = Some(id);
                Some(*page)
            }
            edit_delta::DeltaPlan::New {
                format,
                budget,
                result_id,
            } => {
                let available = edit_delta::available_for_envelope(
                    budget,
                    delta_envelope_len(t, preview_id, &forecast_dto, &diff, forecast.revision),
                )?;
                let built = edit_delta::build(&DeltaBuild {
                    doc_before: doc,
                    doc_after: &after,
                    change: &forecast,
                    symbols: &self.symbols,
                    doc_id: t.doc_id,
                    preview_id,
                    base_revision: t.revision,
                    format,
                    budget,
                    available_view_bytes: available,
                    result_id,
                })?;
                let page = built.pages[0].clone();
                pending = Some(built);
                Some(page)
            }
        };
        debug_assert_eq!(forecast.lineage, after.lineage());
        drop(after);
        let change = self.host.apply(t.handle, cmd)??;
        debug_assert_eq!(change.lineage, doc_lineage);
        debug_assert_ne!(forecast.lineage, change.lineage);
        debug_assert!(
            change.same_effect(&forecast),
            "AINV2: the commit has the previewed effect"
        );
        self.update_circuits_for_handle(t.handle, &change);
        let circuit = if let Some(built) = pending {
            let id = built.id;
            self.session_mut(session).edit_deltas.insert(built);
            self.session_mut(session).last_edit_result_id = Some(id);
            circuit
        } else if let Some(id) = existing_id {
            self.session_mut(session).last_edit_result_id = Some(id);
            circuit
        } else {
            None
        };
        Ok(Output::Applied(EditResult {
            change: (&change).into(),
            diff,
            circuit,
        }))
    }

    fn step(&mut self, t: Target, a: &RevArgs, step: Step) -> Result<Output, AgentError> {
        self.no_gesture(t)?;
        Self::at_revision(t, a.expected_revision)?;
        let change = match step {
            Step::Undo => self
                .host
                .undo(t.handle)?
                .ok_or_else(|| AgentError::new(ErrorKind::NothingToUndo))?,
            Step::Redo => self
                .host
                .redo(t.handle)?
                .ok_or_else(|| AgentError::new(ErrorKind::NothingToRedo))?,
        };
        self.update_circuits_for_handle(t.handle, &change);
        Ok(Output::Change(ChangeResult {
            change: (&change).into(),
        }))
    }

    fn update_circuits_for_handle(&mut self, handle: DocHandle, change: &Change) {
        let Ok(doc) = self.host.doc(handle) else {
            return;
        };
        let symbols = &self.symbols;
        for s in self.sessions.values_mut() {
            for entry in s.docs.values_mut() {
                if entry.handle == handle {
                    match entry.circuit.as_mut() {
                        Some(state) => state.apply_change(doc, symbols, change),
                        None => entry.circuit = Some(CircuitState::new(doc, symbols)),
                    }
                }
            }
        }
    }

    fn context(
        &mut self,
        session: SessionId,
        t: Target,
        a: &ContextArgs,
    ) -> Result<Output, AgentError> {
        let doc = self.host.doc(t.handle)?;
        let symbols = &self.symbols;
        let session_state = self
            .sessions
            .get_mut(&session)
            .expect("target checked session");
        let frozen = match edit_delta::prepare_context(&session_state.edit_deltas, t.doc_id, a) {
            None => None,
            Some(prepared) => Some(prepared?),
        };
        let entry = session_state
            .docs
            .get_mut(&t.doc_id)
            .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))?;
        let Some(mut frozen) = frozen else {
            let state = entry
                .circuit
                .get_or_insert_with(|| CircuitState::new(doc, symbols));
            state.ensure_current(doc, symbols);
            return context::run(t.doc_id, a, doc, symbols, state).map(Output::Context);
        };
        // CD14, CK10: frozen pages take their share first; live views render in the rest.
        let reserved = frozen.plan(t.doc_id);
        let live_indices = frozen.live_indices();
        let live = if live_indices.is_empty() {
            Vec::new()
        } else {
            let state = entry
                .circuit
                .get_or_insert_with(|| CircuitState::new(doc, symbols));
            state.ensure_current(doc, symbols);
            let live_args = frozen.live_args(a);
            context::run_reserved(t.doc_id, &live_args, doc, symbols, state, reserved)
                .map_err(|e| remap_view_index(e, &live_indices))?
                .views
        };
        frozen
            .assemble(t.doc_id, doc.revision(), live)
            .map(Output::Context)
    }

    fn open(&mut self, session: SessionId, a: &OpenArgs) -> Response {
        let canon = match self.policy.roots().resolve_read(&a.path) {
            Ok(path) => path,
            Err(e) => return failure(None, None, e),
        };
        if let Err(e) = self.check_open_capacity(session) {
            return failure(None, None, e);
        }
        let doc = match files::open_doc(&canon) {
            Ok(doc) => doc,
            Err(e) => return failure(None, None, e),
        };
        let display = files::display_path(&canon);
        match self.adopt(session, doc, Some(canon)) {
            Ok((doc_id, revision)) => success(
                Some(doc_id),
                Some(revision),
                Output::Document(DocInfo {
                    path: Some(display),
                    dirty: false,
                }),
            ),
            Err(e) => failure(None, None, e),
        }
    }

    fn save(&mut self, session: SessionId, t: Target, a: &SaveArgs) -> Result<Output, AgentError> {
        let stored_path = self
            .session(session)
            .docs
            .get(&t.doc_id)
            .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))?
            .path
            .clone();
        let target = match (&a.path, stored_path.as_deref()) {
            (Some(raw), _) => self.policy.roots().resolve_write(raw)?,
            (None, Some(stored)) => self.policy.roots().resolve_write_stored(stored)?,
            (None, None) => {
                return Err(AgentError::with_message(
                    ErrorKind::SchemaViolation {
                        path: "/params/path".into(),
                    },
                    "untitled document requires `path`",
                ));
            }
        };
        let effect = if target.exists {
            GuardedEffect::OverwriteFile {
                doc_id: t.doc_id,
                revision: t.revision,
                path: target.path.clone(),
            }
        } else {
            GuardedEffect::WriteFile {
                doc_id: t.doc_id,
                revision: t.revision,
                path: target.path.clone(),
            }
        };
        let policy = &self.policy;
        let grant = self
            .sessions
            .get_mut(&session)
            .expect("handle checked the session")
            .approvals
            .verify(policy, &effect, a.approval.as_ref())?;
        files::save_doc(self.host.doc(t.handle)?, &target.path)?;
        let s = self.session_mut(session);
        s.approvals.consume(grant);
        let entry = s
            .docs
            .get_mut(&t.doc_id)
            .expect("target checked the document");
        entry.path = Some(target.path.clone());
        entry.saved_revision = t.revision;
        Ok(Output::Saved(SaveResult {
            path: files::display_path(&target.path),
            saved_revision: t.revision,
        }))
    }

    fn close(
        &mut self,
        session: SessionId,
        t: Target,
        a: &CloseArgs,
    ) -> Result<Output, AgentError> {
        let saved_revision = self
            .session(session)
            .docs
            .get(&t.doc_id)
            .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))?
            .saved_revision;
        let dirty = t.revision != saved_revision;
        let mut grant = None;
        if dirty {
            // Discarding unsaved changes is tier 3 (AD7, AINV9). `discard_unsaved: true` is
            // always required regardless of tier policy, and then policy approval is verified.
            let effect = GuardedEffect::DiscardUnsaved {
                doc_id: t.doc_id,
                revision: t.revision,
            };
            let policy = &self.policy;
            let approvals = &mut self
                .sessions
                .get_mut(&session)
                .expect("handle checked the session")
                .approvals;
            if !a.discard_unsaved {
                return Err(approvals.require(policy, &effect));
            }
            grant = approvals.verify(policy, &effect, a.approval.as_ref())?;
        }
        self.host.remove(t.handle)?;
        let s = self.session_mut(session);
        s.approvals.consume(grant);
        s.docs.remove(&t.doc_id);
        s.edit_deltas.remove_doc(t.doc_id);
        s.jobs.cancel_document(t.handle);
        s.job_targets.retain(|_, h| *h != t.handle);
        s.sim_runs.retain(|_, r| r.doc_id != t.doc_id);
        Ok(Output::Closed(CloseResult { discarded: dirty }))
    }

    fn sim_run(
        &mut self,
        session: SessionId,
        t: Target,
        a: &SimRunArgs,
        cx: &mut CallContext<'_>,
    ) -> Result<Output, AgentError> {
        let prepared = sim::prepare_sim_run(self.host.doc(t.handle)?, &self.symbols, a)?;
        let engine = prepared.engine;
        let kind = prepared.kind;
        let signal_names = prepared.signal_names.clone();
        let result_slot = Arc::new(Mutex::new(None));
        let job_slot = Arc::clone(&result_slot);
        let initial_progress = Progress::new(0, Some(100), "percent").with_message("queued");
        let ngspice_startups = self.ngspice_startups.clone();
        let s = self.sessions.get_mut(&session).expect("checked session");
        let id = s.jobs.enqueue_on_doc_with_cancel(
            &self.host,
            t.handle,
            Some(initial_progress.clone()),
            cx.cancel,
            move |_fork| SimRunJob::new(prepared, job_slot, ngspice_startups),
        )?;
        s.sim_runs.insert(
            id,
            SimRunRecord {
                doc_id: t.doc_id,
                engine,
                kind,
                signal_names,
                result: result_slot,
            },
        );
        cx.report(initial_progress);
        Ok(Output::SimRun(s.jobs.status(id)?))
    }

    fn sim_results(
        &mut self,
        session: SessionId,
        t: Target,
        a: &SimResultsArgs,
    ) -> Result<Output, AgentError> {
        let s = self.session(session);
        let state = s.jobs.status(a.sim_run_id)?;
        let Some(record) = s.sim_runs.get(&a.sim_run_id) else {
            return Err(AgentError::with_message(
                ErrorKind::JobNotFound,
                "no simulation run has this id",
            ));
        };
        if record.doc_id != t.doc_id {
            return Err(AgentError::with_message(
                ErrorKind::JobNotFound,
                "no simulation run for this document has this id",
            ));
        }
        if state.state != JobPhase::Succeeded {
            return Err(AgentError::new(ErrorKind::SimNotReady {
                sim_run_id: a.sim_run_id,
                state: state.state,
            }));
        }
        let guard = record.result.lock().expect("sim result mutex not poisoned");
        let Some(sim_result) = guard.as_ref() else {
            return Err(AgentError::with_message(
                ErrorKind::Internal,
                "completed simulation run has no stored result",
            ));
        };
        sim::sim_results(a.sim_run_id, record, sim_result, a).map(Output::SimResults)
    }

    fn sim_measure(
        &mut self,
        session: SessionId,
        t: Target,
        a: &SimMeasureArgs,
    ) -> Result<Output, AgentError> {
        let s = self.session(session);
        let state = s.jobs.status(a.sim_run_id)?;
        let Some(record) = s.sim_runs.get(&a.sim_run_id) else {
            return Err(AgentError::with_message(
                ErrorKind::JobNotFound,
                "no simulation run has this id",
            ));
        };
        if record.doc_id != t.doc_id {
            return Err(AgentError::with_message(
                ErrorKind::JobNotFound,
                "no simulation run for this document has this id",
            ));
        }
        if state.state != JobPhase::Succeeded {
            return Err(AgentError::new(ErrorKind::SimNotReady {
                sim_run_id: a.sim_run_id,
                state: state.state,
            }));
        }
        let guard = record.result.lock().expect("sim result mutex not poisoned");
        let Some(sim_result) = guard.as_ref() else {
            return Err(AgentError::with_message(
                ErrorKind::Internal,
                "completed simulation run has no stored result",
            ));
        };
        sim::sim_measure(a.sim_run_id, sim_result, a).map(Output::SimMeasure)
    }

    fn request_status(&self, session: SessionId, a: &KeyArgs) -> RequestStatus {
        match self.session(session).cache.get(&a.idempotency_key) {
            None => RequestStatus::NotRun,
            Some(entry) => match entry.response.outcome() {
                Ok(_) => {
                    let revision = entry
                        .response
                        .revision()
                        .expect("a keyed operation's success belongs to a document");
                    RequestStatus::Applied(
                        StoredResponse::new(entry.op, revision, entry.response.clone())
                            .expect("only keyed successes are stored"),
                    )
                }
                Err(error) => RequestStatus::Failed {
                    error: error.clone(),
                },
            },
        }
    }
}

impl AgentService<HeadlessHost> {
    /// A headless service with no configured roots (every file path is `path_outside_root`) and
    /// the built-in symbol library (A1 to A3).
    pub fn headless() -> Self {
        Self::new(HeadlessHost::new(), Policy::default())
    }

    /// A headless service with `roots` under the AQ4 default policy (tiers 1 and 2 allowed;
    /// tier 3 requires an echoed approval digest).
    pub fn headless_with_roots(roots: Roots) -> Self {
        Self::new(HeadlessHost::new(), Policy::headless(roots))
    }
}

/// The idempotency identity of a request: a 64-bit FxHash of its canonical envelope
/// (`Request::to_json`), which both wire forms decode to (section 11.2).
fn request_hash(req: &Request) -> u64 {
    let mut h = FxHasher::default();
    h.write(b"omnia.agent/1 request");
    h.write(req.to_json().as_bytes());
    h.finish()
}

fn respond(
    doc_id: Option<DocId>,
    revision: Option<u64>,
    outcome: Result<Output, AgentError>,
) -> Response {
    Response::new(doc_id, revision, outcome)
        .expect("a document's result is answered with its doc_id and revision")
}

/// The fixed bytes an edit response takes around its `circuit` field. `preview` and `apply`
/// reserve the larger of their two envelopes, so the same edit pages identically whichever of
/// them builds the frozen delta (`CD14`, `AINV2`).
fn delta_envelope_len(
    t: Target,
    preview_id: PreviewId,
    change: &ChangeDto,
    diff: &Diff,
    forecast_revision: u64,
) -> usize {
    let preview = Response::new(
        Some(t.doc_id),
        Some(t.revision),
        Ok(Output::Preview(PreviewResult {
            preview_id,
            base_revision: t.revision,
            change: change.clone(),
            diff: diff.clone(),
            circuit: None,
        })),
    )
    .expect("preview response is document-scoped")
    .to_json()
    .len();
    let apply = Response::new(
        Some(t.doc_id),
        Some(forecast_revision),
        Ok(Output::Applied(EditResult {
            change: change.clone(),
            diff: diff.clone(),
            circuit: None,
        })),
    )
    .expect("apply response is document-scoped")
    .to_json()
    .len();
    preview.max(apply)
}

/// Maps a `/params/views/<k>` error path from a live-only sub-request back to the view's index
/// in the original request (`CD14` composites).
fn remap_view_index(mut err: AgentError, live: &[usize]) -> AgentError {
    if let ErrorKind::SchemaViolation { path } = &mut err.kind
        && let Some(rest) = path.strip_prefix("/params/views/")
    {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if let Ok(k) = rest[..digits].parse::<usize>()
            && let Some(&original) = live.get(k)
        {
            *path = format!("/params/views/{original}{}", &rest[digits..]);
        }
    }
    err
}

fn success(doc_id: Option<DocId>, revision: Option<u64>, output: Output) -> Response {
    respond(doc_id, revision, Ok(output))
}

fn failure(doc_id: Option<DocId>, revision: Option<u64>, error: AgentError) -> Response {
    respond(doc_id, revision, Err(error))
}

/// The pointer of an envelope-space error in the arguments form: `/params/x` becomes `/x` and
/// `/params` the whole document, `""`.
fn arguments_error(error: &AgentError) -> AgentError {
    let mut error = error.clone();
    if let ErrorKind::SchemaViolation { path } = &mut error.kind {
        if path == "/params" {
            path.clear();
        } else if let Some(rest) = path.strip_prefix("/params/") {
            *path = format!("/{rest}");
        }
    }
    error
}

/// `response` as the answer to a request in `form` (section 9.1): in the arguments form, the
/// pointer of a `schema_violation` drops the envelope's leading `/params`, also inside a
/// `request_status` that reports a failure. Everything else is unchanged.
pub fn in_form(response: Response, form: Form) -> Response {
    if form == Form::Envelope {
        return response;
    }
    let outcome = match response.outcome() {
        Err(error) => Err(arguments_error(error)),
        Ok(Output::RequestStatus(RequestStatus::Failed { error })) => {
            Ok(Output::RequestStatus(RequestStatus::Failed {
                error: arguments_error(error),
            }))
        }
        Ok(_) => return response,
    };
    respond(response.doc_id(), response.revision(), outcome)
        .with_warnings(response.warnings().to_vec())
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeSet,
        path::{Path, PathBuf},
        sync::OnceLock,
    };

    use omnia_doc::{
        Command, ItemId, Label, LabelId, Orient, PIN_LATTICE_NM, Params, Part, PartId, PlaceDef,
        Pt, Rect, TextField, Wire, WireId,
    };
    use proptest::{collection::vec, prelude::*};
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        ErrorCode,
        error::BlockerDto,
        schema::{
            Bounds, ChangeDto, EditOp, Include, InspectArgs, ItemRef, NetKey, NetsArgs, NoArgs,
            OrientName, PartRef, PinRef, Point, PreviewId, QueryArgs, QueryMode, TextFieldName,
            WireRef, validate::validate,
        },
    };

    const L: i32 = PIN_LATTICE_NM;
    const RESISTOR: &str = "Resistor-IEEE-Standard";
    const TEXTS: [&str; 3] = ["A", "B", "VCC"];
    const FIELDS: [TextField; 3] = [TextField::Designator, TextField::Value, TextField::Label];
    const CASES: u32 = 64;

    type Service = AgentService<HeadlessHost>;

    fn pt(x: i32, y: i32) -> Pt {
        Pt { x: x * L, y: y * L }
    }

    fn p(x: i32, y: i32) -> Point {
        Point(pt(x, y))
    }

    // ---- responses checked against the committed schemas ----

    /// The committed `<op>.response.json` files (A1.3), read from disk.
    fn committed(op: OpName) -> &'static Value {
        static FILES: OnceLock<BTreeMap<OpName, Value>> = OnceLock::new();
        FILES
            .get_or_init(|| {
                let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema");
                OpName::ALL
                    .iter()
                    .filter(|&&op| crate::catalog::spec(op).available)
                    .map(|&op| {
                        let path = dir.join(format!("{op}.response.json"));
                        let text = std::fs::read_to_string(&path)
                            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                        (op, serde_json::from_str(&text).unwrap())
                    })
                    .collect()
            })
            .get(&op)
            .unwrap_or_else(|| panic!("no committed schema for {op}"))
    }

    /// Validates a produced response against its committed schema with the test-only
    /// validator, decodes it back, and returns its bytes.
    fn checked(op: OpName, r: &Response) -> String {
        let json = r.to_json();
        let value: Value = serde_json::from_str(&json).unwrap();
        validate(committed(op), &value)
            .unwrap_or_else(|v| panic!("{op} off schema: {v:?}\n{json}"));
        assert_eq!(&Response::from_slice(op, json.as_bytes()).unwrap(), r);
        json
    }

    fn send(svc: &mut Service, s: SessionId, req: &Request) -> Response {
        let r = svc.handle(s, req);
        checked(req.op().name(), &r);
        r
    }

    /// Decodes an envelope written as JSON, as `omnia call` would, and sends it.
    fn call(svc: &mut Service, s: SessionId, request: Value) -> Response {
        let text = request.to_string();
        let req = Request::from_slice(text.as_bytes()).unwrap_or_else(|e| panic!("{text}: {e}"));
        send(svc, s, &req)
    }

    fn result(r: &Response) -> &Output {
        match r.outcome() {
            Ok(o) => o,
            Err(e) => panic!("{e}"),
        }
    }

    fn error(r: &Response) -> &AgentError {
        match r.outcome() {
            Err(e) => e,
            Ok(_) => panic!("expected an error: {}", r.to_json()),
        }
    }

    fn doc(svc: &Service, s: SessionId, d: DocId) -> &Doc {
        svc.document(s, d).unwrap()
    }

    fn new_doc(svc: &mut Service, s: SessionId) -> DocId {
        call(svc, s, json!({"op": "new", "params": {}}))
            .doc_id()
            .unwrap()
    }

    fn edit(d: DocId, expected_revision: u64, operations: &[EditOp]) -> EditArgs {
        EditArgs {
            doc_id: d,
            expected_revision,
            operations: operations.to_vec(),
            circuit: None,
        }
    }

    fn preview_req(d: DocId, rev: u64, ops: &[EditOp]) -> Request {
        Request::new(Operation::Preview(edit(d, rev, ops)), None).unwrap()
    }

    fn validate_req(d: DocId, rev: u64, ops: &[EditOp]) -> Request {
        Request::new(Operation::Validate(edit(d, rev, ops)), None).unwrap()
    }

    fn apply_req(
        d: DocId,
        rev: u64,
        ops: &[EditOp],
        preview_id: Option<PreviewId>,
        key: Option<&str>,
    ) -> Request {
        let args = ApplyArgs {
            doc_id: d,
            expected_revision: rev,
            operations: ops.to_vec(),
            preview_id,
            circuit: None,
        };
        Request::new(Operation::Apply(args), key.map(str::to_owned)).unwrap()
    }

    fn step_req(step: Step, d: DocId, rev: u64, key: Option<&str>) -> Request {
        let args = RevArgs {
            doc_id: d,
            expected_revision: rev,
        };
        let op = match step {
            Step::Undo => Operation::Undo(args),
            Step::Redo => Operation::Redo(args),
        };
        Request::new(op, key.map(str::to_owned)).unwrap()
    }

    fn status_req(key: &str) -> Request {
        Request::new(
            Operation::RequestStatus(KeyArgs {
                idempotency_key: key.to_owned(),
            }),
            None,
        )
        .unwrap()
    }

    fn place(symbol: &str, at: Point, orient: Orient, designator: &str) -> EditOp {
        EditOp::PlacePart {
            symbol: symbol.to_owned(),
            at,
            orient: OrientName(orient),
            designator: designator.to_owned(),
            value: "10k".to_owned(),
        }
    }

    fn label_op(x: i32, y: i32, text: &str) -> EditOp {
        EditOp::AddLabel {
            at: p(x, y),
            text: text.to_owned(),
        }
    }

    /// The document and its history, to show a request changed neither (AINV3, AINV4).
    struct Snapshot {
        doc: Doc,
        cursor: u64,
        can_undo: bool,
        can_redo: bool,
    }

    fn snapshot(d: &Doc) -> Snapshot {
        Snapshot {
            doc: d.fork(),
            cursor: d.history_cursor(),
            can_undo: d.can_undo(),
            can_redo: d.can_redo(),
        }
    }

    fn assert_unchanged(d: &Doc, s: &Snapshot) {
        assert!(d == &s.doc, "the document changed");
        assert_eq!(d.history_cursor(), s.cursor, "the history moved");
        assert_eq!((d.can_undo(), d.can_redo()), (s.can_undo, s.can_redo));
    }

    /// Two resistors side by side at revision 1: `part:0` with pins at `[-4, 0]` and `[4, 0]`,
    /// `part:1` with pins at `[8, 0]` and `[16, 0]` (lattice units).
    fn two_resistors() -> (Service, SessionId, DocId) {
        let mut svc = Service::headless();
        let s = svc.open_session();
        let d = new_doc(&mut svc, s);
        let ops = [
            place(RESISTOR, p(0, 0), Orient::IDENTITY, "R1"),
            place(RESISTOR, p(12, 0), Orient::IDENTITY, "R2"),
        ];
        let r = send(&mut svc, s, &apply_req(d, 0, &ops, None, None));
        assert_eq!(r.revision(), Some(1));
        let doc = doc(&svc, s, d);
        assert_eq!(doc.pins(PartId(0)).unwrap(), &[pt(-4, 0), pt(4, 0)]);
        assert_eq!(doc.pins(PartId(1)).unwrap(), &[pt(8, 0), pt(16, 0)]);
        (svc, s, d)
    }

    fn wire_between_resistors() -> EditOp {
        EditOp::AddWires {
            wires: vec![[p(4, 0), p(8, 0)]],
        }
    }

    // ---- ATC-edit-01 to ATC-edit-06 ----

    #[test]
    fn atc_edit_01_preview_apply_with_the_preview_id_then_undo() {
        let (mut svc, s, d) = two_resistors();
        let original = doc(&svc, s, d).fork();
        let wire = [wire_between_resistors()];
        let pv = send(&mut svc, s, &preview_req(d, 1, &wire));
        let Output::Preview(preview) = result(&pv).clone() else {
            panic!("a preview result");
        };
        assert_eq!(pv.revision(), Some(1), "a preview leaves the revision");
        assert_eq!(preview.base_revision, 1);
        assert_eq!(preview.change.revision, 2);
        assert_eq!(preview.change.added, vec![ItemRef(ItemId::Wire(WireId(0)))]);
        assert!(preview.change.nets_changed);
        assert!(doc(&svc, s, d) == &original, "AINV3");

        let ap = send(
            &mut svc,
            s,
            &apply_req(d, 1, &wire, Some(preview.preview_id), Some("k1")),
        );
        let Output::Applied(applied) = result(&ap) else {
            panic!("an apply result");
        };
        assert_eq!(
            applied.change, preview.change,
            "apply returns the previewed change"
        );
        assert_eq!(applied.diff, preview.diff);
        assert_eq!(ap.revision(), Some(2));

        // One net joins the two pins.
        let nets = call(
            &mut svc,
            s,
            json!({"op": "nets", "params": {"doc_id": "d1", "wire": "wire:0"}}),
        );
        let Output::Nets(nets) = result(&nets) else {
            panic!("a nets result");
        };
        assert_eq!(nets.nets.len(), 1);
        let pin = |part, pin| PinRef {
            part: PartRef(part),
            pin,
        };
        assert_eq!(nets.nets[0].pins, vec![pin(0, 1), pin(1, 0)]);
        assert_eq!(nets.nets[0].wires, vec![WireRef(0)]);
        assert_eq!(
            nets.nets[0].key,
            NetKey::Pin {
                part: PartRef(0),
                pin: 1
            }
        );

        let undo = send(&mut svc, s, &step_req(Step::Undo, d, 2, None));
        let Output::Change(undone) = result(&undo) else {
            panic!("an undo result");
        };
        assert_eq!(undone.change.revision, 3);
        assert_eq!(undone.change.removed, preview.change.added);
        assert!(
            doc(&svc, s, d).content_eq(&original),
            "undo restores the content"
        );
    }

    #[test]
    fn atc_edit_02_an_old_expected_revision_is_stale() {
        let (mut svc, s, d) = two_resistors();
        let before = snapshot(doc(&svc, s, d));
        let r = send(
            &mut svc,
            s,
            &apply_req(d, 0, &[wire_between_resistors()], None, None),
        );
        assert_eq!(
            error(&r).kind,
            ErrorKind::StaleRevision {
                expected: 0,
                actual: 1
            }
        );
        assert!(error(&r).retryable());
        assert_eq!((r.doc_id(), r.revision()), (Some(d), Some(1)));
        let json = r.to_json();
        let expected = concat!(
            r#""code":"stale_revision","message":"expected revision 0, document is at 1","#,
            r#""retryable":true,"details":{"expected":0,"actual":1}"#
        );
        assert!(json.contains(expected), "{json}");
        assert_unchanged(doc(&svc, s, d), &before);
    }

    #[test]
    fn atc_edit_03_the_same_key_twice_is_byte_identical_in_both_forms() {
        let (mut svc, s, d) = two_resistors();
        let ops = serde_json::to_value([wire_between_resistors()]).unwrap();
        let envelope = json!({
            "op": "apply",
            "params": {"doc_id": "d1", "expected_revision": 1, "operations": ops},
            "idempotency_key": "wire-1",
        })
        .to_string();
        let arguments = json!({
            "doc_id": "d1", "expected_revision": 1, "operations": ops,
            "idempotency_key": "wire-1",
        })
        .to_string();
        let a = Request::from_slice(envelope.as_bytes()).unwrap();
        let b = Request::from_arguments(OpName::Apply, arguments.as_bytes()).unwrap();
        assert_eq!(a, b, "both forms give the same request");

        let first = send(&mut svc, s, &a);
        assert!(first.outcome().is_ok());
        let after_first = snapshot(doc(&svc, s, d));
        assert_eq!(after_first.doc.revision(), 2);
        let second = svc.handle_in(s, &b, Form::Arguments);
        let third = send(&mut svc, s, &a);
        assert_eq!(second.to_json(), first.to_json(), "byte-identical");
        assert_eq!(third.to_json(), first.to_json());
        assert_unchanged(doc(&svc, s, d), &after_first);
        assert_eq!(doc(&svc, s, d).wires().count(), 1, "applied once");
    }

    #[test]
    fn atc_edit_04_a_missing_item_in_the_third_operation_refuses_the_batch() {
        let (mut svc, s, d) = two_resistors();
        let before = snapshot(doc(&svc, s, d));
        let ops = [
            label_op(0, 6, "A"),
            wire_between_resistors(),
            EditOp::Move {
                items: vec![ItemRef(ItemId::Part(PartId(99)))],
                delta: p(1, 0),
                invert_follow: false,
            },
        ];
        let r = send(&mut svc, s, &apply_req(d, 1, &ops, None, None));
        assert_eq!(
            error(&r).kind,
            ErrorKind::MissingItem {
                item: ItemRef(ItemId::Part(PartId(99)))
            }
        );
        assert_unchanged(doc(&svc, s, d), &before);
        // No undo step: the next undo is the placement's.
        let undo = send(&mut svc, s, &step_req(Step::Undo, d, 1, None));
        let Output::Change(c) = result(&undo) else {
            panic!("an undo result");
        };
        assert_eq!(c.change.removed.len(), 2, "the two resistors");
    }

    #[test]
    fn atc_edit_05_a_preview_id_from_other_operations_is_a_mismatch() {
        let (mut svc, s, d) = two_resistors();
        let a = [wire_between_resistors()];
        let b = [label_op(0, 6, "A")];
        let pv = send(&mut svc, s, &preview_req(d, 1, &a));
        let Output::Preview(preview) = result(&pv).clone() else {
            panic!("a preview result");
        };
        let before = snapshot(doc(&svc, s, d));
        let r = send(
            &mut svc,
            s,
            &apply_req(d, 1, &b, Some(preview.preview_id), None),
        );
        assert_eq!(error(&r).code(), ErrorCode::PreviewMismatch);
        assert_unchanged(doc(&svc, s, d), &before);
        // The preview's own operations still apply with it.
        let ok = send(
            &mut svc,
            s,
            &apply_req(d, 1, &a, Some(preview.preview_id), None),
        );
        assert!(ok.outcome().is_ok());
    }

    #[test]
    fn atc_edit_06_a_persons_edit_between_apply_and_undo_makes_the_undo_stale() {
        let (mut svc, s, d) = two_resistors();
        let ap = send(
            &mut svc,
            s,
            &apply_req(d, 1, &[wire_between_resistors()], None, None),
        );
        assert_eq!(ap.revision(), Some(2));
        // The person adds a label through the host, as the app would (A4).
        let h = svc.doc_handle(s, d).unwrap();
        let label = Command::AddLabel(Label {
            at: pt(0, 8),
            text: "P".into(),
        });
        svc.host_mut().apply(h, label).unwrap().unwrap();
        let before = snapshot(doc(&svc, s, d));
        let undo = send(&mut svc, s, &step_req(Step::Undo, d, 2, None));
        assert_eq!(
            error(&undo).kind,
            ErrorKind::StaleRevision {
                expected: 2,
                actual: 3
            }
        );
        assert_unchanged(doc(&svc, s, d), &before);
        assert_eq!(
            doc(&svc, s, d).labels().count(),
            1,
            "the person's edit stays"
        );
    }

    // ---- other service rules ----

    #[test]
    fn request_status_reports_not_run_applied_and_failed() {
        let (mut svc, s, d) = two_resistors();
        let status = |svc: &mut Service, key: &str| {
            let r = send(svc, s, &status_req(key));
            assert_eq!((r.doc_id(), r.revision()), (None, None));
            let Output::RequestStatus(status) = result(&r).clone() else {
                panic!("a status result");
            };
            status
        };
        assert_eq!(status(&mut svc, "k"), RequestStatus::NotRun);

        let applied = send(
            &mut svc,
            s,
            &apply_req(d, 1, &[label_op(0, 6, "A")], None, Some("k")),
        );
        let RequestStatus::Applied(stored) = status(&mut svc, "k") else {
            panic!("applied");
        };
        assert_eq!(stored.op(), OpName::Apply);
        assert_eq!(stored.revision(), 2);
        assert_eq!(stored.response().to_json(), applied.to_json());

        // A non-retryable failure is stored and reported.
        let missing = EditOp::Delete {
            items: vec![ItemRef(ItemId::Label(LabelId(42)))],
            with_wires: false,
        };
        let failed = send(&mut svc, s, &apply_req(d, 2, &[missing], None, Some("m")));
        assert_eq!(error(&failed).code(), ErrorCode::MissingItem);
        assert_eq!(
            status(&mut svc, "m"),
            RequestStatus::Failed {
                error: error(&failed).clone()
            }
        );

        // A retryable failure is not: it applied nothing and invites a retry with the key.
        let stale = send(&mut svc, s, &step_req(Step::Undo, d, 1, Some("u")));
        assert_eq!(error(&stale).code(), ErrorCode::StaleRevision);
        assert_eq!(status(&mut svc, "u"), RequestStatus::NotRun);
        let retried = send(&mut svc, s, &step_req(Step::Undo, d, 2, Some("u")));
        assert!(retried.outcome().is_ok());
        let RequestStatus::Applied(stored) = status(&mut svc, "u") else {
            panic!("applied");
        };
        assert_eq!(stored.op(), OpName::Undo);
        assert_eq!(stored.revision(), 3);
    }

    #[test]
    fn the_same_key_with_another_request_is_a_conflict() {
        let (mut svc, s, d) = two_resistors();
        let first = send(
            &mut svc,
            s,
            &apply_req(d, 1, &[label_op(0, 6, "A")], None, Some("k")),
        );
        assert!(first.outcome().is_ok());
        let before = snapshot(doc(&svc, s, d));
        for other in [
            apply_req(d, 2, &[label_op(0, 6, "A")], None, Some("k")),
            apply_req(d, 1, &[label_op(0, 7, "A")], None, Some("k")),
            step_req(Step::Undo, d, 2, Some("k")),
        ] {
            let r = send(&mut svc, s, &other);
            assert_eq!(error(&r).code(), ErrorCode::IdempotencyConflict);
            assert_eq!((r.doc_id(), r.revision()), (None, None));
            assert_unchanged(doc(&svc, s, d), &before);
        }
        // Keys belong to a session.
        let other = svc.open_session();
        let d2 = new_doc(&mut svc, other);
        let r = send(
            &mut svc,
            other,
            &apply_req(d2, 0, &[label_op(0, 6, "A")], None, Some("k")),
        );
        assert!(r.outcome().is_ok());
    }

    #[test]
    fn the_idempotency_cache_keeps_the_newest_ak5_entries() {
        let mut svc = Service::headless();
        let s = svc.open_session();
        let d = new_doc(&mut svc, s);
        let n = u64::from(IDEMPOTENCY_CACHE_ENTRIES);
        for i in 0..=n {
            let key = format!("k{i}");
            let r = send(
                &mut svc,
                s,
                &apply_req(d, i, &[label_op(0, 0, "A")], None, Some(&key)),
            );
            assert!(r.outcome().is_ok());
        }
        assert_eq!(
            svc.session(s).cache.len(),
            IDEMPOTENCY_CACHE_ENTRIES as usize
        );
        let not_run = send(&mut svc, s, &status_req("k0"));
        assert_eq!(
            result(&not_run),
            &Output::RequestStatus(RequestStatus::NotRun),
            "the oldest entry is evicted first"
        );
        let kept = send(&mut svc, s, &status_req("k1"));
        assert!(matches!(
            result(&kept),
            Output::RequestStatus(RequestStatus::Applied(_))
        ));
        // A blind retry of the evicted request is still safe: its revision is stale.
        let retry = send(
            &mut svc,
            s,
            &apply_req(d, 0, &[label_op(0, 0, "A")], None, Some("k0")),
        );
        assert_eq!(error(&retry).code(), ErrorCode::StaleRevision);
        assert_eq!(doc(&svc, s, d).revision(), n + 1);
    }

    #[test]
    fn new_is_limited_to_ak6_documents_and_doc_ids_are_never_reused() {
        let mut svc = Service::headless();
        let s = svc.open_session();
        let ids: Vec<DocId> = (0..MAX_OPEN_DOCUMENTS)
            .map(|_| new_doc(&mut svc, s))
            .collect();
        assert_eq!(ids, (1..=8).map(DocId).collect::<Vec<_>>());
        let r = call(&mut svc, s, json!({"op": "new", "params": {}}));
        assert_eq!(
            error(&r).kind,
            ErrorKind::LimitExceeded {
                limit: Limit::OpenDocuments,
                value: 9
            }
        );
        let closed = call(
            &mut svc,
            s,
            json!({"op": "close", "params": {"doc_id": "d3"}}),
        );
        assert_eq!(
            result(&closed),
            &Output::Closed(CloseResult { discarded: false })
        );
        assert_eq!(
            (closed.doc_id(), closed.revision()),
            (Some(DocId(3)), Some(0))
        );
        assert_eq!(new_doc(&mut svc, s), DocId(9), "d3 is not reused");
        let gone = call(
            &mut svc,
            s,
            json!({"op": "inspect", "params": {"doc_id": "d3", "include": ["summary"]}}),
        );
        assert_eq!(error(&gone).code(), ErrorCode::DocumentNotFound);
        assert_eq!((gone.doc_id(), gone.revision()), (None, None));
        assert!(svc.close_session(s));
        assert!(
            svc.host().is_empty(),
            "closing a session drops its documents"
        );
        assert!(!svc.close_session(s));
    }

    #[test]
    fn ainv9_close_dirty_document_requires_discard_flag_and_matching_approval() {
        let (mut svc, s, d) = two_resistors();
        let before = snapshot(doc(&svc, s, d));

        // 1. Without discard_unsaved -> ApprovalRequired (tier 3, discard_unsaved); doc stays open.
        let r1 = call(
            &mut svc,
            s,
            json!({"op": "close", "params": {"doc_id": "d1"}}),
        );
        let ErrorKind::ApprovalRequired {
            approval_id,
            tier,
            effect,
            effect_digest,
        } = error(&r1).kind.clone()
        else {
            panic!("expected approval_required: {}", r1.to_json());
        };
        assert_eq!(tier, 3);
        assert_eq!(effect, crate::error::Effect::DiscardUnsaved);
        assert_eq!((r1.doc_id(), r1.revision()), (Some(d), Some(1)));
        assert_unchanged(doc(&svc, s, d), &before);

        // 2. Echoing approval WITHOUT discard_unsaved: true is still refused (AINV9).
        let r2 = call(
            &mut svc,
            s,
            json!({
                "op": "close",
                "params": {
                    "doc_id": "d1",
                    "approval": {
                        "approval_id": approval_id,
                        "effect_digest": effect_digest,
                    }
                }
            }),
        );
        assert_eq!(error(&r2).code(), ErrorCode::ApprovalRequired);
        assert_unchanged(doc(&svc, s, d), &before);

        // 3. discard_unsaved: true without approval -> same ApprovalRequired challenge (AINV5).
        let r3 = call(
            &mut svc,
            s,
            json!({"op": "close", "params": {"doc_id": "d1", "discard_unsaved": true}}),
        );
        assert_eq!(r3.to_json(), r1.to_json());

        // 4. Wrong digest -> refused; doc stays open.
        let r4 = call(
            &mut svc,
            s,
            json!({
                "op": "close",
                "params": {
                    "doc_id": "d1",
                    "discard_unsaved": true,
                    "approval": {
                        "approval_id": approval_id,
                        "effect_digest": "ed-0000000000000000",
                    }
                }
            }),
        );
        assert_eq!(error(&r4).code(), ErrorCode::ApprovalRequired);
        assert_unchanged(doc(&svc, s, d), &before);

        // 5. Editing the document invalidates the old revision's digest (AINV9).
        send(
            &mut svc,
            s,
            &apply_req(d, 1, &[label_op(0, 4, "E")], None, None),
        );
        let stale_echo = call(
            &mut svc,
            s,
            json!({
                "op": "close",
                "params": {
                    "doc_id": "d1",
                    "discard_unsaved": true,
                    "approval": {
                        "approval_id": approval_id,
                        "effect_digest": effect_digest,
                    }
                }
            }),
        );
        let ErrorKind::ApprovalRequired {
            approval_id: new_id,
            effect_digest: new_digest,
            ..
        } = error(&stale_echo).kind.clone()
        else {
            panic!("expected fresh approval_required for revision 2");
        };
        assert_ne!(new_digest, effect_digest);

        // 6. Echoing the current revision's digest with discard_unsaved: true succeeds.
        let closed = call(
            &mut svc,
            s,
            json!({
                "op": "close",
                "params": {
                    "doc_id": "d1",
                    "discard_unsaved": true,
                    "approval": {
                        "approval_id": new_id,
                        "effect_digest": new_digest,
                    }
                }
            }),
        );
        assert_eq!(
            result(&closed),
            &Output::Closed(CloseResult { discarded: true })
        );
        assert_eq!((closed.doc_id(), closed.revision()), (Some(d), Some(2)));
        assert!(svc.document(s, d).is_none());
    }

    #[test]
    fn atc_save_01_and_ainv9_save_new_then_overwrite_with_echoed_digest_and_idempotency() {
        let root_dir =
            std::env::temp_dir().join(format!("omnia-agent-atc-save-01-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root_dir);
        std::fs::create_dir_all(&root_dir).unwrap();

        let roots = Roots::new([&root_dir]).unwrap();
        let mut svc = Service::headless_with_roots(roots);
        let s = svc.open_session();
        let d = new_doc(&mut svc, s);

        // Untitled save without path -> schema_violation at /params/path (and /path in Arguments).
        let no_path = call(
            &mut svc,
            s,
            json!({"op": "save", "params": {"doc_id": "d1"}}),
        );
        assert_eq!(
            error(&no_path).kind,
            ErrorKind::SchemaViolation {
                path: "/params/path".into()
            }
        );
        let no_path_args = in_form(no_path, Form::Arguments);
        assert_eq!(
            error(&no_path_args).kind,
            ErrorKind::SchemaViolation {
                path: "/path".into()
            }
        );

        // Add two resistors and save to a new file (tier 2, allowed headless).
        let ops = [
            place(RESISTOR, p(0, 0), Orient::IDENTITY, "R1"),
            place(RESISTOR, p(12, 0), Orient::IDENTITY, "R2"),
        ];
        send(&mut svc, s, &apply_req(d, 0, &ops, None, None));
        let saved_new = call(
            &mut svc,
            s,
            json!({"op": "save", "params": {"doc_id": "d1", "path": "amp.ron"}}),
        );
        let Output::Saved(info) = result(&saved_new).clone() else {
            panic!("expected SaveResult");
        };
        assert_eq!(info.saved_revision, 1);
        assert_eq!(
            (saved_new.doc_id(), saved_new.revision()),
            (Some(d), Some(1))
        );
        let disk_v1 = std::fs::read(root_dir.join("amp.ron")).unwrap();

        // Now edit the document (revision 2) and overwrite amp.ron using an idempotency key.
        send(
            &mut svc,
            s,
            &apply_req(d, 1, &[wire_between_resistors()], None, None),
        );

        // 1. Overwrite without approval -> approval_required (retryable, so NOT cached under k).
        let req_unapproved = json!({
            "op": "save",
            "params": {"doc_id": "d1"},
            "idempotency_key": "save-v2",
        });
        let r_req = call(&mut svc, s, req_unapproved);
        let ErrorKind::ApprovalRequired {
            approval_id,
            tier,
            effect,
            effect_digest,
        } = error(&r_req).kind.clone()
        else {
            panic!("expected approval_required: {}", r_req.to_json());
        };
        assert_eq!(tier, 3);
        assert_eq!(effect, crate::error::Effect::OverwriteFile);
        assert!(error(&r_req).retryable());
        // Disk file still holds v1 untouched (AINV9).
        assert_eq!(std::fs::read(root_dir.join("amp.ron")).unwrap(), disk_v1);
        // Retryable approval_required was NOT cached under `save-v2`.
        let st = send(&mut svc, s, &status_req("save-v2"));
        assert_eq!(result(&st), &Output::RequestStatus(RequestStatus::NotRun));

        // 2. Retry with matching approval and the same idempotency key -> succeeds & caches.
        let req_approved = json!({
            "op": "save",
            "params": {
                "doc_id": "d1",
                "approval": {
                    "approval_id": approval_id,
                    "effect_digest": effect_digest,
                }
            },
            "idempotency_key": "save-v2",
        });
        let saved_v2 = call(&mut svc, s, req_approved.clone());
        let Output::Saved(info2) = result(&saved_v2).clone() else {
            panic!("expected SaveResult");
        };
        assert_eq!(info2.saved_revision, 2);
        assert_eq!(info2.path, info.path);

        // Replay with same key returns byte-identical response without needing a new grant.
        let replay = call(&mut svc, s, req_approved);
        assert_eq!(replay.to_json(), saved_v2.to_json());

        // Document is now clean, so `close` succeeds without discard_unsaved or approval.
        let closed = call(
            &mut svc,
            s,
            json!({"op": "close", "params": {"doc_id": "d1"}}),
        );
        assert_eq!(
            result(&closed),
            &Output::Closed(CloseResult { discarded: false })
        );

        // Re-open the saved file and verify content, revision and summary match.
        let opened = call(
            &mut svc,
            s,
            json!({"op": "open", "params": {"path": "amp.ron"}}),
        );
        let d2 = opened.doc_id().unwrap();
        assert_eq!(opened.revision(), Some(2));
        let Output::Document(doc_info) = result(&opened) else {
            panic!("expected DocInfo");
        };
        assert!(!doc_info.dirty);
        assert_eq!(doc_info.path.as_deref(), Some(info.path.as_str()));
        let insp = call(
            &mut svc,
            s,
            json!({"op": "inspect", "params": {"doc_id": d2.to_string(), "include": ["summary"]}}),
        );
        let Output::Inspect(ir) = result(&insp) else {
            panic!("expected InspectResult");
        };
        let sum = ir.summary.unwrap();
        assert_eq!((sum.parts, sum.wires, sum.labels), (2, 1, 0));

        let _ = std::fs::remove_dir_all(&root_dir);
    }

    #[test]
    fn atc_path_01_service_refuses_outside_paths_without_reading() {
        let base =
            std::env::temp_dir().join(format!("omnia-agent-atc-path-01-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let secret = outside.join("x.ron");
        files::save_doc(&Doc::new(), &secret).unwrap();

        let roots = Roots::new([&root]).unwrap();
        let mut svc = Service::headless_with_roots(roots);
        let s = svc.open_session();
        let d = new_doc(&mut svc, s);

        let abs_secret = secret.to_string_lossy().into_owned();
        let mut paths = vec![
            "../x.ron".to_owned(),
            "..\\outside\\x.ron".to_owned(),
            abs_secret,
            "/etc/passwd".to_owned(),
            r"C:\Windows\win.ini".to_owned(),
        ];

        // Symlink/junction escaping root (must always run on both Unix and Windows).
        let link_dir = root.join("escape_dir");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &link_dir).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&outside, &link_dir).is_ok()
            || std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link_dir)
                .arg(&outside)
                .output()
                .is_ok_and(|out| out.status.success());
        assert!(linked, "escape link must be created for ATC-path-01");
        paths.push("escape_dir/x.ron".to_owned());
        paths.push("escape_dir\\x.ron".to_owned());

        let link_file = root.join("link.ron");
        #[cfg(unix)]
        let linked_file = std::os::unix::fs::symlink(&secret, &link_file).is_ok();
        #[cfg(windows)]
        let linked_file = std::os::windows::fs::symlink_file(&secret, &link_file).is_ok();
        if linked_file {
            paths.push("link.ron".to_owned());
        }

        for path in paths {
            let open_r = call(&mut svc, s, json!({"op": "open", "params": {"path": path}}));
            assert_eq!(
                error(&open_r).code(),
                ErrorCode::PathOutsideRoot,
                "open {path}"
            );
            assert_eq!((open_r.doc_id(), open_r.revision()), (None, None));

            let save_r = call(
                &mut svc,
                s,
                json!({"op": "save", "params": {"doc_id": d.to_string(), "path": path}}),
            );
            assert_eq!(
                error(&save_r).code(),
                ErrorCode::PathOutsideRoot,
                "save {path}"
            );
            assert_eq!((save_r.doc_id(), save_r.revision()), (Some(d), Some(0)));
        }

        // Default headless() has empty roots: any open/save is path_outside_root.
        let mut no_roots = Service::headless();
        let s2 = no_roots.open_session();
        let r = call(
            &mut no_roots,
            s2,
            json!({"op": "open", "params": {"path": "a.ron"}}),
        );
        assert_eq!(error(&r).code(), ErrorCode::PathOutsideRoot);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn custom_policy_enforces_discard_flag_under_allow_and_denies_save_under_deny() {
        let base =
            std::env::temp_dir().join(format!("omnia-agent-policy-custom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let existing = base.join("exist.ron");
        files::save_doc(&Doc::new(), &existing).unwrap();
        let original_bytes = std::fs::read(&existing).unwrap();

        // 1. Tier 3 Allow still requires `discard_unsaved: true` on dirty close (AINV9).
        let allow_policy = crate::Policy::custom(
            Roots::new([&base]).unwrap(),
            crate::TierDecision::Allow,
            crate::TierDecision::Allow,
            crate::TierDecision::Allow,
        );
        let mut svc_allow = Service::new(HeadlessHost::new(), allow_policy);
        let s = svc_allow.open_session();
        let d = new_doc(&mut svc_allow, s);
        send(
            &mut svc_allow,
            s,
            &apply_req(d, 0, &[label_op(0, 0, "A")], None, None),
        );
        let refused = call(
            &mut svc_allow,
            s,
            json!({"op": "close", "params": {"doc_id": "d1"}}),
        );
        assert_eq!(error(&refused).code(), ErrorCode::ApprovalRequired);
        assert!(svc_allow.document(s, d).is_some());
        let allowed = call(
            &mut svc_allow,
            s,
            json!({"op": "close", "params": {"doc_id": "d1", "discard_unsaved": true}}),
        );
        assert_eq!(
            result(&allowed),
            &Output::Closed(CloseResult { discarded: true })
        );

        // 2. Tier 3 Deny refuses overwrite with `approval_denied` and leaves file untouched.
        let deny_policy = crate::Policy::custom(
            Roots::new([&base]).unwrap(),
            crate::TierDecision::Allow,
            crate::TierDecision::Allow,
            crate::TierDecision::Deny,
        );
        let mut svc_deny = Service::new(HeadlessHost::new(), deny_policy);
        let s2 = svc_deny.open_session();
        let d2 = new_doc(&mut svc_deny, s2);
        send(
            &mut svc_deny,
            s2,
            &apply_req(d2, 0, &[label_op(0, 0, "B")], None, None),
        );
        let denied = call(
            &mut svc_deny,
            s2,
            json!({"op": "save", "params": {"doc_id": "d1", "path": "exist.ron"}}),
        );
        assert_eq!(error(&denied).code(), ErrorCode::ApprovalDenied);
        assert_eq!(std::fs::read(&existing).unwrap(), original_bytes);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sessions_are_separate_and_an_unknown_session_is_refused() {
        let mut svc = Service::headless();
        let a = svc.open_session();
        let b = svc.open_session();
        let da = new_doc(&mut svc, a);
        let db = new_doc(&mut svc, b);
        assert_eq!((da, db), (DocId(1), DocId(1)));
        send(
            &mut svc,
            a,
            &apply_req(da, 0, &[label_op(0, 0, "A")], None, None),
        );
        assert_eq!(doc(&svc, a, da).labels().count(), 1);
        assert_eq!(doc(&svc, b, db).labels().count(), 0);
        assert!(svc.close_session(b));
        let r = svc.handle(b, &status_req("k"));
        assert_eq!(error(&r).code(), ErrorCode::Internal);
        checked(OpName::RequestStatus, &r);
    }

    #[test]
    fn undo_and_redo_need_a_step_and_the_current_revision() {
        let mut svc = Service::headless();
        let s = svc.open_session();
        let d = new_doc(&mut svc, s);
        let r = send(&mut svc, s, &step_req(Step::Undo, d, 0, None));
        assert_eq!(error(&r).code(), ErrorCode::NothingToUndo);
        let r = send(&mut svc, s, &step_req(Step::Redo, d, 0, None));
        assert_eq!(error(&r).code(), ErrorCode::NothingToRedo);
        send(
            &mut svc,
            s,
            &apply_req(d, 0, &[label_op(0, 0, "A")], None, None),
        );
        let r = send(&mut svc, s, &step_req(Step::Undo, d, 1, None));
        assert!(r.outcome().is_ok());
        let r = send(&mut svc, s, &step_req(Step::Redo, d, 1, None));
        assert_eq!(error(&r).code(), ErrorCode::StaleRevision);
        let r = send(&mut svc, s, &step_req(Step::Redo, d, 2, None));
        let Output::Change(c) = result(&r) else {
            panic!("a redo result");
        };
        assert_eq!(c.change.revision, 3);
        assert_eq!(c.change.added, vec![ItemRef(ItemId::Label(LabelId(0)))]);
    }

    #[test]
    fn unknown_symbols_and_document_rules_are_refused_with_their_codes() {
        let (mut svc, s, d) = two_resistors();
        let before = snapshot(doc(&svc, s, d));
        let cases: [(EditOp, ErrorCode); 4] = [
            (
                place("No-Such-Symbol", p(0, 0), Orient::IDENTITY, "U1"),
                ErrorCode::UnknownSymbol,
            ),
            (
                EditOp::AddWires {
                    wires: vec![[p(0, 0), p(3, 3)]],
                },
                ErrorCode::InvalidWire,
            ),
            (
                EditOp::SetText {
                    item: ItemRef(ItemId::Part(PartId(0))),
                    field: TextFieldName(TextField::Label),
                    text: "x".into(),
                },
                ErrorCode::InvalidTextField,
            ),
            (
                EditOp::AddLabel {
                    at: Point(Pt { x: i32::MAX, y: 0 }),
                    text: "A".into(),
                },
                ErrorCode::OutOfBounds,
            ),
        ];
        for (op, code) in cases {
            let ops = std::slice::from_ref(&op);
            for req in [
                validate_req(d, 1, ops),
                preview_req(d, 1, ops),
                apply_req(d, 1, ops, None, None),
            ] {
                let r = send(&mut svc, s, &req);
                assert_eq!(error(&r).code(), code, "{op:?}");
                assert_eq!((r.doc_id(), r.revision()), (Some(d), Some(1)));
                assert_unchanged(doc(&svc, s, d), &before);
            }
        }
    }

    #[test]
    fn capabilities_answer_the_catalog() {
        let mut svc = Service::headless();
        let s = svc.open_session();
        let r = call(&mut svc, s, json!({"op": "capabilities", "params": {}}));
        assert_eq!(
            result(&r),
            &Output::Capabilities(Box::new(Catalog::current()))
        );
        assert_eq!(svc.catalog(), &Catalog::current());
        assert_eq!((r.doc_id(), r.revision()), (None, None));
    }

    fn batch_req(d: DocId, revision: u64, count: usize, key: Option<&str>) -> Request {
        Request::new(
            Operation::ApplyJob(edit(
                d,
                revision,
                &(0..count)
                    .map(|i| label_op((i % 64) as i32, (i / 64) as i32, "net"))
                    .collect::<Vec<_>>(),
            )),
            key.map(str::to_owned),
        )
        .unwrap()
    }

    #[test]
    fn a3_3_max_batch_progress_is_monotonic_and_commits_one_undo_step() {
        let mut svc = Service::headless();
        let s = svc.open_session();
        let d = new_doc(&mut svc, s);
        let original = doc(&svc, s, d).fork();
        let req = batch_req(d, 0, crate::MAX_OPERATIONS as usize, Some("batch"));
        let started = send(&mut svc, s, &req);
        checked(OpName::ApplyJob, &started);
        let Output::JobStarted(initial) = result(&started) else {
            panic!("job")
        };
        let id = initial.job_id;
        assert_eq!(initial.progress.as_ref().unwrap().completed, 0);
        assert_eq!(send(&mut svc, s, &req), started);
        assert_eq!(svc.list_jobs(s).len(), 1, "AINV7: one enqueue");
        let mut progress = Vec::new();
        let cancel = CancelToken::new();
        for step in 1..=crate::MAX_OPERATIONS + 1 {
            let state = svc
                .poll_job(s, &mut CallContext::new(&cancel, &mut progress))
                .unwrap();
            assert_eq!(state.progress.as_ref().unwrap().completed, step);
            if !state.state.is_terminal() {
                assert_eq!(doc(&svc, s, d), &original, "AD5: no partial commit");
            }
        }
        assert_eq!(
            svc.job_status(s, id).unwrap().state,
            crate::JobPhase::Succeeded
        );
        assert_eq!(doc(&svc, s, d).revision(), 1);
        assert!(
            progress
                .windows(2)
                .all(|p| p[0].completed <= p[1].completed)
        );
        assert_eq!(
            send(&mut svc, s, &req),
            started,
            "replay remains the original queued response"
        );
        let undone = send(&mut svc, s, &step_req(Step::Undo, d, 1, None));
        result(&undone);
        assert!(doc(&svc, s, d).content_eq(&original));
        assert!(!doc(&svc, s, d).can_undo());
    }

    proptest::proptest! {
        #[test]
        fn a3_3_cancel_at_every_boundary_leaves_live_document_unchanged(
            count in 1usize..64, cancel_at in 0usize..65,
        ) {
            let mut svc = Service::headless();
            let s = svc.open_session();
            let d = new_doc(&mut svc, s);
            let before = snapshot(doc(&svc, s, d));
            let r = send(&mut svc, s, &batch_req(d, 0, count, None));
            let Output::JobStarted(job) = result(&r) else { panic!("job") };
            let id = job.job_id;
            let cancel_at = cancel_at % (count + 1);
            let token = CancelToken::new();
            for _ in 0..cancel_at {
                svc.poll_job(s, &mut CallContext::new(&token, &mut ())).unwrap();
            }
            call(&mut svc, s, json!({"op":"job_cancel", "params":{"job_id":id}}));
            svc.poll_job(s, &mut CallContext::new(&token, &mut ()));
            proptest::prop_assert_eq!(svc.job_status(s, id).unwrap().state, crate::JobPhase::CancelledByClient);
            assert_unchanged(doc(&svc, s, d), &before);
        }
    }

    #[test]
    fn a3_3_cancellation_during_final_validation_prevents_commit() {
        struct CancelAtTotal(CancelToken);
        impl crate::ProgressSink for CancelAtTotal {
            fn report(&mut self, p: crate::Progress) {
                if Some(p.completed) == p.total {
                    self.0.cancel_by_client();
                }
            }
        }
        let mut svc = Service::headless();
        let s = svc.open_session();
        let d = new_doc(&mut svc, s);
        let before = snapshot(doc(&svc, s, d));
        let token = CancelToken::new();
        let req = batch_req(d, 0, 3, None);
        let r = svc.handle_cx(s, &req, &mut CallContext::new(&token, &mut ()));
        let Output::JobStarted(job) = result(&r) else {
            panic!("job")
        };
        let mut sink = CancelAtTotal(token.clone());
        while svc
            .poll_job(s, &mut CallContext::new(&CancelToken::new(), &mut sink))
            .is_some()
        {}
        assert_eq!(
            svc.job_status(s, job.job_id).unwrap().state,
            crate::JobPhase::CancelledByClient
        );
        assert_unchanged(doc(&svc, s, d), &before);
    }

    #[test]
    fn a3_3_stale_target_and_invalid_batch_fail_without_partial_edits() {
        for stale in [false, true] {
            let mut svc = Service::headless();
            let s = svc.open_session();
            let d = new_doc(&mut svc, s);
            let mut req = batch_req(d, 0, 4, None);
            if !stale {
                let mut a = edit(d, 0, &[label_op(0, 0, "valid")]);
                a.operations.push(EditOp::Delete {
                    items: vec![crate::schema::ItemRef(omnia_doc::ItemId::Part(
                        omnia_doc::PartId(99),
                    ))],
                    with_wires: false,
                });
                req = Request::new(Operation::ApplyJob(a), None).unwrap();
            }
            let r = send(&mut svc, s, &req);
            let Output::JobStarted(job) = result(&r) else {
                panic!("job")
            };
            if stale {
                result(&send(
                    &mut svc,
                    s,
                    &apply_req(d, 0, &[label_op(20, 0, "user")], None, None),
                ));
            }
            let before = snapshot(doc(&svc, s, d));
            while svc
                .poll_job(s, &mut CallContext::new(&CancelToken::new(), &mut ()))
                .is_some()
            {}
            let state = svc.job_status(s, job.job_id).unwrap();
            assert_eq!(state.state, crate::JobPhase::Failed);
            assert_eq!(
                state.error.unwrap().code(),
                if stale {
                    crate::ErrorCode::StaleRevision
                } else {
                    crate::ErrorCode::MissingItem
                }
            );
            assert_unchanged(doc(&svc, s, d), &before);
        }
    }

    #[test]
    fn a3_3_recovery_reports_acceptance_and_retries_require_a_new_key() {
        for outcome in ["cancel", "invalid", "stale"] {
            let mut svc = Service::headless();
            let session = svc.open_session();
            let d = new_doc(&mut svc, session);
            let req = if outcome == "invalid" {
                Request::new(
                    Operation::ApplyJob(edit(
                        d,
                        0,
                        &[EditOp::Delete {
                            items: vec![ItemRef(ItemId::Part(PartId(99)))],
                            with_wires: false,
                        }],
                    )),
                    Some("start".into()),
                )
                .unwrap()
            } else {
                batch_req(d, 0, 4, Some("start"))
            };
            let accepted = send(&mut svc, session, &req);
            let Output::JobStarted(job) = result(&accepted) else {
                panic!("job start")
            };
            let id = job.job_id;
            let recovered = send(&mut svc, session, &status_req("start"));
            assert!(recovered.to_json().contains("\"status\":\"accepted\""));
            let Output::RequestStatus(RequestStatus::Applied(stored)) = result(&recovered) else {
                panic!("stored start")
            };
            assert_eq!(stored.response(), &accepted);
            if outcome == "cancel" {
                call(
                    &mut svc,
                    session,
                    json!({"op":"job_cancel","params":{"job_id":id}}),
                );
            } else if outcome == "stale" {
                result(&send(
                    &mut svc,
                    session,
                    &apply_req(d, 0, &[label_op(30, 0, "user")], None, None),
                ));
            }
            while svc
                .poll_job(session, &mut CallContext::new(&CancelToken::new(), &mut ()))
                .is_some()
            {}
            assert!(svc.job_status(session, id).unwrap().state.is_terminal());
            assert_eq!(send(&mut svc, session, &req), accepted);
            assert_eq!(send(&mut svc, session, &status_req("start")), recovered);
            let current = doc(&svc, session, d).revision();
            let conflict = send(&mut svc, session, &batch_req(d, current, 2, Some("start")));
            assert_eq!(error(&conflict).code(), ErrorCode::IdempotencyConflict);
            let retry = send(
                &mut svc,
                session,
                &batch_req(d, current, 2, Some("new-attempt")),
            );
            assert!(matches!(result(&retry), Output::JobStarted(_)));
            assert_eq!(svc.list_jobs(session).len(), 2);
        }
    }

    #[test]
    fn a3_3_start_metadata_is_required_and_stale_start_never_queues() {
        let state = crate::schema::JobState {
            job_id: JobId(1),
            state: crate::JobPhase::Queued,
            progress: None,
            error: None,
        };
        assert!(Response::new(None, None, Ok(Output::JobStarted(state))).is_err());
        let raw = br#"{"schema":"omnia.agent/1","result":{"job_id":"j1","state":"queued"},"warnings":[]}"#;
        assert!(Response::from_slice(OpName::ApplyJob, raw).is_err());
        assert!(
            crate::schema::validate::validate(
                &crate::schema::schema_text("apply_job.response")
                    .unwrap()
                    .parse()
                    .unwrap(),
                &serde_json::from_slice(raw).unwrap()
            )
            .is_err()
        );
        let mut svc = Service::headless();
        let session = svc.open_session();
        let d = new_doc(&mut svc, session);
        let refused = send(&mut svc, session, &batch_req(d, 3, 2, Some("retry")));
        assert_eq!(error(&refused).code(), ErrorCode::StaleRevision);
        assert!(svc.list_jobs(session).is_empty());
        assert_eq!(
            result(&send(&mut svc, session, &status_req("retry"))),
            &Output::RequestStatus(RequestStatus::NotRun)
        );
        assert!(matches!(
            result(&send(&mut svc, session, &batch_req(d, 0, 2, Some("retry")))),
            Output::JobStarted(_)
        ));
    }

    #[test]
    fn a3_3_close_cancels_only_that_documents_pending_work() {
        let mut svc = Service::headless();
        let session = svc.open_session();
        let d1 = new_doc(&mut svc, session);
        let d2 = new_doc(&mut svc, session);
        send(&mut svc, session, &batch_req(d1, 0, 4, None));
        send(&mut svc, session, &batch_req(d2, 0, 4, None));
        svc.poll_job(session, &mut CallContext::new(&CancelToken::new(), &mut ()));
        result(&call(
            &mut svc,
            session,
            json!({"op":"close","params":{"doc_id":d1,"discard_unsaved":false}}),
        ));
        assert_eq!(
            svc.job_status(session, JobId(1)).unwrap().state,
            crate::JobPhase::CancelledBySystem
        );
        assert_eq!(
            svc.job_status(session, JobId(2)).unwrap().state,
            crate::JobPhase::Queued
        );
        while svc
            .poll_job(session, &mut CallContext::new(&CancelToken::new(), &mut ()))
            .is_some()
        {}
        assert_eq!(
            svc.job_status(session, JobId(2)).unwrap().state,
            crate::JobPhase::Succeeded
        );
    }

    #[test]
    fn a3_3_gesture_refusal_does_not_queue_or_consume_the_key() {
        struct GestureHost {
            inner: HeadlessHost,
            active: bool,
        }
        impl DocHost for GestureHost {
            fn insert(&mut self, d: Doc) -> Result<DocHandle, AgentError> {
                self.inner.insert(d)
            }
            fn remove(&mut self, h: DocHandle) -> Result<(), AgentError> {
                self.inner.remove(h)
            }
            fn doc(&self, h: DocHandle) -> Result<&Doc, AgentError> {
                self.inner.doc(h)
            }
            fn apply(
                &mut self,
                h: DocHandle,
                c: omnia_doc::Command,
            ) -> Result<Result<omnia_doc::Change, omnia_doc::CommandError>, AgentError>
            {
                self.inner.apply(h, c)
            }
            fn undo(&mut self, h: DocHandle) -> Result<Option<omnia_doc::Change>, AgentError> {
                self.inner.undo(h)
            }
            fn redo(&mut self, h: DocHandle) -> Result<Option<omnia_doc::Change>, AgentError> {
                self.inner.redo(h)
            }
            fn gesture_active(&self, _: DocHandle) -> bool {
                self.active
            }
        }
        let mut svc = AgentService::new(
            GestureHost {
                inner: HeadlessHost::new(),
                active: true,
            },
            Policy::default(),
        );
        let session = svc.open_session();
        let d = svc
            .handle(
                session,
                &Request::new(Operation::New(crate::schema::NoArgs {}), None).unwrap(),
            )
            .doc_id()
            .unwrap();
        let req = batch_req(d, 0, 2, Some("gesture"));
        assert_eq!(
            error(&svc.handle(session, &req)).code(),
            ErrorCode::UserGestureInProgress
        );
        assert!(svc.list_jobs(session).is_empty());
        svc.host.active = false;
        assert!(matches!(
            svc.handle(session, &req).outcome(),
            Ok(Output::JobStarted(_))
        ));
    }

    #[test]
    fn a3_3_reused_call_token_does_not_couple_document_close_or_job_cancel() {
        for close in [false, true] {
            let mut svc = Service::headless();
            let session = svc.open_session();
            let d1 = new_doc(&mut svc, session);
            let d2 = new_doc(&mut svc, session);
            let parent = CancelToken::new();
            for d in [d1, d2] {
                result(&svc.handle_cx(
                    session,
                    &batch_req(d, 0, 3, None),
                    &mut CallContext::new(&parent, &mut ()),
                ));
            }
            if close {
                result(&call(
                    &mut svc,
                    session,
                    json!({"op":"close","params":{"doc_id":d1,"discard_unsaved":false}}),
                ));
            } else {
                result(&call(
                    &mut svc,
                    session,
                    json!({"op":"job_cancel","params":{"job_id":"j1"}}),
                ));
            }
            assert!(
                !parent.is_cancelled(),
                "job cancellation must not cancel its caller"
            );
            while svc
                .poll_job(session, &mut CallContext::new(&CancelToken::new(), &mut ()))
                .is_some()
            {}
            assert_eq!(
                svc.job_status(session, JobId(1)).unwrap().state,
                if close {
                    crate::JobPhase::CancelledBySystem
                } else {
                    crate::JobPhase::CancelledByClient
                }
            );
            assert_eq!(
                svc.job_status(session, JobId(2)).unwrap().state,
                crate::JobPhase::Succeeded
            );
            assert_eq!(doc(&svc, session, d2).revision(), 1);
        }
    }

    #[test]
    fn a3_3_parent_cancellation_still_reaches_every_job_started_by_that_call_token() {
        let mut svc = Service::headless();
        let session = svc.open_session();
        let parent = CancelToken::new();
        let docs = [new_doc(&mut svc, session), new_doc(&mut svc, session)];
        for d in docs {
            result(&svc.handle_cx(
                session,
                &batch_req(d, 0, 3, None),
                &mut CallContext::new(&parent, &mut ()),
            ));
        }
        parent.cancel_by_client();
        while svc
            .poll_job(session, &mut CallContext::new(&CancelToken::new(), &mut ()))
            .is_some()
        {}
        for (idx, d) in docs.into_iter().enumerate() {
            assert_eq!(
                svc.job_status(session, JobId(idx as u64 + 1))
                    .unwrap()
                    .state,
                crate::JobPhase::CancelledByClient
            );
            assert_eq!(doc(&svc, session, d).revision(), 0);
        }
    }

    /// A3.2: `job_status`/`job_cancel` dispatch over the session registry, and
    /// `poll_job` advances a job one step at a time with progress (section 11.5).
    #[test]
    fn a3_2_job_status_cancel_and_poll_job() {
        use crate::{
            JobPhase, Progress,
            jobs::{JobOutcome, StepJob, StepOutcome},
        };

        struct CountingJob {
            steps_left: u32,
            done: u32,
        }
        impl StepJob for CountingJob {
            fn step(&mut self, cx: &mut CallContext<'_>) -> Result<StepOutcome, AgentError> {
                self.done += 1;
                cx.report(Progress::new(u64::from(self.done), None, "steps"));
                if self.done < self.steps_left {
                    Ok(StepOutcome::Continue)
                } else {
                    Ok(StepOutcome::Finish(JobOutcome::ReadOnly))
                }
            }
        }

        let mut svc = Service::headless();
        let s = svc.open_session();

        let r = call(
            &mut svc,
            s,
            json!({"op": "job_status", "params": {"job_id": "j9"}}),
        );
        assert_eq!(error(&r).code(), ErrorCode::JobNotFound);
        assert_eq!((r.doc_id(), r.revision()), (None, None));

        let job_id = svc
            .jobs_mut(s)
            .unwrap()
            .enqueue(
                Box::new(CountingJob {
                    steps_left: 2,
                    done: 0,
                }),
                None,
            )
            .unwrap();
        let r = call(
            &mut svc,
            s,
            json!({"op": "job_status", "params": {"job_id": "j1"}}),
        );
        let Output::Job(state) = result(&r) else {
            panic!("expected job output");
        };
        assert_eq!((state.job_id, state.state), (job_id, JobPhase::Queued));
        checked(OpName::JobStatus, &r);

        let cancel = CancelToken::new();
        let mut seen: Vec<Progress> = Vec::new();
        let mut cx = CallContext::new(&cancel, &mut seen);
        let state = svc.poll_job(s, &mut cx).unwrap();
        assert_eq!(state.state, JobPhase::Running);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].completed, 1);

        let r = call(
            &mut svc,
            s,
            json!({"op": "job_cancel", "params": {"job_id": "j1"}}),
        );
        let Output::Job(state) = result(&r) else {
            panic!("expected job output");
        };
        assert_eq!(
            state.state,
            JobPhase::Running,
            "cancel lands at the next step"
        );
        checked(OpName::JobCancel, &r);

        let mut cx = CallContext::new(&cancel, &mut seen);
        let state = svc.poll_job(s, &mut cx).unwrap();
        assert_eq!(state.state, JobPhase::CancelledByClient);
        assert_eq!(
            svc.job_status(s, job_id).unwrap().state,
            JobPhase::CancelledByClient
        );
        assert!(
            svc.poll_job(s, &mut cx).is_none(),
            "terminal jobs do not step"
        );

        let (_, detached_token) = svc
            .jobs_mut(s)
            .unwrap()
            .enqueue_detached(None, None)
            .unwrap();
        assert!(svc.close_session(s));
        assert_eq!(detached_token.reason(), Some(CancelReason::System));
    }

    #[test]
    fn read_errors_point_into_the_form_the_request_came_in() {
        let mut svc = Service::headless();
        let s = svc.open_session();
        new_doc(&mut svc, s);
        let params =
            r#"{"doc_id":"d1","area":{"min":[0,0],"max":[1,1]},"mode":"within","cursor":"nope"}"#;
        let envelope =
            Request::from_slice(format!(r#"{{"op":"query","params":{params}}}"#).as_bytes())
                .unwrap();
        let arguments = Request::from_arguments(OpName::Query, params.as_bytes()).unwrap();
        assert_eq!(envelope, arguments);
        let path = |r: &Response| match &error(r).kind {
            ErrorKind::SchemaViolation { path } => path.clone(),
            other => panic!("{other:?}"),
        };
        let e = svc.handle_in(s, &envelope, Form::Envelope);
        let a = svc.handle_in(s, &arguments, Form::Arguments);
        checked(OpName::Query, &e);
        checked(OpName::Query, &a);
        assert_eq!(path(&e), "/params/cursor");
        assert_eq!(path(&a), "/cursor");
        assert_eq!(error(&e).message, error(&a).message);
        // A fault on the params object itself points at the whole arguments.
        let whole = failure(
            Some(DocId(1)),
            Some(0),
            AgentError::new(ErrorKind::SchemaViolation {
                path: "/params".into(),
            }),
        );
        assert_eq!(path(&in_form(whole.clone(), Form::Envelope)), "/params");
        assert_eq!(path(&in_form(whole, Form::Arguments)), "");
        // A success is the same in both forms.
        let ok = Request::from_arguments(OpName::Nets, br#"{"doc_id":"d1"}"#).unwrap();
        assert_eq!(
            svc.handle_in(s, &ok, Form::Arguments).to_json(),
            svc.handle_in(s, &ok, Form::Envelope).to_json()
        );
        // A stored failure's pointer is rewritten inside `request_status` too.
        let stored = AgentError::new(ErrorKind::SchemaViolation {
            path: "/params/limit".into(),
        });
        let wrapped = success(
            None,
            None,
            Output::RequestStatus(RequestStatus::Failed { error: stored }),
        );
        let Ok(Output::RequestStatus(RequestStatus::Failed { error: e })) =
            in_form(wrapped, Form::Arguments).outcome().clone()
        else {
            panic!("a failed status");
        };
        assert_eq!(
            e.kind,
            ErrorKind::SchemaViolation {
                path: "/limit".into()
            }
        );
    }

    #[test]
    fn ainv5_the_same_state_and_request_give_the_same_bytes() {
        let ops = [
            wire_between_resistors(),
            EditOp::Move {
                items: vec![ItemRef(ItemId::Part(PartId(1)))],
                delta: p(0, 2),
                invert_follow: false,
            },
        ];
        let run = |preview: &Request| {
            let (mut svc, s, d) = two_resistors();
            let a = send(&mut svc, s, preview).to_json();
            let b = send(&mut svc, s, preview).to_json();
            assert_eq!(a, b);
            let c = send(&mut svc, s, &apply_req(d, 1, &ops, None, None)).to_json();
            (a, c)
        };
        let typed = preview_req(DocId(1), 1, &ops);
        // The same request with every object's keys written in reverse order (AINV5), by hand
        // so the order does not depend on how `serde_json` keeps a map.
        fn reversed(v: &Value) -> String {
            match v {
                Value::Object(m) => {
                    let fields: Vec<String> = m
                        .iter()
                        .rev()
                        .map(|(k, v)| format!("{}:{}", Value::from(k.as_str()), reversed(v)))
                        .collect();
                    format!("{{{}}}", fields.join(","))
                }
                Value::Array(a) => {
                    let items: Vec<String> = a.iter().map(reversed).collect();
                    format!("[{}]", items.join(","))
                }
                other => other.to_string(),
            }
        }
        let text = reversed(&serde_json::from_str(&typed.to_json()).unwrap());
        assert_ne!(text, typed.to_json());
        let decoded = Request::from_slice(text.as_bytes()).unwrap();
        assert_eq!(run(&typed), run(&decoded));
    }

    // ---- A2.2: follow on move and reorient -------------------------------------------------

    fn grid_pt(x: i32, y: i32) -> Pt {
        Pt {
            x: x * omnia_doc::GRID_NM,
            y: y * omnia_doc::GRID_NM,
        }
    }

    fn grid_point(x: i32, y: i32) -> Point {
        Point(grid_pt(x, y))
    }

    fn place_unmodelled(designator: &str, local_pins: Vec<Pt>) -> Command {
        Command::PlacePart {
            part: Part {
                symbol: omnia_doc::SymbolId(0),
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: designator.into(),
                value: "".into(),
            },
            local_pins,
            local_bounds: Rect::from_points(Pt::ZERO, Pt::ZERO).unwrap(),
            def: PlaceDef::Unmodelled,
            params: Params::new(),
        }
    }

    /// Mirrors `omnia_doc::follow::tests::fan` using `SymbolId(0)` so `diff::diff` resolves it.
    fn fan_doc(n: i32) -> (Doc, PartId, Vec<(Pt, Pt)>) {
        let mut doc = Doc::new();
        let pins: Vec<Pt> = (0..n).map(|y| grid_pt(0, y * 4)).collect();
        let main_change = doc.apply(place_unmodelled("U1", pins.clone())).unwrap();
        let ItemId::Part(main_id) = main_change.added[0] else {
            panic!("expected placed part");
        };
        let mut pairs = Vec::with_capacity(pins.len());
        let mut setup = Vec::new();
        for (i, &a) in pins.iter().enumerate() {
            let b = Pt {
                x: a.x - 6 * omnia_doc::GRID_NM,
                ..a
            };
            pairs.push((a, b));
            setup.push(place_unmodelled(&format!("J{i}"), vec![b]));
            setup.push(Command::AddWires(vec![Wire { a, b }]));
        }
        if !setup.is_empty() {
            doc.apply(Command::Batch(setup)).unwrap();
        }
        (doc, main_id, pairs)
    }

    #[test]
    fn a2_2_tc_move_01_to_05_follow_and_invert_follow_match_omnia_doc() {
        // TC-move-01 and TC-move-05: real built-in Resistor-IEEE-Standard wired at both pins.
        let mut svc = Service::headless();
        let s = svc.open_session();
        let d = new_doc(&mut svc, s);
        let symbols = svc.symbols().clone();
        let res_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();

        let place_ops = [
            place(RESISTOR, grid_point(-12, -4), Orient::IDENTITY, "R_L"),
            place(RESISTOR, grid_point(0, 0), Orient::ROT_90, "R_M"),
            place(RESISTOR, grid_point(-12, 4), Orient::IDENTITY, "R_R"),
        ];
        send(&mut svc, s, &apply_req(d, 0, &place_ops, None, None));

        let mut direct_doc = Doc::new();
        direct_doc
            .apply(Command::Batch(vec![
                symbols.place_command(
                    res_id,
                    grid_pt(-12, -4),
                    Orient::IDENTITY,
                    "R_L".into(),
                    "10k".into(),
                ),
                symbols.place_command(
                    res_id,
                    grid_pt(0, 0),
                    Orient::ROT_90,
                    "R_M".into(),
                    "10k".into(),
                ),
                symbols.place_command(
                    res_id,
                    grid_pt(-12, 4),
                    Orient::IDENTITY,
                    "R_R".into(),
                    "10k".into(),
                ),
            ]))
            .unwrap();

        let (l_pin, m_top, m_bottom, r_pin) = {
            let live = doc(&svc, s, d);
            let left = live.pins(PartId(0)).unwrap()[1];
            let mid = live.pins(PartId(1)).unwrap();
            let right = live.pins(PartId(2)).unwrap()[1];
            (left, mid[0], mid[1], right)
        };
        let corner_l = Pt {
            x: l_pin.x,
            y: m_top.y,
        };
        let corner_r = Pt {
            x: r_pin.x,
            y: m_bottom.y,
        };
        let wire_ops = [EditOp::AddWires {
            wires: vec![
                [Point(l_pin), Point(corner_l)],
                [Point(corner_l), Point(m_top)],
                [Point(r_pin), Point(corner_r)],
                [Point(corner_r), Point(m_bottom)],
            ],
        }];
        send(&mut svc, s, &apply_req(d, 1, &wire_ops, None, None));
        direct_doc
            .apply(Command::AddWires(vec![
                Wire {
                    a: l_pin,
                    b: corner_l,
                },
                Wire {
                    a: corner_l,
                    b: m_top,
                },
                Wire {
                    a: r_pin,
                    b: corner_r,
                },
                Wire {
                    a: corner_r,
                    b: m_bottom,
                },
            ]))
            .unwrap();
        assert!(doc(&svc, s, d).content_eq(&direct_doc));

        // TC-move-01: move R_M one grid step right with `invert_follow` omitted (defaults to false).
        let pre_move_snapshot = snapshot(doc(&svc, s, d));
        let omitted_json = json!({
            "op": "preview",
            "params": {
                "doc_id": d.to_string(),
                "expected_revision": 2,
                "operations": [{
                    "op": "move",
                    "items": ["part:1"],
                    "delta": [omnia_doc::GRID_NM, 0]
                }]
            }
        });
        let pv_follow = call(&mut svc, s, omitted_json);
        let Output::Preview(pv_follow_res) = result(&pv_follow).clone() else {
            panic!("expected preview result");
        };
        let move_default = [EditOp::Move {
            items: vec![ItemRef(ItemId::Part(PartId(1)))],
            delta: grid_point(1, 0),
            invert_follow: false,
        }];
        send(
            &mut svc,
            s,
            &apply_req(d, 2, &move_default, Some(pv_follow_res.preview_id), None),
        );
        let mut direct_follow = direct_doc.fork();
        direct_follow
            .apply(Command::Move {
                items: vec![ItemId::Part(PartId(1))],
                delta: grid_pt(1, 0),
                follow: WiringPrefs::default().follow_policy(false),
            })
            .unwrap();
        assert!(doc(&svc, s, d).content_eq(&direct_follow));
        assert_eq!(doc(&svc, s, d), &direct_follow);
        // Both runs re-routed, nets unchanged.
        let moved_pins = doc(&svc, s, d).pins(PartId(1)).unwrap();
        assert_eq!(
            doc(&svc, s, d).net_at(moved_pins[0]),
            doc(&svc, s, d).net_at(l_pin)
        );
        assert_eq!(
            doc(&svc, s, d).net_at(moved_pins[1]),
            doc(&svc, s, d).net_at(r_pin)
        );
        // One undo step restores the pre-move document.
        send(&mut svc, s, &step_req(Step::Undo, d, 3, None));
        assert!(doc(&svc, s, d).content_eq(&pre_move_snapshot.doc));

        // TC-move-05: same move with `invert_follow: true` (Alt held) -> both runs detach.
        let (d_alt, rev_alt) = svc.adopt(s, direct_doc.fork(), None).unwrap();
        let move_inverted = [EditOp::Move {
            items: vec![ItemRef(ItemId::Part(PartId(1)))],
            delta: grid_point(1, 0),
            invert_follow: true,
        }];
        let pv_detach = send(&mut svc, s, &preview_req(d_alt, rev_alt, &move_inverted));
        let Output::Preview(pv_detach_res) = result(&pv_detach).clone() else {
            panic!("expected preview result");
        };
        assert_ne!(pv_detach_res.preview_id, pv_follow_res.preview_id);
        send(
            &mut svc,
            s,
            &apply_req(
                d_alt,
                rev_alt,
                &move_inverted,
                Some(pv_detach_res.preview_id),
                None,
            ),
        );
        let mut direct_detach = direct_doc.fork();
        direct_detach
            .apply(Command::Move {
                items: vec![ItemId::Part(PartId(1))],
                delta: grid_pt(1, 0),
                follow: WiringPrefs::default().follow_policy(true),
            })
            .unwrap();
        assert!(doc(&svc, s, d_alt).content_eq(&direct_detach));
        assert_eq!(doc(&svc, s, d_alt), &direct_detach);
        let moved_pins = doc(&svc, s, d_alt).pins(PartId(1)).unwrap();
        assert_ne!(
            doc(&svc, s, d_alt).net_at(moved_pins[0]),
            doc(&svc, s, d_alt).net_at(l_pin)
        );
        assert_ne!(
            doc(&svc, s, d_alt).net_at(moved_pins[1]),
            doc(&svc, s, d_alt).net_at(r_pin)
        );

        // TC-move-02, TC-move-03, TC-move-04: 9-pin follow, 10-pin detach, 10-pin + invert_follow.
        for (n, invert_follow, expect_followed) in
            [(9, false, true), (10, false, false), (10, true, true)]
        {
            let (base_doc, main_id, pairs) = fan_doc(n);
            let mut direct = base_doc.fork();
            let (doc_id, rev) = svc.adopt(s, base_doc, None).unwrap();
            let ops = [EditOp::Move {
                items: vec![ItemRef(ItemId::Part(main_id))],
                delta: grid_point(1, 0),
                invert_follow,
            }];
            let pv = send(&mut svc, s, &preview_req(doc_id, rev, &ops));
            let Output::Preview(pv_res) = result(&pv).clone() else {
                panic!("expected preview result");
            };
            send(
                &mut svc,
                s,
                &apply_req(doc_id, rev, &ops, Some(pv_res.preview_id), None),
            );
            direct
                .apply(Command::Move {
                    items: vec![ItemId::Part(main_id)],
                    delta: grid_pt(1, 0),
                    follow: WiringPrefs::default().follow_policy(invert_follow),
                })
                .unwrap();
            let after = doc(&svc, s, doc_id);
            assert!(
                after.content_eq(&direct),
                "n={n}, invert_follow={invert_follow}"
            );
            assert_eq!(after, &direct);
            for (old_pin, anchor_pin) in pairs {
                let moved_pin = Pt {
                    x: old_pin.x + omnia_doc::GRID_NM,
                    y: old_pin.y,
                };
                if expect_followed {
                    assert_eq!(after.net_at(moved_pin), after.net_at(anchor_pin));
                } else {
                    assert_ne!(after.net_at(moved_pin), after.net_at(anchor_pin));
                }
            }
        }
    }

    #[test]
    fn a2_2_reorient_invert_follow_matches_omnia_doc() {
        let mut svc = Service::headless();
        let s = svc.open_session();
        for (n, invert_follow, expect_followed) in [
            (2, false, true),
            (2, true, false),
            (10, false, false),
            (10, true, true),
        ] {
            let (base_doc, main_id, pairs) = fan_doc(n);
            let mut direct = base_doc.fork();
            let (doc_id, rev) = svc.adopt(s, base_doc, None).unwrap();
            let pivot = grid_pt(1, 2);
            let ops = [EditOp::Reorient {
                items: vec![ItemRef(ItemId::Part(main_id))],
                pivot: Point(pivot),
                by: OrientName(Orient::ROT_90),
                invert_follow,
            }];
            let pv = send(&mut svc, s, &preview_req(doc_id, rev, &ops));
            let Output::Preview(pv_res) = result(&pv).clone() else {
                panic!("expected preview result");
            };
            send(
                &mut svc,
                s,
                &apply_req(doc_id, rev, &ops, Some(pv_res.preview_id), None),
            );
            direct
                .apply(Command::Reorient {
                    items: vec![ItemId::Part(main_id)],
                    pivot,
                    by: Orient::ROT_90,
                    follow: WiringPrefs::default().follow_policy(invert_follow),
                })
                .unwrap();
            let after = doc(&svc, s, doc_id);
            assert!(
                after.content_eq(&direct),
                "reorient n={n}, invert_follow={invert_follow}"
            );
            assert_eq!(after, &direct);
            let rotated_pins = after.pins(main_id).unwrap();
            for (idx, &(_, anchor_pin)) in pairs.iter().enumerate() {
                if expect_followed {
                    assert_eq!(after.net_at(rotated_pins[idx]), after.net_at(anchor_pin));
                } else {
                    assert_ne!(after.net_at(rotated_pins[idx]), after.net_at(anchor_pin));
                }
            }
        }
    }

    #[test]
    fn a2_2_follow_no_route_round_trips_typed_blockers_without_mutating() {
        let assert_follow_refusal = |setup_doc: Doc, main_id: PartId, is_label: bool| {
            let mut svc = Service::headless();
            let s = svc.open_session();
            let (d, rev) = svc.adopt(s, setup_doc, None).unwrap();
            let before = snapshot(doc(&svc, s, d));

            let ops = [EditOp::Move {
                items: vec![ItemRef(ItemId::Part(main_id))],
                delta: grid_point(2, 0),
                invert_follow: false,
            }];

            for req in [
                validate_req(d, rev, &ops),
                preview_req(d, rev, &ops),
                apply_req(d, rev, &ops, None, None),
            ] {
                let op_name = req.op().name();
                let resp = svc.handle_in(s, &req, Form::Arguments);
                checked(op_name, &resp);
                let err = error(&resp);
                assert_eq!(err.code(), ErrorCode::FollowNoRoute);
                match &err.kind {
                    ErrorKind::FollowNoRoute { from, to, blocker } => {
                        assert_eq!(from.0, grid_pt(0, 0));
                        assert_eq!(to.0, grid_pt(-6, 0));
                        if is_label {
                            assert!(matches!(blocker, BlockerDto::Label { .. }), "{blocker:?}");
                        } else {
                            assert!(matches!(blocker, BlockerDto::Pin { .. }), "{blocker:?}");
                        }
                    }
                    other => panic!("expected FollowNoRoute, got {other:?}"),
                }
                assert_eq!(resp.revision(), Some(rev));
                assert_unchanged(doc(&svc, s, d), &before);
            }

            // `invert_follow: true` detaches instead of following, so the same move succeeds.
            let detach_ops = [EditOp::Move {
                items: vec![ItemRef(ItemId::Part(main_id))],
                delta: grid_point(2, 0),
                invert_follow: true,
            }];
            let ok = send(&mut svc, s, &apply_req(d, rev, &detach_ops, None, None));
            assert_eq!(ok.revision(), Some(rev + 1));
        };

        // BlockerDto::Pin (TC-move-13): box in destination pin (2, 0) with foreign pins.
        let (mut pin_doc, main_pin_id, _) = fan_doc(1);
        let pin_blockers: Vec<Command> =
            [grid_pt(1, 0), grid_pt(3, 0), grid_pt(2, 1), grid_pt(2, -1)]
                .into_iter()
                .enumerate()
                .map(|(i, at)| place_unmodelled(&format!("B{i}"), vec![at]))
                .collect();
        pin_doc.apply(Command::Batch(pin_blockers)).unwrap();
        assert_follow_refusal(pin_doc, main_pin_id, false);

        // BlockerDto::Label: box in destination pin (2, 0) with foreign floating labels.
        let (mut label_doc, main_label_id, _) = fan_doc(1);
        let label_blockers: Vec<Command> =
            [grid_pt(1, 0), grid_pt(3, 0), grid_pt(2, 1), grid_pt(2, -1)]
                .into_iter()
                .enumerate()
                .map(|(i, at)| {
                    Command::AddLabel(Label {
                        at,
                        text: format!("BLK{i}").into(),
                    })
                })
                .collect();
        label_doc.apply(Command::Batch(label_blockers)).unwrap();
        assert_follow_refusal(label_doc, main_label_id, true);
    }

    // ---- A2.3: delete with wires (WD10, TC-del-01 to TC-del-03) ----------------------------

    fn del_wire_pts(a: (i32, i32), b: (i32, i32)) -> Wire {
        Wire {
            a: grid_pt(a.0, a.1),
            b: grid_pt(b.0, b.1),
        }
    }

    /// Mirrors `omnia_doc::command::tests::tc_del_01_02` setup: R1 at `(0, 0)`, R2 at `(2, 2)`,
    /// run `(0, 0)-(2, 0)-(2, 2)` and beyond-pin wire `(2, 2)-(4, 2)`.
    fn tc_del_01_02_doc() -> (Doc, PartId, Vec<WireId>) {
        let mut doc = Doc::new();
        let c1 = doc
            .apply(place_unmodelled("R1", vec![grid_pt(0, 0)]))
            .unwrap();
        let ItemId::Part(r1) = c1.added[0] else {
            panic!("expected R1");
        };
        doc.apply(place_unmodelled("R2", vec![grid_pt(2, 2)]))
            .unwrap();
        doc.apply(Command::AddWires(vec![
            del_wire_pts((0, 0), (2, 0)),
            del_wire_pts((2, 0), (2, 2)),
            del_wire_pts((2, 2), (4, 2)),
        ]))
        .unwrap();
        let wires = doc.wires().map(|(id, _)| id).collect();
        (doc, r1, wires)
    }

    #[test]
    fn a2_3_tc_del_01_02_with_wires_omitted_false_and_true_match_omnia_doc() {
        // 1. Omitted `with_wires` and explicit `with_wires: false` (TC-del-02) give identical
        //    validate/preview/apply/undo results and leave every wire intact.
        for (form, omit_field) in [
            (Form::Envelope, true),
            (Form::Envelope, false),
            (Form::Arguments, true),
            (Form::Arguments, false),
        ] {
            let (base, r1, wires) = tc_del_01_02_doc();
            let mut direct = base.fork();
            direct
                .apply(Command::Delete {
                    items: vec![ItemId::Part(r1)],
                    with_wires: false,
                })
                .unwrap();

            let mut svc = Service::headless();
            let s = svc.open_session();
            let (d, rev) = svc.adopt(s, base.fork(), None).unwrap();
            let r1_ref = ItemRef(ItemId::Part(r1));
            let op_json = if omit_field {
                json!({ "op": "delete", "items": [r1_ref.to_string()] })
            } else {
                json!({ "op": "delete", "items": [r1_ref.to_string()], "with_wires": false })
            };
            let validate_raw = match form {
                Form::Envelope => json!({
                    "op": "validate",
                    "params": { "doc_id": d.to_string(), "expected_revision": rev, "operations": [op_json.clone()] }
                })
                .to_string(),
                Form::Arguments => json!({
                    "doc_id": d.to_string(), "expected_revision": rev, "operations": [op_json.clone()]
                })
                .to_string(),
            };
            let req_v = match form {
                Form::Envelope => Request::from_slice(validate_raw.as_bytes()).unwrap(),
                Form::Arguments => {
                    Request::from_arguments(OpName::Validate, validate_raw.as_bytes()).unwrap()
                }
            };
            let resp_v = svc.handle_in(s, &req_v, form);
            checked(OpName::Validate, &resp_v);
            assert!(matches!(result(&resp_v), Output::Validated(_)));
            assert_eq!(doc(&svc, s, d), &base);

            let preview_raw = match form {
                Form::Envelope => json!({
                    "op": "preview",
                    "params": { "doc_id": d.to_string(), "expected_revision": rev, "operations": [op_json.clone()] }
                })
                .to_string(),
                Form::Arguments => json!({
                    "doc_id": d.to_string(), "expected_revision": rev, "operations": [op_json.clone()]
                })
                .to_string(),
            };
            let req_p = match form {
                Form::Envelope => Request::from_slice(preview_raw.as_bytes()).unwrap(),
                Form::Arguments => {
                    Request::from_arguments(OpName::Preview, preview_raw.as_bytes()).unwrap()
                }
            };
            let resp_p = svc.handle_in(s, &req_p, form);
            checked(OpName::Preview, &resp_p);
            let Output::Preview(pv) = result(&resp_p).clone() else {
                panic!("expected preview");
            };
            assert_eq!(doc(&svc, s, d), &base);

            let apply_raw = match form {
                Form::Envelope => json!({
                    "op": "apply",
                    "params": {
                        "doc_id": d.to_string(),
                        "expected_revision": rev,
                        "operations": [op_json],
                        "preview_id": pv.preview_id.to_string()
                    }
                })
                .to_string(),
                Form::Arguments => json!({
                    "doc_id": d.to_string(),
                    "expected_revision": rev,
                    "operations": [op_json],
                    "preview_id": pv.preview_id.to_string()
                })
                .to_string(),
            };
            let req_a = match form {
                Form::Envelope => Request::from_slice(apply_raw.as_bytes()).unwrap(),
                Form::Arguments => {
                    Request::from_arguments(OpName::Apply, apply_raw.as_bytes()).unwrap()
                }
            };
            let resp_a = svc.handle_in(s, &req_a, form);
            checked(OpName::Apply, &resp_a);
            let after = doc(&svc, s, d);
            assert!(after.content_eq(&direct));
            assert_eq!(after, &direct);
            assert_eq!(after.wires().count(), wires.len());
            for &wid in &wires {
                assert!(after.wire(wid).is_some());
            }

            // Undo restores R1 and all wires with identical live ids (INV4, INV10).
            let undo_resp = send(&mut svc, s, &step_req(Step::Undo, d, rev + 1, None));
            assert_eq!(undo_resp.revision(), Some(rev + 2));
            assert!(doc(&svc, s, d).content_eq(&base));
            assert!(doc(&svc, s, d).part(r1).is_some());
            for &wid in &wires {
                assert!(doc(&svc, s, d).wire(wid).is_some());
            }
        }

        // 2. `with_wires: true` (TC-del-01): R1 and its run `(0, 0)-(2, 0)-(2, 2)` are removed;
        //    R2 and beyond-pin wire `(2, 2)-(4, 2)` stay; `preview_id` differs from `false`.
        for form in [Form::Envelope, Form::Arguments] {
            let (base, r1, wires) = tc_del_01_02_doc();
            let mut direct = base.fork();
            direct
                .apply(Command::Delete {
                    items: vec![ItemId::Part(r1)],
                    with_wires: true,
                })
                .unwrap();

            let mut svc = Service::headless();
            let s = svc.open_session();
            let (d, rev) = svc.adopt(s, base.fork(), None).unwrap();
            let r1_ref = ItemRef(ItemId::Part(r1));
            let ops_false = [EditOp::Delete {
                items: vec![r1_ref],
                with_wires: false,
            }];
            let ops_true = [EditOp::Delete {
                items: vec![r1_ref],
                with_wires: true,
            }];

            let Output::Preview(pv_false) =
                result(&send(&mut svc, s, &preview_req(d, rev, &ops_false))).clone()
            else {
                panic!("expected preview");
            };
            let pv_true_resp = svc.handle_in(s, &preview_req(d, rev, &ops_true), form);
            checked(OpName::Preview, &pv_true_resp);
            let Output::Preview(pv_true) = result(&pv_true_resp).clone() else {
                panic!("expected preview");
            };
            assert_ne!(pv_true.preview_id, pv_false.preview_id);
            assert_eq!(doc(&svc, s, d), &base);

            // Applying `with_wires: true` with the `with_wires: false` preview_id is refused (AINV4).
            let mismatch = svc.handle_in(
                s,
                &apply_req(d, rev, &ops_true, Some(pv_false.preview_id), None),
                form,
            );
            checked(OpName::Apply, &mismatch);
            assert_eq!(error(&mismatch).code(), ErrorCode::PreviewMismatch);
            assert_eq!(doc(&svc, s, d), &base);

            let validate_resp = svc.handle_in(s, &validate_req(d, rev, &ops_true), form);
            checked(OpName::Validate, &validate_resp);
            assert!(matches!(result(&validate_resp), Output::Validated(_)));

            let apply_resp = svc.handle_in(
                s,
                &apply_req(d, rev, &ops_true, Some(pv_true.preview_id), None),
                form,
            );
            checked(OpName::Apply, &apply_resp);
            let after = doc(&svc, s, d);
            assert!(after.content_eq(&direct));
            assert_eq!(after, &direct);
            assert_eq!(after.wires().count(), 1);
            for &wid in &wires {
                let is_beyond = base.wire(wid).unwrap().a == grid_pt(2, 2);
                assert_eq!(after.wire(wid).is_some(), is_beyond);
            }

            // Undo restores R1 and all three original wires with identical live ids (INV4, INV10).
            send(&mut svc, s, &step_req(Step::Undo, d, rev + 1, None));
            assert!(doc(&svc, s, d).content_eq(&base));
            assert!(doc(&svc, s, d).part(r1).is_some());
            for &wid in &wires {
                assert_eq!(doc(&svc, s, d).wire(wid), base.wire(wid));
            }

            // Redo reproduces the exact post-delete state.
            send(&mut svc, s, &step_req(Step::Redo, d, rev + 2, None));
            assert!(doc(&svc, s, d).content_eq(&direct));
        }
    }

    #[test]
    fn a2_3_tc_del_03_junction_other_wires_merge_and_undo_restores_ids() {
        // TC-del-03: R1's run `(0, 0)-(2, 0)-(2, 2)` ends on junction `(2, 2)` where collinear
        // wires `(0, 2)-(2, 2)` and `(2, 2)-(4, 2)` meet.
        let mut base = Doc::new();
        let c1 = base
            .apply(place_unmodelled("R1", vec![grid_pt(0, 0)]))
            .unwrap();
        let ItemId::Part(r1) = c1.added[0] else {
            panic!("expected R1");
        };
        base.apply(Command::AddWires(vec![
            del_wire_pts((0, 0), (2, 0)),
            del_wire_pts((2, 0), (2, 2)),
            del_wire_pts((0, 2), (2, 2)),
            del_wire_pts((2, 2), (4, 2)),
        ]))
        .unwrap();
        let orig_wires: Vec<_> = base.wires().map(|(id, &w)| (id, w)).collect();

        let mut direct = base.fork();
        direct
            .apply(Command::Delete {
                items: vec![ItemId::Part(r1)],
                with_wires: true,
            })
            .unwrap();

        for form in [Form::Envelope, Form::Arguments] {
            let mut svc = Service::headless();
            let s = svc.open_session();
            let (d, rev) = svc.adopt(s, base.fork(), None).unwrap();
            let ops = [EditOp::Delete {
                items: vec![ItemRef(ItemId::Part(r1))],
                with_wires: true,
            }];

            let v = svc.handle_in(s, &validate_req(d, rev, &ops), form);
            checked(OpName::Validate, &v);
            let p = svc.handle_in(s, &preview_req(d, rev, &ops), form);
            checked(OpName::Preview, &p);
            let Output::Preview(pv) = result(&p).clone() else {
                panic!("expected preview");
            };
            let a = svc.handle_in(s, &apply_req(d, rev, &ops, Some(pv.preview_id), None), form);
            checked(OpName::Apply, &a);

            let after = doc(&svc, s, d);
            assert!(after.content_eq(&direct));
            assert_eq!(after, &direct);
            assert_eq!(after.wires().count(), 1);
            let (_, merged) = after.wires().next().unwrap();
            assert_eq!(*merged, del_wire_pts((0, 2), (4, 2)));

            // Undo restores R1 and all four unmerged wires with their original ids (INV4, INV10).
            send(&mut svc, s, &step_req(Step::Undo, d, rev + 1, None));
            assert!(doc(&svc, s, d).content_eq(&base));
            assert!(doc(&svc, s, d).part(r1).is_some());
            for &(wid, w) in &orig_wires {
                assert_eq!(doc(&svc, s, d).wire(wid), Some(&w));
            }
            send(&mut svc, s, &step_req(Step::Redo, d, rev + 2, None));
            assert!(doc(&svc, s, d).content_eq(&direct));
        }

        // AINV4: `with_wires: true` targeting a missing item refuses cleanly and mutates nothing.
        let mut svc = Service::headless();
        let s = svc.open_session();
        let (d, rev) = svc.adopt(s, base.fork(), None).unwrap();
        let before = snapshot(doc(&svc, s, d));
        let bad = [EditOp::Delete {
            items: vec![ItemRef(ItemId::Part(PartId(99)))],
            with_wires: true,
        }];
        for req in [
            validate_req(d, rev, &bad),
            preview_req(d, rev, &bad),
            apply_req(d, rev, &bad, None, None),
        ] {
            let op_name = req.op().name();
            let resp = svc.handle_in(s, &req, Form::Arguments);
            checked(op_name, &resp);
            assert_eq!(error(&resp).code(), ErrorCode::MissingItem);
            assert_unchanged(doc(&svc, s, d), &before);
        }
    }

    // ---- AINV1: commands only ----

    fn rust_files(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        out.sort();
        out
    }

    /// The text of `line` before any `//` comment.
    fn code(line: &str) -> &str {
        line.split("//").next().unwrap_or_default()
    }

    /// One function signature found by [`signatures`].
    struct Signature {
        name: String,
        /// Plainly `pub`, so other crates can call it.
        public: bool,
        /// From `fn` to the first `{` or `;`.
        text: String,
        /// Inside a top-level `impl Doc {` block.
        on_doc: bool,
    }

    fn signatures(source: &str) -> Vec<Signature> {
        let lines: Vec<&str> = source.lines().collect();
        let mut out = Vec::new();
        let mut on_doc = false;
        for (i, line) in lines.iter().enumerate() {
            if line.starts_with("impl") {
                on_doc = line.starts_with("impl Doc {");
            } else if line.starts_with('}') {
                on_doc = false;
            }
            let t = code(line).trim_start();
            let Some(at) = t.find("fn ") else { continue };
            let head = &t[..at];
            let public = matches!(head, "pub " | "pub const ");
            if !public && !matches!(head, "" | "const " | "pub(crate) " | "pub(super) ") {
                continue;
            }
            let name: String = t[at + 3..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let mut text = String::new();
            for l in &lines[i..] {
                let l = code(l);
                text.push_str(l);
                if l.contains('{') || l.contains(';') {
                    break;
                }
            }
            out.push(Signature {
                name,
                public,
                text,
                on_doc,
            });
        }
        out
    }

    #[test]
    fn ainv1_omnia_agent_calls_no_doc_mutator_but_apply_undo_and_redo() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut mutators = BTreeSet::new();
        let mut public = BTreeSet::new();
        for file in rust_files(&root.join("../omnia-doc/src")) {
            let source = std::fs::read_to_string(&file).unwrap();
            for sig in signatures(&source) {
                if sig.on_doc && sig.text.contains("&mut self") {
                    if sig.public {
                        public.insert(sig.name.clone());
                    }
                    mutators.insert(sig.name);
                } else {
                    assert!(
                        !(sig.public && sig.text.contains("&mut Doc")),
                        "{}: public `{}` takes `&mut Doc`",
                        file.display(),
                        sig.name
                    );
                }
            }
        }
        // The only public mutators, so another crate can reach no other (INV4, AD2).
        let allowed = ["apply", "redo", "undo"].map(str::to_owned);
        assert_eq!(public, BTreeSet::from(allowed.clone()));
        // The scan reads the impl blocks: it sees the crate-private mutators too.
        for name in [
            "bump_revision",
            "insert_part_raw",
            "remove_wire",
            "set_text_raw",
        ] {
            assert!(mutators.contains(name), "{name} not found: {mutators:?}");
        }
        let forbidden: Vec<&String> = mutators.iter().filter(|m| !allowed.contains(*m)).collect();
        let files = rust_files(&root.join("src"));
        assert!(files.len() >= 10, "the scan reads the crate's sources");
        for file in files {
            let source = std::fs::read_to_string(&file).unwrap();
            for (n, line) in source.lines().enumerate() {
                let line = code(line);
                for name in &forbidden {
                    for call in [format!(".{name}("), format!("::{name}(")] {
                        assert!(
                            !line.contains(&call),
                            "{}:{}: calls the Doc mutator `{name}`",
                            file.display(),
                            n + 1
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a4_4_bind_doc_enforces_ak6_monotonic_ids_and_unbind_cancels_jobs() {
        let mut svc = Service::headless();
        let s = svc.open_session();
        let mut handles = Vec::new();
        for _ in 0..=MAX_OPEN_DOCUMENTS {
            handles.push(svc.host_mut().insert(Doc::new()).unwrap());
        }
        let mut bound = Vec::new();
        for (i, &h) in handles[..MAX_OPEN_DOCUMENTS as usize].iter().enumerate() {
            let doc_id = svc
                .bind_doc(s, h, Some(PathBuf::from(format!("tab-{i}.ron"))), 0)
                .unwrap();
            assert_eq!(doc_id, DocId((i as u64) + 1));
            // Re-binding the same handle in the same session returns the existing DocId.
            assert_eq!(svc.bind_doc(s, h, None, 0).unwrap(), doc_id);
            bound.push(doc_id);
        }
        let over = svc
            .bind_doc(s, handles[MAX_OPEN_DOCUMENTS as usize], None, 0)
            .unwrap_err();
        assert_eq!(over.code(), ErrorCode::LimitExceeded);

        // Start a job on d1, then unbind d1's handle: the job is cancelled by system and the
        // freed slot allows binding the 9th handle with monotonic id d9 (never reusing d1).
        let started = send(
            &mut svc,
            s,
            &Request::new(
                Operation::ApplyJob(EditArgs {
                    doc_id: bound[0],
                    expected_revision: 0,
                    operations: vec![label_op(0, 0, "VCC")],
                    circuit: None,
                }),
                None,
            )
            .unwrap(),
        );
        let Output::JobStarted(job) = result(&started) else {
            panic!("expected job_started");
        };
        assert_eq!(svc.unbind_handle(s, handles[0]), Some(bound[0]));
        assert_eq!(
            svc.job_status(s, job.job_id).unwrap().state,
            JobPhase::CancelledBySystem
        );
        assert!(svc.doc_handle(s, bound[0]).is_none());
        let next_id = svc
            .bind_doc(s, handles[MAX_OPEN_DOCUMENTS as usize], None, 0)
            .unwrap();
        assert_eq!(next_id, DocId(u64::from(MAX_OPEN_DOCUMENTS) + 1));
        assert!(svc.mark_handle_saved(
            s,
            handles[MAX_OPEN_DOCUMENTS as usize],
            Some(PathBuf::from("saved.ron")),
            3
        ));
        let docs = svc.session_docs(s);
        let last = docs.iter().find(|d| d.doc_id == next_id).unwrap();
        assert_eq!(last.path.as_deref(), Some(Path::new("saved.ron")));
        assert_eq!(last.saved_revision, 3);
    }

    // ---- random sheets and random batches ----

    #[derive(Debug, Clone)]
    enum Seed {
        Part {
            sym: usize,
            x: i32,
            y: i32,
            orient: usize,
        },
        Wire {
            x: i32,
            y: i32,
            len: i32,
            horizontal: bool,
        },
        Label {
            x: i32,
            y: i32,
            text: usize,
        },
    }

    fn coord() -> std::ops::RangeInclusive<i32> {
        -12..=12
    }

    fn seed() -> impl Strategy<Value = Seed> {
        prop_oneof![
            (0usize..64, coord(), coord(), 0usize..8).prop_map(|(sym, x, y, orient)| Seed::Part {
                sym,
                x,
                y,
                orient
            }),
            (coord(), coord(), 1i32..=5, any::<bool>(), any::<bool>()).prop_map(
                |(x, y, len, neg, horizontal)| Seed::Wire {
                    x,
                    y,
                    len: if neg { -len } else { len },
                    horizontal,
                }
            ),
            (coord(), coord(), 0usize..3).prop_map(|(x, y, text)| Seed::Label { x, y, text }),
        ]
    }

    fn symbol_name(symbols: &SymbolLibrary, sym: usize) -> String {
        symbols
            .iter()
            .nth(sym % symbols.len())
            .unwrap()
            .name
            .to_owned()
    }

    fn wire_op(x: i32, y: i32, len: i32, horizontal: bool) -> EditOp {
        let b = if horizontal {
            p(x + len, y)
        } else {
            p(x, y + len)
        };
        EditOp::AddWires {
            wires: vec![[p(x, y), b]],
        }
    }

    fn seed_op(seed: &Seed, symbols: &SymbolLibrary, n: usize) -> EditOp {
        match *seed {
            Seed::Part { sym, x, y, orient } => place(
                &symbol_name(symbols, sym),
                p(x, y),
                Orient::ALL[orient],
                &format!("U{n}"),
            ),
            Seed::Wire {
                x,
                y,
                len,
                horizontal,
            } => wire_op(x, y, len, horizontal),
            Seed::Label { x, y, text } => label_op(x, y, TEXTS[text]),
        }
    }

    /// A random sheet built through the service, one apply per seed, so it has a history.
    fn sheet(seeds: &[Seed]) -> (Service, SessionId, DocId) {
        let mut svc = Service::headless();
        let s = svc.open_session();
        let d = new_doc(&mut svc, s);
        let symbols = svc.symbols().clone();
        for (n, seed) in seeds.iter().enumerate() {
            let rev = doc(&svc, s, d).revision();
            let op = seed_op(seed, &symbols, n);
            send(&mut svc, s, &apply_req(d, rev, &[op], None, None));
        }
        (svc, s, d)
    }

    /// One random edit operation, resolved against the document by [`materialize`].
    #[derive(Debug, Clone)]
    enum Raw {
        Place {
            sym: usize,
            x: i32,
            y: i32,
            orient: usize,
            unknown: bool,
        },
        Wires {
            x: i32,
            y: i32,
            len: i32,
            horizontal: bool,
        },
        Label {
            x: i32,
            y: i32,
            text: usize,
        },
        Move {
            picks: Vec<u32>,
            dx: i32,
            dy: i32,
            off_lattice: bool,
            invert_follow: bool,
        },
        Reorient {
            picks: Vec<u32>,
            px: i32,
            py: i32,
            orient: usize,
            invert_follow: bool,
        },
        Delete {
            picks: Vec<u32>,
            with_wires: bool,
        },
        SetText {
            pick: u32,
            field: usize,
            text: usize,
            /// Any field, often one the item does not have (`invalid_text_field`).
            wrong: bool,
        },
    }

    fn raw() -> impl Strategy<Value = Raw> {
        let picks = || vec(any::<u32>(), 1..4);
        prop_oneof![
            (
                0usize..64,
                coord(),
                coord(),
                0usize..8,
                prop::bool::weighted(0.15)
            )
                .prop_map(|(sym, x, y, orient, unknown)| Raw::Place {
                    sym,
                    x,
                    y,
                    orient,
                    unknown,
                }),
            (coord(), coord(), -5i32..=5, any::<bool>()).prop_map(|(x, y, len, horizontal)| {
                Raw::Wires {
                    x,
                    y,
                    len,
                    horizontal,
                }
            }),
            (coord(), coord(), 0usize..3).prop_map(|(x, y, text)| Raw::Label { x, y, text }),
            (
                picks(),
                -4i32..=4,
                -4i32..=4,
                prop::bool::weighted(0.15),
                any::<bool>(),
            )
                .prop_map(|(picks, dx, dy, off_lattice, invert_follow)| Raw::Move {
                    picks,
                    dx,
                    dy,
                    off_lattice,
                    invert_follow,
                },),
            (picks(), coord(), coord(), 0usize..8, any::<bool>()).prop_map(
                |(picks, px, py, orient, invert_follow)| Raw::Reorient {
                    picks,
                    px,
                    py,
                    orient,
                    invert_follow,
                },
            ),
            (picks(), any::<bool>())
                .prop_map(|(picks, with_wires)| Raw::Delete { picks, with_wires }),
            (
                any::<u32>(),
                0usize..3,
                0usize..3,
                prop::bool::weighted(0.15)
            )
                .prop_map(|(pick, field, text, wrong)| Raw::SetText {
                    pick,
                    field,
                    text,
                    wrong,
                }),
        ]
    }

    fn live(doc: &Doc) -> Vec<ItemRef> {
        doc.parts()
            .map(|(id, _)| ItemRef(ItemId::Part(id)))
            .chain(doc.wires().map(|(id, _)| ItemRef(ItemId::Wire(id))))
            .chain(doc.labels().map(|(id, _)| ItemRef(ItemId::Label(id))))
            .collect()
    }

    /// A live item, or now and then an id no item has (`missing_item`).
    fn pick(items: &[ItemRef], k: u32) -> ItemRef {
        if items.is_empty() || k % 16 == 15 {
            let n = 1_000 + k % 5;
            ItemRef(match k % 3 {
                0 => ItemId::Part(PartId(n)),
                1 => ItemId::Wire(WireId(n)),
                _ => ItemId::Label(LabelId(n)),
            })
        } else {
            items[k as usize % items.len()]
        }
    }

    /// The picked items without repeats (the schema's `uniqueItems`).
    fn picked(items: &[ItemRef], picks: &[u32]) -> Vec<ItemRef> {
        let mut out: Vec<ItemRef> = Vec::new();
        for &k in picks {
            let id = pick(items, k);
            if !out.contains(&id) {
                out.push(id);
            }
        }
        out
    }

    fn materialize(raws: &[Raw], doc: &Doc, symbols: &SymbolLibrary) -> Vec<EditOp> {
        let items = live(doc);
        raws.iter()
            .enumerate()
            .map(|(n, raw)| match raw {
                &Raw::Place {
                    sym,
                    x,
                    y,
                    orient,
                    unknown,
                } => {
                    let name = if unknown {
                        "No-Such-Symbol".to_owned()
                    } else {
                        symbol_name(symbols, sym)
                    };
                    place(&name, p(x, y), Orient::ALL[orient], &format!("V{n}"))
                }
                &Raw::Wires {
                    x,
                    y,
                    len,
                    horizontal,
                } => wire_op(x, y, len, horizontal),
                &Raw::Label { x, y, text } => label_op(x, y, TEXTS[text]),
                Raw::Move {
                    picks,
                    dx,
                    dy,
                    off_lattice,
                    invert_follow,
                } => EditOp::Move {
                    items: picked(&items, picks),
                    delta: Point(Pt {
                        x: dx * L + if *off_lattice { L / 2 } else { 0 },
                        y: dy * L,
                    }),
                    invert_follow: *invert_follow,
                },
                Raw::Reorient {
                    picks,
                    px,
                    py,
                    orient,
                    invert_follow,
                } => EditOp::Reorient {
                    items: picked(&items, picks),
                    pivot: p(*px, *py),
                    by: OrientName(Orient::ALL[*orient]),
                    invert_follow: *invert_follow,
                },
                Raw::Delete { picks, with_wires } => EditOp::Delete {
                    items: picked(&items, picks),
                    with_wires: *with_wires,
                },
                &Raw::SetText {
                    pick: k,
                    field,
                    text,
                    wrong,
                } => {
                    let item = pick(&items, k);
                    let field = match item.0 {
                        _ if wrong => FIELDS[field],
                        ItemId::Part(_) => FIELDS[field % 2],
                        ItemId::Label(_) => TextField::Label,
                        ItemId::Wire(_) => FIELDS[field],
                    };
                    EditOp::SetText {
                        item,
                        field: TextFieldName(field),
                        text: TEXTS[text].to_owned(),
                    }
                }
            })
            .collect()
    }

    fn area(a: (i32, i32, i32, i32)) -> Bounds {
        let (x0, x1) = (a.0.min(a.2), a.0.max(a.2));
        let (y0, y1) = (a.1.min(a.3), a.1.max(a.3));
        Bounds::new(Rect::new(pt(x0, y0), pt(x1, y1)).unwrap()).unwrap()
    }

    /// A mutating request with an `expected_revision` off by `offset` from the current one.
    #[derive(Debug, Clone)]
    enum Mutation {
        Apply {
            raws: Vec<Raw>,
            offset: i64,
            /// 0: no `preview_id`; 1: the matching one; 2: a wrong one.
            preview: u8,
        },
        Undo {
            offset: i64,
        },
        Redo {
            offset: i64,
        },
    }

    fn offset() -> impl Strategy<Value = i64> {
        prop_oneof![3 => Just(0i64), 1 => -3i64..=3]
    }

    fn mutation() -> impl Strategy<Value = Mutation> {
        prop_oneof![
            3 => (vec(raw(), 1..4), offset(), 0u8..3).prop_map(|(raws, offset, preview)| {
                Mutation::Apply { raws, offset, preview }
            }),
            1 => offset().prop_map(|offset| Mutation::Undo { offset }),
            1 => offset().prop_map(|offset| Mutation::Redo { offset }),
        ]
    }

    /// The request for `m` against the document's current state, and its `expected_revision`.
    fn mutation_req(
        svc: &Service,
        s: SessionId,
        d: DocId,
        m: &Mutation,
        key: Option<&str>,
    ) -> (Request, u64) {
        let doc = doc(svc, s, d);
        let shift = |offset: i64| u64::try_from(doc.revision() as i64 + offset).unwrap_or(0);
        match m {
            Mutation::Apply {
                raws,
                offset,
                preview,
            } => {
                let ops = materialize(raws, doc, svc.symbols());
                let expected = shift(*offset);
                let id = preview::preview_id(d, expected, &ops, &WiringPrefs::default());
                let preview_id = match preview {
                    0 => None,
                    1 => Some(id),
                    _ => Some(PreviewId(id.0 ^ 1)),
                };
                (apply_req(d, expected, &ops, preview_id, key), expected)
            }
            Mutation::Undo { offset } => {
                let expected = shift(*offset);
                (step_req(Step::Undo, d, expected, key), expected)
            }
            Mutation::Redo { offset } => {
                let expected = shift(*offset);
                (step_req(Step::Redo, d, expected, key), expected)
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(CASES))]

        /// AINV2: the preview's change and after-state are what `apply` at the same revision
        /// returns and leaves; `validate` reports the same change, and every refusal is the
        /// same refusal. The change-bounded diff equals a comparison of every item.
        #[test]
        fn ainv2_preview_equals_commit(seeds in vec(seed(), 0..10), raws in vec(raw(), 1..4)) {
            let (mut svc, s, d) = sheet(&seeds);
            let symbols = svc.symbols().clone();
            let ops = materialize(&raws, doc(&svc, s, d), &symbols);
            let r = doc(&svc, s, d).revision();
            let before = snapshot(doc(&svc, s, d));
            let pv = send(&mut svc, s, &preview_req(d, r, &ops));
            let va = send(&mut svc, s, &validate_req(d, r, &ops));
            assert_unchanged(doc(&svc, s, d), &before);
            // The reference: the commit's code on an independent fork.
            let reference = ops::to_command(&ops, &symbols, &WiringPrefs::default())
                .and_then(|cmd| preview::run(doc(&svc, s, d), cmd).map_err(AgentError::from));
            match (pv.outcome().clone(), reference) {
                (Ok(Output::Preview(preview)), Ok((fork, change))) => {
                    prop_assert_eq!(preview.base_revision, r);
                    prop_assert_eq!(&preview.change, &ChangeDto::from(&change));
                    let brute = diff::brute_force(doc(&svc, s, d), &fork, &symbols).unwrap();
                    prop_assert_eq!(&preview.diff, &brute);
                    let validated = Output::Validated(ValidateResult {
                        base_revision: r,
                        change: preview.change.clone(),
                    });
                    prop_assert_eq!(result(&va), &validated);
                    let req = apply_req(d, r, &ops, Some(preview.preview_id), None);
                    let ap = send(&mut svc, s, &req);
                    let Output::Applied(applied) = result(&ap) else {
                        panic!("an apply result")
                    };
                    prop_assert_eq!(&applied.change, &preview.change);
                    prop_assert_eq!(&applied.diff, &preview.diff);
                    prop_assert!(doc(&svc, s, d) == &fork, "the after-state is the fork's");
                    prop_assert!(doc(&svc, s, d).content_eq(&fork));
                    prop_assert_eq!(ap.revision(), Some(preview.change.revision));
                }
                (Err(refused), Err(expected)) => {
                    prop_assert_eq!(&refused, &expected);
                    prop_assert_eq!(error(&va), &expected);
                    let ap = send(&mut svc, s, &apply_req(d, r, &ops, None, None));
                    prop_assert_eq!(error(&ap), &expected);
                    assert_unchanged(doc(&svc, s, d), &before);
                }
                (outcome, reference) => {
                    panic!("preview {outcome:?} but the commit gives {reference:?}")
                }
            }
        }

        /// AINV3: reads, `validate` and `preview` leave the document `==` and its history
        /// where it was, so undo and redo afterwards answer as on a twin that saw none of them.
        #[test]
        fn ainv3_reads_leave_the_document_and_its_history_unchanged(
            seeds in vec(seed(), 1..10),
            raws in vec(raw(), 1..4),
            undone in 0usize..3,
            rect in (-14i32..=14, -14i32..=14, -14i32..=14, -14i32..=14),
            mode in 0usize..3,
            at in (coord(), coord()),
            wire in 0u32..12,
            limit in prop::option::of(1u32..8),
        ) {
            let (mut a, sa, da) = sheet(&seeds);
            let (mut b, sb, db) = sheet(&seeds);
            for _ in 0..undone {
                for (svc, s, d) in [(&mut a, sa, da), (&mut b, sb, db)] {
                    let rev = doc(svc, s, d).revision();
                    send(svc, s, &step_req(Step::Undo, d, rev, None));
                }
            }
            let ops = materialize(&raws, doc(&a, sa, da), a.symbols());
            let r = doc(&a, sa, da).revision();
            let include = vec![Include::Summary, Include::Items, Include::Nets];
            let mode = [QueryMode::Envelope, QueryMode::Within, QueryMode::Touching][mode];
            let reads = [
                Operation::Capabilities(NoArgs {}),
                Operation::Inspect(InspectArgs {
                    doc_id: da,
                    include,
                    area: None,
                    cursor: None,
                    limit,
                }),
                Operation::Query(QueryArgs {
                    doc_id: da,
                    area: area(rect),
                    mode,
                    cursor: None,
                    limit,
                }),
                Operation::Nets(NetsArgs { doc_id: da, at: None, wire: None }),
                Operation::Nets(NetsArgs { doc_id: da, at: Some(p(at.0, at.1)), wire: None }),
                Operation::Nets(NetsArgs { doc_id: da, at: None, wire: Some(WireRef(wire)) }),
                Operation::Validate(edit(da, r, &ops)),
                Operation::Preview(edit(da, r, &ops)),
                Operation::Preview(edit(da, r + 1, &ops)),
                Operation::RenderSvg(crate::schema::RenderSvgArgs {
                    doc_id: da,
                    area: None,
                    theme: crate::schema::ThemeName::Graphite,
                }),
                Operation::RenderSvg(crate::schema::RenderSvgArgs {
                    doc_id: da,
                    area: Some(area(rect)),
                    theme: crate::schema::ThemeName::Gray,
                }),
                Operation::Context(ContextArgs {
                    doc_id: da,
                    views: vec![
                        crate::schema::ContextViewSpec::Outline(
                            crate::schema::OutlineViewArgs::default(),
                        ),
                        crate::schema::ContextViewSpec::Findings(
                            crate::schema::FindingsViewArgs::default(),
                        ),
                    ],
                    budget: None,
                    format: None,
                }),
                Operation::Context(ContextArgs {
                    doc_id: da,
                    views: vec![crate::schema::ContextViewSpec::Focus(
                        crate::schema::FocusViewArgs {
                            at: "bogus".into(),
                            depth: None,
                        },
                    )],
                    budget: None,
                    format: Some(crate::schema::ContextFormat::Json),
                }),
                Operation::RequestStatus(KeyArgs { idempotency_key: "k".into() }),
            ];
            for op in reads {
                send(&mut a, sa, &Request::new(op, None).unwrap());
            }
            let (x, y) = (doc(&a, sa, da), doc(&b, sb, db));
            prop_assert!(x == y);
            prop_assert_eq!(x.history_cursor(), y.history_cursor());
            prop_assert_eq!((x.can_undo(), x.can_redo()), (y.can_undo(), y.can_redo()));
            for step in [Step::Undo, Step::Undo, Step::Redo, Step::Redo, Step::Redo] {
                let (ra, rb) = (doc(&a, sa, da).revision(), doc(&b, sb, db).revision());
                let ra = send(&mut a, sa, &step_req(step, da, ra, None));
                let rb = send(&mut b, sb, &step_req(step, db, rb, None));
                prop_assert_eq!(ra.to_json(), rb.to_json());
                prop_assert!(doc(&a, sa, da) == doc(&b, sb, db));
            }
        }

        /// AINV4: every refused `apply`, `undo` or `redo` leaves the document `==` and its
        /// history where it was, and answers with the unchanged revision.
        #[test]
        fn ainv4_a_refused_request_changes_nothing(
            seeds in vec(seed(), 0..10),
            mutations in vec(mutation(), 1..8),
        ) {
            let (mut svc, s, d) = sheet(&seeds);
            for m in &mutations {
                let (req, _) = mutation_req(&svc, s, d, m, None);
                let before = snapshot(doc(&svc, s, d));
                let r = send(&mut svc, s, &req);
                if r.outcome().is_err() {
                    assert_unchanged(doc(&svc, s, d), &before);
                    prop_assert_eq!(r.revision(), Some(before.doc.revision()));
                }
            }
        }

        /// AINV6: no mutation without `expected_revision` equal to the current revision; any
        /// other is `stale_revision {expected, actual}`.
        #[test]
        fn ainv6_no_mutation_without_the_current_revision(
            seeds in vec(seed(), 0..10),
            mutations in vec(mutation(), 1..8),
        ) {
            let (mut svc, s, d) = sheet(&seeds);
            for m in &mutations {
                let (req, expected) = mutation_req(&svc, s, d, m, None);
                let before = snapshot(doc(&svc, s, d));
                let actual = before.doc.revision();
                let r = send(&mut svc, s, &req);
                let after = doc(&svc, s, d);
                let moved = after != &before.doc || after.history_cursor() != before.cursor;
                if moved {
                    prop_assert_eq!(expected, actual, "a mutation at another revision");
                }
                if expected != actual {
                    let stale = ErrorKind::StaleRevision { expected, actual };
                    prop_assert_eq!(&error(&r).kind, &stale);
                    prop_assert!(!moved);
                }
            }
        }

        /// AINV7: replaying a key with the same request returns identical bytes and applies
        /// nothing more; the key with another request is `idempotency_conflict`; and
        /// `request_status` reports what the cache holds.
        #[test]
        fn ainv7_replaying_a_key_returns_identical_bytes_and_applies_at_most_once(
            seeds in vec(seed(), 0..8),
            steps in vec((0usize..3, prop::option::of(0usize..6), mutation()), 1..12),
        ) {
            let (mut svc, s, d) = sheet(&seeds);
            let mut sent: Vec<Request> = Vec::new();
            let mut model: BTreeMap<String, (String, String, OpName)> = BTreeMap::new();
            for (key, repeat, m) in &steps {
                let req = match repeat.and_then(|i| sent.get(i)) {
                    Some(earlier) => earlier.clone(),
                    None => mutation_req(&svc, s, d, m, Some(&format!("key-{key}"))).0,
                };
                let key = req.idempotency_key().unwrap().to_owned();
                let before = snapshot(doc(&svc, s, d));
                let r = send(&mut svc, s, &req);
                match model.get(&key) {
                    Some((request, response, _)) if *request == req.to_json() => {
                        prop_assert_eq!(&r.to_json(), response, "a replay is byte-identical");
                        assert_unchanged(doc(&svc, s, d), &before);
                    }
                    Some(_) => {
                        prop_assert_eq!(error(&r).code(), ErrorCode::IdempotencyConflict);
                        assert_unchanged(doc(&svc, s, d), &before);
                    }
                    None => {
                        let stored = r.outcome().as_ref().map_or_else(|e| !e.retryable(), |_| true);
                        if stored {
                            model.insert(key.clone(), (req.to_json(), r.to_json(), req.op().name()));
                        }
                    }
                }
                let status = send(&mut svc, s, &status_req(&key));
                let Output::RequestStatus(status) = result(&status) else {
                    panic!("a status")
                };
                match (model.get(&key), status) {
                    (None, RequestStatus::NotRun) => {}
                    (Some((_, response, _)), RequestStatus::Applied(stored)) => {
                        prop_assert_eq!(&stored.response().to_json(), response);
                    }
                    (Some((_, response, op)), RequestStatus::Failed { error }) => {
                        let stored = Response::from_slice(*op, response.as_bytes()).unwrap();
                        prop_assert_eq!(stored.outcome().as_ref().unwrap_err(), error);
                    }
                    (model, status) => panic!("model {model:?}, status {status:?}"),
                }
                sent.push(req);
            }
        }
    }
}
