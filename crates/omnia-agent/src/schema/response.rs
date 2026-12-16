//! Responses: the envelope and the result of every operation (mcp-plan.md sections 9.1, 9.3).
//!
//! `{"schema": "omnia.agent/1", "doc_id": "d1", "revision": 13, "result": {..}, "warnings": []}`,
//! with `error` in place of `result` on failure. Absent optional fields are omitted, never
//! `null`. Lists of ids are sorted by kind and then id (AD8); [`ChangeDto::from`] sorts the
//! unordered sets of a `Change`. A result's shape depends on the operation, so
//! [`Response::from_slice`] takes the [`OpName`] the response answers. Like the request decoder,
//! it parses strictly and validates against the published `<op>.response` schema before typed
//! decoding, so both refuse the same documents.

use omnia_circuit::RenderedView;
use omnia_doc::Change;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, DeserializeOwned},
    ser::SerializeStruct,
};
use serde_json::Value;

use super::codec::{
    Bounds, DocId, FiniteNum, ItemRef, JobId, LabelRef, OrientName, PartRef, Point, PreviewId,
    WireRef,
};
use super::context::ContextResult;
use super::{
    json::schema_value,
    request::{EngineName, MeasureName, is_sim_op, parse_sim_raw, parse_strict_raw},
    validate::validate,
};
use crate::{AgentError, Catalog, OpName, SCHEMA, catalog::spec, error::BlockerDto};

/// A warning on a response. Schema version 1 defines no warning codes and emits none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Warning {
    pub code: String,
    pub message: String,
}

/// The result of `new` and `open`. The envelope carries `doc_id` and `revision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `revision != saved_revision` (section 11.1).
    pub dirty: bool,
}

/// The result of `close`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloseResult {
    /// Whether unsaved changes were discarded.
    pub discarded: bool,
}

/// Item counts of a document (ATC-read-01).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    pub parts: u64,
    pub wires: u64,
    pub labels: u64,
}

/// A part's stored fields; `symbol` is the symbol name (AD11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartBody {
    pub symbol: String,
    pub at: Point,
    pub orient: OrientName,
    pub designator: String,
    pub value: String,
}

/// A wire's ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireBody {
    pub a: Point,
    pub b: Point,
}

/// A label's stored fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelBody {
    pub at: Point,
    pub text: String,
}

/// `{"id": "part:3", "part": {..}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartItem {
    pub id: PartRef,
    pub part: PartBody,
}

/// `{"id": "wire:41", "wire": {"a": [..], "b": [..]}}` (section 9.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireItem {
    pub id: WireRef,
    pub wire: WireBody,
}

/// `{"id": "label:2", "label": {..}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelItem {
    pub id: LabelRef,
    pub label: LabelBody,
}

/// One item with its fields; the key beside `id` names its kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Item {
    Part(PartItem),
    Wire(WireItem),
    Label(LabelItem),
}

impl Item {
    /// The item's id.
    pub fn id(&self) -> ItemRef {
        match self {
            Self::Part(i) => ItemRef(omnia_doc::ItemId::Part(i.id.into())),
            Self::Wire(i) => ItemRef(omnia_doc::ItemId::Wire(i.id.into())),
            Self::Label(i) => ItemRef(omnia_doc::ItemId::Label(i.id.into())),
        }
    }
}

/// A page of items in id order (AK4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemsPage {
    pub items: Vec<Item>,
    /// Present when more items follow; pass it back as `cursor`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// One pin: its part and its index in the symbol's pin order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinRef {
    pub part: PartRef,
    pub pin: u32,
}

/// A net's canonical key (AD8): its lowest pin, else its lowest wire, else its lowest label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NetKey {
    Pin { part: PartRef, pin: u32 },
    Wire { wire: WireRef },
    Label { label: LabelRef },
}

/// One net, its members sorted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Net {
    pub key: NetKey,
    pub pins: Vec<PinRef>,
    pub wires: Vec<WireRef>,
    pub labels: Vec<LabelRef>,
}

/// The result of `inspect`: the parts `include` named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<Summary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<ItemsPage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nets: Option<Vec<Net>>,
}

/// The result of `nets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetsResult {
    pub nets: Vec<Net>,
}

