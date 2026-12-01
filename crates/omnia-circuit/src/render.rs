//! `lines/1` (`CK9`) and JSON (`CD7`, `CD10`) view rendering, `CK10`/`CK15` byte-budget
//! allocation, record splitting, elision cursors, and strict `CK9` parser (`CINV7`, `CINV9`).

use std::{borrow::Cow, fmt::Write as _};

use omnia_symbols::SymbolLibrary;
use serde::{Deserialize, Serialize};

use crate::{
    graph::{Circuit, NetRow, PartRow, PinRow},
    journal::{Journal, JournalEvent, SinceScratch, SinceView},
    keys::{CircuitKey, push_ck9_field},
};

use super::view::{
    Entity, Format, INLINE_MEMBER_LIMIT, MAX_BUDGET_BYTES, MAX_VIEWS_PER_REQUEST, MIN_BUDGET_BYTES,
    MIN_VIEW_SHARE_BYTES, RenderBudget, Rendered, STRING_TRUNCATE_THRESHOLD, ViewContext,
    ViewError, ViewRequest, ViewSpec,
    check::{CheckNetEvidenceJson, CheckRowJson, ResolvedCheck, eval_share_net, resolve_check},
    cursor::{CursorEntity, CursorPayload, CursorTarget, TextTarget},
    findings::{
        FindingItem, FindingRowJson, collect_filtered_findings, evidence_tier_str,
        make_findings_cursor, resolve_finding_filter,
    },
    focus::{
        FocusRowJson, FocusStep, collect_focus_steps, resolve_focus_root, validate_focus_depth,
    },
    handle::{json_encoded_string_len, parse_ck9_field_prefix, parse_ck9_quoted_prefix},
    net::{
        NetMemberJson, NetRowJson, build_member_json, format_member_pin_token, net_kind_str,
        resolve_net_handle,
    },
    outline::{
        PartRowJson, PinNetJson, TextTruncationJson, format_net_key_bounded,
        format_net_name_budgeted, format_part_outline_line, ordered_part_rows, part_symbol_name,
    },
    path::{GraphNode, PathStepJson, resolve_path_endpoint, shortest_non_hub_path},
    since::{SinceRowJson, event_to_json, format_since_event_line, query_since_with},
    summary::{SummaryData, SummaryRowJson, collect_summary},
    text::{
        fit_document_string, parse_and_resolve_text, resolve_text_target, slice_text_page,
        write_ck9_possibly_truncated,
    },
};

const OUTER_ENVELOPE_RESERVE: usize = 96;
const VIEW_WRAPPER_RESERVE: usize = 88;
const PER_VIEW_ELISION_RESERVE: usize = 240;

/// Structured counts object per rendered view (section 9.3, `CD10`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ViewCountsJson {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nets: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hubs: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rails: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hops: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier0: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier1: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier2: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier3: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<usize>,
}

/// Elision metadata `{count, next}` on a budgeted view page (`CD8`, `CK15`, section 9.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElidedInfo {
    pub count: usize,
    pub next: String,
}

/// JSON row inside a rendered JSON view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ViewRowJson {
    Focus(FocusRowJson),
    Path(PathStepJson),
    Part(PartRowJson),
    Net(NetRowJson),
    Since(SinceRowJson),
    Finding(FindingRowJson),
    Check(CheckRowJson),
    Summary(SummaryRowJson),
    Text(TextSliceRowJson),
}

/// JSON row for the `text` view (`CK15`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSliceRowJson {
    pub kind: Cow<'static, str>,
    pub handle: String,
    pub offset: usize,
    pub total_bytes: usize,
    pub text: String,
}

/// Single rendered view (`CD10`, section 9.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedView {
    pub view: String,
    pub revision: u64,
    pub counts: ViewCountsJson,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elided: Option<ElidedInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<ViewRowJson>>,
}

/// Full structured rendered document (`CD10`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedDocument {
    pub views: Vec<RenderedView>,
}

/// Resolved effective request budget (`CK10`, `CK15`).
pub(crate) fn resolve_effective_budget(budget: RenderBudget) -> Result<usize, ViewError> {
    match budget {
        RenderBudget::Unlimited => Ok(usize::MAX),
        RenderBudget::Bytes(b) => {
            if b > MAX_BUDGET_BYTES {
                return Err(ViewError::BudgetExceeded {
                    requested: b,
                    max: MAX_BUDGET_BYTES,
                });
            }
            Ok(b.max(MIN_BUDGET_BYTES))
        }
    }
}

/// Validated, pre-resolved view job ready for budget allocation and rendering.
enum PreparedView {
    Summary {
        item_pos: usize,
    },
    Outline {
        limit: Option<usize>,
        part_pos: usize,
        pin_pos: usize,
    },
    Net {
        net_row: NetRow,
        member_pos: usize,
        include_header: bool,
    },
    Focus {
        root: Entity,
        depth: u8,
        step_pos: usize,
        sub_pos: usize,
    },
    Since {
        from_rev: u64,
        event_pos: usize,
        sub_pos: usize,
    },
    Findings {
        tier: Option<u8>,
        handle: Option<Entity>,
        finding_pos: usize,
    },
    Path {
        from: Entity,
        to: Entity,
        step_pos: usize,
    },
    Check {
        resolved: ResolvedCheck,
        step_pos: usize,
    },
    Text {
        target: TextTarget,
        offset: usize,
    },
}

impl PreparedView {
    fn name(&self) -> &'static str {
        match self {
            Self::Summary { .. } => "summary",
            Self::Outline { .. } => "outline",
            Self::Net { .. } => "net",
            Self::Focus { .. } => "focus",
            Self::Since { .. } => "since",
            Self::Findings { .. } => "findings",
            Self::Path { .. } => "path",
            Self::Check { .. } => "check",
            Self::Text { .. } => "text",
        }
    }

    fn initial_cursor(&self, circuit: &Circuit) -> String {
        let target = match self {
            Self::Summary { item_pos } => CursorTarget::Summary {
                item_pos: *item_pos as u32,
            },
            Self::Outline {
                limit,
                part_pos,
                pin_pos,
            } => CursorTarget::Outline {
                limit: limit.map(|l| l.min(u32::MAX as usize) as u32),
                part_pos: *part_pos as u32,
                pin_pos: *pin_pos as u32,
            },
            Self::Net {
                net_row,
                member_pos,
                include_header,
            } => CursorTarget::Net {
                net_row: *net_row,
                member_pos: *member_pos as u32,
                include_header: *include_header,
            },
            Self::Focus {
                root,
                depth,
                step_pos,
                sub_pos,
            } => CursorTarget::Focus {
                root: CursorEntity::from_entity(circuit, *root),
                depth: *depth,
                step_pos: *step_pos as u32,
                sub_pos: *sub_pos as u32,
            },
            Self::Since {
                from_rev,
                event_pos,
                sub_pos,
            } => CursorTarget::Since {
                from_rev: *from_rev,
                event_pos: *event_pos as u32,
                sub_pos: *sub_pos as u32,
            },
            Self::Findings {
                tier,
                handle,
                finding_pos,
            } => CursorTarget::Findings {
                tier: *tier,
                handle: handle.map(|e| CursorEntity::from_entity(circuit, e)),
                finding_pos: *finding_pos as u32,
            },
            Self::Path { from, to, step_pos } => CursorTarget::Path {
                from: CursorEntity::from_entity(circuit, *from),
                to: CursorEntity::from_entity(circuit, *to),
                step_pos: *step_pos as u32,
            },
            Self::Check { resolved, step_pos } => match resolved {
                ResolvedCheck::PinOnNet {
                    pin, target_net, ..
                } => CursorTarget::CheckPinOnNet {
                    part: circuit.pin_part_id(*pin),
                    pin: circuit.pin_index(*pin),
                    net_row: *target_net,
                    step_pos: *step_pos as u32,
                },
                ResolvedCheck::ShareNet { a, b, .. } => CursorTarget::CheckShareNet {
                    a: CursorEntity::from_entity(circuit, *a),
                    b: CursorEntity::from_entity(circuit, *b),
                    step_pos: *step_pos as u32,
                },
            },
            Self::Text { target, offset } => CursorTarget::Text {
                target: *target,
                byte_offset: *offset as u32,
            },
        };
        CursorPayload::new(circuit, target).encode()
    }
}

fn prepare_view(ctx: &ViewContext<'_>, spec: &ViewSpec) -> Result<PreparedView, ViewError> {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    match spec {
        ViewSpec::Outline { limit } => Ok(PreparedView::Outline {
            limit: *limit,
            part_pos: 0,
            pin_pos: 0,
        }),
        ViewSpec::Net { name } => {
            let net_row = resolve_net_handle(circuit, name)?;
            Ok(PreparedView::Net {
                net_row,
                member_pos: 0,
                include_header: true,
            })
        }
        ViewSpec::Focus { at, depth } => {
            let d = validate_focus_depth(*depth)?;
            let root = resolve_focus_root(circuit, at)?;
            Ok(PreparedView::Focus {
                root,
                depth: d,
                step_pos: 0,
                sub_pos: 0,
            })
        }
        ViewSpec::Since { revision } => {
            if *revision > circuit.revision() {
                return Err(ViewError::UnknownRevision {
                    requested: *revision,
                    current: circuit.revision(),
                });
            }
            Ok(PreparedView::Since {
                from_rev: *revision,
                event_pos: 0,
                sub_pos: 0,
            })
        }
        ViewSpec::Findings { tier, handle } => {
            let ent = resolve_finding_filter(circuit, doc, handle.as_deref())?;
            Ok(PreparedView::Findings {
                tier: *tier,
                handle: ent,
                finding_pos: 0,
            })
        }
        ViewSpec::Path { from, to } => {
            let from_e = resolve_path_endpoint(circuit, from)?;
            let to_e = resolve_path_endpoint(circuit, to)?;
            Ok(PreparedView::Path {
                from: from_e,
                to: to_e,
                step_pos: 0,
            })
        }
        ViewSpec::Check(query) => {
            let resolved = resolve_check(circuit, query)?;
            Ok(PreparedView::Check {
                resolved,
                step_pos: 0,
            })
        }
        ViewSpec::Text { of, cursor } => {
            let (target, _) = parse_and_resolve_text(circuit, doc, of)?;
            let offset = if let Some(tok) = cursor {
                let decoded = CursorPayload::decode_checked(circuit, tok)?;
                match decoded.target {
                    CursorTarget::Text {
                        target: ct,
                        byte_offset,
                    } if ct == target => byte_offset as usize,
                    _ => {
                        return Err(ViewError::InvalidCursor {
                            reason: "text cursor does not match requested handle",
                        });
                    }
                }
            } else {
                0
            };
            Ok(PreparedView::Text { target, offset })
        }
        ViewSpec::Cursor { cursor } => {
            let decoded = CursorPayload::decode_checked(circuit, cursor)?;
            prepared_from_cursor(circuit, decoded.target)
        }
    }
}

