//! App-hosted agent mode: the agent service over the workspace's open tabs, and the gesture
//! gate (A4.2; mcp-plan.md sections 11.6.1 and 11.6.2; D8, INV5, AINV1, AINV4, AINV13).
//!
//! [`AgentHost`] owns an [`AgentService`] over [`AppDocHost`], a [`DocHost`] whose documents are
//! `Workspace` tabs. Every request, job step and commit runs in one bounded turn on the UI
//! thread ([`AgentHost::handle`]), and [`AgentHost::submit`] schedules each request as its own
//! foreground task, so input and frames interleave between agent turns (D8).
//!
//! **Check-out turns.** `DocHost` hands out `&Doc` without a GPUI context, while a tab's `Doc`
//! lives in an `Entity<Doc>` that is read through `&App`. A turn therefore moves each bound
//! tab's `Doc` out of its entity (`std::mem::take`, which keeps its history, revision and
//! lineage), runs the service against the owned values, and moves every `Doc` back before the
//! turn returns. Nothing else runs on the UI thread in between, so no view sees the empty
//! placeholder. Mutations still go only through `Doc::apply`, `undo` and `redo` (AINV1). After
//! a turn that committed, the host notifies the `Entity<Doc>` (so `Document::sync` updates the
//! dirty mark, counts and history state, UINV6) and passes each `Change` to the tab's
//! `OverlayView::on_doc_change`, which repaints `SheetView` only when the change is visible (D7).
//!
//! **Gesture gate.** The gesture state of every bound tab is captured at check-out by
//! [`GestureGate`]. The service refuses `apply`, `apply_job` (at enqueue and at final commit),
//! `undo` and `redo` while it holds, with the retryable `user_gesture_in_progress` and no side
//! effect (AINV13, AINV4). Plugin writes (E3.4) share the same gate.

use crate::{
    Workspace,
    agent_activity::{
        ActivityEntry, ActivityLog, ActivityOutcome, Approval, ClientKind, Commit, SessionState,
        SessionView, Ticket, op_doc_id,
    },
    document::{DocState, Document, DocumentEvent},
};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, EntityId, EventEmitter, SharedString,
    Subscription, Task, WeakEntity, Window,
};
use omnia_agent::{
    AgentError, AgentService, CallContext, CancelToken, DocHandle, DocHost, ErrorKind, Form, JobId,
    JobPhase, JobState, NoopProgress, Policy, Request, Response, SessionId,
    schema::{DocId, KeyArgs, Operation, Output, RequestStatus},
};
use omnia_doc::{Change, Command, CommandError, Doc};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// Why a person's gesture blocks a mutation (mcp-plan.md 11.6.2). Checked in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureBlockReason {
    /// A tool gesture on the target's `OverlayView`: a part or segment drag, an anchored wire
    /// chain, a pressed place, paste or zoom-area drag, or a pointer capture.
    CanvasTool,
    /// A rubber-band selection on the target's `OverlayView`.
    RubberBand,
    /// An open, uncommitted inline net-label editor on the target's `OverlayView`.
    InlineLabelEditor,
    /// A pan drag or touch pan or pinch on the target's `SheetCanvas`.
    CanvasNavigation,
    /// A dock splitter drag or a floating instrument header drag in the owning `Workspace`.
    WorkspaceDrag,
}

/// The shared UI-thread gesture gate (INV5, AINV13, EINV11): stateless, read-only, shared by
/// [`AppDocHost`] and the plugin host (E3.4). Hover, a static selection and a K13 camera
/// animation are not gestures.
pub struct GestureGate;

impl GestureGate {
    /// The first reason a gesture blocks a mutation of `target`, if any.
    pub fn active_reason(
        workspace: &Workspace,
        target: &Entity<Document>,
        cx: &App,
    ) -> Option<GestureBlockReason> {
        let canvas = target.read(cx).canvas().read(cx);
        if let Some(overlay) = canvas.overlay() {
            let overlay = overlay.read(cx);
            if overlay.has_active_tool_gesture() {
                return Some(GestureBlockReason::CanvasTool);
            }
            if overlay.is_rubber_banding() {
                return Some(GestureBlockReason::RubberBand);
            }
            if overlay.is_editing_label() {
                return Some(GestureBlockReason::InlineLabelEditor);
            }
        }
        if canvas.is_navigating() {
            return Some(GestureBlockReason::CanvasNavigation);
        }
        let instrument_drag = workspace
            .instrument_layer()
            .is_some_and(|layer| layer.read(cx).is_dragging());
        if workspace.splitter_dragging() || instrument_drag {
            return Some(GestureBlockReason::WorkspaceDrag);
        }
        None
    }

    /// Whether any gesture blocks a mutation of `target`.
    pub fn is_active(workspace: &Workspace, target: &Entity<Document>, cx: &App) -> bool {
        Self::active_reason(workspace, target, cx).is_some()
    }

    /// `Ok` when `target` may be mutated now, else the retryable `user_gesture_in_progress`.
    pub fn check(
        workspace: &Workspace,
        target: &Entity<Document>,
        cx: &App,
    ) -> Result<(), AgentError> {
        if Self::is_active(workspace, target, cx) {
            Err(AgentError::new(ErrorKind::UserGestureInProgress))
        } else {
            Ok(())
        }
    }
}

/// Where a handle's document lives between turns.
enum Binding {
    /// A workspace tab.
    Tab(WeakEntity<Document>),
    /// Built by the service during this turn (`new`, `open`); its tab is made at check-in.
    Pending,
}

/// Why a handle has no document in this turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unavailable {
    /// The tab was closed (`document_not_found`).
    Gone,
    /// The tab is loading, saving or failed (`io_error`, retryable).
    NotReady,
}

struct Slot {
    binding: Binding,
    /// The tab's document, owned by the host for the length of one turn.
    doc: Option<Doc>,
    unavailable: Option<Unavailable>,
    gesture: Option<GestureBlockReason>,
    /// Changes committed this turn, in order, for `OverlayView::on_doc_change` (D7).
    changes: Vec<Change>,
    /// `close` dropped the document this turn; its tab closes at check-in.
    closed: bool,
}

impl Slot {
    fn new(binding: Binding, doc: Option<Doc>) -> Self {
        Self {
            binding,
            doc,
            unavailable: None,
            gesture: None,
            changes: Vec::new(),
            closed: false,
        }
    }
}

/// The app's document host (mcp-plan.md 11.6.1): each monotonic [`DocHandle`] maps to a
/// workspace tab. Documents are reachable only inside an [`AgentHost`] turn.
#[derive(Default)]
pub struct AppDocHost {
    slots: BTreeMap<DocHandle, Slot>,
    next: u64,
    /// `close_session` is running: `remove` unbinds instead of closing the tab.
    pub(crate) detaching: bool,
    /// Handles still referenced by other active sessions during `close_session`.
    pub(crate) keep_on_detach: BTreeSet<DocHandle>,
    /// Handles whose tab disappeared since the last turn, for job cancellation.
    gone: Vec<DocHandle>,
    /// The history entry an `apply` pushed this turn, for the activity log. A validated no-op,
    /// `undo` and `redo` push none (mcp-plan.md 11.6.7).
    pushed: Option<Commit>,
}

