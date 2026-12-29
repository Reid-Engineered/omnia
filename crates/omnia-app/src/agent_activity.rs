//! What attached agents are and what they did (A6.1; mcp-plan.md 11.6.7; AD14, AD15, AK9,
//! AINV15).
//!
//! [`crate::AgentHost`] opens one item here when it takes a request and closes it with the
//! outcome, so every finished request, job, attach and detach leaves one entry. A started job
//! keeps its request's item open until the job ends. The log is read-only to everything else: it
//! lives in memory, holds at most [`ACTIVITY_LOG_ENTRIES`], and no response or approval depends
//! on it (AINV15). Nothing here draws or runs a timer (UINV9).

use crate::document::Document;
use chrono::Timelike as _;
use gpui::{SharedString, WeakEntity};
use omnia_agent::{
    AgentError, ErrorCode, JobId, SessionId,
    schema::{DocId, EditOp, Operation},
};
use omnia_doc::{Doc, DocLineage, ItemId, TextField};
use std::{
    collections::{BTreeMap, VecDeque},
    fmt,
};

/// AK9: entries kept per app run, oldest dropped first.
pub const ACTIVITY_LOG_ENTRIES: usize = 200;

/// The most characters of any one name or value in a label, as AK9 sets for a client name.
pub const ACTIVITY_NAME_CHARS: usize = 64;

/// The client kind a local-channel handshake declares (mcp-plan.md 11.6.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientKind {
    Mcp,
    Serve,
    Call,
}

impl ClientKind {
    /// The kind named `wire` in a `hello` message.
    pub fn from_wire(wire: &str) -> Option<Self> {
        match wire {
            "mcp" => Some(Self::Mcp),
            "serve" => Some(Self::Serve),
            "call" => Some(Self::Call),
            _ => None,
        }
    }

    /// What a session is called while its client has given no name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mcp => "MCP client",
            Self::Serve => "Command-line session",
            Self::Call => "Command",
        }
    }
}

/// What an attached session is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    WaitingForApproval,
    /// A call or a job is in flight.
    Working,
    Idle,
}

impl SessionState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::WaitingForApproval => "Waiting for your approval",
            Self::Working => "Working",
            Self::Idle => "Connected, idle",
        }
    }
}

/// One attached session, as the Agent dock shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionView {
    pub session: SessionId,
    pub client: ClientKind,
    /// What the client calls itself. Self-reported, so it is only ever shown (AD14).
    pub name: Option<SharedString>,
    pub state: SessionState,
    /// "Approve undoable edits for this session" is on (AQ7).
    pub auto_approve: bool,
    /// Requests waiting for the person.
    pub waiting: usize,
}

impl SessionView {
    /// The client's own name, or what its kind is called without one.
    pub fn title(&self) -> SharedString {
        self.name
            .clone()
            .unwrap_or_else(|| self.client.label().into())
    }
}

/// How a request, job or session step ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityOutcome {
    /// Finished without needing an approval.
    Done,
    ApprovedByYou,
    ApprovedAutomatically,
    /// The stored answer to a request that had already run.
    Repeated,
    Rejected,
    /// The document moved on first (`stale_revision`).
    SheetChanged,
    Cancelled,
    Failed(ErrorCode),
}

impl ActivityOutcome {
    fn of_error(error: &AgentError) -> Self {
        match error.code() {
            ErrorCode::ApprovalDenied => Self::Rejected,
            ErrorCode::StaleRevision => Self::SheetChanged,
            ErrorCode::Cancelled => Self::Cancelled,
            code => Self::Failed(code),
        }
    }
}

impl fmt::Display for ActivityOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Done => "Done",
            Self::ApprovedByYou => "Approved by you",
            Self::ApprovedAutomatically => "Approved automatically",
            Self::Repeated => "Already answered",
            Self::Rejected => "Rejected",
            Self::SheetChanged => "Sheet changed",
            Self::Cancelled => "Cancelled",
            Self::Failed(code) => code.as_str(),
        })
    }
}

/// A local wall-clock time, shown as "20:34".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockTime {
    pub hour: u8,
    pub minute: u8,
}

impl ClockTime {
    fn now() -> Self {
        let now = chrono::Local::now();
        Self {
            hour: u8::try_from(now.hour()).unwrap_or(0),
            minute: u8::try_from(now.minute()).unwrap_or(0),
        }
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

/// The history state one commit moved a document to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Commit {
    pub(crate) lineage: DocLineage,
    pub(crate) cursor: u64,
}

/// Whether an entry's own commit is still part of its document.
#[derive(Clone, Debug)]
struct Step {
    commit: Commit,
    undone: bool,
    /// Undone and then edited over, so no redo can bring it back.
    lost: bool,
    /// The newest cursor seen. Cursors are never reissued, so a larger one is a new edit.
    newest: u64,
}

impl Step {
    /// Follows the document once per update. Omnia never undoes and edits in one update; if it
    /// did, this would miss the undo. Whether Undo is offered never depends on it.
    fn observe(&mut self, now: Commit) {
        if now.lineage != self.commit.lineage {
            return;
        }
        if !self.lost {
            if now.cursor < self.commit.cursor {
                self.undone = true;
            } else if self.undone {
                if now.cursor > self.newest {
                    self.lost = true;
                } else {
                    self.undone = false;
                }
            }
        }
        self.newest = self.newest.max(now.cursor);
    }
}

/// One line of the activity log.
#[derive(Clone, Debug)]
pub struct ActivityEntry {
    /// Never reused within an app run.
    pub id: u64,
    pub time: ClockTime,
    pub session: SessionId,
    /// `None` only for a session that did not attach through the local channel.
    pub client: Option<ClientKind>,
    /// Inert text: control characters removed and every name cut (AD14).
    pub label: SharedString,
    /// The design's name when the request was taken.
    pub design: Option<SharedString>,
    /// How many identical reads this entry stands for.
    pub count: usize,
    pub outcome: ActivityOutcome,
    /// The edit was accepted but left the document as it was.
    pub no_change: bool,
    is_read: bool,
    document: Option<WeakEntity<Document>>,
    step: Option<Step>,
}

impl ActivityEntry {
    /// Whether this entry's edit has been undone.
    pub fn undone(&self) -> bool {
        self.step.as_ref().is_some_and(|step| step.undone)
    }

    /// The document and the state its cursor must rest on for Undo to undo this entry's edit.
    pub(crate) fn undo_target(&self) -> Option<(&WeakEntity<Document>, Commit)> {
        Some((self.document.as_ref()?, self.step.as_ref()?.commit))
    }
}

/// What a request does to the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Repeats join into one entry.
    Read,
    Edit,
    Other,
}

/// How an open item was allowed to finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Approval {
    ByYou,
    Automatic,
    /// Nothing ran: an earlier answer was returned.
    Repeated,
}

