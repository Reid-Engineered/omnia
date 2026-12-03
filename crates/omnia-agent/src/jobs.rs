//! Transport-neutral, async-free step-function job model (mcp-plan.md section 11.5, `AINV8`, `D8`).
//!
//! Long-running work is structured as a [`StepJob`] that a host advances one bounded step at a
//! time — either in a headless loop or on a background executor against a [`Doc::fork`] (`D8`) —
//! without requiring an async runtime or UI framework (`AINV8`).
//!
//! - **States** (section 11.5): `queued`, `running`, `succeeded`, `failed`,
//!   `cancelled_by_client`, `cancelled_by_system` ([`JobPhase`]).
//! - **Cooperative cancellation**: [`CancelToken`] is checked before step 0, between steps,
//!   inside steps via [`CallContext`], and after the final step before committing.
//! - **Isolation and single commit** (`AINV1`, `AD2`, `AD4`, `CD18`): editing jobs compute on a
//!   forked [`Doc`] and commit at most once at the end as a single [`Command`] through
//!   [`DocHost::apply`], and only if the target document's revision and [`DocLineage`] match the
//!   snapshot captured when the job started (and no user gesture is active, `AINV13`). Otherwise
//!   the job ends `failed` with `stale_revision` (or `user_gesture_in_progress`) and leaves the
//!   live document untouched. Non-editing jobs ([`JobOutcome::ReadOnly`]) never mutate any
//!   document.

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

use omnia_doc::{Change, Command, Doc, DocLineage};

use crate::{
    AgentError, DocHandle, DocHost, ErrorKind,
    schema::{JobId, JobPhase, JobState, Progress},
};

/// Wire-compatible progress payload (`{completed, total?, unit, message?}`, `AINV5`).
pub type JobProgress = Progress;

impl JobPhase {
    /// Whether this phase is terminal (no further transitions or steps can run).
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::CancelledByClient | Self::CancelledBySystem
        )
    }

    /// Whether this phase represents a cancellation.
    pub const fn is_cancelled(self) -> bool {
        matches!(self, Self::CancelledByClient | Self::CancelledBySystem)
    }

    /// Canonical snake_case wire name (section 11.5).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::CancelledByClient => "cancelled_by_client",
            Self::CancelledBySystem => "cancelled_by_system",
        }
    }
}

impl Progress {
    /// Creates a progress snapshot with `completed`, optional `total`, and `unit`.
    pub fn new(completed: u64, total: Option<u64>, unit: impl Into<String>) -> Self {
        Self {
            completed,
            total,
            unit: unit.into(),
            message: None,
        }
    }

    /// Attaches an optional static status message (`AD14`).
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }
}

/// Who requested cooperative cancellation (section 11.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CancelReason {
    /// Requested by the client (e.g., `omnia_job_cancel` or `notifications/cancelled`).
    Client = 1,
    /// Requested by the host or runtime (e.g., shutdown, session close, or supersession).
    System = 2,
}

impl CancelReason {
    /// The terminal [`JobPhase`] for this cancellation reason.
    pub const fn phase(self) -> JobPhase {
        match self {
            Self::Client => JobPhase::CancelledByClient,
            Self::System => JobPhase::CancelledBySystem,
        }
    }
}

const CANCEL_NONE: u8 = 0;
const CANCEL_CLIENT: u8 = CancelReason::Client as u8;
const CANCEL_SYSTEM: u8 = CancelReason::System as u8;

/// Thread-safe, lock-free cooperative cancellation token checked between steps (section 11.5).
///
/// The first cancellation wins: once cancelled by client or system, subsequent cancel requests
/// preserve the original [`CancelReason`].
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    state: Arc<AtomicU8>,
    parent: Option<Arc<CancelToken>>,
}

impl CancelToken {
    /// An uncancelled token.
    pub fn new() -> Self {
        Self::default()
    }

    /// A job observes cancellation of its originating call, while its own cancellation
    /// must not flow back to the caller or sideways into another job.
    fn child(&self) -> Self {
        Self {
            state: Arc::new(AtomicU8::new(CANCEL_NONE)),
            parent: Some(Arc::new(self.clone())),
        }
    }

    /// Requests cancellation with `reason`. Returns `true` if this call triggered cancellation,
    /// or `false` if the token was already cancelled.
    pub fn cancel(&self, reason: CancelReason) -> bool {
        if self.reason().is_some() {
            return false;
        }
        self.state
            .compare_exchange(
                CANCEL_NONE,
                reason as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// Convenience for [`CancelToken::cancel`] with [`CancelReason::Client`].
    pub fn cancel_by_client(&self) -> bool {
        self.cancel(CancelReason::Client)
    }

    /// Convenience for [`CancelToken::cancel`] with [`CancelReason::System`].
    pub fn cancel_by_system(&self) -> bool {
        self.cancel(CancelReason::System)
    }

    /// Returns the cancellation reason if cancelled, or `None`.
    pub fn reason(&self) -> Option<CancelReason> {
        let mut token = self;
        loop {
            match token.state.load(Ordering::Acquire) {
                CANCEL_CLIENT => return Some(CancelReason::Client),
                CANCEL_SYSTEM => return Some(CancelReason::System),
                _ => {}
            }
            token = token.parent.as_deref()?;
        }
    }

    /// Whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.reason().is_some()
    }

    /// Returns `Ok(())` if still active, or `Err(reason)` if cancelled.
    pub fn check(&self) -> Result<(), CancelReason> {
        match self.reason() {
            Some(reason) => Err(reason),
            None => Ok(()),
        }
    }
}

/// Receives progress updates emitted between or within job steps (section 14).
pub trait ProgressSink {
    /// Records the latest progress snapshot.
    fn report(&mut self, progress: Progress);
}

/// A [`ProgressSink`] that discards all progress updates.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopProgress;

impl ProgressSink for NoopProgress {
    fn report(&mut self, _progress: Progress) {}
}

impl ProgressSink for () {
    fn report(&mut self, _progress: Progress) {}
}

impl ProgressSink for Option<Progress> {
    fn report(&mut self, progress: Progress) {
        *self = Some(progress);
    }
}

impl ProgressSink for Vec<Progress> {
    fn report(&mut self, progress: Progress) {
        self.push(progress);
    }
}

/// Per-call cancellation and progress context passed to operations and job steps (section 14).
pub struct CallContext<'a> {
    pub cancel: &'a CancelToken,
    pub progress: &'a mut dyn ProgressSink,
}

impl<'a> CallContext<'a> {
    /// Creates a context from a cancellation token and progress sink.
    pub fn new(cancel: &'a CancelToken, progress: &'a mut dyn ProgressSink) -> Self {
        Self { cancel, progress }
    }

    /// Reports a progress snapshot.
    pub fn report(&mut self, progress: Progress) {
        self.progress.report(progress);
    }

    /// Whether cooperative cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Returns `Err(reason)` if cooperative cancellation has been requested.
    pub fn check_cancelled(&self) -> Result<(), CancelReason> {
        self.cancel.check()
    }
}

/// Live document identity captured when a document-bound job is created (`AD4`, `CD18`, `D8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocTarget {
    pub handle: DocHandle,
    pub base_revision: u64,
    pub base_lineage: DocLineage,
}

impl DocTarget {
    /// Captures the handle, revision, and lineage of `doc`.
    pub fn capture(handle: DocHandle, doc: &Doc) -> Self {
        Self {
            handle,
            base_revision: doc.revision(),
            base_lineage: doc.lineage(),
        }
    }

    /// Captures the target metadata from `host` for `handle`.
    pub fn from_host(host: &dyn DocHost, handle: DocHandle) -> Result<Self, AgentError> {
        let doc = host.doc(handle)?;
        Ok(Self::capture(handle, doc))
    }
}