fn prepared_from_cursor(
    circuit: &Circuit,
    target: CursorTarget,
) -> Result<PreparedView, ViewError> {
    match target {
        CursorTarget::Outline {
            limit,
            part_pos,
            pin_pos,
        } => Ok(PreparedView::Outline {
            limit: limit.map(|l| l as usize),
            part_pos: part_pos as usize,
            pin_pos: pin_pos as usize,
        }),
        CursorTarget::Net {
            net_row,
            member_pos,
            include_header,
        } => {
            if net_row.index() >= circuit.net_count() {
                return Err(ViewError::InvalidCursor {
                    reason: "net row out of range",
                });
            }
            Ok(PreparedView::Net {
                net_row,
                member_pos: member_pos as usize,
                include_header,
            })
        }
        CursorTarget::Focus {
            root,
            depth,
            step_pos,
            sub_pos,
        } => {
            let entity = root.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                reason: "focus entity missing",
            })?;
            Ok(PreparedView::Focus {
                root: entity,
                depth,
                step_pos: step_pos as usize,
                sub_pos: sub_pos as usize,
            })
        }
        CursorTarget::Since {
            from_rev,
            event_pos,
            sub_pos,
        } => Ok(PreparedView::Since {
            from_rev,
            event_pos: event_pos as usize,
            sub_pos: sub_pos as usize,
        }),
        CursorTarget::Findings {
            tier,
            handle,
            finding_pos,
        } => {
            let ent = match handle {
                Some(ce) => Some(ce.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                    reason: "findings handle entity missing",
                })?),
                None => None,
            };
            Ok(PreparedView::Findings {
                tier,
                handle: ent,
                finding_pos: finding_pos as usize,
            })
        }
        CursorTarget::Path { from, to, step_pos } => {
            let fe = from.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                reason: "path from entity missing",
            })?;
            let te = to.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                reason: "path to entity missing",
            })?;
            Ok(PreparedView::Path {
                from: fe,
                to: te,
                step_pos: step_pos as usize,
            })
        }
        CursorTarget::CheckPinOnNet {
            part,
            pin,
            net_row,
            step_pos,
        } => {
            let pin_row = circuit.pin_row(part, pin).ok_or(ViewError::InvalidCursor {
                reason: "check pin missing",
            })?;
            if net_row.index() >= circuit.net_count() {
                return Err(ViewError::InvalidCursor {
                    reason: "check net row out of range",
                });
            }
            let pin_net = circuit.pin_net_row(pin_row);
            Ok(PreparedView::Check {
                resolved: ResolvedCheck::PinOnNet {
                    pin: pin_row,
                    pin_net,
                    target_net: net_row,
                    matched: pin_net == net_row,
                },
                step_pos: step_pos as usize,
            })
        }
        CursorTarget::CheckShareNet { a, b, step_pos } => {
            let ea = a.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                reason: "check entity missing",
            })?;
            let eb = b.to_entity(circuit).ok_or(ViewError::InvalidCursor {
                reason: "check entity missing",
            })?;
            Ok(PreparedView::Check {
                resolved: eval_share_net(circuit, ea, eb),
                step_pos: step_pos as usize,
            })
        }
        CursorTarget::Summary { item_pos } => Ok(PreparedView::Summary {
            item_pos: item_pos as usize,
        }),
        CursorTarget::Text {
            target,
            byte_offset,
        } => Ok(PreparedView::Text {
            target,
            offset: byte_offset as usize,
        }),
    }
}

pub(crate) fn render_views_inner(
    ctx: &mut ViewContext<'_>,
    req: &ViewRequest,
    out: &mut Vec<u8>,
) -> Result<Rendered, ViewError> {
    let doc_doc = render_views_structured_inner(ctx, req)?;
    out.clear();
    let mut any_elided = false;
    for v in &doc_doc.views {
        if v.elided.is_some() {
            any_elided = true;
        }
    }

    match req.format {
        Format::Lines => {
            let mut first = true;
            for v in &doc_doc.views {
                if let Some(lines) = &v.lines {
                    for line in lines {
                        if !first {
                            out.push(b'\n');
                        }
                        first = false;
                        out.extend_from_slice(line.as_bytes());
                    }
                }
            }
            let json_bytes = serde_json::to_vec(&doc_doc).map_or(0, |b| b.len());
            Ok(Rendered {
                views: doc_doc.views.len() as u8,
                elided: any_elided,
                bytes: out.len(),
                json_channel_bytes: json_bytes,
            })
        }
        Format::Json => {
            serde_json::to_writer(&mut *out, &doc_doc).expect("JSON serialization cannot fail");
            Ok(Rendered {
                views: doc_doc.views.len() as u8,
                elided: any_elided,
                bytes: out.len(),
                json_channel_bytes: out.len(),
            })
        }
    }
}

pub(crate) fn render_views_structured_inner(
    ctx: &mut ViewContext<'_>,
    req: &ViewRequest,
) -> Result<RenderedDocument, ViewError> {
    ctx.check_fresh()?;

    if req.views.len() > MAX_VIEWS_PER_REQUEST {
        return Err(ViewError::TooManyViews {
            count: req.views.len(),
            max: MAX_VIEWS_PER_REQUEST,
        });
    }

    let total_budget = resolve_effective_budget(req.budget)?;

    let prepared: Vec<PreparedView> = if req.views.is_empty() {
        vec![PreparedView::Summary { item_pos: 0 }]
    } else {
        let mut list = Vec::with_capacity(req.views.len());
        for spec in &req.views {
            list.push(prepare_view(ctx, spec)?);
        }
        list
    };

    if let Some(cache) = ctx.outline_cache.as_deref_mut()
        && prepared
            .iter()
            .any(|p| matches!(p, PreparedView::Outline { .. }))
    {
        cache.sync(ctx.circuit, ctx.doc, ctx.symbols);
    }

    let n = prepared.len();
    let is_unlimited = total_budget == usize::MAX;
    let mut remaining_pool = if is_unlimited {
        usize::MAX
    } else {
        total_budget
            .saturating_sub(OUTER_ENVELOPE_RESERVE)
            .saturating_sub(n * PER_VIEW_ELISION_RESERVE)
    };

    let mut rendered_views = Vec::with_capacity(n);
    let mut row_scratch = Vec::with_capacity(512);

    for (idx, pv) in prepared.iter().enumerate() {
        let remaining_views = n - idx;
        let view_budget = if is_unlimited {
            usize::MAX
        } else {
            PER_VIEW_ELISION_RESERVE + (remaining_pool / remaining_views)
        };

        let view = if !is_unlimited && view_budget < MIN_VIEW_SHARE_BYTES {
            render_elided_stub(ctx.circuit, pv, req.format)
        } else {
            render_single_view(ctx, pv, view_budget, req.format, &mut row_scratch)?
        };

        if !is_unlimited {
            let actual_cost = view_channel_cost(&view, req.format);
            // Total remaining across all views including the current view's reserved stub.
            let total_left_before = remaining_pool + remaining_views * PER_VIEW_ELISION_RESERVE;
            let total_left_after = total_left_before.saturating_sub(actual_cost);
            let future_reserves = (remaining_views - 1) * PER_VIEW_ELISION_RESERVE;
            remaining_pool = total_left_after.saturating_sub(future_reserves);
        }

        rendered_views.push(view);
    }

    Ok(RenderedDocument {
        views: rendered_views,
    })
}

pub(crate) fn render_since_standalone_inner(
    circuit: &Circuit,
    journal: &Journal,
    revision: u64,
    budget: RenderBudget,
    format: Format,
    cursor: Option<&str>,
    out: &mut Vec<u8>,
) -> Result<Rendered, ViewError> {
    let total_budget = resolve_effective_budget(budget)?;
    let (from_rev, event_pos, sub_pos) = if let Some(tok) = cursor {
        let decoded = CursorPayload::decode_checked(circuit, tok)?;
        match decoded.target {
            CursorTarget::Since {
                from_rev,
                event_pos,
                sub_pos,
            } => (from_rev, event_pos as usize, sub_pos as usize),
            _ => {
                return Err(ViewError::InvalidCursor {
                    reason: "expected since cursor",
                });
            }
        }
    } else {
        (revision, 0, 0)
    };

    let view_budget = if total_budget == usize::MAX {
        usize::MAX
    } else {
        total_budget.saturating_sub(OUTER_ENVELOPE_RESERVE)
    };
    let mut row_scratch = Vec::with_capacity(512);
    let view = render_since_view(
        circuit,
        journal,
        &[],
        from_rev,
        event_pos,
        sub_pos,
        view_budget,
        format,
        &mut row_scratch,
    )?;

    let doc_doc = RenderedDocument { views: vec![view] };
    out.clear();
    let any_elided = doc_doc.views.iter().any(|v| v.elided.is_some());

    match format {
        Format::Lines => {
            if let Some(lines) = &doc_doc.views[0].lines {
                for (i, line) in lines.iter().enumerate() {
                    if i > 0 {
                        out.push(b'\n');
                    }
                    out.extend_from_slice(line.as_bytes());
                }
            }
            let json_bytes = serde_json::to_vec(&doc_doc).map_or(0, |b| b.len());
            Ok(Rendered {
                views: 1,
                elided: any_elided,
                bytes: out.len(),
                json_channel_bytes: json_bytes,
            })
        }
        Format::Json => {
            serde_json::to_writer(&mut *out, &doc_doc).expect("JSON serialization cannot fail");
            Ok(Rendered {
                views: 1,
                elided: any_elided,
                bytes: out.len(),
                json_channel_bytes: out.len(),
            })
        }
    }
}

fn view_channel_cost(view: &RenderedView, format: Format) -> usize {
    match format {
        Format::Lines => {
            let text_len = view.lines.as_ref().map_or(0, |lines| {
                lines.iter().map(String::len).sum::<usize>() + lines.len().saturating_sub(1)
            });
            let json_len = serde_json::to_vec(view).map_or(0, |b| b.len());
            text_len.max(json_len)
        }
        Format::Json => serde_json::to_vec(view).map_or(0, |b| b.len()),
    }
}

fn render_elided_stub(circuit: &Circuit, pv: &PreparedView, format: Format) -> RenderedView {
    let cursor = pv.initial_cursor(circuit);
    let rev = circuit.revision();
    let name = pv.name();
    let legend = format!("# lines/1 {name}: . elided ; tokens after the tag are data");
    let header = format!("= {name} rev={rev} elided=1");
    let elision_line = format!(". 1 view elided; next {name} cursor={cursor}");

    match format {
        Format::Lines => RenderedView {
            view: name.to_owned(),
            revision: rev,
            counts: ViewCountsJson {
                shown: Some(0),
                ..ViewCountsJson::default()
            },
            elided: Some(ElidedInfo {
                count: 1,
                next: cursor,
            }),
            lines: Some(vec![legend, header, elision_line]),
            rows: None,
        },
        Format::Json => RenderedView {
            view: name.to_owned(),
            revision: rev,
            counts: ViewCountsJson {
                shown: Some(0),
                ..ViewCountsJson::default()
            },
            elided: Some(ElidedInfo {
                count: 1,
                next: cursor,
            }),
            lines: None,
            rows: Some(Vec::new()),
        },
    }
}

