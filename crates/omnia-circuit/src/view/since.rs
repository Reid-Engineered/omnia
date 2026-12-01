//! `since` view over `(&Circuit, &Journal)` (`CD6`, `CK8`, `CTC-since-01`..`06`, section 9.1).

use serde::{Deserialize, Serialize};

use omnia_doc::{LabelId, PartId};

use crate::{
    bindings::Stale,
    graph::Circuit,
    journal::{Journal, JournalEvent, MemberDisplay, NetEndpoint, SinceScratch, SinceView},
    keys::{CircuitKey, push_ck9_field},
};

use super::{
    STRING_TRUNCATE_THRESHOLD, ViewError,
    cursor::TextTarget,
    handle::json_encoded_string_len,
    outline::{TextTruncationJson, format_net_key_bounded, format_net_name_budgeted},
    text::{
        ck9_field_json_escaped_len, fit_document_string, split_utf8_chunks,
        write_ck9_possibly_truncated,
    },
};

/// Fixed worst-case CK9+JSON byte ceiling per non-live `since` token under bounded budgets
/// (`CK15`). Keeps every `E`/`+` line `<= 512` bytes and request-budget-independent.
const SINCE_LINES_TOKEN_CAP: usize = 320;
/// JSON-encoded chunk ceiling per string field when fragmenting a `since` row (`CK15`).
/// Bounded so any single fragment fits well below `MIN_VIEW_SHARE_BYTES` (`2,048` B).
const JSON_SINCE_CHUNK_CAP: usize = 480;
const JSON_SINCE_PACK_CAP: usize = 1_550;

