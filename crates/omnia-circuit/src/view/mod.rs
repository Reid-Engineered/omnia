//! Circuit views, budgets, handle resolution, cursors, and outline cache (`CD8`, `CD17`,
//! `CK7`, `CK10`, `CK13`–`CK15`, `CINV3`, `CINV5`, `CINV7`, `CINV9`, `CINV13`, section 9).

pub mod check;
pub mod cursor;
pub mod findings;
pub mod focus;
pub mod handle;
pub mod net;
pub mod outline;
pub mod path;
pub mod since;
pub mod summary;
pub mod text;

use std::fmt;

use omnia_doc::{Doc, DocLineage};
use omnia_symbols::SymbolLibrary;
use serde::{Deserialize, Serialize};

use crate::{
    bindings::Stale,
    graph::{Circuit, NetRow},
    journal::Journal,
    render::{
        RenderedDocument, RenderedView, render_since_standalone_inner,
        render_since_structured_with_inner, render_since_with_inner, render_views_inner,
        render_views_structured_inner,
    },
};

pub use crate::render::RenderScratch;

/// Fills `ranks` with a `net_row.index() -> CD18 rank` table so sorting and tie-breaking reuse
/// `ranks`'s backing allocation (`CINV2`, `CINV3`, `CINV6`).
pub(crate) fn cd18_net_ranks_into(circuit: &Circuit, ranks: &mut Vec<u32>) {
    ranks.clear();
    ranks.resize(circuit.net_ids.len(), u32::MAX);
    for (rank, nr) in circuit.net_rows().enumerate() {
        ranks[nr.index()] = rank as u32;
    }
}

/// Builds a `net_row.index() -> CD18 rank` table so sorting and tie-breaking never rely on
/// recycled [`NetRow`] slot indices (`CINV2`, `CINV3`).
pub(crate) fn cd18_net_ranks(circuit: &Circuit) -> Vec<u32> {
    let mut ranks = Vec::with_capacity(circuit.net_ids.len());
    cd18_net_ranks_into(circuit, &mut ranks);
    ranks
}

/// Returns the canonical `CD18` rank of `target` in `circuit.net_rows()`.
pub(crate) fn net_cd18_rank(circuit: &Circuit, target: NetRow) -> u32 {
    circuit
        .net_rows()
        .position(|nr| nr == target)
        .expect("live NetRow must appear in net_rows()") as u32
}

/// Resolves a canonical `CD18` rank back to its current [`NetRow`] in `circuit`.
pub(crate) fn net_by_cd18_rank(circuit: &Circuit, rank: u32) -> Option<NetRow> {
    circuit.net_rows().nth(rank as usize)
}

pub use check::CheckQuery;
pub use cursor::{CursorEntity, CursorPayload, CursorTarget, TextTarget};
pub use findings::{FindingItem, FindingSeverity, FindingTierCounts};
pub use handle::{Entity, EntityKinds, Resolution, bound_handles_for_json_budget};
pub use outline::{OutlineCache, PartRowJson, PinNetJson, TextTruncationJson};

/// `CK10`: default per-request byte budget (12 KB).
pub const DEFAULT_BUDGET_BYTES: usize = 12_288;

/// `CB11`, `CK10`: maximum per-request byte budget (32 KB).
pub const MAX_BUDGET_BYTES: usize = 32_768;

/// `CK15`: minimum effective per-request byte budget (4 KB).
pub const MIN_BUDGET_BYTES: usize = 4_096;

/// Largest `envelope_reserve` a [`RenderBudget::BytesWithEnvelope`] may hold back, so at
/// least `MIN_BUDGET_BYTES - MAX_ENVELOPE_RESERVE` bytes always remain for views and their
/// mandatory metadata (`CK10`, `CINV11`). An agent response envelope needs a few dozen bytes.
pub const MAX_ENVELOPE_RESERVE: usize = 256;

/// `CK10`, `CK15`: minimum per-view share required to run a view instead of eliding it (2 KB).
pub const MIN_VIEW_SHARE_BYTES: usize = 2_048;

/// `CK10`: maximum number of views allowed in one request.
pub const MAX_VIEWS_PER_REQUEST: usize = 8;

/// `CK7`: inline member lists stop at 16 pins.
pub const INLINE_MEMBER_LIMIT: usize = 16;

/// Section 9.1: maximum `focus` traversal depth.
pub const MAX_FOCUS_DEPTH: u8 = 3;

/// `CK15`: document strings longer than 1,024 bytes are truncated to a preview + `text` handle.
pub const STRING_TRUNCATE_THRESHOLD: usize = 1_024;