/// A `Change` on the wire (section 9.3), with `added` and `removed` sorted (AD8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeDto {
    pub revision: u64,
    /// Absent for a validated no-op.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dirty: Option<Bounds>,
    pub added: Vec<ItemRef>,
    pub removed: Vec<ItemRef>,
    pub nets_changed: bool,
}

impl From<&Change> for ChangeDto {
    fn from(change: &Change) -> Self {
        let sorted = |ids: &[omnia_doc::ItemId]| {
            let mut ids: Vec<ItemRef> = ids.iter().map(|&id| id.into()).collect();
            ids.sort_unstable();
            ids
        };
        Self {
            revision: change.revision,
            dirty: change
                .dirty
                .map(|r| Bounds::new(r).expect("a document's dirty rectangle lies inside K1")),
            added: sorted(&change.added),
            removed: sorted(&change.removed),
            nets_changed: change.nets_changed,
        }
    }
}

/// A part whose fields changed: its full fields before and after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartModified {
    pub id: PartRef,
    pub before: PartBody,
    pub after: PartBody,
}

/// A wire whose ends changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireModified {
    pub id: WireRef,
    pub before: WireBody,
    pub after: WireBody,
}

/// A label whose fields changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelModified {
    pub id: LabelRef,
    pub before: LabelBody,
    pub after: LabelBody,
}

/// One modified item; the kind follows from `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Modified {
    Part(PartModified),
    Wire(WireModified),
    Label(LabelModified),
}

/// The before and after of an edit, bounded by `Change.dirty` and paged by AK4 (section 9.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diff {
    pub added: Vec<Item>,
    pub removed: Vec<Item>,
    pub modified: Vec<Modified>,
    pub truncated: bool,
}

/// The result of `validate`: what applying at `base_revision` would report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidateResult {
    pub base_revision: u64,
    pub change: ChangeDto,
}

/// The result of `preview` (section 9.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewResult {
    pub preview_id: PreviewId,
    pub base_revision: u64,
    pub change: ChangeDto,
    pub diff: Diff,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub circuit: Option<RenderedView>,
}

/// The result of `apply`: the preview's shape without `preview_id` and `base_revision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditResult {
    pub change: ChangeDto,
    pub diff: Diff,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub circuit: Option<RenderedView>,
}

/// The result of `undo` and `redo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeResult {
    pub change: ChangeDto,
}

/// The result of `save`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveResult {
    pub path: String,
    pub saved_revision: u64,
}

/// Why a response value cannot be built: it would serialize to a document its own decoder
/// refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidResponse(&'static str);

impl std::fmt::Display for InvalidResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InvalidResponse {}

/// The stored response of an applied edit or accepted job start (section 11.2): a success of `op`, which is one
/// of the operations that take an idempotency key. Fields are private, so a mismatch cannot be
/// built; [`StoredResponse::new`] checks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredResponse {
    op: OpName,
    revision: u64,
    response: Box<Response>,
}

impl StoredResponse {
    /// Checks that `op` takes an idempotency key and that `response` is a success of `op`.
    pub fn new(op: OpName, revision: u64, response: Response) -> Result<Self, InvalidResponse> {
        if !spec(op).idempotency_key {
            return Err(InvalidResponse(
                "only operations that take an idempotency key are stored",
            ));
        }
        match &response.outcome {
            Ok(output) if output.answers(op) => Ok(Self {
                op,
                revision,
                response: Box::new(response),
            }),
            Ok(_) => Err(InvalidResponse(
                "the stored response answers another operation",
            )),
            Err(_) => Err(InvalidResponse(
                "an applied request has a successful response; a failure is `failed`",
            )),
        }
    }

    /// The stored request's operation.
    pub fn op(&self) -> OpName {
        self.op
    }

    /// The revision the request left.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The stored response.
    pub fn response(&self) -> &Response {
        &self.response
    }
}

/// The result of `request_status` (section 11.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestStatus {
    /// No request with this key ran.
    NotRun,
    /// The request succeeded: `accepted` on the wire for a job start, `applied` otherwise.
    Applied(StoredResponse),
    /// It ran and failed.
    Failed { error: AgentError },
}

