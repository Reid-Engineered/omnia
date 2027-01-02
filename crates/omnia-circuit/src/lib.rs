//! Derived, GPUI-independent Circuit Context Engine (`omnia-circuit`).
//!
//! Reads an [`omnia_doc::Doc`] through its public API only and derives dense row storage, CSR
//! net membership, interned strings, stable [`CircuitKey`]s (CK1), display names (CK2), pin roles
//! (CK3) and ground evidence (CK4). Never mutates a document (CD1, CINV1).

pub mod bindings;
pub mod channels;
mod facts;
pub mod findings;
mod findings_lazy;
pub mod graph;
pub mod intern;
pub mod journal;
pub mod keys;
mod patterns;
pub mod rails;
pub mod recognise;
pub mod render;
pub mod snapshot;
mod splice;
mod stream;
pub mod update;
pub mod view;

pub use bindings::{Bindings, BoundNet, Stale};
pub use findings::{Findings, Tier};
pub use graph::{
    Circuit, EvidenceTier, GroundEvidence, HUB_PIN_THRESHOLD, NetFlags, NetKind, NetRef, NetRow,
    PartRow, PinRole, PinRow, SymbolClass,
};
pub use intern::{Interner, StrId};
pub use journal::{
    Fact, JOURNAL_MAX_FACTS, JOURNAL_MAX_REVISIONS, Journal, JournalEvent, KeyChurn, MemberDisplay,
    NetEndpoint, PartFieldKind, SignedFact, Since, SinceScratch, SinceView,
};
pub use keys::{CircuitKey, cmp_natural, write_ck9_quoted};
pub use patterns::{
    Derived, DerivedName, PATTERN_RADIUS_HOPS, PartKind, RECOGNITION_STEPS_PER_ANCHOR,
    StructureKind,
};
pub use recognise::{Recognition, RematchOutcome, Structure, TruncatedAnchor};
pub use render::{
    ElidedInfo, ParseLineError, ParsedField, ParsedLine, ParsedPinNet, ParsedPinRef, RenderScratch,
    RenderedDocument, RenderedView, TextSliceRowJson, ViewCountsJson, ViewRowJson, parse_lines,
};
pub use snapshot::{
    ChunkSharing, ChunkedColumn, ChunkedSlice, ChunkedSliceIter, CircuitSnapshot, PublishStats,
    SNAPSHOT_CHUNK_ROWS, SnapshotPublisher, SnapshotReader, SnapshotStore,
};
pub use view::{
    CheckQuery, CursorEntity, CursorPayload, CursorTarget, DEFAULT_BUDGET_BYTES, Entity,
    EntityKinds, FindingItem, FindingSeverity, FindingTierCounts, Format, INLINE_MEMBER_LIMIT,
    MAX_BUDGET_BYTES, MAX_ENVELOPE_RESERVE, MAX_FOCUS_DEPTH, MAX_VIEWS_PER_REQUEST,
    MIN_BUDGET_BYTES, MIN_VIEW_SHARE_BYTES, OutlineCache, PartRowJson, PinNetJson, RenderBudget,
    Rendered, Resolution, STRING_PREVIEW_MAX_BYTES, STRING_TRUNCATE_THRESHOLD, SinceRequest,
    TextTarget, TextTruncationJson, ViewContext, ViewError, ViewRequest, ViewSpec,
    bound_handles_for_json_budget,
};