impl AppDocHost {
    /// Returns the existing handle for `document` or binds a fresh monotonic handle to it.
    pub(crate) fn bind_tab(
        &mut self,
        document: &Entity<Document>,
    ) -> Result<DocHandle, AgentError> {
        if let Some(existing) = self.handle_of(document) {
            return Ok(existing);
        }
        let h = DocHandle(self.next);
        self.next = self.next.checked_add(1).ok_or_else(|| {
            AgentError::with_message(ErrorKind::Internal, "document handles exhausted")
        })?;
        self.slots
            .insert(h, Slot::new(Binding::Tab(document.downgrade()), None));
        Ok(h)
    }
    /// The tab bound to `h`, while it is open.
    pub fn document(&self, h: DocHandle) -> Option<Entity<Document>> {
        match &self.slots.get(&h)?.binding {
            Binding::Tab(tab) => tab.upgrade(),
            Binding::Pending => None,
        }
    }

    /// The handle bound to `document`, if any.
    pub fn handle_of(&self, document: &Entity<Document>) -> Option<DocHandle> {
        self.slots.iter().find_map(|(h, slot)| match &slot.binding {
            Binding::Tab(tab) if tab == &document.downgrade() => Some(*h),
            _ => None,
        })
    }

    /// Takes each bound tab's `Doc` and gesture state for one turn.
    fn check_out(&mut self, workspace: Option<&Entity<Workspace>>, cx: &mut App) {
        self.pushed = None;
        for (&h, slot) in &mut self.slots {
            debug_assert!(slot.doc.is_none() && slot.changes.is_empty());
            slot.gesture = None;
            slot.unavailable = None;
            let Binding::Tab(tab) = &slot.binding else {
                continue;
            };
            // A tab is bound while the workspace still lists it, whoever else holds it.
            let open = tab.upgrade().filter(|document| {
                workspace.is_some_and(|ws| ws.read(cx).documents().contains(document))
            });
            let Some(document) = open else {
                slot.unavailable = Some(Unavailable::Gone);
                self.gone.push(h);
                continue;
            };
            if document.read(cx).state() != DocState::Ready {
                slot.unavailable = Some(Unavailable::NotReady);
                continue;
            }
            slot.gesture = workspace.and_then(|workspace| {
                GestureGate::active_reason(workspace.read(cx), &document, cx)
            });
            let doc = document.read(cx).doc().clone();
            slot.doc = Some(doc.update(cx, |doc, _| std::mem::take(doc)));
        }
        self.slots
            .retain(|_, slot| slot.unavailable != Some(Unavailable::Gone));
    }

    /// Returns every checked-out `Doc` to its tab, then publishes the turn's commits, makes
    /// tabs for new documents and closes tabs for closed ones.
    fn check_in(
        &mut self,
        workspace: Option<&Entity<Workspace>>,
        names: &mut NewTabNames,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut close = Vec::new();
        let mut publish = Vec::new();
        let mut make = Vec::new();
        for (&h, slot) in &mut self.slots {
            match &slot.binding {
                Binding::Tab(tab) => {
                    let Some(document) = tab.upgrade() else {
                        continue;
                    };
                    if let Some(doc) = slot.doc.take() {
                        let entity = document.read(cx).doc().clone();
                        entity.update(cx, |live, _| *live = doc);
                    }
                    let changes = std::mem::take(&mut slot.changes);
                    if slot.closed {
                        close.push(document);
                    } else if !changes.is_empty() {
                        publish.push((document, changes));
                    }
                }
                Binding::Pending => {
                    slot.changes.clear();
                    if let Some(doc) = slot.doc.take()
                        && !slot.closed
                    {
                        make.push((h, doc));
                    }
                }
            }
        }
        for (document, changes) in publish {
            publish_changes(&document, &changes, cx);
        }
        let Some(workspace) = workspace else {
            self.slots
                .retain(|_, slot| matches!(slot.binding, Binding::Tab(_)));
            return;
        };
        for (h, doc) in make {
            let (path, name) = names.take(h);
            let entity = cx.new(|_| doc);
            let tab = workspace.update(cx, |ws, cx| ws.open_doc(entity, path, name, window, cx));
            match tab {
                Some(tab) => {
                    if let Some(slot) = self.slots.get_mut(&h) {
                        slot.binding = Binding::Tab(tab.downgrade());
                    }
                }
                None => {
                    self.slots.remove(&h);
                }
            }
        }
        self.slots
            .retain(|_, slot| !slot.closed && !matches!(slot.binding, Binding::Pending));
        for document in close {
            workspace.update(cx, |ws, cx| ws.force_close_document(&document, window, cx));
        }
    }

    fn slot(&self, h: DocHandle) -> Result<&Slot, AgentError> {
        self.slots
            .get(&h)
            .filter(|slot| !slot.closed)
            .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))
    }

    fn unavailable(slot: &Slot) -> AgentError {
        match slot.unavailable {
            Some(Unavailable::NotReady) => AgentError::new(ErrorKind::IoError),
            Some(Unavailable::Gone) | None => AgentError::new(ErrorKind::DocumentNotFound),
        }
    }

    fn commit(
        &mut self,
        h: DocHandle,
        f: impl FnOnce(&mut Doc) -> Option<Change>,
    ) -> Result<Option<Change>, AgentError> {
        let slot = self
            .slots
            .get_mut(&h)
            .filter(|slot| !slot.closed)
            .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))?;
        let Some(doc) = slot.doc.as_mut() else {
            return Err(Self::unavailable(slot));
        };
        let change = f(doc);
        if let Some(change) = &change {
            slot.changes.push(change.clone());
        }
        Ok(change)
    }
}

impl DocHost for AppDocHost {
    fn insert(&mut self, doc: Doc) -> Result<DocHandle, AgentError> {
        let h = DocHandle(self.next);
        self.next = self.next.checked_add(1).ok_or_else(|| {
            AgentError::with_message(ErrorKind::Internal, "document handles exhausted")
        })?;
        self.slots.insert(h, Slot::new(Binding::Pending, Some(doc)));
        Ok(h)
    }

    fn remove(&mut self, h: DocHandle) -> Result<(), AgentError> {
        if self.detaching {
            // Non-destructive detach (11.6.1): the person's tab stays open.
            if self.keep_on_detach.contains(&h) {
                return Ok(());
            }
            return self
                .slots
                .remove(&h)
                .map(drop)
                .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound));
        }
        let slot = self
            .slots
            .get_mut(&h)
            .filter(|slot| !slot.closed)
            .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))?;
        slot.closed = true;
        Ok(())
    }

    fn doc(&self, h: DocHandle) -> Result<&Doc, AgentError> {
        let slot = self.slot(h)?;
        slot.doc.as_ref().ok_or_else(|| Self::unavailable(slot))
    }

    fn apply(
        &mut self,
        h: DocHandle,
        c: Command,
    ) -> Result<Result<Change, CommandError>, AgentError> {
        let mut refused = None;
        let mut pushed = None;
        let change = self.commit(h, |doc| {
            let before = doc.history_cursor();
            let change = doc.apply(c).map_err(|e| refused = Some(e)).ok();
            let cursor = doc.history_cursor();
            if cursor != before {
                pushed = Some(Commit {
                    lineage: doc.lineage(),
                    cursor,
                });
            }
            change
        })?;
        if pushed.is_some() {
            self.pushed = pushed;
        }
        Ok(match (change, refused) {
            (Some(change), _) => Ok(change),
            (None, Some(e)) => Err(e),
            // Never panic mid-turn: a typed error leaves the turn's check-in intact.
            (None, None) => {
                return Err(AgentError::with_message(
                    ErrorKind::Internal,
                    "Doc::apply returned neither a change nor an error",
                ));
            }
        })
    }

    fn undo(&mut self, h: DocHandle) -> Result<Option<Change>, AgentError> {
        self.commit(h, Doc::undo)
    }

    fn redo(&mut self, h: DocHandle) -> Result<Option<Change>, AgentError> {
        self.commit(h, Doc::redo)
    }

    fn gesture_active(&self, h: DocHandle) -> bool {
        self.slots
            .get(&h)
            .is_some_and(|slot| slot.gesture.is_some())
    }
}