/// What a finished [`StepJob`] asks the host to do at completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobOutcome {
    /// Non-editing job (e.g., analysis or future simulation): never edits any document.
    ReadOnly,
    /// Editing job: commits a single [`Command`] through [`DocHost::apply`] only if the target
    /// document's revision and lineage still match and no user gesture is active.
    Commit(Command),
}

/// Result of advancing a [`StepJob`] by one step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    /// More steps remain.
    Continue,
    /// Computation is complete with the final outcome.
    Finish(JobOutcome),
}

/// Transport-neutral, async-free step-function job (section 11.5, `AINV8`, `D8`).
///
/// An editing job must perform all intermediate computation on its own forked [`Doc`] (never
/// mutating the live document) and return [`StepOutcome::Finish`] with
/// [`JobOutcome::Commit`] at the end.
pub trait StepJob: Send {
    /// Advances the job by one bounded step.
    fn step(&mut self, cx: &mut CallContext<'_>) -> Result<StepOutcome, AgentError>;
}

/// Terminal result of running all steps of a [`StepJob`] off the host (e.g., on a background
/// executor per `D8`), before host commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionStop {
    /// All steps completed and produced an outcome; the host must still check `cancel` and
    /// document concurrency before committing.
    Finished(JobOutcome),
    /// Cancelled cooperatively before or between steps.
    Cancelled(CancelReason),
    /// Failed during stepping.
    Failed(AgentError),
}

/// Drives `job` to termination in a synchronous loop (suitable for a worker thread or
/// background executor per `D8`), checking `cancel` before every step and after the final step.
pub fn run_job_steps(
    job: &mut dyn StepJob,
    cancel: &CancelToken,
    progress: &mut dyn ProgressSink,
) -> ExecutionStop {
    loop {
        if let Some(reason) = cancel.reason() {
            return ExecutionStop::Cancelled(reason);
        }
        let mut cx = CallContext::new(cancel, progress);
        match job.step(&mut cx) {
            Ok(StepOutcome::Continue) => {}
            Ok(StepOutcome::Finish(outcome)) => {
                if let Some(reason) = cancel.reason() {
                    return ExecutionStop::Cancelled(reason);
                }
                return ExecutionStop::Finished(outcome);
            }
            Err(err) => {
                if let Some(reason) = cancel.reason() {
                    return ExecutionStop::Cancelled(reason);
                }
                return ExecutionStop::Failed(err);
            }
        }
    }
}

struct TeeProgress<'a, 'b> {
    latest: &'a mut Option<Progress>,
    external: Option<&'b mut dyn ProgressSink>,
}

impl ProgressSink for TeeProgress<'_, '_> {
    fn report(&mut self, progress: Progress) {
        *self.latest = Some(progress.clone());
        if let Some(ext) = self.external.as_deref_mut() {
            ext.report(progress);
        }
    }
}

struct JobRecord {
    id: JobId,
    phase: JobPhase,
    progress: Option<Progress>,
    error: Option<AgentError>,
    cancel: CancelToken,
    target: Option<DocTarget>,
    detached: bool,
    job: Option<Box<dyn StepJob>>,
    last_change: Option<Change>,
}

impl JobRecord {
    fn state(&self) -> JobState {
        JobState {
            job_id: self.id,
            state: self.phase,
            progress: self.progress.clone(),
            error: self.error.clone(),
        }
    }

    fn set_cancelled(&mut self, reason: CancelReason) {
        self.phase = reason.phase();
        self.error = None;
        self.job = None;
    }

    fn set_failed(&mut self, error: AgentError) {
        self.phase = JobPhase::Failed;
        self.error = Some(error);
        self.job = None;
    }

    fn set_succeeded(&mut self, change: Option<Change>) {
        self.phase = JobPhase::Succeeded;
        self.error = None;
        self.last_change = change;
        self.job = None;
    }
}

/// Host-side registry managing job lifecycles, cooperative cancellation, and atomic
/// revision/lineage-checked commits (mcp-plan.md section 11.5).
///
/// Job ids start at `j1` and are never reused; storage uses a `BTreeMap` so ordering is
/// deterministic (`AD8`).
#[derive(Default)]
pub struct JobRegistry {
    jobs: BTreeMap<JobId, JobRecord>,
    next_id: u64,
}

impl std::fmt::Debug for JobRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobRegistry")
            .field("job_count", &self.jobs.len())
            .field("next_id", &self.next_id)
            .finish()
    }
}

impl JobRegistry {
    /// Creates an empty job registry. First issued id is `j1`.
    pub fn new() -> Self {
        Self {
            jobs: BTreeMap::new(),
            next_id: 1,
        }
    }

    /// Total number of tracked jobs (active and terminal).
    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    /// Whether no jobs are tracked.
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Number of non-terminal (`queued` or `running`) jobs.
    pub fn active_count(&self) -> usize {
        self.jobs
            .values()
            .filter(|r| !r.phase.is_terminal())
            .count()
    }

    fn alloc_id(&mut self) -> Result<JobId, AgentError> {
        let raw = if self.next_id == 0 { 1 } else { self.next_id };
        self.next_id = raw
            .checked_add(1)
            .ok_or_else(|| AgentError::with_message(ErrorKind::Internal, "job ids exhausted"))?;
        Ok(JobId(raw))
    }

    fn insert_record(
        &mut self,
        target: Option<DocTarget>,
        initial_progress: Option<Progress>,
        detached: bool,
        job: Option<Box<dyn StepJob>>,
        cancel: CancelToken,
    ) -> Result<(JobId, CancelToken), AgentError> {
        let id = self.alloc_id()?;
        self.jobs.insert(
            id,
            JobRecord {
                id,
                phase: JobPhase::Queued,
                progress: initial_progress,
                error: None,
                cancel: cancel.clone(),
                target,
                detached,
                job,
                last_change: None,
            },
        );
        Ok((id, cancel))
    }

    fn record(&self, job_id: JobId) -> Result<&JobRecord, AgentError> {
        self.jobs
            .get(&job_id)
            .ok_or_else(|| AgentError::new(ErrorKind::JobNotFound))
    }

    fn record_mut(&mut self, job_id: JobId) -> Result<&mut JobRecord, AgentError> {
        self.jobs
            .get_mut(&job_id)
            .ok_or_else(|| AgentError::new(ErrorKind::JobNotFound))
    }

    /// Enqueues a standalone (non-document) job in the `queued` state.
    pub fn enqueue(
        &mut self,
        job: Box<dyn StepJob>,
        initial_progress: Option<Progress>,
    ) -> Result<JobId, AgentError> {
        self.enqueue_with_cancel(job, initial_progress, &CancelToken::new())
    }

    /// Enqueues a standalone job observing the originating call's cancellation through a child token.
    pub fn enqueue_with_cancel(
        &mut self,
        job: Box<dyn StepJob>,
        initial_progress: Option<Progress>,
        cancel: &CancelToken,
    ) -> Result<JobId, AgentError> {
        let (id, _) =
            self.insert_record(None, initial_progress, false, Some(job), cancel.child())?;
        Ok(id)
    }

    /// Forks the live document for `handle`, builds a [`StepJob`] over that fork, and enqueues
    /// it in the `queued` state tagged with the document's current revision and lineage.
    pub fn enqueue_on_doc<F, J>(
        &mut self,
        host: &dyn DocHost,
        handle: DocHandle,
        initial_progress: Option<Progress>,
        build: F,
    ) -> Result<JobId, AgentError>
    where
        F: FnOnce(Doc) -> J,
        J: StepJob + 'static,
    {
        self.enqueue_on_doc_with_cancel(host, handle, initial_progress, &CancelToken::new(), build)
    }