/// JSON row for a `since` event or truncation marker (`CD6`, `CK8`, `CK15`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SinceRowJson {
    Truncated {
        message: String,
        requested: u64,
        base: u64,
        current: u64,
    },
    Split {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
        from: NetEndpointJson,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_of: Option<u32>,
        to: Vec<NetEndpointJson>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint_of: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Merge {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
        from: Vec<NetEndpointJson>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint_of: Option<u32>,
        to: NetEndpointJson,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_of: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Rename {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
        from: NetEndpointJson,
        to: NetEndpointJson,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Move {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
        member: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_of: Option<u32>,
        from: NetEndpointJson,
        to: NetEndpointJson,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Value {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_of: Option<u32>,
        part: String,
        designator: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        designator_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        designator_of: Option<u32>,
        from: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_of: Option<u32>,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_of: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Param {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_of: Option<u32>,
        part: String,
        designator: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        designator_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        designator_of: Option<u32>,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name_of: Option<u32>,
        from: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_of: Option<u32>,
        to: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_of: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Def {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_of: Option<u32>,
        part: String,
        designator: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        designator_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        designator_of: Option<u32>,
        from_source_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_of: Option<u32>,
        to_source_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_of: Option<u32>,
    },
    Designator {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_of: Option<u32>,
        part: String,
        from: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_of: Option<u32>,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_of: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Label {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
        label: String,
        from: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_of: Option<u32>,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_of: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    AddPart {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_of: Option<u32>,
        part: String,
        designator: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        designator_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        designator_of: Option<u32>,
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value_of: Option<u32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    RemovePart {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frag_of: Option<u32>,
        part: String,
        designator: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        designator_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        designator_of: Option<u32>,
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value_of: Option<u32>,
    },
    AddLabel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
        label: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_of: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        net: Option<NetEndpointJson>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    RemoveLabel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
        label: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text_of: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        net: Option<NetEndpointJson>,
    },
    Finding {
        added: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        of: Option<u32>,
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id_of: Option<u32>,
        handles: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle_part: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handle_of: Option<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetEndpointJson {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_part: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_of: Option<u32>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_part: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_of: Option<u32>,
}

/// Evaluates `since` (`CD6`, `CK8`) after verifying `(circuit.lineage(), circuit.revision())`
/// matches `journal` (`CINV5`).
pub(crate) fn query_since_with<'s>(
    circuit: &Circuit,
    journal: &Journal,
    from_rev: u64,
    scratch: &'s mut SinceScratch,
) -> Result<SinceView<'s>, ViewError> {
    if circuit.lineage() != journal.lineage() || circuit.revision() != journal.revision() {
        return Err(ViewError::Stale(Stale {
            circuit_lineage: circuit.lineage(),
            circuit_revision: circuit.revision(),
            doc_lineage: journal.lineage(),
            doc_revision: journal.revision(),
        }));
    }
    match journal.since_with(from_rev, scratch) {
        SinceView::UnknownRevision { requested, current } => {
            Err(ViewError::UnknownRevision { requested, current })
        }
        other => Ok(other),
    }
}

fn live_part_designator_target(
    circuit: &Circuit,
    part: PartId,
    expected: &str,
) -> Option<TextTarget> {
    circuit
        .part_row(part)
        .filter(|&pr| circuit.part_designator(pr) == expected)
        .map(|_| TextTarget::PartDesignator(part))
}

fn live_part_value_target(circuit: &Circuit, part: PartId, expected: &str) -> Option<TextTarget> {
    circuit
        .part_row(part)
        .filter(|&pr| circuit.part_value(pr) == expected)
        .map(|_| TextTarget::PartValue(part))
}

fn live_label_target(later_events: &[JournalEvent], label: LabelId) -> Option<TextTarget> {
    let touched_later = later_events.iter().any(|e| match e {
        JournalEvent::Label { label: l, .. } | JournalEvent::RemoveLabel { label: l, .. } => {
            *l == label
        }
        _ => false,
    });
    (!touched_later).then_some(TextTarget::LabelText(label))
}

fn live_endpoint_name_target(circuit: &Circuit, ep: &NetEndpoint) -> Option<TextTarget> {
    let net_ref = circuit.net_by_key(&ep.key)?;
    let nr = net_ref.row();
    if circuit.net_display_name(nr) != ep.name.as_ref() {
        return None;
    }
    match circuit.net_key(nr) {
        CircuitKey::Label(_) => circuit
            .net_labels(nr)
            .first()
            .copied()
            .map(TextTarget::LabelText),
        _ => None,
    }
}

/// Lossless `lines/1` token stream element for a `since` event (`CK9`, `CK15`, `CINV7`).
pub(crate) enum SinceLineToken {
    /// Already CK9-formatted token (keyword, `->`, entity handle, `N(...)`, or `text`-handle field).
    Raw(String),
    /// Unsplit free-text string formatted via `push_ck9_field`.
    Ck9Field(String),
    /// Single UTF-8 chunk of an oversized string formatted as `"<chunk>"+part(k/tot)` or `+id(k/tot)`.
    Frag {
        text: String,
        part: u32,
        of: u32,
        is_id: bool,
    },
}

impl SinceLineToken {
    pub(crate) fn write_ck9(&self, out: &mut String) {
        use std::fmt::Write as _;
        match self {
            Self::Raw(s) => out.push_str(s),
            Self::Ck9Field(s) => push_ck9_field(out, s),
            Self::Frag {
                text,
                part,
                of,
                is_id,
            } => {
                let _ = crate::keys::write_ck9_quoted(out, text);
                let tag = if *is_id { "id" } else { "part" };
                let _ = write!(out, "+{tag}({part}/{of})");
            }
        }
    }
}

fn push_nonlive_string_tokens(
    out: &mut Vec<SinceLineToken>,
    s: &str,
    token_cap: usize,
    is_id: bool,
) {
    if token_cap == usize::MAX || ck9_field_json_escaped_len(s) <= token_cap {
        out.push(SinceLineToken::Ck9Field(s.to_owned()));
        return;
    }
    let chunks = split_utf8_chunks(s, token_cap - 24);
    let tot = chunks.len() as u32;
    for (idx, chunk) in chunks.into_iter().enumerate() {
        out.push(SinceLineToken::Frag {
            text: chunk.to_owned(),
            part: (idx + 1) as u32,
            of: tot,
            is_id,
        });
    }
}

fn push_optional_live_tokens(
    out: &mut Vec<SinceLineToken>,
    s: &str,
    live_target: Option<TextTarget>,
    live_field_budget: usize,
    nonlive_cap: usize,
) {
    if let Some(target) = live_target {
        let (txt, trunc) = fit_document_string(s, target, live_field_budget);
        let mut buf = String::new();
        write_ck9_possibly_truncated(&mut buf, &txt, trunc.as_ref());
        out.push(SinceLineToken::Raw(buf));
    } else {
        push_nonlive_string_tokens(out, s, nonlive_cap, false);
    }
}

fn push_endpoint_tokens(
    circuit: &Circuit,
    ep: &NetEndpoint,
    live_field_budget: usize,
    nonlive_cap: usize,
    out: &mut Vec<SinceLineToken>,
) {
    if let Some(net_ref) = circuit.net_by_key(&ep.key)
        && circuit.net_display_name(net_ref.row()) == ep.name.as_ref()
    {
        let mut buf = String::new();
        format_net_name_budgeted(circuit, net_ref.row(), live_field_budget, &mut buf);
        out.push(SinceLineToken::Raw(buf));
        return;
    }
    if matches!(&ep.key, CircuitKey::Pin { .. } | CircuitKey::Wire(_))
        && ep.name.len() <= STRING_TRUNCATE_THRESHOLD
        && ck9_field_json_escaped_len(&ep.name) <= nonlive_cap
    {
        out.push(SinceLineToken::Raw(ep.name.to_string()));
    } else {
        push_nonlive_string_tokens(out, &ep.name, nonlive_cap, false);
    }
}

fn push_member_tokens(
    circuit: &Circuit,
    member: &MemberDisplay,
    live_field_budget: usize,
    nonlive_cap: usize,
    out: &mut Vec<SinceLineToken>,
) {
    use std::fmt::Write as _;
    match member {
        MemberDisplay::Pin {
            part,
            pin,
            designator,
            pin_number,
        } => {
            let live = live_part_designator_target(circuit, *part, designator);
            let mut full_tok = String::new();
            if let Some(target) = live {
                let (d, dt) = fit_document_string(designator, target, live_field_budget);
                write_ck9_possibly_truncated(&mut full_tok, &d, dt.as_ref());
            } else {
                push_ck9_field(&mut full_tok, designator);
            }
            match pin_number.as_deref() {
                Some(num) => {
                    full_tok.push('.');
                    push_ck9_field(&mut full_tok, num);
                }
                None => {
                    let _ = write!(full_tok, "#{pin}");
                }
            }
            if live.is_some()
                || nonlive_cap == usize::MAX
                || ck9_field_json_escaped_len(&full_tok) <= nonlive_cap
            {
                out.push(SinceLineToken::Raw(full_tok));
            } else {
                push_nonlive_string_tokens(out, &full_tok, nonlive_cap, false);
            }
        }
        MemberDisplay::Label { id, .. } => {
            out.push(SinceLineToken::Raw(format!("label:{}", id.0)));
        }
    }
}

/// Builds the complete lossless CK9 token stream for `events[idx]` (`CK15`, `CINV7`).
///
/// The returned `Vec` always begins with `[Raw("E"), Raw(<event_kind>), ...]`.
pub(crate) fn build_since_line_tokens(
    circuit: &Circuit,
    events: &[JournalEvent],
    idx: usize,
    live_field_budget: usize,
    view_budget: usize,
) -> (Vec<SinceLineToken>, usize) {
    let event = &events[idx];
    let later = &events[idx + 1..];
    let nonlive_cap = if view_budget == usize::MAX {
        usize::MAX
    } else {
        SINCE_LINES_TOKEN_CAP
    };
    let mut out = vec![SinceLineToken::Raw("E".to_owned())];
    let mut min_prefix_tokens = 3usize;

    match event {
        JournalEvent::Split { from, to } => {
            out.push(SinceLineToken::Raw("split".to_owned()));
            push_endpoint_tokens(circuit, from, live_field_budget, nonlive_cap, &mut out);
            out.push(SinceLineToken::Raw("->".to_owned()));
            for dst in to {
                push_endpoint_tokens(circuit, dst, live_field_budget, nonlive_cap, &mut out);
            }
        }
        JournalEvent::Merge { from, to } => {
            out.push(SinceLineToken::Raw("merge".to_owned()));
            for src in from {
                push_endpoint_tokens(circuit, src, live_field_budget, nonlive_cap, &mut out);
            }
            out.push(SinceLineToken::Raw("->".to_owned()));
            push_endpoint_tokens(circuit, to, live_field_budget, nonlive_cap, &mut out);
        }
        JournalEvent::Rename { from, to } => {
            out.push(SinceLineToken::Raw("rename".to_owned()));
            push_endpoint_tokens(circuit, from, live_field_budget, nonlive_cap, &mut out);
            out.push(SinceLineToken::Raw("->".to_owned()));
            push_endpoint_tokens(circuit, to, live_field_budget, nonlive_cap, &mut out);
        }
        JournalEvent::Move { member, from, to } => {
            out.push(SinceLineToken::Raw("move".to_owned()));
            push_member_tokens(circuit, member, live_field_budget, nonlive_cap, &mut out);
            push_endpoint_tokens(circuit, from, live_field_budget, nonlive_cap, &mut out);
            out.push(SinceLineToken::Raw("->".to_owned()));
            push_endpoint_tokens(circuit, to, live_field_budget, nonlive_cap, &mut out);
        }
        JournalEvent::Value {
            part,
            designator,
            from,
            to,
        } => {
            out.push(SinceLineToken::Raw("value".to_owned()));
            push_optional_live_tokens(
                &mut out,
                designator,
                live_part_designator_target(circuit, *part, designator),
                live_field_budget,
                nonlive_cap,
            );
            push_nonlive_string_tokens(&mut out, from, nonlive_cap, false);
            out.push(SinceLineToken::Raw("->".to_owned()));
            push_optional_live_tokens(
                &mut out,
                to,
                live_part_value_target(circuit, *part, to),
                live_field_budget,
                nonlive_cap,
            );
        }
        JournalEvent::Param {
            part,
            designator,
            name,
            from,
            to,
        } => {
            out.push(SinceLineToken::Raw("param".to_owned()));
            push_optional_live_tokens(
                &mut out,
                designator,
                live_part_designator_target(circuit, *part, designator),
                live_field_budget,
                nonlive_cap,
            );
            push_nonlive_string_tokens(&mut out, name, nonlive_cap, false);
            push_nonlive_string_tokens(&mut out, from.as_deref().unwrap_or(""), nonlive_cap, false);
            out.push(SinceLineToken::Raw("->".to_owned()));
            push_nonlive_string_tokens(&mut out, to.as_deref().unwrap_or(""), nonlive_cap, false);
        }
        JournalEvent::Def {
            part,
            designator,
            from_source_id,
            to_source_id,
            ..
        } => {
            out.push(SinceLineToken::Raw("def".to_owned()));
            push_optional_live_tokens(
                &mut out,
                designator,
                live_part_designator_target(circuit, *part, designator),
                live_field_budget,
                nonlive_cap,
            );
            push_nonlive_string_tokens(&mut out, from_source_id, nonlive_cap, false);
            out.push(SinceLineToken::Raw("->".to_owned()));
            push_nonlive_string_tokens(&mut out, to_source_id, nonlive_cap, false);
        }
        JournalEvent::Designator { part, from, to } => {
            out.push(SinceLineToken::Raw("designator".to_owned()));
            push_nonlive_string_tokens(&mut out, from, nonlive_cap, false);
            out.push(SinceLineToken::Raw("->".to_owned()));
            push_optional_live_tokens(
                &mut out,
                to,
                live_part_designator_target(circuit, *part, to),
                live_field_budget,
                nonlive_cap,
            );
        }
        JournalEvent::Label { label, from, to } => {
            out.push(SinceLineToken::Raw("label".to_owned()));
            out.push(SinceLineToken::Raw(format!("label:{}", label.0)));
            push_nonlive_string_tokens(&mut out, from, nonlive_cap, false);
            out.push(SinceLineToken::Raw("->".to_owned()));
            push_optional_live_tokens(
                &mut out,
                to,
                live_label_target(later, *label),
                live_field_budget,
                nonlive_cap,
            );
            min_prefix_tokens = 4;
        }
        JournalEvent::AddPart {
            part,
            designator,
            value,
        } => {
            out.push(SinceLineToken::Raw("add".to_owned()));
            out.push(SinceLineToken::Raw(format!("part:{}", part.0)));
            push_optional_live_tokens(
                &mut out,
                designator,
                live_part_designator_target(circuit, *part, designator),
                live_field_budget,
                nonlive_cap,
            );
            push_optional_live_tokens(
                &mut out,
                value,
                live_part_value_target(circuit, *part, value),
                live_field_budget,
                nonlive_cap,
            );
            min_prefix_tokens = 4;
        }
        JournalEvent::RemovePart {
            part,
            designator,
            value,
        } => {
            out.push(SinceLineToken::Raw("remove".to_owned()));
            out.push(SinceLineToken::Raw(format!("part:{}", part.0)));
            push_nonlive_string_tokens(&mut out, designator, nonlive_cap, false);
            push_nonlive_string_tokens(&mut out, value, nonlive_cap, false);
            min_prefix_tokens = 4;
        }
        JournalEvent::AddLabel { label, text, net } => {
            out.push(SinceLineToken::Raw("add".to_owned()));
            out.push(SinceLineToken::Raw(format!("label:{}", label.0)));
            push_optional_live_tokens(
                &mut out,
                text,
                live_label_target(later, *label),
                live_field_budget,
                nonlive_cap,
            );
            if let Some(ep) = net {
                push_endpoint_tokens(circuit, ep, live_field_budget, nonlive_cap, &mut out);
            }
            min_prefix_tokens = 4;
        }
        JournalEvent::RemoveLabel { label, text, net } => {
            out.push(SinceLineToken::Raw("remove".to_owned()));
            out.push(SinceLineToken::Raw(format!("label:{}", label.0)));
            push_nonlive_string_tokens(&mut out, text, nonlive_cap, false);
            if let Some(ep) = net {
                push_endpoint_tokens(circuit, ep, live_field_budget, nonlive_cap, &mut out);
            }
            min_prefix_tokens = 4;
        }
        JournalEvent::Finding { added, id, handles } => {
            out.push(SinceLineToken::Raw("finding".to_owned()));
            out.push(SinceLineToken::Raw(
                if *added { "added" } else { "cleared" }.to_owned(),
            ));
            let f_cap = if nonlive_cap == usize::MAX {
                usize::MAX
            } else {
                380
            };
            push_nonlive_string_tokens(&mut out, id, f_cap, true);
            for h in handles {
                push_nonlive_string_tokens(&mut out, h, f_cap, false);
            }
            min_prefix_tokens = 4;
        }
    }

    (out, min_prefix_tokens)
}

fn ep_plain(key: String, name: String) -> NetEndpointJson {
    NetEndpointJson {
        key,
        key_part: None,
        key_of: None,
        name,
        name_part: None,
        name_of: None,
    }
}

/// Converts `events[idx]` to [`SinceRowJson`] applying `CK15` truncation ONLY where a live
/// document `TextTarget` still matches the exact field; non-live strings are preserved intact so
/// either unsplit fitting or [`build_since_json_frags`] handles them losslessly.
pub(crate) fn event_to_json(
    circuit: &Circuit,
    events: &[JournalEvent],
    idx: usize,
    max_field_bytes: usize,
) -> SinceRowJson {
    let event = &events[idx];
    let later = &events[idx + 1..];

    let conv_ep = |ep: &NetEndpoint, handles: &mut Vec<TextTruncationJson>| -> NetEndpointJson {
        if let Some(net_ref) = circuit.net_by_key(&ep.key)
            && circuit.net_display_name(net_ref.row()) == ep.name.as_ref()
        {
            let nr = net_ref.row();
            let (key, kt) = format_net_key_bounded(circuit, nr, max_field_bytes);
            if let Some(t) = kt {
                handles.push(TextTruncationJson::from_trunc("key", &t));
            }
            let name = if let Some(target) = live_endpoint_name_target(circuit, ep) {
                let (n, nt) = fit_document_string(&ep.name, target, max_field_bytes);
                if let Some(t) = nt {
                    handles.push(TextTruncationJson::from_trunc("name", &t));
                }
                n
            } else {
                ep.name.to_string()
            };
            ep_plain(key, name)
        } else {
            ep_plain(ep.key.to_string(), ep.name.to_string())
        }
    };

    let fit_or_full = |raw: &str,
                       field: &'static str,
                       live: Option<TextTarget>,
                       handles: &mut Vec<TextTruncationJson>|
     -> String {
        if let Some(target) = live {
            let (s, t) = fit_document_string(raw, target, max_field_bytes);
            if let Some(tr) = t {
                handles.push(TextTruncationJson::from_trunc(field, &tr));
            }
            s
        } else {
            raw.to_owned()
        }
    };

    match event {
        JournalEvent::Split { from, to } => {
            let mut text_handles = Vec::new();
            let from_j = conv_ep(from, &mut text_handles);
            let to_j = to.iter().map(|e| conv_ep(e, &mut text_handles)).collect();
            SinceRowJson::Split {
                key: None,
                part: None,
                of: None,
                from: from_j,
                from_part: None,
                from_of: None,
                to: to_j,
                endpoint_part: None,
                endpoint_of: None,
                text_handles,
            }
        }
        JournalEvent::Merge { from, to } => {
            let mut text_handles = Vec::new();
            let from_j = from.iter().map(|e| conv_ep(e, &mut text_handles)).collect();
            let to_j = conv_ep(to, &mut text_handles);
            SinceRowJson::Merge {
                key: None,
                part: None,
                of: None,
                from: from_j,
                endpoint_part: None,
                endpoint_of: None,
                to: to_j,
                to_part: None,
                to_of: None,
                text_handles,
            }
        }
        JournalEvent::Rename { from, to } => {
            let mut text_handles = Vec::new();
            let from_j = conv_ep(from, &mut text_handles);
            let to_j = conv_ep(to, &mut text_handles);
            SinceRowJson::Rename {
                key: None,
                part: None,
                of: None,
                from: from_j,
                to: to_j,
                text_handles,
            }
        }
        JournalEvent::Move { member, from, to } => {
            let mut text_handles = Vec::new();
            let m_str = match member {
                MemberDisplay::Pin {
                    part,
                    pin,
                    designator,
                    pin_number,
                } => {
                    let des_fit = fit_or_full(
                        designator,
                        "member",
                        live_part_designator_target(circuit, *part, designator),
                        &mut text_handles,
                    );
                    match pin_number.as_deref() {
                        Some(num) => format!("{des_fit}.{num}"),
                        None => format!("{des_fit}#{pin}"),
                    }
                }
                MemberDisplay::Label { id, .. } => format!("label:{}", id.0),
            };
            let from_j = conv_ep(from, &mut text_handles);
            let to_j = conv_ep(to, &mut text_handles);
            SinceRowJson::Move {
                key: None,
                part: None,
                of: None,
                member: m_str,
                member_part: None,
                member_of: None,
                from: from_j,
                to: to_j,
                text_handles,
            }
        }
        JournalEvent::Value {
            part,
            designator,
            from,
            to,
        } => {
            let mut text_handles = Vec::new();
            let d = fit_or_full(
                designator,
                "designator",
                live_part_designator_target(circuit, *part, designator),
                &mut text_handles,
            );
            let t_str = fit_or_full(
                to,
                "to",
                live_part_value_target(circuit, *part, to),
                &mut text_handles,
            );
            SinceRowJson::Value {
                key: None,
                frag_part: None,
                frag_of: None,
                part: format!("part:{}", part.0),
                designator: d,
                designator_part: None,
                designator_of: None,
                from: from.to_string(),
                from_part: None,
                from_of: None,
                to: t_str,
                to_part: None,
                to_of: None,
                text_handles,
            }
        }
        JournalEvent::Param {
            part,
            designator,
            name,
            from,
            to,
        } => {
            let mut text_handles = Vec::new();
            let d = fit_or_full(
                designator,
                "designator",
                live_part_designator_target(circuit, *part, designator),
                &mut text_handles,
            );
            SinceRowJson::Param {
                key: None,
                frag_part: None,
                frag_of: None,
                part: format!("part:{}", part.0),
                designator: d,
                designator_part: None,
                designator_of: None,
                name: name.to_string(),
                name_part: None,
                name_of: None,
                from: from.as_deref().map(str::to_owned),
                from_part: None,
                from_of: None,
                to: to.as_deref().map(str::to_owned),
                to_part: None,
                to_of: None,
                text_handles,
            }
        }
        JournalEvent::Def {
            part,
            designator,
            from_source_id,
            to_source_id,
            ..
        } => {
            let mut dummy = Vec::new();
            let d = fit_or_full(
                designator,
                "designator",
                live_part_designator_target(circuit, *part, designator),
                &mut dummy,
            );
            SinceRowJson::Def {
                key: None,
                frag_part: None,
                frag_of: None,
                part: format!("part:{}", part.0),
                designator: d,
                designator_part: None,
                designator_of: None,
                from_source_id: from_source_id.to_string(),
                from_part: None,
                from_of: None,
                to_source_id: to_source_id.to_string(),
                to_part: None,
                to_of: None,
            }
        }
        JournalEvent::Designator { part, from, to } => {
            let mut text_handles = Vec::new();
            let t_str = fit_or_full(
                to,
                "to",
                live_part_designator_target(circuit, *part, to),
                &mut text_handles,
            );
            SinceRowJson::Designator {
                key: None,
                frag_part: None,
                frag_of: None,
                part: format!("part:{}", part.0),
                from: from.to_string(),
                from_part: None,
                from_of: None,
                to: t_str,
                to_part: None,
                to_of: None,
                text_handles,
            }
        }
        JournalEvent::Label { label, from, to } => {
            let mut text_handles = Vec::new();
            let t_str = fit_or_full(
                to,
                "to",
                live_label_target(later, *label),
                &mut text_handles,
            );
            SinceRowJson::Label {
                key: None,
                part: None,
                of: None,
                label: format!("label:{}", label.0),
                from: from.to_string(),
                from_part: None,
                from_of: None,
                to: t_str,
                to_part: None,
                to_of: None,
                text_handles,
            }
        }
        JournalEvent::AddPart {
            part,
            designator,
            value,
        } => {
            let mut text_handles = Vec::new();
            let d = fit_or_full(
                designator,
                "designator",
                live_part_designator_target(circuit, *part, designator),
                &mut text_handles,
            );
            let v = fit_or_full(
                value,
                "value",
                live_part_value_target(circuit, *part, value),
                &mut text_handles,
            );
            SinceRowJson::AddPart {
                key: None,
                frag_part: None,
                frag_of: None,
                part: format!("part:{}", part.0),
                designator: d,
                designator_part: None,
                designator_of: None,
                value: v,
                value_part: None,
                value_of: None,
                text_handles,
            }
        }
        JournalEvent::RemovePart {
            part,
            designator,
            value,
        } => SinceRowJson::RemovePart {
            key: None,
            frag_part: None,
            frag_of: None,
            part: format!("part:{}", part.0),
            designator: designator.to_string(),
            designator_part: None,
            designator_of: None,
            value: value.to_string(),
            value_part: None,
            value_of: None,
        },
        JournalEvent::AddLabel { label, text, net } => {
            let mut text_handles = Vec::new();
            let t_str = fit_or_full(
                text,
                "text",
                live_label_target(later, *label),
                &mut text_handles,
            );
            let net_j = net.as_ref().map(|n| conv_ep(n, &mut text_handles));
            SinceRowJson::AddLabel {
                key: None,
                part: None,
                of: None,
                label: format!("label:{}", label.0),
                text: t_str,
                text_part: None,
                text_of: None,
                net: net_j,
                text_handles,
            }
        }
        JournalEvent::RemoveLabel { label, text, net } => {
            let mut dummy = Vec::new();
            let net_j = net.as_ref().map(|n| conv_ep(n, &mut dummy));
            SinceRowJson::RemoveLabel {
                key: None,
                part: None,
                of: None,
                label: format!("label:{}", label.0),
                text: text.to_string(),
                text_part: None,
                text_of: None,
                net: net_j,
            }
        }
        JournalEvent::Finding { added, id, handles } => SinceRowJson::Finding {
            added: *added,
            key: None,
            part: None,
            of: None,
            id: id.to_string(),
            id_part: None,
            id_of: None,
            handles: handles.iter().map(|h| h.to_string()).collect(),
            handle_part: None,
            handle_of: None,
        },
    }
}

fn chunk_opt(s: &str) -> Vec<&str> {
    if json_encoded_string_len(s) <= JSON_SINCE_CHUNK_CAP {
        vec![s]
    } else {
        split_utf8_chunks(s, JSON_SINCE_CHUNK_CAP)
    }
}

fn split_endpoint_frags(ep: &NetEndpointJson) -> Vec<NetEndpointJson> {
    let k_chunks = chunk_opt(&ep.key);
    let n_chunks = chunk_opt(&ep.name);
    let k_split = k_chunks.len() > 1;
    let n_split = n_chunks.len() > 1;
    if !k_split && !n_split {
        return vec![ep.clone()];
    }
    let mut out = Vec::new();
    if k_split && n_split {
        let k_tot = k_chunks.len() as u32;
        for (i, kc) in k_chunks.into_iter().enumerate() {
            out.push(NetEndpointJson {
                key: kc.to_owned(),
                key_part: Some((i + 1) as u32),
                key_of: Some(k_tot),
                name: String::new(),
                name_part: None,
                name_of: None,
            });
        }
        let n_tot = n_chunks.len() as u32;
        for (i, nc) in n_chunks.into_iter().enumerate() {
            out.push(NetEndpointJson {
                key: String::new(),
                key_part: None,
                key_of: None,
                name: nc.to_owned(),
                name_part: Some((i + 1) as u32),
                name_of: Some(n_tot),
            });
        }
    } else if k_split {
        let k_tot = k_chunks.len() as u32;
        for (i, kc) in k_chunks.into_iter().enumerate() {
            out.push(NetEndpointJson {
                key: kc.to_owned(),
                key_part: Some((i + 1) as u32),
                key_of: Some(k_tot),
                name: if i == 0 {
                    ep.name.clone()
                } else {
                    String::new()
                },
                name_part: None,
                name_of: None,
            });
        }
    } else {
        let n_tot = n_chunks.len() as u32;
        for (i, nc) in n_chunks.into_iter().enumerate() {
            out.push(NetEndpointJson {
                key: if i == 0 {
                    ep.key.clone()
                } else {
                    String::new()
                },
                key_part: None,
                key_of: None,
                name: nc.to_owned(),
                name_part: Some((i + 1) as u32),
                name_of: Some(n_tot),
            });
        }
    }
    out
}

/// Breaks any oversized non-`Finding` `SinceRowJson` into deterministic bounded `part`/`of` (or
/// `frag_part`/`frag_of`) fragments using `*_part`/`*_of` per-field metadata (`CK15`, `CINV7`).
pub(crate) fn build_since_json_frags(
    row: SinceRowJson,
    key_str: &str,
    scratch: &mut Vec<u8>,
) -> Vec<SinceRowJson> {
    let ks = Some(key_str.to_owned());
    let empty_ep = || ep_plain(String::new(), String::new());

    match row {
        SinceRowJson::Split {
            from,
            to,
            text_handles,
            ..
        } => {
            let from_frags = split_endpoint_frags(&from);
            let mut list_batches: Vec<(Vec<NetEndpointJson>, Option<u32>, Option<u32>)> =
                Vec::new();
            let mut whole_run: Vec<NetEndpointJson> = Vec::new();
            let flush = |run: &mut Vec<NetEndpointJson>,
                         batches: &mut Vec<(Vec<NetEndpointJson>, Option<u32>, Option<u32>)>,
                         sc: &mut Vec<u8>| {
                if run.is_empty() {
                    return;
                }
                let slices = crate::render::partition_slice_fragments(
                    run,
                    JSON_SINCE_PACK_CAP,
                    JSON_SINCE_PACK_CAP,
                    sc,
                    |items, tot, _| {
                        let _ = tot;
                        SinceRowJson::Split {
                            key: ks.clone(),
                            part: Some(1),
                            of: Some(1),
                            from: empty_ep(),
                            from_part: None,
                            from_of: None,
                            to: items,
                            endpoint_part: None,
                            endpoint_of: None,
                            text_handles: text_handles.clone(),
                        }
                    },
                );
                for (s, e) in slices {
                    batches.push((run[s..e].to_vec(), None, None));
                }
                run.clear();
            };
            for ep in &to {
                let e_frags = split_endpoint_frags(ep);
                if e_frags.len() == 1 {
                    whole_run.push(ep.clone());
                } else {
                    flush(&mut whole_run, &mut list_batches, scratch);
                    let tot = e_frags.len() as u32;
                    for (i, ef) in e_frags.into_iter().enumerate() {
                        list_batches.push((vec![ef], Some((i + 1) as u32), Some(tot)));
                    }
                }
            }
            flush(&mut whole_run, &mut list_batches, scratch);

            let mut out = Vec::new();
            let from_split = from_frags.len() > 1;
            if from_split {
                let ftot = from_frags.len() as u32;
                for (i, ff) in from_frags.into_iter().enumerate() {
                    out.push(SinceRowJson::Split {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        from: ff,
                        from_part: Some((i + 1) as u32),
                        from_of: Some(ftot),
                        to: Vec::new(),
                        endpoint_part: None,
                        endpoint_of: None,
                        text_handles: if i == 0 {
                            text_handles.clone()
                        } else {
                            Vec::new()
                        },
                    });
                }
            }
            if list_batches.is_empty() && !from_split {
                out.push(SinceRowJson::Split {
                    key: ks.clone(),
                    part: Some(1),
                    of: Some(1),
                    from,
                    from_part: None,
                    from_of: None,
                    to: Vec::new(),
                    endpoint_part: None,
                    endpoint_of: None,
                    text_handles,
                });
            } else {
                for (idx, (items, ep_p, ep_o)) in list_batches.into_iter().enumerate() {
                    out.push(SinceRowJson::Split {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        from: if !from_split && idx == 0 {
                            from.clone()
                        } else {
                            empty_ep()
                        },
                        from_part: None,
                        from_of: None,
                        to: items,
                        endpoint_part: ep_p,
                        endpoint_of: ep_o,
                        text_handles: if !from_split && idx == 0 {
                            text_handles.clone()
                        } else {
                            Vec::new()
                        },
                    });
                }
            }
            let tot = out.len() as u32;
            for (i, r) in out.iter_mut().enumerate() {
                if let SinceRowJson::Split { part, of, .. } = r {
                    *part = Some((i + 1) as u32);
                    *of = Some(tot);
                }
            }
            out
        }
        SinceRowJson::Merge {
            from,
            to,
            text_handles,
            ..
        } => {
            let to_frags = split_endpoint_frags(&to);
            let mut list_batches: Vec<(Vec<NetEndpointJson>, Option<u32>, Option<u32>)> =
                Vec::new();
            let mut whole_run: Vec<NetEndpointJson> = Vec::new();
            let flush = |run: &mut Vec<NetEndpointJson>,
                         batches: &mut Vec<(Vec<NetEndpointJson>, Option<u32>, Option<u32>)>,
                         sc: &mut Vec<u8>| {
                if run.is_empty() {
                    return;
                }
                let slices = crate::render::partition_slice_fragments(
                    run,
                    JSON_SINCE_PACK_CAP,
                    JSON_SINCE_PACK_CAP,
                    sc,
                    |items, tot, _| {
                        let _ = tot;
                        SinceRowJson::Merge {
                            key: ks.clone(),
                            part: Some(1),
                            of: Some(1),
                            from: items,
                            endpoint_part: None,
                            endpoint_of: None,
                            to: empty_ep(),
                            to_part: None,
                            to_of: None,
                            text_handles: text_handles.clone(),
                        }
                    },
                );
                for (s, e) in slices {
                    batches.push((run[s..e].to_vec(), None, None));
                }
                run.clear();
            };
            for ep in &from {
                let e_frags = split_endpoint_frags(ep);
                if e_frags.len() == 1 {
                    whole_run.push(ep.clone());
                } else {
                    flush(&mut whole_run, &mut list_batches, scratch);
                    let tot = e_frags.len() as u32;
                    for (i, ef) in e_frags.into_iter().enumerate() {
                        list_batches.push((vec![ef], Some((i + 1) as u32), Some(tot)));
                    }
                }
            }
            flush(&mut whole_run, &mut list_batches, scratch);

            let mut out = Vec::new();
            let to_split = to_frags.len() > 1;
            if list_batches.is_empty() && !to_split {
                out.push(SinceRowJson::Merge {
                    key: ks.clone(),
                    part: Some(1),
                    of: Some(1),
                    from: Vec::new(),
                    endpoint_part: None,
                    endpoint_of: None,
                    to,
                    to_part: None,
                    to_of: None,
                    text_handles,
                });
            } else {
                for (idx, (items, ep_p, ep_o)) in list_batches.into_iter().enumerate() {
                    out.push(SinceRowJson::Merge {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        from: items,
                        endpoint_part: ep_p,
                        endpoint_of: ep_o,
                        to: if !to_split && idx == 0 {
                            to.clone()
                        } else {
                            empty_ep()
                        },
                        to_part: None,
                        to_of: None,
                        text_handles: if idx == 0 {
                            text_handles.clone()
                        } else {
                            Vec::new()
                        },
                    });
                }
                if to_split {
                    let ttot = to_frags.len() as u32;
                    for (i, tf) in to_frags.into_iter().enumerate() {
                        out.push(SinceRowJson::Merge {
                            key: ks.clone(),
                            part: None,
                            of: None,
                            from: Vec::new(),
                            endpoint_part: None,
                            endpoint_of: None,
                            to: tf,
                            to_part: Some((i + 1) as u32),
                            to_of: Some(ttot),
                            text_handles: Vec::new(),
                        });
                    }
                }
            }
            let tot = out.len() as u32;
            for (i, r) in out.iter_mut().enumerate() {
                if let SinceRowJson::Merge { part, of, .. } = r {
                    *part = Some((i + 1) as u32);
                    *of = Some(tot);
                }
            }
            out
        }
        SinceRowJson::Rename {
            from,
            to,
            text_handles,
            ..
        } => {
            let ff = split_endpoint_frags(&from);
            let tf = split_endpoint_frags(&to);
            let mut out = Vec::new();
            let f_multi = ff.len() > 1;
            let t_multi = tf.len() > 1;
            if !f_multi && !t_multi {
                out.push(SinceRowJson::Rename {
                    key: ks.clone(),
                    part: Some(1),
                    of: Some(1),
                    from,
                    to,
                    text_handles,
                });
            } else {
                for (i, f) in ff.into_iter().enumerate() {
                    out.push(SinceRowJson::Rename {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        from: f,
                        to: if !t_multi && i == 0 {
                            to.clone()
                        } else {
                            empty_ep()
                        },
                        text_handles: if i == 0 {
                            text_handles.clone()
                        } else {
                            Vec::new()
                        },
                    });
                }
                if t_multi {
                    for t in tf {
                        out.push(SinceRowJson::Rename {
                            key: ks.clone(),
                            part: None,
                            of: None,
                            from: empty_ep(),
                            to: t,
                            text_handles: Vec::new(),
                        });
                    }
                }
            }
            let tot = out.len() as u32;
            for (i, r) in out.iter_mut().enumerate() {
                if let SinceRowJson::Rename { part, of, .. } = r {
                    *part = Some((i + 1) as u32);
                    *of = Some(tot);
                }
            }
            out
        }
        SinceRowJson::Move {
            member,
            from,
            to,
            text_handles,
            ..
        } => {
            let mc = chunk_opt(&member);
            let ff = split_endpoint_frags(&from);
            let tf = split_endpoint_frags(&to);
            let mut out = Vec::new();
            let m_multi = mc.len() > 1;
            let f_multi = ff.len() > 1;
            let t_multi = tf.len() > 1;
            if m_multi {
                let mtot = mc.len() as u32;
                for (i, m) in mc.into_iter().enumerate() {
                    out.push(SinceRowJson::Move {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        member: m.to_owned(),
                        member_part: Some((i + 1) as u32),
                        member_of: Some(mtot),
                        from: if !f_multi && i == 0 {
                            from.clone()
                        } else {
                            empty_ep()
                        },
                        to: if !t_multi && i == 0 {
                            to.clone()
                        } else {
                            empty_ep()
                        },
                        text_handles: if i == 0 {
                            text_handles.clone()
                        } else {
                            Vec::new()
                        },
                    });
                }
            }
            if f_multi {
                for (i, f) in ff.into_iter().enumerate() {
                    out.push(SinceRowJson::Move {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        member: if !m_multi && i == 0 {
                            member.clone()
                        } else {
                            String::new()
                        },
                        member_part: None,
                        member_of: None,
                        from: f,
                        to: if !t_multi && !m_multi && i == 0 {
                            to.clone()
                        } else {
                            empty_ep()
                        },
                        text_handles: if !m_multi && i == 0 {
                            text_handles.clone()
                        } else {
                            Vec::new()
                        },
                    });
                }
            }
            if t_multi {
                for (i, t) in tf.into_iter().enumerate() {
                    out.push(SinceRowJson::Move {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        member: if !m_multi && !f_multi && i == 0 {
                            member.clone()
                        } else {
                            String::new()
                        },
                        member_part: None,
                        member_of: None,
                        from: if !f_multi && !m_multi && i == 0 {
                            from.clone()
                        } else {
                            empty_ep()
                        },
                        to: t,
                        text_handles: if !m_multi && !f_multi && i == 0 {
                            text_handles.clone()
                        } else {
                            Vec::new()
                        },
                    });
                }
            }
            if out.is_empty() {
                out.push(SinceRowJson::Move {
                    key: ks.clone(),
                    part: Some(1),
                    of: Some(1),
                    member,
                    member_part: None,
                    member_of: None,
                    from,
                    to,
                    text_handles,
                });
            }
            let tot = out.len() as u32;
            for (i, r) in out.iter_mut().enumerate() {
                if let SinceRowJson::Move { part, of, .. } = r {
                    *part = Some((i + 1) as u32);
                    *of = Some(tot);
                }
            }
            out
        }
        SinceRowJson::Value {
            part,
            designator,
            from,
            to,
            text_handles,
            ..
        } => fragment_scalar_strings(
            vec![(designator, false), (from, false), (to, false)],
            |fields, meta| {
                let d_first = fields[0].1.0.is_none() && fields[0].0.is_empty();
                let _ = d_first;
                SinceRowJson::Value {
                    key: ks.clone(),
                    frag_part: Some(meta.0),
                    frag_of: Some(meta.1),
                    part: part.clone(),
                    designator: fields[0].0.clone(),
                    designator_part: fields[0].1.0,
                    designator_of: fields[0].1.1,
                    from: fields[1].0.clone(),
                    from_part: fields[1].1.0,
                    from_of: fields[1].1.1,
                    to: fields[2].0.clone(),
                    to_part: fields[2].1.0,
                    to_of: fields[2].1.1,
                    text_handles: if meta.0 == 1 {
                        text_handles.clone()
                    } else {
                        Vec::new()
                    },
                }
            },
        ),
        SinceRowJson::Param {
            part,
            designator,
            name,
            from,
            to,
            text_handles,
            ..
        } => {
            let has_from = from.is_some();
            let has_to = to.is_some();
            fragment_scalar_strings(
                vec![
                    (designator, false),
                    (name, false),
                    (from.unwrap_or_default(), true),
                    (to.unwrap_or_default(), true),
                ],
                |fields, meta| SinceRowJson::Param {
                    key: ks.clone(),
                    frag_part: Some(meta.0),
                    frag_of: Some(meta.1),
                    part: part.clone(),
                    designator: fields[0].0.clone(),
                    designator_part: fields[0].1.0,
                    designator_of: fields[0].1.1,
                    name: fields[1].0.clone(),
                    name_part: fields[1].1.0,
                    name_of: fields[1].1.1,
                    from: if !has_from || (fields[2].0.is_empty() && fields[2].1.0.is_none()) {
                        None
                    } else {
                        Some(fields[2].0.clone())
                    },
                    from_part: fields[2].1.0,
                    from_of: fields[2].1.1,
                    to: if !has_to || (fields[3].0.is_empty() && fields[3].1.0.is_none()) {
                        None
                    } else {
                        Some(fields[3].0.clone())
                    },
                    to_part: fields[3].1.0,
                    to_of: fields[3].1.1,
                    text_handles: if meta.0 == 1 {
                        text_handles.clone()
                    } else {
                        Vec::new()
                    },
                },
            )
        }
        SinceRowJson::Def {
            part,
            designator,
            from_source_id,
            to_source_id,
            ..
        } => fragment_scalar_strings(
            vec![
                (designator, false),
                (from_source_id, false),
                (to_source_id, false),
            ],
            |fields, meta| SinceRowJson::Def {
                key: ks.clone(),
                frag_part: Some(meta.0),
                frag_of: Some(meta.1),
                part: part.clone(),
                designator: fields[0].0.clone(),
                designator_part: fields[0].1.0,
                designator_of: fields[0].1.1,
                from_source_id: fields[1].0.clone(),
                from_part: fields[1].1.0,
                from_of: fields[1].1.1,
                to_source_id: fields[2].0.clone(),
                to_part: fields[2].1.0,
                to_of: fields[2].1.1,
            },
        ),
        SinceRowJson::Designator {
            part,
            from,
            to,
            text_handles,
            ..
        } => fragment_scalar_strings(vec![(from, false), (to, false)], |fields, meta| {
            SinceRowJson::Designator {
                key: ks.clone(),
                frag_part: Some(meta.0),
                frag_of: Some(meta.1),
                part: part.clone(),
                from: fields[0].0.clone(),
                from_part: fields[0].1.0,
                from_of: fields[0].1.1,
                to: fields[1].0.clone(),
                to_part: fields[1].1.0,
                to_of: fields[1].1.1,
                text_handles: if meta.0 == 1 {
                    text_handles.clone()
                } else {
                    Vec::new()
                },
            }
        }),
        SinceRowJson::Label {
            label,
            from,
            to,
            text_handles,
            ..
        } => fragment_scalar_strings(vec![(from, false), (to, false)], |fields, meta| {
            SinceRowJson::Label {
                key: ks.clone(),
                part: Some(meta.0),
                of: Some(meta.1),
                label: label.clone(),
                from: fields[0].0.clone(),
                from_part: fields[0].1.0,
                from_of: fields[0].1.1,
                to: fields[1].0.clone(),
                to_part: fields[1].1.0,
                to_of: fields[1].1.1,
                text_handles: if meta.0 == 1 {
                    text_handles.clone()
                } else {
                    Vec::new()
                },
            }
        }),
        SinceRowJson::AddPart {
            part,
            designator,
            value,
            text_handles,
            ..
        } => fragment_scalar_strings(vec![(designator, false), (value, false)], |fields, meta| {
            SinceRowJson::AddPart {
                key: ks.clone(),
                frag_part: Some(meta.0),
                frag_of: Some(meta.1),
                part: part.clone(),
                designator: fields[0].0.clone(),
                designator_part: fields[0].1.0,
                designator_of: fields[0].1.1,
                value: fields[1].0.clone(),
                value_part: fields[1].1.0,
                value_of: fields[1].1.1,
                text_handles: if meta.0 == 1 {
                    text_handles.clone()
                } else {
                    Vec::new()
                },
            }
        }),
        SinceRowJson::RemovePart {
            part,
            designator,
            value,
            ..
        } => fragment_scalar_strings(vec![(designator, false), (value, false)], |fields, meta| {
            SinceRowJson::RemovePart {
                key: ks.clone(),
                frag_part: Some(meta.0),
                frag_of: Some(meta.1),
                part: part.clone(),
                designator: fields[0].0.clone(),
                designator_part: fields[0].1.0,
                designator_of: fields[0].1.1,
                value: fields[1].0.clone(),
                value_part: fields[1].1.0,
                value_of: fields[1].1.1,
            }
        }),
        SinceRowJson::AddLabel {
            label,
            text,
            net,
            text_handles,
            ..
        } => {
            let tc = chunk_opt(&text);
            let nf = net.as_ref().map(split_endpoint_frags).unwrap_or_default();
            let mut out = Vec::new();
            let t_multi = tc.len() > 1;
            let n_multi = nf.len() > 1;
            if t_multi {
                let ttot = tc.len() as u32;
                for (i, t) in tc.into_iter().enumerate() {
                    out.push(SinceRowJson::AddLabel {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        label: label.clone(),
                        text: t.to_owned(),
                        text_part: Some((i + 1) as u32),
                        text_of: Some(ttot),
                        net: if !n_multi && i == 0 {
                            net.clone()
                        } else {
                            None
                        },
                        text_handles: if i == 0 {
                            text_handles.clone()
                        } else {
                            Vec::new()
                        },
                    });
                }
            }
            if n_multi {
                for (i, ep) in nf.into_iter().enumerate() {
                    out.push(SinceRowJson::AddLabel {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        label: label.clone(),
                        text: if !t_multi && i == 0 {
                            text.clone()
                        } else {
                            String::new()
                        },
                        text_part: None,
                        text_of: None,
                        net: Some(ep),
                        text_handles: if !t_multi && i == 0 {
                            text_handles.clone()
                        } else {
                            Vec::new()
                        },
                    });
                }
            }
            if out.is_empty() {
                out.push(SinceRowJson::AddLabel {
                    key: ks.clone(),
                    part: Some(1),
                    of: Some(1),
                    label,
                    text,
                    text_part: None,
                    text_of: None,
                    net,
                    text_handles,
                });
            }
            let tot = out.len() as u32;
            for (i, r) in out.iter_mut().enumerate() {
                if let SinceRowJson::AddLabel { part, of, .. } = r {
                    *part = Some((i + 1) as u32);
                    *of = Some(tot);
                }
            }
            out
        }
        SinceRowJson::RemoveLabel {
            label, text, net, ..
        } => {
            let tc = chunk_opt(&text);
            let nf = net.as_ref().map(split_endpoint_frags).unwrap_or_default();
            let mut out = Vec::new();
            let t_multi = tc.len() > 1;
            let n_multi = nf.len() > 1;
            if t_multi {
                let ttot = tc.len() as u32;
                for (i, t) in tc.into_iter().enumerate() {
                    out.push(SinceRowJson::RemoveLabel {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        label: label.clone(),
                        text: t.to_owned(),
                        text_part: Some((i + 1) as u32),
                        text_of: Some(ttot),
                        net: if !n_multi && i == 0 {
                            net.clone()
                        } else {
                            None
                        },
                    });
                }
            }
            if n_multi {
                for (i, ep) in nf.into_iter().enumerate() {
                    out.push(SinceRowJson::RemoveLabel {
                        key: ks.clone(),
                        part: None,
                        of: None,
                        label: label.clone(),
                        text: if !t_multi && i == 0 {
                            text.clone()
                        } else {
                            String::new()
                        },
                        text_part: None,
                        text_of: None,
                        net: Some(ep),
                    });
                }
            }
            if out.is_empty() {
                out.push(SinceRowJson::RemoveLabel {
                    key: ks.clone(),
                    part: Some(1),
                    of: Some(1),
                    label,
                    text,
                    text_part: None,
                    text_of: None,
                    net,
                });
            }
            let tot = out.len() as u32;
            for (i, r) in out.iter_mut().enumerate() {
                if let SinceRowJson::RemoveLabel { part, of, .. } = r {
                    *part = Some((i + 1) as u32);
                    *of = Some(tot);
                }
            }
            out
        }
        other => vec![other],
    }
}

type FieldChunkMeta = (String, (Option<u32>, Option<u32>));

/// Fragments a scalar-field event so no field chunk exceeds `JSON_SINCE_CHUNK_CAP` and every
/// fragment carries either one chunked field or short sibling strings totaling <= 500 JSON bytes.
fn fragment_scalar_strings<R>(
    inputs: Vec<(String, bool)>,
    mut build: impl FnMut(&[FieldChunkMeta], (u32, u32)) -> R,
) -> Vec<R> {
    let chunked: Vec<Vec<String>> = inputs
        .iter()
        .map(|(s, _)| {
            if json_encoded_string_len(s) <= JSON_SINCE_CHUNK_CAP {
                vec![s.clone()]
            } else {
                split_utf8_chunks(s, JSON_SINCE_CHUNK_CAP)
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            }
        })
        .collect();

    let multi_indices: Vec<usize> = chunked
        .iter()
        .enumerate()
        .filter_map(|(i, v)| (v.len() > 1).then_some(i))
        .collect();

    if multi_indices.is_empty() {
        let fields: Vec<FieldChunkMeta> =
            inputs.into_iter().map(|(s, _)| (s, (None, None))).collect();
        return vec![build(&fields, (1, 1))];
    }

    let empty_meta = |n: usize| -> Vec<FieldChunkMeta> { vec![(String::new(), (None, None)); n] };
    let mut plan: Vec<Vec<FieldChunkMeta>> = Vec::new();
    let short_sum: usize = chunked
        .iter()
        .enumerate()
        .filter(|(i, _)| !multi_indices.contains(i))
        .map(|(_, v)| json_encoded_string_len(&v[0]))
        .sum();
    let repeat_short = short_sum <= JSON_SINCE_CHUNK_CAP;

    let mut placed_short = false;
    for &mi in &multi_indices {
        let tot = chunked[mi].len() as u32;
        for (ci, ch) in chunked[mi].iter().enumerate() {
            let mut row_fields = empty_meta(inputs.len());
            if repeat_short || !placed_short {
                for (si, sv) in chunked.iter().enumerate() {
                    if !multi_indices.contains(&si) {
                        row_fields[si] = (sv[0].clone(), (None, None));
                    }
                }
                placed_short = true;
            }
            row_fields[mi] = (ch.clone(), (Some((ci + 1) as u32), Some(tot)));
            plan.push(row_fields);
        }
    }

    let tot_frags = plan.len() as u32;
    plan.into_iter()
        .enumerate()
        .map(|(i, fields)| build(&fields, ((i + 1) as u32, tot_frags)))
        .collect()
}