/// Notifies the tab's `Entity<Doc>` (D7, UINV6) and hands each change to its overlay.
fn publish_changes(document: &Entity<Document>, changes: &[Change], cx: &mut App) {
    let entity = document.read(cx).doc().clone();
    entity.update(cx, |_, cx| cx.notify());
    let overlay = document.read(cx).canvas().read(cx).overlay();
    if let Some(overlay) = overlay {
        overlay.update(cx, |overlay, cx| {
            for change in changes {
                overlay.on_doc_change(change, cx);
            }
        });
    }
}

/// Names and paths for the tabs that `new` and `open` create this turn.
#[derive(Default)]
pub(crate) struct NewTabNames {
    next_untitled: u32,
    /// The path the current request opens, for the handle it creates.
    opening: Option<PathBuf>,
    paths: BTreeMap<DocHandle, PathBuf>,
}

impl NewTabNames {
    fn take(&mut self, h: DocHandle) -> (Option<PathBuf>, SharedString) {
        match self.paths.remove(&h) {
            Some(path) => {
                let name = Document::name_for_path(&path);
                (Some(path), name)
            }
            None => {
                self.next_untitled = self.next_untitled.saturating_add(1);
                let name = format!("Agent document {}", self.next_untitled).into();
                (None, name)
            }
        }
    }
}

/// Document metadata returned on attach and `resources_list_changed` (mcp-plan.md 11.6.5).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AttachedDoc {
    pub doc_id: DocId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub revision: u64,
    pub dirty: bool,
}

/// Notifications emitted by [`AgentHost`] for attached local-channel bridges (A4.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentHostEvent {
    DocsListChanged {
        session: SessionId,
    },
    DocUpdated {
        session: SessionId,
        doc_id: DocId,
    },
    JobUpdated {
        session: SessionId,
        job_id: JobId,
    },
    /// The person disconnected `session`; its client is told so (mcp-plan.md 11.6.7).
    DisconnectedByUser {
        session: SessionId,
    },
}

/// The agent service hosted by one app window (mcp-plan.md 11.6.1).
pub struct AgentHost {
    window: AnyWindowHandle,
    workspace: WeakEntity<Workspace>,
    pub(crate) service: AgentService<AppDocHost>,
    pub(crate) sessions: Vec<SessionId>,
    pub(crate) attached_sessions: BTreeSet<SessionId>,
    workspace_sub: Option<Subscription>,
    tab_subs: BTreeMap<EntityId, Subscription>,
    pub(crate) names: NewTabNames,
    pub(crate) approval: crate::approval::ApprovalCoordinator,
    pub(crate) activity: ActivityLog,
}

impl EventEmitter<AgentHostEvent> for AgentHost {}

impl AgentHost {
    /// A host for `workspace` in `window` with `policy` (`mcp-plan.md` §11.6.1, §11.6.4).
    pub fn new(window: AnyWindowHandle, workspace: WeakEntity<Workspace>, policy: Policy) -> Self {
        Self {
            window,
            workspace,
            service: AgentService::new(AppDocHost::default(), policy),
            sessions: Vec::new(),
            attached_sessions: BTreeSet::new(),
            workspace_sub: None,
            tab_subs: BTreeMap::new(),
            names: NewTabNames::default(),
            approval: crate::approval::ApprovalCoordinator::default(),
            activity: ActivityLog::default(),
        }
    }

    pub(crate) fn window(&self) -> AnyWindowHandle {
        self.window
    }

    pub(crate) fn workspace(&self) -> &WeakEntity<Workspace> {
        &self.workspace
    }

    pub(crate) fn split_approval_parts(
        &mut self,
    ) -> (
        &mut AgentService<AppDocHost>,
        &mut NewTabNames,
        &mut crate::approval::ApprovalCoordinator,
    ) {
        (&mut self.service, &mut self.names, &mut self.approval)
    }

    /// The service, read-only. Its documents are reachable only inside a turn.
    pub fn service(&self) -> &AgentService<AppDocHost> {
        &self.service
    }

    /// Starts a session.
    pub fn open_session(&mut self) -> SessionId {
        let session = self.service.open_session();
        self.sessions.push(session);
        self.approval.open_session(session);
        session
    }

    /// Starts an attached local-channel session and binds every open `DocState::Ready` tab in
    /// `Workspace` in tab order (`AK6`, monotonic non-reused `DocId`s, mcp-plan.md 11.6.1).
    pub fn open_attached_session(
        &mut self,
        client: ClientKind,
        cx: &mut Context<Self>,
    ) -> (SessionId, Vec<AttachedDoc>) {
        let session = self.open_session();
        self.attached_sessions.insert(session);
        self.activity.attached(session, client);
        cx.notify();
        self.ensure_workspace_observers(cx);
        self.bind_open_tabs_into(session, cx);
        let docs = self.session_docs_snapshot(session, cx);
        (session, docs)
    }

    /// Records the name `session`'s client gave itself. It is shown and never used for a decision
    /// (AD14, mcp-plan.md 11.6.7).
    pub(crate) fn set_client_name(
        &mut self,
        session: SessionId,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        if self.activity.set_name(session, name) {
            cx.notify();
        }
    }

    /// The person ends an attached session: its client is told why, then everything it had in
    /// flight is cancelled and its tabs stay open. The client may attach again (AQ17). False if
    /// `session` is not attached.
    pub fn disconnect_session(&mut self, session: SessionId, cx: &mut Context<Self>) -> bool {
        if !self.attached_sessions.contains(&session) {
            return false;
        }
        cx.emit(AgentHostEvent::DisconnectedByUser { session });
        self.detach_session(session, cx)
    }

    /// Current metadata snapshot of every document bound in `session` (`omnia://docs` shape).
    pub fn session_docs_snapshot(&self, session: SessionId, cx: &App) -> Vec<AttachedDoc> {
        self.service
            .session_docs(session)
            .into_iter()
            .filter_map(|entry| {
                let document = self.service.host().document(entry.handle)?;
                let doc_ref = document.read(cx);
                let revision = doc_ref.doc().read(cx).revision();
                let path = entry
                    .path
                    .clone()
                    .or_else(|| doc_ref.path().map(Path::to_path_buf))
                    .map(|p| p.display().to_string());
                Some(AttachedDoc {
                    doc_id: entry.doc_id,
                    path,
                    revision,
                    dirty: doc_ref.is_modified(cx),
                })
            })
            .collect()
    }

    /// Ends a session without closing any tab (non-destructive detach, 11.6.1). Its jobs are
    /// cancelled. False if there was no such session.
    pub fn close_session(&mut self, session: SessionId) -> bool {
        self.approval.mark_session_closed_async(session);
        self.activity.detached(session);
        self.sessions.retain(|s| *s != session);
        self.attached_sessions.remove(&session);
        let keep: BTreeSet<DocHandle> = self
            .sessions
            .iter()
            .flat_map(|&s| self.service.session_docs(s).into_iter().map(|d| d.handle))
            .collect();
        self.service.host_mut().detaching = true;
        self.service.host_mut().keep_on_detach = keep;
        let closed = self.service.close_session(session);
        self.service.host_mut().keep_on_detach.clear();
        self.service.host_mut().detaching = false;
        closed
    }

    /// The tab bound to `doc_id` in `session`.
    pub fn document(&self, session: SessionId, doc_id: DocId) -> Option<Entity<Document>> {
        let h = self.service.doc_handle(session, doc_id)?;
        self.service.host().document(h)
    }