impl Serialize for RequestStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::NotRun => {
                let mut s = serializer.serialize_struct("RequestStatus", 1)?;
                s.serialize_field("status", "not_run")?;
                s.end()
            }
            Self::Applied(stored) => {
                let mut s = serializer.serialize_struct("RequestStatus", 4)?;
                s.serialize_field(
                    "status",
                    if stored.op == OpName::ApplyJob {
                        "accepted"
                    } else {
                        "applied"
                    },
                )?;
                s.serialize_field("op", &stored.op)?;
                s.serialize_field("revision", &stored.revision)?;
                s.serialize_field("response", &stored.response)?;
                s.end()
            }
            Self::Failed { error } => {
                let mut s = serializer.serialize_struct("RequestStatus", 2)?;
                s.serialize_field("status", "failed")?;
                s.serialize_field("error", error)?;
                s.end()
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestStatusWire {
    status: String,
    #[serde(default)]
    op: Option<OpName>,
    #[serde(default)]
    revision: Option<u64>,
    #[serde(default)]
    response: Option<Value>,
    #[serde(default)]
    error: Option<AgentError>,
}

impl<'de> Deserialize<'de> for RequestStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let w = RequestStatusWire::deserialize(deserializer)?;
        match (w.status.as_str(), w.op, w.revision, w.response, w.error) {
            ("not_run", None, None, None, None) => Ok(Self::NotRun),
            (status @ ("applied" | "accepted"), Some(op), Some(revision), Some(response), None)
                if (status == "accepted") == (op == OpName::ApplyJob) =>
            {
                if !spec(op).idempotency_key {
                    return Err(de::Error::custom(format_args!(
                        "`{op}` takes no idempotency key, so it is never stored"
                    )));
                }
                let response = Response::from_value(op, response).map_err(de::Error::custom)?;
                StoredResponse::new(op, revision, response)
                    .map(Self::Applied)
                    .map_err(de::Error::custom)
            }
            ("failed", None, None, None, Some(error)) => Ok(Self::Failed { error }),
            _ => Err(de::Error::custom(
                "request status is not_run {}, applied/accepted {op, revision, response} or failed {error}",
            )),
        }
    }
}

/// A job's state (section 11.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobPhase {
    Queued,
    Running,
    Succeeded,
    Failed,
    CancelledByClient,
    CancelledBySystem,
}

/// A job's progress (section 11.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Progress {
    pub completed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// The result of `job_status` and `job_cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobState {
    pub job_id: JobId,
    pub state: JobPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    /// Present when `state` is `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentError>,
}

/// The result of `route` (A2.1, WD4, WINV10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum RouteResult {
    /// A valid orthogonal path from `from` to `to` (empty when `from == to`).
    Routed { wires: Vec<WireBody> },
    /// No valid candidate exists; `blocker` is the first obstruction on the best candidate.
    Blocked { blocker: BlockerDto },
}

/// The result of `snap` (A2.1, WD5): mirrors `omnia_doc::Snap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SnapResult {
    Pin { part: PartRef, pin: u32, at: Point },
    WireEnd { wire: WireRef, at: Point },
    Junction { at: Point },
    WireBody { wire: WireRef, at: Point },
    Grid { at: Point },
}

/// One picked item and the closest point on its geometry (`omnia_doc::Hit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HitTarget {
    pub item: ItemRef,
    pub at: Point,
}

/// The result of `hit` (A2.1): `hit` is omitted when nothing lies within `tolerance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HitResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit: Option<HitTarget>,
}

/// The result of `render_svg` (A2.4, INV6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderSvgResult {
    pub svg: String,
}

/// ERC severity on the wire (`SD8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErcSeverityDto {
    Error,
    Warning,
    Info,
}

/// ERC code on the wire (`SD8`, `XD9`; retired `ERC007` is absent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ErcCodeDto {
    #[serde(rename = "ERC001")]
    Erc001,
    #[serde(rename = "ERC002")]
    Erc002,
    #[serde(rename = "ERC003")]
    Erc003,
    #[serde(rename = "ERC004")]
    Erc004,
    #[serde(rename = "ERC005")]
    Erc005,
    #[serde(rename = "ERC006")]
    Erc006,
    #[serde(rename = "ERC008")]
    Erc008,
    #[serde(rename = "ERC009")]
    Erc009,
    #[serde(rename = "ERC010")]
    Erc010,
}