/// `CK15`: upper bound on the preview prefix for truncated document strings (256 bytes).
pub const STRING_PREVIEW_MAX_BYTES: usize = 256;

/// Output format for circuit views (`CD8`, section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Lines,
    Json,
}

/// Byte budget for rendering (`CK10`, `CK15`, `CB6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RenderBudget {
    /// Enforces `budget.max(MIN_BUDGET_BYTES)` up to `MAX_BUDGET_BYTES` (rejects `> 32,768`).
    Bytes(usize),
    /// Unbudgeted full output (for `CB6` whole-sheet outline and `CINV7` reconstruction oracle).
    Unlimited,
    /// Like [`RenderBudget::Bytes`], with `envelope_reserve` further bytes kept back for a
    /// caller's wider response envelope. The reserve applies after the request floor, so a
    /// minimum-budget request still leaves room for that envelope (`CK10`, `CINV11`). A reserve
    /// above [`MAX_ENVELOPE_RESERVE`] is refused with
    /// [`ViewError::EnvelopeReserveTooLarge`].
    BytesWithEnvelope {
        bytes: usize,
        envelope_reserve: usize,
    },
}

impl Default for RenderBudget {
    fn default() -> Self {
        Self::Bytes(DEFAULT_BUDGET_BYTES)
    }
}

/// Individual view specification inside a [`ViewRequest`] (section 9.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewSpec {
    Outline {
        limit: Option<usize>,
    },
    Net {
        name: String,
    },
    Focus {
        at: String,
        depth: Option<u8>,
    },
    Since {
        revision: u64,
    },
    Findings {
        tier: Option<u8>,
        handle: Option<String>,
    },
    Path {
        from: String,
        to: String,
    },
    Check(CheckQuery),
    Text {
        of: String,
        cursor: Option<String>,
    },
    Cursor {
        cursor: String,
    },
    /// A view already rendered elsewhere, such as a frozen edit-delta page (`CD14`). It takes
    /// part in the `CK10` share allocation in request order like any other view: it returns
    /// `page` when its share is at least `CK15`'s minimum and holds the page, and otherwise its
    /// `stub`, an elision whose cursor runs it alone. Either way its actual size is what
    /// carries forward to the next view.
    Fixed {
        page: Box<RenderedView>,
        stub: Box<RenderedView>,
    },
}

/// Composite context view request (`CD9`, section 9.1).
///
/// An empty `views` vector renders the `summary` view (section 9.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewRequest {
    pub views: Vec<ViewSpec>,
    pub budget: RenderBudget,
    pub format: Format,
}

impl Default for ViewRequest {
    fn default() -> Self {
        Self {
            views: Vec::new(),
            budget: RenderBudget::default(),
            format: Format::Lines,
        }
    }
}

/// Summary metrics for a rendered response (section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rendered {
    pub views: u8,
    pub elided: bool,
    pub bytes: usize,
    /// Serialized JSON channel size (in `Format::Lines`, the `structuredContent` JSON envelope size;
    /// in `Format::Json`, equals `bytes`).
    pub json_channel_bytes: usize,
}

/// Errors produced during view validation, handle resolution, or cursor decoding (`CK12`, `CK13`,
/// `CK14`, `CINV5`, `CINV13`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewError {
    /// Circuit or journal `(lineage, revision)` does not match the document (`CINV5`, `CD18`).
    Stale(Stale),
    /// Cursor belongs to a different `(lineage, revision)` state (`CK12`, `CK14`, `CINV7`).
    StaleCursor {
        cursor_revision: u64,
        current_revision: u64,
        hint: &'static str,
    },
    /// Cursor string is malformed or failed integrity verification.
    InvalidCursor { reason: &'static str },
    /// Requested `since` revision is ahead of the current revision (`CD6`, `CK12`).
    UnknownRevision { requested: u64, current: u64 },
    /// Handle alias matched more than one entity (`CK12`, `CK13`, `CINV13`).
    AmbiguousHandle {
        query: String,
        candidate_count: usize,
        candidates: Vec<String>,
    },
    /// Handle did not match any entity (`CK13`).
    UnknownHandle {
        query: String,
        suggestions: Vec<String>,
    },
    /// More than [`MAX_VIEWS_PER_REQUEST`] (8) views were requested (`CK10`).
    TooManyViews { count: usize, max: usize },
    /// Requested byte budget exceeded [`MAX_BUDGET_BYTES`] (32,768) (`CK10`).
    BudgetExceeded { requested: usize, max: usize },
    /// `focus` depth was outside `1..=3` (section 9.1).
    InvalidDepth { depth: u8, max: u8 },
    /// A [`ViewSpec::Fixed`] view's stub (`bytes`) does not fit even the share its page was
    /// refused (`share`), so the request cannot be answered within its budget (`CK10`).
    FixedViewTooLarge {
        index: usize,
        bytes: usize,
        share: usize,
    },
    /// A [`RenderBudget::BytesWithEnvelope`] reserve above [`MAX_ENVELOPE_RESERVE`], which
    /// could leave too little room for mandatory output (`CK10`, `CINV11`).
    EnvelopeReserveTooLarge { reserve: usize, max: usize },
}

