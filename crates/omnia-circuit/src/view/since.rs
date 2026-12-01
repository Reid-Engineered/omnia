//! `since` view over `(&Circuit, &Journal)` (`CD6`, `CK8`, `CTC-since-01`..`06`, section 9.1).

use serde::{Deserialize, Serialize};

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
    text::{ck9_field_json_escaped_len, fit_document_string, write_ck9_possibly_truncated},
};

/// JSON row for a `since` event or truncation marker (`CD6`, `CK8`).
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
        to: Vec<NetEndpointJson>,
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
        to: NetEndpointJson,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Rename {
        from: NetEndpointJson,
        to: NetEndpointJson,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Move {
        member: String,
        from: NetEndpointJson,
        to: NetEndpointJson,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Value {
        part: String,
        designator: String,
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Param {
        part: String,
        designator: String,
        name: String,
        from: Option<String>,
        to: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Def {
        part: String,
        designator: String,
        from_source_id: String,
        to_source_id: String,
    },
    Designator {
        part: String,
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    Label {
        label: String,
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    AddPart {
        part: String,
        designator: String,
        value: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    RemovePart {
        part: String,
        designator: String,
        value: String,
    },
    AddLabel {
        label: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        net: Option<NetEndpointJson>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        text_handles: Vec<TextTruncationJson>,
    },
    RemoveLabel {
        label: String,
        text: String,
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
    pub name: String,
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

/// Formats a [`JournalEvent`] as a `lines/1` `E` line with `CK15` bounding for oversized strings.
pub(crate) fn format_since_event_line(
    circuit: &Circuit,
    event: &JournalEvent,
    max_field_bytes: usize,
    out: &mut String,
) {
    out.clear();
    if event_fits_untruncated(event, max_field_bytes) {
        event.format_ck9_line(out);
        return;
    }

    use std::fmt::Write as _;
    match event {
        JournalEvent::Split { from, to } => {
            out.push_str("E split ");
            push_endpoint_budgeted(circuit, from, max_field_bytes, out);
            out.push_str(" ->");
            for dst in to {
                out.push(' ');
                push_endpoint_budgeted(circuit, dst, max_field_bytes, out);
            }
        }
        JournalEvent::Merge { from, to } => {
            out.push_str("E merge");
            for src in from {
                out.push(' ');
                push_endpoint_budgeted(circuit, src, max_field_bytes, out);
            }
            out.push_str(" -> ");
            push_endpoint_budgeted(circuit, to, max_field_bytes, out);
        }
        JournalEvent::Rename { from, to } => {
            out.push_str("E rename ");
            push_endpoint_budgeted(circuit, from, max_field_bytes, out);
            out.push_str(" -> ");
            push_endpoint_budgeted(circuit, to, max_field_bytes, out);
        }
        JournalEvent::Move { member, from, to } => {
            out.push_str("E move ");
            push_member_budgeted(circuit, member, max_field_bytes, out);
            out.push(' ');
            push_endpoint_budgeted(circuit, from, max_field_bytes, out);
            out.push_str(" -> ");
            push_endpoint_budgeted(circuit, to, max_field_bytes, out);
        }
        JournalEvent::Value {
            part,
            designator,
            from,
            to,
        } => {
            out.push_str("E value ");
            let des_target = circuit
                .part_row(*part)
                .map(|_| TextTarget::PartDesignator(*part));
            let (d, dt) = fit_document_string(designator, des_target, max_field_bytes);
            write_ck9_possibly_truncated(out, &d, dt.as_ref());
            out.push(' ');
            let (f, ft) = fit_document_string(from, None, max_field_bytes);
            write_ck9_possibly_truncated(out, &f, ft.as_ref());
            out.push_str(" -> ");
            let val_target = circuit
                .part_row(*part)
                .map(|_| TextTarget::PartValue(*part));
            let (t, tt) = fit_document_string(to, val_target, max_field_bytes);
            write_ck9_possibly_truncated(out, &t, tt.as_ref());
        }
        JournalEvent::Designator { part, from, to } => {
            out.push_str("E designator ");
            let (f, ft) = fit_document_string(from, None, max_field_bytes);
            write_ck9_possibly_truncated(out, &f, ft.as_ref());
            out.push_str(" -> ");
            let des_target = circuit
                .part_row(*part)
                .map(|_| TextTarget::PartDesignator(*part));
            let (t, tt) = fit_document_string(to, des_target, max_field_bytes);
            write_ck9_possibly_truncated(out, &t, tt.as_ref());
        }
        JournalEvent::Label { label, from, to } => {
            let _ = write!(out, "E label label:{} ", label.0);
            let (f, ft) = fit_document_string(from, None, max_field_bytes);
            write_ck9_possibly_truncated(out, &f, ft.as_ref());
            out.push_str(" -> ");
            let lbl_target = Some(TextTarget::LabelText(*label));
            let (t, tt) = fit_document_string(to, lbl_target, max_field_bytes);
            write_ck9_possibly_truncated(out, &t, tt.as_ref());
        }
        JournalEvent::AddPart {
            part,
            designator,
            value,
        } => {
            let _ = write!(out, "E add part:{} ", part.0);
            let des_target = circuit
                .part_row(*part)
                .map(|_| TextTarget::PartDesignator(*part));
            let (d, dt) = fit_document_string(designator, des_target, max_field_bytes);
            write_ck9_possibly_truncated(out, &d, dt.as_ref());
            out.push(' ');
            let val_target = circuit
                .part_row(*part)
                .map(|_| TextTarget::PartValue(*part));
            let (v, vt) = fit_document_string(value, val_target, max_field_bytes);
            write_ck9_possibly_truncated(out, &v, vt.as_ref());
        }
        JournalEvent::AddLabel { label, text, net } => {
            let _ = write!(out, "E add label:{} ", label.0);
            let (t, tt) =
                fit_document_string(text, Some(TextTarget::LabelText(*label)), max_field_bytes);
            write_ck9_possibly_truncated(out, &t, tt.as_ref());
            if let Some(net) = net {
                out.push(' ');
                push_endpoint_budgeted(circuit, net, max_field_bytes, out);
            }
        }
        JournalEvent::Param {
            part,
            designator,
            name,
            from,
            to,
        } => {
            out.push_str("E param ");
            let des_target = circuit
                .part_row(*part)
                .map(|_| TextTarget::PartDesignator(*part));
            let (d, dt) = fit_document_string(designator, des_target, max_field_bytes);
            write_ck9_possibly_truncated(out, &d, dt.as_ref());
            out.push(' ');
            push_ck9_field(out, name);
            out.push(' ');
            let (f, ft) = fit_document_string(from.as_deref().unwrap_or(""), None, max_field_bytes);
            write_ck9_possibly_truncated(out, &f, ft.as_ref());
            out.push_str(" -> ");
            let (t, tt) = fit_document_string(to.as_deref().unwrap_or(""), None, max_field_bytes);
            write_ck9_possibly_truncated(out, &t, tt.as_ref());
        }
        other => other.format_ck9_line(out),
    }
}

fn event_fits_untruncated(event: &JournalEvent, max_field_bytes: usize) -> bool {
    if max_field_bytes == usize::MAX {
        return true;
    }
    let fits = |s: &str| {
        s.len() <= STRING_TRUNCATE_THRESHOLD
            && ck9_field_json_escaped_len(s) <= max_field_bytes
            && json_encoded_string_len(s) <= max_field_bytes
    };
    match event {
        JournalEvent::Split { from, to } => fits(&from.name) && to.iter().all(|e| fits(&e.name)),
        JournalEvent::Merge { from, to } => from.iter().all(|e| fits(&e.name)) && fits(&to.name),
        JournalEvent::Rename { from, to } => fits(&from.name) && fits(&to.name),
        JournalEvent::Move { member, from, to } => {
            let member_ok = match member {
                MemberDisplay::Pin {
                    designator,
                    pin_number,
                    ..
                } => fits(designator) && pin_number.as_deref().is_none_or(fits),
                MemberDisplay::Label { text, .. } => fits(text),
            };
            member_ok && fits(&from.name) && fits(&to.name)
        }
        JournalEvent::Value {
            designator,
            from,
            to,
            ..
        } => fits(designator) && fits(from) && fits(to),
        JournalEvent::Param {
            designator,
            name,
            from,
            to,
            ..
        } => {
            fits(designator)
                && fits(name)
                && from.as_deref().is_none_or(fits)
                && to.as_deref().is_none_or(fits)
        }
        JournalEvent::Def {
            designator,
            from_source_id,
            to_source_id,
            ..
        } => fits(designator) && fits(from_source_id) && fits(to_source_id),
        JournalEvent::Designator { from, to, .. } => fits(from) && fits(to),
        JournalEvent::Label { from, to, .. } => fits(from) && fits(to),
        JournalEvent::AddPart {
            designator, value, ..
        }
        | JournalEvent::RemovePart {
            designator, value, ..
        } => fits(designator) && fits(value),
        JournalEvent::AddLabel { text, net, .. } | JournalEvent::RemoveLabel { text, net, .. } => {
            fits(text) && net.as_ref().is_none_or(|n| fits(&n.name))
        }
        JournalEvent::Finding { id, handles, .. } => fits(id) && handles.iter().all(|h| fits(h)),
    }
}

pub(crate) fn push_endpoint_budgeted(
    circuit: &Circuit,
    ep: &NetEndpoint,
    max_field_bytes: usize,
    out: &mut String,
) {
    if let Some(net_ref) = circuit.net_by_key(&ep.key) {
        format_net_name_budgeted(circuit, net_ref.row(), max_field_bytes, out);
        return;
    }
    let (s, t) = fit_document_string(&ep.name, None, max_field_bytes);
    match (&t, &ep.key) {
        (None, CircuitKey::Pin { .. } | CircuitKey::Wire(_))
            if ep.name.len() <= STRING_TRUNCATE_THRESHOLD =>
        {
            out.push_str(&ep.name);
        }
        _ => write_ck9_possibly_truncated(out, &s, t.as_ref()),
    }
}

fn push_member_budgeted(
    circuit: &Circuit,
    member: &MemberDisplay,
    max_field_bytes: usize,
    out: &mut String,
) {
    use std::fmt::Write as _;
    match member {
        MemberDisplay::Pin {
            part,
            pin,
            designator,
            pin_number,
        } => {
            let target = circuit
                .part_row(*part)
                .map(|_| TextTarget::PartDesignator(*part));
            let (d, dt) = fit_document_string(designator, target, max_field_bytes);
            write_ck9_possibly_truncated(out, &d, dt.as_ref());
            match pin_number.as_deref() {
                Some(num) => {
                    out.push('.');
                    push_ck9_field(out, num);
                }
                None => {
                    let _ = write!(out, "#{pin}");
                }
            }
        }
        MemberDisplay::Label { id, .. } => {
            let _ = write!(out, "label:{}", id.0);
        }
    }
}

/// Converts a [`JournalEvent`] to [`SinceRowJson`] with `CK15` bounding.
pub(crate) fn event_to_json(
    circuit: &Circuit,
    event: &JournalEvent,
    max_field_bytes: usize,
) -> SinceRowJson {
    let conv_ep = |ep: &NetEndpoint, handles: &mut Vec<TextTruncationJson>| -> NetEndpointJson {
        if let Some(net_ref) = circuit.net_by_key(&ep.key) {
            let nr = net_ref.row();
            let (key, kt) = format_net_key_bounded(circuit, nr, max_field_bytes);
            if let Some(t) = kt {
                handles.push(TextTruncationJson::from_trunc("key", &t));
            }
            let target = match circuit.net_key(nr) {
                CircuitKey::Label(_) => circuit
                    .net_labels(nr)
                    .first()
                    .copied()
                    .map(TextTarget::LabelText),
                _ => None,
            };
            let (name, nt) = fit_document_string(&ep.name, target, max_field_bytes);
            if let Some(t) = nt {
                handles.push(TextTruncationJson::from_trunc("name", &t));
            }
            NetEndpointJson { key, name }
        } else {
            let (key, _) = fit_document_string(&ep.key.to_string(), None, max_field_bytes);
            let (name, _) = fit_document_string(&ep.name, None, max_field_bytes);
            NetEndpointJson { key, name }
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
                to: to_j,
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
                to: to_j,
                text_handles,
            }
        }
        JournalEvent::Rename { from, to } => {
            let mut text_handles = Vec::new();
            let from_j = conv_ep(from, &mut text_handles);
            let to_j = conv_ep(to, &mut text_handles);
            SinceRowJson::Rename {
                from: from_j,
                to: to_j,
                text_handles,
            }
        }
        JournalEvent::Move { member, from, to } => {
            let mut text_handles = Vec::new();
            let mut m_buf = String::new();
            push_member_budgeted(circuit, member, max_field_bytes, &mut m_buf);
            let from_j = conv_ep(from, &mut text_handles);
            let to_j = conv_ep(to, &mut text_handles);
            SinceRowJson::Move {
                member: m_buf,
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
            let (d, dt) = fit_document_string(
                designator,
                circuit
                    .part_row(*part)
                    .map(|_| TextTarget::PartDesignator(*part)),
                max_field_bytes,
            );
            if let Some(t) = dt {
                text_handles.push(TextTruncationJson::from_trunc("designator", &t));
            }
            let (f, _) = fit_document_string(from, None, max_field_bytes);
            let (t_str, tt) = fit_document_string(
                to,
                circuit
                    .part_row(*part)
                    .map(|_| TextTarget::PartValue(*part)),
                max_field_bytes,
            );
            if let Some(t) = tt {
                text_handles.push(TextTruncationJson::from_trunc("to", &t));
            }
            SinceRowJson::Value {
                part: format!("part:{}", part.0),
                designator: d,
                from: f,
                to: t_str,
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
            let (d, dt) = fit_document_string(
                designator,
                circuit
                    .part_row(*part)
                    .map(|_| TextTarget::PartDesignator(*part)),
                max_field_bytes,
            );
            if let Some(t) = dt {
                text_handles.push(TextTruncationJson::from_trunc("designator", &t));
            }
            SinceRowJson::Param {
                part: format!("part:{}", part.0),
                designator: d,
                name: name.to_string(),
                from: from
                    .as_deref()
                    .map(|s| fit_document_string(s, None, max_field_bytes).0),
                to: to
                    .as_deref()
                    .map(|s| fit_document_string(s, None, max_field_bytes).0),
                text_handles,
            }
        }
        JournalEvent::Def {
            part,
            designator,
            from_source_id,
            to_source_id,
            ..
        } => SinceRowJson::Def {
            part: format!("part:{}", part.0),
            designator: designator.to_string(),
            from_source_id: from_source_id.to_string(),
            to_source_id: to_source_id.to_string(),
        },
        JournalEvent::Designator { part, from, to } => {
            let mut text_handles = Vec::new();
            let (f, _) = fit_document_string(from, None, max_field_bytes);
            let (t_str, tt) = fit_document_string(
                to,
                circuit
                    .part_row(*part)
                    .map(|_| TextTarget::PartDesignator(*part)),
                max_field_bytes,
            );
            if let Some(t) = tt {
                text_handles.push(TextTruncationJson::from_trunc("to", &t));
            }
            SinceRowJson::Designator {
                part: format!("part:{}", part.0),
                from: f,
                to: t_str,
                text_handles,
            }
        }
        JournalEvent::Label { label, from, to } => {
            let mut text_handles = Vec::new();
            let (f, _) = fit_document_string(from, None, max_field_bytes);
            let (t_str, tt) =
                fit_document_string(to, Some(TextTarget::LabelText(*label)), max_field_bytes);
            if let Some(t) = tt {
                text_handles.push(TextTruncationJson::from_trunc("to", &t));
            }
            SinceRowJson::Label {
                label: format!("label:{}", label.0),
                from: f,
                to: t_str,
                text_handles,
            }
        }
        JournalEvent::AddPart {
            part,
            designator,
            value,
        } => {
            let mut text_handles = Vec::new();
            let (d, dt) = fit_document_string(
                designator,
                circuit
                    .part_row(*part)
                    .map(|_| TextTarget::PartDesignator(*part)),
                max_field_bytes,
            );
            if let Some(t) = dt {
                text_handles.push(TextTruncationJson::from_trunc("designator", &t));
            }
            let (v, vt) = fit_document_string(
                value,
                circuit
                    .part_row(*part)
                    .map(|_| TextTarget::PartValue(*part)),
                max_field_bytes,
            );
            if let Some(t) = vt {
                text_handles.push(TextTruncationJson::from_trunc("value", &t));
            }
            SinceRowJson::AddPart {
                part: format!("part:{}", part.0),
                designator: d,
                value: v,
                text_handles,
            }
        }
        JournalEvent::RemovePart {
            part,
            designator,
            value,
        } => SinceRowJson::RemovePart {
            part: format!("part:{}", part.0),
            designator: fit_document_string(designator, None, max_field_bytes).0,
            value: fit_document_string(value, None, max_field_bytes).0,
        },
        JournalEvent::AddLabel { label, text, net } => {
            let mut text_handles = Vec::new();
            let (t_str, tt) =
                fit_document_string(text, Some(TextTarget::LabelText(*label)), max_field_bytes);
            if let Some(t) = tt {
                text_handles.push(TextTruncationJson::from_trunc("text", &t));
            }
            let net_j = net.as_ref().map(|n| conv_ep(n, &mut text_handles));
            SinceRowJson::AddLabel {
                label: format!("label:{}", label.0),
                text: t_str,
                net: net_j,
                text_handles,
            }
        }
        JournalEvent::RemoveLabel { label, text, net } => {
            let mut dummy = Vec::new();
            let net_j = net.as_ref().map(|n| conv_ep(n, &mut dummy));
            SinceRowJson::RemoveLabel {
                label: format!("label:{}", label.0),
                text: fit_document_string(text, None, max_field_bytes).0,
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
