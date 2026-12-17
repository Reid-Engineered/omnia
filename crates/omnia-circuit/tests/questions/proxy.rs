//! Deterministic CI proxy for the C2.4 circuit question set (`context-plan.md` section 10,
//! `CB11`, `CB12`, `CD10`, `CD14`, `CK9`, `CINV9`).
//!
//! Runs scripted call plans against `omnia-circuit`, parses every `lines/1` response through
//! [`omnia_circuit::parse_lines`] (`CINV9`), verifies `CB11` byte limits on both channels (text
//! and serialized JSON), verifies `CB12` call counts, and checks every oracle-derived answer
//! assertion structurally against parsed records.

use omnia_circuit::{
    Circuit, DEFAULT_BUDGET_BYTES, Format, Journal, MAX_BUDGET_BYTES, ParsedField, ParsedLine,
    ParsedPinRef, RenderBudget, RenderScratch, ViewContext, ViewRequest, ViewSpec, parse_lines,
};
use omnia_doc::Doc;
use omnia_symbols::SymbolLibrary;

use crate::sheets::SheetKind;

/// The seven question families defined in `context-plan.md` section 10.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum QuestionFamily {
    Orientation,
    Attribute,
    NodeIncidence,
    TerminalNeighbours,
    Equivalence,
    Absence,
    EditVerification,
}

impl QuestionFamily {
    pub const ALL: [Self; 7] = [
        Self::Orientation,
        Self::Attribute,
        Self::NodeIncidence,
        Self::TerminalNeighbours,
        Self::Equivalence,
        Self::Absence,
        Self::EditVerification,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Orientation => "orientation",
            Self::Attribute => "attribute",
            Self::NodeIncidence => "node_incidence",
            Self::TerminalNeighbours => "terminal_neighbours",
            Self::Equivalence => "equivalence",
            Self::Absence => "absence",
            Self::EditVerification => "edit_verification",
        }
    }

    /// Maximum allowed extra `context` calls per `CB12`.
    pub const fn cb12_max_calls(self) -> usize {
        match self {
            Self::Orientation => 1,
            Self::Attribute
            | Self::NodeIncidence
            | Self::TerminalNeighbours
            | Self::Equivalence
            | Self::Absence => 2,
            Self::EditVerification => 0,
        }
    }
}

/// One step in a read-only call plan.
#[derive(Debug, Clone)]
pub enum CallStep {
    /// Issue a fixed list of [`ViewSpec`]s (empty vector = `summary` view).
    Static(Vec<ViewSpec>),
    /// Read the previous step's parsed `focus` output, look up the net connected to
    /// `(part_designator, pin_label)` on its `P` record, extract that net's typed handle from the
    /// matching `N` record, and issue `[ViewSpec::Net { name: handle }]`.
    FollowNetOfPin {
        part_designator: String,
        pin_label: String,
    },
}

/// An edit function applied to a forked document for `EditVerification` (`CD14`, `CB12`).
///
/// The function applies one or more commands (and optional undo), updating `circuit` and
/// `journal`, and returns the pre-edit revision from which the edit's own `since` delta is read.
pub type EditFn = fn(&mut Doc, &mut Circuit, &mut Journal, &SymbolLibrary) -> u64;

/// Scripted call plan for one question.
pub enum CallPlan {
    /// One or more `context` calls (read-only families).
    ContextCalls(Vec<CallStep>),
    /// Edit whose response carries its own `since` delta (`CD14`): 0 extra context calls (`CB12`).
    EditDelta(EditFn),
}