struct OpenItem {
    session: SessionId,
    kind: Kind,
    label: SharedString,
    design: Option<SharedString>,
    document: Option<WeakEntity<Document>>,
    job: Option<JobId>,
    approval: Option<Approval>,
}

/// An item the log is waiting on. The zero ticket is never open, so closing it does nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Ticket(u64);

/// The attached sessions' client kinds and names, the items in flight and the finished entries.
#[derive(Default)]
pub(crate) struct ActivityLog {
    /// Newest first.
    entries: VecDeque<ActivityEntry>,
    last_id: u64,
    open: BTreeMap<Ticket, OpenItem>,
    clients: BTreeMap<SessionId, ClientKind>,
    names: BTreeMap<SessionId, SharedString>,
    /// Stops recording, so a test can compare responses with the log on and off (AINV15).
    #[cfg(test)]
    pub(crate) off: bool,
}

impl ActivityLog {
    pub(crate) fn entries(&self) -> impl ExactSizeIterator<Item = &ActivityEntry> {
        self.entries.iter()
    }

    pub(crate) fn entry(&self, id: u64) -> Option<&ActivityEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub(crate) fn client(&self, session: SessionId) -> Option<ClientKind> {
        self.clients.get(&session).copied()
    }

    pub(crate) fn name(&self, session: SessionId) -> Option<SharedString> {
        self.names.get(&session).cloned()
    }

    /// Records what `session`'s client calls itself, as inert text. False if nothing is left to
    /// show or the session is not attached.
    pub(crate) fn set_name(&mut self, session: SessionId, name: &str) -> bool {
        let name = inert(name.trim_start());
        let name = name.trim();
        if name.is_empty() || !self.clients.contains_key(&session) {
            return false;
        }
        self.names.insert(session, name.to_owned().into());
        true
    }

    pub(crate) fn is_working(&self, session: SessionId) -> bool {
        self.open.values().any(|item| item.session == session)
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    pub(crate) fn attached(&mut self, session: SessionId, client: ClientKind) {
        self.clients.insert(session, client);
        self.session_entry(session, "Connected");
    }

    /// Ends `session`: whatever it still had in flight was cancelled with it.
    pub(crate) fn detached(&mut self, session: SessionId) {
        let open: Vec<Ticket> = self
            .open
            .iter()
            .filter(|(_, item)| item.session == session)
            .map(|(&ticket, _)| ticket)
            .collect();
        for ticket in open {
            self.close(ticket, ActivityOutcome::Cancelled, None);
        }
        if self.clients.contains_key(&session) {
            self.session_entry(session, "Disconnected");
            self.clients.remove(&session);
            self.names.remove(&session);
        }
    }

    fn session_entry(&mut self, session: SessionId, label: &'static str) {
        self.push(
            OpenItem {
                session,
                kind: Kind::Other,
                label: label.into(),
                design: None,
                document: None,
                job: None,
                approval: None,
            },
            ActivityOutcome::Done,
            None,
        );
    }

    /// Opens an item for `op`. `doc` is the document it names, before the request runs.
    pub(crate) fn begin(
        &mut self,
        session: SessionId,
        op: &Operation,
        document: Option<WeakEntity<Document>>,
        design: Option<&str>,
        doc: Option<&Doc>,
    ) -> Ticket {
        #[cfg(test)]
        if self.off {
            return Ticket::default();
        }
        let (kind, label) = describe(op, doc);
        let ticket = Ticket(self.next_id());
        self.open.insert(
            ticket,
            OpenItem {
                session,
                kind,
                label,
                design: design.map(|name| inert(name).into()),
                document,
                job: None,
                approval: None,
            },
        );
        ticket
    }

    pub(crate) fn is_open(&self, ticket: Ticket) -> bool {
        self.open.contains_key(&ticket)
    }

    /// Names the design of an item whose request created it (`new`, `open`).
    pub(crate) fn name_design(&mut self, ticket: Ticket, name: &str) {
        if let Some(item) = self.open.get_mut(&ticket)
            && item.design.is_none()
        {
            item.design = Some(inert(name).into());
        }
    }

    pub(crate) fn set_approval(&mut self, ticket: Ticket, approval: Approval) {
        if let Some(item) = self.open.get_mut(&ticket) {
            item.approval = Some(approval);
        }
    }

    /// Whether `ticket` only returns an earlier answer.
    pub(crate) fn is_repeat(&self, ticket: Ticket) -> bool {
        self.open
            .get(&ticket)
            .is_some_and(|item| item.approval == Some(Approval::Repeated))
    }

    /// Keeps `ticket` open until `job` ends.
    pub(crate) fn wait_for_job(&mut self, ticket: Ticket, job: JobId) {
        if let Some(item) = self.open.get_mut(&ticket) {
            item.job = Some(job);
        }
    }

    pub(crate) fn open_jobs(&self) -> Vec<(Ticket, SessionId, JobId)> {
        self.open
            .iter()
            .filter_map(|(&ticket, item)| Some((ticket, item.session, item.job?)))
            .collect()
    }

    /// Closes `ticket` after a success. `commit` is the history entry it pushed, if any.
    pub(crate) fn succeed(&mut self, ticket: Ticket, commit: Option<Commit>) {
        let outcome = match self.open.get(&ticket).and_then(|item| item.approval) {
            None => ActivityOutcome::Done,
            Some(Approval::ByYou) => ActivityOutcome::ApprovedByYou,
            Some(Approval::Automatic) => ActivityOutcome::ApprovedAutomatically,
            Some(Approval::Repeated) => ActivityOutcome::Repeated,
        };
        self.close(ticket, outcome, commit);
    }

    pub(crate) fn fail(&mut self, ticket: Ticket, error: &AgentError) {
        // A stored refusal is not a second refusal; a key conflict is a new answer.
        let outcome = if self.is_repeat(ticket) && error.code() != ErrorCode::IdempotencyConflict {
            ActivityOutcome::Repeated
        } else {
            ActivityOutcome::of_error(error)
        };
        self.close(ticket, outcome, None);
    }

    /// Closing a ticket twice is harmless: only the first outcome is kept.
    pub(crate) fn close(
        &mut self,
        ticket: Ticket,
        outcome: ActivityOutcome,
        commit: Option<Commit>,
    ) {
        if let Some(item) = self.open.remove(&ticket) {
            self.push(item, outcome, commit);
        }
    }

    fn push(&mut self, item: OpenItem, outcome: ActivityOutcome, commit: Option<Commit>) {
        #[cfg(test)]
        if self.off {
            return;
        }
        let is_read = item.kind == Kind::Read;
        let mut entry = ActivityEntry {
            id: self.next_id(),
            time: ClockTime::now(),
            session: item.session,
            client: self.client(item.session),
            label: item.label,
            design: item.design,
            count: 1,
            outcome,
            no_change: item.kind == Kind::Edit
                && commit.is_none()
                && matches!(
                    outcome,
                    ActivityOutcome::Done
                        | ActivityOutcome::ApprovedByYou
                        | ActivityOutcome::ApprovedAutomatically
                ),
            is_read,
            document: item.document,
            step: commit.map(|commit| Step {
                commit,
                undone: false,
                lost: false,
                newest: commit.cursor,
            }),
        };
        // A read repeats an earlier one if its session has done nothing but read since. Other
        // sessions do not matter, so two agents polling at once still leave one entry each.
        if is_read
            && let Some(at) = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, old)| old.session == entry.session)
                .take_while(|(_, old)| old.is_read)
                .find(|(_, old)| {
                    old.label == entry.label
                        && old.document == entry.document
                        && old.outcome == entry.outcome
                })
                .map(|(at, _)| at)
            && let Some(old) = self.entries.remove(at)
        {
            entry.id = old.id;
            entry.count += old.count;
        }
        self.entries.push_front(entry);
        self.entries.truncate(ACTIVITY_LOG_ENTRIES);
    }

    /// Notes where a document's history now rests, to tell which entries are undone. Returns
    /// whether any entry changed.
    pub(crate) fn observe(&mut self, now: Commit) -> bool {
        let mut changed = false;
        for step in self.entries.iter_mut().filter_map(|e| e.step.as_mut()) {
            let undone = step.undone;
            step.observe(now);
            changed |= step.undone != undone;
        }
        changed
    }
}