impl fmt::Display for ViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale(s) => write!(f, "{s}"),
            Self::StaleCursor {
                cursor_revision,
                current_revision,
                hint,
            } => write!(
                f,
                "stale cursor from revision {cursor_revision} (current revision {current_revision}); {hint}"
            ),
            Self::InvalidCursor { reason } => write!(f, "invalid cursor: {reason}"),
            Self::UnknownRevision { requested, current } => {
                write!(
                    f,
                    "unknown revision {requested} (current revision {current})"
                )
            }
            Self::AmbiguousHandle {
                candidate_count,
                candidates,
                ..
            } => write!(
                f,
                "ambiguous handle: matched {candidate_count} candidates (showing {})",
                candidates.len()
            ),
            Self::UnknownHandle { suggestions, .. } => {
                write!(f, "unknown handle ({} suggestion(s))", suggestions.len())
            }
            Self::TooManyViews { count, max } => {
                write!(f, "too many views requested: {count} (max {max})")
            }
            Self::BudgetExceeded { requested, max } => {
                write!(f, "requested budget {requested} exceeds maximum {max}")
            }
            Self::InvalidDepth { depth, max } => {
                write!(f, "invalid focus depth {depth} (expected 1..={max})")
            }
            Self::FixedViewTooLarge {
                index,
                bytes,
                share,
            } => write!(
                f,
                "view {index}: its {bytes}-byte stub exceeds its {share}-byte share of the budget"
            ),
            Self::EnvelopeReserveTooLarge { reserve, max } => {
                write!(f, "envelope reserve {reserve} exceeds maximum {max}")
            }
        }
    }
}

impl std::error::Error for ViewError {}