/// Structural assertion checked against parsed `lines/1` records (`ParsedLine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerAssertion {
    /// A `=` header line for `view` contains exact `token` (e.g. `parts=10000`, `events=0`).
    HeaderToken { view: &'static str, token: String },
    /// A `=` header line for `check` simultaneously states `match=yes`/`match=no`, `left=<left>`,
    /// and `right=<right>` (and optional `mode=<mode>`) on the SAME header line.
    CheckHeader {
        matched: bool,
        mode: Option<&'static str>,
        left: String,
        right: String,
    },
    /// A `P` record matches `designator` and effective `value` (and optional `symbol`).
    PartAttribute {
        designator: String,
        symbol: Option<String>,
        value: String,
    },
    /// A `P` record (including `+` continuations) for `designator` states `pin:net`.
    PartPinOnNet {
        designator: String,
        pin: String,
        net: String,
    },
    /// An `N` record matches `name` and optional `kind`, exact `pins` count, and `hub` flag.
    NetRecord {
        name: String,
        kind: Option<&'static str>,
        pins: Option<usize>,
        hub: Option<bool>,
    },
    /// An `A` alias record under the `N` record named `net` equals `alias`.
    NetAlias { net: String, alias: String },
    /// An `M` member record (optionally scoped to the preceding `N` record named `net`) contains
    /// `(designator, pin)`.
    MemberPin {
        net: Option<String>,
        designator: String,
        pin: String,
    },
    /// An `E` event record of `kind` (e.g. `move`, `value`, `merge`, `split`, `add`, `remove`)
    /// contains every token in `required_tokens`.
    EventLine {
        kind: &'static str,
        required_tokens: Vec<String>,
    },
    /// An `F` finding record with `id` lists every handle in `required_handles` (or has zero
    /// handles when `required_handles` is empty).
    FindingLine {
        id: &'static str,
        required_handles: Vec<String>,
    },
    /// Exact set equality across all `F` finding records with `id` in a non-elided `findings` view
    /// (fails if any extra finding appears, any expected finding is missing, no `findings` header
    /// was rendered, or any `.` elision record is present).
    ExactFindingSet {
        id: &'static str,
        expected_handle_sets: Vec<Vec<String>>,
    },
    /// Negative assertion: a `findings` view was rendered without `.` elisions, and no `F`
    /// finding record with `id` mentions `forbidden_handle`.
    AbsentFinding {
        id: &'static str,
        forbidden_handle: String,
    },
    /// A `.` elision record appears (proving bounded paging on large sheets).
    HasElision,
}

/// Complete specification of one question in the C2.4 question set.
pub struct Question {
    pub id: String,
    pub family: QuestionFamily,
    pub sheet_name: String,
    pub sheet_kind: SheetKind,
    pub prompt: String,
    pub plan: CallPlan,
    pub assertions: Vec<AnswerAssertion>,
}

/// Recorded wire outputs and channel byte counts for one call (or one edit-delta response).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedCall {
    pub lines_text: String,
    pub lines_bytes: usize,
    pub lines_json_channel_bytes: usize,
    pub structured_lines_json: String,
    pub json_rows_text: String,
    pub json_rows_bytes: usize,
    pub elided: bool,
}

/// Complete outcome of running one question through the CI proxy.
#[derive(Debug, Clone)]
pub struct QuestionRun {
    pub question_id: String,
    pub family: QuestionFamily,
    pub sheet_name: String,
    pub sheet_kind: SheetKind,
    pub prompt: String,
    /// Number of extra `context` calls (0 for `EditVerification` under `CD14` / `CB12`).
    pub extra_calls: usize,
    pub calls: Vec<RecordedCall>,
}

/// Failure modes caught by the CI proxy (also exercised by negative control tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyFailure {
    BudgetExceeded {
        question_id: String,
        call_index: usize,
        channel: &'static str,
        bytes: usize,
        limit: usize,
    },
    CallCountExceeded {
        question_id: String,
        family: QuestionFamily,
        actual_calls: usize,
        limit: usize,
    },
    RenderError {
        question_id: String,
        call_index: usize,
        detail: String,
    },
    LineParseError {
        question_id: String,
        call_index: usize,
        detail: String,
    },
    FollowHandleNotFound {
        question_id: String,
        part_designator: String,
        pin_label: String,
    },
    MissingAnswer {
        question_id: String,
        assertion: String,
    },
}

