//! `lines/1` (`CK9`) and JSON (`CD7`, `CD10`) view rendering, `CK10`/`CK15` byte-budget
//! allocation, record splitting, elision cursors, and strict `CK9` parser (`CINV7`, `CINV9`).

use std::{borrow::Cow, fmt::Write as _};

use omnia_doc::Doc;
use omnia_symbols::SymbolLibrary;
use serde::{Deserialize, Serialize};

use crate::{
    graph::{Circuit, NetRow, PartRow, PinRow},
    journal::{Journal, JournalEvent, SinceScratch, SinceView},
    keys::{CircuitKey, push_ck9_field, write_ck9_quoted},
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
    net_by_cd18_rank, net_cd18_rank,
    outline::{
        PartRowJson, PinNetJson, TextTruncationJson, format_net_key_bounded,
        format_net_name_budgeted, format_part_outline_line, ordered_part_rows, part_symbol_name,
    },
    path::{GraphNode, PathStepJson, resolve_path_endpoint, shortest_non_hub_path},
    since::{
        SinceRowJson, event_to_json, format_since_event_line, push_endpoint_budgeted,
        query_since_with,
    },
    summary::{SummaryData, SummaryRowJson, collect_summary},
    text::{
        fit_document_string, parse_and_resolve_text, resolve_text_target, slice_text_page,
        split_utf8_chunks, write_ck9_possibly_truncated,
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
        sub_pos: usize,
    },
    Path {
        from: Entity,
        to: Entity,
        step_pos: usize,
        sub_pos: usize,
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
                net_rank: net_cd18_rank(circuit, *net_row),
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
                sub_pos,
            } => CursorTarget::Findings {
                tier: *tier,
                handle: handle.map(|e| CursorEntity::from_entity(circuit, e)),
                finding_pos: *finding_pos as u32,
                sub_pos: *sub_pos as u32,
            },
            Self::Path {
                from,
                to,
                step_pos,
                sub_pos,
            } => CursorTarget::Path {
                from: CursorEntity::from_entity(circuit, *from),
                to: CursorEntity::from_entity(circuit, *to),
                step_pos: *step_pos as u32,
                sub_pos: *sub_pos as u32,
            },
            Self::Check { resolved, step_pos } => match resolved {
                ResolvedCheck::PinOnNet {
                    pin, target_net, ..
                } => CursorTarget::CheckPinOnNet {
                    part: circuit.pin_part_id(*pin),
                    pin: circuit.pin_index(*pin),
                    net_rank: net_cd18_rank(circuit, *target_net),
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
                sub_pos: 0,
            })
        }
        ViewSpec::Path { from, to } => {
            let from_e = resolve_path_endpoint(circuit, from)?;
            let to_e = resolve_path_endpoint(circuit, to)?;
            Ok(PreparedView::Path {
                from: from_e,
                to: to_e,
                step_pos: 0,
                sub_pos: 0,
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
            net_rank,
            member_pos,
            include_header,
        } => {
            let net_row = net_by_cd18_rank(circuit, net_rank).ok_or(ViewError::InvalidCursor {
                reason: "net rank out of range",
            })?;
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
            sub_pos,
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
                sub_pos: sub_pos as usize,
            })
        }
        CursorTarget::Path {
            from,
            to,
            step_pos,
            sub_pos,
        } => {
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
                sub_pos: sub_pos as usize,
            })
        }
        CursorTarget::CheckPinOnNet {
            part,
            pin,
            net_rank,
            step_pos,
        } => {
            let pin_row = circuit.pin_row(part, pin).ok_or(ViewError::InvalidCursor {
                reason: "check pin missing",
            })?;
            let target_net =
                net_by_cd18_rank(circuit, net_rank).ok_or(ViewError::InvalidCursor {
                    reason: "check net rank out of range",
                })?;
            let pin_net = circuit.pin_net_row(pin_row);
            Ok(PreparedView::Check {
                resolved: ResolvedCheck::PinOnNet {
                    pin: pin_row,
                    pin_net,
                    target_net,
                    matched: pin_net == target_net,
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
    let mut args = RenderArgs {
        view_budget,
        format,
        row_scratch: &mut row_scratch,
    };
    let view = render_since_view(
        circuit,
        journal,
        &[],
        (from_rev, event_pos, sub_pos),
        &mut args,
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

/// Bundled per-view render parameters so helper functions stay well within clippy's
/// argument-count limits without `#[allow]`.
struct RenderArgs<'a> {
    view_budget: usize,
    format: Format,
    row_scratch: &'a mut Vec<u8>,
}

fn render_single_view(
    ctx: &ViewContext<'_>,
    pv: &PreparedView,
    view_budget: usize,
    format: Format,
    row_scratch: &mut Vec<u8>,
) -> Result<RenderedView, ViewError> {
    let mut args = RenderArgs {
        view_budget,
        format,
        row_scratch,
    };
    match pv {
        PreparedView::Summary { item_pos } => Ok(render_summary_view(
            ctx.circuit,
            ctx.findings,
            *item_pos,
            &mut args,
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
            args.view_budget,
            args.format,
            args.row_scratch,
        )),
        PreparedView::Net {
            net_row,
            member_pos,
            include_header,
        } => Ok(render_net_view(
            ctx,
            *net_row,
            *member_pos,
            *include_header,
            &mut args,
        )),
        PreparedView::Focus {
            root,
            depth,
            step_pos,
            sub_pos,
        } => Ok(render_focus_view(
            ctx, *root, *depth, *step_pos, *sub_pos, &mut args,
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
                (*from_rev, *event_pos, *sub_pos),
                &mut args,
            )
        }
        PreparedView::Findings {
            tier,
            handle,
            finding_pos,
            sub_pos,
        } => Ok(render_findings_view(
            ctx.circuit,
            ctx.findings,
            (*tier, *handle),
            (*finding_pos, *sub_pos),
            &mut args,
        )),
        PreparedView::Path {
            from,
            to,
            step_pos,
            sub_pos,
        } => Ok(render_path_view(
            ctx, *from, *to, *step_pos, *sub_pos, &mut args,
        )),
        PreparedView::Check { resolved, step_pos } => Ok(render_check_view(
            ctx.circuit,
            resolved,
            *step_pos,
            &mut args,
        )),
        PreparedView::Text { target, offset } => render_text_view(
            ctx.circuit,
            ctx.doc,
            *target,
            *offset,
            args.view_budget,
            args.format,
        ),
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

#[inline]
fn compute_field_budget(view_budget: usize, divisor: usize) -> usize {
    if view_budget == usize::MAX {
        usize::MAX
    } else {
        view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + ELISION_LINE_RESERVE + 256)
            / divisor.max(1)
    }
}

/// Partitions `all_items` into contiguous `[start..end)` fragments whose serialized JSON row fits
/// within `first_cap` (fragment 0) and `subsequent_cap` (later fragments), advancing at least
/// one element per fragment (`CK15`).
fn partition_slice_fragments<T: Clone, R: Serialize>(
    all_items: &[T],
    first_cap: usize,
    subsequent_cap: usize,
    scratch: &mut Vec<u8>,
    mut build_probe: impl FnMut(Vec<T>, usize, bool) -> R,
) -> Vec<(usize, usize)> {
    let total = all_items.len();
    if total == 0 {
        return vec![(0, 0)];
    }
    let mut frags = Vec::new();
    let mut start = 0usize;
    while start < total {
        let cap = if frags.is_empty() {
            first_cap
        } else {
            subsequent_cap
        };
        let is_first = frags.is_empty();
        let mut items = Vec::new();
        let mut end = start;
        while end < total {
            items.push(all_items[end].clone());
            let row = build_probe(items.clone(), total, is_first);
            let sz = measure_json_row(&row, scratch);
            if sz > cap && end > start {
                items.pop();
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

/// Emits one `PartRow` step (`P` line and/or `+` pin continuations) into `acc` respecting
/// `view_budget`, returning `(step_started_here, next_pin_pos)`.
fn emit_part_step_lines(
    ctx: &ViewContext<'_>,
    part_row: PartRow,
    start_pin: usize,
    field_budget: usize,
    view_budget: usize,
    acc: &mut LinesAccumulator,
) -> (bool, Option<usize>) {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    let pins: Vec<PinRow> = circuit.part_pin_rows(part_row).collect();
    let mut line_buf = String::with_capacity(128);
    let mut cur_pin = start_pin;
    let mut started = false;

    if cur_pin == 0 {
        let has_long = format_part_outline_line(circuit, doc, symbols, part_row, &mut line_buf);
        let unsplit_fits_now =
            !has_long && acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget);
        if unsplit_fits_now && (view_budget == usize::MAX || line_buf.len() <= 512) {
            acc.push(line_buf);
            return (true, None);
        }
        let unsplit_fits_fresh = !has_long
            && (view_budget == usize::MAX
                || VIEW_WRAPPER_RESERVE
                    + 180
                    + ELISION_LINE_RESERVE
                    + line_buf.len().max(json_encoded_string_len(&line_buf))
                    <= view_budget)
            && line_buf.len() <= 512;
        if acc.lines.len() > 2 && unsplit_fits_fresh {
            return (false, Some(0));
        }

        build_budgeted_part_header(circuit, symbols, part_row, field_budget, &mut line_buf);
        if !pins.is_empty() {
            line_buf.push_str(" |");
        }
        while cur_pin < pins.len() {
            let before_len = line_buf.len();
            line_buf.push(' ');
            push_pin_net_pair_budgeted(circuit, pins[cur_pin], field_budget, &mut line_buf);
            let line_cap_ok = view_budget == usize::MAX || (cur_pin == 0 || line_buf.len() <= 512);
            if !line_cap_ok || !acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
            {
                line_buf.truncate(before_len);
                break;
            }
            cur_pin += 1;
        }
        let header_fits = acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget);
        let must_emit_first = acc.lines.len() == 2;
        if (pins.is_empty() && (header_fits || must_emit_first))
            || (!pins.is_empty() && (cur_pin > 0 || must_emit_first))
        {
            if cur_pin == 0 && !pins.is_empty() && must_emit_first {
                line_buf.push(' ');
                push_pin_net_pair_budgeted(circuit, pins[0], field_budget, &mut line_buf);
                cur_pin = 1;
            }
            acc.push(line_buf.clone());
            started = true;
        } else {
            return (false, Some(0));
        }
    }

    while cur_pin < pins.len() {
        line_buf.clear();
        line_buf.push('+');
        let start_p = cur_pin;
        while cur_pin < pins.len() {
            let before_len = line_buf.len();
            line_buf.push(' ');
            push_pin_net_pair_budgeted(circuit, pins[cur_pin], field_budget, &mut line_buf);
            let over_len = view_budget != usize::MAX && line_buf.len() > 512;
            if cur_pin > start_p
                && (over_len
                    || !acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget))
            {
                line_buf.truncate(before_len);
                break;
            }
            cur_pin += 1;
        }
        if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
            || acc.lines.len() == 2
        {
            acc.push(line_buf.clone());
            started = true;
        } else {
            return (started, Some(start_p));
        }
    }

    (started, None)
}

/// Packs one `PartRowJson` (or a `part n of m` fragment) for JSON views, returning
/// `Ok((row, next_pin_pos))` when admitted or `Err(stop_pin)` if the page has no room.
fn fit_part_step_json(
    circuit: &Circuit,
    symbols: &SymbolLibrary,
    part_row: PartRow,
    cur_pin: usize,
    ctx_budget: (usize, usize, bool),
    row_scratch: &mut Vec<u8>,
) -> Result<(PartRowJson, Option<usize>), usize> {
    let (used, view_budget, page_is_empty) = ctx_budget;
    let field_budget = compute_field_budget(view_budget, 8);
    let base_row = build_part_row_json(circuit, symbols, part_row, field_budget);
    let total_pins = base_row.pins.len();
    let full_len = measure_json_row(&base_row, row_scratch);
    let sep = usize::from(!page_is_empty);

    if cur_pin == 0
        && (view_budget == usize::MAX
            || used + sep + full_len + JSON_ELISION_RESERVE <= view_budget)
    {
        return Ok((base_row, None));
    }
    if cur_pin == 0
        && !page_is_empty
        && VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + full_len <= view_budget
    {
        return Err(0);
    }
    if total_pins == 0 {
        if page_is_empty {
            return Ok((base_row, None));
        }
        return Err(0);
    }

    let first_cap = view_budget.saturating_sub(used + sep + JSON_ELISION_RESERVE);
    let sub_cap = view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE);
    let frags = partition_part_pin_fragments(&base_row, first_cap, sub_cap, row_scratch);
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
    let mut frag_row = base_row;
    let id_clone = frag_row.id.clone();
    frag_row.key = Some(id_clone);
    frag_row.part = Some((frag_idx + 1) as u32);
    frag_row.of = Some(frags.len() as u32);
    frag_row.pins = frag_row.pins[cur_pin..frag_end].to_vec();
    let frag_len = measure_json_row(&frag_row, row_scratch);
    if page_is_empty || used + sep + frag_len + JSON_ELISION_RESERVE <= view_budget {
        let next_pin = (frag_end < total_pins).then_some(frag_end);
        Ok((frag_row, next_pin))
    } else {
        Err(cur_pin)
    }
}

/// Fixed worst-case CK9+JSON byte ceiling per finding token under bounded budgets (`CK15`).
/// Small enough that every `F`/`E`/`+` line stays `<= 512` bytes and request-independent.
const FINDING_LINES_TOKEN_CAP: usize = 380;
/// JSON-encoded byte caps per finding `id` / handle chunk when a single item must be split (`CK15`).
/// Bounded so the largest single fragment fits inside `MIN_VIEW_SHARE_BYTES` (`2,048` B).
const JSON_FINDING_ID_CHUNK_CAP: usize = 650;
const JSON_FINDING_HANDLE_CHUNK_CAP: usize = 650;
const JSON_FINDING_PACK_CAP: usize = 1_550;

fn resolve_alias_text_target(
    circuit: &Circuit,
    doc: &Doc,
    net_row: NetRow,
    cand: &str,
) -> Option<TextTarget> {
    circuit
        .net_labels(net_row)
        .iter()
        .copied()
        .find(|&lid| doc.label(lid).is_some_and(|l| l.text.as_ref() == cand))
        .map(TextTarget::LabelText)
}

enum FindingPiece<'a> {
    IdWhole(&'a str),
    IdFrag { text: &'a str, part: u32, of: u32 },
    HandleWhole(&'a str),
    HandleFrag { text: &'a str, part: u32, of: u32 },
}

fn build_finding_line_pieces<'a, S: AsRef<str>>(
    id: &'a str,
    handles: &'a [S],
    view_budget: usize,
) -> Vec<FindingPiece<'a>> {
    let mut pieces = Vec::with_capacity(1 + handles.len());
    if view_budget == usize::MAX
        || super::view::text::ck9_field_json_escaped_len(id) <= FINDING_LINES_TOKEN_CAP
    {
        pieces.push(FindingPiece::IdWhole(id));
    } else {
        let chunks = split_utf8_chunks(id, FINDING_LINES_TOKEN_CAP - 24);
        let tot = chunks.len() as u32;
        for (idx, chunk) in chunks.into_iter().enumerate() {
            pieces.push(FindingPiece::IdFrag {
                text: chunk,
                part: (idx + 1) as u32,
                of: tot,
            });
        }
    }

    for h in handles {
        let h = h.as_ref();
        if view_budget == usize::MAX
            || super::view::text::ck9_field_json_escaped_len(h) <= FINDING_LINES_TOKEN_CAP
        {
            pieces.push(FindingPiece::HandleWhole(h));
        } else {
            let chunks = split_utf8_chunks(h, FINDING_LINES_TOKEN_CAP - 24);
            let tot = chunks.len() as u32;
            for (idx, chunk) in chunks.into_iter().enumerate() {
                pieces.push(FindingPiece::HandleFrag {
                    text: chunk,
                    part: (idx + 1) as u32,
                    of: tot,
                });
            }
        }
    }
    pieces
}

fn push_finding_piece_ck9(out: &mut String, piece: &FindingPiece<'_>) {
    match *piece {
        FindingPiece::IdWhole(s) | FindingPiece::HandleWhole(s) => push_ck9_field(out, s),
        FindingPiece::IdFrag { text, part, of } => {
            let _ = write_ck9_quoted(out, text);
            let _ = write!(out, "+id({part}/{of})");
        }
        FindingPiece::HandleFrag { text, part, of } => {
            let _ = write_ck9_quoted(out, text);
            let _ = write!(out, "+part({part}/{of})");
        }
    }
}

/// Emits `F <id> <sev> <ev> [handles...]` or `E finding <added|cleared> <id> [handles...]` plus
/// `+` continuation lines without ever truncating `id` or any handle (`CK15`, `CINV7`).
fn emit_finding_lines_common(
    prefix_before_id: &str,
    suffix_after_id: &str,
    pieces: &[FindingPiece<'_>],
    start_sub: usize,
    view_budget: usize,
    acc: &mut LinesAccumulator,
) -> (bool, Option<usize>) {
    let mut line_buf = String::with_capacity(128);
    let mut cur_sub = start_sub;
    let mut started = false;
    let total = pieces.len();

    if cur_sub == 0 {
        // Check if the entire unsplit finding fits cleanly on one <= 512B line.
        line_buf.push_str(prefix_before_id);
        push_finding_piece_ck9(&mut line_buf, &pieces[0]);
        line_buf.push_str(suffix_after_id);
        let mut whole_fits_len = view_budget == usize::MAX || line_buf.len() <= 512;
        if whole_fits_len {
            for piece in &pieces[1..] {
                line_buf.push(' ');
                push_finding_piece_ck9(&mut line_buf, piece);
                if view_budget != usize::MAX && line_buf.len() > 512 {
                    whole_fits_len = false;
                    break;
                }
            }
        }
        if whole_fits_len && acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget) {
            acc.push(line_buf);
            return (true, None);
        }
        if whole_fits_len
            && acc.lines.len() > 2
            && (view_budget == usize::MAX
                || VIEW_WRAPPER_RESERVE
                    + 180
                    + ELISION_LINE_RESERVE
                    + line_buf.len().max(json_encoded_string_len(&line_buf))
                    <= view_budget)
        {
            return (false, Some(0));
        }

        // First line: prefix + pieces[0] + suffix_after_id, plus trailing pieces that fit.
        line_buf.clear();
        line_buf.push_str(prefix_before_id);
        push_finding_piece_ck9(&mut line_buf, &pieces[0]);
        line_buf.push_str(suffix_after_id);
        cur_sub = 1;
        while cur_sub < total {
            let before = line_buf.len();
            line_buf.push(' ');
            push_finding_piece_ck9(&mut line_buf, &pieces[cur_sub]);
            let over = view_budget != usize::MAX && line_buf.len() > 512;
            if over || !acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget) {
                line_buf.truncate(before);
                break;
            }
            cur_sub += 1;
        }
        if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
            || acc.lines.len() == 2
        {
            acc.push(line_buf.clone());
            started = true;
        } else {
            return (false, Some(0));
        }
    }

    while cur_sub < total {
        line_buf.clear();
        line_buf.push('+');
        let line_start = cur_sub;
        while cur_sub < total {
            let before = line_buf.len();
            line_buf.push(' ');
            push_finding_piece_ck9(&mut line_buf, &pieces[cur_sub]);
            let over = view_budget != usize::MAX && line_buf.len() > 512;
            if cur_sub > line_start
                && (over || !acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget))
            {
                line_buf.truncate(before);
                break;
            }
            cur_sub += 1;
        }
        if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
            || acc.lines.len() == 2
        {
            acc.push(line_buf.clone());
            started = true;
        } else {
            return (started, Some(line_start));
        }
    }

    (started, None)
}

#[derive(Clone)]
struct FindingJsonFrag {
    part: u32,
    of: u32,
    id: String,
    id_part: Option<u32>,
    id_of: Option<u32>,
    handles: Vec<String>,
    handle_part: Option<u32>,
    handle_of: Option<u32>,
}

fn build_finding_json_frags<Row: Serialize>(
    id: &str,
    handles: &[String],
    scratch: &mut Vec<u8>,
    mut make_probe: impl FnMut(
        String,
        Option<u32>,
        Option<u32>,
        Vec<String>,
        Option<u32>,
        Option<u32>,
    ) -> Row,
) -> Vec<FindingJsonFrag> {
    let id_chunks: Vec<&str> = if json_encoded_string_len(id) <= JSON_FINDING_ID_CHUNK_CAP {
        vec![id]
    } else {
        split_utf8_chunks(id, JSON_FINDING_ID_CHUNK_CAP)
    };
    let id_is_split = id_chunks.len() > 1;
    let id_of = id_is_split.then_some(id_chunks.len() as u32);
    let fixed_id = if id_is_split { "" } else { id };

    // Partition handles into whole-handle runs (packed up to `JSON_FINDING_PACK_CAP`) and
    // individually split UTF-8 chunks for oversized single handles.
    let mut handle_batches: Vec<(Vec<String>, Option<u32>, Option<u32>)> = Vec::new();
    let mut whole_run: Vec<String> = Vec::new();

    let mut flush_whole_run = |run: &mut Vec<String>,
                               out: &mut Vec<(Vec<String>, Option<u32>, Option<u32>)>,
                               scratch: &mut Vec<u8>| {
        if run.is_empty() {
            return;
        }
        let slices = partition_slice_fragments(
            run,
            JSON_FINDING_PACK_CAP,
            JSON_FINDING_PACK_CAP,
            scratch,
            |items, tot, _| {
                let _ = tot;
                make_probe(fixed_id.to_owned(), None, None, items, None, None)
            },
        );
        for (s, e) in slices {
            out.push((run[s..e].to_vec(), None, None));
        }
        run.clear();
    };

    for h in handles {
        if json_encoded_string_len(h) <= JSON_FINDING_HANDLE_CHUNK_CAP {
            whole_run.push(h.clone());
        } else {
            flush_whole_run(&mut whole_run, &mut handle_batches, scratch);
            let h_chunks = split_utf8_chunks(h, JSON_FINDING_HANDLE_CHUNK_CAP);
            let h_tot = h_chunks.len() as u32;
            for (idx, hc) in h_chunks.into_iter().enumerate() {
                handle_batches.push((vec![hc.to_owned()], Some((idx + 1) as u32), Some(h_tot)));
            }
        }
    }
    flush_whole_run(&mut whole_run, &mut handle_batches, scratch);

    let mut out = Vec::new();
    if id_is_split {
        for (idx, ic) in id_chunks.into_iter().enumerate() {
            out.push(FindingJsonFrag {
                part: 0,
                of: 0,
                id: ic.to_owned(),
                id_part: Some((idx + 1) as u32),
                id_of,
                handles: Vec::new(),
                handle_part: None,
                handle_of: None,
            });
        }
        for (hs, hp, ho) in handle_batches {
            out.push(FindingJsonFrag {
                part: 0,
                of: 0,
                id: String::new(),
                id_part: None,
                id_of: None,
                handles: hs,
                handle_part: hp,
                handle_of: ho,
            });
        }
    } else if handle_batches.is_empty() {
        out.push(FindingJsonFrag {
            part: 1,
            of: 1,
            id: id.to_owned(),
            id_part: None,
            id_of: None,
            handles: Vec::new(),
            handle_part: None,
            handle_of: None,
        });
    } else {
        for (hs, hp, ho) in handle_batches {
            out.push(FindingJsonFrag {
                part: 0,
                of: 0,
                id: id.to_owned(),
                id_part: None,
                id_of: None,
                handles: hs,
                handle_part: hp,
                handle_of: ho,
            });
        }
    }

    let tot = out.len() as u32;
    for (idx, f) in out.iter_mut().enumerate() {
        f.part = (idx + 1) as u32;
        f.of = tot;
    }
    out
}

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
        Some(num) => push_ck9_field(out, num),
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
    ctx: &ViewContext<'_>,
    net_row: NetRow,
    start_member_pos: usize,
    include_header: bool,
    args: &mut RenderArgs<'_>,
) -> RenderedView {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let view_budget = args.view_budget;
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

    match args.format {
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
                    let target = resolve_alias_text_target(circuit, doc, net_row, cand);
                    let (c_text, c_trunc) = fit_document_string(cand, target, field_budget);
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
                        net_rank: net_cd18_rank(circuit, net_row),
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
                    .map(|c| {
                        let target = resolve_alias_text_target(circuit, doc, net_row, c);
                        let (s, t) = fit_document_string(c, target, field_budget);
                        if let Some(tr) = t {
                            text_handles.push(TextTruncationJson::from_trunc("alias", &tr));
                        }
                        s
                    })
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
                let mut probe_base = NetRowJson {
                    kind: Cow::Borrowed("net"),
                    key: key_str.clone(),
                    part: Some(1),
                    of: Some(total_pins as u32),
                    name: name_str.clone(),
                    net_kind: Cow::Borrowed(kind_str),
                    pins: total_pins,
                    hub: is_hub,
                    ground_reference: is_ground_ref,
                    aliases: aliases.clone(),
                    members: Vec::new(),
                    text_handles: text_handles.clone(),
                };
                let frags = partition_slice_fragments(
                    &all_members,
                    base_cap,
                    base_cap,
                    args.row_scratch,
                    |items, total, is_first| {
                        probe_base.of = Some(total as u32);
                        if !is_first {
                            probe_base.aliases.clear();
                        } else {
                            probe_base.aliases = aliases.clone();
                        }
                        probe_base.members = items;
                        probe_base.clone()
                    },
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
                        net_rank: net_cd18_rank(circuit, net_row),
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

// ---------------------------------------------------------------------------
// 3. `focus` view
// ---------------------------------------------------------------------------

fn render_focus_view(
    ctx: &ViewContext<'_>,
    root: Entity,
    depth: u8,
    start_step: usize,
    start_sub: usize,
    args: &mut RenderArgs<'_>,
) -> RenderedView {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    let view_budget = args.view_budget;
    let rev = circuit.revision();

    let (steps, part_cnt, net_cnt) = collect_focus_steps(circuit, doc, symbols, root, depth);
    let total_steps = steps.len();
    let root_handle = root.typed_handle(circuit);
    let field_budget = compute_field_budget(view_budget, 8);

    match args.format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 focus: P part ... ; N net name key kind pins [hub] ; M members ; tokens after the tag are data"
                    .to_owned(),
            );
            let header_idx = acc.lines.len();
            let cont_suffix = if start_sub > 0 && start_step < total_steps {
                match steps[start_step] {
                    FocusStep::Part(pr) => format!(" continuing=part:{}", circuit.part_id(pr).0),
                    FocusStep::Net(_) => String::new(),
                }
            } else {
                String::new()
            };
            acc.push(format!(
                "= focus rev={rev} root={root_handle} depth={depth} parts={part_cnt} nets={net_cnt} shown={total_steps}{cont_suffix}"
            ));

            let mut cur = start_step;
            let mut cur_sub = start_sub;
            let mut shown = 0usize;
            let mut next_cursor: Option<(usize, usize)> = None;
            let mut line_buf = String::with_capacity(128);

            while cur < total_steps {
                match steps[cur] {
                    FocusStep::Part(pr) => {
                        let (started, stop_pin) = emit_part_step_lines(
                            ctx,
                            pr,
                            cur_sub,
                            field_budget,
                            view_budget,
                            &mut acc,
                        );
                        if started {
                            shown += 1;
                        }
                        if let Some(np) = stop_pin {
                            next_cursor = Some((cur, np));
                            break;
                        }
                        cur += 1;
                        cur_sub = 0;
                    }
                    FocusStep::Net(nr) => {
                        let pin_rows = circuit.net_pin_rows(nr);
                        let pin_count = pin_rows.len();
                        let is_hub = circuit.net_is_hub(nr);
                        let inline_cap = if is_hub {
                            0
                        } else {
                            pin_count.min(INLINE_MEMBER_LIMIT)
                        };

                        let mut m_idx = cur_sub.saturating_sub(usize::from(cur_sub > 0));
                        let mut step_started = false;
                        if cur_sub == 0 {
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
                            if !acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                                && acc.lines.len() > 2
                            {
                                next_cursor = Some((cur, 0));
                                break;
                            }
                            acc.push(line_buf.clone());
                            shown += 1;
                            step_started = true;
                        }

                        let mut stopped_mid = false;
                        while m_idx < inline_cap {
                            line_buf.clear();
                            line_buf.push('M');
                            let chunk_start = m_idx;
                            while m_idx < inline_cap {
                                let before = line_buf.len();
                                line_buf.push(' ');
                                format_member_pin_token(
                                    circuit,
                                    pin_rows[m_idx],
                                    field_budget,
                                    &mut line_buf,
                                );
                                let over_cap = view_budget != usize::MAX && line_buf.len() > 512;
                                if m_idx > chunk_start
                                    && (over_cap
                                        || !acc.fits_with_reserve(
                                            &line_buf,
                                            ELISION_LINE_RESERVE,
                                            view_budget,
                                        ))
                                {
                                    line_buf.truncate(before);
                                    break;
                                }
                                m_idx += 1;
                            }
                            if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                                || acc.lines.len() == 2
                            {
                                acc.push(line_buf.clone());
                                if !step_started {
                                    shown += 1;
                                    step_started = true;
                                }
                            } else {
                                next_cursor = Some((cur, chunk_start + 1));
                                stopped_mid = true;
                                break;
                            }
                        }
                        if stopped_mid {
                            break;
                        }
                        cur += 1;
                        cur_sub = 0;
                    }
                }
            }

            let updated_header = format!(
                "= focus rev={rev} root={root_handle} depth={depth} parts={part_cnt} nets={net_cnt} shown={shown}{cont_suffix}"
            );
            let diff = updated_header.len() as isize - acc.lines[header_idx].len() as isize;
            acc.text_bytes = (acc.text_bytes as isize + diff) as usize;
            acc.json_bytes = (acc.json_bytes as isize + diff) as usize;
            acc.lines[header_idx] = updated_header;

            let elided = next_cursor.map(|(step_p, sub_p)| {
                let remaining = total_steps.saturating_sub(step_p);
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Focus {
                        root: CursorEntity::from_entity(circuit, root),
                        depth,
                        step_pos: step_p as u32,
                        sub_pos: sub_p as u32,
                    },
                )
                .encode();
                acc.push(format!(
                    ". {remaining} more items; next focus cursor={cursor}"
                ));
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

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
            let mut cur_sub = start_sub;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total_steps {
                match steps[cur] {
                    FocusStep::Part(pr) => {
                        match fit_part_step_json(
                            circuit,
                            symbols,
                            pr,
                            cur_sub,
                            (used, view_budget, rows.is_empty()),
                            args.row_scratch,
                        ) {
                            Ok((part_row, next_pin)) => {
                                let sep = usize::from(!rows.is_empty());
                                let sz = measure_json_row(&part_row, args.row_scratch);
                                used += sep + sz;
                                rows.push(ViewRowJson::Focus(FocusRowJson::Part(part_row)));
                                if let Some(np) = next_pin {
                                    next_cursor = Some((cur, np));
                                    break;
                                }
                                cur += 1;
                                cur_sub = 0;
                            }
                            Err(stop_pin) => {
                                next_cursor = Some((cur, stop_pin));
                                break;
                            }
                        }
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
                        let aliases: Vec<String> = if cur_sub == 0 {
                            circuit
                                .net_candidate_names(nr)
                                .map(|c| {
                                    let target = resolve_alias_text_target(circuit, doc, nr, c);
                                    let (s, t) = fit_document_string(c, target, field_budget);
                                    if let Some(tr) = t {
                                        text_handles
                                            .push(TextTruncationJson::from_trunc("alias", &tr));
                                    }
                                    s
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let (all_members, members_truncated) = if is_hub {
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
                        let total_m = all_members.len();
                        let unsplit = FocusRowJson::Net {
                            kind: Cow::Borrowed("net"),
                            key: key_str.clone(),
                            part: None,
                            of: None,
                            name: name_str.clone(),
                            net_kind: Cow::Borrowed(kind_str),
                            pins: pin_count,
                            hub: is_hub,
                            ground_reference: is_ground_ref,
                            summary: summary.clone(),
                            aliases: aliases.clone(),
                            members: all_members.clone(),
                            members_truncated,
                            text_handles: text_handles.clone(),
                        };
                        let full_sz = measure_json_row(&unsplit, args.row_scratch);
                        let sep = usize::from(!rows.is_empty());

                        if cur_sub == 0
                            && (view_budget == usize::MAX
                                || used + sep + full_sz + JSON_ELISION_RESERVE <= view_budget)
                        {
                            used += sep + full_sz;
                            rows.push(ViewRowJson::Focus(unsplit));
                            cur += 1;
                            cur_sub = 0;
                            continue;
                        }
                        if cur_sub == 0
                            && !rows.is_empty()
                            && VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + full_sz <= view_budget
                        {
                            next_cursor = Some((cur, 0));
                            break;
                        }
                        if total_m == 0 {
                            if rows.is_empty() {
                                used += full_sz;
                                rows.push(ViewRowJson::Focus(unsplit));
                                cur += 1;
                                cur_sub = 0;
                                continue;
                            }
                            next_cursor = Some((cur, 0));
                            break;
                        }

                        let first_cap =
                            view_budget.saturating_sub(used + sep + JSON_ELISION_RESERVE);
                        let sub_cap =
                            view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE);
                        let frags = partition_slice_fragments(
                            &all_members,
                            sub_cap,
                            sub_cap,
                            args.row_scratch,
                            |items, tot, is_first| FocusRowJson::Net {
                                kind: Cow::Borrowed("net"),
                                key: key_str.clone(),
                                part: Some(1),
                                of: Some(tot as u32),
                                name: name_str.clone(),
                                net_kind: Cow::Borrowed(kind_str),
                                pins: pin_count,
                                hub: is_hub,
                                ground_reference: is_ground_ref,
                                summary: summary.clone(),
                                aliases: if is_first {
                                    aliases.clone()
                                } else {
                                    Vec::new()
                                },
                                members: items,
                                members_truncated,
                                text_handles: text_handles.clone(),
                            },
                        );
                        let frag_idx = frags
                            .iter()
                            .position(|&(s, _)| s == cur_sub)
                            .unwrap_or_else(|| {
                                frags
                                    .iter()
                                    .position(|&(s, e)| cur_sub >= s && cur_sub < e)
                                    .unwrap_or(0)
                            });
                        let (_, frag_end) = frags[frag_idx];
                        let frag_row = FocusRowJson::Net {
                            kind: Cow::Borrowed("net"),
                            key: key_str,
                            part: Some((frag_idx + 1) as u32),
                            of: Some(frags.len() as u32),
                            name: name_str,
                            net_kind: Cow::Borrowed(kind_str),
                            pins: pin_count,
                            hub: is_hub,
                            ground_reference: is_ground_ref,
                            summary,
                            aliases: if cur_sub == 0 { aliases } else { Vec::new() },
                            members: all_members[cur_sub..frag_end].to_vec(),
                            members_truncated,
                            text_handles,
                        };
                        let frag_sz = measure_json_row(&frag_row, args.row_scratch);
                        let _ = first_cap;
                        if rows.is_empty()
                            || used + sep + frag_sz + JSON_ELISION_RESERVE <= view_budget
                        {
                            used += sep + frag_sz;
                            rows.push(ViewRowJson::Focus(frag_row));
                            if frag_end < total_m {
                                next_cursor = Some((cur, frag_end));
                                break;
                            }
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            next_cursor = Some((cur, cur_sub));
                            break;
                        }
                    }
                }
            }

            let shown = rows.len();
            let elided = next_cursor.map(|(step_p, sub_p)| {
                let remaining = total_steps.saturating_sub(step_p);
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Focus {
                        root: CursorEntity::from_entity(circuit, root),
                        depth,
                        step_pos: step_p as u32,
                        sub_pos: sub_p as u32,
                    },
                )
                .encode();
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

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

fn render_since_view(
    circuit: &Circuit,
    journal: &Journal,
    findings: &[FindingItem],
    pos: (u64, usize, usize),
    args: &mut RenderArgs<'_>,
) -> Result<RenderedView, ViewError> {
    let (from_rev, start_event_pos, start_sub_pos) = pos;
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
            (requested, base, current),
            start_sub_pos,
            args,
        )),
        SinceView::Delta {
            from, to, events, ..
        } => Ok(render_since_delta(
            circuit,
            (from, to),
            events,
            (start_event_pos, start_sub_pos),
            args,
        )),
    }
}

fn render_since_truncated(
    circuit: &Circuit,
    findings: &[FindingItem],
    revs: (u64, u64, u64),
    start_item_pos: usize,
    args: &mut RenderArgs<'_>,
) -> RenderedView {
    let (requested, base, current) = revs;
    let msg = format!("history truncated at {base}");
    let sum = collect_summary(circuit, findings);
    let view_budget = args.view_budget;

    match args.format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 since: E event ... ; truncated falls back to summary ; tokens after the tag are data"
                    .to_owned(),
            );
            acc.push(format!(
                "= since rev={current} requested={requested} base={base} status=\"{msg}\""
            ));
            let next_pos = append_summary_lines_paged(
                &sum,
                circuit,
                start_item_pos,
                &mut acc,
                view_budget,
                false,
            );
            let elided = next_pos.map(|(rem, npos)| {
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: requested,
                        event_pos: 0,
                        sub_pos: npos as u32,
                    },
                )
                .encode();
                acc.push(format!(". {rem} more items; next since cursor={cursor}"));
                ElidedInfo {
                    count: rem,
                    next: cursor,
                }
            });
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
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = Vec::new();
            let mut used = VIEW_WRAPPER_RESERVE;
            if start_item_pos == 0 {
                let marker = ViewRowJson::Since(SinceRowJson::Truncated {
                    message: msg,
                    requested,
                    base,
                    current,
                });
                used += measure_json_row(&marker, args.row_scratch);
                rows.push(marker);
            }
            let next_pos = append_summary_json_paged(
                &sum,
                circuit,
                start_item_pos,
                &mut rows,
                &mut used,
                view_budget,
                args.row_scratch,
            );
            let elided = next_pos.map(|(rem, npos)| {
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: requested,
                        event_pos: 0,
                        sub_pos: npos as u32,
                    },
                )
                .encode();
                ElidedInfo {
                    count: rem,
                    next: cursor,
                }
            });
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
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

fn since_event_list_len(event: &JournalEvent) -> Option<usize> {
    match event {
        JournalEvent::Split { to, .. } => Some(to.len()),
        JournalEvent::Merge { from, .. } => Some(from.len()),
        JournalEvent::Finding { handles, .. } => Some(handles.len()),
        _ => None,
    }
}

fn emit_since_event_lines(
    circuit: &Circuit,
    event: &JournalEvent,
    start_sub: usize,
    field_budget: usize,
    view_budget: usize,
    acc: &mut LinesAccumulator,
) -> (bool, Option<usize>) {
    if let JournalEvent::Finding { added, id, handles } = event {
        let pieces = build_finding_line_pieces(id, handles, view_budget);
        let prefix = if *added {
            "E finding added "
        } else {
            "E finding cleared "
        };
        return emit_finding_lines_common(prefix, "", &pieces, start_sub, view_budget, acc);
    }

    let mut line_buf = String::with_capacity(128);
    if start_sub == 0 {
        format_since_event_line(circuit, event, field_budget, &mut line_buf);
        let fits_line = view_budget == usize::MAX || line_buf.len() <= 512;
        if fits_line && acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget) {
            acc.push(line_buf);
            return (true, None);
        }
        let fresh_fits = (view_budget == usize::MAX
            || VIEW_WRAPPER_RESERVE
                + 180
                + ELISION_LINE_RESERVE
                + line_buf.len().max(json_encoded_string_len(&line_buf))
                <= view_budget)
            && fits_line;
        if acc.lines.len() > 2 && fresh_fits {
            return (false, Some(0));
        }
        if since_event_list_len(event).is_none() {
            if acc.lines.len() == 2
                || acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
            {
                acc.push(line_buf);
                return (true, None);
            }
            return (false, Some(0));
        }
    }

    let mut cur_sub = start_sub;
    let mut started = false;
    match event {
        JournalEvent::Split { from, to } => {
            if to.is_empty() {
                format_since_event_line(circuit, event, field_budget, &mut line_buf);
                if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                    || acc.lines.len() == 2
                {
                    acc.push(line_buf);
                    return (true, None);
                }
                return (false, Some(0));
            }
            while cur_sub < to.len() {
                line_buf.clear();
                if cur_sub == 0 && start_sub == 0 && !started {
                    line_buf.push_str("E split ");
                    push_endpoint_budgeted(circuit, from, field_budget, &mut line_buf);
                    line_buf.push_str(" ->");
                } else {
                    line_buf.push('+');
                }
                let s = cur_sub;
                while cur_sub < to.len() {
                    let before = line_buf.len();
                    line_buf.push(' ');
                    push_endpoint_budgeted(circuit, &to[cur_sub], field_budget, &mut line_buf);
                    let over = view_budget != usize::MAX && line_buf.len() > 512;
                    if cur_sub > s
                        && (over
                            || !acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget))
                    {
                        line_buf.truncate(before);
                        break;
                    }
                    cur_sub += 1;
                }
                if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                    || acc.lines.len() == 2
                {
                    acc.push(line_buf.clone());
                    started = true;
                } else {
                    return (started, Some(s));
                }
            }
            (started, None)
        }
        JournalEvent::Merge { from, to } => {
            if from.is_empty() {
                format_since_event_line(circuit, event, field_budget, &mut line_buf);
                if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                    || acc.lines.len() == 2
                {
                    acc.push(line_buf);
                    return (true, None);
                }
                return (false, Some(0));
            }
            while cur_sub < from.len() {
                line_buf.clear();
                if cur_sub == 0 && start_sub == 0 && !started {
                    line_buf.push_str("E merge");
                } else {
                    line_buf.push('+');
                }
                let s = cur_sub;
                while cur_sub < from.len() {
                    let before = line_buf.len();
                    line_buf.push(' ');
                    push_endpoint_budgeted(circuit, &from[cur_sub], field_budget, &mut line_buf);
                    if cur_sub + 1 == from.len() {
                        line_buf.push_str(" -> ");
                        push_endpoint_budgeted(circuit, to, field_budget, &mut line_buf);
                    }
                    let over = view_budget != usize::MAX && line_buf.len() > 512;
                    if cur_sub > s
                        && (over
                            || !acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget))
                    {
                        line_buf.truncate(before);
                        break;
                    }
                    cur_sub += 1;
                }
                if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                    || acc.lines.len() == 2
                {
                    acc.push(line_buf.clone());
                    started = true;
                } else {
                    return (started, Some(s));
                }
            }
            (started, None)
        }
        _ => (false, Some(start_sub)),
    }
}

fn render_since_delta(
    circuit: &Circuit,
    rev_range: (u64, u64),
    events: &[JournalEvent],
    pos: (usize, usize),
    args: &mut RenderArgs<'_>,
) -> RenderedView {
    let (from, to) = rev_range;
    let (start_event_pos, start_sub_pos) = pos;
    let view_budget = args.view_budget;
    let total_events = events.len();
    let field_budget = compute_field_budget(view_budget, 6);

    match args.format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push("# lines/1 since: E kind ... ; tokens after the tag are data".to_owned());
            let header_idx = acc.lines.len();
            let cont_suffix = if start_sub_pos > 0 {
                " continuing=since"
            } else {
                ""
            };
            acc.push(format!(
                "= since rev={to} from={from} to={to} events={total_events} shown={total_events}{cont_suffix}"
            ));

            let mut cur = start_event_pos;
            let mut cur_sub = start_sub_pos;
            let mut shown = 0usize;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total_events {
                let (started, stop_sub) = emit_since_event_lines(
                    circuit,
                    &events[cur],
                    cur_sub,
                    field_budget,
                    view_budget,
                    &mut acc,
                );
                if started {
                    shown += 1;
                }
                if let Some(ns) = stop_sub {
                    next_cursor = Some((cur, ns));
                    break;
                }
                cur += 1;
                cur_sub = 0;
            }

            let updated_header = format!(
                "= since rev={to} from={from} to={to} events={total_events} shown={shown}{cont_suffix}"
            );
            let diff = updated_header.len() as isize - acc.lines[header_idx].len() as isize;
            acc.text_bytes = (acc.text_bytes as isize + diff) as usize;
            acc.json_bytes = (acc.json_bytes as isize + diff) as usize;
            acc.lines[header_idx] = updated_header;

            let elided = next_cursor.map(|(ev_p, sub_p)| {
                let remaining = total_events.saturating_sub(ev_p);
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: from,
                        event_pos: ev_p as u32,
                        sub_pos: sub_p as u32,
                    },
                )
                .encode();
                acc.push(format!(
                    ". {remaining} more events; next since cursor={cursor}"
                ));
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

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
            let mut cur_sub = start_sub_pos;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total_events {
                let row = event_to_json(circuit, &events[cur], field_budget);
                let full_sz = measure_json_row(&row, args.row_scratch);
                let sep = usize::from(!rows.is_empty());
                if cur_sub == 0
                    && (view_budget == usize::MAX
                        || used + sep + full_sz + JSON_ELISION_RESERVE <= view_budget)
                {
                    used += sep + full_sz;
                    rows.push(ViewRowJson::Since(row));
                    cur += 1;
                    cur_sub = 0;
                    continue;
                }
                if cur_sub == 0
                    && !rows.is_empty()
                    && VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + full_sz <= view_budget
                {
                    next_cursor = Some((cur, 0));
                    break;
                }

                // Fragment list-bearing events (`Split`, `Merge`, `Finding`).
                let sub_cap =
                    view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE);
                let key_str = format!("since:{from}:{cur}");
                match row {
                    SinceRowJson::Split {
                        from: ep_from,
                        to: ep_to,
                        text_handles,
                        ..
                    } if !ep_to.is_empty() => {
                        let frags = partition_slice_fragments(
                            &ep_to,
                            sub_cap,
                            sub_cap,
                            args.row_scratch,
                            |items, tot, _| SinceRowJson::Split {
                                key: Some(key_str.clone()),
                                part: Some(1),
                                of: Some(tot as u32),
                                from: ep_from.clone(),
                                to: items,
                                text_handles: text_handles.clone(),
                            },
                        );
                        let frag_idx = frags
                            .iter()
                            .position(|&(s, _)| s == cur_sub)
                            .unwrap_or_else(|| {
                                frags
                                    .iter()
                                    .position(|&(s, e)| cur_sub >= s && cur_sub < e)
                                    .unwrap_or(0)
                            });
                        let (_, end) = frags[frag_idx];
                        let frag_row = SinceRowJson::Split {
                            key: Some(key_str),
                            part: Some((frag_idx + 1) as u32),
                            of: Some(frags.len() as u32),
                            from: ep_from,
                            to: ep_to[cur_sub..end].to_vec(),
                            text_handles,
                        };
                        let sz = measure_json_row(&frag_row, args.row_scratch);
                        if rows.is_empty() || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                        {
                            used += sep + sz;
                            rows.push(ViewRowJson::Since(frag_row));
                            if end < ep_to.len() {
                                next_cursor = Some((cur, end));
                                break;
                            }
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            next_cursor = Some((cur, cur_sub));
                            break;
                        }
                    }
                    SinceRowJson::Merge {
                        from: ep_from,
                        to: ep_to,
                        text_handles,
                        ..
                    } if !ep_from.is_empty() => {
                        let frags = partition_slice_fragments(
                            &ep_from,
                            sub_cap,
                            sub_cap,
                            args.row_scratch,
                            |items, tot, _| SinceRowJson::Merge {
                                key: Some(key_str.clone()),
                                part: Some(1),
                                of: Some(tot as u32),
                                from: items,
                                to: ep_to.clone(),
                                text_handles: text_handles.clone(),
                            },
                        );
                        let frag_idx = frags
                            .iter()
                            .position(|&(s, _)| s == cur_sub)
                            .unwrap_or_else(|| {
                                frags
                                    .iter()
                                    .position(|&(s, e)| cur_sub >= s && cur_sub < e)
                                    .unwrap_or(0)
                            });
                        let (_, end) = frags[frag_idx];
                        let frag_row = SinceRowJson::Merge {
                            key: Some(key_str),
                            part: Some((frag_idx + 1) as u32),
                            of: Some(frags.len() as u32),
                            from: ep_from[cur_sub..end].to_vec(),
                            to: ep_to,
                            text_handles,
                        };
                        let sz = measure_json_row(&frag_row, args.row_scratch);
                        if rows.is_empty() || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                        {
                            used += sep + sz;
                            rows.push(ViewRowJson::Since(frag_row));
                            if end < ep_from.len() {
                                next_cursor = Some((cur, end));
                                break;
                            }
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            next_cursor = Some((cur, cur_sub));
                            break;
                        }
                    }
                    SinceRowJson::Finding {
                        added, id, handles, ..
                    } => {
                        let frags = build_finding_json_frags(
                            &id,
                            &handles,
                            args.row_scratch,
                            |fid, ip, io, hs, hp, ho| SinceRowJson::Finding {
                                added,
                                key: Some(key_str.clone()),
                                part: Some(1),
                                of: Some(1),
                                id: fid,
                                id_part: ip,
                                id_of: io,
                                handles: hs,
                                handle_part: hp,
                                handle_of: ho,
                            },
                        );
                        let frag = &frags[cur_sub.min(frags.len().saturating_sub(1))];
                        let frag_row = SinceRowJson::Finding {
                            added,
                            key: Some(key_str),
                            part: Some(frag.part),
                            of: Some(frag.of),
                            id: frag.id.clone(),
                            id_part: frag.id_part,
                            id_of: frag.id_of,
                            handles: frag.handles.clone(),
                            handle_part: frag.handle_part,
                            handle_of: frag.handle_of,
                        };
                        let sz = measure_json_row(&frag_row, args.row_scratch);
                        if rows.is_empty() || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                        {
                            used += sep + sz;
                            rows.push(ViewRowJson::Since(frag_row));
                            if cur_sub + 1 < frags.len() {
                                next_cursor = Some((cur, cur_sub + 1));
                                break;
                            }
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            next_cursor = Some((cur, cur_sub));
                            break;
                        }
                    }
                    other => {
                        if rows.is_empty() {
                            used += full_sz;
                            rows.push(ViewRowJson::Since(other));
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            next_cursor = Some((cur, 0));
                            break;
                        }
                    }
                }
            }

            let shown = rows.len();
            let elided = next_cursor.map(|(ev_p, sub_p)| {
                let remaining = total_events.saturating_sub(ev_p);
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Since {
                        from_rev: from,
                        event_pos: ev_p as u32,
                        sub_pos: sub_p as u32,
                    },
                )
                .encode();
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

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

fn render_findings_view(
    circuit: &Circuit,
    findings: &[FindingItem],
    filter: (Option<u8>, Option<Entity>),
    pos: (usize, usize),
    args: &mut RenderArgs<'_>,
) -> RenderedView {
    let (tier, handle) = filter;
    let (start_pos, start_sub) = pos;
    let view_budget = args.view_budget;
    let rev = circuit.revision();
    let filtered = collect_filtered_findings(circuit, findings, tier, handle);
    let total = filtered.len();

    match args.format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 findings: F id severity evidence handles ... ; tokens after the tag are data"
                    .to_owned(),
            );
            let header_idx = acc.lines.len();
            let cont_suffix = if start_sub > 0 {
                " continuing=finding"
            } else {
                ""
            };
            acc.push(format!(
                "= findings rev={rev} total={total} shown={total}{cont_suffix}"
            ));

            let mut cur = start_pos;
            let mut cur_sub = start_sub;
            let mut shown = 0usize;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total {
                let f = filtered[cur];
                let pieces = build_finding_line_pieces(&f.id, &f.handles, view_budget);
                let suffix = format!(" {} {}", f.severity.as_str(), evidence_tier_str(f.evidence));
                let (started, stop_sub) = emit_finding_lines_common(
                    "F ",
                    &suffix,
                    &pieces,
                    cur_sub,
                    view_budget,
                    &mut acc,
                );
                if started {
                    shown += 1;
                }
                if let Some(ns) = stop_sub {
                    next_cursor = Some((cur, ns));
                    break;
                }
                cur += 1;
                cur_sub = 0;
            }

            let updated_header =
                format!("= findings rev={rev} total={total} shown={shown}{cont_suffix}");
            let diff = updated_header.len() as isize - acc.lines[header_idx].len() as isize;
            acc.text_bytes = (acc.text_bytes as isize + diff) as usize;
            acc.json_bytes = (acc.json_bytes as isize + diff) as usize;
            acc.lines[header_idx] = updated_header;

            let elided = next_cursor.map(|(fp, sp)| {
                let remaining = total.saturating_sub(fp);
                let cursor = make_findings_cursor(circuit, tier, handle, fp, sp);
                acc.push(format!(
                    ". {remaining} more findings; next findings cursor={cursor}"
                ));
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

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
            let mut cur_sub = start_sub;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total {
                let f = filtered[cur];
                let ev_str = evidence_tier_str(f.evidence).to_owned();
                let unsplit = FindingRowJson {
                    kind: Cow::Borrowed("finding"),
                    key: None,
                    part: None,
                    of: None,
                    id: f.id.clone(),
                    id_part: None,
                    id_of: None,
                    tier: f.tier,
                    severity: f.severity,
                    evidence: ev_str.clone(),
                    handles: f.handles.clone(),
                    handle_part: None,
                    handle_of: None,
                };
                let full_sz = measure_json_row(&unsplit, args.row_scratch);
                let sep = usize::from(!rows.is_empty());

                if cur_sub == 0
                    && (view_budget == usize::MAX
                        || used + sep + full_sz + JSON_ELISION_RESERVE <= view_budget)
                {
                    used += sep + full_sz;
                    rows.push(ViewRowJson::Finding(unsplit));
                    cur += 1;
                    cur_sub = 0;
                    continue;
                }
                if cur_sub == 0
                    && !rows.is_empty()
                    && VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE + full_sz <= view_budget
                {
                    next_cursor = Some((cur, 0));
                    break;
                }

                let key_str = format!("finding:{cur}");
                let frags = build_finding_json_frags(
                    &f.id,
                    &f.handles,
                    args.row_scratch,
                    |fid, ip, io, hs, hp, ho| FindingRowJson {
                        kind: Cow::Borrowed("finding"),
                        key: Some(key_str.clone()),
                        part: Some(1),
                        of: Some(1),
                        id: fid,
                        id_part: ip,
                        id_of: io,
                        tier: f.tier,
                        severity: f.severity,
                        evidence: ev_str.clone(),
                        handles: hs,
                        handle_part: hp,
                        handle_of: ho,
                    },
                );
                let frag = &frags[cur_sub.min(frags.len().saturating_sub(1))];
                let frag_row = FindingRowJson {
                    kind: Cow::Borrowed("finding"),
                    key: Some(key_str),
                    part: Some(frag.part),
                    of: Some(frag.of),
                    id: frag.id.clone(),
                    id_part: frag.id_part,
                    id_of: frag.id_of,
                    tier: f.tier,
                    severity: f.severity,
                    evidence: ev_str,
                    handles: frag.handles.clone(),
                    handle_part: frag.handle_part,
                    handle_of: frag.handle_of,
                };
                let frag_sz = measure_json_row(&frag_row, args.row_scratch);
                if rows.is_empty() || used + sep + frag_sz + JSON_ELISION_RESERVE <= view_budget {
                    used += sep + frag_sz;
                    rows.push(ViewRowJson::Finding(frag_row));
                    if cur_sub + 1 < frags.len() {
                        next_cursor = Some((cur, cur_sub + 1));
                        break;
                    }
                    cur += 1;
                    cur_sub = 0;
                } else {
                    next_cursor = Some((cur, cur_sub));
                    break;
                }
            }
            let shown = rows.len();
            let elided = next_cursor.map(|(fp, sp)| {
                let remaining = total.saturating_sub(fp);
                let cursor = make_findings_cursor(circuit, tier, handle, fp, sp);
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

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
    start_sub: usize,
    args: &mut RenderArgs<'_>,
) -> RenderedView {
    let circuit = ctx.circuit;
    let doc = ctx.doc;
    let symbols = ctx.symbols;
    let view_budget = args.view_budget;
    let rev = circuit.revision();

    let (found, hops, steps) = shortest_non_hub_path(circuit, doc, symbols, from, to);
    let total_steps = steps.len();
    let from_h = from.typed_handle(circuit);
    let to_h = to.typed_handle(circuit);
    let field_budget = compute_field_budget(view_budget, 8);

    match args.format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 path: P part ... ; N net name key kind pins ; tokens after the tag are data"
                    .to_owned(),
            );
            let header_idx = acc.lines.len();
            let cont_suffix = if start_sub > 0 && start_step < total_steps {
                match steps[start_step] {
                    GraphNode::Part(pr) => format!(" continuing=part:{}", circuit.part_id(pr).0),
                    GraphNode::Net(_) => String::new(),
                }
            } else {
                String::new()
            };
            acc.push(format!(
                "= path rev={rev} found={found} hops={hops} steps={total_steps} shown={total_steps} from={from_h} to={to_h}{cont_suffix}"
            ));

            let mut line_buf = String::with_capacity(128);
            let mut cur = start_step;
            let mut cur_sub = start_sub;
            let mut shown = 0usize;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total_steps {
                match steps[cur] {
                    GraphNode::Part(pr) => {
                        let (started, stop_pin) = emit_part_step_lines(
                            ctx,
                            pr,
                            cur_sub,
                            field_budget,
                            view_budget,
                            &mut acc,
                        );
                        if started {
                            shown += 1;
                        }
                        if let Some(np) = stop_pin {
                            next_cursor = Some((cur, np));
                            break;
                        }
                        cur += 1;
                        cur_sub = 0;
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
                        if acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
                            || acc.lines.len() == 2
                        {
                            acc.push(line_buf.clone());
                            shown += 1;
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            next_cursor = Some((cur, 0));
                            break;
                        }
                    }
                }
            }

            let updated_header = format!(
                "= path rev={rev} found={found} hops={hops} steps={total_steps} shown={shown} from={from_h} to={to_h}{cont_suffix}"
            );
            let diff = updated_header.len() as isize - acc.lines[header_idx].len() as isize;
            acc.text_bytes = (acc.text_bytes as isize + diff) as usize;
            acc.json_bytes = (acc.json_bytes as isize + diff) as usize;
            acc.lines[header_idx] = updated_header;

            let elided = next_cursor.map(|(sp, subp)| {
                let remaining = total_steps.saturating_sub(sp);
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Path {
                        from: CursorEntity::from_entity(circuit, from),
                        to: CursorEntity::from_entity(circuit, to),
                        step_pos: sp as u32,
                        sub_pos: subp as u32,
                    },
                )
                .encode();
                acc.push(format!(
                    ". {remaining} more steps; next path cursor={cursor}"
                ));
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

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
            let mut cur_sub = start_sub;
            let mut next_cursor: Option<(usize, usize)> = None;

            while cur < total_steps {
                match steps[cur] {
                    GraphNode::Part(pr) => {
                        match fit_part_step_json(
                            circuit,
                            symbols,
                            pr,
                            cur_sub,
                            (used, view_budget, rows.is_empty()),
                            args.row_scratch,
                        ) {
                            Ok((part_row, next_pin)) => {
                                let sep = usize::from(!rows.is_empty());
                                let sz = measure_json_row(&part_row, args.row_scratch);
                                used += sep + sz;
                                rows.push(ViewRowJson::Path(PathStepJson::Part(part_row)));
                                if let Some(np) = next_pin {
                                    next_cursor = Some((cur, np));
                                    break;
                                }
                                cur += 1;
                                cur_sub = 0;
                            }
                            Err(stop_pin) => {
                                next_cursor = Some((cur, stop_pin));
                                break;
                            }
                        }
                    }
                    GraphNode::Net(nr) => {
                        let step_json = PathStepJson::Net {
                            kind: Cow::Borrowed("net"),
                            key: format_net_key_bounded(circuit, nr, field_budget).0,
                            name: fit_net_display_for_json(circuit, nr, field_budget).0,
                            net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
                            pins: circuit.net_pins(nr).len(),
                            hub: circuit.net_is_hub(nr),
                        };
                        let sz = measure_json_row(&step_json, args.row_scratch);
                        let sep = usize::from(!rows.is_empty());
                        if rows.is_empty()
                            || view_budget == usize::MAX
                            || used + sep + sz + JSON_ELISION_RESERVE <= view_budget
                        {
                            used += sep + sz;
                            rows.push(ViewRowJson::Path(step_json));
                            cur += 1;
                            cur_sub = 0;
                        } else {
                            next_cursor = Some((cur, 0));
                            break;
                        }
                    }
                }
            }
            let shown = rows.len();
            let elided = next_cursor.map(|(sp, subp)| {
                let remaining = total_steps.saturating_sub(sp);
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Path {
                        from: CursorEntity::from_entity(circuit, from),
                        to: CursorEntity::from_entity(circuit, to),
                        step_pos: sp as u32,
                        sub_pos: subp as u32,
                    },
                )
                .encode();
                ElidedInfo {
                    count: remaining,
                    next: cursor,
                }
            });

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
    start_step: usize,
    args: &mut RenderArgs<'_>,
) -> RenderedView {
    let view_budget = args.view_budget;
    let rev = circuit.revision();
    let field_budget = compute_field_budget(view_budget, 6);

    let bound_entity_handle = |ent: Entity| -> String {
        match ent {
            Entity::Net(nr) => format_net_key_bounded(circuit, nr, field_budget).0,
            other => other.typed_handle(circuit),
        }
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
                bound_entity_handle(Entity::Pin(*pin)),
                bound_entity_handle(Entity::Net(*target_net)),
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
                bound_entity_handle(*a),
                bound_entity_handle(*b),
                nets,
            )
        }
    };

    let make_check_cursor = |next_pos: usize| -> String {
        let target = match resolved {
            ResolvedCheck::PinOnNet {
                pin, target_net, ..
            } => CursorTarget::CheckPinOnNet {
                part: circuit.pin_part_id(*pin),
                pin: circuit.pin_index(*pin),
                net_rank: net_cd18_rank(circuit, *target_net),
                step_pos: next_pos as u32,
            },
            ResolvedCheck::ShareNet { a, b, .. } => CursorTarget::CheckShareNet {
                a: CursorEntity::from_entity(circuit, *a),
                b: CursorEntity::from_entity(circuit, *b),
                step_pos: next_pos as u32,
            },
        };
        CursorPayload::new(circuit, target).encode()
    };

    let total_ev = ev_nets.len();

    match args.format {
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
            let mut cur = start_step;
            let mut shown = 0usize;
            while cur < total_ev {
                let (_, nr) = ev_nets[cur];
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
                if shown == 0 || acc.fits_with_reserve(&n_buf, ELISION_LINE_RESERVE, view_budget) {
                    acc.push(n_buf.clone());
                    shown += 1;
                    cur += 1;
                } else {
                    break;
                }
            }
            let elided = if cur < total_ev {
                let remaining = total_ev - cur;
                let cursor = make_check_cursor(cur);
                acc.push(format!(
                    ". {remaining} more nets; next check cursor={cursor}"
                ));
                Some(ElidedInfo {
                    count: remaining,
                    next: cursor,
                })
            } else {
                None
            };
            RenderedView {
                view: "check".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    matched: Some(usize::from(matched)),
                    nets: Some(total_ev),
                    shown: Some(shown),
                    ..ViewCountsJson::default()
                },
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let all_ev: Vec<CheckNetEvidenceJson> = ev_nets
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
            let base_cap = view_budget.saturating_sub(VIEW_WRAPPER_RESERVE + JSON_ELISION_RESERVE);
            let check_key = format!("check:{mode}:{left_h}:{right_h}");
            let (slice_end, key_opt, part_num, of_num) = if total_ev == 0 {
                (0, None, None, None)
            } else if view_budget == usize::MAX {
                (total_ev, None, None, None)
            } else {
                let frags = partition_slice_fragments(
                    &all_ev,
                    base_cap,
                    base_cap,
                    args.row_scratch,
                    |items, tot, _| CheckRowJson {
                        kind: Cow::Borrowed("check"),
                        key: Some(check_key.clone()),
                        part: Some(1),
                        of: Some(tot as u32),
                        mode: Cow::Borrowed(mode),
                        matched,
                        left: left_h.clone(),
                        right: right_h.clone(),
                        evidence_nets: items,
                    },
                );
                if frags.len() <= 1 && start_step == 0 {
                    (total_ev, None, None, None)
                } else {
                    let frag_idx = frags
                        .iter()
                        .position(|&(s, _)| s == start_step)
                        .unwrap_or_else(|| {
                            frags
                                .iter()
                                .position(|&(s, e)| start_step >= s && start_step < e)
                                .unwrap_or(0)
                        });
                    let (_, end) = frags[frag_idx];
                    (
                        end,
                        Some(check_key),
                        Some((frag_idx + 1) as u32),
                        Some(frags.len() as u32),
                    )
                }
            };
            let ev_slice = if start_step < total_ev {
                all_ev[start_step..slice_end].to_vec()
            } else {
                Vec::new()
            };
            let shown_nets = ev_slice.len();
            let row = CheckRowJson {
                kind: Cow::Borrowed("check"),
                key: key_opt,
                part: part_num,
                of: of_num,
                mode: Cow::Borrowed(mode),
                matched,
                left: left_h,
                right: right_h,
                evidence_nets: ev_slice,
            };
            let elided = if slice_end < total_ev {
                let remaining = total_ev - slice_end;
                Some(ElidedInfo {
                    count: remaining,
                    next: make_check_cursor(slice_end),
                })
            } else {
                None
            };
            RenderedView {
                view: "check".to_owned(),
                revision: rev,
                counts: ViewCountsJson {
                    matched: Some(usize::from(matched)),
                    nets: Some(total_ev),
                    shown: Some(shown_nets),
                    ..ViewCountsJson::default()
                },
                elided,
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
    item_pos: usize,
    args: &mut RenderArgs<'_>,
) -> RenderedView {
    let view_budget = args.view_budget;
    let rev = circuit.revision();
    let sum = collect_summary(circuit, findings);

    match args.format {
        Format::Lines => {
            let mut acc = LinesAccumulator::new(VIEW_WRAPPER_RESERVE);
            acc.push(
                "# lines/1 summary: N name key kind pins [hub] ; F tier count ; tokens after the tag are data"
                    .to_owned(),
            );
            let next_pos =
                append_summary_lines_paged(&sum, circuit, item_pos, &mut acc, view_budget, true);
            let elided = next_pos.map(|(rem, npos)| {
                let cursor = CursorPayload::new(
                    circuit,
                    CursorTarget::Summary {
                        item_pos: npos as u32,
                    },
                )
                .encode();
                acc.push(format!(". {rem} more items; next summary cursor={cursor}"));
                ElidedInfo {
                    count: rem,
                    next: cursor,
                }
            });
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
                elided,
                lines: Some(acc.lines),
                rows: None,
            }
        }
        Format::Json => {
            let mut rows = Vec::new();
            let mut used = VIEW_WRAPPER_RESERVE;
            let next_pos = append_summary_json_paged(
                &sum,
                circuit,
                item_pos,
                &mut rows,
                &mut used,
                view_budget,
                args.row_scratch,
            );
            let elided = next_pos.map(|(rem, npos)| ElidedInfo {
                count: rem,
                next: CursorPayload::new(
                    circuit,
                    CursorTarget::Summary {
                        item_pos: npos as u32,
                    },
                )
                .encode(),
            });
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
                elided,
                lines: None,
                rows: Some(rows),
            }
        }
    }
}

enum SummaryEntry {
    Rail(NetRow),
    TopNet(NetRow),
    TierCount(u8, usize),
    FindingSummary,
}

fn collect_summary_entries(sum: &SummaryData, format: Format) -> Vec<SummaryEntry> {
    let mut entries = Vec::with_capacity(sum.rails.len() + sum.top_non_hub_nets.len() + 4);
    for &nr in &sum.rails {
        entries.push(SummaryEntry::Rail(nr));
    }
    for &nr in &sum.top_non_hub_nets {
        entries.push(SummaryEntry::TopNet(nr));
    }
    match format {
        Format::Lines => {
            for (tier, count) in [
                (0u8, sum.finding_counts.tier0),
                (1, sum.finding_counts.tier1),
                (2, sum.finding_counts.tier2),
                (3, sum.finding_counts.tier3),
            ] {
                entries.push(SummaryEntry::TierCount(tier, count));
            }
        }
        Format::Json => {
            entries.push(SummaryEntry::FindingSummary);
        }
    }
    entries
}

fn format_summary_net_line(
    circuit: &Circuit,
    nr: NetRow,
    field_budget: usize,
    is_rail: bool,
    out: &mut String,
) {
    out.clear();
    out.push_str("N ");
    format_net_name_budgeted(circuit, nr, field_budget, out);
    out.push(' ');
    out.push_str(&format_net_key_bounded(circuit, nr, field_budget).0);
    let _ = write!(
        out,
        " {} {}",
        net_kind_str(circuit.net_kind(nr)),
        circuit.net_pins(nr).len()
    );
    if is_rail && circuit.net_is_hub(nr) {
        out.push_str(" hub");
    }
}

fn append_summary_lines_paged(
    sum: &SummaryData,
    circuit: &Circuit,
    item_pos: usize,
    acc: &mut LinesAccumulator,
    view_budget: usize,
    emit_header: bool,
) -> Option<(usize, usize)> {
    let rev = circuit.revision();
    let field_budget = compute_field_budget(view_budget, 6);
    if emit_header {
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
    }

    let entries = collect_summary_entries(sum, Format::Lines);
    let total = entries.len();
    let mut line_buf = String::with_capacity(96);
    let mut cur = item_pos.min(total);
    let mut emitted_here = 0usize;

    while cur < total {
        match entries[cur] {
            SummaryEntry::Rail(nr) => {
                format_summary_net_line(circuit, nr, field_budget, true, &mut line_buf);
            }
            SummaryEntry::TopNet(nr) => {
                format_summary_net_line(circuit, nr, field_budget, false, &mut line_buf);
            }
            SummaryEntry::TierCount(tier, count) => {
                line_buf.clear();
                let _ = write!(line_buf, "F tier{tier} info declared {count}");
            }
            SummaryEntry::FindingSummary => unreachable!("Lines uses TierCount entries"),
        }
        if emitted_here == 0 || acc.fits_with_reserve(&line_buf, ELISION_LINE_RESERVE, view_budget)
        {
            acc.push(line_buf.clone());
            emitted_here += 1;
            cur += 1;
        } else {
            return Some((total - cur, cur));
        }
    }
    None
}

fn append_summary_json_paged(
    sum: &SummaryData,
    circuit: &Circuit,
    item_pos: usize,
    rows: &mut Vec<ViewRowJson>,
    used: &mut usize,
    view_budget: usize,
    row_scratch: &mut Vec<u8>,
) -> Option<(usize, usize)> {
    let field_budget = compute_field_budget(view_budget, 6);
    let entries = collect_summary_entries(sum, Format::Json);
    let total = entries.len();
    let mut cur = item_pos.min(total);

    while cur < total {
        let row = match entries[cur] {
            SummaryEntry::Rail(nr) => SummaryRowJson::Rail {
                name: fit_net_display_for_json(circuit, nr, field_budget).0,
                key: format_net_key_bounded(circuit, nr, field_budget).0,
                net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
                pins: circuit.net_pins(nr).len(),
                hub: circuit.net_is_hub(nr),
                ground_reference: circuit.net_is_ground_reference(nr),
            },
            SummaryEntry::TopNet(nr) => SummaryRowJson::TopNet {
                name: fit_net_display_for_json(circuit, nr, field_budget).0,
                key: format_net_key_bounded(circuit, nr, field_budget).0,
                net_kind: Cow::Borrowed(net_kind_str(circuit.net_kind(nr))),
                pins: circuit.net_pins(nr).len(),
                hub: false,
            },
            SummaryEntry::FindingSummary => SummaryRowJson::FindingSummary {
                tier0: sum.finding_counts.tier0,
                tier1: sum.finding_counts.tier1,
                tier2: sum.finding_counts.tier2,
                tier3: sum.finding_counts.tier3,
                total: sum.finding_counts.total(),
            },
            SummaryEntry::TierCount(..) => unreachable!("Json uses FindingSummary entry"),
        };
        let sz = measure_json_row(&row, row_scratch);
        let sep = usize::from(!rows.is_empty());
        if rows.is_empty()
            || view_budget == usize::MAX
            || *used + sep + sz + JSON_ELISION_RESERVE <= view_budget
        {
            *used += sep + sz;
            rows.push(ViewRowJson::Summary(row));
            cur += 1;
        } else {
            return Some((total - cur, cur));
        }
    }
    None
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

/// Parsed CK9 field: full text, a `CK15`-truncated preview with `text` handle, or a numbered
/// `+id`/`+part` continuation fragment (`CK15`, `CINV7`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedField {
    Text(String),
    Truncated {
        preview: String,
        omitted_bytes: usize,
        handle: String,
    },
    Fragment {
        text: String,
        part: u32,
        of: u32,
        is_id: bool,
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
    ContinuationFields(Vec<ParsedField>),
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
    let mut expect_part_cont = false;
    let mut last_data_tag: Option<&'static str> = None;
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
            "#" => {
                last_data_tag = None;
                expect_part_cont = false;
                ParsedLine::Legend(rest.to_owned())
            }
            "=" => {
                last_data_tag = None;
                let mut parts = split_ck9_space_tokens(rest, line_no)?;
                if parts.is_empty() {
                    return Err(ParseLineError {
                        line: line_no,
                        message: "header missing view name".to_owned(),
                    });
                }
                let view = parts.remove(0);
                expect_part_cont = parts.iter().any(|t| t.starts_with("continuing=part:"));
                ParsedLine::Header {
                    view,
                    tokens: parts,
                }
            }
            "P" => {
                last_data_tag = Some("P");
                parse_part_line(rest, line_no)?
            }
            "N" => {
                last_data_tag = Some("N");
                parse_net_line(rest, line_no)?
            }
            "A" => {
                last_data_tag = Some("A");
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
            "M" => {
                last_data_tag = Some("M");
                parse_members_line(rest, line_no)?
            }
            "E" => {
                last_data_tag = Some("E");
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
            "F" => {
                last_data_tag = Some("F");
                parse_finding_line(rest, line_no)?
            }
            "S" => {
                last_data_tag = Some("S");
                ParsedLine::Structure(split_ck9_space_tokens(rest, line_no)?)
            }
            "+" => {
                let is_part_cont =
                    last_data_tag == Some("P") || (last_data_tag.is_none() && expect_part_cont);
                if is_part_cont {
                    let mut pins = Vec::new();
                    for tok in split_ck9_space_tokens(rest, line_no)? {
                        pins.push(parse_pin_net_token(&tok, line_no)?);
                    }
                    ParsedLine::Continuation(pins)
                } else {
                    let mut fields = Vec::new();
                    for tok in split_ck9_space_tokens(rest, line_no)? {
                        if tok == "->" {
                            fields.push(ParsedField::Text(tok));
                        } else {
                            fields.push(parse_net_field_exact(&tok, line_no)?);
                        }
                    }
                    ParsedLine::ContinuationFields(fields)
                }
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
            if let Some((is_id, after_tag)) = after_plus
                .strip_prefix("id(")
                .map(|r| (true, r))
                .or_else(|| after_plus.strip_prefix("part(").map(|r| (false, r)))
                && let Some(close_idx) = after_tag.find(')')
                && let Some((p_str, of_str)) = after_tag[..close_idx].split_once('/')
                && let (Ok(part), Ok(of)) = (p_str.parse::<u32>(), of_str.parse::<u32>())
                && part >= 1
                && part <= of
            {
                return Some((
                    ParsedField::Fragment {
                        text,
                        part,
                        of,
                        is_id,
                    },
                    &after_tag[close_idx + 1..],
                ));
            }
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use omnia_doc::Doc;
    use omnia_symbols::SymbolLibrary;

    use super::*;

    fn reassemble_since_finding_lines(lines: &[String]) -> Vec<(bool, String, Vec<String>)> {
        let parsed = parse_lines(&lines.join("\n")).expect("since finding lines/1 must parse");
        let mut out: Vec<(bool, String, Vec<String>)> = Vec::new();
        let mut id_buf = String::new();
        let mut handle_buf = String::new();

        for pl in parsed {
            match pl {
                ParsedLine::Event { kind, tokens } if kind == "finding" => {
                    let added = match tokens[0].as_str() {
                        "added" => true,
                        "cleared" => false,
                        other => panic!("unexpected finding action `{other}`"),
                    };
                    out.push((added, String::new(), Vec::new()));
                    let cur = out.last_mut().unwrap();
                    let id_field = parse_field_exact(&tokens[1], 1).expect("valid finding id");
                    match id_field {
                        ParsedField::Text(s) => cur.1 = s,
                        ParsedField::Fragment {
                            text,
                            part,
                            of,
                            is_id: true,
                        } => {
                            id_buf.push_str(&text);
                            if part == of {
                                cur.1 = std::mem::take(&mut id_buf);
                            }
                        }
                        other => panic!("unexpected finding event id: {other:?}"),
                    }
                    for tok in &tokens[2..] {
                        match parse_field_exact(tok, 1).expect("valid finding handle") {
                            ParsedField::Text(s) => cur.2.push(s),
                            ParsedField::Fragment {
                                text,
                                part,
                                of,
                                is_id: false,
                            } => {
                                handle_buf.push_str(&text);
                                if part == of {
                                    cur.2.push(std::mem::take(&mut handle_buf));
                                }
                            }
                            other => panic!("unexpected finding event handle: {other:?}"),
                        }
                    }
                }
                ParsedLine::ContinuationFields(fields) => {
                    let cur = out.last_mut().expect("continuation follows finding event");
                    for f in fields {
                        match f {
                            ParsedField::Text(s) => cur.2.push(s),
                            ParsedField::Fragment {
                                text,
                                part,
                                of,
                                is_id: true,
                            } => {
                                id_buf.push_str(&text);
                                if part == of {
                                    cur.1 = std::mem::take(&mut id_buf);
                                }
                            }
                            ParsedField::Fragment {
                                text,
                                part,
                                of,
                                is_id: false,
                            } => {
                                handle_buf.push_str(&text);
                                if part == of {
                                    cur.2.push(std::mem::take(&mut handle_buf));
                                }
                            }
                            other => {
                                panic!("unexpected since finding continuation field: {other:?}")
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        assert!(id_buf.is_empty());
        assert!(handle_buf.is_empty());
        out
    }

    fn reassemble_since_finding_json(rows: &[ViewRowJson]) -> Vec<(bool, String, Vec<String>)> {
        let mut out: Vec<(bool, String, Vec<String>)> = Vec::new();
        let mut active_key: Option<String> = None;
        let mut id_buf = String::new();
        let mut handle_buf = String::new();

        for r in rows {
            let ViewRowJson::Since(SinceRowJson::Finding {
                added,
                key,
                id,
                id_part,
                id_of,
                handles,
                handle_part,
                handle_of,
                ..
            }) = r
            else {
                continue;
            };
            let same_group = matches!((&active_key, key), (Some(p), Some(c)) if p == c);
            if !same_group {
                active_key = key.clone();
                out.push((*added, String::new(), Vec::new()));
            }
            let cur = out.last_mut().unwrap();
            match (id_part, id_of) {
                (None, None) => {
                    if cur.1.is_empty() && !id.is_empty() {
                        cur.1 = id.clone();
                    }
                }
                (Some(p), Some(tot)) => {
                    id_buf.push_str(id);
                    if p == tot {
                        cur.1 = std::mem::take(&mut id_buf);
                    }
                }
                other => panic!("unexpected since id_part/id_of: {other:?}"),
            }
            match (handle_part, handle_of) {
                (None, None) => cur.2.extend(handles.clone()),
                (Some(p), Some(tot)) => {
                    assert_eq!(handles.len(), 1);
                    handle_buf.push_str(&handles[0]);
                    if p == tot {
                        cur.2.push(std::mem::take(&mut handle_buf));
                    }
                }
                other => panic!("unexpected since handle_part/handle_of: {other:?}"),
            }
        }
        assert!(id_buf.is_empty());
        assert!(handle_buf.is_empty());
        out
    }

    #[test]
    fn since_finding_events_long_ids_and_handles_both_formats() {
        let doc = Doc::new();
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(&doc, &symbols);

        let h_600 = format!("net:\"{}\"", "N".repeat(600));
        let id_600 = "R".repeat(600);
        let h_1100 = format!("net:\"{}\"", "Q".repeat(1_100));
        let id_4500 = "I".repeat(4_500);
        let h_4500 = format!("net:\"{}\"", "H".repeat(4_500));

        let events = vec![
            JournalEvent::Finding {
                added: true,
                id: Arc::from("finding.since.h600"),
                handles: vec![Arc::from(h_600.as_str()), Arc::from("part:0")],
            },
            JournalEvent::Finding {
                added: false,
                id: Arc::from(id_600.as_str()),
                handles: vec![Arc::from("part:0")],
            },
            JournalEvent::Finding {
                added: true,
                id: Arc::from("finding.since.h1100"),
                handles: vec![Arc::from(h_1100.as_str()), Arc::from(h_1100.as_str())],
            },
            JournalEvent::Finding {
                added: true,
                id: Arc::from(id_4500.as_str()),
                handles: vec![Arc::from(h_4500.as_str())],
            },
        ];
        let expected: Vec<(bool, String, Vec<String>)> = vec![
            (
                true,
                "finding.since.h600".to_owned(),
                vec![h_600, "part:0".to_owned()],
            ),
            (false, id_600, vec!["part:0".to_owned()]),
            (
                true,
                "finding.since.h1100".to_owned(),
                vec![h_1100.clone(), h_1100],
            ),
            (true, id_4500, vec![h_4500]),
        ];

        let collect_since = |budget: usize, format: Format| -> (Vec<RenderedView>, usize) {
            let mut scratch = Vec::new();
            let mut cur_pos = (0usize, 0usize);
            let mut pages = Vec::new();
            loop {
                let mut args = RenderArgs {
                    view_budget: budget,
                    format,
                    row_scratch: &mut scratch,
                };
                let rv = render_since_delta(&circuit, (0, 0), &events, cur_pos, &mut args);
                if budget != usize::MAX {
                    let encoded = serde_json::to_vec(&rv).unwrap();
                    assert!(
                        encoded.len() <= budget,
                        "since finding page exceeded budget: {} > {budget}",
                        encoded.len()
                    );
                    if let Some(lines) = &rv.lines {
                        assert!(lines.join("\n").len() <= budget);
                        for line in lines {
                            assert!(line.len() <= 512, "line > 512 bytes: {}", line.len());
                        }
                    }
                }
                let next = rv.elided.as_ref().map(|e| e.next.clone());
                pages.push(rv);
                if let Some(tok) = next {
                    let payload = CursorPayload::decode_checked(&circuit, &tok).unwrap();
                    let CursorTarget::Since {
                        event_pos, sub_pos, ..
                    } = payload.target
                    else {
                        panic!("expected Since cursor");
                    };
                    cur_pos = (event_pos as usize, sub_pos as usize);
                } else {
                    break;
                }
                assert!(pages.len() < 100);
            }
            let count = pages.len();
            (pages, count)
        };

        let bounded_view_budget = 4096 - OUTER_ENVELOPE_RESERVE;
        let (unb_l, unb_l_cnt) = collect_since(usize::MAX, Format::Lines);
        assert_eq!(unb_l_cnt, 1);
        let unb_l_all: Vec<String> = unb_l.into_iter().flat_map(|v| v.lines.unwrap()).collect();
        assert_eq!(reassemble_since_finding_lines(&unb_l_all), expected);

        let (unb_j, unb_j_cnt) = collect_since(usize::MAX, Format::Json);
        assert_eq!(unb_j_cnt, 1);
        let unb_j_all: Vec<ViewRowJson> = unb_j.into_iter().flat_map(|v| v.rows.unwrap()).collect();
        assert_eq!(reassemble_since_finding_json(&unb_j_all), expected);

        let (paged_l, paged_l_cnt) = collect_since(bounded_view_budget, Format::Lines);
        assert!(paged_l_cnt >= 4);
        let paged_l_all: Vec<String> = paged_l.into_iter().flat_map(|v| v.lines.unwrap()).collect();
        assert_eq!(reassemble_since_finding_lines(&paged_l_all), expected);

        let (paged_j, paged_j_cnt) = collect_since(bounded_view_budget, Format::Json);
        assert!(paged_j_cnt >= 4);
        let paged_j_all: Vec<ViewRowJson> =
            paged_j.into_iter().flat_map(|v| v.rows.unwrap()).collect();
        assert_eq!(reassemble_since_finding_json(&paged_j_all), expected);
    }
}