/// One ERC diagnostic on the wire (`SD8`, `SD14`); solver node ids never appear (`XD4`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErcDiagnosticDto {
    pub severity: ErcSeverityDto,
    pub code: ErcCodeDto,
    pub parts: Vec<PartRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nets: Vec<NetKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_net: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// The result of `sim_erc` (`SD14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimErcResult {
    pub diagnostics: Vec<ErcDiagnosticDto>,
    pub blocks_run: bool,
}

/// The result of `sim_run`: the started job (its id is the `sim_run_id`).
pub type SimRunResult = JobState;

/// Trace kind returned by `sim_results` (`SD2`, `SD14`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimTraceKind {
    OperatingPoint,
    Dc,
    Transient,
    Ac,
}

/// One operating-point row `{signal, value}` with finite numbers (`SD14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimOpEntry {
    pub signal: String,
    pub value: FiniteNum,
}

/// One waveform sample `{x, y}` with finite numbers (`SD14`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimSample {
    pub x: FiniteNum,
    pub y: FiniteNum,
}

/// One AC sample `{hz, magnitude, phase_deg}` with finite numbers (`SD14`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimAcSample {
    pub hz: FiniteNum,
    pub magnitude: FiniteNum,
    pub phase_deg: FiniteNum,
}

/// The result of `sim_results`: one signal's paged slice or operating-point table (`SD14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimResultsResult {
    pub sim_run_id: JobId,
    pub engine: EngineName,
    pub kind: SimTraceKind,
    pub signals: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operating_point: Vec<SimOpEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<SimSample>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ac_samples: Vec<SimAcSample>,
    pub total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// One measured value; omitted `value` means undefined for the signal (`SD14`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimMeasureEntry {
    pub name: MeasureName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<FiniteNum>,
}

/// The result of `sim_measure` (`SD14`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimMeasureResult {
    pub sim_run_id: JobId,
    pub signal: String,
    pub measures: Vec<SimMeasureEntry>,
}

/// The result of a successful request. Which variant answers which operation is fixed by
/// [`Output::decode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    Capabilities(Box<Catalog>),
    Document(DocInfo),
    Closed(CloseResult),
    Inspect(InspectResult),
    Query(ItemsPage),
    Nets(NetsResult),
    Validated(ValidateResult),
    Preview(PreviewResult),
    Applied(EditResult),
    Change(ChangeResult),
    Saved(SaveResult),
    RequestStatus(RequestStatus),
    Route(RouteResult),
    Snap(SnapResult),
    Hit(HitResult),
    RenderSvg(RenderSvgResult),
    Job(JobState),
    JobStarted(JobState),
    SimErc(SimErcResult),
    SimRun(JobState),
    SimResults(SimResultsResult),
    SimMeasure(SimMeasureResult),
    Context(ContextResult),
}

fn result_of<T: DeserializeOwned>(value: Value) -> Result<T, serde_json::Error> {
    serde_json::from_value(value)
}

impl Output {
    /// Decodes the result of `op`. Exhaustive over `OpName`, with no wildcard arm.
    pub fn decode(op: OpName, value: Value) -> Result<Self, serde_json::Error> {
        Ok(match op {
            OpName::Capabilities => Self::Capabilities(result_of(value)?),
            OpName::New | OpName::Open => Self::Document(result_of(value)?),
            OpName::Close => Self::Closed(result_of(value)?),
            OpName::Inspect => Self::Inspect(result_of(value)?),
            OpName::Query => Self::Query(result_of(value)?),
            OpName::Nets => Self::Nets(result_of(value)?),
            OpName::Validate => Self::Validated(result_of(value)?),
            OpName::Preview => Self::Preview(result_of(value)?),
            OpName::Apply => Self::Applied(result_of(value)?),
            OpName::Undo | OpName::Redo => Self::Change(result_of(value)?),
            OpName::Save => Self::Saved(result_of(value)?),
            OpName::RequestStatus => Self::RequestStatus(result_of(value)?),
            OpName::Route => Self::Route(result_of(value)?),
            OpName::Snap => Self::Snap(result_of(value)?),
            OpName::Hit => Self::Hit(result_of(value)?),
            OpName::RenderSvg => Self::RenderSvg(result_of(value)?),
            OpName::ApplyJob => Self::JobStarted(result_of(value)?),
            OpName::JobStatus | OpName::JobCancel => Self::Job(result_of(value)?),
            OpName::SimErc => Self::SimErc(result_of(value)?),
            OpName::SimRun => Self::SimRun(result_of(value)?),
            OpName::SimResults => Self::SimResults(result_of(value)?),
            OpName::SimMeasure => Self::SimMeasure(result_of(value)?),
            OpName::Context => Self::Context(result_of(value)?),
        })
    }