    /// Answers one request in one bounded UI-thread turn (D8).
    ///
    /// Under app-mode policy (`Tier::Edit != Allow`), approval-gated mutations cannot bypass the
    /// asynchronous approval dialog synchronously (`AD7`) and fail immediately with
    /// `unsupported_in_mode`; use [`Self::submit`] or [`Self::submit_with_cancel`].
    pub fn handle(
        &mut self,
        session: SessionId,
        req: &Request,
        cx: &mut Context<Self>,
    ) -> Response {
        let cancel = CancelToken::new();
        let mut sink = NoopProgress;
        let mut call = CallContext::new(&cancel, &mut sink);
        self.handle_with_cx(session, req, Form::Envelope, &mut call, cx)
    }

    /// Answers one request in `form` with the caller's cancellation and progress context (D8,
    /// A4.4), advancing background jobs and emitting host events as needed.
    ///
    /// Under app-mode policy (`Tier::Edit != Allow`), approval-gated mutations cannot bypass the
    /// asynchronous approval dialog synchronously (`AD7`) and fail immediately with
    /// `unsupported_in_mode`; use [`Self::submit`] or [`Self::submit_with_cancel`].
    pub fn handle_with_cx(
        &mut self,
        session: SessionId,
        req: &Request,
        form: Form,
        call: &mut CallContext<'_>,
        cx: &mut Context<Self>,
    ) -> Response {
        let app_mode = self.service.policy().decision(omnia_agent::Tier::Edit)
            != omnia_agent::approval::TierDecision::Allow;
        let gated_mutation = app_mode
            && match req.op() {
                Operation::Apply(_)
                | Operation::ApplyJob(_)
                | Operation::Undo(_)
                | Operation::Redo(_) => true,
                Operation::Save(_) => {
                    self.service.policy().decision(omnia_agent::Tier::WriteFile)
                        != omnia_agent::approval::TierDecision::Allow
                        || self
                            .service
                            .policy()
                            .decision(omnia_agent::Tier::Destructive)
                            != omnia_agent::approval::TierDecision::Allow
                }
                Operation::Close(args) => {
                    args.discard_unsaved
                        && self
                            .service
                            .policy()
                            .decision(omnia_agent::Tier::Destructive)
                            != omnia_agent::approval::TierDecision::Allow
                }
                _ => false,
            };
        if gated_mutation {
            let response = Response::new(
                None,
                None,
                Err(AgentError::with_message(
                    ErrorKind::UnsupportedInMode,
                    "synchronous handle() cannot approve mutations in app mode; use submit()",
                )),
            )
            .expect("valid error response");
            let ticket = self.begin_request(session, req, cx);
            self.finish_request(ticket, session, &response, cx);
            return omnia_agent::in_form(response, form);
        }
        self.handle_logged(session, req, form, call, cx)
    }

    /// Executes an already-authorized or non-gated request synchronously on the UI thread (D8).
    pub(crate) fn handle_internal(
        &mut self,
        session: SessionId,
        req: &Request,
        cx: &mut Context<Self>,
    ) -> Response {
        let cancel = CancelToken::new();
        let mut sink = NoopProgress;
        let mut call = CallContext::new(&cancel, &mut sink);
        self.handle_internal_with_cx(session, req, Form::Envelope, &mut call, cx)
    }

    /// Executes an already-authorized or non-gated request in `form` with caller cancellation and
    /// progress on the UI thread (D8, A4.4).
    pub(crate) fn handle_internal_with_cx(
        &mut self,
        session: SessionId,
        req: &Request,
        form: Form,
        call: &mut CallContext<'_>,
        cx: &mut Context<Self>,
    ) -> Response {
        if self.service.policy().decision(omnia_agent::Tier::Edit)
            != omnia_agent::approval::TierDecision::Allow
            && let Operation::JobCancel(args) = req.op()
        {
            self.cancel_job_approval(session, args.job_id, omnia_agent::CancelReason::Client, cx);
        }
        self.names.opening = match req.op() {
            Operation::Open(args) => Some(PathBuf::from(&args.path)),
            _ => None,
        };
        let response = self.turn(cx, |service, names| {
            let before = service.host().next;
            let response = service.handle_in_cx(session, req, form, call);
            if let Some(path) = names.opening.take()
                && let Ok(Output::Document(info)) = response.outcome()
                && service.host().next > before
            {
                let path = info.path.as_ref().map_or(path, PathBuf::from);
                names.paths.insert(DocHandle(before), path);
            }
            response
        });
        match response {
            Some(mut response) => {
                if self.service.policy().decision(omnia_agent::Tier::Edit)
                    != omnia_agent::approval::TierDecision::Allow
                    && let Operation::RequestStatus(args) = req.op()
                    && let Ok(Output::RequestStatus(omnia_agent::schema::RequestStatus::NotRun)) =
                        response.outcome()
                    && let Some(cached) = self
                        .approval
                        .lookup_request_status(session, &args.idempotency_key)
                    && let Ok(r) = Response::new(None, None, Ok(Output::RequestStatus(cached)))
                {
                    response = omnia_agent::in_form(r, form);
                }
                self.after_save(session, &response, cx);
                self.emit_call_events(session, req, &response, cx);
                response
            }
            None => closed_window(),
        }
    }

    /// Schedules `req` as its own foreground turn, after input and frames already queued (D8).
    /// When app-mode approval policy is active (`Tier::Edit != Allow`), routes Tier 1–3 calls
    /// through the non-blocking preview + modal approval pipeline (`mcp-plan.md` §11.6.4).
    pub fn submit(
        &mut self,
        session: SessionId,
        req: Request,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        self.submit_with_cancel(session, req, CancelToken::new(), cx)
    }

    /// Schedules `req` with an explicit cooperative [`CancelToken`] (for IPC bridge
    /// `notifications/cancelled`, `mcp-plan.md` §11.6.4).
    pub fn submit_with_cancel(
        &mut self,
        session: SessionId,
        req: Request,
        cancel: CancelToken,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        if self.service.policy().decision(omnia_agent::Tier::Edit)
            != omnia_agent::approval::TierDecision::Allow
        {
            return self.submit_app_request(session, req, cancel, cx);
        }
        cx.spawn(async move |this, cx| {
            this.update(cx, |host, cx| {
                if cancel.is_cancelled() {
                    let response =
                        Response::new(None, None, Err(AgentError::new(ErrorKind::Cancelled)))
                            .expect("valid cancel response");
                    let ticket = host.begin_request(session, &req, cx);
                    host.finish_request(ticket, session, &response, cx);
                    return response;
                }
                host.handle_ungated(session, &req, cx)
            })
            .unwrap_or_else(|_| closed_window())
        })
    }

    /// Advances `session`'s next active job by one step in one turn. `None` when no job is
    /// active.
    pub fn poll_job(&mut self, session: SessionId, cx: &mut Context<Self>) -> Option<JobState> {
        let state = self
            .turn(cx, |service, _| {
                let cancel = CancelToken::new();
                let mut sink = NoopProgress;
                let mut call = CallContext::new(&cancel, &mut sink);
                service.poll_job(session, &mut call)
            })
            .flatten();
        if let Some(state) = &state {
            cx.emit(AgentHostEvent::JobUpdated {
                session,
                job_id: state.job_id,
            });
        }
        state
    }

