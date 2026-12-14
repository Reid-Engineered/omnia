//! `net` view: net summary, aliases, and pageable CD18 member list (`CD8`, `CK7`,
//! `CTC-hub-01`, `CTC-view-03`, section 9.1, section 9.2).

use std::{borrow::Cow, fmt::Write as _};

use serde::{Deserialize, Serialize};

use crate::{
    graph::{Circuit, NetKind, NetRow, PinRow},
    render::ScratchPool,
};

use super::{
    Entity, Resolution, ViewError,
    cursor::TextTarget,
    handle::EntityKinds,
    outline::TextTruncationJson,
    text::{fit_document_string_cow, fit_document_string_into, write_ck9_possibly_truncated},
};

#[inline]
pub(crate) const fn net_kind_str(kind: NetKind) -> &'static str {
    match kind {
        NetKind::Signal => "signal",
        NetKind::Power => "power",
        NetKind::Ground => "ground",
    }
}

/// Member pin entry inside a `net` or `focus` JSON row (`CD18` pin order).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetMemberJson {
    pub handle: String,
    pub part: String,
    pub designator: String,
    pub pin: String,
    pub index: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text_handles: Vec<TextTruncationJson>,
}

/// JSON row for the `net` view (supports `CK15` fragment splitting across `members`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetRowJson {
    pub kind: Cow<'static, str>,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<u32>,
    pub name: String,
    pub net_kind: Cow<'static, str>,
    pub pins: usize,
    pub hub: bool,
    pub ground_reference: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub members: Vec<NetMemberJson>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text_handles: Vec<TextTruncationJson>,
}

/// Resolves a `net` view target handle against `EntityKinds::NET` (`CK13`).
pub(crate) fn resolve_net_handle(circuit: &Circuit, name: &str) -> Result<NetRow, ViewError> {
    match circuit.resolve(name, EntityKinds::NET) {
        Resolution::One(Entity::Net(row)) => Ok(row),
        Resolution::One(_) => unreachable!("EntityKinds::NET only resolves to Net"),
        Resolution::Many {
            candidate_count,
            candidates,
        } => Err(ViewError::AmbiguousHandle {
            query: name.to_owned(),
            candidate_count,
            candidates,
        }),
        Resolution::None { suggestions } => Err(ViewError::UnknownHandle {
            query: name.to_owned(),
            suggestions,
        }),
    }
}

/// Formats one member pin token in `lines/1` (`<des>.<pin>` or `<des>#<idx>`), applying `CK15`
/// truncation if the designator exceeds `max_channel_bytes` or 1,024 bytes.
pub(crate) fn format_member_pin_token(
    circuit: &Circuit,
    pin_row: PinRow,
    max_channel_bytes: usize,
    out: &mut String,
) -> Option<TextTruncationJson> {
    let part_row = circuit.pin_part_row(pin_row);
    let part_id = circuit.part_id(part_row);
    let des = circuit.part_designator(part_row);
    let inner_budget = max_channel_bytes.saturating_sub(24);
    let (des_text, trunc) =
        fit_document_string_cow(des, TextTarget::PartDesignator(part_id), inner_budget);
    write_ck9_possibly_truncated(out, &des_text, trunc.as_ref());
    match circuit.pin_line_label(pin_row) {
        Some(label) => {
            out.push('.');
            crate::keys::push_ck9_field(out, label);
        }
        None => {
            let _ = write!(out, "#{}", circuit.pin_index(pin_row));
        }
    }
    trunc.map(|t| TextTruncationJson::from_trunc("designator", &t))
}

/// Builds a [`NetMemberJson`] reusing pre-allocated strings/vectors (`CINV6`).
pub(crate) fn build_member_json_with(
    circuit: &Circuit,
    pin_row: PinRow,
    max_channel_bytes: usize,
    pool: &mut ScratchPool,
) -> NetMemberJson {
    let part_row = circuit.pin_part_row(pin_row);
    let part_id = circuit.part_id(part_row);
    let pin_idx = circuit.pin_index(pin_row);
    let des = circuit.part_designator(part_row);
    let mut text_handles = pool.take_trunc_vec();
    let mut designator = pool.take_string();
    if let Some(t) = fit_document_string_into(
        des,
        TextTarget::PartDesignator(part_id),
        max_channel_bytes.saturating_sub(64),
        &mut designator,
    ) {
        text_handles.push(TextTruncationJson::from_trunc("designator", &t));
    }
    let mut pin = pool.take_string();
    match circuit.pin_number(pin_row) {
        Some(num) => pin.push_str(num),
        None => {
            let _ = write!(pin, "#{pin_idx}");
        }
    }
    let mut handle = pool.take_string();
    let _ = write!(handle, "part:{}#{pin_idx}", part_id.0);
    let mut part = pool.take_string();
    let _ = write!(part, "part:{}", part_id.0);
    NetMemberJson {
        handle,
        part,
        designator,
        pin,
        index: pin_idx,
        text_handles,
    }
}