fn render_single_view(
    ctx: &ViewContext<'_>,
    pv: &PreparedView,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> Result<RenderedView, ViewError> {
    match pv {
        PreparedView::Summary { item_pos } => Ok(render_summary_view(
            ctx.circuit,
            ctx.findings,
            *item_pos,
            view_budget,
            format,
            row_scratch,
        )),
        PreparedView::Outline {
            limit,
            part_pos,
            pin_pos,
        } => Ok(render_outline_view(
            ctx,
            *limit,
            *part_pos,
            *pin_pos,
            view_budget,
            format,
            row_scratch,
        )),
        PreparedView::Net {
            net_row,
            member_pos,
            include_header,
        } => Ok(render_net_view(
            ctx.circuit,
            *net_row,
            *member_pos,
            *include_header,
            view_budget,
            format,
            row_scratch,
        )),
        PreparedView::Focus {
            root,
            depth,
            step_pos,
            sub_pos,
        } => Ok(render_focus_view(
            ctx,
            *root,
            *depth,
            *step_pos,
            *sub_pos,
            view_budget,
            format,
            row_scratch,
        )),
        PreparedView::Since {
            from_rev,
            event_pos,
            sub_pos,
        } => {
            let journal = ctx.journal.ok_or(ViewError::UnknownRevision {
                requested: *from_rev,
                current: ctx.circuit.revision(),
            })?;
            render_since_view(
                ctx.circuit,
                journal,
                ctx.findings,
                *from_rev,
                *event_pos,
                *sub_pos,
                view_budget,
                format,
                row_scratch,
            )
        }
        PreparedView::Findings {
            tier,
            handle,
            finding_pos,
        } => Ok(render_findings_view(
            ctx.circuit,
            ctx.findings,
            *tier,
            *handle,
            *finding_pos,
            view_budget,
            format,
            row_scratch,
        )),
        PreparedView::Path { from, to, step_pos } => Ok(render_path_view(
            ctx,
            *from,
            *to,
            *step_pos,
            view_budget,
            format,
            row_scratch,
        )),
        PreparedView::Check { resolved, step_pos } => Ok(render_check_view(
            ctx.circuit,
            resolved,
            *step_pos,
            view_budget,
            format,
            row_scratch,
        )),
        PreparedView::Text { target, offset } => {
            render_text_view(ctx.circuit, ctx.doc, *target, *offset, view_budget, format)
        }
    }
}

#[derive(Default)]
struct LinesAccumulator {
    lines: Vec<String>,
    text_bytes: usize,
    json_bytes: usize,
}

impl LinesAccumulator {
    fn new(base_wrapper_bytes: usize) -> Self {
        Self {
            lines: Vec::new(),
            text_bytes: 0,
            json_bytes: base_wrapper_bytes,
        }
    }

    fn line_added_cost(&self, line: &str) -> (usize, usize) {
        let t_add = line.len() + usize::from(!self.lines.is_empty());
        let j_add = json_encoded_string_len(line) + usize::from(!self.lines.is_empty());
        (t_add, j_add)
    }

    fn fits_with_reserve(&self, line: &str, reserve: usize, budget: usize) -> bool {
        if budget == usize::MAX {
            return true;
        }
        let (t_add, j_add) = self.line_added_cost(line);
        (self.text_bytes + t_add + reserve) <= budget
            && (self.json_bytes + j_add + reserve) <= budget
    }

    fn push(&mut self, line: String) {
        let (t_add, j_add) = self.line_added_cost(&line);
        self.text_bytes += t_add;
        self.json_bytes += j_add;
        self.lines.push(line);
    }
}

fn measure_json_row<T: Serialize>(row: &T, scratch: &mut Vec<u8>) -> usize {
    scratch.clear();
    serde_json::to_writer(&mut *scratch, row).expect("JSON serialization cannot fail");
    scratch.len()
}

const ELISION_LINE_RESERVE: usize = 132;
const JSON_ELISION_RESERVE: usize = 128;

// ---------------------------------------------------------------------------
// 1. `outline` view
// ---------------------------------------------------------------------------

fn render_outline_view(
    ctx: &ViewContext<'_>,
    limit: Option<usize>,
    start_part_pos: usize,
    start_pin_pos: usize,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> RenderedView {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    let rev = circuit.revision();

    let owned_order;
    let ordered: &[PartRow] = if let Some(cache) = ctx.outline_cache.as_deref()
        && cache.lineage() == circuit.lineage()
        && cache.revision() == rev
    {
        cache.ordered_parts()
    } else {
        owned_order = ordered_part_rows(circuit, doc, symbols);
        &owned_order
    };

    let total_parts = ordered.len();
    let max_end = match limit {
        Some(l) => start_part_pos.saturating_add(l).min(total_parts),
        None => total_parts,
    };

    let field_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 128) / 5
    };

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 outline: P designator symbol value | pin:net ... ; tokens after the tag are data"
                    .to_owned(),
            );
            let header_idx = acc.lines.len();
            // Placeholder header replaced once `shown` count is known.
            let mut header_buf =
                format!("= outline rev={rev} parts={total_parts} shown={total_parts}");
            if start_pin_pos > 0 && start_part_pos < total_parts {
                let pid = circuit.part_id(ordered[start_part_pos]).0;
                let _ = write!(header_buf, " continuing=part:{pid}");
            }
            acc.push(header_buf);

            let mut line_buf = String::with_capacity(160);
            let mut shown_parts = 0usize;
            let mut cur_part = start_part_pos;
            let mut cur_pin = start_pin_pos;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur_part < max_end {
                let part_row = ordered[cur_part];
                let pins: Vec<PinRow> = circuit.part_pin_rows(part_row).collect();
                let mut part_advanced = false;

                // Fast path from OutlineCache when starting at pin 0 and no long strings.
                if cur_pin == 0
                    && let Some(cache) = ctx.outline_cache.as_deref()
                    && !cache.part_has_long_field(part_row)
                    && let Some(cached) = cache.cached_line(part_row)
                {
                    if acc.fits_with_reserve(cached, ELISION_LINE_RESERVE, view_budget) {
                        acc.push(cached.to_owned());
                        shown_parts += 1;
                        cur_part += 1;
                        continue;
                    }
                    let single_page_fits = view_budget == usize::MAX
                        || VIEW_WRAPPER_RESERVE
                            + 180
                            + ELISION_LINE_RESERVE
                            + cached.len().max(json_encoded_string_len(cached))
                            <= view_budget;
                    if acc.lines.len() > 2 && single_page_fits {
                        next_cursor = Some((cur_part, 0));
                        break;
                    }
                }

                // Slow / budgeted / split path.
                if cur_pin == 0 {
                    // Check if whole untruncated line fits without splitting.
                    let has_long =
                        format_part_outline_line(circuit, doc, symbols, part_row, &mut line_buf);
                    if !has_long
                        && acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                    {
                        acc.push(line_buf.clone());
                        shown_parts += 1;
                        cur_part += 1;
                        continue;
                    }
                    let single_page_fits = !has_long
                        && (view_budget == usize::MAX
                            || VIEW_WRAPPER_RESERVE
                                + 180
                                + ELISION_LINE_RESERVE
                                + line_buf.len().max(json_encoded_string_len(&line_buf))
                                <= view_budget);
                    if acc.lines.len() > 2 && single_page_fits {
                        next_cursor = Some((cur_part, 0));
                        break;
                    }

                    // Build budgeted `P <des> <sym> <val>` header.
                    build_budgeted_part_header(
                        circuit,
                        symbols,
                        part_row,
                        field_budget,
                        &mut line_buf,
                    );
                    if !pins.is_empty() {
                        line_buf.push_str(" |");
                    }
                    // Try adding pins while fitting.
                    while cur_pin < pins.len() {
                        let before_len = line_buf.len();
                        line_buf.push(' ');
                        push_pin_net_pair_budgeted(
                            circuit,
                            pins[cur_pin],
                            field_budget,
                            &mut line_buf,
                        );
                        if !acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget) {
                            line_buf.truncate(before_len);
                            break;
                        }
                        cur_pin += 1;
                    }

                    // Did the `P` line fit with either all pins or >= 1 pin (or 0 pins if part has 0)?
                    let header_fits =
                        acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget);
                    let must_emit_first = acc.lines.len() == 2; // first data record on page
                    if (pins.is_empty() && (header_fits || must_emit_first))
                        || (!pins.is_empty() && (cur_pin > 0 || must_emit_first))
                    {
                        if cur_pin == 0 && !pins.is_empty() && must_emit_first {
                            line_buf.push(' ');
                            push_pin_net_pair_budgeted(
                                circuit,
                                pins[0],
                                field_budget,
                                &mut line_buf,
                            );
                            cur_pin = 1;
                        }
                        acc.push(line_buf.clone());
                        shown_parts += 1;
                        part_advanced = true;
                    } else {
                        // Budget couldn't fit even the header + 1 pin after earlier parts.
                        next_cursor = Some((cur_part, 0));
                        break;
                    }
                }

                // Emit `+ <pins...>` continuation lines if pins remain on this part.
                while cur_pin < pins.len() {
                    line_buf.clear();
                    line_buf.push('+');
                    let start_p = cur_pin;
                    while cur_pin < pins.len() {
                        let before_len = line_buf.len();
                        line_buf.push(' ');
                        push_pin_net_pair_budgeted(
                            circuit,
                            pins[cur_pin],
                            field_budget,
                            &mut line_buf,
                        );
                        if cur_pin > start_p
                            && (!acc.fits_with_reserve(
                                &line_buf,
                                ELISION_LINE_RESERVE,
                                view_budget,
                            ) || line_buf.len() > 512)
                        {
                            line_buf.truncate(before_len);
                            break;
                        }
                        cur_pin += 1;
                    }
                    if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                        || acc.lines.len() == 2
                    {
                        if !part_advanced {
                            shown_parts += 1;
                            part_advanced = true;
                        }
                        acc.push(line_buf.clone());
                    } else {
                        cur_pin = start_p;
                        next_cursor = Some((cur_part, cur_pin));
                        break;
                    }
                }

                if next_cursor.is_some() {
                    break;
                }
                cur_part += 1;
                cur_pin = 0;
            }

            if next_cursor.is_none() && cur_part < total_parts {
                next_cursor = Some((cur_part, 0));
            }

            // Update exact `shown` count in `=` header.
            let mut updated_header =
                format!("= outline rev={rev} parts={total_parts} shown={shown_parts}");
            if start_pin_pos > 0 && start_part_pos < total_parts {
                let pid = circuit.part_id(ordered[start_part_pos]).0;
                let _ = write!(updated_header, " continuing=part:{pid}");
            }
            let diff = updated_header.len() as isize - acc.lines[header_idx].len() as isize;
            acc.text_bytes = (acc.text_bytes as isize + diff) as usize;
            acc.json_bytes = (acc.json_bytes as isize + diff) as usize;
            acc.lines[header_idx] = updated_header;

            let elided = if let Some((np, npin)) = next_cursor {
                let remaining = total_parts.saturating_sub(np);
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Outline {
                        limit: limit.map(|l| l.min(u32::MAX as usize) as u32),
                        part_pos: np as u32,
                        pin_pos: npin as u32,
                    },
                )
                .encode();
                acc.push(format!(
                    ". {remaining} more parts; next outline cursor={cursor}"
                ));
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "outline".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(total_parts),
                    shown: Some(shown_parts),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows: Vec<ViewRowJson> = Vec::new();
            let mut used = VIEW_WRAPPER_RESERVE;
            let mut cur_part = start_part_pos;
            let mut cur_pin = start_pin_pos;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur_part < max_end {
                let part_row = ordered[cur_part];
                let total_pins = circuit.part_pin_rows(part_row).len();
                let base_row = build_part_row_json(circuit, symbols, part_row, field_budget);

                let full_len = measure_json_row(&base_row, row_scratch);
                let sep = usize::from(!rows.is_empty());
                if cur_pin == 0
                    && (view_budget == usize::MAX
                        || used + sep + full_len + JSON_ELISION_RESERVE <= view_budget)
                {
                    used += sep + full_len;
                    rows.push(ViewRowJson::Part(base_row));
                    cur_part += 1;
                    continue;
                }

                // Need to split pins or stop cleanly at a record boundary.
                if cur_pin == 0
                    && !rows.is_empty()
                    && VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + full_len <= view_budget
                {
                    next_cursor = Some((cur_part, 0));
                    break;
                }
                if total_pins == 0 {
                    if rows.is_empty() {
                        used += full_len;
                        rows.push(ViewRowJson::Part(base_row));
                        cur_part += 1;
                        continue;
                    } else {
                        next_cursor = Some((cur_part, 0));
                        break;
                    }
                }

                let slice_budget = if view_budget == usize::MAX {
                    usize::MAX
                } else {
                    view_budget.saturating_sub(used + sep + JSON_ELISION_RESERVE)
                };
                let frags = partition_part_pin_fragments(
                    &base_row,
                    slice_budget,
                    view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE),
                    row_scratch,
                );
                // Find which fragment starts at `cur_pin`.
                let frag_idx = frags
                    .iter()
                    .position(|&(s, _)| s == cur_pin)
                    .unwrap_or_else(|| {
                        frags
                            .iter()
                            .position(|&(s, e)| cur_pin >= s && cur_pin < e)
                            .unwrap_or(0)
                    });
                let (_, frag_end) = frags[frag_idx];
                let total_frags = frags.len();

                let mut frag_row = base_row;
                let id_clone = frag_row.id.clone();
                frag_row.key = Some(id_clone);
                frag_row.part = Some((frag_idx + 1) as u32);
                frag_row.of = Some(total_frags as u32);
                frag_row.pins = frag_row.pins[cur_pin..frag_end].to_vec();
                let frag_len = measure_json_row(&frag_row, row_scratch);

                if rows.is_empty() || used + sep + frag_len + JSON_ELISION_RESERVE <= view_budget {
                    used += sep + frag_len;
                    rows.push(ViewRowJson::Part(frag_row));
                    if frag_end < total_pins {
                        next_cursor = Some((cur_part, frag_end));
                        break;
                    } else {
                        cur_part += 1;
                        cur_pin = 0;
                    }
                } else {
                    next_cursor = Some((cur_part, cur_pin));
                    break;
                }
            }

            if next_cursor.is_none() && cur_part < total_parts {
                next_cursor = Some((cur_part, 0));
            }

            let shown_rows = rows.len();
            let elided = next_cursor.map(|(np, npin)| {
                let remaining = total_parts.saturating_sub(np);
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Outline {
                        limit: limit.map(|l| l.min(u32::MAX as usize) as u32),
                        part_pos: np as u32,
                        pin_pos: npin as u32,
                    },
                )
                .encode();
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: "outline".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(total_parts),
                    shown: Some(shown_rows),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

fn partition_part_pin_fragments(
    base: &PartRowJson,
    first_budget: usize,
    subsequent_budget: usize,
    scratch: &mut Vec<u8>,
) -> Vec<(usize, usize)> {
    let total = base.pins.len();
    if total == 0 {
        return vec![(0, 0)];
    }
    let mut frags = Vec::new();
    let mut start = 0usize;
    let mut probe = PartRowJson {
        kind: base.kind.clone(),
        id: base.id.clone(),
        key: Some(base.id.clone()),
        part: Some(1),
        of: Some(total as u32),
        designator: base.designator.clone(),
        symbol: base.symbol.clone(),
        value: base.value.clone(),
        pins: Vec::new(),
        text_handles: base.text_handles.clone(),
    };

    while start < total {
        let cap = if frags.is_empty() {
            first_budget
        } else {
            subsequent_budget
        };
        probe.pins.clear();
        let mut end = start;
        while end < total {
            probe.pins.push(base.pins[end].clone());
            let sz = measure_json_row(&probe, scratch);
            if sz > cap && end > start {
                probe.pins.pop();
                break;
            }
            end += 1;
        }
        if end == start {
            end = start + 1;
        }
        frags.push((start, end));
        start = end;
    }
    frags
}

fn build_budgeted_part_header(
    circuit: &Circuit,
    symbols: &SymbolLibrary,
    row: PartRow,
    field_budget: usize,
    out: &mut String,
) {
    out.clear();
    let part_id = circuit.part_id(row);
    let des = circuit.part_designator(row);
    let sym = part_symbol_name(circuit, symbols, row);
    let val = circuit.part_value(row);

    let (des_text, des_trunc) =
        fit_document_string(des, Some(TextTarget::PartDesignator(part_id)), field_budget);
    let (val_text, val_trunc) =
        fit_document_string(val, Some(TextTarget::PartValue(part_id)), field_budget);

    out.push_str("P ");
    write_ck9_possibly_truncated(out, &des_text, des_trunc.as_ref());
    out.push(' ');
    push_ck9_field(out, sym);
    out.push(' ');
    write_ck9_possibly_truncated(out, &val_text, val_trunc.as_ref());
}

fn push_pin_net_pair_budgeted(
    circuit: &Circuit,
    pin_row: PinRow,
    field_budget: usize,
    out: &mut String,
) {
    match circuit.pin_number(pin_row) {
        Some(num) => {
            let (num_text, num_trunc) = fit_document_string(num, None, field_budget);
            write_ck9_possibly_truncated(out, &num_text, num_trunc.as_ref());
        }
        None => {
            let _ = write!(out, "#{}", circuit.pin_index(pin_row));
        }
    }
    out.push(':');
    let net_row = circuit.pin_net_row(pin_row);
    format_net_name_budgeted(circuit, net_row, field_budget, out);
}

fn build_part_row_json(
    circuit: &Circuit,
    symbols: &SymbolLibrary,
    row: PartRow,
    field_budget: usize,
) -> PartRowJson {
    let part_id = circuit.part_id(row);
    let des = circuit.part_designator(row);
    let sym = part_symbol_name(circuit, symbols, row).to_owned();
    let val = circuit.part_value(row);

    let mut text_handles = Vec::new();
    let (des_text, des_trunc) =
        fit_document_string(des, Some(TextTarget::PartDesignator(part_id)), field_budget);
    if let Some(t) = des_trunc {
        text_handles.push(TextTruncationJson::from_trunc("designator", &t));
    }
    let (val_text, val_trunc) =
        fit_document_string(val, Some(TextTarget::PartValue(part_id)), field_budget);
    if let Some(t) = val_trunc {
        text_handles.push(TextTruncationJson::from_trunc("value", &t));
    }

    let mut pins = Vec::new();
    for pin_row in circuit.part_pin_rows(row) {
        let pin_idx = circuit.pin_index(pin_row);
        let pin_label = match circuit.pin_number(pin_row) {
            Some(num) => num.to_owned(),
            None => format!("#{pin_idx}"),
        };
        let net_row = circuit.pin_net_row(pin_row);
        let mut pin_handles = Vec::new();
        let (net_name, net_trunc) = fit_net_display_for_json(circuit, net_row, field_budget);
        if let Some(t) = net_trunc {
            pin_handles.push(TextTruncationJson::from_trunc("net", &t));
        }
        let (net_key, key_trunc) = format_net_key_bounded(circuit, net_row, field_budget);
        if let Some(t) = key_trunc {
            pin_handles.push(TextTruncationJson::from_trunc("net_key", &t));
        }
        pins.push(PinNetJson {
            pin: pin_label,
            index: pin_idx,
            net: net_name,
            net_key,
            text_handles: pin_handles,
        });
    }

    PartRowJson {
        kind: Cow::Borrowed("part"),
        id: format!("part:{}", part_id.0),
        key: None,
        part: None,
        of: None,
        designator: des_text,
        symbol: sym,
        value: val_text,
        pins,
        text_handles,
    }
}

fn fit_net_display_for_json(
    circuit: &Circuit,
    net_row: NetRow,
    field_budget: usize,
) -> (String, Option<TextTruncation>) {
    let raw = circuit.net_display_name(net_row);
    let target = match circuit.net_key(net_row) {
        CircuitKey::Label(_) => circuit
            .net_labels(net_row)
            .first()
            .copied()
            .map(TextTarget::LabelText),
        CircuitKey::Pin { part, .. } => {
            if raw.len() > STRING_TRUNCATE_THRESHOLD || json_encoded_string_len(raw) > field_budget
            {
                Some(TextTarget::PartDesignator(*part))
            } else {
                None
            }
        }
        CircuitKey::Wire(_) => None,
    };
    if let (CircuitKey::Pin { part, pin }, Some(_)) = (circuit.net_key(net_row), target)
        && let Some(part_row) = circuit.part_row(*part)
    {
        let des = circuit.part_designator(part_row);
        let (des_text, trunc) = fit_document_string(
            des,
            Some(TextTarget::PartDesignator(*part)),
            field_budget.saturating_sub(16),
        );
        let pin_suffix = if let Some(pin_row) = circuit.pin_row(*part, *pin)
            && let Some(num) = circuit.pin_number(pin_row)
        {
            format!(".{num}")
        } else {
            format!("#{pin}")
        };
        return (format!("N({des_text}{pin_suffix})"), trunc);
    }
    fit_document_string(raw, target, field_budget)
}

use super::view::text::TextTruncation;

// ---------------------------------------------------------------------------
// 2. `net` view
// ---------------------------------------------------------------------------

fn render_net_view(
    circuit: &Circuit,
    net_row: NetRow,
    start_member_pos: usize,
    include_header: bool,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> RenderedView {
    let rev = circuit.revision();
    let pin_rows = circuit.net_pin_rows(net_row);
    let total_pins = pin_rows.len();
    let alias_count = circuit.net_candidate_name_ids(net_row).len();
    let is_hub = circuit.net_is_hub(net_row);
    let is_ground_ref = circuit.net_is_ground_reference(net_row);
    let kind_str = net_kind_str(circuit.net_kind(net_row));

    let field_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 128) / 2
    };

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 net: N name key kind pins [hub] ; A alias ; M members ; tokens after the tag are data"
                    .to_owned(),
            );
            let header_idx = acc.lines.len();
            acc.push(format!(
                "= net rev={rev} pins={total_pins} aliases={alias_count} shown={total_pins}"
            ));

            if include_header {
                let mut n_line = String::with_capacity(96);
                n_line.push_str("N ");
                format_net_name_budgeted(circuit, net_row, field_budget, &mut n_line);
                n_line.push(' ');
                let (key_str, _) = format_net_key_bounded(circuit, net_row, field_budget);
                n_line.push_str(&key_str);
                let _ = write!(n_line, " {kind_str} {total_pins}");
                if is_hub {
                    n_line.push_str(" hub");
                }
                acc.push(n_line);

                for cand in circuit.net_candidate_names(net_row) {
                    let (c_text, c_trunc) = fit_document_string(cand, None, field_budget);
                    let mut a_line = String::from("A ");
                    write_ck9_possibly_truncated(&mut a_line, &c_text, c_trunc.as_ref());
                    if acc.fits_with_reserve(&a_line, ELISION_LINE_RESERVE, view_budget) {
                        acc.push(a_line);
                    }
                }
            }

            let mut cur = start_member_pos;
            let mut shown_members = 0usize;
            let mut line_buf = String::with_capacity(128);

            while cur < total_pins {
                line_buf.clear();
                line_buf.push('M');
                let line_start = cur;
                while cur < total_pins && (cur - line_start) < INLINE_MEMBER_LIMIT {
                    let before_len = line_buf.len();
                    line_buf.push(' ');
                    format_member_pin_token(circuit, pin_rows[cur], field_budget, &mut line_buf);
                    if cur > line_start
                        && !acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                    {
                        line_buf.truncate(before_len);
                        break;
                    }
                    cur += 1;
                }
                let must_emit = shown_members == 0 && cur > line_start;
                if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget) || must_emit
                {
                    shown_members += cur - line_start;
                    acc.push(line_buf.clone());
                } else {
                    cur = line_start;
                    break;
                }
            }

            let updated_header = format!(
                "= net rev={rev} pins={total_pins} aliases={alias_count} shown={shown_members}"
            );
            let diff = updated_header.len() as isize - acc.lines[header_idx].len() as isize;
            acc.text_bytes = (acc.text_bytes as isize + diff) as usize;
            acc.json_bytes = (acc.json_bytes as isize + diff) as usize;
            acc.lines[header_idx] = updated_header;

            let elided = if cur < total_pins {
                let remaining = total_pins - cur;
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Net {
                        net_row,
                        member_pos: cur as u32,
                        include_header: false,
                    },
                )
                .encode();
                acc.push(format!(
                    ". {remaining} more members; next net cursor={cursor}"
                ));
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "net".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    pins: Some(total_pins),
                    shown: Some(shown_members),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut text_handles = Vec::new();
            let (key_str, key_trunc) = format_net_key_bounded(circuit, net_row, field_budget);
            if let Some(t) = key_trunc {
                text_handles.push(TextTruncationJson::from_trunc("key", &t));
            }
            let (name_str, name_trunc) = fit_net_display_for_json(circuit, net_row, field_budget);
            if let Some(t) = name_trunc {
                text_handles.push(TextTruncationJson::from_trunc("name", &t));
            }
            let aliases: Vec<String> = if include_header {
                circuit
                    .net_candidate_names(net_row)
                    .map(|c| fit_document_string(c, None, field_budget).0)
                    .collect()
            } else {
                Vec::new()
            };

            let all_members: Vec<NetMemberJson> = pin_rows
                .iter()
                .map(|&pr| build_member_json(circuit, pr, field_budget))
                .collect();

            let base_cap = if view_budget == usize::MAX {
                usize::MAX
            } else {
                view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE)
            };

            let (slice_end, part_num, of_num) = if total_pins == 0 {
                (0, None, None)
            } else if view_budget == usize::MAX {
                (total_pins, None, None)
            } else {
                let frags = partition_net_member_fragments(
                    &key_str,
                    &name_str,
                    kind_str,
                    total_pins,
                    is_hub,
                    is_ground_ref,
                    &aliases,
                    &text_handles,
                    &all_members,
                    base_cap,
                    row_scratch,
                );
                if frags.len() <= 1 && start_member_pos == 0 {
                    (total_pins, None, None)
                } else {
                    let frag_idx = frags
                        .iter()
                        .position(|&(s, _)| s == start_member_pos)
                        .unwrap_or_else(|| {
                            frags
                                .iter()
                                .position(|&(s, e)| start_member_pos >= s && start_member_pos < e)
                                .unwrap_or(0)
                        });
                    let (_, end) = frags[frag_idx];
                    (end, Some((frag_idx + 1) as u32), Some(frags.len() as u32))
                }
            };

            let members_slice = if start_member_pos < total_pins {
                all_members[start_member_pos..slice_end].to_vec()
            } else {
                Vec::new()
            };
            let shown_members = members_slice.len();

            let row = NetRowJson {
                kind: Cow::Borrowed("net"),
                key: key_str,
                part: part_num,
                of: of_num,
                name: name_str,
                net_kind: Cow::Borrowed(kind_str),
                pins: total_pins,
                hub: is_hub,
                ground_reference: is_ground_ref,
                aliases,
                members: members_slice,
                text_handles,
            };

            let elided = if slice_end < total_pins {
                let remaining = total_pins - slice_end;
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Net {
                        net_row,
                        member_pos: slice_end as u32,
                        include_header: false,
                    },
                )
                .encode();
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "net".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    pins: Some(total_pins),
                    shown: Some(shown_members),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(vec![ViewRowJson::Net(row)]),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn partition_net_member_fragments(
    key: &str,
    name: &str,
    net_kind: &'static str,
    pins: usize,
    hub: bool,
    ground_reference: bool,
    aliases: &[String],
    text_handles: &[TextTruncationJson],
    all_members: &[NetMemberJson],
    cap: usize,
    scratch: &mut Vec<u8>,
) -> Vec<(usize, usize)> {
    let total = all_members.len();
    let mut frags = Vec::new();
    let mut start = 0usize;
    let mut probe = NetRowJson {
        kind: Cow::Borrowed("net"),
        key: key.to_owned(),
        part: Some(1),
        of: Some(total as u32),
        name: name.to_owned(),
        net_kind: Cow::Borrowed(net_kind),
        pins,
        hub,
        ground_reference,
        aliases: aliases.to_vec(),
        members: Vec::new(),
        text_handles: text_handles.to_vec(),
    };

    while start < total {
        probe.members.clear();
        if !frags.is_empty() {
            probe.aliases.clear();
        }
        let mut end = start;
        while end < total {
            probe.members.push(all_members[end].clone());
            let sz = measure_json_row(&probe, scratch);
            if sz > cap && end > start {
                probe.members.pop();
                break;
            }
            end += 1;
        }
        if end == start {
            end = start + 1;
        }
        frags.push((start, end));
        start = end;
    }
    frags
}