/// Executes one question against `doc` / `circuit` / `journal` under `budget_bytes` (default
/// `DEFAULT_BUDGET_BYTES = 12_288`, `CB11`) and enforces `CB11`, `CB12`, `CINV9`, and every
/// oracle-derived [`AnswerAssertion`].
pub fn run_question(
    q: &Question,
    doc: &Doc,
    circuit: &Circuit,
    journal: &Journal,
    symbols: &SymbolLibrary,
    budget_bytes: usize,
) -> Result<QuestionRun, ProxyFailure> {
    let mut recorded_calls: Vec<RecordedCall> = Vec::new();
    let mut all_parsed: Vec<ParsedLine> = Vec::new();

    let extra_calls = match &q.plan {
        CallPlan::ContextCalls(steps) => {
            if steps.len() > q.family.cb12_max_calls() {
                return Err(ProxyFailure::CallCountExceeded {
                    question_id: q.id.clone(),
                    family: q.family,
                    actual_calls: steps.len(),
                    limit: q.family.cb12_max_calls(),
                });
            }
            let mut prev_parsed: Vec<ParsedLine> = Vec::new();
            for (idx, step) in steps.iter().enumerate() {
                let views = match step {
                    CallStep::Static(v) => v.clone(),
                    CallStep::FollowNetOfPin {
                        part_designator,
                        pin_label,
                    } => {
                        let handle =
                            extract_net_handle_for_pin(&prev_parsed, part_designator, pin_label)
                                .ok_or_else(|| ProxyFailure::FollowHandleNotFound {
                                    question_id: q.id.clone(),
                                    part_designator: part_designator.clone(),
                                    pin_label: pin_label.clone(),
                                })?;
                        vec![ViewSpec::Net { name: handle }]
                    }
                };
                let mut ctx = ViewContext::new(circuit, doc, symbols).with_journal(journal);
                let call = execute_context_call(&q.id, idx, &mut ctx, views, budget_bytes)?;
                let parsed =
                    parse_lines(&call.lines_text).map_err(|e| ProxyFailure::LineParseError {
                        question_id: q.id.clone(),
                        call_index: idx,
                        detail: format!("{e}"),
                    })?;
                prev_parsed.clone_from(&parsed);
                all_parsed.extend(parsed);
                recorded_calls.push(call);
            }
            steps.len()
        }
        CallPlan::EditDelta(edit_fn) => {
            assert_eq!(
                q.family,
                QuestionFamily::EditVerification,
                "CallPlan::EditDelta is only allowed for QuestionFamily::EditVerification (got {:?} on {})",
                q.family,
                q.id
            );
            let mut forked = doc.fork();
            let mut edit_circuit = Circuit::build(&forked, symbols);
            let mut edit_journal = Journal::open(&edit_circuit, &forked);
            let rev_before = edit_fn(&mut forked, &mut edit_circuit, &mut edit_journal, symbols);

            let call = execute_edit_delta(
                &q.id,
                &edit_circuit,
                &edit_journal,
                rev_before,
                budget_bytes,
            )?;
            let parsed =
                parse_lines(&call.lines_text).map_err(|e| ProxyFailure::LineParseError {
                    question_id: q.id.clone(),
                    call_index: 0,
                    detail: format!("{e}"),
                })?;
            all_parsed.extend(parsed);
            recorded_calls.push(call);
            0
        }
    };

    verify_assertions(&q.id, &all_parsed, &q.assertions)?;

    Ok(QuestionRun {
        question_id: q.id.clone(),
        family: q.family,
        sheet_name: q.sheet_name.clone(),
        sheet_kind: q.sheet_kind,
        prompt: q.prompt.clone(),
        extra_calls,
        calls: recorded_calls,
    })
}