impl ViewError {
    /// Returns the `CK12` / `mcp-plan.md` 9.4 wire error code when applicable.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Stale(_) => "stale_revision",
            Self::StaleCursor { .. } => "stale_cursor",
            Self::InvalidCursor { .. } => "schema_violation",
            Self::UnknownRevision { .. } => "unknown_revision",
            Self::AmbiguousHandle { .. } => "ambiguous_handle",
            Self::UnknownHandle { .. } => "unknown_item",
            Self::TooManyViews { .. }
            | Self::BudgetExceeded { .. }
            | Self::FixedViewTooLarge { .. }
            | Self::EnvelopeReserveTooLarge { .. } => "limit_exceeded",
            Self::InvalidDepth { .. } => "schema_violation",
        }
    }

    /// Serializes a [`ViewError`] into a bounded JSON error payload (`CK13`, `CINV13`,
    /// `CTC-handle-02`), trimming `candidates` / `suggestions` down to 0 so the serialized JSON
    /// never exceeds `max_bytes` whenever `max_bytes` is at least the zero-candidate envelope
    /// length (guaranteed for all valid request budgets `>= MIN_BUDGET_BYTES`). When `max_bytes`
    /// is below that zero-candidate floor, returns the most compact zero-candidate envelope.
    pub fn to_bounded_error_json(&self, doc_id: &str, revision: u64, max_bytes: usize) -> Vec<u8> {
        #[derive(Serialize)]
        struct BoundedAmbiguousDetails<'a> {
            candidate_count: usize,
            candidates: &'a [String],
        }
        #[derive(Serialize)]
        struct BoundedUnknownDetails<'a> {
            suggestions: &'a [String],
        }
        #[derive(Serialize)]
        struct EmptyDetails {}
        #[derive(Serialize)]
        struct ErrorBody<D: Serialize> {
            code: &'static str,
            message: String,
            retryable: bool,
            details: D,
            #[serde(skip_serializing_if = "Option::is_none")]
            hint: Option<&'static str>,
        }
        #[derive(Serialize)]
        struct ErrorEnvelope<'a, D: Serialize> {
            schema: &'static str,
            doc_id: &'a str,
            revision: u64,
            error: ErrorBody<D>,
        }

        match self {
            Self::AmbiguousHandle {
                candidate_count,
                candidates,
                ..
            } => {
                let verbose_msg = format!("ambiguous handle: matched {candidate_count} candidates");
                let verbose_hint = Some("pass one of the typed handles from candidates");
                let make_env = |msg: String, hint: Option<&'static str>, cands: &[String]| {
                    serde_json::to_vec(&ErrorEnvelope {
                        schema: "omnia.agent/1",
                        doc_id,
                        revision,
                        error: ErrorBody {
                            code: "ambiguous_handle",
                            message: msg,
                            retryable: false,
                            details: BoundedAmbiguousDetails {
                                candidate_count: *candidate_count,
                                candidates: cands,
                            },
                            hint,
                        },
                    })
                    .unwrap_or_default()
                };

                let base_verbose = make_env(verbose_msg.clone(), verbose_hint, &[]).len();
                let (msg, hint, empty_len) = if base_verbose <= max_bytes {
                    (verbose_msg, verbose_hint, base_verbose)
                } else {
                    let base_no_hint = make_env(verbose_msg.clone(), None, &[]).len();
                    if base_no_hint <= max_bytes {
                        (verbose_msg, None, base_no_hint)
                    } else {
                        let short_msg = "ambiguous".to_owned();
                        let base_short = make_env(short_msg.clone(), None, &[]).len();
                        (short_msg, None, base_short)
                    }
                };
                let avail = max_bytes.saturating_sub(empty_len);
                let fitted = bound_handles_for_json_budget(candidates, avail);
                make_env(msg, hint, &fitted)
            }
            Self::UnknownHandle { suggestions, .. } => {
                let full_msg = "unknown handle".to_owned();
                let full_hint = Some("pass a valid typed handle or alias");
                let make_env = |msg: String, hint: Option<&'static str>, sugs: &[String]| {
                    serde_json::to_vec(&ErrorEnvelope {
                        schema: "omnia.agent/1",
                        doc_id,
                        revision,
                        error: ErrorBody {
                            code: "unknown_item",
                            message: msg,
                            retryable: false,
                            details: BoundedUnknownDetails { suggestions: sugs },
                            hint,
                        },
                    })
                    .unwrap_or_default()
                };

                let base_verbose = make_env(full_msg.clone(), full_hint, &[]).len();
                let (msg, hint, empty_len) = if base_verbose <= max_bytes {
                    (full_msg, full_hint, base_verbose)
                } else {
                    let base_no_hint = make_env(full_msg.clone(), None, &[]).len();
                    if base_no_hint <= max_bytes {
                        (full_msg, None, base_no_hint)
                    } else {
                        let short_msg = "unknown".to_owned();
                        let base_short = make_env(short_msg.clone(), None, &[]).len();
                        (short_msg, None, base_short)
                    }
                };
                let avail = max_bytes.saturating_sub(empty_len);
                let fitted = bound_handles_for_json_budget(suggestions, avail);
                make_env(msg, hint, &fitted)
            }
            other => {
                let env = ErrorEnvelope {
                    schema: "omnia.agent/1",
                    doc_id,
                    revision,
                    error: ErrorBody {
                        code: other.code(),
                        message: other.to_string(),
                        retryable: matches!(other, Self::Stale(_)),
                        details: EmptyDetails {},
                        hint: None,
                    },
                };
                serde_json::to_vec(&env).unwrap_or_default()
            }
        }
    }
}

/// Read-only context passed to view rendering (`CINV1`, `CINV5`).
pub struct ViewContext<'a> {
    pub circuit: &'a Circuit,
    pub doc: &'a Doc,
    pub symbols: &'a SymbolLibrary,
    pub journal: Option<&'a Journal>,
    pub findings: &'a [FindingItem],
    pub outline_cache: Option<&'a mut OutlineCache>,
    pub scratch: Option<&'a mut RenderScratch>,
}

impl<'a> ViewContext<'a> {
    pub fn new(circuit: &'a Circuit, doc: &'a Doc, symbols: &'a SymbolLibrary) -> Self {
        Self {
            circuit,
            doc,
            symbols,
            journal: None,
            findings: circuit.all_findings(),
            outline_cache: None,
            scratch: None,
        }
    }

    pub fn with_journal(mut self, journal: &'a Journal) -> Self {
        self.journal = Some(journal);
        self
    }

    pub fn with_findings(mut self, findings: &'a [FindingItem]) -> Self {
        self.findings = findings;
        self
    }

    pub fn with_outline_cache(mut self, cache: &'a mut OutlineCache) -> Self {
        self.outline_cache = Some(cache);
        self
    }

    pub fn with_scratch(mut self, scratch: &'a mut RenderScratch) -> Self {
        self.scratch = Some(scratch);
        self
    }