/// `text` as inert, bounded label text: no control, line-break or bidirectional formatting
/// characters, and at most [`ACTIVITY_NAME_CHARS`] characters (AD14, AK9).
pub(crate) fn inert(text: &str) -> String {
    let mut chars = text.chars().filter(|c| {
        !c.is_control()
            && !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    });
    let mut out: String = chars.by_ref().take(ACTIVITY_NAME_CHARS).collect();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The document `op` names, if any. Exhaustive, so a new operation needs an answer.
pub(crate) fn op_doc_id(op: &Operation) -> Option<DocId> {
    match op {
        Operation::Capabilities(_)
        | Operation::New(_)
        | Operation::Open(_)
        | Operation::RequestStatus(_)
        | Operation::JobStatus(_)
        | Operation::JobCancel(_) => None,
        Operation::Close(a) => Some(a.doc_id),
        Operation::Inspect(a) => Some(a.doc_id),
        Operation::Query(a) => Some(a.doc_id),
        Operation::Nets(a) => Some(a.doc_id),
        Operation::Validate(a) | Operation::Preview(a) | Operation::ApplyJob(a) => Some(a.doc_id),
        Operation::Apply(a) => Some(a.doc_id),
        Operation::Undo(a) | Operation::Redo(a) => Some(a.doc_id),
        Operation::Save(a) => Some(a.doc_id),
        Operation::Route(a) => Some(a.doc_id),
        Operation::Snap(a) => Some(a.doc_id),
        Operation::Hit(a) => Some(a.doc_id),
        Operation::RenderSvg(a) => Some(a.doc_id),
        Operation::SimErc(a) => Some(a.doc_id),
        Operation::SimRun(a) => Some(a.doc_id),
        Operation::SimResults(a) => Some(a.doc_id),
        Operation::SimMeasure(a) => Some(a.doc_id),
        Operation::Context(a) => Some(a.doc_id),
    }
}

fn describe(op: &Operation, doc: Option<&Doc>) -> (Kind, SharedString) {
    let (kind, label) = match op {
        Operation::Apply(a) => return (Kind::Edit, describe_edit(&a.operations, doc).into()),
        Operation::ApplyJob(a) => return (Kind::Edit, describe_edit(&a.operations, doc).into()),
        Operation::Capabilities(_) => (Kind::Read, "Read what Omnia can do"),
        Operation::New(_) => (Kind::Other, "Made a new design"),
        Operation::Open(_) => (Kind::Other, "Opened a design"),
        Operation::Close(_) => (Kind::Other, "Closed a design"),
        Operation::Save(_) => (Kind::Other, "Saved a design"),
        Operation::Undo(_) => (Kind::Other, "Undid an edit"),
        Operation::Redo(_) => (Kind::Other, "Redid an edit"),
        Operation::JobCancel(_) => (Kind::Other, "Asked to cancel a job"),
        Operation::SimRun(_) => (Kind::Other, "Ran a simulation"),
        Operation::Inspect(_) => (Kind::Read, "Read the design"),
        Operation::Query(_) => (Kind::Read, "Looked up items"),
        Operation::Nets(_) => (Kind::Read, "Read the nets"),
        Operation::Validate(_) => (Kind::Read, "Checked an edit"),
        Operation::Preview(_) => (Kind::Read, "Previewed an edit"),
        Operation::RequestStatus(_) => (Kind::Read, "Checked a request"),
        Operation::Route(_) => (Kind::Read, "Planned a wire"),
        Operation::Snap(_) => (Kind::Read, "Looked up a snap point"),
        Operation::Hit(_) => (Kind::Read, "Looked up a position"),
        Operation::RenderSvg(_) => (Kind::Read, "Drew the sheet"),
        Operation::JobStatus(_) => (Kind::Read, "Checked a job"),
        Operation::SimErc(_) => (Kind::Read, "Checked ERC"),
        Operation::SimResults(_) => (Kind::Read, "Read simulation results"),
        Operation::SimMeasure(_) => (Kind::Read, "Measured simulation results"),
        Operation::Context(_) => (Kind::Read, "Read the circuit"),
    };
    (kind, label.into())
}

/// The inert name of `item`, or `None` for a wire, a nameless item or one not in `doc`.
fn item_name(item: ItemId, doc: Option<&Doc>) -> Option<String> {
    let name = match item {
        ItemId::Part(id) => &doc?.part(id)?.designator,
        ItemId::Label(id) => &doc?.label(id)?.text,
        ItemId::Wire(_) => return None,
    };
    Some(inert(name)).filter(|name| !name.is_empty())
}

/// Names one operation's part, or counts what several do ("Added 6 parts and 4 wires").
fn describe_edit(ops: &[EditOp], doc: Option<&Doc>) -> String {
    let items = |verb: &str, items: &[omnia_agent::schema::ItemRef]| {
        let name = match items {
            [one] => item_name(one.0, doc),
            _ => None,
        };
        let what = name.unwrap_or_else(|| plural(items.len(), "item", "items"));
        format!("{verb} {what}")
    };
    if let [op] = ops {
        match op {
            EditOp::PlacePart { designator, .. } => {
                let name = inert(designator);
                return if name.is_empty() {
                    "Added 1 part".into()
                } else {
                    format!("Added {name}")
                };
            }
            EditOp::Move { items: moved, .. } => return items("Moved", moved),
            EditOp::Reorient { items: turned, .. } => return items("Turned", turned),
            EditOp::Delete {
                items: deleted,
                with_wires,
            } => {
                let label = items("Deleted", deleted);
                return if *with_wires {
                    format!("{label} with wires")
                } else {
                    label
                };
            }
            EditOp::SetText { item, field, text } => {
                let old = item_name(item.0, doc);
                let new = inert(text);
                return match field.0 {
                    TextField::Value => {
                        format!("Set {} to {new}", old.as_deref().unwrap_or("a value"))
                    }
                    TextField::Designator => {
                        format!("Renamed {} to {new}", old.as_deref().unwrap_or("a part"))
                    }
                    TextField::Label => {
                        format!("Changed {} to {new}", old.as_deref().unwrap_or("a label"))
                    }
                };
            }
            EditOp::AddWires { .. } | EditOp::AddLabel { .. } => {}
        }
    }
    let (mut parts, mut wires, mut labels) = (0, 0, 0);
    let (mut moved, mut turned, mut deleted, mut texts) = (0, 0, 0, 0);
    for op in ops {
        match op {
            EditOp::PlacePart { .. } => parts += 1,
            EditOp::AddWires { wires: added } => wires += added.len(),
            EditOp::AddLabel { .. } => labels += 1,
            EditOp::Move { items, .. } => moved += items.len(),
            EditOp::Reorient { items, .. } => turned += items.len(),
            EditOp::Delete { items, .. } => deleted += items.len(),
            EditOp::SetText { .. } => texts += 1,
        }
    }
    let added: Vec<String> = [
        (parts, "part", "parts"),
        (wires, "wire", "wires"),
        (labels, "label", "labels"),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, one, many)| plural(n, one, many))
    .collect();
    let mut clauses = Vec::new();
    match added.as_slice() {
        [] => {}
        [one] => clauses.push(format!("added {one}")),
        [first @ .., last] => clauses.push(format!("added {} and {last}", first.join(", "))),
    }
    for (n, verb, one, many) in [
        (moved, "moved", "item", "items"),
        (turned, "turned", "item", "items"),
        (deleted, "deleted", "item", "items"),
        (texts, "changed", "text", "texts"),
    ] {
        if n > 0 {
            clauses.push(format!("{verb} {}", plural(n, one, many)));
        }
    }
    let mut label = clauses.join(", ");
    if let Some(first) = label.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    if label.is_empty() {
        label.push_str("Made no edits");
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AgentHost,
        approval::app_policy,
        document::DocumentEvent,
        shell::test_support::{H, open},
    };
    use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
    use omnia_agent::{
        CancelReason, CancelToken, Policy, Request, Response, Roots,
        schema::{
            ApplyArgs, EditArgs, InspectArgs, ItemRef, JobArgs, NoArgs, OrientName, Output,
            Point as WirePoint, RevArgs, TextFieldName,
        },
    };
    use omnia_doc::{Command, GRID_NM, Label, LabelId, Orient, PartId, Pt};
    use std::{cell::RefCell, rc::Rc};

    fn at(x: i32) -> WirePoint {
        WirePoint(Pt {
            x: x * 8 * GRID_NM,
            y: 0,
        })
    }

    fn place(designator: &str, x: i32) -> EditOp {
        EditOp::PlacePart {
            symbol: "Resistor-IEEE-Standard".into(),
            at: at(x),
            orient: OrientName(Orient::IDENTITY),
            designator: designator.into(),
            value: "10k".into(),
        }
    }

    fn set(field: TextField, text: &str) -> EditOp {
        EditOp::SetText {
            item: ItemRef(ItemId::Part(PartId(0))),
            field: TextFieldName(field),
            text: text.into(),
        }
    }

    fn apply(doc_id: DocId, expected_revision: u64, operations: Vec<EditOp>) -> Operation {
        Operation::Apply(ApplyArgs {
            doc_id,
            expected_revision,
            operations,
            preview_id: None,
            circuit: None,
        })
    }

    fn apply_job(doc_id: DocId, expected_revision: u64, op: EditOp) -> Operation {
        Operation::ApplyJob(EditArgs {
            doc_id,
            expected_revision,
            operations: vec![op],
            circuit: None,
        })
    }

    fn inspect(doc_id: DocId) -> Operation {
        Operation::Inspect(
            serde_json::from_value::<InspectArgs>(
                serde_json::json!({ "doc_id": doc_id, "include": ["items"] }),
            )
            .expect("inspect args"),
        )
    }

    type Slot = Rc<RefCell<Option<Response>>>;

    struct Agent {
        host: Entity<AgentHost>,
        session: SessionId,
        doc_id: DocId,
    }

    impl Agent {
        /// A host in `policy` with one attached session on the open sheet.
        fn attach(h: &H, policy: Policy, cx: &mut VisualTestContext) -> Self {
            let window = cx.update(|window, _| window.window_handle());
            let (workspace, shell) = (h.workspace.downgrade(), h.shell.downgrade());
            let host = cx.new(|cx| {
                let mut host = AgentHost::new(window, workspace, policy);
                host.set_shell(shell, cx);
                host
            });
            Self::join(&host, ClientKind::Mcp, cx)
        }

        fn join(host: &Entity<AgentHost>, client: ClientKind, cx: &mut VisualTestContext) -> Self {
            let (session, docs) =
                host.update(cx, |host, cx| host.open_attached_session(client, cx));
            cx.run_until_parked();
            Self {
                host: host.clone(),
                session,
                doc_id: docs[0].doc_id,
            }
        }

        fn start_keyed(
            &self,
            op: Operation,
            key: Option<&str>,
            cancel: &CancelToken,
            cx: &mut VisualTestContext,
        ) -> Slot {
            let req = Request::new(op, key.map(str::to_owned)).expect("valid request");
            let task = self.host.update(cx, |host, cx| {
                host.submit_with_cancel(self.session, req, cancel.clone(), cx)
            });
            let slot = Slot::default();
            let out = slot.clone();
            cx.spawn(async move |_| *out.borrow_mut() = Some(task.await))
                .detach();
            cx.run_until_parked();
            slot
        }

        fn start(&self, op: Operation, cx: &mut VisualTestContext) -> Slot {
            self.start_keyed(op, None, &CancelToken::new(), cx)
        }

        /// Starts `op`, answers its dialog with `keys` and returns the response.
        fn run(&self, op: Operation, keys: &str, cx: &mut VisualTestContext) -> Response {
            let slot = self.start(op, cx);
            if !keys.is_empty() {
                assert!(slot.borrow().is_none(), "the request waits for the person");
                cx.simulate_keystrokes(keys);
                cx.run_until_parked();
            }
            slot.take().expect("the request finished")
        }

        fn lines(&self, cx: &mut VisualTestContext) -> Vec<String> {
            self.host.read_with(cx, |host, _| {
                host.activity()
                    .map(|e| format!("{} | {}", e.label, e.outcome))
                    .collect()
            })
        }

        fn newest(&self, cx: &mut VisualTestContext) -> ActivityEntry {
            self.host
                .read_with(cx, |host, _| host.activity().next().cloned())
                .expect("the log has an entry")
        }

        fn offers_undo(&self, id: u64, cx: &mut VisualTestContext) -> bool {
            cx.update(|_, cx| self.host.read(cx).activity_undo_target(id, cx).is_some())
        }

        fn undone(&self, id: u64, cx: &mut VisualTestContext) -> bool {
            self.host
                .read_with(cx, |host, _| host.activity.entry(id).unwrap().undone())
        }

        fn view(&self, cx: &mut VisualTestContext) -> SessionView {
            self.host
                .read_with(cx, |host, _| host.session_views())
                .into_iter()
                .find(|view| view.session == self.session)
                .expect("the session is attached")
        }
    }

    const APPROVE: &str = "tab enter";
    const REJECT: &str = "escape";

    fn app() -> Policy {
        app_policy(Roots::empty())
    }

    /// The person changes the open sheet, as a canvas tool or an Inspector draft does.
    fn person(h: &H, cx: &mut VisualTestContext, f: impl FnOnce(&mut Doc)) {
        cx.update(|_, cx| {
            let doc = h.workspace.read(cx).documents()[0].read(cx).doc().clone();
            doc.update(cx, |doc, cx| {
                f(doc);
                cx.notify();
            });
        });
        cx.run_until_parked();
    }

    fn person_edits(h: &H, cx: &mut VisualTestContext) {
        person(h, cx, |doc| {
            doc.apply(Command::AddLabel(Label {
                at: Pt::ZERO,
                text: "mine".into(),
            }))
            .expect("the person's edit");
        });
    }

    fn revision(h: &H, cx: &mut VisualTestContext) -> u64 {
        cx.update(|_, cx| {
            let document = h.workspace.read(cx).documents()[0].read(cx);
            document.doc().read(cx).revision()
        })
    }

    /// Done-when: one entry per outcome, newest first, with the design's name and local time.
    #[gpui::test]
    fn every_outcome_leaves_one_entry(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        let d = a.doc_id;
        assert_eq!(a.lines(cx), ["Connected | Done"]);

        a.run(apply(d, 0, vec![place("R1", 0)]), APPROVE, cx);
        a.run(apply(d, 1, vec![place("R2", 1)]), REJECT, cx);
        a.run(apply(d, 7, vec![place("R2", 1)]), "", cx);
        a.host.update(cx, |host, cx| {
            host.set_session_tier1_auto_approve(a.session, true, cx);
        });
        a.run(apply(d, 1, vec![place("R2", 1), place("R3", 2)]), "", cx);
        a.host.update(cx, |host, cx| {
            host.set_session_tier1_auto_approve(a.session, false, cx);
        });
        // ATC-panel-02: the person edits the sheet while a request waits.
        let waiting = a.start(apply(d, 2, vec![place("R4", 3)]), cx);
        person_edits(&h, cx);
        assert!(waiting.borrow().is_some());
        // The client cancels a waiting request.
        let cancel = CancelToken::new();
        a.start_keyed(apply(d, 3, vec![place("R4", 3)]), None, &cancel, cx);
        cancel.cancel(CancelReason::Client);
        a.host
            .update(cx, |host, cx| host.sweep_cancelled_approvals(cx));
        cx.run_until_parked();
        // An edit refused in the background preview, before it is queued.
        a.run(
            apply(
                d,
                3,
                vec![EditOp::Delete {
                    items: vec![ItemRef(ItemId::Part(PartId(99)))],
                    with_wires: false,
                }],
            ),
            "",
            cx,
        );
        a.run(
            Operation::Undo(RevArgs {
                doc_id: d,
                expected_revision: 3,
            }),
            APPROVE,
            cx,
        );
        a.host
            .update(cx, |host, cx| host.detach_session(a.session, cx));

        assert_eq!(
            a.lines(cx),
            [
                "Disconnected | Done",
                "Undid an edit | Approved by you",
                "Deleted 1 item | missing_item",
                "Added R4 | Cancelled",
                "Added R4 | Sheet changed",
                "Added 2 parts | Approved automatically",
                "Added R2 | Sheet changed",
                "Added R2 | Rejected",
                "Added R1 | Approved by you",
                "Connected | Done",
            ]
        );
        let name = cx.update(|_, cx| h.workspace.read(cx).documents()[0].read(cx).name().clone());
        a.host.read_with(cx, |host, _| {
            for entry in host.activity() {
                assert_eq!(entry.client, Some(ClientKind::Mcp));
                assert_eq!(entry.count, 1);
                let of_session = ["Connected", "Disconnected"].contains(&entry.label.as_ref());
                assert_eq!(entry.design.as_ref(), (!of_session).then_some(&name));
                assert!(entry.time.hour < 24 && entry.time.minute < 60);
            }
            assert!(host.session_views().is_empty());
        });
    }

    /// Done-when: a job leaves one entry, when it ends, and keeps its session working until then.
    #[gpui::test]
    fn a_job_leaves_one_entry_when_it_ends(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        let d = a.doc_id;
        let job = |slot: Slot| match slot.take().expect("started").outcome() {
            Ok(Output::JobStarted(state)) => state.job_id,
            other => panic!("expected a job, got {other:?}"),
        };

        job(a.start(apply_job(d, 0, place("R1", 0)), cx));
        assert_eq!(a.lines(cx).len(), 1, "nothing is logged while it waits");
        assert_eq!(a.view(cx).state, SessionState::WaitingForApproval);
        assert_eq!(a.view(cx).waiting, 1);
        cx.simulate_keystrokes(APPROVE);
        cx.run_until_parked();
        let committed = a.newest(cx);
        assert_eq!(a.lines(cx)[0], "Added R1 | Approved by you");
        assert!(a.offers_undo(committed.id, cx));
        assert_eq!(a.view(cx).state, SessionState::Idle);

        job(a.start(apply_job(d, 1, place("R2", 1)), cx));
        cx.simulate_keystrokes(REJECT);
        cx.run_until_parked();
        assert_eq!(a.lines(cx)[0], "Added R2 | Rejected");

        let job_id = job(a.start(apply_job(d, 1, place("R3", 2)), cx));
        a.run(Operation::JobCancel(JobArgs { job_id }), "", cx);
        assert_eq!(
            a.lines(cx)[..2],
            ["Asked to cancel a job | Done", "Added R3 | Cancelled"]
        );
        assert_eq!(a.lines(cx).len(), 5);
        assert!(
            !a.host
                .read_with(cx, |h, _| h.activity.is_working(a.session))
        );
    }

    /// The service's own jobs, stepped by `poll_job`, close their entries too.
    #[gpui::test]
    fn a_stepped_job_closes_its_entry_with_its_commit(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, Policy::headless(Roots::empty()), cx);
        let req = Request::new(apply_job(a.doc_id, 0, place("R1", 0)), None).unwrap();
        a.host.update(cx, |host, cx| {
            host.handle(a.session, &req, cx);
        });
        assert_eq!(a.view(cx).state, SessionState::Working);
        assert_eq!(a.lines(cx).len(), 1);
        cx.run_until_parked();
        assert_eq!(a.lines(cx), ["Added R1 | Done", "Connected | Done"]);
        assert!(a.offers_undo(a.newest(cx).id, cx));
        assert_eq!(a.view(cx).state, SessionState::Idle);
    }

    /// ATC-panel-06's log half: detaching cancels what was in flight, once each.
    #[gpui::test]
    fn detaching_closes_what_was_in_flight(cx: &mut TestAppContext) {
        for close in [false, true] {
            let mut cx = cx.clone();
            let (h, cx) = open(&mut cx);
            let a = Agent::attach(&h, app(), cx);
            a.start(apply(a.doc_id, 0, vec![place("R1", 0)]), cx);
            a.start(apply_job(a.doc_id, 0, place("R2", 1)), cx);
            a.host.update(cx, |host, cx| {
                if close {
                    host.close_session(a.session);
                } else {
                    host.detach_session(a.session, cx);
                }
            });
            cx.run_until_parked();
            assert_eq!(
                a.lines(cx),
                [
                    "Disconnected | Done",
                    "Added R2 | Cancelled",
                    "Added R1 | Cancelled",
                    "Connected | Done"
                ]
            );
        }
    }

    /// A request dropped by its caller before its preview is ready does not stay in flight.
    #[gpui::test]
    fn a_dropped_request_is_cancelled(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        let req = Request::new(apply(a.doc_id, 0, vec![place("R1", 0)]), None).unwrap();
        for run_first in [false, true] {
            let task = a
                .host
                .update(cx, |host, cx| host.submit(a.session, req.clone(), cx));
            if run_first {
                cx.run_until_parked();
            }
            drop(task);
            cx.run_until_parked();
            assert_eq!(a.lines(cx)[0], "Added R1 | Cancelled");
            assert_eq!(a.view(cx).state, SessionState::Idle);
        }
        assert_eq!(a.lines(cx).len(), 3);
    }

    /// Dropping a request that never started cancels nothing else that shares its token (AINV15).
    #[gpui::test]
    fn dropping_an_unstarted_request_leaves_a_shared_token_alone(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        let req = Request::new(apply(a.doc_id, 0, vec![place("R1", 0)]), None).unwrap();
        let shared = CancelToken::new();
        let task = a.host.update(cx, |host, cx| {
            host.submit_with_cancel(a.session, req, shared.clone(), cx)
        });
        drop(task);
        cx.run_until_parked();
        assert!(!shared.is_cancelled());
        assert_eq!(a.lines(cx)[0], "Added R1 | Cancelled");
    }

    /// A replay dropped before it runs closes its item. The edit ran through the service alone,
    /// so only the service's cache holds the answer, as when the app's cache has evicted it.
    #[gpui::test]
    fn a_dropped_replay_does_not_stay_in_flight(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        let edit = apply(a.doc_id, 0, vec![place("R1", 0)]);
        let req = Request::new(edit, Some("k".into())).unwrap();
        a.host.update(cx, |host, cx| {
            let done = host.handle_internal(a.session, &req, cx);
            assert!(done.outcome().is_ok());
        });
        let task = a
            .host
            .update(cx, |host, cx| host.submit(a.session, req.clone(), cx));
        assert_eq!(a.view(cx).state, SessionState::Working);
        drop(task);
        cx.run_until_parked();
        assert_eq!(a.view(cx).state, SessionState::Idle);
        assert_eq!(a.lines(cx)[0], "Added R1 | Cancelled");
    }

    /// Whoever shows the sessions is told when one starts waiting behind another's dialog.
    #[gpui::test]
    fn observers_see_a_session_wait_behind_another_dialog(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        let b = Agent::join(&a.host, ClientKind::Serve, cx);
        a.start(apply(a.doc_id, 0, vec![place("R1", 0)]), cx);
        let last = Rc::new(RefCell::new(None));
        let seen = last.clone();
        let _sub = cx.update(|_, cx| {
            cx.observe(&a.host, move |host, cx| {
                *seen.borrow_mut() = host.read(cx).session_views().pop();
            })
        });
        b.start(apply(b.doc_id, 0, vec![place("R2", 1)]), cx);
        let view = last.take().expect("observers were told");
        assert_eq!(
            (view.state, view.waiting),
            (SessionState::WaitingForApproval, 1)
        );
    }

    /// A retry cancelled before it ran is cancelled, though the service holds an earlier answer.
    #[gpui::test]
    fn a_cancelled_retry_is_not_already_answered(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, Policy::headless(Roots::empty()), cx);
        let edit = apply(a.doc_id, 0, vec![place("R1", 0)]);
        let req = Request::new(edit, Some("k".into())).unwrap();
        let cancel = CancelToken::new();
        for _ in 0..2 {
            a.host.update(cx, |host, cx| {
                let mut sink = omnia_agent::NoopProgress;
                let mut call = omnia_agent::CallContext::new(&cancel, &mut sink);
                host.handle_with_cx(a.session, &req, omnia_agent::Form::Envelope, &mut call, cx);
            });
            cancel.cancel(CancelReason::Client);
        }
        assert_eq!(
            a.lines(cx)[..2],
            ["Added R1 | Cancelled", "Added R1 | Done"]
        );
    }

    /// Done-when: repeated reads join, also when a poll alternates two reads or another session
    /// reads in between. An edit ends the run.
    #[gpui::test]
    fn repeated_reads_join_into_one_entry(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        let b = Agent::join(&a.host, ClientKind::Serve, cx);
        for _ in 0..150 {
            a.run(inspect(a.doc_id), "", cx);
            a.run(Operation::Capabilities(NoArgs {}), "", cx);
            b.run(inspect(b.doc_id), "", cx);
        }
        let counts = |cx: &mut VisualTestContext| {
            a.host.read_with(cx, |host, _| {
                host.activity()
                    .map(|e| (e.client.unwrap(), e.label.to_string(), e.count))
                    .collect::<Vec<_>>()
            })
        };
        let (mcp, serve) = (ClientKind::Mcp, ClientKind::Serve);
        assert_eq!(
            counts(cx),
            [
                (serve, "Read the design".to_owned(), 150),
                (mcp, "Read what Omnia can do".to_owned(), 150),
                (mcp, "Read the design".to_owned(), 150),
                (serve, "Connected".to_owned(), 1),
                (mcp, "Connected".to_owned(), 1),
            ]
        );
        a.run(apply(a.doc_id, 0, vec![place("R1", 0)]), REJECT, cx);
        a.run(inspect(a.doc_id), "", cx);
        assert_eq!(counts(cx)[0], (mcp, "Read the design".to_owned(), 1));
        assert_eq!(counts(cx).len(), 7);
        // A failed read is not the same read.
        a.run(inspect(DocId(99)), "", cx);
        assert_eq!(a.lines(cx)[0], "Read the design | document_not_found");
    }

    /// AK9, AINV15: the log keeps the newest 200 entries.
    #[test]
    fn ainv15_the_log_keeps_the_newest_200_entries() {
        let mut service = omnia_agent::AgentService::headless();
        let session = service.open_session();
        let mut log = ActivityLog::default();
        for n in 0..=ACTIVITY_LOG_ENTRIES {
            let op = apply(DocId(1), 0, vec![place(&format!("R{n}"), 0)]);
            let ticket = log.begin(session, &op, None, None, None);
            log.succeed(ticket, None);
        }
        assert_eq!(log.entries().len(), 200);
        assert_eq!(log.entries().next().unwrap().label, "Added R200");
        assert_eq!(log.entries().last().unwrap().label, "Added R1");
        assert!(!log.is_working(session));
    }

    /// Done-when: two sessions at once keep their own state, entries and kind, in attach order.
    #[gpui::test]
    fn two_sessions_are_reported_separately(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        let b = Agent::join(&a.host, ClientKind::Call, cx);
        a.host.update(cx, |host, cx| {
            host.set_session_tier1_auto_approve(b.session, true, cx);
        });
        a.start(apply(a.doc_id, 0, vec![place("R1", 0)]), cx);
        let views = a.host.read_with(cx, |host, _| host.session_views());
        assert_eq!(
            views,
            [
                SessionView {
                    session: a.session,
                    client: ClientKind::Mcp,
                    name: None,
                    state: SessionState::WaitingForApproval,
                    auto_approve: false,
                    waiting: 1,
                },
                SessionView {
                    session: b.session,
                    client: ClientKind::Call,
                    name: None,
                    state: SessionState::Idle,
                    auto_approve: true,
                    waiting: 0,
                },
            ]
        );
        b.host
            .update(cx, |host, cx| host.detach_session(b.session, cx));
        cx.simulate_keystrokes(APPROVE);
        cx.run_until_parked();
        let first = a.newest(cx);
        assert_eq!(
            (first.session, first.client),
            (a.session, Some(ClientKind::Mcp))
        );
        assert_eq!(first.outcome, ActivityOutcome::ApprovedByYou);
        assert_eq!(a.lines(cx)[1], "Disconnected | Done");
        assert_eq!(a.host.read_with(cx, |h, _| h.session_views().len()), 1);
    }

    /// Done-when: Undo is offered only for the edit the document's cursor rests on. The check
    /// reads the live document, so an Inspector draft committed by showing the tab is caught.
    #[gpui::test]
    fn undo_is_offered_only_for_the_edit_the_cursor_rests_on(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        a.run(apply(a.doc_id, 0, vec![place("R1", 0)]), APPROVE, cx);
        let one = a.newest(cx).id;
        a.run(apply(a.doc_id, 1, vec![place("R2", 1)]), APPROVE, cx);
        let two = a.newest(cx).id;
        let offered = |cx: &mut VisualTestContext| (a.offers_undo(one, cx), a.offers_undo(two, cx));
        let undone = |cx: &mut VisualTestContext| (a.undone(one, cx), a.undone(two, cx));
        assert_eq!(offered(cx), (false, true));

        // The person's own edit, then its undo.
        person_edits(&h, cx);
        assert_eq!(offered(cx), (false, false));
        assert_eq!(undone(cx), (false, false));
        person(&h, cx, |doc| assert!(doc.undo().is_some()));
        assert_eq!(offered(cx), (false, true));

        // Undoing the agent's edits marks them, and redo brings them back.
        person(&h, cx, |doc| assert!(doc.undo().is_some()));
        assert_eq!((offered(cx), undone(cx)), ((true, false), (false, true)));
        person(&h, cx, |doc| assert!(doc.undo().is_some()));
        assert_eq!((offered(cx), undone(cx)), ((false, false), (true, true)));
        person(&h, cx, |doc| assert!(doc.redo().is_some()));
        person(&h, cx, |doc| assert!(doc.redo().is_some()));
        assert_eq!((offered(cx), undone(cx)), ((false, true), (false, false)));

        // An edit made after an undo drops the redo, so the undone entry stays undone.
        person(&h, cx, |doc| assert!(doc.undo().is_some()));
        person_edits(&h, cx);
        assert_eq!((offered(cx), undone(cx)), ((false, false), (false, true)));
        person(&h, cx, |doc| assert!(doc.undo().is_some()));
        assert_eq!((offered(cx), undone(cx)), ((true, false), (false, true)));

        // A closed design offers nothing.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                let document = ws.documents()[0].clone();
                ws.force_close_document(&document, window, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(offered(cx), (false, false));
    }

    /// ATC-panel-09 on the log's data: none of these entries can undo the person's edit.
    #[gpui::test]
    fn atc_panel_09_entries_that_pushed_no_history_never_offer_undo(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        let d = a.doc_id;
        let key = Some("k");
        let edit = apply(d, 0, vec![place("R1", 0)]);
        a.start_keyed(edit.clone(), key, &CancelToken::new(), cx);
        cx.simulate_keystrokes(APPROVE);
        cx.run_until_parked();
        person_edits(&h, cx);

        // A no-op: R1 already has this value.
        a.run(apply(d, 2, vec![set(TextField::Value, "10k")]), APPROVE, cx);
        let entry = a.newest(cx);
        assert!(entry.no_change, "{entry:?}");
        assert_eq!(revision(&h, cx), 2, "the document did not move");
        assert!(!a.offers_undo(entry.id, cx));

        // The agent undoes and redoes the person's edit, which returns to the person's cursor.
        for (rev, op) in [
            (2, Operation::Undo as fn(RevArgs) -> _),
            (3, Operation::Redo),
        ] {
            let args = RevArgs {
                doc_id: d,
                expected_revision: rev,
            };
            a.run(op(args), APPROVE, cx);
            let entry = a.newest(cx);
            assert_eq!(entry.outcome, ActivityOutcome::ApprovedByYou);
            assert!(!entry.no_change);
            assert!(!a.offers_undo(entry.id, cx));
        }

        // The keyed edit is replayed.
        let replay = a.start_keyed(edit, key, &CancelToken::new(), cx);
        assert!(replay.take().expect("answered at once").outcome().is_ok());
        let entry = a.newest(cx);
        assert_eq!(entry.outcome, ActivityOutcome::Repeated);
        assert!(!a.offers_undo(entry.id, cx));
        let offered = a.host.read_with(cx, |host, _| {
            host.activity().map(|e| e.id).collect::<Vec<_>>()
        });
        assert!(offered.into_iter().all(|id| !a.offers_undo(id, cx)));
    }

    /// A stored refusal is reported as an earlier answer, not as a second refusal.
    #[gpui::test]
    fn a_replayed_refusal_is_not_a_new_one(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let a = Agent::attach(&h, app(), cx);
        let edit = apply(a.doc_id, 0, vec![place("R1", 0)]);
        let send = |edit: &Operation, cx: &mut VisualTestContext| {
            a.start_keyed(edit.clone(), Some("k"), &CancelToken::new(), cx);
        };
        send(&edit, cx);
        cx.simulate_keystrokes(REJECT);
        cx.run_until_parked();
        send(&edit, cx);
        send(&apply(a.doc_id, 0, vec![place("R2", 0)]), cx);
        assert_eq!(
            a.lines(cx)[..3],
            [
                "Added R2 | idempotency_conflict",
                "Added R1 | Already answered",
                "Added R1 | Rejected"
            ]
        );
    }

    /// AINV5, AINV15: the same session gives byte-identical responses, document events and
    /// revision with the log on and off.
    #[gpui::test]
    fn ainv15_responses_do_not_depend_on_the_log(cx: &mut TestAppContext) {
        let mut runs = Vec::new();
        for off in [false, true] {
            let mut cx = cx.clone();
            let (h, cx) = open(&mut cx);
            let a = Agent::attach(&h, app(), cx);
            a.host.update(cx, |host, _| host.activity.off = off);
            let d = a.doc_id;
            let changes = Rc::new(RefCell::new(0));
            let seen = changes.clone();
            let _sub = cx.update(|_, cx| {
                let document = h.workspace.read(cx).documents()[0].clone();
                cx.subscribe(&document, move |_, event, _| {
                    if matches!(event, DocumentEvent::Changed) {
                        *seen.borrow_mut() += 1;
                    }
                })
            });
            let undo = Operation::Undo(RevArgs {
                doc_id: d,
                expected_revision: 1,
            });
            let mut out = Vec::new();
            for (op, keys) in [
                (Operation::Capabilities(NoArgs {}), ""),
                (inspect(d), ""),
                (apply(d, 0, vec![place("R1", 0)]), APPROVE),
                (apply(d, 0, vec![place("R2", 1)]), ""),
                (apply(d, 1, vec![place("R2", 1)]), REJECT),
                (undo, APPROVE),
                (apply_job(d, 2, place("R3", 2)), ""),
            ] {
                out.push(a.run(op, keys, cx).to_json());
            }
            cx.simulate_keystrokes(APPROVE);
            cx.run_until_parked();
            let Some(job_id) = a.host.read_with(cx, |h, _| {
                h.service().list_jobs(a.session).first().map(|j| j.job_id)
            }) else {
                panic!("the job is kept");
            };
            out.push(
                a.run(Operation::JobStatus(JobArgs { job_id }), "", cx)
                    .to_json(),
            );
            assert_eq!(a.lines(cx).len(), if off { 1 } else { 9 });
            runs.push((out, revision(&h, cx), *changes.borrow()));
        }
        assert_eq!(runs[0].1, 3, "the job committed");
        assert_eq!(runs[0], runs[1]);
    }

    /// AD14: hostile names are stripped and cut, wherever they come from.
    #[test]
    fn labels_are_inert_and_bounded() {
        assert_eq!(
            inert("a\n\u{1b}[31mb\u{202e}c\u{200b}\u{2028}d"),
            "a[31mbcd"
        );
        let long = "Ω".repeat(500);
        assert_eq!(inert(&long).chars().count(), ACTIVITY_NAME_CHARS);
        assert!(inert(&long).ends_with('…'));
        assert_eq!(inert(&"x".repeat(64)), "x".repeat(64));

        let mut doc = Doc::new();
        doc.apply(Command::AddLabel(Label {
            at: Pt::ZERO,
            text: format!("\u{7}{long}").as_str().into(),
        }))
        .expect("label");
        let rename = EditOp::SetText {
            item: ItemRef(ItemId::Label(LabelId(0))),
            field: TextFieldName(TextField::Label),
            text: format!("\n{long}"),
        };
        for op in [rename, place(&long, 0)] {
            let label = describe_edit(&[op], Some(&doc));
            assert!(
                label.chars().count() <= 2 * ACTIVITY_NAME_CHARS + 16,
                "{label}"
            );
            assert!(!label.chars().any(char::is_control));
        }
    }

    /// 11.6.7: one operation names its part, several are counted.
    #[test]
    fn edits_are_described_by_name_or_count() {
        let symbols = omnia_symbols::SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let command = omnia_agent::ops::to_command(
            &[place("R4", 0)],
            &symbols,
            &omnia_doc::prefs::WiringPrefs::default(),
        )
        .expect("a valid part");
        doc.apply(command).expect("R4");
        let r4 = || vec![ItemRef(ItemId::Part(PartId(0)))];
        let wires = |n: usize| EditOp::AddWires {
            wires: vec![[at(0), at(1)]; n],
        };
        let shift = EditOp::Move {
            items: r4(),
            delta: at(1),
            invert_follow: false,
        };
        let delete = |with_wires| EditOp::Delete {
            items: r4(),
            with_wires,
        };
        for (ops, expected) in [
            (vec![set(TextField::Value, "22 kΩ")], "Set R4 to 22 kΩ"),
            (vec![set(TextField::Designator, "R5")], "Renamed R4 to R5"),
            (vec![shift.clone()], "Moved R4"),
            (vec![delete(false)], "Deleted R4"),
            (vec![delete(true)], "Deleted R4 with wires"),
            (vec![wires(1)], "Added 1 wire"),
            (vec![place("R5", 1), wires(4)], "Added 1 part and 4 wires"),
            (
                vec![shift, delete(false), set(TextField::Value, "1")],
                "Moved 1 item, deleted 1 item, changed 1 text",
            ),
        ] {
            assert_eq!(describe_edit(&ops, Some(&doc)), expected);
        }
        assert_eq!(
            describe_edit(&[set(TextField::Value, "1")], None),
            "Set a value to 1",
        );
    }
}