/// Checks `CB11` budget limits on a single [`RecordedCall`]. Exposed so negative-control tests
/// can verify the budget guard rejects over-budget payloads directly.
pub fn check_cb11_limits(
    question_id: &str,
    call_index: usize,
    call: &RecordedCall,
    budget_limit: usize,
) -> Result<(), ProxyFailure> {
    let effective_limit = budget_limit.min(MAX_BUDGET_BYTES);
    if call.lines_bytes > effective_limit {
        return Err(ProxyFailure::BudgetExceeded {
            question_id: question_id.to_owned(),
            call_index,
            channel: "lines/1",
            bytes: call.lines_bytes,
            limit: effective_limit,
        });
    }
    if call.lines_json_channel_bytes > effective_limit {
        return Err(ProxyFailure::BudgetExceeded {
            question_id: question_id.to_owned(),
            call_index,
            channel: "structuredContent(lines)",
            bytes: call.lines_json_channel_bytes,
            limit: effective_limit,
        });
    }
    if call.structured_lines_json.len() > effective_limit {
        return Err(ProxyFailure::BudgetExceeded {
            question_id: question_id.to_owned(),
            call_index,
            channel: "structuredContent(lines)",
            bytes: call.structured_lines_json.len(),
            limit: effective_limit,
        });
    }
    if call.json_rows_bytes > effective_limit {
        return Err(ProxyFailure::BudgetExceeded {
            question_id: question_id.to_owned(),
            call_index,
            channel: "json(rows)",
            bytes: call.json_rows_bytes,
            limit: effective_limit,
        });
    }
    Ok(())
}

fn execute_context_call(
    question_id: &str,
    call_index: usize,
    ctx: &mut ViewContext<'_>,
    views: Vec<ViewSpec>,
    budget_bytes: usize,
) -> Result<RecordedCall, ProxyFailure> {
    let budget = RenderBudget::Bytes(budget_bytes);

    // 1. Format::Lines (default model-facing channel + structuredContent JSON channel)
    let req_lines = ViewRequest {
        views: views.clone(),
        budget,
        format: Format::Lines,
    };
    let mut out_lines = Vec::new();
    let rendered_lines =
        Circuit::render_with_context(ctx, &req_lines, &mut out_lines).map_err(|e| {
            ProxyFailure::RenderError {
                question_id: question_id.to_owned(),
                call_index,
                detail: format!("lines render failed: {e}"),
            }
        })?;
    let structured_doc =
        Circuit::render_structured(ctx, &req_lines).map_err(|e| ProxyFailure::RenderError {
            question_id: question_id.to_owned(),
            call_index,
            detail: format!("structured lines render failed: {e}"),
        })?;
    let structured_lines_json =
        serde_json::to_string(&structured_doc).expect("RenderedDocument serializes");
    let lines_text = String::from_utf8(out_lines).expect("lines/1 is valid UTF-8");

    // Verify CD10 parity: lines joined from structuredContent equal lines_text.
    let joined_structured: String = structured_doc
        .views
        .iter()
        .filter_map(|v| v.lines.as_ref())
        .flat_map(|ls| ls.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        joined_structured, lines_text,
        "{question_id}: CD10 structured lines diverged from text lines"
    );

    // 2. Format::Json (machine-facing rows channel)
    let req_json = ViewRequest {
        views,
        budget,
        format: Format::Json,
    };
    let mut out_json = Vec::new();
    let rendered_json =
        Circuit::render_with_context(ctx, &req_json, &mut out_json).map_err(|e| {
            ProxyFailure::RenderError {
                question_id: question_id.to_owned(),
                call_index,
                detail: format!("json render failed: {e}"),
            }
        })?;
    let json_rows_text = String::from_utf8(out_json).expect("JSON is valid UTF-8");

    let call = RecordedCall {
        lines_bytes: rendered_lines.bytes,
        lines_json_channel_bytes: rendered_lines.json_channel_bytes,
        lines_text,
        structured_lines_json,
        json_rows_bytes: rendered_json.bytes,
        json_rows_text,
        elided: rendered_lines.elided,
    };
    check_cb11_limits(question_id, call_index, &call, budget_bytes)?;
    Ok(call)
}