// ---------------------------------------------------------------------------
// 3. `focus` view
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_focus_view(
    ctx: &ViewContext<'_>,
    root: Entity,
    depth: u8,
    start_step: usize,
    _start_sub: usize,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> RenderedView {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    let rev = circuit.revision();

    let (steps, part_cnt, net_cnt) = collect_focus_steps(circuit, doc, symbols, root, depth);
    let total_steps = steps.len();
    let root_handle = root.typed_handle(circuit);
    let field_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 128) / 5
    };

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 focus: P part ... ; N net name key kind pins [hub] ; M members ; tokens after the tag are data"
                    .to_owned(),
            );
            let header_idx = acc.lines.len();
            acc.push(format!(
                "= focus rev={rev} root={root_handle} depth={depth} parts={part_cnt} nets={net_cnt} shown={total_steps}"
            ));

            let mut cur = start_step;
            let mut shown = 0usize;
            let mut line_buf = String::with_capacity(128);

            while cur < total_steps {
                let step = steps[cur];
                let mut step_lines: Vec<String> = Vec::new();
                match step {
                    FocusStep::Part(pr) => {
                        let has_long =
                            format_part_outline_line(circuit, doc, symbols, pr, &mut line_buf);
                        if !has_long && line_buf.len() <= 512 {
                            step_lines.push(line_buf.clone());
                        } else {
                            build_budgeted_part_header(
                                circuit,
                                symbols,
                                pr,
                                field_budget,
                                &mut line_buf,
                            );
                            let pins: Vec<PinRow> = circuit.part_pin_rows(pr).collect();
                            if !pins.is_empty() {
                                line_buf.push_str(" |");
                            }
                            let mut idx = 0usize;
                            while idx < pins.len() {
                                let before = line_buf.len();
                                line_buf.push(' ');
                                push_pin_net_pair_budgeted(
                                    circuit,
                                    pins[idx],
                                    field_budget,
                                    &mut line_buf,
                                );
                                if idx > 0 && line_buf.len() > 512 {
                                    line_buf.truncate(before);
                                    break;
                                }
                                idx += 1;
                            }
                            step_lines.push(line_buf.clone());
                            while idx < pins.len() {
                                line_buf.clear();
                                line_buf.push('+');
                                let s = idx;
                                while idx < pins.len() {
                                    let before = line_buf.len();
                                    line_buf.push(' ');
                                    push_pin_net_pair_budgeted(
                                        circuit,
                                        pins[idx],
                                        field_budget,
                                        &mut line_buf,
                                    );
                                    if idx > s && line_buf.len() > 512 {
                                        line_buf.truncate(before);
                                        break;
                                    }
                                    idx += 1;
                                }
                                step_lines.push(line_buf.clone());
                            }
                        }
                    }
                    FocusStep::Net(nr) => {
                        let pin_rows = circuit.net_pin_rows(nr);
                        let pin_count = pin_rows.len();
                        let is_hub = circuit.net_is_hub(nr);
                        let kind_str = net_kind_str(circuit.net_kind(nr));
                        line_buf.clear();
                        line_buf.push_str("N ");
                        format_net_name_budgeted(circuit, nr, field_budget, &mut line_buf);
                        line_buf.push(' ');
                        let (key_str, _) = format_net_key_bounded(circuit, nr, field_budget);
                        line_buf.push_str(&key_str);
                        let _ = write!(line_buf, " {kind_str} {pin_count}");
                        if is_hub {
                            line_buf.push_str(" hub");
                        }
                        step_lines.push(line_buf.clone());

                        // Inline members only for non-hub nets, capped at `INLINE_MEMBER_LIMIT` (16, CK7).
                        if !is_hub && !pin_rows.is_empty() {
                            line_buf.clear();
                            line_buf.push('M');
                            let inline_count = pin_count.min(INLINE_MEMBER_LIMIT);
                            for &pr in &pin_rows[..inline_count] {
                                line_buf.push(' ');
                                format_member_pin_token(circuit, pr, field_budget, &mut line_buf);
                            }
                            step_lines.push(line_buf.clone());
                        }
                    }
                }

                // Check if all lines of this step fit in remaining budget.
                let mut t_extra = 0usize;
                let mut j_extra = 0usize;
                for (i, l) in step_lines.iter().enumerate() {
                    t_extra += l.len() + usize::from(!(acc.lines.is_empty() && i == 0));
                    j_extra +=
                        json_encoded_string_len(l) + usize::from(!(acc.lines.is_empty() && i == 0));
                }
                let fits = view_budget == usize::MAX
                    || (acc.text_bytes + t_extra + ELISION_LINE_RESERVE <= view_budget
                        && acc.json_bytes + j_extra + ELISION_LINE_RESERVE <= view_budget);
                if fits || shown == 0 {
                    for l in step_lines {
                        acc.push(l);
                    }
                    shown += 1;
                    cur += 1;
                } else {
                    break;
                }
            }

            let updated_header = format!(
                "= focus rev={rev} root={root_handle} depth={depth} parts={part_cnt} nets={net_cnt} shown={shown}"
            );
            let diff = updated_header.len() as isize - acc.lines[header_idx].len() as isize;
            acc.text_bytes = (acc.text_bytes as isize + diff) as usize;
            acc.json_bytes = (acc.json_bytes as isize + diff) as usize;
            acc.lines[header_idx] = updated_header;

            let elided = if cur < total_steps {
                let remaining = total_steps - cur;
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Focus {
                        root: CursorEntity::from_entity(circuit, root),
                        depth,
                        step_pos: cur as u32,
                        sub_pos: 0,
                    },
                )
                .encode();
                acc.push(format!(
                    ". {remaining} more items; next focus cursor={cursor}"
                ));
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "focus".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(part_cnt),
                    nets: Some(net_cnt),
                    depth: Some(depth),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = Vec::new();
            let mut used = VIEW_WRAPPER_RESERVE;
            let mut cur = start_step;

            while cur < total_steps {
                let row = match steps[cur] {
                    FocusStep::Part(pr) => {
                        FocusRowJson::Part(build_part_row_json(circuit, symbols, pr, field_budget))
                    }
                    FocusStep::Net(nr) => {
                        let pin_rows = circuit.net_pin_rows(nr);
                        let pin_count = pin_rows.len();
                        let is_hub = circuit.net_is_hub(nr);
                        let is_ground_ref = circuit.net_is_ground_reference(nr);
                        let kind_str = net_kind_str(circuit.net_kind(nr));
                        let mut text_handles = Vec::new();
                        let (key_str, kt) = format_net_key_bounded(circuit, nr, field_budget);
                        if let Some(t) = kt {
                            text_handles.push(TextTruncationJson::from_trunc("key", &t));
                        }
                        let (name_str, nt) = fit_net_display_for_json(circuit, nr, field_budget);
                        if let Some(t) = nt {
                            text_handles.push(TextTruncationJson::from_trunc("name", &t));
                        }
                        let aliases: Vec<String> = circuit
                            .net_candidate_names(nr)
                            .map(|c| fit_document_string(c, None, field_budget).0)
                            .collect();
                        let (members, members_truncated) = if is_hub {
                            (Vec::new(), pin_count > 0)
                        } else {
                            let cap = pin_count.min(INLINE_MEMBER_LIMIT);
                            let list = pin_rows[..cap]
                                .iter()
                                .map(|&pr| build_member_json(circuit, pr, field_budget))
                                .collect();
                            (list, pin_count > INLINE_MEMBER_LIMIT)
                        };
                        let summary = format!("{name_str} ({pin_count} pins)");
                        FocusRowJson::Net {
                            kind: Cow::Borrowed("net"),
                            key: key_str,
                            part: None,
                            of: None,
                            name: name_str,
                            net_kind: Cow::Borrowed(kind_str),
                            pins: pin_count,
                            hub: is_hub,
                            ground_reference: is_ground_ref,
                            summary,
                            aliases,
                            members,
                            members_truncated,
                            text_handles,
                        }
                    }
                };
                let sz = measure_json_row(&row, row_scratch);
                let sep = usize::from(!rows.is_empty());
                if rows.is_empty()
                    || view_budget == usize::MAX
                    || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                {
                    used += sep + sz;
                    rows.push(ViewRowJson::Focus(row));
                    cur += 1;
                } else {
                    break;
                }
            }

            let shown = rows.len();
            let elided = if cur < total_steps {
                let remaining = total_steps - cur;
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Focus {
                        root: CursorEntity::from_entity(circuit, root),
                        depth,
                        step_pos: cur as u32,
                        sub_pos: 0,
                    },
                )
                .encode();
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "focus".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(part_cnt),
                    nets: Some(net_cnt),
                    depth: Some(depth),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 4. `since` view
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_since_view(
    circuit: &Circuit,
    journal: &Journal,
    findings: &[FindingItem],
    from_rev: u64,
    start_event_pos: usize,
    _start_sub_pos: usize,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> Result<RenderedView, ViewError> {
    let mut scratch = SinceScratch::new();
    match query_since_with(circuit, journal, from_rev, &mut scratch)? {
        SinceView::UnknownRevision { requested, current } => {
            Err(ViewError::UnknownRevision { requested, current })
        }
        SinceView::Truncated {
            requested,
            base,
            current,
        } => Ok(render_since_truncated(
            circuit,
            findings,
            requested,
            base,
            current,
            view_budget,
            format,
            row_scratch,
        )),
        SinceView::Delta {
            from, to, events, ..
        } => Ok(render_since_delta(
            circuit,
            from,
            to,
            events,
            start_event_pos,
            view_budget,
            format,
            row_scratch,
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_since_truncated(
    circuit: &Circuit,
    findings: &[FindingItem],
    requested: u64,
    base: u64,
    current: u64,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> RenderedView {
    let msg = format!("history truncated at {base}");
    let sum = collect_summary(circuit, findings);

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 since: E event ... ; truncated falls back to summary ; tokens after the tag are data"
                    .to_owned(),
            );
            acc.push(format!(
                "= since rev={current} requested={requested} base={base} status=\"{msg}\""
            ));
            append_summary_lines(&sum, circuit, &mut acc, view_budget);
            RenderedView {
                view: "since".to_owned(),
                revision: current,
                counts: ViewCountsJson {
                    parts: Some(sum.parts),
                    pins: Some(sum.pins),
                    nets: Some(sum.nets),
                    hubs: Some(sum.hubs),
                    rails: Some(sum.rails.len()),
                    truncated: Some(1),
                    ..ViewCountsJson::default()
                },
                elided: None,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = vec![ViewRowJson::Since(SinceRowJson::Truncated {
                message: msg,
                requested,
                base,
                current,
            })];
            let mut used = VIEW_WRAPPER_RESERVE + measure_json_row(&rows[0], row_scratch);
            append_summary_json_rows(
                &sum,
                circuit,
                &mut rows,
                &mut used,
                view_budget,
                row_scratch,
            );
            RenderedView {
                view: "since".to_owned(),
                revision: current,
                counts: ViewCountsJson {
                    parts: Some(sum.parts),
                    pins: Some(sum.pins),
                    nets: Some(sum.nets),
                    hubs: Some(sum.hubs),
                    rails: Some(sum.rails.len()),
                    truncated: Some(1),
                    shown: Some(rows.len()),
                    ..ViewCountsJson::default()
                },
                elided: None,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_since_delta(
    circuit: &Circuit,
    from: u64,
    to: u64,
    events: &[JournalEvent],
    start_event_pos: usize,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> RenderedView {
    let total_events = events.len();
    let field_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 128) / 5
    };

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push("# lines/1 since: E kind ... ; tokens after the tag are data".to_owned());
            let header_idx = acc.lines.len();
            acc.push(format!(
                "= since rev={to} from={from} to={to} events={total_events} shown={total_events}"
            ));

            let mut line_buf = String::with_capacity(128);
            let mut cur = start_event_pos;
            let mut shown = 0usize;

            while cur < total_events {
                format_since_event_line(circuit, &events[cur], field_budget, &mut line_buf);
                if shown == 0 || acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                {
                    acc.push(line_buf.clone());
                    shown += 1;
                    cur += 1;
                } else {
                    break;
                }
            }

            let updated_header =
                format!("= since rev={to} from={from} to={to} events={total_events} shown={shown}");
            let diff = updated_header.len() as isize - acc.lines[header_idx].len() as isize;
            acc.text_bytes = (acc.text_bytes as isize + diff) as usize;
            acc.json_bytes = (acc.json_bytes as isize + diff) as usize;
            acc.lines[header_idx] = updated_header;

            let elided = if cur < total_events {
                let remaining = total_events - cur;
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: from,
                        event_pos: cur as u32,
                        sub_pos: 0,
                    },
                )
                .encode();
                acc.push(format!(
                    ". {remaining} more events; next since cursor={cursor}"
                ));
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "since".to_owned(),
                revision: to,
                counts: ViewCountsJson {
                    events: Some(total_events),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = Vec::new();
            let mut used = VIEW_WRAPPER_RESERVE;
            let mut cur = start_event_pos;

            while cur < total_events {
                let row = event_to_json(circuit, &events[cur], field_budget);
                let sz = measure_json_row(&row, row_scratch);
                let sep = usize::from(!rows.is_empty());
                if rows.is_empty()
                    || view_budget == usize::MAX
                    || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                {
                    used += sep + sz;
                    rows.push(ViewRowJson::Since(row));
                    cur += 1;
                } else {
                    break;
                }
            }

            let shown = rows.len();
            let elided = if cur < total_events {
                let remaining = total_events - cur;
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: from,
                        event_pos: cur as u32,
                        sub_pos: 0,
                    },
                )
                .encode();
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "since".to_owned(),
                revision: to,
                counts: ViewCountsJson {
                    events: Some(total_events),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 5. `findings` view
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_findings_view(
    circuit: &Circuit,
    findings: &[FindingItem],
    tier: Option<u8>,
    handle: Option<Entity>,
    start_pos: usize,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> RenderedView {
    let rev = circuit.revision();
    let filtered = collect_filtered_findings(circuit, findings, tier, handle);
    let total = filtered.len();

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 findings: F id severity evidence handles ... ; tokens after the tag are data"
                    .to_owned(),
            );
            let header_idx = acc.lines.len();
            acc.push(format!("= findings rev={rev} total={total} shown={total}"));

            let mut line_buf = String::with_capacity(96);
            let mut cur = start_pos;
            let mut shown = 0usize;
            while cur < total {
                filtered[cur].format_ck9_line(&mut line_buf);
                if shown == 0 || acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                {
                    acc.push(line_buf.clone());
                    shown += 1;
                    cur += 1;
                } else {
                    break;
                }
            }

            let updated_header = format!("= findings rev={rev} total={total} shown={shown}");
            let diff = updated_header.len() as isize - acc.lines[header_idx].len() as isize;
            acc.text_bytes = (acc.text_bytes as isize + diff) as usize;
            acc.json_bytes = (acc.json_bytes as isize + diff) as usize;
            acc.lines[header_idx] = updated_header;

            let elided = if cur < total {
                let remaining = total - cur;
                let cursor = make_findings_cursor(circuit, tier, handle, cur);
                acc.push(format!(
                    ". {remaining} more findings; next findings cursor={cursor}"
                ));
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "findings".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    total: Some(total),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = Vec::new();
            let mut used = VIEW_WRAPPER_RESERVE;
            let mut cur = start_pos;
            while cur < total {
                let f = filtered[cur];
                let row = FindingRowJson {
                    kind: Cow::Borrowed("finding"),
                    id: f.id.clone(),
                    tier: f.tier,
                    severity: f.severity,
                    evidence: evidence_tier_str(f.evidence).to_owned(),
                    handles: f.handles.clone(),
                };
                let sz = measure_json_row(&row, row_scratch);
                let sep = usize::from(!rows.is_empty());
                if rows.is_empty()
                    || view_budget == usize::MAX
                    || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                {
                    used += sep + sz;
                    rows.push(ViewRowJson::Finding(row));
                    cur += 1;
                } else {
                    break;
                }
            }
            let shown = rows.len();
            let elided = if cur < total {
                let remaining = total - cur;
                let cursor = make_findings_cursor(circuit, tier, handle, cur);
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "findings".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    total: Some(total),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 6. `path` view
// ---------------------------------------------------------------------------

fn render_path_view(
    ctx: &ViewContext<'_>,
    from: Entity,
    to: Entity,
    start_step: usize,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> RenderedView {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    let rev = circuit.revision();

    let (found, hops, steps) = shortest_non_hub_path(circuit, doc, symbols, from, to);
    let total_steps = steps.len();
    let from_h = from.typed_handle(circuit);
    let to_h = to.typed_handle(circuit);
    let field_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 128) / 5
    };

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 path: P part ... ; N net name key kind pins ; tokens after the tag are data"
                    .to_owned(),
            );
            let header_idx = acc.lines.len();
            acc.push(format!(
                "= path rev={rev} found={found} hops={hops} steps={total_steps} shown={total_steps} from={from_h} to={to_h}"
            ));

            let mut line_buf = String::with_capacity(128);
            let mut cur = start_step;
            let mut shown = 0usize;
            while cur < total_steps {
                match steps[cur] {
                    GraphNode::Part(pr) => {
                        build_budgeted_part_header(
                            circuit,
                            symbols,
                            pr,
                            field_budget,
                            &mut line_buf,
                        );
                        let pins: Vec<PinRow> = circuit.part_pin_rows(pr).collect();
                        if !pins.is_empty() {
                            line_buf.push_str(" |");
                            for pin_row in pins {
                                line_buf.push(' ');
                                push_pin_net_pair_budgeted(
                                    circuit,
                                    pin_row,
                                    field_budget,
                                    &mut line_buf,
                                );
                            }
                        }
                    }
                    GraphNode::Net(nr) => {
                        let pin_count = circuit.net_pins(nr).len();
                        let kind_str = net_kind_str(circuit.net_kind(nr));
                        line_buf.clear();
                        line_buf.push_str("N ");
                        format_net_name_budgeted(circuit, nr, field_budget, &mut line_buf);
                        line_buf.push(' ');
                        let (key_str, _) = format_net_key_bounded(circuit, nr, field_budget);
                        line_buf.push_str(&key_str);
                        let _ = write!(line_buf, " {kind_str} {pin_count}");
                        if circuit.net_is_hub(nr) {
                            line_buf.push_str(" hub");
                        }
                    }
                }
                if shown == 0 || acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                {
                    acc.push(line_buf.clone());
                    shown += 1;
                    cur += 1;
                } else {
                    break;
                }
            }

            let updated_header = format!(
                "= path rev={rev} found={found} hops={hops} steps={total_steps} shown={shown} from={from_h} to={to_h}"
            );
            let diff = updated_header.len() as isize - acc.lines[header_idx].len() as isize;
            acc.text_bytes = (acc.text_bytes as isize + diff) as usize;
            acc.json_bytes = (acc.json_bytes as isize + diff) as usize;
            acc.lines[header_idx] = updated_header;

            let elided = if cur < total_steps {
                let remaining = total_steps - cur;
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Path {
                        from: CursorEntity::from_entity(circuit, from),
                        to: CursorEntity::from_entity(circuit, to),
                        step_pos: cur as u32,
                    },
                )
                .encode();
                acc.push(format!(
                    ". {remaining} more steps; next path cursor={cursor}"
                ));
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "path".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    found: Some(usize::from(found)),
                    hops: Some(hops),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = Vec::new();
            let mut used = VIEW_WRAPPER_RESERVE;
            let mut cur = start_step;
            while cur < total_steps {
                let step_json = match steps[cur] {
                    GraphNode::Part(pr) => {
                        PathStepJson::Part(build_part_row_json(circuit, symbols, pr, field_budget))
                    }
                    GraphNode::Net(nr) => PathStepJson::Net {
                        kind: Cow::Borrowed("net"),
                        key: format_net_key_bounded(circuit, nr, field_budget).0,
                        name: fit_net_display_for_json(circuit, nr, field_budget).0,
                        net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
                        pins: circuit.net_pins(nr).len(),
                        hub: circuit.net_is_hub(nr),
                    },
                };
                let sz = measure_json_row(&step_json, row_scratch);
                let sep = usize::from(!rows.is_empty());
                if rows.is_empty()
                    || view_budget == usize::MAX
                    || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                {
                    used += sep + sz;
                    rows.push(ViewRowJson::Path(step_json));
                    cur += 1;
                } else {
                    break;
                }
            }
            let shown = rows.len();
            let elided = if cur < total_steps {
                let remaining = total_steps - cur;
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Path {
                        from: CursorEntity::from_entity(circuit, from),
                        to: CursorEntity::from_entity(circuit, to),
                        step_pos: cur as u32,
                    },
                )
                .encode();
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };

            RenderedView {
                view: "path".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    found: Some(usize::from(found)),
                    hops: Some(hops),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 7. `check` view
// ---------------------------------------------------------------------------

fn render_check_view(
    circuit: &Circuit,
    resolved: &ResolvedCheck,
    _step_pos: usize,
    view_budget: usize,
    format: Format,
    _row_scratch: &mut Vec<u8>,
) -> RenderedView {
    let rev = circuit.revision();
    let field_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + 128) / 3
    };

    let (mode, matched, left_h, right_h, ev_nets): (
        &'static str,
        bool,
        String,
        String,
        Vec<(&'static str, NetRow)>,
    ) = match resolved {
        ResolvedCheck::PinOnNet {
            pin,
            pin_net,
            target_net,
            matched,
        } => {
            let mut nets = vec![("pin_net", *pin_net)];
            if pin_net != target_net {
                nets.push(("target_net", *target_net));
            }
            (
                "pin_on_net",
                *matched,
                Entity::Pin(*pin).typed_handle(circuit),
                Entity::Net(*target_net).typed_handle(circuit),
                nets,
            )
        }
        ResolvedCheck::ShareNet {
            a,
            b,
            shared_nets,
            matched,
        } => {
            let nets = shared_nets.iter().map(|&nr| ("shared", nr)).collect();
            (
                "share_net",
                *matched,
                a.typed_handle(circuit),
                b.typed_handle(circuit),
                nets,
            )
        }
    };

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 check: N net key kind pins [hub] ; tokens after the tag are data"
                    .to_owned(),
            );
            let answer = if matched { "yes" } else { "no" };
            acc.push(format!(
                "= check rev={rev} match={answer} mode={mode} left={left_h} right={right_h}"
            ));
            let mut n_buf = String::with_capacity(96);
            for &(_role, nr) in &ev_nets {
                n_buf.clear();
                n_buf.push_str("N ");
                format_net_name_budgeted(circuit, nr, field_budget, &mut n_buf);
                n_buf.push(' ');
                n_buf.push_str(&format_net_key_bounded(circuit, nr, field_budget).0);
                let _ = write!(
                    n_buf,
                    " {} {}",
                    net_kind_str(circuit.net_kind(nr)),
                    circuit.net_pins(nr).len()
                );
                if circuit.net_is_hub(nr) {
                    n_buf.push_str(" hub");
                }
                acc.push(n_buf.clone());
            }
            RenderedView {
                view: "check".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    matched: Some(usize::from(matched)),
                    nets: Some(ev_nets.len()),
                    ..ViewCountsJson::default()
                },
                elided: None,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let evidence_nets = ev_nets
                .iter()
                .map(|&(role, nr)| CheckNetEvidenceJson {
                    role: Cow::Borrowed(role),
                    name: fit_net_display_for_json(circuit, nr, field_budget).0,
                    key: format_net_key_bounded(circuit, nr, field_budget).0,
                    net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
                    pins: circuit.net_pins(nr).len(),
                    hub: circuit.net_is_hub(nr),
                })
                .collect();
            let row = CheckRowJson {
                kind: Cow::Borrowed("check"),
                mode: Cow::Borrowed(mode),
                matched,
                left: left_h,
                right: right_h,
                evidence_nets,
            };
            RenderedView {
                view: "check".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    matched: Some(usize::from(matched)),
                    nets: Some(ev_nets.len()),
                    ..ViewCountsJson::default()
                },
                elided: None,
                lines: None,
                rows: Some(vec![ViewRowJson::Check(row)]),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 8. `summary` view
// ---------------------------------------------------------------------------

fn render_summary_view(
    circuit: &Circuit,
    findings: &[FindingItem],
    _item_pos: usize,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> RenderedView {
    let rev = circuit.revision();
    let sum = collect_summary(circuit, findings);

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 summary: N name key kind pins [hub] ; F tier count ; tokens after the tag are data"
                    .to_owned(),
            );
            append_summary_lines(&sum, circuit, &mut acc, view_budget);
            RenderedView {
                view: "summary".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(sum.parts),
                    pins: Some(sum.pins),
                    nets: Some(sum.nets),
                    hubs: Some(sum.hubs),
                    rails: Some(sum.rails.len()),
                    tier0: Some(sum.finding_counts.tier0),
                    tier1: Some(sum.finding_counts.tier1),
                    tier2: Some(sum.finding_counts.tier2),
                    tier3: Some(sum.finding_counts.tier3),
                    ..ViewCountsJson::default()
                },
                elided: None,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = Vec::new();
            let mut used = VIEW_WRAPPER_RESERVE;
            append_summary_json_rows(
                &sum,
                circuit,
                &mut rows,
                &mut used,
                view_budget,
                row_scratch,
            );
            RenderedView {
                view: "summary".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    parts: Some(sum.parts),
                    pins: Some(sum.pins),
                    nets: Some(sum.nets),
                    hubs: Some(sum.hubs),
                    rails: Some(sum.rails.len()),
                    tier0: Some(sum.finding_counts.tier0),
                    tier1: Some(sum.finding_counts.tier1),
                    tier2: Some(sum.finding_counts.tier2),
                    tier3: Some(sum.finding_counts.tier3),
                    shown: Some(rows.len()),
                    ..ViewCountsJson::default()
                },
                elided: None,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

fn append_summary_lines(
    sum: &SummaryData,
    circuit: &Circuit,
    acc: &mut LinesAccumulator,
    view_budget: usize,
) {
    let rev = circuit.revision();
    let field_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + 128) / 3
    };
    acc.push(format!(
        "= summary rev={rev} parts={} pins={} nets={} hubs={} rails={} top_nets={} findings={}",
        sum.parts,
        sum.pins,
        sum.nets,
        sum.hubs,
        sum.rails.len(),
        sum.top_non_hub_nets.len(),
        sum.finding_counts.total()
    ));

    let mut line_buf = String::with_capacity(96);
    for &nr in &sum.rails {
        line_buf.clear();
        line_buf.push_str("N ");
        format_net_name_budgeted(circuit, nr, field_budget, &mut line_buf);
        line_buf.push(' ');
        line_buf.push_str(&format_net_key_bounded(circuit, nr, field_budget).0);
        let _ = write!(
            line_buf,
            " {} {}",
            net_kind_str(circuit.net_kind(nr)),
            circuit.net_pins(nr).len()
        );
        if circuit.net_is_hub(nr) {
            line_buf.push_str(" hub");
        }
        if acc.fits_with_reserve(&line_buf, 64, view_budget) {
            acc.push(line_buf.clone());
        }
    }

    for &nr in &sum.top_non_hub_nets {
        line_buf.clear();
        line_buf.push_str("N ");
        format_net_name_budgeted(circuit, nr, field_budget, &mut line_buf);
        line_buf.push(' ');
        line_buf.push_str(&format_net_key_bounded(circuit, nr, field_budget).0);
        let _ = write!(
            line_buf,
            " {} {}",
            net_kind_str(circuit.net_kind(nr)),
            circuit.net_pins(nr).len()
        );
        if acc.fits_with_reserve(&line_buf, 64, view_budget) {
            acc.push(line_buf.clone());
        }
    }

    for (tier, count) in [
        (0, sum.finding_counts.tier0),
        (1, sum.finding_counts.tier1),
        (2, sum.finding_counts.tier2),
        (3, sum.finding_counts.tier3),
    ] {
        let f_line = format!("F tier{tier} info declared {count}");
        if acc.fits_with_reserve(&f_line, 0, view_budget) {
            acc.push(f_line);
        }
    }
}

fn append_summary_json_rows(
    sum: &SummaryData,
    circuit: &Circuit,
    rows: &mut Vec<ViewRowJson>,
    used: &mut usize,
    view_budget: usize,
    row_scratch: &mut Vec<u8>,
) {
    let field_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + 128) / 3
    };
    for &nr in &sum.rails {
        let row = SummaryRowJson::Rail {
            name: fit_net_display_for_json(circuit, nr, field_budget).0,
            key: format_net_key_bounded(circuit, nr, field_budget).0,
            net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
            pins: circuit.net_pins(nr).len(),
            hub: circuit.net_is_hub(nr),
            ground_reference: circuit.net_is_ground_reference(nr),
        };
        let sz = measure_json_row(&row, row_scratch);
        let sep = usize::from(!rows.is_empty());
        if view_budget == usize::MAX || *used + sep + sz <= view_budget {
            *used += sep + sz;
            rows.push(ViewRowJson::Summary(row));
        }
    }
    for &nr in &sum.top_non_hub_nets {
        let row = SummaryRowJson::TopNet {
            name: fit_net_display_for_json(circuit, nr, field_budget).0,
            key: format_net_key_bounded(circuit, nr, field_budget).0,
            net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
            pins: circuit.net_pins(nr).len(),
            hub: false,
        };
        let sz = measure_json_row(&row, row_scratch);
        let sep = usize::from(!rows.is_empty());
        if view_budget == usize::MAX || *used + sep + sz <= view_budget {
            *used += sep + sz;
            rows.push(ViewRowJson::Summary(row));
        }
    }
    let f_row = SummaryRowJson::FindingSummary {
        tier0: sum.finding_counts.tier0,
        tier1: sum.finding_counts.tier1,
        tier2: sum.finding_counts.tier2,
        tier3: sum.finding_counts.tier3,
        total: sum.finding_counts.total(),
    };
    let sz = measure_json_row(&f_row, row_scratch);
    let sep = usize::from(!rows.is_empty());
    if view_budget == usize::MAX || *used + sep + sz <= view_budget {
        *used += sep + sz;
        rows.push(ViewRowJson::Summary(f_row));
    }
}

// ---------------------------------------------------------------------------
// 9. `text` view (`CK15`, `CTC-view-03`, `CTC-view-05`)
// ---------------------------------------------------------------------------

fn render_text_view(
    circuit: &Circuit,
    doc: &omnia_doc::Doc,
    target: TextTarget,
    offset: usize,
    view_budget: usize,
    format: Format,
) -> Result<RenderedView, ViewError> {
    let rev = circuit.revision();
    let full = resolve_text_target(circuit, doc, target)?;
    let handle = target.format_handle();
    let total_bytes = full.len();

    let slice_budget = if view_budget == usize::MAX {
        usize::MAX
    } else {
        // Reserve room for `#`, `=`, `S text <handle> <offset> <total> `, JSON wrapper, and `.` elision.
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 200)
    };

    let (start, end, cont) = slice_text_page(circuit, target, full, offset, slice_budget);
    let slice = &full[start..end];

    match format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 text: S text handle offset total slice ; tokens after the tag are data"
                    .to_owned(),
            );
            acc.push(format!(
                "= text rev={rev} handle={handle} offset={start} total={total_bytes} bytes={}",
                slice.len()
            ));
            let mut s_line = format!("S text {handle} {start} {total_bytes} ");
            let _ = crate::keys::write_ck9_quoted(&mut s_line, slice);
            acc.push(s_line);

            let elided = cont.map(|(remaining, cursor)| {
                acc.push(format!(
                    ". {remaining} more bytes; next text cursor={cursor}"
                ));
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

            RenderedView {
                view: "text".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    total: Some(total_bytes),
                    shown: Some(slice.len()),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let row = TextSliceRowJson {
                kind: Cow::Borrowed("text"),
                handle,
                offset: start,
                total_bytes,
                text: slice.to_owned(),
            };
            let elided = cont.map(|(remaining, cursor)| ElidedInfo {
                count: remaining,
                next: cursor,
            });
            RenderedView {
                view: "text".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    total: Some(total_bytes),
                    shown: Some(slice.len()),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: None,
                rows: Some(vec![ViewRowJson::Text(row)]),
            }
        }
    }
    .pipe(Ok)
}

trait PipeExt: Sized {
    fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}
impl<T> PipeExt for T {}

// ===========================================================================
// Strict `CK9` (`lines/1`) Parser for `CINV9` and `CTC-inj-01`
// ===========================================================================

/// Parsed CK9 field: either full unescaped text or a `CK15`-truncated preview with `text` handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedField {
    Text(String),
    Truncated {
        preview: String,
        omitted_bytes: usize,
        handle: String,
    },
}

/// Parsed CK9 pin reference (`<des>.<num>` or `<des>#<idx>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedPinRef {
    Number {
        designator: ParsedField,
        number: ParsedField,
    },
    Index {
        designator: ParsedField,
        index: u32,
    },
}

/// Parsed pin-to-net pair in a `P` or `+` line (`<pin>:<net>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPinNet {
    pub pin: ParsedField,
    pub net: ParsedField,
}

/// Parsed `lines/1` record (`CK9`, section 9.2, `CINV9`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedLine {
    Legend(String),
    Header {
        view: String,
        tokens: Vec<String>,
    },
    Part {
        designator: ParsedField,
        symbol: ParsedField,
        value: ParsedField,
        pins: Vec<ParsedPinNet>,
    },
    Net {
        name: ParsedField,
        key: String,
        kind: String,
        pins: usize,
        hub: bool,
    },
    Alias(ParsedField),
    Members(Vec<ParsedPinRef>),
    Event {
        kind: String,
        tokens: Vec<String>,
    },
    Finding {
        id: ParsedField,
        severity: String,
        evidence: String,
        handles: Vec<ParsedField>,
    },
    Structure(Vec<String>),
    Continuation(Vec<ParsedPinNet>),
    Elision {
        raw: String,
        cursor: Option<String>,
    },
}

/// Error returned by [`parse_lines`] when a line violates the `CK9` grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseLineError {
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for ParseLineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseLineError {}

/// Parses `lines/1` text back into typed [`ParsedLine`] records, enforcing `CK9` ASCII-only
/// printable characters, valid tags, and unambiguous quoting (`CINV9`, `CTC-inj-01`).
pub fn parse_lines(input: &str) -> Result<Vec<ParsedLine>, ParseLineError> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let mut records = Vec::new();
    for (idx, line) in input.split('\n').enumerate() {
        let line_no = idx + 1;
        if line.is_empty() {
            return Err(ParseLineError {
                line: line_no,
                message: "empty line in lines/1 output".to_owned(),
            });
        }
        if !line.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
            return Err(ParseLineError {
                line: line_no,
                message: "non-printable-ASCII byte in lines/1 output".to_owned(),
            });
        }

        let (tag, rest) = match line.split_once(' ') {
            Some((t, r)) => (t, r),
            None => (line, ""),
        };
        let parsed = match tag {
            "#" => ParsedLine::Legend(rest.to_owned()),
            "=" => {
                let mut parts = split_ck9_space_tokens(rest, line_no)?;
                if parts.is_empty() {
                    return Err(ParseLineError {
                        line: line_no,
                        message: "header missing view name".to_owned(),
                    });
                }
                let view = parts.remove(0);
                ParsedLine::Header {
                    view,
                    tokens: parts,
                }
            }
            "P" => parse_part_line(rest, line_no)?,
            "N" => parse_net_line(rest, line_no)?,
            "A" => {
                let (field, rem) =
                    parse_ck9_possibly_truncated_prefix(rest).ok_or_else(|| ParseLineError {
                        line: line_no,
                        message: "invalid A alias field".to_owned(),
                    })?;
                if !rem.trim().is_empty() {
                    return Err(ParseLineError {
                        line: line_no,
                        message: "trailing tokens on A line".to_owned(),
                    });
                }
                ParsedLine::Alias(field)
            }
            "M" => parse_members_line(rest, line_no)?,
            "E" => {
                let mut tokens = split_ck9_space_tokens(rest, line_no)?;
                if tokens.is_empty() {
                    return Err(ParseLineError {
                        line: line_no,
                        message: "E line missing event kind".to_owned(),
                    });
                }
                let kind = tokens.remove(0);
                ParsedLine::Event { kind, tokens }
            }
            "F" => parse_finding_line(rest, line_no)?,
            "S" => ParsedLine::Structure(split_ck9_space_tokens(rest, line_no)?),
            "+" => {
                let mut pins = Vec::new();
                for tok in split_ck9_space_tokens(rest, line_no)? {
                    pins.push(parse_pin_net_token(&tok, line_no)?);
                }
                ParsedLine::Continuation(pins)
            }
            "." => {
                let cursor = rest.split_once("cursor=").map(|(_, c)| c.trim().to_owned());
                ParsedLine::Elision {
                    raw: rest.to_owned(),
                    cursor,
                }
            }
            other => {
                return Err(ParseLineError {
                    line: line_no,
                    message: format!("unknown record tag `{other}`"),
                });
            }
        };
        records.push(parsed);
    }
    Ok(records)
}