    /// Enqueues a document job observing the originating call's cancellation through a child token.
    pub fn enqueue_on_doc_with_cancel<F, J>(
        &mut self,
        host: &dyn DocHost,
        handle: DocHandle,
        initial_progress: Option<Progress>,
        cancel: &CancelToken,
        build: F,
    ) -> Result<JobId, AgentError>
    where
        F: FnOnce(Doc) -> J,
        J: StepJob + 'static,
    {
        let doc = host.doc(handle)?;
        let target = DocTarget::capture(handle, doc);
        let fork = doc.fork();
        let job = Box::new(build(fork));
        let (id, _) = self.insert_record(
            Some(target),
            initial_progress,
            false,
            Some(job),
            cancel.child(),
        )?;
        Ok(id)
    }

    /// Registers a detached job (e.g., driven on a background executor per `D8`) in `queued`
    /// state and returns its [`JobId`] and [`CancelToken`].
    pub fn enqueue_detached(
        &mut self,
        target: Option<DocTarget>,
        initial_progress: Option<Progress>,
    ) -> Result<(JobId, CancelToken), AgentError> {
        self.insert_record(target, initial_progress, true, None, CancelToken::new())
    }

    /// Marks a detached job as `running` (if not already terminal) and optionally updates its
    /// progress. Refuses non-detached jobs with `internal`.
    pub fn mark_running(
        &mut self,
        job_id: JobId,
        progress: Option<Progress>,
    ) -> Result<JobState, AgentError> {
        let rec = self.record_mut(job_id)?;
        if !rec.detached {
            return Err(AgentError::with_message(
                ErrorKind::Internal,
                "job is not detached",
            ));
        }
        if !rec.phase.is_terminal() {
            rec.phase = JobPhase::Running;
            if let Some(p) = progress {
                rec.progress = Some(p);
            }
        }
        Ok(rec.state())
    }

    /// Finalizes a detached job whose background [`run_job_steps`] finished, enforcing the
    /// cancellation check and single atomic revision/lineage-checked commit on `host`.
    /// Refuses non-detached jobs with `internal`.
    pub fn finish_detached(
        &mut self,
        job_id: JobId,
        stop: ExecutionStop,
        progress: Option<Progress>,
        host: &mut dyn DocHost,
    ) -> Result<JobState, AgentError> {
        let (cancel, target) = {
            let rec = self.record_mut(job_id)?;
            if !rec.detached {
                return Err(AgentError::with_message(
                    ErrorKind::Internal,
                    "job is not detached",
                ));
            }
            if rec.phase.is_terminal() {
                return Ok(rec.state());
            }
            if let Some(p) = progress {
                rec.progress = Some(p);
            }
            (rec.cancel.clone(), rec.target)
        };
        self.apply_stop(job_id, stop, &cancel, target, host)
    }

    /// Queries a job's current state (`job_not_found` if unknown).
    pub fn status(&self, job_id: JobId) -> Result<JobState, AgentError> {
        Ok(self.record(job_id)?.state())
    }

    /// Returns the committed [`Change`] if an editing job succeeded (`job_not_found` if unknown).
    pub fn last_change(&self, job_id: JobId) -> Result<Option<&Change>, AgentError> {
        Ok(self.record(job_id)?.last_change.as_ref())
    }

    /// Returns a clone of the job's cooperative [`CancelToken`] (`job_not_found` if unknown).
    pub fn cancel_token(&self, job_id: JobId) -> Result<CancelToken, AgentError> {
        Ok(self.record(job_id)?.cancel.clone())
    }

    /// Lists all tracked jobs in deterministic [`JobId`] order (`AD8`).
    pub fn list(&self) -> Vec<JobState> {
        self.jobs.values().map(JobRecord::state).collect()
    }

    /// Requests cooperative cancellation of `job_id`.
    ///
    /// If the job is still `queued` in this registry (never started), it transitions immediately
    /// to `cancelled_by_client` or `cancelled_by_system`. If it is `running` or detached, its
    /// [`CancelToken`] is set and it stops cooperatively at the next step or before commit.
    /// Terminal jobs are returned unchanged.
    pub fn cancel(&mut self, job_id: JobId, reason: CancelReason) -> Result<JobState, AgentError> {
        let rec = self.record_mut(job_id)?;
        if rec.phase.is_terminal() {
            return Ok(rec.state());
        }
        rec.cancel.cancel(reason);
        if rec.phase == JobPhase::Queued
            && !rec.detached
            && let Some(effective) = rec.cancel.reason()
        {
            rec.set_cancelled(effective);
        }
        Ok(rec.state())
    }

    /// Cancels work bound to a document being closed (A3.3). Registry-owned jobs
    /// cannot be executing concurrently with the host; detached work observes its token.
    pub fn cancel_document(&mut self, handle: DocHandle) {
        for rec in self.jobs.values_mut() {
            if !rec.phase.is_terminal() && rec.target.is_some_and(|t| t.handle == handle) {
                rec.cancel.cancel(CancelReason::System);
                if !rec.detached {
                    rec.set_cancelled(rec.cancel.reason().expect("cancelled token"));
                }
            }
        }
    }

    /// Advances `job_id` by one step against `host`.
    pub fn step_one(
        &mut self,
        job_id: JobId,
        host: &mut dyn DocHost,
    ) -> Result<JobState, AgentError> {
        self.step_one_inner(job_id, host, None)
    }

    /// Advances `job_id` by one step against `host`, forwarding any emitted progress to `sink`.
    pub fn step_one_with_sink(
        &mut self,
        job_id: JobId,
        host: &mut dyn DocHost,
        sink: &mut dyn ProgressSink,
    ) -> Result<JobState, AgentError> {
        self.step_one_inner(job_id, host, Some(sink))
    }

    fn step_one_inner(
        &mut self,
        job_id: JobId,
        host: &mut dyn DocHost,
        external_sink: Option<&mut dyn ProgressSink>,
    ) -> Result<JobState, AgentError> {
        // Phase 1: check terminal/cancellation state and temporarily take ownership of the job
        // so we can run one step without holding a borrow on `self.jobs`.
        let (mut job, cancel, target, mut progress) = {
            let rec = self.record_mut(job_id)?;
            if rec.phase.is_terminal() {
                return Ok(rec.state());
            }
            if let Some(reason) = rec.cancel.reason() {
                rec.set_cancelled(reason);
                return Ok(rec.state());
            }
            let Some(job) = rec.job.take() else {
                return Err(AgentError::with_message(
                    ErrorKind::Internal,
                    "cannot step a detached job directly",
                ));
            };
            rec.phase = JobPhase::Running;
            (job, rec.cancel.clone(), rec.target, rec.progress.clone())
        };

        // Phase 2: execute one bounded step.
        let step_result = {
            let mut tee = TeeProgress {
                latest: &mut progress,
                external: external_sink,
            };
            let mut cx = CallContext::new(&cancel, &mut tee);
            job.step(&mut cx)
        };

        // Phase 3: write back progress and handle outcome.
        {
            let rec = self.record_mut(job_id)?;
            rec.progress = progress;
        }

        match step_result {
            Ok(StepOutcome::Continue) => {
                let rec = self.record_mut(job_id)?;
                if let Some(reason) = cancel.reason() {
                    drop(job);
                    rec.set_cancelled(reason);
                } else {
                    rec.job = Some(job);
                }
                Ok(rec.state())
            }
            Ok(StepOutcome::Finish(outcome)) => {
                // Drop the job (and its fork) before committing to the live document (D8 / AD3).
                drop(job);
                self.apply_stop(
                    job_id,
                    ExecutionStop::Finished(outcome),
                    &cancel,
                    target,
                    host,
                )
            }
            Err(err) => {
                drop(job);
                let stop = match cancel.reason() {
                    Some(reason) => ExecutionStop::Cancelled(reason),
                    None => ExecutionStop::Failed(err),
                };
                self.apply_stop(job_id, stop, &cancel, target, host)
            }
        }
    }