fn execute_edit_delta(
    question_id: &str,
    circuit: &Circuit,
    journal: &Journal,
    rev_before: u64,
    budget_bytes: usize,
) -> Result<RecordedCall, ProxyFailure> {
    let budget = RenderBudget::Bytes(budget_bytes);

    // 1. Format::Lines edit delta (`since` from pre-edit revision, CD14).
    let mut out_lines = Vec::new();
    let rendered_lines = circuit
        .render_since(
            journal,
            rev_before,
            budget,
            Format::Lines,
            None,
            &mut out_lines,
        )
        .map_err(|e| ProxyFailure::RenderError {
            question_id: question_id.to_owned(),
            call_index: 0,
            detail: format!("since lines render failed: {e}"),
        })?;
    let lines_text = String::from_utf8(out_lines).expect("since lines/1 is valid UTF-8");

    // Cross-check C2.2's `render_since_structured` (CD14 frozen edit-delta view) matches lines.
    // `omnia-circuit`'s internal outer JSON envelope reserve (`OUTER_ENVELOPE_RESERVE`, `CK10`)
    // is subtracted here; `check_cb11_limits` also checks actual serialized `structured_lines_json.len()`.
    let mut scratch = RenderScratch::new();
    let structured_view = circuit
        .render_since_structured(
            journal,
            rev_before,
            Format::Lines,
            None,
            budget_bytes.saturating_sub(CIRCUIT_ENVELOPE_RESERVE_BYTES),
            &mut scratch,
        )
        .map_err(|e| ProxyFailure::RenderError {
            question_id: question_id.to_owned(),
            call_index: 0,
            detail: format!("render_since_structured failed: {e}"),
        })?
        .expect("since structured view present for in-range revision");
    let structured_lines_json =
        serde_json::to_string(&structured_view).expect("RenderedView serializes");
    if let Some(view_lines) = &structured_view.lines {
        assert_eq!(
            view_lines.join("\n"),
            lines_text,
            "{question_id}: render_since_structured lines diverged from render_since"
        );
    }

    // 2. Format::Json edit delta.
    let mut out_json = Vec::new();
    let rendered_json = circuit
        .render_since(
            journal,
            rev_before,
            budget,
            Format::Json,
            None,
            &mut out_json,
        )
        .map_err(|e| ProxyFailure::RenderError {
            question_id: question_id.to_owned(),
            call_index: 0,
            detail: format!("since json render failed: {e}"),
        })?;
    let json_rows_text = String::from_utf8(out_json).expect("since JSON is valid UTF-8");

    let call = RecordedCall {
        lines_bytes: rendered_lines.bytes,
        lines_json_channel_bytes: rendered_lines.json_channel_bytes,
        lines_text,
        structured_lines_json,
        json_rows_bytes: rendered_json.bytes,
        json_rows_text,
        elided: rendered_lines.elided,
    };
    check_cb11_limits(question_id, 0, &call, budget_bytes)?;
    Ok(call)
}

fn field_str(field: &ParsedField) -> &str {
    match field {
        ParsedField::Text(s) => s.as_str(),
        ParsedField::Truncated { preview, .. } => preview.as_str(),
        ParsedField::Fragment { text, .. } => text.as_str(),
    }
}

/// Extracts the typed net handle (e.g. `net:"VCC"` or `net:pin:0.1`) for `(part_designator,
/// pin_label)` from a prior `focus` response's parsed `P` and `N` lines.
fn extract_net_handle_for_pin(
    parsed: &[ParsedLine],
    part_designator: &str,
    pin_label: &str,
) -> Option<String> {
    let mut net_name: Option<String> = None;
    let mut active_part: Option<&str> = None;
    for line in parsed {
        match line {
            ParsedLine::Part {
                designator, pins, ..
            } => {
                let des = field_str(designator);
                active_part = Some(des);
                if des == part_designator {
                    for pn in pins {
                        if field_str(&pn.pin) == pin_label {
                            net_name = Some(field_str(&pn.net).to_owned());
                        }
                    }
                }
            }
            ParsedLine::Continuation(pins) => {
                if active_part == Some(part_designator) {
                    for pn in pins {
                        if field_str(&pn.pin) == pin_label {
                            net_name = Some(field_str(&pn.net).to_owned());
                        }
                    }
                }
            }
            _ => {
                active_part = None;
            }
        }
    }
    let target_name = net_name?;
    for line in parsed {
        if let ParsedLine::Net { name, key, .. } = line
            && field_str(name) == target_name
        {
            return Some(key.clone());
        }
    }
    Some(target_name)
}

