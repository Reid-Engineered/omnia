//! Transport-neutral execution of the `context` operation (`C2.1`, `CD9`, `CD10`, `CK10`–`CK15`).

use omnia_circuit::{
    Circuit, DEFAULT_BUDGET_BYTES, Format, Journal, MAX_BUDGET_BYTES, MAX_FOCUS_DEPTH,
    MAX_VIEWS_PER_REQUEST, MIN_BUDGET_BYTES, OutlineCache, RenderBudget, RenderScratch,
    ViewContext, ViewError, ViewRequest, ViewSpec, bound_handles_for_json_budget,
};
use omnia_doc::{Change, Doc};
use omnia_symbols::SymbolLibrary;

use crate::{
    ErrorKind,
    error::{AgentError, Limit},
    schema::{ContextArgs, ContextResult, ContextViewSpec, DocId, Output, Response},
};

/// `OUTER_ENVELOPE_RESERVE` inside `omnia-circuit`'s byte allocator.
const CIRCUIT_OUTER_RESERVE: usize = 96;

/// Derived circuit state retained per open document in `AgentService` (`C2.1`, `CD18`).
pub(crate) struct CircuitState {
    pub(crate) circuit: Circuit,
    pub(crate) journal: Journal,
    pub(crate) outline_cache: OutlineCache,
    pub(crate) scratch: RenderScratch,
}

impl std::fmt::Debug for CircuitState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CircuitState")
            .field("lineage", &self.circuit.lineage())
            .field("revision", &self.circuit.revision())
            .finish_non_exhaustive()
    }
}

impl CircuitState {
    /// Builds derived circuit, journal, and outline cache state from `doc`.
    pub(crate) fn new(doc: &Doc, symbols: &SymbolLibrary) -> Self {
        let circuit = Circuit::build(doc, symbols);
        let journal = Journal::open(&circuit, doc);
        let outline_cache = OutlineCache::build(&circuit, doc, symbols);
        Self {
            circuit,
            journal,
            outline_cache,
            scratch: RenderScratch::new(),
        }
    }

    /// Incrementally applies `change` when this state matches its pre-state, otherwise rebuilds.
    pub(crate) fn apply_change(&mut self, doc: &Doc, symbols: &SymbolLibrary, change: &Change) {
        let rev = self.circuit.revision();
        if self.circuit.lineage() == change.lineage
            && doc.lineage() == change.lineage
            && change.revision == doc.revision()
            && (doc.revision() == rev || doc.revision() == rev.saturating_add(1))
        {
            self.journal.update(&mut self.circuit, doc, symbols, change);
            self.outline_cache
                .update(&self.circuit, doc, symbols, change);
        } else {
            *self = Self::new(doc, symbols);
        }
    }

    /// Rebuilds if `doc`'s lineage or revision diverged from this state (e.g., host-side edit).
    pub(crate) fn ensure_current(&mut self, doc: &Doc, symbols: &SymbolLibrary) {
        if self.circuit.lineage() != doc.lineage() || self.circuit.revision() != doc.revision() {
            *self = Self::new(doc, symbols);
        } else {
            self.outline_cache.sync(&self.circuit, doc, symbols);
        }
    }
}

/// Executes `context` against `doc` and `state` without repairing a stale `state` (`CINV5`, `CINV11`).
pub(crate) fn run(
    doc_id: DocId,
    args: &ContextArgs,
    doc: &Doc,
    symbols: &SymbolLibrary,
    state: &mut CircuitState,
) -> Result<ContextResult, AgentError> {
    if args.views.len() > MAX_VIEWS_PER_REQUEST {
        return Err(AgentError::new(ErrorKind::LimitExceeded {
            limit: Limit::ContextViews,
            value: u64::try_from(args.views.len()).unwrap_or(u64::MAX),
        }));
    }

    let requested_budget = match args.budget {
        Some(b) => {
            let b_usize = b as usize;
            if b_usize > MAX_BUDGET_BYTES {
                return Err(AgentError::new(ErrorKind::LimitExceeded {
                    limit: Limit::ContextBudget,
                    value: u64::from(b),
                }));
            }
            b_usize
        }
        None => DEFAULT_BUDGET_BYTES,
    };
    let effective_budget = requested_budget.max(MIN_BUDGET_BYTES);
    let format = args.format.map_or(Format::Lines, Format::from);

    let views: Vec<ViewSpec> = args.views.iter().map(ContextViewSpec::to_circuit).collect();
    let revision = doc.revision();
    let render_budget =
        budget_for_agent_envelope(doc_id, revision, effective_budget).max(MIN_BUDGET_BYTES);

    let req = ViewRequest {
        views,
        budget: RenderBudget::Bytes(render_budget),
        format,
    };

    let result = {
        let mut ctx = ViewContext::new(&state.circuit, doc, symbols)
            .with_journal(&state.journal)
            .with_outline_cache(&mut state.outline_cache)
            .with_scratch(&mut state.scratch);
        Circuit::render_structured(&mut ctx, &req)
    };

    match result {
        Ok(rendered) => {
            let out = ContextResult {
                views: rendered.views,
            };
            debug_assert!(
                Response::new(
                    Some(doc_id),
                    Some(revision),
                    Ok(Output::Context(out.clone()))
                )
                .expect("context response is valid")
                .to_json()
                .len()
                    <= effective_budget,
                "CINV11: serialized ContextResult must stay within effective budget"
            );
            Ok(out)
        }
        Err(ViewError::InvalidCursor { reason }) => {
            let path = find_invalid_cursor_path(&args.views, doc, symbols, state, format);
            Err(AgentError::with_message(
                ErrorKind::SchemaViolation { path },
                format!("schema violation: {reason}"),
            ))
        }
        Err(err) => Err(map_view_error(
            doc_id,
            revision,
            effective_budget,
            &args.views,
            err,
        )),
    }
}