    fn apply_stop(
        &mut self,
        job_id: JobId,
        stop: ExecutionStop,
        cancel: &CancelToken,
        target: Option<DocTarget>,
        host: &mut dyn DocHost,
    ) -> Result<JobState, AgentError> {
        let (phase, outcome_err, change) = finalize_execution(stop, cancel, target, host);
        let rec = self.record_mut(job_id)?;
        match phase {
            JobPhase::Succeeded => rec.set_succeeded(change),
            JobPhase::Failed => {
                rec.set_failed(outcome_err.unwrap_or_else(|| AgentError::new(ErrorKind::Internal)))
            }
            JobPhase::CancelledByClient => rec.set_cancelled(CancelReason::Client),
            JobPhase::CancelledBySystem => rec.set_cancelled(CancelReason::System),
            JobPhase::Queued | JobPhase::Running => {
                unreachable!("finalize_execution always produces a terminal phase")
            }
        }
        Ok(rec.state())
    }

    /// Drives `job_id` to a terminal state in a synchronous loop (`AINV8`).
    pub fn run_to_completion(
        &mut self,
        job_id: JobId,
        host: &mut dyn DocHost,
    ) -> Result<JobState, AgentError> {
        loop {
            let state = self.step_one(job_id, host)?;
            if state.state.is_terminal() {
                return Ok(state);
            }
        }
    }

    /// Advances the lowest-id non-terminal, non-detached job by one step.
    /// Returns `None` if no steppable active job exists.
    pub fn step_next(&mut self, host: &mut dyn DocHost) -> Option<JobState> {
        self.step_next_with_sink(host, &mut NoopProgress)
    }

    /// Advances the lowest-id non-terminal, non-detached job by one step, forwarding any
    /// emitted progress to `sink` (A3.2 `poll_job`).
    /// Returns `None` if no steppable active job exists.
    pub fn step_next_with_sink(
        &mut self,
        host: &mut dyn DocHost,
        sink: &mut dyn ProgressSink,
    ) -> Option<JobState> {
        let next_id = self
            .jobs
            .iter()
            .find(|(_, rec)| !rec.phase.is_terminal() && rec.job.is_some())
            .map(|(&id, _)| id)?;
        self.step_one_with_sink(next_id, host, sink).ok()
    }
}

