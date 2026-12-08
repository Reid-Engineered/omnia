//! Direct JSON serialization of the unbudgeted whole-sheet `outline` (`CB6`, `CD7`, `CD10`).
//!
//! The general renderer builds an owned row per part so that it can measure, split and elide
//! under a byte budget. With no budget and no element to cut, every row goes out whole, so this
//! writes JSON bytes directly into `out` from the circuit columns. The bytes are identical to
//! serializing the structured [`RenderedDocument`](crate::RenderedDocument), field for field.

use omnia_symbols::SymbolLibrary;

use crate::{
    graph::Circuit,
    journal::{JournalEvent, MemberDisplay, NetEndpoint},
    keys::CircuitKey,
    view::{STRING_TRUNCATE_THRESHOLD, outline::part_symbol_name, since::event_all_strings_within},
};

/// A label text this short cannot make a quoted net key reach the truncation threshold, however
/// it escapes.
const LABEL_ALWAYS_WHOLE: usize = STRING_TRUNCATE_THRESHOLD / 8;

const DIGIT_PAIRS: &[u8; 200] = b"00010203040506070809101112131415161718192021222324252627282930313233343536373839404142434445464748495051525354555657585960616263646566676869707172737475767778798081828384858687888990919293949596979899";
const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

#[inline]
pub(crate) fn push_u32(out: &mut Vec<u8>, mut value: u32) {
    let mut buf = [0u8; 10];
    let mut pos = 10usize;
    while value >= 100 {
        let rem = ((value % 100) as usize) * 2;
        value /= 100;
        pos -= 2;
        buf[pos] = DIGIT_PAIRS[rem];
        buf[pos + 1] = DIGIT_PAIRS[rem + 1];
    }
    if value >= 10 {
        let rem = (value as usize) * 2;
        pos -= 2;
        buf[pos] = DIGIT_PAIRS[rem];
        buf[pos + 1] = DIGIT_PAIRS[rem + 1];
    } else {
        pos -= 1;
        buf[pos] = b'0' + value as u8;
    }
    out.extend_from_slice(&buf[pos..]);
}

#[inline]
pub(crate) fn push_u64(out: &mut Vec<u8>, mut value: u64) {
    let mut buf = [0u8; 20];
    let mut pos = 20usize;
    while value >= 100 {
        let rem = ((value % 100) as usize) * 2;
        value /= 100;
        pos -= 2;
        buf[pos] = DIGIT_PAIRS[rem];
        buf[pos + 1] = DIGIT_PAIRS[rem + 1];
    }
    if value >= 10 {
        let rem = (value as usize) * 2;
        pos -= 2;
        buf[pos] = DIGIT_PAIRS[rem];
        buf[pos + 1] = DIGIT_PAIRS[rem + 1];
    } else {
        pos -= 1;
        buf[pos] = b'0' + value as u8;
    }
    out.extend_from_slice(&buf[pos..]);
}

#[inline]
fn push_hex_u32(out: &mut Vec<u8>, value: u32) {
    if value == 0 {
        out.push(b'0');
        return;
    }
    let mut buf = [0u8; 8];
    let mut pos = 8usize;
    let mut rest = value;
    while rest != 0 {
        pos -= 1;
        buf[pos] = HEX_LOWER[(rest & 0x0f) as usize];
        rest >>= 4;
    }
    out.extend_from_slice(&buf[pos..]);
}

/// Appends `s` as a JSON string literal with bulk-copying for unescaped ASCII/UTF-8 spans.
#[inline]
pub(crate) fn write_json_str(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    write_json_str_inner(out, s);
    out.push(b'"');
}