    /// Whether this result belongs to a document, so its response must carry `doc_id` and
    /// `revision` (AD4). Exhaustive; a test checks it agrees with `OpSpec::document`.
    pub const fn is_doc_scoped(&self) -> bool {
        match self {
            Self::Document(_)
            | Self::Closed(_)
            | Self::Inspect(_)
            | Self::Query(_)
            | Self::Nets(_)
            | Self::Validated(_)
            | Self::Preview(_)
            | Self::Applied(_)
            | Self::JobStarted(_)
            | Self::Change(_)
            | Self::Saved(_)
            | Self::Route(_)
            | Self::Snap(_)
            | Self::Hit(_)
            | Self::RenderSvg(_)
            | Self::SimErc(_)
            | Self::SimRun(_)
            | Self::SimResults(_)
            | Self::SimMeasure(_)
            | Self::Context(_) => true,
            Self::Capabilities(_) | Self::RequestStatus(_) | Self::Job(_) => false,
        }
    }

    /// Whether this variant is the result of `op` (the same table as [`Self::decode`]).
    pub const fn answers(&self, op: OpName) -> bool {
        matches!(
            (self, op),
            (Self::Capabilities(_), OpName::Capabilities)
                | (Self::Document(_), OpName::New | OpName::Open)
                | (Self::Closed(_), OpName::Close)
                | (Self::Inspect(_), OpName::Inspect)
                | (Self::Query(_), OpName::Query)
                | (Self::Nets(_), OpName::Nets)
                | (Self::Validated(_), OpName::Validate)
                | (Self::Preview(_), OpName::Preview)
                | (Self::Applied(_), OpName::Apply)
                | (Self::JobStarted(_), OpName::ApplyJob)
                | (Self::Change(_), OpName::Undo | OpName::Redo)
                | (Self::Saved(_), OpName::Save)
                | (Self::RequestStatus(_), OpName::RequestStatus)
                | (Self::Route(_), OpName::Route)
                | (Self::Snap(_), OpName::Snap)
                | (Self::Hit(_), OpName::Hit)
                | (Self::RenderSvg(_), OpName::RenderSvg)
                | (Self::Job(_), OpName::JobStatus | OpName::JobCancel)
                | (Self::SimErc(_), OpName::SimErc)
                | (Self::SimRun(_), OpName::SimRun)
                | (Self::SimResults(_), OpName::SimResults)
                | (Self::SimMeasure(_), OpName::SimMeasure)
                | (Self::Context(_), OpName::Context)
        )
    }
}

impl Serialize for Output {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Capabilities(v) => v.serialize(s),
            Self::Document(v) => v.serialize(s),
            Self::Closed(v) => v.serialize(s),
            Self::Inspect(v) => v.serialize(s),
            Self::Query(v) => v.serialize(s),
            Self::Nets(v) => v.serialize(s),
            Self::Validated(v) => v.serialize(s),
            Self::Preview(v) => v.serialize(s),
            Self::Applied(v) => v.serialize(s),
            Self::Change(v) => v.serialize(s),
            Self::Saved(v) => v.serialize(s),
            Self::RequestStatus(v) => v.serialize(s),
            Self::Route(v) => v.serialize(s),
            Self::Snap(v) => v.serialize(s),
            Self::Hit(v) => v.serialize(s),
            Self::RenderSvg(v) => v.serialize(s),
            Self::Job(v) | Self::JobStarted(v) | Self::SimRun(v) => v.serialize(s),
            Self::SimErc(v) => v.serialize(s),
            Self::SimResults(v) => v.serialize(s),
            Self::SimMeasure(v) => v.serialize(s),
            Self::Context(v) => v.serialize(s),
        }
    }
}