/// Checks every [`AnswerAssertion`] structurally against `parsed`.
pub fn verify_assertions(
    question_id: &str,
    parsed: &[ParsedLine],
    assertions: &[AnswerAssertion],
) -> Result<(), ProxyFailure> {
    for assertion in assertions {
        if !assertion_holds(parsed, assertion) {
            return Err(ProxyFailure::MissingAnswer {
                question_id: question_id.to_owned(),
                assertion: format!("{assertion:?}"),
            });
        }
    }
    Ok(())
}

fn assertion_holds(parsed: &[ParsedLine], assertion: &AnswerAssertion) -> bool {
    match assertion {
        AnswerAssertion::HeaderToken { view, token } => parsed.iter().any(|line| {
            matches!(
                line,
                ParsedLine::Header { view: v, tokens }
                    if v == view && tokens.iter().any(|t| t == token)
            )
        }),
        AnswerAssertion::CheckHeader {
            matched,
            mode,
            left,
            right,
        } => {
            let match_tok = if *matched { "match=yes" } else { "match=no" };
            let left_tok = format!("left={left}");
            let right_tok = format!("right={right}");
            let mode_tok = mode.map(|m| format!("mode={m}"));
            parsed.iter().any(|line| {
                if let ParsedLine::Header { view, tokens } = line
                    && view == "check"
                {
                    tokens.iter().any(|t| t == match_tok)
                        && tokens.iter().any(|t| t == &left_tok)
                        && tokens.iter().any(|t| t == &right_tok)
                        && mode_tok
                            .as_ref()
                            .is_none_or(|mt| tokens.iter().any(|t| t == mt))
                } else {
                    false
                }
            })
        }
        AnswerAssertion::PartAttribute {
            designator,
            symbol,
            value,
        } => parsed.iter().any(|line| {
            if let ParsedLine::Part {
                designator: d,
                symbol: s,
                value: v,
                ..
            } = line
            {
                field_str(d) == designator
                    && field_str(v) == value
                    && symbol
                        .as_deref()
                        .is_none_or(|expected| field_str(s) == expected)
            } else {
                false
            }
        }),
        AnswerAssertion::PartPinOnNet {
            designator,
            pin,
            net,
        } => {
            let mut active_match = false;
            for line in parsed {
                match line {
                    ParsedLine::Part {
                        designator: d,
                        pins,
                        ..
                    } => {
                        active_match = field_str(d) == designator;
                        if active_match
                            && pins
                                .iter()
                                .any(|pn| field_str(&pn.pin) == pin && field_str(&pn.net) == net)
                        {
                            return true;
                        }
                    }
                    ParsedLine::Continuation(pins) => {
                        if active_match
                            && pins
                                .iter()
                                .any(|pn| field_str(&pn.pin) == pin && field_str(&pn.net) == net)
                        {
                            return true;
                        }
                    }
                    _ => {
                        active_match = false;
                    }
                }
            }
            false
        }
        AnswerAssertion::NetRecord {
            name,
            kind,
            pins,
            hub,
        } => parsed.iter().any(|line| {
            if let ParsedLine::Net {
                name: n,
                kind: k,
                pins: p,
                hub: h,
                ..
            } = line
            {
                field_str(n) == name
                    && kind.is_none_or(|ek| k == ek)
                    && pins.is_none_or(|ep| *p == ep)
                    && hub.is_none_or(|eh| *h == eh)
            } else {
                false
            }
        }),
        AnswerAssertion::NetAlias { net, alias } => {
            let mut current_net: Option<&str> = None;
            for line in parsed {
                match line {
                    ParsedLine::Net { name, .. } => {
                        current_net = Some(field_str(name));
                    }
                    ParsedLine::Alias(a) => {
                        if current_net == Some(net.as_str()) && field_str(a) == alias {
                            return true;
                        }
                    }
                    ParsedLine::Header { .. } | ParsedLine::Legend(_) | ParsedLine::Part { .. } => {
                        current_net = None;
                    }
                    _ => {}
                }
            }
            false
        }
        AnswerAssertion::MemberPin {
            net,
            designator,
            pin,
        } => {
            let mut current_net: Option<&str> = None;
            for line in parsed {
                match line {
                    ParsedLine::Net { name, .. } => {
                        current_net = Some(field_str(name));
                    }
                    ParsedLine::Members(members) => {
                        let net_ok = net
                            .as_deref()
                            .is_none_or(|expected| current_net == Some(expected));
                        if net_ok
                            && members.iter().any(|m| match m {
                                ParsedPinRef::Number {
                                    designator: d,
                                    number: n,
                                } => field_str(d) == designator && field_str(n) == pin,
                                ParsedPinRef::Index {
                                    designator: d,
                                    index,
                                } => field_str(d) == designator && format!("#{index}") == *pin,
                            })
                        {
                            return true;
                        }
                    }
                    ParsedLine::Header { .. } | ParsedLine::Legend(_) | ParsedLine::Part { .. } => {
                        current_net = None;
                    }
                    _ => {}
                }
            }
            false
        }
        AnswerAssertion::EventLine {
            kind,
            required_tokens,
        } => parsed.iter().any(|line| {
            if let ParsedLine::Event { kind: k, tokens } = line {
                k == kind
                    && required_tokens
                        .iter()
                        .all(|req| tokens.iter().any(|t| t == req))
            } else {
                false
            }
        }),
        AnswerAssertion::FindingLine {
            id,
            required_handles,
        } => parsed.iter().any(|line| {
            if let ParsedLine::Finding {
                id: fid, handles, ..
            } = line
            {
                field_str(fid) == *id
                    && if required_handles.is_empty() {
                        handles.is_empty()
                    } else {
                        required_handles
                            .iter()
                            .all(|req| handles.iter().any(|h| field_str(h) == req))
                    }
            } else {
                false
            }
        }),
        AnswerAssertion::ExactFindingSet {
            id,
            expected_handle_sets,
        } => {
            let has_findings_view = parsed
                .iter()
                .any(|line| matches!(line, ParsedLine::Header { view, .. } if view == "findings"));
            let has_elision = parsed
                .iter()
                .any(|line| matches!(line, ParsedLine::Elision { .. }));
            if !has_findings_view || has_elision {
                return false;
            }
            let mut actual: Vec<Vec<String>> = parsed
                .iter()
                .filter_map(|line| {
                    if let ParsedLine::Finding {
                        id: fid, handles, ..
                    } = line
                        && field_str(fid) == *id
                    {
                        let mut hs: Vec<String> =
                            handles.iter().map(|h| field_str(h).to_owned()).collect();
                        hs.sort();
                        Some(hs)
                    } else {
                        None
                    }
                })
                .collect();
            actual.sort();
            let mut expected: Vec<Vec<String>> = expected_handle_sets
                .iter()
                .map(|hs| {
                    let mut copy = hs.clone();
                    copy.sort();
                    copy
                })
                .collect();
            expected.sort();
            actual == expected
        }
        AnswerAssertion::AbsentFinding {
            id,
            forbidden_handle,
        } => {
            let has_findings_view = parsed
                .iter()
                .any(|line| matches!(line, ParsedLine::Header { view, .. } if view == "findings"));
            let has_elision = parsed
                .iter()
                .any(|line| matches!(line, ParsedLine::Elision { .. }));
            has_findings_view
                && !has_elision
                && !parsed.iter().any(|line| {
                    if let ParsedLine::Finding {
                        id: fid, handles, ..
                    } = line
                    {
                        field_str(fid) == *id
                            && handles.iter().any(|h| field_str(h) == forbidden_handle)
                    } else {
                        false
                    }
                })
        }
        AnswerAssertion::HasElision => parsed
            .iter()
            .any(|line| matches!(line, ParsedLine::Elision { .. })),
    }
}

/// Default budget constant re-exported for callers (`CB11`: 12,288 bytes).
pub const CB11_DEFAULT_BUDGET: usize = DEFAULT_BUDGET_BYTES;

/// `omnia-circuit`'s internal outer JSON envelope reserve (`OUTER_ENVELOPE_RESERVE`, `CK10`).
pub const CIRCUIT_ENVELOPE_RESERVE_BYTES: usize = 96;