fn parse_part_line(rest: &str, line_no: usize) -> Result<ParsedLine, ParseLineError> {
    let tokens = split_ck9_space_tokens(rest, line_no)?;
    if tokens.len() < 3 {
        return Err(ParseLineError {
            line: line_no,
            message: "P line requires designator, symbol, and value".to_owned(),
        });
    }
    let designator = parse_field_exact(&tokens[0], line_no)?;
    let symbol = parse_field_exact(&tokens[1], line_no)?;
    let value = parse_field_exact(&tokens[2], line_no)?;
    let mut pins = Vec::new();
    if tokens.len() > 3 {
        if tokens[3] != "|" {
            return Err(ParseLineError {
                line: line_no,
                message: "expected `|` before pin:net pairs on P line".to_owned(),
            });
        }
        for tok in &tokens[4..] {
            pins.push(parse_pin_net_token(tok, line_no)?);
        }
    }
    Ok(ParsedLine::Part {
        designator,
        symbol,
        value,
        pins,
    })
}

fn parse_net_line(rest: &str, line_no: usize) -> Result<ParsedLine, ParseLineError> {
    let tokens = split_ck9_space_tokens(rest, line_no)?;
    if tokens.len() < 4 {
        return Err(ParseLineError {
            line: line_no,
            message: "N line requires name, key, kind, and pins".to_owned(),
        });
    }
    let name = parse_net_field_exact(&tokens[0], line_no)?;
    let key = tokens[1].clone();
    let kind = tokens[2].clone();
    let pins: usize = tokens[3].parse().map_err(|_| ParseLineError {
        line: line_no,
        message: "invalid pin count on N line".to_owned(),
    })?;
    let hub = match tokens.get(4).map(String::as_str) {
        Some("hub") if tokens.len() == 5 => true,
        None => false,
        Some(other) => {
            return Err(ParseLineError {
                line: line_no,
                message: format!("unexpected trailing token `{other}` on N line"),
            });
        }
    };
    Ok(ParsedLine::Net {
        name,
        key,
        kind,
        pins,
        hub,
    })
}