/// Appends `key` as a JSON string literal matching [`CircuitKey`]'s `Display` (`CK1`).
#[inline]
fn write_json_circuit_key(out: &mut Vec<u8>, key: &CircuitKey) {
    match key {
        CircuitKey::Label(label_text) => write_json_ck9_label_key(out, label_text),
        CircuitKey::Pin { part, pin } => {
            out.extend_from_slice(br#""net:pin:"#);
            push_u32(out, part.0);
            out.push(b'.');
            push_u32(out, *pin);
            out.push(b'"');
        }
        CircuitKey::Wire(wire) => {
            out.extend_from_slice(br#""net:wire:"#);
            push_u32(out, wire.0);
            out.push(b'"');
        }
    }
}

#[inline]
fn write_json_net_endpoint(out: &mut Vec<u8>, ep: &NetEndpoint) {
    out.extend_from_slice(br#"{"key":"#);
    write_json_circuit_key(out, &ep.key);
    out.extend_from_slice(br#","name":"#);
    write_json_str(out, &ep.name);
    out.push(b'}');
}

#[inline]
fn write_json_opt_str(out: &mut Vec<u8>, value: Option<&str>) {
    match value {
        Some(s) => write_json_str(out, s),
        None => out.extend_from_slice(b"null"),
    }
}

/// Writes the whole unbudgeted JSON `since` delta into `out`. Returns `false`, leaving `out`
/// unmodified, if any string exceeds the short-fast-path bound where truncation checks apply.
pub(crate) fn write_whole_since_delta_json(
    to: u64,
    events: &[JournalEvent],
    out: &mut Vec<u8>,
) -> bool {
    if !events
        .iter()
        .all(|ev| event_all_strings_within(ev, LABEL_ALWAYS_WHOLE))
    {
        return false;
    }
    out.clear();
    out.reserve(events.len().saturating_mul(160).saturating_add(128));
    out.extend_from_slice(br#"{"views":[{"view":"since","revision":"#);
    push_u64(out, to);
    out.extend_from_slice(br#","counts":{"shown":"#);
    push_u64(out, events.len() as u64);
    out.extend_from_slice(br#","events":"#);
    push_u64(out, events.len() as u64);
    out.extend_from_slice(br#"},"rows":["#);

    for (idx, event) in events.iter().enumerate() {
        if idx > 0 {
            out.push(b',');
        }
        match event {
            JournalEvent::Split { from, to } => {
                out.extend_from_slice(br#"{"kind":"split","from":"#);
                write_json_net_endpoint(out, from);
                out.extend_from_slice(br#","to":["#);
                for (i, ep) in to.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    write_json_net_endpoint(out, ep);
                }
                out.extend_from_slice(b"]}");
            }
            JournalEvent::Merge { from, to } => {
                out.extend_from_slice(br#"{"kind":"merge","from":["#);
                for (i, ep) in from.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    write_json_net_endpoint(out, ep);
                }
                out.extend_from_slice(br#"],"to":"#);
                write_json_net_endpoint(out, to);
                out.push(b'}');
            }
            JournalEvent::Rename { from, to } => {
                out.extend_from_slice(br#"{"kind":"rename","from":"#);
                write_json_net_endpoint(out, from);
                out.extend_from_slice(br#","to":"#);
                write_json_net_endpoint(out, to);
                out.push(b'}');
            }
            JournalEvent::Move { member, from, to } => {
                out.extend_from_slice(br#"{"kind":"move","member":"#);
                match member {
                    MemberDisplay::Pin {
                        pin,
                        designator,
                        pin_number,
                        ..
                    } => {
                        out.push(b'"');
                        write_json_str_inner(out, designator);
                        match pin_number.as_deref() {
                            Some(num) => {
                                out.push(b'.');
                                write_json_str_inner(out, num);
                            }
                            None => {
                                out.push(b'#');
                                push_u32(out, *pin);
                            }
                        }
                        out.push(b'"');
                    }
                    MemberDisplay::Label { id, .. } => {
                        out.extend_from_slice(br#""label:"#);
                        push_u32(out, id.0);
                        out.push(b'"');
                    }
                }
                out.extend_from_slice(br#","from":"#);
                write_json_net_endpoint(out, from);
                out.extend_from_slice(br#","to":"#);
                write_json_net_endpoint(out, to);
                out.push(b'}');
            }
            JournalEvent::Value {
                part,
                designator,
                from,
                to,
            } => {
                out.extend_from_slice(br#"{"kind":"value","part":"part:"#);
                push_u32(out, part.0);
                out.extend_from_slice(br#"","designator":"#);
                write_json_str(out, designator);
                out.extend_from_slice(br#","from":"#);
                write_json_str(out, from);
                out.extend_from_slice(br#","to":"#);
                write_json_str(out, to);
                out.push(b'}');
            }
            JournalEvent::Param {
                part,
                designator,
                name,
                from,
                to,
            } => {
                out.extend_from_slice(br#"{"kind":"param","part":"part:"#);
                push_u32(out, part.0);
                out.extend_from_slice(br#"","designator":"#);
                write_json_str(out, designator);
                out.extend_from_slice(br#","name":"#);
                write_json_str(out, name);
                out.extend_from_slice(br#","from":"#);
                write_json_opt_str(out, from.as_deref());
                out.extend_from_slice(br#","to":"#);
                write_json_opt_str(out, to.as_deref());
                out.push(b'}');
            }
            JournalEvent::Def {
                part,
                designator,
                from_source_id,
                to_source_id,
                ..
            } => {
                out.extend_from_slice(br#"{"kind":"def","part":"part:"#);
                push_u32(out, part.0);
                out.extend_from_slice(br#"","designator":"#);
                write_json_str(out, designator);
                out.extend_from_slice(br#","from_source_id":"#);
                write_json_str(out, from_source_id);
                out.extend_from_slice(br#","to_source_id":"#);
                write_json_str(out, to_source_id);
                out.push(b'}');
            }
            JournalEvent::Designator { part, from, to } => {
                out.extend_from_slice(br#"{"kind":"designator","part":"part:"#);
                push_u32(out, part.0);
                out.extend_from_slice(br#"","from":"#);
                write_json_str(out, from);
                out.extend_from_slice(br#","to":"#);
                write_json_str(out, to);
                out.push(b'}');
            }
            JournalEvent::Label { label, from, to } => {
                out.extend_from_slice(br#"{"kind":"label","label":"label:"#);
                push_u32(out, label.0);
                out.extend_from_slice(br#"","from":"#);
                write_json_str(out, from);
                out.extend_from_slice(br#","to":"#);
                write_json_str(out, to);
                out.push(b'}');
            }
            JournalEvent::AddPart {
                part,
                designator,
                value,
            } => {
                out.extend_from_slice(br#"{"kind":"add_part","part":"part:"#);
                push_u32(out, part.0);
                out.extend_from_slice(br#"","designator":"#);
                write_json_str(out, designator);
                out.extend_from_slice(br#","value":"#);
                write_json_str(out, value);
                out.push(b'}');
            }
            JournalEvent::RemovePart {
                part,
                designator,
                value,
            } => {
                out.extend_from_slice(br#"{"kind":"remove_part","part":"part:"#);
                push_u32(out, part.0);
                out.extend_from_slice(br#"","designator":"#);
                write_json_str(out, designator);
                out.extend_from_slice(br#","value":"#);
                write_json_str(out, value);
                out.push(b'}');
            }
            JournalEvent::AddLabel { label, text, net } => {
                out.extend_from_slice(br#"{"kind":"add_label","label":"label:"#);
                push_u32(out, label.0);
                out.extend_from_slice(br#"","text":"#);
                write_json_str(out, text);
                if let Some(ep) = net {
                    out.extend_from_slice(br#","net":"#);
                    write_json_net_endpoint(out, ep);
                }
                out.push(b'}');
            }
            JournalEvent::RemoveLabel { label, text, net } => {
                out.extend_from_slice(br#"{"kind":"remove_label","label":"label:"#);
                push_u32(out, label.0);
                out.extend_from_slice(br#"","text":"#);
                write_json_str(out, text);
                if let Some(ep) = net {
                    out.extend_from_slice(br#","net":"#);
                    write_json_net_endpoint(out, ep);
                }
                out.push(b'}');
            }
            JournalEvent::Finding { added, id, handles } => {
                out.extend_from_slice(if *added {
                    br#"{"kind":"finding","added":true,"id":"#
                } else {
                    br#"{"kind":"finding","added":false,"id":"#
                });
                write_json_str(out, id);
                out.extend_from_slice(br#","handles":["#);
                for (i, h) in handles.iter().enumerate() {
                    if i > 0 {
                        out.push(b',');
                    }
                    write_json_str(out, h);
                }
                out.extend_from_slice(b"]}");
            }
        }
    }
    out.extend_from_slice(b"]}]}");
    true
}

/// Appends the escaped body of a JSON string (without surrounding quotes).
#[inline]
fn write_json_str_inner(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b < 0x20 || b == b'"' || b == b'\\' {
            if start < i {
                out.extend_from_slice(&bytes[start..i]);
            }
            let esc: &[u8] = match b {
                b'"' => br#"\""#,
                b'\\' => br#"\\"#,
                0x08 => br#"\b"#,
                0x0c => br#"\f"#,
                b'\n' => br#"\n"#,
                b'\r' => br#"\r"#,
                b'\t' => br#"\t"#,
                other => {
                    out.extend_from_slice(&[
                        b'\\',
                        b'u',
                        b'0',
                        b'0',
                        HEX_LOWER[(other >> 4) as usize],
                        HEX_LOWER[(other & 0x0f) as usize],
                    ]);
                    start = i + 1;
                    continue;
                }
            };
            out.extend_from_slice(esc);
            start = i + 1;
        }
    }
    if start < bytes.len() {
        out.extend_from_slice(&bytes[start..]);
    }
}

/// Appends `net:"<ck9-quoted text>"` already JSON-escaped inside quotes.
fn write_json_ck9_label_key(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(br#""net:\""#);
    let bytes = text.as_bytes();
    if let Some(first_special) = bytes
        .iter()
        .position(|&b| !(0x20..=0x7E).contains(&b) || b == b'"' || b == b'\\')
    {
        out.extend_from_slice(&bytes[..first_special]);
        for ch in text[first_special..].chars() {
            match ch {
                '\\' => out.extend_from_slice(br#"\\\\"#),
                '"' => out.extend_from_slice(br#"\\\""#),
                ' '..='~' => out.push(ch as u8),
                other => {
                    out.extend_from_slice(br#"\\u{"#);
                    push_hex_u32(out, other as u32);
                    out.push(b'}');
                }
            }
        }
    } else {
        out.extend_from_slice(bytes);
    }
    out.extend_from_slice(br#"\"""#);
}

/// Writes the whole outline of `order` into `out`. Returns `false`, leaving `out` unusable, if
/// some string is long enough that the general renderer has to truncate it.
pub(crate) fn write_whole_outline_json(
    circuit: &Circuit,
    symbols: &SymbolLibrary,
    order: &[PartRowRef],
    out: &mut Vec<u8>,
) -> bool {
    out.clear();
    out.reserve(order.len().saturating_mul(288).saturating_add(128));
    out.extend_from_slice(br#"{"views":[{"view":"outline","revision":"#);
    push_u64(out, circuit.revision());
    out.extend_from_slice(br#","counts":{"shown":"#);
    push_u64(out, order.len() as u64);
    out.extend_from_slice(br#","parts":"#);
    push_u64(out, order.len() as u64);
    out.extend_from_slice(br#"},"rows":["#);

    for (part_idx, &row) in order.iter().enumerate() {
        let designator = circuit.part_designator(row);
        let value = circuit.part_value(row);
        if designator.len() > STRING_TRUNCATE_THRESHOLD || value.len() > STRING_TRUNCATE_THRESHOLD {
            return false;
        }
        if part_idx > 0 {
            out.push(b',');
        }
        out.extend_from_slice(br#"{"kind":"part","id":"part:"#);
        push_u32(out, circuit.part_id(row).0);
        out.extend_from_slice(br#"","designator":"#);
        write_json_str(out, designator);
        out.extend_from_slice(br#","symbol":"#);
        write_json_str(out, part_symbol_name(circuit, symbols, row));
        out.extend_from_slice(br#","value":"#);
        write_json_str(out, value);
        out.extend_from_slice(br#","pins":["#);

        for (pin_pos, pin_row) in circuit.part_pin_rows(row).enumerate() {
            if pin_pos > 0 {
                out.push(b',');
            }
            let pin_index = circuit.pin_index(pin_row);
            out.extend_from_slice(br#"{"pin":"#);
            match circuit.pin_number(pin_row) {
                Some(number) => write_json_str(out, number),
                None => {
                    out.extend_from_slice(br##""#"##);
                    push_u32(out, pin_index);
                    out.push(b'"');
                }
            }
            out.extend_from_slice(br#","index":"#);
            push_u32(out, pin_index);

            let net_row = circuit.pin_net_row(pin_row);
            let net = circuit.net_display_name(net_row);
            let key = circuit.net_key(net_row);
            match key {
                CircuitKey::Label(label_text) => {
                    if net.len() > LABEL_ALWAYS_WHOLE || label_text.len() > LABEL_ALWAYS_WHOLE {
                        return false;
                    }
                }
                CircuitKey::Pin { .. } | CircuitKey::Wire(_) => {
                    if net.len() > STRING_TRUNCATE_THRESHOLD {
                        return false;
                    }
                }
            }
            out.extend_from_slice(br#","net":"#);
            write_json_str(out, net);
            out.extend_from_slice(br#","net_key":"#);
            write_json_circuit_key(out, key);
            out.push(b'}');
        }
        out.extend_from_slice(b"]}");
    }
    out.extend_from_slice(b"]}]}");
    true
}

type PartRowRef = crate::graph::PartRow;