/// Shared commit gate for both synchronous `JobRegistry` steps and detached `D8` jobs.
///
/// Enforces:
/// 1. Cooperative cancellation (`CancelToken`) checked before touching `host`.
/// 2. Non-editing jobs (`JobOutcome::ReadOnly`) never mutate any document.
/// 3. Editing jobs (`JobOutcome::Commit`) verify document existence, matching `revision` and
///    `lineage`, and no active user gesture (`AINV13`) before applying one `Command` through
///    [`DocHost::apply`] (`AINV1`, `AD2`, `AD4`).
fn finalize_execution(
    stop: ExecutionStop,
    cancel: &CancelToken,
    target: Option<DocTarget>,
    host: &mut dyn DocHost,
) -> (JobPhase, Option<AgentError>, Option<Change>) {
    if let Some(reason) = cancel.reason() {
        return (reason.phase(), None, None);
    }
    let outcome = match stop {
        ExecutionStop::Finished(outcome) => outcome,
        ExecutionStop::Cancelled(reason) => return (reason.phase(), None, None),
        ExecutionStop::Failed(err) => return (JobPhase::Failed, Some(err), None),
    };
    match outcome {
        JobOutcome::ReadOnly => (JobPhase::Succeeded, None, None),
        JobOutcome::Commit(cmd) => {
            let Some(target) = target else {
                return (
                    JobPhase::Failed,
                    Some(AgentError::with_message(
                        ErrorKind::Internal,
                        "editing job has no target document",
                    )),
                    None,
                );
            };
            let live = match host.doc(target.handle) {
                Ok(doc) => doc,
                Err(err) => return (JobPhase::Failed, Some(err), None),
            };
            let actual_rev = live.revision();
            if actual_rev != target.base_revision {
                return (
                    JobPhase::Failed,
                    Some(AgentError::new(ErrorKind::StaleRevision {
                        expected: target.base_revision,
                        actual: actual_rev,
                    })),
                    None,
                );
            }
            if live.lineage() != target.base_lineage {
                return (
                    JobPhase::Failed,
                    Some(AgentError::with_message(
                        ErrorKind::StaleRevision {
                            expected: target.base_revision,
                            actual: actual_rev,
                        },
                        format!("document lineage changed at revision {actual_rev}"),
                    )),
                    None,
                );
            }
            if host.gesture_active(target.handle) {
                return (
                    JobPhase::Failed,
                    Some(AgentError::new(ErrorKind::UserGestureInProgress)),
                    None,
                );
            }
            match host.apply(target.handle, cmd) {
                Ok(Ok(change)) => (JobPhase::Succeeded, None, Some(change)),
                Ok(Err(cmd_err)) => (JobPhase::Failed, Some(AgentError::from(cmd_err)), None),
                Err(host_err) => (JobPhase::Failed, Some(host_err), None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use omnia_doc::{CommandError, Label, PIN_LATTICE_NM, Pt};
    use proptest::prelude::*;

    use super::*;
    use crate::{
        ErrorCode, HeadlessHost, OpName, Request, Response,
        schema::{JobArgs, Output},
    };

    fn assert_send<T: Send>() {}
    fn assert_sync<T: Sync>() {}

    #[test]
    fn thread_safety_bounds_for_d8_background_execution() {
        assert_send::<Doc>();
        assert_send::<Command>();
        assert_send::<CancelToken>();
        assert_sync::<CancelToken>();
        assert_send::<DocTarget>();
        assert_send::<JobOutcome>();
        assert_send::<ExecutionStop>();
        assert_send::<Box<dyn StepJob>>();
    }

    fn label_cmd(x_steps: i32, text: &str) -> Command {
        Command::AddLabel(Label {
            at: Pt {
                x: x_steps * PIN_LATTICE_NM,
                y: 0,
            },
            text: text.into(),
        })
    }

    /// Multi-step editing job that computes on its forked `Doc` step-by-step and emits one
    /// `Command::Batch` at the end.
    struct BatchLabelsJob {
        fork: Doc,
        total_steps: usize,
        completed_steps: usize,
        cmds: Vec<Command>,
        cancel_on_final_step: Option<CancelReason>,
    }

    impl BatchLabelsJob {
        fn new(fork: Doc, total_steps: usize) -> Self {
            assert!(total_steps >= 1);
            Self {
                fork,
                total_steps,
                completed_steps: 0,
                cmds: Vec::with_capacity(total_steps),
                cancel_on_final_step: None,
            }
        }

        fn with_cancel_on_final_step(mut self, reason: CancelReason) -> Self {
            self.cancel_on_final_step = Some(reason);
            self
        }
    }

    impl StepJob for BatchLabelsJob {
        fn step(&mut self, cx: &mut CallContext<'_>) -> Result<StepOutcome, AgentError> {
            if cx.is_cancelled() {
                return Err(AgentError::new(ErrorKind::Cancelled));
            }
            let idx = self.completed_steps;
            let cmd = label_cmd(i32::try_from(idx + 1).expect("small"), &format!("N{idx}"));
            // Compute on the fork (never mutating the live document).
            self.fork.apply(cmd.clone())?;
            self.cmds.push(cmd);
            self.completed_steps += 1;

            cx.report(
                Progress::new(
                    u64::try_from(self.completed_steps).expect("u64"),
                    Some(u64::try_from(self.total_steps).expect("u64")),
                    "labels",
                )
                .with_message(format!(
                    "prepared {} of {}",
                    self.completed_steps, self.total_steps
                )),
            );

            if self.completed_steps < self.total_steps {
                Ok(StepOutcome::Continue)
            } else {
                if let Some(reason) = self.cancel_on_final_step {
                    cx.cancel.cancel(reason);
                }
                let batch = Command::Batch(std::mem::take(&mut self.cmds));
                Ok(StepOutcome::Finish(JobOutcome::Commit(batch)))
            }
        }
    }

    /// Non-editing job (e.g., simulation or analysis) that reads a fork over several steps and
    /// returns `JobOutcome::ReadOnly`.
    struct AnalysisJob {
        fork: Doc,
        total_steps: usize,
        completed_steps: usize,
        observed_labels: usize,
    }

    impl AnalysisJob {
        fn new(fork: Doc, total_steps: usize) -> Self {
            Self {
                fork,
                total_steps,
                completed_steps: 0,
                observed_labels: 0,
            }
        }
    }

    impl StepJob for AnalysisJob {
        fn step(&mut self, cx: &mut CallContext<'_>) -> Result<StepOutcome, AgentError> {
            self.observed_labels = self.fork.labels().count();
            self.completed_steps += 1;
            cx.report(Progress::new(
                u64::try_from(self.completed_steps).expect("u64"),
                Some(u64::try_from(self.total_steps).expect("u64")),
                "checks",
            ));
            if self.completed_steps < self.total_steps {
                Ok(StepOutcome::Continue)
            } else {
                Ok(StepOutcome::Finish(JobOutcome::ReadOnly))
            }
        }
    }

    /// Test host supporting gesture simulation and replacing a handle's `Doc` (to test
    /// divergent same-revision `DocLineage` checks).
    #[derive(Default)]
    struct TestHost {
        docs: BTreeMap<DocHandle, Doc>,
        next: u64,
        gesture_active: bool,
    }

    impl TestHost {
        fn swap_doc(&mut self, h: DocHandle, doc: Doc) {
            self.docs.insert(h, doc);
        }
    }

    impl DocHost for TestHost {
        fn insert(&mut self, doc: Doc) -> Result<DocHandle, AgentError> {
            let h = DocHandle(self.next);
            self.next += 1;
            self.docs.insert(h, doc);
            Ok(h)
        }

        fn remove(&mut self, h: DocHandle) -> Result<(), AgentError> {
            self.docs
                .remove(&h)
                .map(drop)
                .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))
        }

        fn doc(&self, h: DocHandle) -> Result<&Doc, AgentError> {
            self.docs
                .get(&h)
                .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))
        }

        fn apply(
            &mut self,
            h: DocHandle,
            c: Command,
        ) -> Result<Result<Change, CommandError>, AgentError> {
            let doc = self
                .docs
                .get_mut(&h)
                .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))?;
            Ok(doc.apply(c))
        }

        fn undo(&mut self, h: DocHandle) -> Result<Option<Change>, AgentError> {
            let doc = self
                .docs
                .get_mut(&h)
                .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))?;
            Ok(doc.undo())
        }

        fn redo(&mut self, h: DocHandle) -> Result<Option<Change>, AgentError> {
            let doc = self
                .docs
                .get_mut(&h)
                .ok_or_else(|| AgentError::new(ErrorKind::DocumentNotFound))?;
            Ok(doc.redo())
        }

        fn gesture_active(&self, _h: DocHandle) -> bool {
            self.gesture_active
        }
    }

    fn seeded_doc() -> Doc {
        let mut doc = Doc::new();
        doc.apply(label_cmd(0, "SEED")).expect("valid seed label");
        doc
    }

    fn validate_against_job_status_schema(state: &JobState) {
        let resp = Response::new(None, None, Ok(Output::Job(state.clone()))).unwrap();
        let bytes = resp.to_json();
        // `Response::from_slice` validates strictly against `job_status.response` JSON Schema.
        let decoded = Response::from_slice(OpName::JobStatus, bytes.as_bytes()).unwrap();
        assert_eq!(decoded, resp);
        let args = JobArgs {
            job_id: state.job_id,
        };
        let args_json = serde_json::to_string(&args).unwrap();
        assert!(args_json.contains(&state.job_id.to_string()));
    }

    #[test]
    fn a3_1_reaches_every_state_and_tracks_progress() {
        let mut host = HeadlessHost::new();
        let h = host.insert(seeded_doc()).unwrap();
        let original = host.doc(h).unwrap().fork();

        let mut reg = JobRegistry::new();
        let mut recorded_progress = Vec::new();

        // 1. Queued -> Running -> Succeeded (editing job)
        let j1 = reg
            .enqueue_on_doc(&host, h, Some(Progress::new(0, Some(3), "labels")), |f| {
                BatchLabelsJob::new(f, 3)
            })
            .unwrap();
        assert_eq!(j1, JobId(1));
        assert_eq!(reg.active_count(), 1);

        let st = reg.status(j1).unwrap();
        assert_eq!(st.state, JobPhase::Queued);
        assert_eq!(st.progress.as_ref().unwrap().completed, 0);
        validate_against_job_status_schema(&st);

        // Step 1 -> Running; live document must still equal `original` (AINV1).
        let st = reg
            .step_one_with_sink(j1, &mut host, &mut recorded_progress)
            .unwrap();
        assert_eq!(st.state, JobPhase::Running);
        assert_eq!(st.progress.as_ref().unwrap().completed, 1);
        assert_eq!(host.doc(h).unwrap(), &original);
        validate_against_job_status_schema(&st);

        // Step 2 -> Running; live document still untouched.
        let st = reg
            .step_one_with_sink(j1, &mut host, &mut recorded_progress)
            .unwrap();
        assert_eq!(st.state, JobPhase::Running);
        assert_eq!(st.progress.as_ref().unwrap().completed, 2);
        assert_eq!(host.doc(h).unwrap(), &original);

        // Step 3 -> Succeeded; single atomic commit applied.
        let st = reg
            .step_one_with_sink(j1, &mut host, &mut recorded_progress)
            .unwrap();
        assert_eq!(st.state, JobPhase::Succeeded);
        assert!(st.error.is_none());
        assert_eq!(st.progress.as_ref().unwrap().completed, 3);
        assert_eq!(reg.active_count(), 0);
        validate_against_job_status_schema(&st);

        // Exactly one undo step (`revision` 1 -> 2), 4 labels total.
        let live = host.doc(h).unwrap();
        assert_eq!(live.revision(), original.revision() + 1);
        assert_eq!(live.labels().count(), 4);
        assert!(reg.last_change(j1).unwrap().is_some());

        // Progress was strictly monotonic across all three steps.
        let completed: Vec<u64> = recorded_progress.iter().map(|p| p.completed).collect();
        assert_eq!(completed, [1, 2, 3]);

        // Undo restores `content_eq` with original (`AD5`, `INV4`).
        assert!(host.undo(h).unwrap().is_some());
        assert!(host.doc(h).unwrap().content_eq(&original));

        // 2. Non-editing job (`JobOutcome::ReadOnly`) -> Succeeded without editing live doc.
        let before_ro = host.doc(h).unwrap().fork();
        let j2 = reg
            .enqueue_on_doc(&host, h, None, |f| AnalysisJob::new(f, 2))
            .unwrap();
        assert_eq!(j2, JobId(2));
        let st = reg.step_one(j2, &mut host).unwrap();
        assert_eq!(st.state, JobPhase::Running);
        // Even if the live document changes while the read-only job runs, it never edits.
        host.apply(h, label_cmd(9, "CONCURRENT")).unwrap().unwrap();
        let expected_after_ro = host.doc(h).unwrap().fork();
        let st = reg.run_to_completion(j2, &mut host).unwrap();
        assert_eq!(st.state, JobPhase::Succeeded);
        assert!(reg.last_change(j2).unwrap().is_none());
        assert_eq!(host.doc(h).unwrap(), &expected_after_ro);
        assert_ne!(host.doc(h).unwrap(), &before_ro);

        // 3. CancelledByClient
        let j3 = reg
            .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, 3))
            .unwrap();
        let st = reg.cancel(j3, CancelReason::Client).unwrap();
        assert_eq!(st.state, JobPhase::CancelledByClient);
        assert!(st.error.is_none());
        validate_against_job_status_schema(&st);

        // 4. CancelledBySystem
        let j4 = reg
            .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, 3))
            .unwrap();
        reg.step_one(j4, &mut host).unwrap();
        reg.cancel(j4, CancelReason::System).unwrap();
        let st = reg.run_to_completion(j4, &mut host).unwrap();
        assert_eq!(st.state, JobPhase::CancelledBySystem);
        assert!(st.error.is_none());
        validate_against_job_status_schema(&st);

        // 5. Failed (stale_revision)
        let j5 = reg
            .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, 2))
            .unwrap();
        reg.step_one(j5, &mut host).unwrap();
        host.apply(h, label_cmd(10, "INTERVENING"))
            .unwrap()
            .unwrap();
        let st = reg.run_to_completion(j5, &mut host).unwrap();
        assert_eq!(st.state, JobPhase::Failed);
        assert_eq!(st.error.as_ref().unwrap().code(), ErrorCode::StaleRevision);
        validate_against_job_status_schema(&st);

        // Deterministic list order.
        let ids: Vec<JobId> = reg.list().into_iter().map(|s| s.job_id).collect();
        assert_eq!(ids, [JobId(1), JobId(2), JobId(3), JobId(4), JobId(5)]);
    }

    #[test]
    fn a3_1_cancel_at_every_step_leaves_doc_unchanged() {
        for reason in [CancelReason::Client, CancelReason::System] {
            let total_steps = 4;

            // Cancel via `CancelToken` directly before step 0 (before `step_one` is ever called).
            {
                let mut host = HeadlessHost::new();
                let h = host.insert(seeded_doc()).unwrap();
                let original = host.doc(h).unwrap().fork();
                let mut reg = JobRegistry::new();
                let id = reg
                    .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, total_steps))
                    .unwrap();
                let token = reg.cancel_token(id).unwrap();
                assert!(token.cancel(reason));
                let st = reg.run_to_completion(id, &mut host).unwrap();
                assert_eq!(st.state, reason.phase());
                assert!(st.error.is_none());
                assert_eq!(host.doc(h).unwrap(), &original);
            }

            // Cancel via `registry.cancel` while `Queued` (step 0 before start).
            {
                let mut host = HeadlessHost::new();
                let h = host.insert(seeded_doc()).unwrap();
                let original = host.doc(h).unwrap().fork();
                let mut reg = JobRegistry::new();
                let id = reg
                    .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, total_steps))
                    .unwrap();
                let st = reg.cancel(id, reason).unwrap();
                assert_eq!(st.state, reason.phase());
                let st2 = reg.run_to_completion(id, &mut host).unwrap();
                assert_eq!(st2.state, reason.phase());
                assert_eq!(host.doc(h).unwrap(), &original);
            }

            // Cancel at every intermediate step 1..total_steps.
            for cancel_after_step in 1..total_steps {
                let mut host = HeadlessHost::new();
                let h = host.insert(seeded_doc()).unwrap();
                let original = host.doc(h).unwrap().fork();
                let mut reg = JobRegistry::new();
                let id = reg
                    .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, total_steps))
                    .unwrap();
                for _ in 0..cancel_after_step {
                    let st = reg.step_one(id, &mut host).unwrap();
                    assert_eq!(st.state, JobPhase::Running);
                    assert_eq!(host.doc(h).unwrap(), &original);
                }
                let asked = reg.cancel(id, reason).unwrap();
                assert_eq!(asked.state, JobPhase::Running);
                let terminal = reg.run_to_completion(id, &mut host).unwrap();
                assert_eq!(terminal.state, reason.phase());
                assert!(terminal.error.is_none());
                assert_eq!(host.doc(h).unwrap(), &original);
            }

            // Cancel during/after the final step right before commit.
            {
                let mut host = HeadlessHost::new();
                let h = host.insert(seeded_doc()).unwrap();
                let original = host.doc(h).unwrap().fork();
                let mut reg = JobRegistry::new();
                let id = reg
                    .enqueue_on_doc(&host, h, None, |f| {
                        BatchLabelsJob::new(f, total_steps).with_cancel_on_final_step(reason)
                    })
                    .unwrap();
                let terminal = reg.run_to_completion(id, &mut host).unwrap();
                assert_eq!(terminal.state, reason.phase());
                assert!(terminal.error.is_none());
                assert_eq!(host.doc(h).unwrap(), &original);
            }

            // Detached/D8 flow: cancel after `run_job_steps` returns `Commit`, before `finish_detached`.
            {
                let mut host = HeadlessHost::new();
                let h = host.insert(seeded_doc()).unwrap();
                let original = host.doc(h).unwrap().fork();
                let target = DocTarget::from_host(&host, h).unwrap();
                let mut job = BatchLabelsJob::new(original.fork(), total_steps);
                let mut reg = JobRegistry::new();
                let (id, cancel) = reg.enqueue_detached(Some(target), None).unwrap();
                reg.mark_running(id, None).unwrap();

                let mut sink = NoopProgress;
                let stop = run_job_steps(&mut job, &cancel, &mut sink);
                assert!(matches!(
                    stop,
                    ExecutionStop::Finished(JobOutcome::Commit(_))
                ));

                // Cancel after final step finished, right before host commit.
                assert!(cancel.cancel(reason));
                let terminal = reg.finish_detached(id, stop, None, &mut host).unwrap();
                assert_eq!(terminal.state, reason.phase());
                assert!(terminal.error.is_none());
                assert_eq!(host.doc(h).unwrap(), &original);
            }
        }
    }

    #[test]
    fn a3_1_stale_revision_and_lineage_mismatch_are_refused() {
        // 1. Revision changed between fork and commit.
        let mut host = TestHost::default();
        let h = host.insert(seeded_doc()).unwrap();
        let mut reg = JobRegistry::new();
        let id = reg
            .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, 3))
            .unwrap();
        assert_eq!(
            reg.step_one(id, &mut host).unwrap().state,
            JobPhase::Running
        );

        host.apply(h, label_cmd(99, "OTHER")).unwrap().unwrap();
        let expected_live = host.doc(h).unwrap().fork();

        let st = reg.run_to_completion(id, &mut host).unwrap();
        assert_eq!(st.state, JobPhase::Failed);
        assert_eq!(
            st.error,
            Some(AgentError::new(ErrorKind::StaleRevision {
                expected: 1,
                actual: 2,
            }))
        );
        assert_eq!(host.doc(h).unwrap(), &expected_live);

        // 2. Same revision number (2) but divergent `DocLineage` (`fork` replaced live doc).
        let divergent = host.doc(h).unwrap().fork();
        assert_eq!(divergent.revision(), host.doc(h).unwrap().revision());
        assert_ne!(divergent.lineage(), host.doc(h).unwrap().lineage());

        let id2 = reg
            .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, 2))
            .unwrap();
        assert_eq!(
            reg.step_one(id2, &mut host).unwrap().state,
            JobPhase::Running
        );
        host.swap_doc(h, divergent.fork());

        let st2 = reg.run_to_completion(id2, &mut host).unwrap();
        assert_eq!(st2.state, JobPhase::Failed);
        let err = st2.error.as_ref().unwrap();
        assert_eq!(err.code(), ErrorCode::StaleRevision);
        assert_eq!(
            err.kind,
            ErrorKind::StaleRevision {
                expected: 2,
                actual: 2,
            }
        );
        assert_eq!(host.doc(h).unwrap(), &divergent);
    }

    #[test]
    fn a3_1_gesture_missing_doc_command_error_and_unknown_job() {
        let mut host = TestHost::default();
        let h = host.insert(seeded_doc()).unwrap();
        let original = host.doc(h).unwrap().fork();
        let mut reg = JobRegistry::new();

        // Unknown job ids return `job_not_found`.
        let unknown = JobId(999);
        for err in [
            reg.status(unknown).unwrap_err(),
            reg.cancel(unknown, CancelReason::Client).unwrap_err(),
            reg.step_one(unknown, &mut host).unwrap_err(),
            reg.run_to_completion(unknown, &mut host).unwrap_err(),
            reg.cancel_token(unknown).unwrap_err(),
            reg.last_change(unknown).unwrap_err(),
            reg.mark_running(unknown, None).unwrap_err(),
            reg.finish_detached(
                unknown,
                ExecutionStop::Finished(JobOutcome::ReadOnly),
                None,
                &mut host,
            )
            .unwrap_err(),
        ] {
            assert_eq!(err.code(), ErrorCode::JobNotFound);
        }

        // Unknown document handle on `enqueue_on_doc`.
        let missing_doc = DocHandle(42);
        let err = match reg.enqueue_on_doc(&host, missing_doc, None, |f| AnalysisJob::new(f, 1)) {
            Ok(_) => panic!("missing doc should fail"),
            Err(err) => err,
        };
        assert_eq!(err.code(), ErrorCode::DocumentNotFound);

        // Active gesture refuses commit (`AINV13`).
        let j_gesture = reg
            .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, 2))
            .unwrap();
        reg.step_one(j_gesture, &mut host).unwrap();
        host.gesture_active = true;
        let st = reg.run_to_completion(j_gesture, &mut host).unwrap();
        assert_eq!(st.state, JobPhase::Failed);
        assert_eq!(
            st.error.as_ref().unwrap().code(),
            ErrorCode::UserGestureInProgress
        );
        assert_eq!(host.doc(h).unwrap(), &original);
        host.gesture_active = false;

        // Document closed before commit -> `document_not_found`.
        let j_closed = reg
            .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, 2))
            .unwrap();
        reg.step_one(j_closed, &mut host).unwrap();
        host.remove(h).unwrap();
        let st = reg.run_to_completion(j_closed, &mut host).unwrap();
        assert_eq!(st.state, JobPhase::Failed);
        assert_eq!(
            st.error.as_ref().unwrap().code(),
            ErrorCode::DocumentNotFound
        );

        // Step failure (invalid command on fork) -> `Failed`, live doc untouched.
        struct FailingEditJob;
        impl StepJob for FailingEditJob {
            fn step(&mut self, _cx: &mut CallContext<'_>) -> Result<StepOutcome, AgentError> {
                Ok(StepOutcome::Finish(JobOutcome::Commit(Command::AddLabel(
                    Label {
                        at: Pt {
                            x: i32::MAX,
                            y: i32::MAX,
                        },
                        text: "OOB".into(),
                    },
                ))))
            }
        }
        let h2 = host.insert(seeded_doc()).unwrap();
        let orig2 = host.doc(h2).unwrap().fork();
        let j_fail = reg
            .enqueue_on_doc(&host, h2, None, |_| FailingEditJob)
            .unwrap();
        let st = reg.run_to_completion(j_fail, &mut host).unwrap();
        assert_eq!(st.state, JobPhase::Failed);
        assert_eq!(st.error.as_ref().unwrap().code(), ErrorCode::OutOfBounds);
        assert_eq!(host.doc(h2).unwrap(), &orig2);
    }

    #[test]
    fn a3_1_cancel_token_first_writer_wins_and_background_thread_execution() {
        let tok = CancelToken::new();
        assert!(!tok.is_cancelled());
        assert_eq!(tok.check(), Ok(()));
        assert!(tok.cancel_by_client());
        assert!(!tok.cancel_by_system());
        assert_eq!(tok.reason(), Some(CancelReason::Client));
        assert_eq!(tok.check(), Err(CancelReason::Client));

        let mut host = HeadlessHost::new();
        let h = host.insert(seeded_doc()).unwrap();
        let original = host.doc(h).unwrap().fork();

        let mut reg = JobRegistry::new();
        let target = DocTarget::from_host(&host, h).unwrap();
        let (job_id, cancel) = reg.enqueue_detached(Some(target), None).unwrap();
        reg.mark_running(job_id, Some(Progress::new(0, Some(3), "labels")))
            .unwrap();

        let mut bg_job = BatchLabelsJob::new(original.fork(), 3);
        let bg_cancel = cancel.clone();
        let handle = std::thread::spawn(move || {
            let mut latest: Option<Progress> = None;
            let stop = run_job_steps(&mut bg_job, &bg_cancel, &mut latest);
            (stop, latest)
        });
        let (stop, latest) = handle.join().unwrap();
        let st = reg
            .finish_detached(job_id, stop, latest, &mut host)
            .unwrap();
        assert_eq!(st.state, JobPhase::Succeeded);
        assert_eq!(st.progress.as_ref().unwrap().completed, 3);
        assert_eq!(host.doc(h).unwrap().labels().count(), 4);
    }

    #[test]
    fn a3_1_step_next_advances_deterministically_and_cancel_on_terminal_is_noop() {
        let mut host = HeadlessHost::new();
        let h = host.insert(seeded_doc()).unwrap();
        let mut reg = JobRegistry::new();

        assert!(reg.is_empty());
        assert!(reg.step_next(&mut host).is_none());

        let j1 = reg
            .enqueue_on_doc(&host, h, None, |f| AnalysisJob::new(f, 2))
            .unwrap();
        let j2 = reg
            .enqueue_on_doc(&host, h, None, |f| AnalysisJob::new(f, 2))
            .unwrap();
        assert_eq!(reg.len(), 2);

        // Lowest id `j1` runs first until terminal, then `j2`.
        assert_eq!(reg.step_next(&mut host).unwrap().job_id, j1);
        assert_eq!(reg.step_next(&mut host).unwrap().job_id, j1);
        assert_eq!(reg.status(j1).unwrap().state, JobPhase::Succeeded);

        // Cancelling a terminal job leaves its terminal state intact.
        assert_eq!(
            reg.cancel(j1, CancelReason::Client).unwrap().state,
            JobPhase::Succeeded
        );
        // Stepping a terminal job is an idempotent no-op.
        assert_eq!(
            reg.step_one(j1, &mut host).unwrap().state,
            JobPhase::Succeeded
        );

        assert_eq!(reg.step_next(&mut host).unwrap().job_id, j2);
        assert_eq!(reg.step_next(&mut host).unwrap().job_id, j2);
        assert!(reg.step_next(&mut host).is_none());
    }

    #[test]
    fn a3_1_request_and_phase_helpers() {
        assert!(!JobPhase::Queued.is_terminal());
        assert!(!JobPhase::Running.is_terminal());
        assert!(JobPhase::Succeeded.is_terminal());
        assert!(JobPhase::Failed.is_terminal());
        assert!(JobPhase::CancelledByClient.is_terminal());
        assert!(JobPhase::CancelledBySystem.is_terminal());
        assert!(JobPhase::CancelledByClient.is_cancelled());
        assert!(JobPhase::CancelledBySystem.is_cancelled());
        assert!(!JobPhase::Failed.is_cancelled());
        assert_eq!(JobPhase::Queued.as_str(), "queued");
        assert_eq!(JobPhase::Running.as_str(), "running");
        assert_eq!(JobPhase::Succeeded.as_str(), "succeeded");
        assert_eq!(JobPhase::Failed.as_str(), "failed");
        assert_eq!(JobPhase::CancelledByClient.as_str(), "cancelled_by_client");
        assert_eq!(JobPhase::CancelledBySystem.as_str(), "cancelled_by_system");

        // Verify `JobProgress` struct-literal compatibility via type alias.
        let p = JobProgress {
            completed: 1,
            total: Some(2),
            unit: "ops".to_owned(),
            message: Some("working".to_owned()),
        };
        assert_eq!(p.completed, 1);

        // A3.2 wired `job_status`/`job_cancel`: the decoder now accepts them.
        let raw = br#"{"op":"job_status","params":{"job_id":"j1"}}"#;
        assert_eq!(
            Request::from_slice(raw).unwrap().op().name(),
            OpName::JobStatus
        );
    }

    #[test]
    fn a3_1_detached_methods_reject_non_detached_jobs_without_mutation() {
        let mut host = HeadlessHost::new();
        let h = host.insert(seeded_doc()).unwrap();
        let original = host.doc(h).unwrap().fork();
        let mut reg = JobRegistry::new();

        let id = reg
            .enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, 2))
            .unwrap();
        assert_eq!(reg.status(id).unwrap().state, JobPhase::Queued);

        let err = reg
            .mark_running(id, Some(Progress::new(1, Some(2), "labels")))
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::Internal);
        assert_eq!(reg.status(id).unwrap().state, JobPhase::Queued);
        assert!(reg.status(id).unwrap().progress.is_none());

        let err = reg
            .finish_detached(
                id,
                ExecutionStop::Finished(JobOutcome::Commit(label_cmd(5, "SHOULD_NOT_APPLY"))),
                Some(Progress::new(2, Some(2), "labels")),
                &mut host,
            )
            .unwrap_err();
        assert_eq!(err.code(), ErrorCode::Internal);
        assert_eq!(reg.status(id).unwrap().state, JobPhase::Queued);
        assert!(reg.status(id).unwrap().progress.is_none());
        assert_eq!(host.doc(h).unwrap(), &original);

        // Because the job is still legitimately `Queued`, `cancel` transitions immediately.
        assert_eq!(
            reg.cancel(id, CancelReason::Client).unwrap().state,
            JobPhase::CancelledByClient
        );

        // Also refuse once `Running` or terminal (`Succeeded`).
        let id2 = reg
            .enqueue_on_doc(&host, h, None, |f| AnalysisJob::new(f, 2))
            .unwrap();
        assert_eq!(
            reg.step_one(id2, &mut host).unwrap().state,
            JobPhase::Running
        );
        assert_eq!(
            reg.mark_running(id2, None).unwrap_err().code(),
            ErrorCode::Internal
        );
        assert_eq!(
            reg.finish_detached(
                id2,
                ExecutionStop::Failed(AgentError::new(ErrorKind::Cancelled)),
                None,
                &mut host,
            )
            .unwrap_err()
            .code(),
            ErrorCode::Internal
        );
        assert_eq!(reg.status(id2).unwrap().state, JobPhase::Running);

        assert_eq!(
            reg.run_to_completion(id2, &mut host).unwrap().state,
            JobPhase::Succeeded
        );
        assert_eq!(
            reg.finish_detached(
                id2,
                ExecutionStop::Finished(JobOutcome::ReadOnly),
                None,
                &mut host
            )
            .unwrap_err()
            .code(),
            ErrorCode::Internal
        );
        assert_eq!(host.doc(h).unwrap(), &original);
    }

    #[test]
    fn a3_1_mid_step_cancel_on_continue_transitions_immediately_and_drops_fork() {
        use std::sync::atomic::AtomicBool;

        struct MidStepCancelJob {
            fork: Doc,
            reason: CancelReason,
            dropped: Arc<AtomicBool>,
        }

        impl Drop for MidStepCancelJob {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        impl StepJob for MidStepCancelJob {
            fn step(&mut self, cx: &mut CallContext<'_>) -> Result<StepOutcome, AgentError> {
                self.fork.apply(label_cmd(7, "FORK_ONLY"))?;
                cx.cancel.cancel(self.reason);
                cx.report(Progress::new(1, Some(3), "steps"));
                Ok(StepOutcome::Continue)
            }
        }

        for reason in [CancelReason::Client, CancelReason::System] {
            let mut host = HeadlessHost::new();
            let h = host.insert(seeded_doc()).unwrap();
            let original = host.doc(h).unwrap().fork();
            let mut reg = JobRegistry::new();

            let dropped = Arc::new(AtomicBool::new(false));
            let dropped_flag = Arc::clone(&dropped);
            let id = reg
                .enqueue_on_doc(&host, h, None, move |f| MidStepCancelJob {
                    fork: f,
                    reason,
                    dropped: dropped_flag,
                })
                .unwrap();

            let st = reg.step_one(id, &mut host).unwrap();
            assert_eq!(st.state, reason.phase());
            assert!(st.error.is_none());
            assert_eq!(st.progress.as_ref().unwrap().completed, 1);
            assert!(
                dropped.load(Ordering::SeqCst),
                "job and fork must be dropped"
            );
            assert_eq!(reg.active_count(), 0);
            assert_eq!(host.doc(h).unwrap(), &original);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Cancelling at any step (0 before start, any intermediate step, or on the final step
        /// before commit) leaves the live document `==` to the original (`INV4`, `AINV1`).
        #[test]
        fn a3_1_prop_cancel_at_any_step_preserves_document(
            total_steps in 1usize..=10,
            cancel_point in 0usize..=11,
            client_cancel in any::<bool>(),
        ) {
            let reason = if client_cancel {
                CancelReason::Client
            } else {
                CancelReason::System
            };
            let cancel_point = cancel_point % (total_steps + 1);

            let mut host = HeadlessHost::new();
            let h = host.insert(seeded_doc()).unwrap();
            let original = host.doc(h).unwrap().fork();

            let mut reg = JobRegistry::new();
            let id = if cancel_point == total_steps {
                reg.enqueue_on_doc(&host, h, None, |f| {
                    BatchLabelsJob::new(f, total_steps).with_cancel_on_final_step(reason)
                })
                .unwrap()
            } else {
                reg.enqueue_on_doc(&host, h, None, |f| BatchLabelsJob::new(f, total_steps))
                    .unwrap()
            };

            if cancel_point < total_steps {
                for _ in 0..cancel_point {
                    let st = reg.step_one(id, &mut host).unwrap();
                    prop_assert_eq!(st.state, JobPhase::Running);
                    prop_assert_eq!(host.doc(h).unwrap(), &original);
                }
                reg.cancel(id, reason).unwrap();
            }

            let terminal = reg.run_to_completion(id, &mut host).unwrap();
            prop_assert_eq!(terminal.state, reason.phase());
            prop_assert_eq!(terminal.error, None);
            prop_assert_eq!(host.doc(h).unwrap(), &original);
        }
    }
}