fn budget_for_agent_envelope(doc_id: DocId, revision: u64, effective_budget: usize) -> usize {
    let empty = Response::new(
        Some(doc_id),
        Some(revision),
        Ok(Output::Context(ContextResult { views: Vec::new() })),
    )
    .expect("context response is document-scoped");
    let wrapper_bytes = empty
        .to_json()
        .len()
        .saturating_sub(r#"{"views":[]}"#.len());
    let extra_reserve = wrapper_bytes.saturating_sub(CIRCUIT_OUTER_RESERVE);
    effective_budget.saturating_sub(extra_reserve)
}

fn map_view_error(
    doc_id: DocId,
    revision: u64,
    effective_budget: usize,
    views: &[ContextViewSpec],
    err: ViewError,
) -> AgentError {
    match err {
        ViewError::Stale(s) => AgentError::with_message(
            ErrorKind::StaleRevision {
                expected: s.circuit_revision,
                actual: s.doc_revision,
            },
            s.to_string(),
        ),
        ViewError::StaleCursor { .. } => {
            AgentError::with_message(ErrorKind::StaleCursor, err.to_string())
        }
        ViewError::InvalidCursor { .. } => {
            unreachable!("handled before map_view_error with cursor probe")
        }
        ViewError::UnknownRevision { .. } => {
            AgentError::with_message(ErrorKind::UnknownRevision, err.to_string())
        }
        ViewError::AmbiguousHandle {
            candidate_count,
            candidates,
            ..
        } => {
            let count_u64 = u64::try_from(candidate_count).unwrap_or(u64::MAX);
            fit_handles_error(doc_id, revision, effective_budget, &candidates, |fitted| {
                ErrorKind::AmbiguousHandle {
                    candidate_count: count_u64,
                    candidates: fitted,
                }
            })
        }
        ViewError::UnknownHandle { suggestions, .. } => {
            fit_handles_error(doc_id, revision, effective_budget, &suggestions, |fitted| {
                ErrorKind::UnknownHandle {
                    suggestions: fitted,
                }
            })
        }
        ViewError::TooManyViews { count, .. } => AgentError::new(ErrorKind::LimitExceeded {
            limit: Limit::ContextViews,
            value: u64::try_from(count).unwrap_or(u64::MAX),
        }),
        ViewError::BudgetExceeded { requested, .. } => AgentError::new(ErrorKind::LimitExceeded {
            limit: Limit::ContextBudget,
            value: u64::try_from(requested).unwrap_or(u64::MAX),
        }),
        ViewError::InvalidDepth { .. } => {
            let path = find_invalid_depth_path(views);
            AgentError::with_message(ErrorKind::SchemaViolation { path }, err.to_string())
        }
    }
}

/// Bounds `candidates` / `suggestions` against the actual serialized `Response` envelope so both
/// channels fit inside `budget_bytes` (`CK13`, `CINV11`, `CINV13`, `CTC-handle-02`).
fn fit_handles_error(
    doc_id: DocId,
    revision: u64,
    budget_bytes: usize,
    handles: &[String],
    make_kind: impl Fn(Vec<String>) -> ErrorKind,
) -> AgentError {
    let empty = AgentError::new(make_kind(Vec::new()));
    let empty_len = Response::new(Some(doc_id), Some(revision), Err(empty.clone()))
        .expect("document-scoped error envelope is valid")
        .to_json()
        .len();
    let avail = budget_bytes.saturating_sub(empty_len);
    let mut fitted = bound_handles_for_json_budget(handles, avail);
    loop {
        let err = AgentError::new(make_kind(fitted.clone()));
        let len = Response::new(Some(doc_id), Some(revision), Err(err.clone()))
            .expect("document-scoped error envelope is valid")
            .to_json()
            .len();
        if len <= budget_bytes || fitted.is_empty() {
            return err;
        }
        fitted.pop();
    }
}

fn find_invalid_depth_path(views: &[ContextViewSpec]) -> String {
    for (i, view) in views.iter().enumerate() {
        if let ContextViewSpec::Focus(f) = view
            && let Some(d) = f.depth
            && (d == 0 || d > MAX_FOCUS_DEPTH)
        {
            return format!("/params/views/{i}/focus/depth");
        }
    }
    "/params/views".to_owned()
}

fn find_invalid_cursor_path(
    views: &[ContextViewSpec],
    doc: &Doc,
    symbols: &SymbolLibrary,
    state: &mut CircuitState,
    format: Format,
) -> String {
    let mut cursor_candidates = Vec::new();
    for (i, view) in views.iter().enumerate() {
        match view {
            ContextViewSpec::Cursor(_) => {
                cursor_candidates.push((format!("/params/views/{i}/cursor"), view.to_circuit()));
            }
            ContextViewSpec::Text(t) if t.cursor.is_some() => {
                cursor_candidates
                    .push((format!("/params/views/{i}/text/cursor"), view.to_circuit()));
            }
            _ => {}
        }
    }
    if cursor_candidates.len() == 1 {
        return cursor_candidates.into_iter().next().unwrap().0;
    }
    for (path, spec) in cursor_candidates {
        let probe = ViewRequest {
            views: vec![spec],
            budget: RenderBudget::Bytes(MIN_BUDGET_BYTES),
            format,
        };
        let mut ctx = ViewContext::new(&state.circuit, doc, symbols)
            .with_journal(&state.journal)
            .with_outline_cache(&mut state.outline_cache)
            .with_scratch(&mut state.scratch);
        if matches!(
            Circuit::render_structured(&mut ctx, &probe),
            Err(ViewError::InvalidCursor { .. })
        ) {
            return path;
        }
    }
    "/params/views".to_owned()
}

#[cfg(test)]
mod tests {
    use omnia_circuit::{
        DEFAULT_BUDGET_BYTES, MAX_BUDGET_BYTES, MAX_VIEWS_PER_REQUEST, MIN_BUDGET_BYTES,
        ParsedField, ParsedLine, ViewRowJson, parse_lines, view::since::SinceRowJson,
    };
    use omnia_doc::{
        Command, Doc, Label, Orient, Params, Part, PartId, PlaceDef, Pt, Rect, SymbolId,
    };
    use omnia_symbols::SymbolLibrary;
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        AgentService, DocHost, ErrorCode, HeadlessHost, OpName, Policy,
        error::Limit,
        host::DocHandle,
        jobs::{CallContext, CancelToken, NoopProgress},
        schema::{
            CheckPinOnNetArgs, CheckShareNetArgs, CheckViewArgs, ContextArgs, ContextFormat,
            ContextResult, ContextViewSpec, FindingsViewArgs, FocusViewArgs, JobPhase, NetViewArgs,
            Operation, OutlineViewArgs, Output, PathViewArgs, Request, Response, SinceViewArgs,
            TextViewArgs,
        },
        service::{Form, in_form},
    };

    const RESISTOR: &str = "Resistor-IEEE-Standard";
    const CB11: usize = MAX_BUDGET_BYTES;

    fn grid_pt(x: i32, y: i32) -> Pt {
        Pt::new(x * omnia_doc::GRID_NM, y * omnia_doc::GRID_NM).expect("valid grid point")
    }

    fn call_json(
        svc: &mut AgentService<HeadlessHost>,
        s: crate::service::SessionId,
        v: Value,
    ) -> Response {
        let raw = serde_json::to_vec(&v).expect("request json");
        let req = Request::from_slice(&raw).expect("valid context request");
        svc.handle(s, &req)
    }

    fn ok_context(resp: &Response) -> ContextResult {
        match resp
            .outcome()
            .as_ref()
            .unwrap_or_else(|e| panic!("unexpected error: {e:?}"))
        {
            Output::Context(r) => r.clone(),
            other => panic!("expected Context output, got {other:?}"),
        }
    }

    fn lines_channel_text(res: &ContextResult) -> String {
        res.views
            .iter()
            .filter_map(|v| v.lines.as_deref())
            .flat_map(|ls| ls.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn setup_demo_circuit(
        svc: &mut AgentService<HeadlessHost>,
        s: crate::service::SessionId,
    ) -> DocId {
        let r = call_json(svc, s, json!({"op": "new", "params": {}}));
        let doc_id = r.doc_id().expect("doc_id");
        let apply = |svc: &mut AgentService<HeadlessHost>, rev: u64, ops: Value| {
            let r = call_json(
                svc,
                s,
                json!({
                    "op": "apply",
                    "params": {
                        "doc_id": doc_id,
                        "expected_revision": rev,
                        "operations": ops,
                    }
                }),
            );
            assert!(r.outcome().is_ok(), "apply failed: {r:?}");
        };
        apply(
            svc,
            0,
            json!([
                {"op": "place_part", "symbol": RESISTOR, "at": [0, 0], "orient": "identity", "designator": "R1", "value": "10k"},
                {"op": "place_part", "symbol": RESISTOR, "at": [12 * omnia_doc::GRID_NM, 0], "orient": "identity", "designator": "R2", "value": "4k7"},
                {"op": "place_part", "symbol": RESISTOR, "at": [24 * omnia_doc::GRID_NM, 0], "orient": "identity", "designator": "R3", "value": "1k"},
            ]),
        );
        let handle = svc.session_docs(s)[0].handle;
        let d = svc.host().doc(handle).unwrap();
        let p0_r = d.pins(PartId(0)).unwrap()[1];
        let p1_l = d.pins(PartId(1)).unwrap()[0];
        let p1_r = d.pins(PartId(1)).unwrap()[1];
        let p2_l = d.pins(PartId(2)).unwrap()[0];
        apply(
            svc,
            1,
            json!([
                {"op": "add_wires", "wires": [
                    [[p0_r.x, p0_r.y], [p1_l.x, p1_l.y]],
                    [[p1_r.x, p1_r.y], [p2_l.x, p2_l.y]],
                ]},
                {"op": "add_label", "at": [p0_r.x, p0_r.y], "text": "MID"},
                {"op": "add_label", "at": [p1_r.x, p1_r.y], "text": "OUT"},
            ]),
        );
        doc_id
    }

    #[test]
    fn c2_1_all_views_lines_and_json_round_trip_and_budgets() {
        let mut svc = AgentService::headless();
        let s = svc.open_session();
        let doc_id = setup_demo_circuit(&mut svc, s);

        let view_batches = vec![
            vec![],
            vec![
                ContextViewSpec::Outline(OutlineViewArgs { limit: Some(10) }),
                ContextViewSpec::Net(NetViewArgs { name: "MID".into() }),
                ContextViewSpec::Focus(FocusViewArgs {
                    at: "R2".into(),
                    depth: Some(1),
                }),
                ContextViewSpec::Since(SinceViewArgs { revision: 0 }),
                ContextViewSpec::Findings(FindingsViewArgs {
                    tier: Some(0),
                    handle: None,
                }),
                ContextViewSpec::Path(PathViewArgs {
                    from: "R1".into(),
                    to: "R3".into(),
                }),
                ContextViewSpec::Check(CheckViewArgs::PinOnNet(CheckPinOnNetArgs {
                    pin: "R1.2".into(),
                    net: "MID".into(),
                })),
                ContextViewSpec::Check(CheckViewArgs::ShareNet(CheckShareNetArgs {
                    a: "R1.2".into(),
                    b: "R2.1".into(),
                })),
            ],
        ];

        for views in &view_batches {
            for format in [None, Some(ContextFormat::Lines), Some(ContextFormat::Json)] {
                for budget in [
                    None,
                    Some(100u32),
                    Some(DEFAULT_BUDGET_BYTES as u32),
                    Some(MAX_BUDGET_BYTES as u32),
                ] {
                    let effective =
                        budget.map_or(DEFAULT_BUDGET_BYTES, |b| (b as usize).max(MIN_BUDGET_BYTES));
                    let req = Request::new(
                        Operation::Context(ContextArgs {
                            doc_id,
                            views: views.clone(),
                            budget,
                            format,
                        }),
                        None,
                    )
                    .unwrap();
                    let resp = svc.handle(s, &req);
                    let wire = resp.to_json();
                    assert!(
                        wire.len() <= effective && wire.len() <= CB11,
                        "CINV11: serialized envelope {} exceeded effective={effective} / CB11={CB11}",
                        wire.len()
                    );
                    let decoded = Response::from_slice(OpName::Context, wire.as_bytes()).unwrap();
                    assert_eq!(decoded, resp);
                    let res = ok_context(&resp);
                    if format != Some(ContextFormat::Json) {
                        let text = lines_channel_text(&res);
                        assert!(
                            text.len() <= effective && text.len() <= CB11,
                            "CINV11: text channel {} exceeded effective={effective}",
                            text.len()
                        );
                    }
                    let args_str = req.to_arguments();
                    let arg_req =
                        Request::from_arguments(OpName::Context, args_str.as_bytes()).unwrap();
                    let arg_resp = svc.handle(s, &arg_req);
                    assert_eq!(arg_resp.to_json(), wire);
                }
            }
        }

        let too_many_views = vec![json!({"outline": {}}); MAX_VIEWS_PER_REQUEST + 1];
        let err_views = Request::from_slice(
            &serde_json::to_vec(&json!({
                "op": "context",
                "params": {"doc_id": doc_id, "views": too_many_views}
            }))
            .unwrap(),
        )
        .unwrap_err();
        assert_eq!(
            err_views.kind,
            ErrorKind::LimitExceeded {
                limit: Limit::ContextViews,
                value: (MAX_VIEWS_PER_REQUEST + 1) as u64,
            }
        );

        let err_budget = Request::from_slice(
            &serde_json::to_vec(&json!({
                "op": "context",
                "params": {"doc_id": doc_id, "views": [], "budget": MAX_BUDGET_BYTES + 1}
            }))
            .unwrap(),
        )
        .unwrap_err();
        assert_eq!(
            err_budget.kind,
            ErrorKind::LimitExceeded {
                limit: Limit::ContextBudget,
                value: (MAX_BUDGET_BYTES + 1) as u64,
            }
        );
    }

    #[test]
    fn c2_1_host_updates_circuit_after_apply_undo_redo_job_and_external_edit() {
        let mut svc = AgentService::headless();
        let s = svc.open_session();
        let doc_id = setup_demo_circuit(&mut svc, s); // rev = 2

        let r_since0 = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"since": {"revision": 0}}], "format": "json"}}),
        );
        let res0 = ok_context(&r_since0);
        assert_eq!(res0.views[0].revision, 2);
        assert!(!matches!(
            res0.views[0].rows.as_ref().unwrap().first(),
            Some(ViewRowJson::Since(SinceRowJson::Truncated { .. }))
        ));

        let undo_r = call_json(
            &mut svc,
            s,
            json!({"op": "undo", "params": {"doc_id": doc_id, "expected_revision": 2}}),
        );
        assert!(undo_r.outcome().is_ok());
        let r_since2 = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"since": {"revision": 2}}]}}),
        );
        let text_undo = lines_channel_text(&ok_context(&r_since2));
        assert!(text_undo.contains("rev=3"));
        assert!(!text_undo.contains("truncated"));

        let redo_r = call_json(
            &mut svc,
            s,
            json!({"op": "redo", "params": {"doc_id": doc_id, "expected_revision": 3}}),
        );
        assert!(redo_r.outcome().is_ok());
        let r_since3 = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"since": {"revision": 3}}]}}),
        );
        let text_redo = lines_channel_text(&ok_context(&r_since3));
        assert!(text_redo.contains("rev=4"));
        assert!(!text_redo.contains("truncated"));

        let job_start = call_json(
            &mut svc,
            s,
            json!({
                "op": "apply_job",
                "params": {
                    "doc_id": doc_id,
                    "expected_revision": 4,
                    "operations": [{"op": "add_label", "at": [0, 0], "text": "JOB_LBL"}]
                }
            }),
        );
        assert!(matches!(job_start.outcome(), Ok(Output::JobStarted(_))));
        let cancel = CancelToken::new();
        let mut sink = NoopProgress;
        let mut cx = CallContext::new(&cancel, &mut sink);
        while let Some(st) = svc.poll_job(s, &mut cx) {
            if st.state == JobPhase::Succeeded {
                break;
            }
        }
        let r_since4 = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"since": {"revision": 4}}]}}),
        );
        let text_job = lines_channel_text(&ok_context(&r_since4));
        assert!(text_job.contains("rev=5"), "expected rev=5 in {text_job}");
        assert!(
            text_job.contains("JOB_LBL"),
            "expected JOB_LBL delta in {text_job}"
        );

        let handle = svc.session_docs(s)[0].handle;
        svc.host_mut()
            .apply(
                handle,
                Command::AddLabel(Label {
                    at: grid_pt(1, 1),
                    text: "HOST_EDIT".into(),
                }),
            )
            .unwrap()
            .unwrap();
        let r_after_host = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"outline": {}}]}}),
        );
        assert_eq!(ok_context(&r_after_host).views[0].revision, 6);
    }

    #[test]
    fn c2_1_lazy_bind_doc_initializes_circuit_on_context() {
        struct DelayedReadHost {
            inner: HeadlessHost,
            allow_read: bool,
        }
        impl DocHost for DelayedReadHost {
            fn insert(&mut self, doc: Doc) -> Result<DocHandle, crate::AgentError> {
                self.inner.insert(doc)
            }
            fn remove(&mut self, handle: DocHandle) -> Result<(), crate::AgentError> {
                self.inner.remove(handle)
            }
            fn doc(&self, handle: DocHandle) -> Result<&Doc, crate::AgentError> {
                if !self.allow_read {
                    return Err(crate::AgentError::new(ErrorKind::DocumentNotFound));
                }
                self.inner.doc(handle)
            }
            fn apply(
                &mut self,
                handle: DocHandle,
                cmd: Command,
            ) -> Result<Result<omnia_doc::Change, omnia_doc::CommandError>, crate::AgentError>
            {
                self.inner.apply(handle, cmd)
            }
            fn undo(
                &mut self,
                handle: DocHandle,
            ) -> Result<Option<omnia_doc::Change>, crate::AgentError> {
                self.inner.undo(handle)
            }
            fn redo(
                &mut self,
                handle: DocHandle,
            ) -> Result<Option<omnia_doc::Change>, crate::AgentError> {
                self.inner.redo(handle)
            }
            fn gesture_active(&self, handle: DocHandle) -> bool {
                self.inner.gesture_active(handle)
            }
        }

        let mut host = DelayedReadHost {
            inner: HeadlessHost::new(),
            allow_read: true,
        };
        let mut doc = Doc::new();
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: SymbolId(0),
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: "R1".into(),
                value: "1k".into(),
            },
            local_pins: Vec::new(),
            local_bounds: Rect::from_points(Pt::ZERO, Pt::ZERO).unwrap(),
            def: PlaceDef::Unmodelled,
            params: Params::new(),
        })
        .unwrap();
        let handle = host.insert(doc).unwrap();
        host.allow_read = false;

        let mut svc = AgentService::new(host, Policy::default());
        let s = svc.open_session();
        let doc_id = svc
            .bind_doc(s, handle, None, 1)
            .expect("lazy bind_doc succeeds");

        svc.host_mut().allow_read = true;
        let req = Request::new(
            Operation::Context(ContextArgs {
                doc_id,
                views: vec![ContextViewSpec::Outline(OutlineViewArgs::default())],
                budget: None,
                format: None,
            }),
            None,
        )
        .unwrap();
        let resp = svc.handle(s, &req);
        let text = lines_channel_text(&ok_context(&resp));
        assert!(text.contains("P R1"));
    }

    #[test]
    fn c2_1_cinv5_direct_stale_revision_and_lineage_mismatch_refused() {
        let symbols = SymbolLibrary::builtin();
        let mut doc_a = Doc::new();
        doc_a
            .apply(Command::AddLabel(Label {
                at: Pt::ZERO,
                text: "A".into(),
            }))
            .unwrap();
        let mut state_a = CircuitState::new(&doc_a, &symbols);

        let args = ContextArgs {
            doc_id: DocId(1),
            views: vec![ContextViewSpec::Outline(OutlineViewArgs::default())],
            budget: None,
            format: None,
        };

        doc_a
            .apply(Command::AddLabel(Label {
                at: grid_pt(1, 0),
                text: "B".into(),
            }))
            .unwrap();
        let err_rev = run(DocId(1), &args, &doc_a, &symbols, &mut state_a).unwrap_err();
        assert_eq!(
            err_rev.kind,
            ErrorKind::StaleRevision {
                expected: 1,
                actual: 2,
            }
        );

        let mut doc_b = Doc::new();
        doc_b
            .apply(Command::AddLabel(Label {
                at: Pt::ZERO,
                text: "A".into(),
            }))
            .unwrap();
        let err_lin = run(DocId(1), &args, &doc_b, &symbols, &mut state_a).unwrap_err();
        assert_eq!(err_lin.code(), ErrorCode::StaleRevision);
        assert!(
            err_lin.message.contains("lineage"),
            "got: {}",
            err_lin.message
        );
    }

    #[test]
    fn c2_1_ainv5_context_determinism_key_order_and_insertion_order() {
        fn build_in_order(
            reverse: bool,
        ) -> (AgentService<HeadlessHost>, crate::service::SessionId, DocId) {
            let mut svc = AgentService::headless();
            let s = svc.open_session();
            let doc_id = call_json(&mut svc, s, json!({"op": "new", "params": {}}))
                .doc_id()
                .unwrap();
            let mut ops = vec![
                json!({"op": "place_part", "symbol": RESISTOR, "at": [0, 0], "orient": "identity", "designator": "R10", "value": "10k"}),
                json!({"op": "place_part", "symbol": RESISTOR, "at": [12 * omnia_doc::GRID_NM, 0], "orient": "identity", "designator": "R2", "value": "2k"}),
                json!({"op": "add_label", "at": [0, 0], "text": "NET_B"}),
                json!({"op": "add_label", "at": [12 * omnia_doc::GRID_NM, 0], "text": "NET_A"}),
            ];
            if reverse {
                ops.reverse();
            }
            let r = call_json(
                &mut svc,
                s,
                json!({"op": "apply", "params": {"doc_id": doc_id, "expected_revision": 0, "operations": ops}}),
            );
            assert!(r.outcome().is_ok());
            (svc, s, doc_id)
        }

        let (mut svc_a, s_a, doc_a) = build_in_order(false);
        let (mut svc_b, s_b, doc_b) = build_in_order(true);

        let canonical_json = json!({
            "op": "context",
            "params": {
                "doc_id": doc_a,
                "views": [
                    {"outline": {}},
                    {"net": {"name": "NET_A"}}
                ],
                "budget": 12288,
                "format": "lines"
            }
        });
        let reversed_json = r#"{"params":{"format":"lines","budget":12288,"views":[{"outline":{}},{"net":{"name":"NET_A"}}],"doc_id":"d1"},"op":"context"}"#;

        let ra = svc_a.handle(
            s_a,
            &Request::from_slice(&serde_json::to_vec(&canonical_json).unwrap()).unwrap(),
        );
        let ra_rev = svc_a.handle(s_a, &Request::from_slice(reversed_json.as_bytes()).unwrap());
        assert_eq!(ra.to_json(), ra_rev.to_json());

        let rb = svc_b.handle(
            s_b,
            &Request::from_slice(
                &serde_json::to_vec(&json!({
                    "op": "context",
                    "params": {
                        "doc_id": doc_b,
                        "views": [
                            {"outline": {}},
                            {"net": {"name": "NET_A"}}
                        ],
                        "budget": 12288,
                        "format": "lines"
                    }
                }))
                .unwrap(),
            )
            .unwrap(),
        );
        assert_eq!(ra.to_json(), rb.to_json());

        // `findings` and `focus` keep identical ordering; only raw entity ids reflect insertion order.
        let r_find_a = call_json(
            &mut svc_a,
            s_a,
            json!({"op": "context", "params": {"doc_id": doc_a, "views": [{"findings": {}}, {"focus": {"at": "R2"}}]}}),
        );
        let r_find_b = call_json(
            &mut svc_b,
            s_b,
            json!({"op": "context", "params": {"doc_id": doc_b, "views": [{"findings": {}}, {"focus": {"at": "R2"}}]}}),
        );
        let swap_ids = |s: &str| {
            s.replace("part:0", "PART_TMP")
                .replace("part:1", "part:0")
                .replace("PART_TMP", "part:1")
                .replace("label:0", "LABEL_TMP")
                .replace("label:1", "label:0")
                .replace("LABEL_TMP", "label:1")
                .replace("pin:0.", "PIN_TMP")
                .replace("pin:1.", "pin:0.")
                .replace("PIN_TMP", "pin:1.")
        };
        assert_eq!(r_find_a.to_json(), swap_ids(&r_find_b.to_json()));
    }

    #[test]
    fn c2_1_ck12_ck13_errors_stale_cursor_unknown_revision_ambiguous_and_suggestions() {
        let mut svc = AgentService::headless();
        let s = svc.open_session();
        let doc_id = call_json(&mut svc, s, json!({"op": "new", "params": {}}))
            .doc_id()
            .unwrap();

        let mut ops = Vec::new();
        for i in 0..120 {
            let des = if i == 0 || i == 1 {
                "R3".to_owned()
            } else {
                format!("R_{i:03}")
            };
            ops.push(json!({
                "op": "place_part",
                "symbol": RESISTOR,
                "at": [(i % 20) * 12 * omnia_doc::GRID_NM, (i / 20) * 6 * omnia_doc::GRID_NM],
                "orient": "identity",
                "designator": des,
                "value": "10k"
            }));
        }
        ops.push(json!({"op": "add_label", "at": [0, 4 * omnia_doc::GRID_NM], "text": "R3"}));
        let applied = call_json(
            &mut svc,
            s,
            json!({"op": "apply", "params": {"doc_id": doc_id, "expected_revision": 0, "operations": ops}}),
        );
        assert!(applied.outcome().is_ok());

        let r_amb = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"focus": {"at": "R3"}}]}}),
        );
        let err_amb = r_amb.outcome().as_ref().unwrap_err();
        assert_eq!(
            err_amb.kind,
            ErrorKind::AmbiguousHandle {
                candidate_count: 3,
                candidates: vec!["net:\"R3\"".into(), "part:0".into(), "part:1".into()],
            }
        );
        assert!(!err_amb.retryable());
        let r_typed = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"focus": {"at": "part:0"}}]}}),
        );
        assert!(r_typed.outcome().is_ok());

        let r_unk = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"focus": {"at": "R_00"}}]}}),
        );
        let err_unk = r_unk.outcome().as_ref().unwrap_err();
        assert_eq!(err_unk.code(), ErrorCode::UnknownItem);
        match &err_unk.kind {
            ErrorKind::UnknownHandle { suggestions } => {
                assert!(!suggestions.is_empty());
                assert!(suggestions.len() <= 16);
                assert!(suggestions.iter().any(|h| h.starts_with("part:")));
            }
            other => panic!("expected UnknownHandle, got {other:?}"),
        }
        let unk_json = r_unk.to_json();
        assert_eq!(
            Response::from_slice(OpName::Context, unk_json.as_bytes()).unwrap(),
            r_unk
        );

        let r_rev = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"since": {"revision": 99}}]}}),
        );
        let err_rev = r_rev.outcome().as_ref().unwrap_err();
        assert_eq!(err_rev.code(), ErrorCode::UnknownRevision);
        assert_eq!(err_rev.kind, ErrorKind::UnknownRevision);

        let page1 = ok_context(&call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"outline": {}}], "budget": 4096}}),
        ));
        let cursor = page1.views[0]
            .elided
            .as_ref()
            .expect("paged outline")
            .next
            .clone();
        let edit2 = call_json(
            &mut svc,
            s,
            json!({"op": "apply", "params": {"doc_id": doc_id, "expected_revision": 1, "operations": [{"op": "add_label", "at": [0, 8 * omnia_doc::GRID_NM], "text": "L2"}]}}),
        );
        assert!(edit2.outcome().is_ok());
        let r_stale = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"cursor": cursor}]}}),
        );
        let err_stale = r_stale.outcome().as_ref().unwrap_err();
        assert_eq!(err_stale.code(), ErrorCode::StaleCursor);
        assert_eq!(err_stale.kind, ErrorKind::StaleCursor);

        let r_bad_cursor = call_json(
            &mut svc,
            s,
            json!({"op": "context", "params": {"doc_id": doc_id, "views": [{"outline": {}}, {"cursor": "bogus"}]}}),
        );
        assert_eq!(
            r_bad_cursor.outcome().as_ref().unwrap_err().kind,
            ErrorKind::SchemaViolation {
                path: "/params/views/1/cursor".into(),
            }
        );
        let r_bad_args_form = in_form(r_bad_cursor, Form::Arguments);
        assert_eq!(
            r_bad_args_form.outcome().as_ref().unwrap_err().kind,
            ErrorKind::SchemaViolation {
                path: "/views/1/cursor".into(),
            }
        );
    }

    #[test]
    fn c2_1_ctc_handle_02_thousands_and_long_keys_fit_both_channels() {
        let mut svc = AgentService::headless();
        let s = svc.open_session();
        let doc_id = call_json(&mut svc, s, json!({"op": "new", "params": {}}))
            .doc_id()
            .unwrap();

        let mut ops = Vec::new();
        for i in 0..2_500 {
            let gx = (i % 50) - 25;
            let gy = (i / 50) - 25;
            ops.push(json!({
                "op": "place_part",
                "symbol": RESISTOR,
                "at": [gx * 12 * omnia_doc::GRID_NM, gy * 6 * omnia_doc::GRID_NM],
                "orient": "identity",
                "designator": "R_DUP",
                "value": "1k"
            }));
        }
        let applied = call_json(
            &mut svc,
            s,
            json!({"op": "apply", "params": {"doc_id": doc_id, "expected_revision": 0, "operations": ops}}),
        );
        assert!(applied.outcome().is_ok());

        for budget in [MIN_BUDGET_BYTES as u32, DEFAULT_BUDGET_BYTES as u32] {
            let r = call_json(
                &mut svc,
                s,
                json!({
                    "op": "context",
                    "params": {
                        "doc_id": doc_id,
                        "views": [{"focus": {"at": "R_DUP"}}],
                        "budget": budget
                    }
                }),
            );
            let wire = r.to_json();
            assert!(
                wire.len() <= budget as usize,
                "CTC-handle-02: error JSON {} > {budget}",
                wire.len()
            );
            assert_eq!(
                Response::from_slice(OpName::Context, wire.as_bytes()).unwrap(),
                r
            );
            match r.outcome().as_ref().unwrap_err().kind.clone() {
                ErrorKind::AmbiguousHandle {
                    candidate_count,
                    candidates,
                } => {
                    assert_eq!(candidate_count, 2_500);
                    assert!(!candidates.is_empty());
                    assert!(candidates.len() < 2_500);
                    assert!(candidates.windows(2).all(|w| w[0] <= w[1]));
                    let next = format!("part:{}", candidates.len());
                    let mut extended = candidates;
                    extended.push(next);
                    let larger = AgentError::new(ErrorKind::AmbiguousHandle {
                        candidate_count: 2_500,
                        candidates: extended,
                    });
                    let over = Response::new(Some(doc_id), Some(1), Err(larger))
                        .unwrap()
                        .to_json()
                        .len();
                    assert!(over > budget as usize, "prefix should be maximal");
                }
                other => panic!("expected AmbiguousHandle, got {other:?}"),
            }
        }

        // Case where complete typed handles themselves exceed the 4,096-byte budget after JSON
        // escaping (`CINV13`, `CTC-handle-02`): `<1024` raw bytes with `\x01` expands >6x under
        // JSON escaping, so `net:"..."` is too large to fit even once in 4,096 bytes.
        let doc2_id = call_json(&mut svc, s, json!({"op": "new", "params": {}}))
            .doc_id()
            .unwrap();
        let huge_escaped: String = "\x01".repeat(750);
        assert!(huge_escaped.len() < 1_024);
        let ops2 = json!([
            {"op": "place_part", "symbol": RESISTOR, "at": [0, 0], "orient": "identity", "designator": huge_escaped, "value": "1k"},
            {"op": "add_label", "at": [0, 4 * omnia_doc::GRID_NM], "text": huge_escaped},
        ]);
        let applied2 = call_json(
            &mut svc,
            s,
            json!({"op": "apply", "params": {"doc_id": doc2_id, "expected_revision": 0, "operations": ops2}}),
        );
        assert!(applied2.outcome().is_ok());

        let r_empty_prefix = call_json(
            &mut svc,
            s,
            json!({
                "op": "context",
                "params": {
                    "doc_id": doc2_id,
                    "views": [{"focus": {"at": huge_escaped}}],
                    "budget": MIN_BUDGET_BYTES as u32
                }
            }),
        );
        let wire_empty = r_empty_prefix.to_json();
        assert!(wire_empty.len() <= MIN_BUDGET_BYTES);
        assert_eq!(
            r_empty_prefix.outcome().as_ref().unwrap_err().kind,
            ErrorKind::AmbiguousHandle {
                candidate_count: 2,
                candidates: Vec::new(),
            }
        );

        // Also verify `fit_handles_error` directly at `MIN_BUDGET_BYTES` for thousands of
        // oversized handles (both `AmbiguousHandle` and `UnknownHandle`).
        let oversized: Vec<String> = (0..5_000)
            .map(|i| format!("net:\"k{i:04}_{}\"", "\x01".repeat(700)))
            .collect();
        let bounded_amb = fit_handles_error(doc_id, 1, MIN_BUDGET_BYTES, &oversized, |fitted| {
            ErrorKind::AmbiguousHandle {
                candidate_count: 5_000,
                candidates: fitted,
            }
        });
        let bounded_amb_json = Response::new(Some(doc_id), Some(1), Err(bounded_amb.clone()))
            .unwrap()
            .to_json();
        assert!(bounded_amb_json.len() <= MIN_BUDGET_BYTES);
        assert_eq!(
            bounded_amb.kind,
            ErrorKind::AmbiguousHandle {
                candidate_count: 5_000,
                candidates: Vec::new(),
            }
        );

        let bounded_unk = fit_handles_error(doc_id, 1, MIN_BUDGET_BYTES, &oversized, |fitted| {
            ErrorKind::UnknownHandle {
                suggestions: fitted,
            }
        });
        let bounded_unk_json = Response::new(Some(doc_id), Some(1), Err(bounded_unk.clone()))
            .unwrap()
            .to_json();
        assert!(bounded_unk_json.len() <= MIN_BUDGET_BYTES);
        assert_eq!(
            bounded_unk.kind,
            ErrorKind::UnknownHandle {
                suggestions: Vec::new(),
            }
        );
    }

    #[test]
    fn c2_1_ctc_view_05_adversarial_escaped_text_paging_lines_and_json() {
        let mut svc = AgentService::headless();
        let s = svc.open_session();
        let doc_id = call_json(&mut svc, s, json!({"op": "new", "params": {}}))
            .doc_id()
            .unwrap();

        let short_escaped = "\x00\x01\"\\\n\r\t|.:→Ω🧪".repeat(25);
        assert!(short_escaped.len() < 1_024);
        let long_escaped = "Line\n\"quote\"\\slash\x07\x1f→Ω🧪 ".repeat(110);
        assert!(long_escaped.len() > 2_500);

        let ops = json!([
            {"op": "place_part", "symbol": RESISTOR, "at": [0, 0], "orient": "identity", "designator": "R_SHORT", "value": short_escaped},
            {"op": "place_part", "symbol": RESISTOR, "at": [12 * omnia_doc::GRID_NM, 0], "orient": "identity", "designator": "R_LONG", "value": long_escaped},
        ]);
        let applied = call_json(
            &mut svc,
            s,
            json!({"op": "apply", "params": {"doc_id": doc_id, "expected_revision": 0, "operations": ops}}),
        );
        assert!(applied.outcome().is_ok());

        let mut text_handle: Option<String> = None;
        for format in [ContextFormat::Lines, ContextFormat::Json] {
            let mut cur: Option<String> = None;
            let mut outline_pages = 0usize;
            let mut seen_parts = 0usize;
            loop {
                let view = match cur.take() {
                    None => ContextViewSpec::Outline(OutlineViewArgs::default()),
                    Some(c) => ContextViewSpec::Cursor(c),
                };
                let req = Request::new(
                    Operation::Context(ContextArgs {
                        doc_id,
                        views: vec![view],
                        budget: Some(MIN_BUDGET_BYTES as u32),
                        format: Some(format),
                    }),
                    None,
                )
                .unwrap();
                let resp = svc.handle(s, &req);
                let wire = resp.to_json();
                assert!(wire.len() <= MIN_BUDGET_BYTES);
                assert_eq!(
                    Response::from_slice(OpName::Context, wire.as_bytes()).unwrap(),
                    resp
                );

                let res = ok_context(&resp);
                let view_out = &res.views[0];
                if format == ContextFormat::Lines {
                    let lines = view_out.lines.as_ref().unwrap();
                    let text = lines.join("\n");
                    assert!(text.len() <= MIN_BUDGET_BYTES);
                    let parsed = parse_lines(&text).expect("valid lines/1 grammar");
                    assert!(!parsed.is_empty());
                    for pl in &parsed {
                        if let ParsedLine::Part {
                            designator: ParsedField::Text(des),
                            value: ParsedField::Truncated { handle, .. },
                            ..
                        } = pl
                            && des == "R_LONG"
                        {
                            text_handle = Some(handle.clone());
                        }
                    }
                } else {
                    for row in view_out.rows.as_ref().unwrap() {
                        if let ViewRowJson::Part(p) = row
                            && p.designator == "R_LONG"
                            && let Some(th) = p.text_handles.first()
                        {
                            text_handle = Some(th.handle.clone());
                        }
                    }
                }
                seen_parts += view_out.counts.shown.unwrap_or(0);
                outline_pages += 1;
                assert!(outline_pages <= 16, "cursor failed to make progress");
                if let Some(el) = &view_out.elided {
                    cur = Some(el.next.clone());
                } else {
                    break;
                }
            }
            assert!(seen_parts >= 2);

            let handle = text_handle
                .clone()
                .expect("truncated text handle discovered");
            let mut text_cur: Option<String> = None;
            let mut reassembled = String::new();
            let mut text_pages = 0usize;
            loop {
                let req = Request::new(
                    Operation::Context(ContextArgs {
                        doc_id,
                        views: vec![ContextViewSpec::Text(TextViewArgs {
                            of: handle.clone(),
                            cursor: text_cur.take(),
                        })],
                        budget: Some(MIN_BUDGET_BYTES as u32),
                        format: Some(format),
                    }),
                    None,
                )
                .unwrap();
                let resp = svc.handle(s, &req);
                let wire = resp.to_json();
                assert!(wire.len() <= MIN_BUDGET_BYTES);
                let res = ok_context(&resp);
                let view_out = &res.views[0];
                if format == ContextFormat::Lines {
                    let lines = view_out.lines.as_ref().unwrap();
                    let joined = lines.join("\n");
                    assert!(joined.len() <= MIN_BUDGET_BYTES);
                    let parsed = parse_lines(&joined).expect("valid text lines/1");
                    for line in parsed {
                        if let ParsedLine::Structure(tokens) = line
                            && tokens.first().map(String::as_str) == Some("text")
                            && let Some(raw_slice) = tokens.last()
                        {
                            let a_line = format!("A {raw_slice}");
                            if let [ParsedLine::Alias(ParsedField::Text(slice))] =
                                parse_lines(&a_line).expect("ck9 slice").as_slice()
                            {
                                reassembled.push_str(slice);
                            } else {
                                panic!("unexpected CK9 slice: {raw_slice}");
                            }
                        }
                    }
                } else {
                    for row in view_out.rows.as_ref().unwrap() {
                        if let ViewRowJson::Text(ts) = row {
                            assert_eq!(ts.offset, reassembled.len());
                            reassembled.push_str(&ts.text);
                        }
                    }
                }
                text_pages += 1;
                assert!(text_pages <= 32, "text cursor failed to terminate");
                if let Some(el) = &view_out.elided {
                    text_cur = Some(el.next.clone());
                } else {
                    break;
                }
            }
            assert_eq!(reassembled, long_escaped);
        }
    }

    #[test]
    fn c2_1_cinv11_multi_view_elision_and_wide_doc_id_envelope() {
        let mut svc = AgentService::headless();
        let s = svc.open_session();
        let doc_id = setup_demo_circuit(&mut svc, s);

        let eight_views = vec![
            ContextViewSpec::Outline(OutlineViewArgs::default()),
            ContextViewSpec::Net(NetViewArgs { name: "MID".into() }),
            ContextViewSpec::Focus(FocusViewArgs {
                at: "R1".into(),
                depth: Some(1),
            }),
            ContextViewSpec::Since(SinceViewArgs { revision: 0 }),
            ContextViewSpec::Findings(FindingsViewArgs::default()),
            ContextViewSpec::Path(PathViewArgs {
                from: "R1".into(),
                to: "R3".into(),
            }),
            ContextViewSpec::Check(CheckViewArgs::PinOnNet(CheckPinOnNetArgs {
                pin: "R1.2".into(),
                net: "MID".into(),
            })),
            ContextViewSpec::Check(CheckViewArgs::ShareNet(CheckShareNetArgs {
                a: "R1.2".into(),
                b: "R3.1".into(),
            })),
        ];
        let resp = svc.handle(
            s,
            &Request::new(
                Operation::Context(ContextArgs {
                    doc_id,
                    views: eight_views,
                    budget: Some(MIN_BUDGET_BYTES as u32),
                    format: Some(ContextFormat::Lines),
                }),
                None,
            )
            .unwrap(),
        );
        let wire = resp.to_json();
        assert!(wire.len() <= MIN_BUDGET_BYTES);
        let res = ok_context(&resp);
        assert_eq!(res.views.len(), 8);
        assert!(lines_channel_text(&res).len() <= MIN_BUDGET_BYTES);

        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        for i in 0..80 {
            doc.apply(Command::PlacePart {
                part: Part {
                    symbol: SymbolId(0),
                    at: grid_pt((i % 20) * 12, (i / 20) * 6),
                    orient: Orient::IDENTITY,
                    designator: format!("R{i}").into(),
                    value: "10k".into(),
                },
                local_pins: Vec::new(),
                local_bounds: Rect::from_points(Pt::ZERO, Pt::ZERO).unwrap(),
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap();
        }
        let mut state = CircuitState::new(&doc, &symbols);
        let wide_doc_id = DocId(u64::MAX);
        let out = run(
            wide_doc_id,
            &ContextArgs {
                doc_id: wide_doc_id,
                views: vec![ContextViewSpec::Outline(OutlineViewArgs::default())],
                budget: Some(4500),
                format: Some(ContextFormat::Json),
            },
            &doc,
            &symbols,
            &mut state,
        )
        .unwrap();
        let wide_len = Response::new(
            Some(wide_doc_id),
            Some(doc.revision()),
            Ok(Output::Context(out)),
        )
        .unwrap()
        .to_json()
        .len();
        assert!(wide_len <= 4500, "wide DocId envelope {} > 4500", wide_len);
    }
}
