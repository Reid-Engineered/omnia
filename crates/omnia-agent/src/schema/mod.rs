//! The wire schema, version [`crate::SCHEMA`] (AK7): DTOs, codecs and the JSON Schema module.
//!
//! The DTOs are a separate layer over `omnia_doc` types: no internal type gains serde, and
//! `omnia-doc` gains no agent concepts (mcp-plan.md section 5). DTOs hold no hash maps and no
//! floats, and their field order is their struct order (AD8).

mod codec;
mod context;
mod json;
mod request;
mod response;
pub mod validate;

#[cfg(test)]
mod tests;

pub use codec::{
    Bounds, DocId, FiniteNum, InvalidId, ItemRef, JobId, LabelRef, ORIENT_NAMES, OrientName,
    PartRef, Point, PreviewId, TEXT_FIELD_NAMES, TextFieldName, WireRef,
};
pub use context::{
    CheckPinOnNetArgs, CheckShareNetArgs, CheckViewArgs, ContextArgs, ContextFormat, ContextResult,
    ContextViewSpec, FindingsViewArgs, FocusViewArgs, NetViewArgs, OutlineViewArgs, PathViewArgs,
    SinceViewArgs, TextViewArgs,
};
pub use json::{schema_files, schema_text, to_canonical_json};
pub use request::{
    AcSweepName, ApplyArgs, ApprovalEcho, AxisName, CircuitArgs, CloseArgs, EditArgs, EditOp,
    EngineName, HitArgs, Include, InspectArgs, JobArgs, KeyArgs, MeasureName, NetsArgs, NoArgs,
    OpenArgs, Operation, QueryArgs, QueryMode, RenderSvgArgs, Request, RevArgs, RouteArgs,
    SaveArgs, SimAnalysis, SimErcArgs, SimMeasureArgs, SimProbe, SimResultsArgs, SimRunArgs,
    SnapArgs, THEME_NAMES, ThemeName, parse_envelope, parse_sim, parse_strict,
};
pub use response::{
    ChangeDto, ChangeResult, CloseResult, Diff, DocInfo, EditResult, ErcCodeDto, ErcDiagnosticDto,
    ErcSeverityDto, HitResult, HitTarget, InspectResult, InvalidResponse, Item, ItemsPage,
    JobPhase, JobState, LabelBody, LabelItem, LabelModified, Modified, Net, NetKey, NetsResult,
    Output, PartBody, PartItem, PartModified, PinRef, PreviewResult, Progress, RenderSvgResult,
    RequestStatus, Response, RouteResult, SaveResult, SimAcSample, SimErcResult, SimMeasureEntry,
    SimMeasureResult, SimOpEntry, SimResultsResult, SimRunResult, SimSample, SimTraceKind,
    SnapResult, StoredResponse, Summary, ValidateResult, Warning, WireBody, WireItem, WireModified,
};
