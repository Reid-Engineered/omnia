//! Long-string `CK15` truncation, preview shortening, and `text` view paging (`CTC-view-03`,
//! `CTC-view-05`).

use omnia_doc::Doc;

use crate::{
    graph::Circuit,
    keys::{is_ck9_bare_component, write_ck9_quoted},
};

use super::{
    STRING_PREVIEW_MAX_BYTES, STRING_TRUNCATE_THRESHOLD, ViewError,
    cursor::{CursorPayload, CursorTarget, TextTarget},
    handle::json_encoded_string_len,
};

/// Metadata describing a truncated document string (`CK15`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextTruncation {
    pub handle: String,
    pub total_bytes: usize,
    pub preview_bytes: usize,
    pub omitted_bytes: usize,
}

/// Resolves a `text` handle (`part:<id>:designator`, `part:<id>:value`, or `label:<id>:text`) to
/// the full document string (`CK15`).
pub fn resolve_text_target<'a>(
    circuit: &'a Circuit,
    doc: &'a Doc,
    target: TextTarget,
) -> Result<&'a str, ViewError> {
    match target {
        TextTarget::PartDesignator(id) => {
            let row = circuit
                .part_row(id)
                .ok_or_else(|| ViewError::UnknownHandle {
                    query: target.format_handle(),
                    suggestions: Vec::new(),
                })?;
            Ok(circuit.part_designator(row))
        }
        TextTarget::PartValue(id) => {
            let row = circuit
                .part_row(id)
                .ok_or_else(|| ViewError::UnknownHandle {
                    query: target.format_handle(),
                    suggestions: Vec::new(),
                })?;
            Ok(circuit.part_value(row))
        }
        TextTarget::LabelText(id) => {
            doc.label(id)
                .map(|l| l.text.as_ref())
                .ok_or_else(|| ViewError::UnknownHandle {
                    query: target.format_handle(),
                    suggestions: Vec::new(),
                })
        }
    }
}

/// Parses a `text` handle string (`part:<id>:designator`, `part:<id>:value`, `label:<id>:text`)
/// and resolves it against `(circuit, doc)`.
pub fn parse_and_resolve_text<'a>(
    circuit: &'a Circuit,
    doc: &'a Doc,
    handle: &str,
) -> Result<(TextTarget, &'a str), ViewError> {
    let target = TextTarget::parse_handle(handle).ok_or_else(|| ViewError::UnknownHandle {
        query: handle.to_owned(),
        suggestions: Vec::new(),
    })?;
    let text = resolve_text_target(circuit, doc, target)?;
    Ok((target, text))
}

#[inline]
pub(crate) fn ck9_field_json_escaped_len(s: &str) -> usize {
    if is_ck9_bare_component(s) {
        s.len()
    } else {
        ck9_quoted_json_escaped_len(s)
    }
}

/// Returns the byte length of `s` when CK9-quoted (`"..."`) AND then JSON-string-escaped (for
/// `structuredContent.result.views[*].lines[*]`).
pub(crate) fn ck9_quoted_json_escaped_len(s: &str) -> usize {
    // Outer quotes `"` become `\"` in JSON (2 bytes each, plus outer JSON `"` added by caller).
    let mut len = 4usize;
    for ch in s.chars() {
        len += match ch {
            '\\' => 4, // `\\` in CK9 -> `\\\\` in JSON
            '"' => 4,  // `\"` in CK9 -> `\\\"` in JSON
            ' '..='~' => 1,
            other => {
                // `\u{hex}` in CK9 -> `\\u{hex}` in JSON (+1 for the extra backslash).
                5 + hex_len(other as u32)
            }
        };
    }
    len
}

#[inline]
fn hex_len(v: u32) -> usize {
    if v == 0 {
        1
    } else {
        ((32 - v.leading_zeros()) as usize).div_ceil(4)
    }
}

#[inline]
fn decimal_digits_len(mut n: usize) -> usize {
    let mut len = 1usize;
    while n >= 10 {
        n /= 10;
        len += 1;
    }
    len
}

/// Fits a document string `raw` into `max_channel_bytes` (counting BOTH raw CK9/JSON bytes and
/// JSON-escaped CK9 bytes), truncating with a UTF-8 scalar boundary preview (`<= 256` bytes) and
/// a `text` handle when `raw.len() > 1_024` or when encoded expansion exceeds `max_channel_bytes`
/// (`CK15`, `CTC-view-03`, `CTC-view-05`).
pub(crate) fn fit_document_string(
    raw: &str,
    target: Option<TextTarget>,
    max_channel_bytes: usize,
) -> (String, Option<TextTruncation>) {
    let full_ck9_json = ck9_field_json_escaped_len(raw);
    let full_raw_json = json_encoded_string_len(raw);
    let full_worst = full_ck9_json.max(full_raw_json);

    if (target.is_none() && max_channel_bytes == usize::MAX)
        || (raw.len() <= STRING_TRUNCATE_THRESHOLD && full_worst <= max_channel_bytes)
    {
        return (raw.to_owned(), None);
    }

    let Some(target) = target else {
        // Without a text handle (e.g. a removed historical string), cap to a valid UTF-8 prefix
        // fitting the bounded channel budget.
        let end = longest_utf8_prefix_fitting(raw, STRING_PREVIEW_MAX_BYTES, max_channel_bytes, 0);
        return (raw[..end].to_owned(), None);
    };

    let handle = target.format_handle();
    // Overhead of `+<omitted>(text:<handle>)` in lines/1 (and JSON truncation metadata).
    let suffix_overhead = 1 + decimal_digits_len(raw.len()) + 6 + handle.len() + 1;
    let preview_budget = max_channel_bytes.saturating_sub(suffix_overhead);
    let max_raw_preview = raw.len().min(STRING_PREVIEW_MAX_BYTES);
    let prefix_len = longest_utf8_prefix_fitting(raw, max_raw_preview, preview_budget, 0);

    let preview = raw[..prefix_len].to_owned();
    let omitted = raw.len() - prefix_len;
    let trunc = TextTruncation {
        handle,
        total_bytes: raw.len(),
        preview_bytes: prefix_len,
        omitted_bytes: omitted,
    };
    (preview, Some(trunc))
}