fn parse_members_line(rest: &str, line_no: usize) -> Result<ParsedLine, ParseLineError> {
    let tokens = split_ck9_space_tokens(rest, line_no)?;
    let mut members = Vec::with_capacity(tokens.len());
    for tok in tokens {
        members.push(parse_pin_ref_token(&tok, line_no)?);
    }
    Ok(ParsedLine::Members(members))
}

fn parse_finding_line(rest: &str, line_no: usize) -> Result<ParsedLine, ParseLineError> {
    let tokens = split_ck9_space_tokens(rest, line_no)?;
    if tokens.len() < 3 {
        return Err(ParseLineError {
            line: line_no,
            message: "F line requires id, severity, and evidence".to_owned(),
        });
    }
    let id = parse_field_exact(&tokens[0], line_no)?;
    let severity = tokens[1].clone();
    let evidence = tokens[2].clone();
    let mut handles = Vec::new();
    for tok in &tokens[3..] {
        handles.push(parse_field_exact(tok, line_no)?);
    }
    Ok(ParsedLine::Finding {
        id,
        severity,
        evidence,
        handles,
    })
}

fn parse_pin_net_token(tok: &str, line_no: usize) -> Result<ParsedPinNet, ParseLineError> {
    let (pin, after_pin) = if let Some(idx_str) = tok.strip_prefix('#') {
        let end = idx_str
            .bytes()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(idx_str.len());
        let p_str = &tok[..1 + end];
        (ParsedField::Text(p_str.to_owned()), &tok[1 + end..])
    } else {
        parse_ck9_possibly_truncated_prefix(tok).ok_or_else(|| ParseLineError {
            line: line_no,
            message: format!("invalid pin token in `{tok}`"),
        })?
    };
    let net_slice = after_pin.strip_prefix(':').ok_or_else(|| ParseLineError {
        line: line_no,
        message: format!("missing `:` in pin:net token `{tok}`"),
    })?;
    let net = parse_net_field_exact(net_slice, line_no)?;
    Ok(ParsedPinNet { pin, net })
}