/// One response (section 9.1).
///
/// Fields are private, so a response that its decoder would refuse cannot be built: a
/// successful result that belongs to a document carries `doc_id` and `revision` (AD4), and
/// the schema string is always [`SCHEMA`] (AK7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    schema: &'static str,
    doc_id: Option<DocId>,
    revision: Option<u64>,
    outcome: Result<Output, AgentError>,
    warnings: Vec<Warning>,
}

impl Response {
    /// A response of schema [`SCHEMA`] with no warnings. A document's result
    /// ([`Output::is_doc_scoped`]) needs `doc_id` and `revision`.
    pub fn new(
        doc_id: Option<DocId>,
        revision: Option<u64>,
        outcome: Result<Output, AgentError>,
    ) -> Result<Self, InvalidResponse> {
        if let Ok(output) = &outcome
            && output.is_doc_scoped()
            && (doc_id.is_none() || revision.is_none())
        {
            return Err(InvalidResponse(
                "a document's result carries its doc_id and revision",
            ));
        }
        Ok(Self {
            schema: SCHEMA,
            doc_id,
            revision,
            outcome,
            warnings: Vec::new(),
        })
    }

    /// The same response with these warnings.
    pub fn with_warnings(mut self, warnings: Vec<Warning>) -> Self {
        self.warnings = warnings;
        self
    }

    /// Always [`SCHEMA`].
    pub fn schema(&self) -> &'static str {
        self.schema
    }

    /// The document the response is about, if any.
    pub fn doc_id(&self) -> Option<DocId> {
        self.doc_id
    }

    /// The document's revision after the request, if any.
    pub fn revision(&self) -> Option<u64> {
        self.revision
    }

    /// The result or the error.
    pub fn outcome(&self) -> &Result<Output, AgentError> {
        &self.outcome
    }

    /// The warnings.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// The response as JSON text: fixed field order, no whitespace (AD8).
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("responses always serialize")
    }

    /// Decodes the response to a request of `op`: strict parsing, then the `<op>.response`
    /// schema, then the DTOs.
    pub fn from_slice(op: OpName, bytes: &[u8]) -> Result<Self, serde_json::Error> {
        let value = if is_sim_op(op) {
            parse_sim_raw(bytes)?
        } else {
            parse_strict_raw(bytes)?
        };
        Self::from_value(op, value)
    }

    /// Decodes the response to a request of `op` from a JSON value.
    pub fn from_value(op: OpName, value: Value) -> Result<Self, serde_json::Error> {
        let schema = schema_value(&spec(op).response_schema()).expect("generated schema");
        validate(schema, &value).map_err(|v| {
            de::Error::custom(format_args!(
                "schema violation at `{}`: {}",
                v.path, v.message
            ))
        })?;
        let wire: ResponseWire = serde_json::from_value(value)?;
        if wire.schema != SCHEMA {
            return Err(de::Error::custom(format_args!("schema is not {SCHEMA}")));
        }
        let outcome = match (wire.result, wire.error) {
            (Some(result), None) => Ok(Output::decode(op, result)?),
            (None, Some(error)) => Err(error),
            _ => {
                return Err(de::Error::custom(
                    "a response has exactly one of result and error",
                ));
            }
        };
        Self::new(wire.doc_id, wire.revision, outcome)
            .map(|r| r.with_warnings(wire.warnings))
            .map_err(de::Error::custom)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponseWire {
    schema: String,
    #[serde(default)]
    doc_id: Option<DocId>,
    #[serde(default)]
    revision: Option<u64>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<AgentError>,
    warnings: Vec<Warning>,
}

impl Serialize for Response {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = 3 + usize::from(self.doc_id.is_some()) + usize::from(self.revision.is_some());
        let mut s = serializer.serialize_struct("Response", len)?;
        s.serialize_field("schema", self.schema)?;
        if let Some(doc_id) = &self.doc_id {
            s.serialize_field("doc_id", doc_id)?;
        }
        if let Some(revision) = &self.revision {
            s.serialize_field("revision", revision)?;
        }
        match &self.outcome {
            Ok(result) => s.serialize_field("result", result)?,
            Err(error) => s.serialize_field("error", error)?,
        }
        s.serialize_field("warnings", &self.warnings)?;
        s.end()
    }
}