/// Formats a document string in CK9 `lines/1` form, emitting `"<preview>"+<n>(text:<handle>)`
/// when `trunc` is `Some(_)`.
pub(crate) fn write_ck9_possibly_truncated(
    out: &mut String,
    text: &str,
    trunc: Option<&TextTruncation>,
) {
    use std::fmt::Write as _;
    match trunc {
        None => {
            if is_ck9_bare_component(text) {
                out.push_str(text);
            } else {
                let _ = write_ck9_quoted(out, text);
            }
        }
        Some(t) => {
            let _ = write_ck9_quoted(out, text);
            let _ = write!(out, "+{}(text:{})", t.omitted_bytes, t.handle);
        }
    }
}

/// Finds the largest byte offset `<= max_raw_bytes` on a UTF-8 char boundary in `raw` such that
/// its worst-case channel encoding fits inside `max_channel_bytes`.
pub(crate) fn longest_utf8_prefix_fitting(
    raw: &str,
    max_raw_bytes: usize,
    max_channel_bytes: usize,
    min_chars: usize,
) -> usize {
    let mut best = 0usize;
    // Empty CK9 quoted `""` is 4 bytes in JSON-escaped lines (`\"\"`).
    let mut ck9_json_cost = 4usize;
    let mut json_cost = 2usize;

    for (chars_taken, (idx, ch)) in raw.char_indices().enumerate() {
        let next_end = idx + ch.len_utf8();
        if next_end > max_raw_bytes {
            break;
        }
        let add_ck9_json = match ch {
            '\\' | '"' => 4,
            ' '..='~' => 1,
            other => 5 + hex_len(other as u32),
        };
        let add_json = match ch {
            '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
            c if (c as u32) < 0x20 => 6,
            _ => ch.len_utf8(),
        };
        let next_worst = (ck9_json_cost + add_ck9_json).max(json_cost + add_json);
        if next_worst > max_channel_bytes && chars_taken >= min_chars {
            break;
        }
        ck9_json_cost += add_ck9_json;
        json_cost += add_json;
        best = next_end;
    }
    best
}

/// Splits `raw` into non-empty UTF-8 scalar boundary slices, each fitting inside
/// `max_channel_bytes` under both worst-case CK9-JSON and raw-JSON encoding (`CK15`).
pub(crate) fn split_utf8_chunks(raw: &str, max_channel_bytes: usize) -> Vec<&str> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut offset = 0usize;
    while offset < raw.len() {
        let rem = &raw[offset..];
        let taken = longest_utf8_prefix_fitting(rem, rem.len(), max_channel_bytes, 1);
        chunks.push(&raw[offset..offset + taken]);
        offset += taken;
    }
    chunks
}

/// Computes the slice `text[offset..end]` and optional continuation cursor for one page of the
/// `text` view (`CK15`, `CTC-view-03`, `CTC-view-05`).
pub(crate) fn slice_text_page(
    circuit: &Circuit,
    target: TextTarget,
    full_text: &str,
    offset: usize,
    max_slice_channel_bytes: usize,
) -> (usize, usize, Option<(usize, String)>) {
    let offset = offset.min(full_text.len());
    // Ensure offset sits on a valid UTF-8 boundary.
    let offset = if full_text.is_char_boundary(offset) {
        offset
    } else {
        (0..offset)
            .rev()
            .find(|&i| full_text.is_char_boundary(i))
            .unwrap_or(0)
    };

    let rem = &full_text[offset..];
    if rem.is_empty() {
        return (offset, offset, None);
    }

    // Advance by at least 1 Unicode scalar (`CK15`: every running page advances by >= 1 fragment).
    let taken = longest_utf8_prefix_fitting(rem, rem.len(), max_slice_channel_bytes, 1);
    let end = offset + taken;
    if end < full_text.len() {
        let remaining_bytes = full_text.len() - end;
        let next_cursor = CursorPayload::new(
            circuit,
            CursorTarget::Text {
                target,
                byte_offset: u32::try_from(end).expect("text offset fits u32"),
            },
        )
        .encode();
        (offset, end, Some((remaining_bytes, next_cursor)))
    } else {
        (offset, end, None)
    }
}