fn parse_pin_ref_token(tok: &str, line_no: usize) -> Result<ParsedPinRef, ParseLineError> {
    let (des, rest) = parse_ck9_possibly_truncated_prefix(tok).ok_or_else(|| ParseLineError {
        line: line_no,
        message: format!("invalid designator in member token `{tok}`"),
    })?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let num = parse_field_exact(after_dot, line_no)?;
        return Ok(ParsedPinRef::Number {
            designator: des,
            number: num,
        });
    }
    if let Some(after_hash) = rest.strip_prefix('#') {
        let index: u32 = after_hash.parse().map_err(|_| ParseLineError {
            line: line_no,
            message: format!("invalid pin index in member token `{tok}`"),
        })?;
        return Ok(ParsedPinRef::Index {
            designator: des,
            index,
        });
    }
    Err(ParseLineError {
        line: line_no,
        message: format!("invalid pin ref `{tok}`"),
    })
}

fn parse_net_field_exact(tok: &str, line_no: usize) -> Result<ParsedField, ParseLineError> {
    if tok.starts_with("N(") && tok.ends_with(')') {
        return Ok(ParsedField::Text(tok.to_owned()));
    }
    parse_field_exact(tok, line_no)
}

fn parse_field_exact(tok: &str, line_no: usize) -> Result<ParsedField, ParseLineError> {
    let (field, rem) = parse_ck9_possibly_truncated_prefix(tok).ok_or_else(|| ParseLineError {
        line: line_no,
        message: format!("invalid CK9 field `{tok}`"),
    })?;
    if !rem.is_empty() {
        return Err(ParseLineError {
            line: line_no,
            message: format!("trailing characters `{rem}` in field `{tok}`"),
        });
    }
    Ok(field)
}