    /// Steps `session`'s jobs one foreground turn at a time until none is active.
    pub fn pump_jobs(&mut self, session: SessionId, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |host, cx| {
                if host.poll_job(session, cx).is_some() {
                    host.pump_jobs(session, cx);
                }
            });
        })
        .detach();
    }

    /// Runs `f` with every bound tab checked out, then checks them back in. `None` when the
    /// window is gone. A panic in `f` is re-raised only after every `Doc` is back in its tab.
    pub(crate) fn turn<R>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut AgentService<AppDocHost>, &mut NewTabNames) -> R,
    ) -> Option<R> {
        let workspace = self.workspace.upgrade();
        let service = &mut self.service;
        let names = &mut self.names;
        let result = self
            .window
            .update(cx, |_, window, cx| {
                checked_out(service, names, workspace.as_ref(), window, cx, f)
            })
            .ok()
            .map(|result| result.unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        let gone = std::mem::take(&mut self.service.host_mut().gone);
        let mut changed = BTreeSet::new();
        for h in gone {
            for &session in &self.sessions {
                if self.service.unbind_handle(session, h).is_some()
                    && self.attached_sessions.contains(&session)
                {
                    changed.insert(session);
                }
            }
        }
        for session in changed {
            cx.emit(AgentHostEvent::DocsListChanged { session });
        }
        self.settle_logged_jobs(cx);
        result
    }

    /// The attached sessions, in attach order (mcp-plan.md 11.6.7).
    pub fn session_views(&self) -> Vec<SessionView> {
        self.sessions
            .iter()
            .filter_map(|&session| {
                let client = self.activity.client(session)?;
                let waiting = self.pending_approval_count(session);
                Some(SessionView {
                    session,
                    client,
                    name: self.activity.name(session),
                    state: if waiting > 0 {
                        SessionState::WaitingForApproval
                    } else if self.activity.is_working(session) {
                        SessionState::Working
                    } else {
                        SessionState::Idle
                    },
                    auto_approve: self.is_session_tier1_auto_approve(session),
                    waiting,
                })
            })
            .collect()
    }

    /// What agents did, newest first (AK9, AINV15).
    pub fn activity(&self) -> impl ExactSizeIterator<Item = &ActivityEntry> {
        self.activity.entries()
    }

    /// The open design whose next Undo undoes exactly the edit of log entry `id`, or `None` when
    /// Undo must not be offered. It reads the live document, so ask again just before undoing:
    /// showing the design's tab can commit an Inspector draft (mcp-plan.md 11.6.7).
    pub fn activity_undo_target(&self, id: u64, cx: &App) -> Option<Entity<Document>> {
        let (document, commit) = self.activity.entry(id)?.undo_target()?;
        let document = document.upgrade()?;
        let workspace = self.workspace.upgrade()?;
        let open = workspace.read(cx).documents().contains(&document);
        let state = document.read(cx);
        let doc = state.doc().read(cx);
        (open
            && state.state() == DocState::Ready
            && doc.lineage() == commit.lineage
            && doc.history_cursor() == commit.cursor)
            .then_some(document)
    }

    /// Opens a log item for `req`. Every request that gets one is closed by
    /// [`Self::finish_request`], by its job, or by its session ending.
    pub(crate) fn begin_request(
        &mut self,
        session: SessionId,
        req: &Request,
        cx: &mut Context<Self>,
    ) -> Ticket {
        if !self.sessions.contains(&session) {
            return Ticket::default();
        }
        let document = op_doc_id(req.op()).and_then(|id| self.document(session, id));
        let state = document.as_ref().map(|document| document.read(cx));
        let ticket = self.activity.begin(
            session,
            req.op(),
            document.as_ref().map(Entity::downgrade),
            state.map(|state| state.name().as_ref()),
            state.map(|state| state.doc().read(cx)),
        );
        cx.notify();
        ticket
    }

    /// Closes the log item `ticket` with `response`, or leaves it waiting for the job that
    /// `response` started. Call it straight after the turn that ran the request.
    pub(crate) fn finish_request(
        &mut self,
        ticket: Ticket,
        session: SessionId,
        response: &Response,
        cx: &mut Context<Self>,
    ) {
        if !self.activity.is_open(ticket) {
            return;
        }
        let repeat = self.activity.is_repeat(ticket);
        match response.outcome() {
            Err(error) => self.activity.fail(ticket, error),
            Ok(Output::JobStarted(job) | Output::SimRun(job)) if !repeat => {
                self.activity.wait_for_job(ticket, job.job_id);
                self.settle_logged_jobs(cx);
            }
            Ok(_) => {
                if let Some(document) = response.doc_id().and_then(|d| self.document(session, d)) {
                    self.activity
                        .name_design(ticket, document.read(cx).name().as_ref());
                }
                let commit = (!repeat)
                    .then(|| self.service.host_mut().pushed.take())
                    .flatten();
                self.activity.succeed(ticket, commit);
            }
        }
        cx.notify();
    }

    /// Closes the log item of every job that has ended.
    pub(crate) fn settle_logged_jobs(&mut self, cx: &mut Context<Self>) {
        for (ticket, session, job) in self.activity.open_jobs() {
            let state = match self.service.jobs_mut(session).map(|jobs| jobs.status(job)) {
                Some(Ok(state)) => state,
                Some(Err(error)) => {
                    self.activity.fail(ticket, &error);
                    cx.notify();
                    continue;
                }
                None => continue,
            };
            match state.state {
                JobPhase::Queued | JobPhase::Running => continue,
                JobPhase::Succeeded => {
                    let commit = self.service.host_mut().pushed.take();
                    self.activity.succeed(ticket, commit);
                }
                JobPhase::Failed => {
                    let error = state
                        .error
                        .unwrap_or_else(|| AgentError::new(ErrorKind::Internal));
                    self.activity.fail(ticket, &error);
                }
                JobPhase::CancelledByClient | JobPhase::CancelledBySystem => {
                    self.activity
                        .close(ticket, ActivityOutcome::Cancelled, None);
                }
            }
            cx.notify();
        }
    }

    /// Whether the service already holds an answer for `req`'s idempotency key.
    fn answered_before(&mut self, session: SessionId, req: &Request) -> bool {
        let Some(key) = req.idempotency_key() else {
            return false;
        };
        let status = Request::new(
            Operation::RequestStatus(KeyArgs {
                idempotency_key: key.to_owned(),
            }),
            None,
        )
        .expect("valid request_status");
        // Reads the session's cache only, so it needs no turn.
        !matches!(
            self.service.handle(session, &status).outcome(),
            Ok(Output::RequestStatus(RequestStatus::NotRun)) | Err(_)
        )
    }

    /// [`Self::handle_internal_with_cx`] for a request that needs no approval, with its log entry.
    fn handle_logged(
        &mut self,
        session: SessionId,
        req: &Request,
        form: Form,
        call: &mut CallContext<'_>,
        cx: &mut Context<Self>,
    ) -> Response {
        let ticket = self.begin_request(session, req, cx);
        if self.activity.is_open(ticket)
            && !call.is_cancelled()
            && self.answered_before(session, req)
        {
            self.activity.set_approval(ticket, Approval::Repeated);
        }
        let response = self.handle_internal_with_cx(session, req, form, call, cx);
        self.finish_request(ticket, session, &response, cx);
        response
    }

    /// [`Self::handle_logged`] with no caller context.
    pub(crate) fn handle_ungated(
        &mut self,
        session: SessionId,
        req: &Request,
        cx: &mut Context<Self>,
    ) -> Response {
        let cancel = CancelToken::new();
        let mut sink = NoopProgress;
        let mut call = CallContext::new(&cancel, &mut sink);
        self.handle_logged(session, req, Form::Envelope, &mut call, cx)
    }

    /// Keeps the tab's path and modified mark in step with a successful `save` (11.6.1).
    fn after_save(&mut self, session: SessionId, response: &Response, cx: &mut Context<Self>) {
        let Ok(Output::Saved(saved)) = response.outcome() else {
            return;
        };
        let Some(document) = response.doc_id().and_then(|d| self.document(session, d)) else {
            return;
        };
        let path = PathBuf::from(&saved.path);
        document.update(cx, |document, cx| {
            if document.path() != Some(path.as_path()) {
                document.set_path(path, cx);
            }
            let cursor = document.doc().read(cx).history_cursor();
            document.mark_saved_at(cursor, cx);
        });
    }

    fn emit_call_events(
        &mut self,
        session: SessionId,
        req: &Request,
        response: &Response,
        cx: &mut Context<Self>,
    ) {
        if response.outcome().is_err() {
            return;
        }
        match (req.op(), response.outcome()) {
            (Operation::New(_) | Operation::Open(_), Ok(Output::Document(_)))
            | (Operation::Close(_), Ok(Output::Closed(_))) => {
                cx.emit(AgentHostEvent::DocsListChanged { session });
            }
            (Operation::Save(_), Ok(Output::Saved(_))) => {
                if let Some(doc_id) = response.doc_id() {
                    cx.emit(AgentHostEvent::DocUpdated { session, doc_id });
                }
                cx.emit(AgentHostEvent::DocsListChanged { session });
            }
            (Operation::ApplyJob(_), Ok(Output::JobStarted(job)))
            | (Operation::SimRun(_), Ok(Output::SimRun(job))) => {
                cx.emit(AgentHostEvent::DocsListChanged { session });
                cx.emit(AgentHostEvent::JobUpdated {
                    session,
                    job_id: job.job_id,
                });
                self.pump_jobs(session, cx);
            }
            _ => {}
        }
    }

    fn ensure_workspace_observers(&mut self, cx: &mut Context<Self>) {
        if self.workspace_sub.is_some() {
            return;
        }
        let Some(ws) = self.workspace.upgrade() else {
            return;
        };
        let sub = cx.observe(&ws, |host, ws, cx| host.sync_workspace_tabs(&ws, cx));
        self.workspace_sub = Some(sub);
        self.sync_workspace_tabs(&ws, cx);
    }

    fn bind_open_tabs_into(&mut self, session: SessionId, cx: &App) -> bool {
        let Some(ws) = self.workspace.upgrade() else {
            return false;
        };
        let docs: Vec<Entity<Document>> = ws.read(cx).documents().to_vec();
        let mut changed = false;
        for doc in docs {
            if doc.read(cx).state() != DocState::Ready {
                continue;
            }
            if let Some(h) = self.service.host().handle_of(&doc)
                && self.service.doc_id_for_handle(session, h).is_some()
            {
                continue;
            }
            let (path, saved_rev) = tab_metadata(&doc, cx);
            let existed = self.service.host().handle_of(&doc).is_some();
            let Ok(h) = self.service.host_mut().bind_tab(&doc) else {
                break;
            };
            if self.service.bind_doc(session, h, path, saved_rev).is_ok() {
                changed = true;
            } else {
                if !existed {
                    let still_used = self
                        .sessions
                        .iter()
                        .any(|&s| self.service.doc_id_for_handle(s, h).is_some());
                    if !still_used {
                        self.service.host_mut().slots.remove(&h);
                    }
                }
                break;
            }
        }
        changed
    }

    fn sync_workspace_tabs(&mut self, ws: &Entity<Workspace>, cx: &mut Context<Self>) {
        let docs: Vec<Entity<Document>> = ws.read(cx).documents().to_vec();
        let live_ids: BTreeSet<EntityId> = docs.iter().map(Entity::entity_id).collect();
        self.tab_subs.retain(|id, _| live_ids.contains(id));
        for doc in &docs {
            let id = doc.entity_id();
            self.tab_subs
                .entry(id)
                .or_insert_with(|| cx.subscribe(doc, Self::on_document_event));
        }

        let mut changed_sessions = BTreeSet::new();
        let attached: Vec<SessionId> = self.attached_sessions.iter().copied().collect();
        for session in &attached {
            if self.bind_open_tabs_into(*session, cx) {
                changed_sessions.insert(*session);
            }
        }

        let stale_handles: Vec<DocHandle> = self
            .service
            .host()
            .slots
            .iter()
            .filter_map(|(&h, slot)| match &slot.binding {
                Binding::Tab(weak) => {
                    let still_open = weak.upgrade().is_some_and(|d| docs.contains(&d));
                    (!still_open).then_some(h)
                }
                Binding::Pending => None,
            })
            .collect();
        for h in stale_handles {
            for &session in &self.sessions {
                if self.service.unbind_handle(session, h).is_some()
                    && self.attached_sessions.contains(&session)
                {
                    changed_sessions.insert(session);
                }
            }
            self.service.host_mut().slots.remove(&h);
        }

        self.settle_logged_jobs(cx);

        for session in changed_sessions {
            cx.emit(AgentHostEvent::DocsListChanged { session });
        }
    }

    fn on_document_event(
        &mut self,
        document: Entity<Document>,
        event: &DocumentEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            DocumentEvent::Loaded => {
                if let Some(ws) = self.workspace.upgrade() {
                    self.sync_workspace_tabs(&ws, cx);
                }
            }
            DocumentEvent::Changed => {
                let doc = document.read(cx).doc().read(cx);
                let now = Commit {
                    lineage: doc.lineage(),
                    cursor: doc.history_cursor(),
                };
                if self.activity.observe(now) {
                    cx.notify();
                }
                let Some(h) = self.service.host().handle_of(&document) else {
                    return;
                };
                for &session in &self.attached_sessions {
                    if let Some(doc_id) = self.service.doc_id_for_handle(session, h) {
                        cx.emit(AgentHostEvent::DocUpdated { session, doc_id });
                    }
                }
            }
            DocumentEvent::Saved => {
                let Some(h) = self.service.host().handle_of(&document) else {
                    return;
                };
                let path = document.read(cx).path().map(Path::to_path_buf);
                let rev = document.read(cx).doc().read(cx).revision();
                for &session in &self.attached_sessions {
                    if self
                        .service
                        .mark_handle_saved(session, h, path.clone(), rev)
                        && let Some(doc_id) = self.service.doc_id_for_handle(session, h)
                    {
                        cx.emit(AgentHostEvent::DocUpdated { session, doc_id });
                        cx.emit(AgentHostEvent::DocsListChanged { session });
                    }
                }
            }
            _ => {}
        }
    }
}