    /// Checks `(lineage, revision)` alignment across `circuit`, `doc`, and optional `journal`
    /// (`CD18`, `CINV5`).
    pub fn check_fresh(&self) -> Result<(), ViewError> {
        verify_doc_state(self.circuit, self.doc)?;
        if let Some(j) = self.journal
            && (j.lineage() != self.doc.lineage() || j.revision() != self.doc.revision())
        {
            return Err(ViewError::Stale(Stale {
                circuit_lineage: j.lineage(),
                circuit_revision: j.revision(),
                doc_lineage: self.doc.lineage(),
                doc_revision: self.doc.revision(),
            }));
        }
        Ok(())
    }
}

#[inline]
pub(crate) fn verify_doc_state(circuit: &Circuit, doc: &Doc) -> Result<(), ViewError> {
    let cl: DocLineage = circuit.lineage();
    let cr = circuit.revision();
    let dl = doc.lineage();
    let dr = doc.revision();
    if cl != dl || cr != dr {
        return Err(ViewError::Stale(Stale {
            circuit_lineage: cl,
            circuit_revision: cr,
            doc_lineage: dl,
            doc_revision: dr,
        }));
    }
    Ok(())
}

/// Parameters for doc-free `since` rendering via [`Circuit::render_since_with`] (`CD6`, `CK8`,
/// `CINV6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinceRequest<'a> {
    pub revision: u64,
    pub budget: RenderBudget,
    pub format: Format,
    pub cursor: Option<&'a str>,
}

impl Circuit {
    /// Renders `req` against `(self, doc, symbols, journal)` into `out`, verifying `CINV5`
    /// `(lineage, revision)` alignment and enforcing `CK10`/`CK15` byte budgets.
    pub fn render(
        &self,
        doc: &Doc,
        symbols: &SymbolLibrary,
        journal: &Journal,
        req: &ViewRequest,
        out: &mut Vec<u8>,
    ) -> Result<Rendered, ViewError> {
        let mut ctx = ViewContext::new(self, doc, symbols).with_journal(journal);
        render_views_inner(&mut ctx, req, out)
    }

    /// Renders `req` using an explicit [`ViewContext`] (allowing a reused [`OutlineCache`] and
    /// Tier 0–3 [`FindingItem`] slice) into `out`.
    pub fn render_with_context(
        ctx: &mut ViewContext<'_>,
        req: &ViewRequest,
        out: &mut Vec<u8>,
    ) -> Result<Rendered, ViewError> {
        render_views_inner(ctx, req, out)
    }

    /// Renders `req` into structured per-view records (used by `C2.1` / `CD10` and tests).
    pub fn render_structured(
        ctx: &mut ViewContext<'_>,
        req: &ViewRequest,
    ) -> Result<RenderedDocument, ViewError> {
        render_views_structured_inner(ctx, req)
    }

    /// Renders one `since` page as a structured [`RenderedView`] directly from
    /// `(&Circuit, &Journal)` at an explicit serialized-view budget (`CD14`, `CINV7`). Used by
    /// frozen edit-delta paging, where the view shares an edit response envelope instead of the
    /// context operation's own minimum request budget.
    pub fn render_since_structured(
        &self,
        journal: &Journal,
        revision: u64,
        format: Format,
        cursor: Option<&str>,
        view_budget: usize,
        scratch: &mut RenderScratch,
    ) -> Result<Option<RenderedView>, ViewError> {
        render_since_structured_with_inner(
            self,
            journal,
            revision,
            format,
            cursor,
            view_budget,
            scratch,
        )
    }

    /// Renders the `since` view directly over `(&Circuit, &Journal)` without requiring `&Doc`,
    /// including cursor paging for oversized `CK8` / `CTC-since-06` entries (`C1.5`, `CINV5`).
    pub fn render_since(
        &self,
        journal: &Journal,
        revision: u64,
        budget: RenderBudget,
        format: Format,
        cursor: Option<&str>,
        out: &mut Vec<u8>,
    ) -> Result<Rendered, ViewError> {
        render_since_standalone_inner(self, journal, revision, budget, format, cursor, out)
    }

    /// Zero-allocation warm-path variant of [`Circuit::render_since`] reusing caller-owned
    /// [`RenderScratch`] buffers (`CINV6`).
    pub fn render_since_with(
        &self,
        journal: &Journal,
        req: SinceRequest<'_>,
        scratch: &mut RenderScratch,
        out: &mut Vec<u8>,
    ) -> Result<Rendered, ViewError> {
        render_since_with_inner(
            self,
            journal,
            req.revision,
            req.budget,
            (req.format, req.cursor),
            scratch,
            out,
        )
    }
}