fn parse_ck9_possibly_truncated_prefix(s: &str) -> Option<(ParsedField, &str)> {
    if s.starts_with('"') {
        let (text, rem) = parse_ck9_quoted_prefix(s)?;
        if let Some(after_plus) = rem.strip_prefix('+') {
            let digits_end = after_plus
                .bytes()
                .position(|b| !b.is_ascii_digit())
                .unwrap_or(after_plus.len());
            if digits_end > 0 {
                let omitted_bytes: usize = after_plus[..digits_end].parse().ok()?;
                let after_digits = &after_plus[digits_end..];
                if let Some(after_open) = after_digits.strip_prefix("(text:")
                    && let Some(close_idx) = after_open.find(')')
                {
                    let handle = after_open[..close_idx].to_owned();
                    return Some((
                        ParsedField::Truncated {
                            preview: text,
                            omitted_bytes,
                            handle,
                        },
                        &after_open[close_idx + 1..],
                    ));
                }
            }
        }
        return Some((ParsedField::Text(text), rem));
    }

    let (bare, rem) = parse_ck9_field_prefix(s)?;
    Some((ParsedField::Text(bare), rem))
}

/// Splits a record body by ASCII spaces outside CK9 quotes and `N(...)` generated names.
fn split_ck9_space_tokens(s: &str, line_no: usize) -> Result<Vec<String>, ParseLineError> {
    let bytes = s.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i] == b' ' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut in_quotes = false;
        while i < bytes.len() {
            let b = bytes[i];
            if in_quotes {
                if b == b'\\' {
                    i += 2;
                    if i > bytes.len() {
                        return Err(ParseLineError {
                            line: line_no,
                            message: "unterminated escape in quoted token".to_owned(),
                        });
                    }
                    continue;
                }
                if b == b'"' {
                    in_quotes = false;
                }
                i += 1;
            } else if b == b'"' {
                in_quotes = true;
                i += 1;
            } else if b == b' ' {
                break;
            } else {
                i += 1;
            }
        }
        if in_quotes {
            return Err(ParseLineError {
                line: line_no,
                message: "unterminated quoted token".to_owned(),
            });
        }
        tokens.push(s[start..i].to_owned());
    }
    Ok(tokens)
}