fn tab_metadata(document: &Entity<Document>, cx: &App) -> (Option<PathBuf>, u64) {
    let doc_ref = document.read(cx);
    let path = doc_ref.path().map(Path::to_path_buf);
    let rev = doc_ref.doc().read(cx).revision();
    let saved_rev = if doc_ref.is_modified(cx) {
        if rev == 0 { u64::MAX } else { rev - 1 }
    } else {
        rev
    };
    (path, saved_rev)
}

/// Checks every bound tab out, runs `f`, and checks them back in even when `f` panics, so a
/// tab never keeps the placeholder and its `Doc` is never stranded in a slot. The panic, if
/// any, is returned for the caller to re-raise outside GPUI's window update.
pub(crate) fn checked_out<R>(
    service: &mut AgentService<AppDocHost>,
    names: &mut NewTabNames,
    workspace: Option<&Entity<Workspace>>,
    window: &mut Window,
    cx: &mut App,
    f: impl FnOnce(&mut AgentService<AppDocHost>, &mut NewTabNames) -> R,
) -> std::thread::Result<R> {
    service.host_mut().check_out(workspace, cx);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(service, names)));
    service.host_mut().check_in(workspace, names, window, cx);
    result
}

/// The answer when the host's window has closed.
pub(crate) fn closed_window() -> Response {
    Response::new(
        None,
        None,
        Err(AgentError::with_message(
            ErrorKind::Internal,
            "the app window is closed",
        )),
    )
    .expect("an error response without a document is valid")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::{H, bounds, keys, open};
    use gpui::{Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, px};
    use omnia_agent::{
        ErrorCode, Roots,
        schema::{
            ApplyArgs, CloseArgs, EditArgs, EditOp, ItemRef, NoArgs, OrientName,
            Point as WirePoint, RevArgs,
        },
    };
    use omnia_canvas::tool::ToolState;
    use omnia_doc::{GRID_NM, ItemId, Orient, PartId, Pt};

    const RESISTOR: &str = "Resistor-IEEE-Standard";

    struct Agent {
        host: Entity<AgentHost>,
        session: SessionId,
    }

    fn attach(h: &H, cx: &mut VisualTestContext) -> Agent {
        let window = cx.update(|window, _| window.window_handle());
        let workspace = h.workspace.downgrade();
        let host = cx.new(|_| AgentHost::new(window, workspace, Policy::headless(Roots::empty())));
        let session = host.update(cx, |host, _| host.open_session());
        Agent { host, session }
    }

    fn call(agent: &Agent, op: Operation, cx: &mut VisualTestContext) -> Response {
        let req = Request::new(op, None).expect("a valid request");
        let response = agent
            .host
            .update(cx, |host, cx| host.handle(agent.session, &req, cx));
        cx.run_until_parked();
        response
    }

    fn code(response: &Response) -> Option<ErrorCode> {
        response.outcome().as_ref().err().map(AgentError::code)
    }

    fn place(designator: &str, at: Pt) -> EditOp {
        EditOp::PlacePart {
            symbol: RESISTOR.to_owned(),
            at: WirePoint(at),
            orient: OrientName(Orient::IDENTITY),
            designator: designator.to_owned(),
            value: "10k".to_owned(),
        }
    }

    fn move_r1() -> EditOp {
        EditOp::Move {
            items: vec![ItemRef(ItemId::Part(PartId(0)))],
            delta: WirePoint(Pt { x: 0, y: GRID_NM }),
            invert_follow: false,
        }
    }

    fn apply(doc_id: DocId, expected_revision: u64, op: EditOp) -> Operation {
        Operation::Apply(ApplyArgs {
            doc_id,
            expected_revision,
            operations: vec![op],
            preview_id: None,
            circuit: None,
        })
    }

    /// `new`, then one resistor R1 at the origin, in a tab the agent made (revision 1).
    fn agent_doc_with_r1(h: &H, cx: &mut VisualTestContext) -> (Agent, DocId, Entity<Document>) {
        let agent = attach(h, cx);
        let created = call(&agent, Operation::New(NoArgs {}), cx);
        let doc_id = created.doc_id().expect("new answers its doc id");
        let r = call(&agent, apply(doc_id, 0, place("R1", Pt::ZERO)), cx);
        assert_eq!(r.revision(), Some(1), "{:?}", r.outcome());
        let document = agent
            .host
            .read_with(cx, |host, _| host.document(agent.session, doc_id))
            .expect("the agent's document is a tab");
        (agent, doc_id, document)
    }

    fn revision(document: &Entity<Document>, cx: &mut VisualTestContext) -> u64 {
        cx.update(|_, cx| document.read(cx).doc().read(cx).revision())
    }

    fn screen(document: &Entity<Document>, at: Pt, cx: &mut VisualTestContext) -> Point<Pixels> {
        cx.update(|_, cx| {
            let p = document
                .read(cx)
                .canvas()
                .read(cx)
                .camera()
                .world_to_screen(at);
            Point {
                x: px(p.x as f32),
                y: px(p.y as f32),
            }
        })
    }

    fn reason(
        h: &H,
        document: &Entity<Document>,
        cx: &mut VisualTestContext,
    ) -> Option<GestureBlockReason> {
        cx.update(|_, cx| GestureGate::active_reason(h.workspace.read(cx), document, cx))
    }

    fn shift(p: Point<Pixels>, dx: f32, dy: f32) -> Point<Pixels> {
        Point {
            x: p.x + px(dx),
            y: p.y + px(dy),
        }
    }

    #[gpui::test]
    fn ainv13_agent_mutation_during_a_part_drag_is_refused_and_the_revision_does_not_change(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let (agent, d, document) = agent_doc_with_r1(&h, cx);
        let active = cx.update(|_, cx| h.workspace.read(cx).active_document().cloned());
        assert_eq!(active.as_ref(), Some(&document), "the agent's tab is shown");
        let before = cx.update(|_, cx| document.read(cx).doc().read(cx).fork());

        // A person presses on R1 and drags it, without releasing.
        let r1 = screen(&document, Pt::ZERO, cx);
        cx.simulate_mouse_move(r1, None, Modifiers::none());
        cx.simulate_mouse_down(r1, MouseButton::Left, Modifiers::none());
        let mut at = r1;
        for _ in 0..4 {
            at = shift(at, 10.0, 0.0);
            cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        }
        cx.run_until_parked();
        let canvas = cx.update(|_, cx| document.read(cx).canvas().clone());
        assert!(
            cx.update(|_, cx| matches!(canvas.read(cx).tool_state(cx), ToolState::Dragging(_))),
            "the simulated drag is under way"
        );
        assert_eq!(
            reason(&h, &document, cx),
            Some(GestureBlockReason::CanvasTool)
        );

        // Every mutating request is refused at once, retryably, and changes nothing (AINV13).
        let refused = [
            apply(d, 1, move_r1()),
            Operation::ApplyJob(EditArgs {
                doc_id: d,
                expected_revision: 1,
                operations: vec![move_r1()],
                circuit: None,
            }),
            Operation::Undo(RevArgs {
                doc_id: d,
                expected_revision: 1,
            }),
        ];
        for op in refused {
            let name = op.name();
            let r = call(&agent, op, cx);
            assert_eq!(code(&r), Some(ErrorCode::UserGestureInProgress), "{name:?}");
            assert!(r.outcome().as_ref().unwrap_err().retryable(), "{name:?}");
            assert_eq!(r.revision(), Some(1), "{name:?}");
            assert_eq!(
                revision(&document, cx),
                1,
                "{name:?}: the revision does not change"
            );
        }
        assert!(
            agent
                .host
                .read_with(cx, |host, _| host.service().list_jobs(agent.session))
                .is_empty(),
            "no job was queued"
        );
        cx.update(|_, cx| {
            assert!(
                *document.read(cx).doc().read(cx) == before,
                "AINV4: the document is unchanged"
            );
        });
        // The gesture survived the agent's turns.
        assert!(
            cx.update(|_, cx| matches!(canvas.read(cx).tool_state(cx), ToolState::Dragging(_)))
        );

        // Reads are never blocked by a gesture (AINV3).
        let validate = call(
            &agent,
            Operation::Validate(EditArgs {
                doc_id: d,
                expected_revision: 1,
                operations: vec![move_r1()],
                circuit: None,
            }),
            cx,
        );
        assert!(validate.outcome().is_ok(), "{:?}", validate.outcome());

        // Release: the person's drag commits as their own edit (revision 2); the agent's retry
        // at the new revision then succeeds.
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(reason(&h, &document, cx), None);
        assert_eq!(revision(&document, cx), 2, "the person's drag committed");
        let r = call(&agent, apply(d, 2, move_r1()), cx);
        assert!(r.outcome().is_ok(), "{:?}", r.outcome());
        assert_eq!(revision(&document, cx), 3);
    }

    #[gpui::test]
    fn gesture_gate_names_each_simulated_gesture_and_ignores_hover(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let (_agent, _d, document) = agent_doc_with_r1(&h, cx);
        let empty = screen(&document, Pt::ZERO, cx);
        let empty = shift(empty, 200.0, 150.0);

        // Hover is not a gesture.
        cx.simulate_mouse_move(empty, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(reason(&h, &document, cx), None, "hover");

        // A rubber band from empty sheet.
        cx.simulate_mouse_down(empty, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            shift(empty, 40.0, 30.0),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(
            reason(&h, &document, cx),
            Some(GestureBlockReason::RubberBand)
        );
        cx.simulate_mouse_up(
            shift(empty, 40.0, 30.0),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(reason(&h, &document, cx), None, "rubber band released");

        // A middle-button pan.
        cx.simulate_mouse_down(empty, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_move(
            shift(empty, 30.0, 0.0),
            MouseButton::Middle,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(
            reason(&h, &document, cx),
            Some(GestureBlockReason::CanvasNavigation)
        );
        cx.simulate_mouse_up(
            shift(empty, 30.0, 0.0),
            MouseButton::Middle,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(reason(&h, &document, cx), None, "pan released");

        // An anchored wire chain blocks; the armed wire tool alone does not.
        keys(cx, "w");
        cx.simulate_mouse_move(empty, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            reason(&h, &document, cx),
            None,
            "wire tool without an anchor"
        );
        cx.simulate_mouse_down(empty, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(empty, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            reason(&h, &document, cx),
            Some(GestureBlockReason::CanvasTool),
            "anchored wire"
        );
        keys(cx, "escape escape");
        assert_eq!(reason(&h, &document, cx), None, "wire chain cancelled");

        // A dock splitter drag in the workspace.
        keys(cx, "ctrl-2");
        let splitter = bounds(cx, "splitter-bottom").center();
        cx.simulate_mouse_move(splitter, None, Modifiers::none());
        cx.simulate_mouse_down(splitter, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            shift(splitter, 0.0, -20.0),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(
            reason(&h, &document, cx),
            Some(GestureBlockReason::WorkspaceDrag)
        );
        cx.simulate_mouse_up(
            shift(splitter, 0.0, -20.0),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(reason(&h, &document, cx), None, "splitter released");
    }

    #[gpui::test]
    fn agent_commits_update_the_tab_share_its_undo_history_and_detach_keeps_tabs(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let (agent, d, document) = agent_doc_with_r1(&h, cx);
        cx.update(|_, cx| {
            let doc = document.read(cx);
            assert_eq!(doc.part_count(cx), 1, "Document::sync saw the commit");
            assert!(
                doc.is_modified(cx),
                "UINV6: the agent's edit marks the tab modified"
            );
            assert!(doc.can_undo(cx));
        });
        // AD5: the agent's commit is one ordinary step in the shared history.
        keys(cx, "ctrl-z");
        assert_eq!(cx.update(|_, cx| document.read(cx).part_count(cx)), 0);
        let r = call(
            &agent,
            Operation::Redo(RevArgs {
                doc_id: d,
                expected_revision: revision(&document, cx),
            }),
            cx,
        );
        assert!(r.outcome().is_ok(), "{:?}", r.outcome());
        assert_eq!(cx.update(|_, cx| document.read(cx).part_count(cx)), 1);

        // A stale revision is refused and changes nothing (AD4).
        let rev = revision(&document, cx);
        let r = call(&agent, apply(d, rev - 1, move_r1()), cx);
        assert!(
            matches!(code(&r), Some(ErrorCode::StaleRevision)),
            "{:?}",
            r.outcome()
        );
        assert_eq!(revision(&document, cx), rev);

        // Detach leaves the person's tab open.
        let tabs = cx.update(|_, cx| h.workspace.read(cx).documents().len());
        assert!(
            agent
                .host
                .update(cx, |host, _| host.close_session(agent.session))
        );
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).documents().len()),
            tabs
        );
        assert!(cx.update(|_, cx| h.workspace.read(cx).documents().contains(&document)));
    }

    #[gpui::test]
    fn a_panic_mid_turn_returns_every_doc_to_its_tab(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let (agent, d, document) = agent_doc_with_r1(&h, cx);
        let before = cx.update(|_, cx| document.read(cx).doc().read(cx).fork());
        let window = cx.update(|window, _| window.window_handle());
        let workspace = h.workspace.clone();
        let panicked = agent.host.update(cx, |host, cx| {
            let AgentHost { service, names, .. } = host;
            window
                .update(cx, |_, window, cx| {
                    checked_out(
                        service,
                        names,
                        Some(&workspace),
                        window,
                        cx,
                        |service, _| {
                            let h = service.doc_handle(agent.session, d).unwrap();
                            assert!(service.host().doc(h).is_ok(), "the Doc is checked out");
                            panic!("a service panic mid-turn");
                        },
                    )
                })
                .unwrap()
                .is_err()
        });
        assert!(panicked);
        cx.update(|_, cx| {
            assert!(
                *document.read(cx).doc().read(cx) == before,
                "the Doc is back in its tab, not the placeholder"
            );
        });
        // The next turn sees the same document.
        let r = call(&agent, apply(d, 1, move_r1()), cx);
        assert!(r.outcome().is_ok(), "{:?}", r.outcome());
        assert_eq!(revision(&document, cx), 2);
    }

    #[gpui::test]
    fn closing_the_dock_mid_splitter_drag_clears_the_workspace_drag(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let (_agent, _d, document) = agent_doc_with_r1(&h, cx);
        keys(cx, "ctrl-2");
        let splitter = bounds(cx, "splitter-bottom").center();
        cx.simulate_mouse_move(splitter, None, Modifiers::none());
        cx.simulate_mouse_down(splitter, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            shift(splitter, 0.0, -20.0),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(
            reason(&h, &document, cx),
            Some(GestureBlockReason::WorkspaceDrag)
        );
        // The splitter disappears with its dock, so its drag-end never fires.
        keys(cx, "ctrl-2");
        assert!(cx.debug_bounds("splitter-bottom").is_none());
        assert_eq!(
            reason(&h, &document, cx),
            None,
            "the gate does not wedge closed"
        );
    }

    #[gpui::test]
    fn a_closed_tab_is_document_not_found_and_close_closes_the_agents_tab(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let (agent, d, document) = agent_doc_with_r1(&h, cx);
        let tabs = cx.update(|_, cx| h.workspace.read(cx).documents().len());

        // A clean agent document closes without the dirty-discard approval; its tab goes.
        let created = call(&agent, Operation::New(NoArgs {}), cx);
        let d2 = created.doc_id().unwrap();
        let second = agent
            .host
            .read_with(cx, |host, _| host.document(agent.session, d2))
            .unwrap();
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).documents().len()),
            tabs + 1
        );
        let r = call(
            &agent,
            Operation::Close(CloseArgs {
                doc_id: d2,
                discard_unsaved: false,
                approval: None,
            }),
            cx,
        );
        assert!(r.outcome().is_ok(), "{:?}", r.outcome());
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).documents().len()),
            tabs
        );
        assert!(!cx.update(|_, cx| h.workspace.read(cx).documents().contains(&second)));

        // The person closes the first agent tab: the agent's handle is gone.
        cx.update(|window, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.force_close_document(&document, window, cx));
        });
        cx.run_until_parked();
        let r = call(&agent, apply(d, 1, move_r1()), cx);
        assert_eq!(code(&r), Some(ErrorCode::DocumentNotFound));
    }
}
