//! Opaque revision-bound cursors (`CK14`, `CK15`, `CINV3`, `CINV7`).
//!
//! Cursors bind the view, its resolved arguments, and the `(lineage, revision)` state in a
//! compact binary payload encoded as `c1_<base64url>` (always <= 64 ASCII `[A-Za-z0-9_-]`
//! characters, so a cursor is always bare in CK9 and never bloats minimum-budget pages).

use std::hash::{Hash, Hasher};

use omnia_doc::{DocLineage, LabelId, PartId, WireId};
use rustc_hash::FxHasher;

use crate::graph::Circuit;

use super::{Entity, ViewError, net_by_cd18_rank, net_cd18_rank};

const CURSOR_PREFIX: &str = "c1_";
const CURSOR_VERSION: u8 = 1;

/// Compact entity reference stored inside a cursor (`CINV2`/`CINV3` slot-order and id-mappable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorEntity {
    Part(PartId),
    Pin {
        part: PartId,
        pin: u32,
    },
    /// Canonical `CD18` rank inside `circuit.net_rows()` (never raw `NetRow` slot index).
    NetRank(u32),
    Wire(WireId),
    Label(LabelId),
}

impl CursorEntity {
    pub fn from_entity(circuit: &Circuit, entity: Entity) -> Self {
        match entity {
            Entity::Part(r) => Self::Part(circuit.part_id(r)),
            Entity::Pin(r) => Self::Pin {
                part: circuit.pin_part_id(r),
                pin: circuit.pin_index(r),
            },
            Entity::Net(r) => Self::NetRank(net_cd18_rank(circuit, r)),
            Entity::Wire(id) => Self::Wire(id),
            Entity::Label(id) => Self::Label(id),
        }
    }

    pub fn to_entity(self, circuit: &Circuit) -> Option<Entity> {
        match self {
            Self::Part(id) => circuit.part_row(id).map(Entity::Part),
            Self::Pin { part, pin } => circuit.pin_row(part, pin).map(Entity::Pin),
            Self::NetRank(rank) => net_by_cd18_rank(circuit, rank).map(Entity::Net),
            Self::Wire(id) => Some(Entity::Wire(id)),
            Self::Label(id) => Some(Entity::Label(id)),
        }
    }
}

/// Target string identified by a `text` handle (`CK15`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextTarget {
    PartDesignator(PartId),
    PartValue(PartId),
    LabelText(LabelId),
}

impl TextTarget {
    /// Formats the bounded `text` handle string (`part:<id>:designator`, `part:<id>:value`, or
    /// `label:<id>:text`).
    pub fn format_handle(self) -> String {
        match self {
            Self::PartDesignator(id) => format!("part:{}:designator", id.0),
            Self::PartValue(id) => format!("part:{}:value", id.0),
            Self::LabelText(id) => format!("label:{}:text", id.0),
        }
    }

    /// Parses a `text` handle string (`part:<id>:designator`, `part:<id>:value`, or
    /// `label:<id>:text`).
    pub fn parse_handle(s: &str) -> Option<Self> {
        if let Some(rest) = s.strip_prefix("part:") {
            if let Some(id_str) = rest.strip_suffix(":designator") {
                let id = parse_u32(id_str)?;
                return Some(Self::PartDesignator(PartId(id)));
            }
            if let Some(id_str) = rest.strip_suffix(":value") {
                let id = parse_u32(id_str)?;
                return Some(Self::PartValue(PartId(id)));
            }
            return None;
        }
        if let Some(rest) = s.strip_prefix("label:")
            && let Some(id_str) = rest.strip_suffix(":text")
        {
            let id = parse_u32(id_str)?;
            return Some(Self::LabelText(LabelId(id)));
        }
        None
    }
}

fn parse_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    s.parse().ok()
}

/// Decoded cursor state (`CK14`, `CINV3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CursorTarget {
    Outline {
        limit: Option<u32>,
        part_pos: u32,
        pin_pos: u32,
    },
    Net {
        net_rank: u32,
        alias_pos: u32,
        member_pos: u32,
        include_header: bool,
    },
    Focus {
        root: CursorEntity,
        depth: u8,
        step_pos: u32,
        sub_pos: u32,
    },
    Since {
        from_rev: u64,
        event_pos: u32,
        sub_pos: u32,
    },
    Findings {
        tier: Option<u8>,
        handle: Option<CursorEntity>,
        finding_pos: u32,
        sub_pos: u32,
    },
    Path {
        from: CursorEntity,
        to: CursorEntity,
        step_pos: u32,
        sub_pos: u32,
    },
    CheckPinOnNet {
        part: PartId,
        pin: u32,
        net_rank: u32,
        step_pos: u32,
    },
    CheckShareNet {
        a: CursorEntity,
        b: CursorEntity,
        step_pos: u32,
    },
    Summary {
        item_pos: u32,
    },
    Text {
        target: TextTarget,
        byte_offset: u32,
    },
}

/// Full decoded cursor payload (`CK14`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorPayload {
    pub lineage_tag: u64,
    pub revision: u64,
    pub target: CursorTarget,
}

#[inline]
pub(crate) fn lineage_tag(lineage: DocLineage) -> u64 {
    let mut h = FxHasher::default();
    lineage.hash(&mut h);
    h.finish()
}

impl CursorPayload {
    /// Constructs a cursor payload bound to `(circuit.lineage(), circuit.revision())`.
    pub fn new(circuit: &Circuit, target: CursorTarget) -> Self {
        Self {
            lineage_tag: lineage_tag(circuit.lineage()),
            revision: circuit.revision(),
            target,
        }
    }

    /// Encodes this payload into `out` reusing `raw` and `out` buffers (`CINV6`).
    pub fn encode_into(&self, raw: &mut Vec<u8>, out: &mut String) {
        raw.clear();
        raw.push(CURSOR_VERSION);
        raw.extend_from_slice(&self.lineage_tag.to_le_bytes());
        write_var_u64(self.revision, raw);
        encode_target(&self.target, raw);

        // 4-byte integrity tag so malformed or truncated cursor strings fail cleanly.
        let mut hasher = FxHasher::default();
        raw.hash(&mut hasher);
        let mac = (hasher.finish() as u32).to_le_bytes();
        raw.extend_from_slice(&mac);

        out.clear();
        out.push_str(CURSOR_PREFIX);
        encode_base64url(raw, out);
    }

    /// Encodes this payload into an opaque `c1_<base64url>` cursor string.
    pub fn encode(&self) -> String {
        let mut raw = Vec::with_capacity(44);
        let mut out = String::with_capacity(72);
        self.encode_into(&mut raw, &mut out);
        out
    }

    /// Decodes an opaque cursor string reusing `raw` scratch (`CINV6`).
    pub(crate) fn decode_with_buf(token: &str, raw: &mut Vec<u8>) -> Result<Self, ViewError> {
        let encoded = token
            .strip_prefix(CURSOR_PREFIX)
            .ok_or(ViewError::InvalidCursor {
                reason: "missing cursor version prefix",
            })?;
        raw.clear();
        if !decode_base64url_into(encoded, raw) {
            return Err(ViewError::InvalidCursor {
                reason: "invalid base64url cursor payload",
            });
        }
        if raw.len() < 1 + 8 + 1 + 1 + 4 {
            return Err(ViewError::InvalidCursor {
                reason: "cursor payload too short",
            });
        }
        let (body, mac_bytes) = raw.split_at(raw.len() - 4);
        let mut hasher = FxHasher::default();
        body.hash(&mut hasher);
        let expected_mac = (hasher.finish() as u32).to_le_bytes();
        if mac_bytes != expected_mac {
            return Err(ViewError::InvalidCursor {
                reason: "cursor checksum mismatch",
            });
        }
        if body[0] != CURSOR_VERSION {
            return Err(ViewError::InvalidCursor {
                reason: "unsupported cursor version",
            });
        }
        let mut pos = 1usize;
        let lineage_tag = read_u64(body, &mut pos)?;
        let revision = read_var_u64(body, &mut pos)?;
        let target = decode_target(body, &mut pos)?;
        if pos != body.len() {
            return Err(ViewError::InvalidCursor {
                reason: "trailing cursor bytes",
            });
        }
        Ok(Self {
            lineage_tag,
            revision,
            target,
        })
    }

    /// Decodes an opaque cursor string without validating against a circuit revision.
    pub fn decode(token: &str) -> Result<Self, ViewError> {
        let mut raw = Vec::with_capacity(44);
        Self::decode_with_buf(token, &mut raw)
    }

    /// Decodes a cursor string reusing `raw` and checks `(circuit.lineage(), circuit.revision())`
    /// (`CK14`, `CINV7`, `CINV6`).
    pub(crate) fn decode_checked_with_buf(
        circuit: &Circuit,
        token: &str,
        raw: &mut Vec<u8>,
    ) -> Result<Self, ViewError> {
        let payload = Self::decode_with_buf(token, raw)?;
        let current_tag = lineage_tag(circuit.lineage());
        if payload.lineage_tag != current_tag || payload.revision != circuit.revision() {
            return Err(ViewError::StaleCursor {
                cursor_revision: payload.revision,
                current_revision: circuit.revision(),
                hint: "re-run the requested view at the current revision",
            });
        }
        Ok(payload)
    }

    /// Decodes a cursor string and checks that it matches `(circuit.lineage(), circuit.revision())`
    /// (`CK14`, `CINV7`).
    pub fn decode_checked(circuit: &Circuit, token: &str) -> Result<Self, ViewError> {
        let mut raw = Vec::with_capacity(44);
        Self::decode_checked_with_buf(circuit, token, &mut raw)
    }
}

fn encode_entity(e: CursorEntity, out: &mut Vec<u8>) {
    match e {
        CursorEntity::Part(id) => {
            out.push(0);
            write_var_u32(id.0, out);
        }
        CursorEntity::Pin { part, pin } => {
            out.push(1);
            write_var_u32(part.0, out);
            write_var_u32(pin, out);
        }
        CursorEntity::NetRank(rank) => {
            out.push(2);
            write_var_u32(rank, out);
        }
        CursorEntity::Wire(id) => {
            out.push(3);
            write_var_u32(id.0, out);
        }
        CursorEntity::Label(id) => {
            out.push(4);
            write_var_u32(id.0, out);
        }
    }
}

fn decode_entity(buf: &[u8], pos: &mut usize) -> Result<CursorEntity, ViewError> {
    let tag = read_u8(buf, pos)?;
    match tag {
        0 => Ok(CursorEntity::Part(PartId(read_var_u32(buf, pos)?))),
        1 => Ok(CursorEntity::Pin {
            part: PartId(read_var_u32(buf, pos)?),
            pin: read_var_u32(buf, pos)?,
        }),
        2 => Ok(CursorEntity::NetRank(read_var_u32(buf, pos)?)),
        3 => Ok(CursorEntity::Wire(WireId(read_var_u32(buf, pos)?))),
        4 => Ok(CursorEntity::Label(LabelId(read_var_u32(buf, pos)?))),
        _ => Err(ViewError::InvalidCursor {
            reason: "invalid cursor entity tag",
        }),
    }
}

fn encode_target(target: &CursorTarget, out: &mut Vec<u8>) {
    match target {
        CursorTarget::Outline {
            limit,
            part_pos,
            pin_pos,
        } => {
            out.push(0);
            match limit {
                Some(l) => {
                    out.push(1);
                    write_var_u32(*l, out);
                }
                None => out.push(0),
            }
            write_var_u32(*part_pos, out);
            write_var_u32(*pin_pos, out);
        }
        CursorTarget::Net {
            net_rank,
            alias_pos,
            member_pos,
            include_header,
        } => {
            out.push(1);
            write_var_u32(*net_rank, out);
            write_var_u32(*alias_pos, out);
            write_var_u32(*member_pos, out);
            out.push(u8::from(*include_header));
        }
        CursorTarget::Focus {
            root,
            depth,
            step_pos,
            sub_pos,
        } => {
            out.push(2);
            encode_entity(*root, out);
            out.push(*depth);
            write_var_u32(*step_pos, out);
            write_var_u32(*sub_pos, out);
        }
        CursorTarget::Since {
            from_rev,
            event_pos,
            sub_pos,
        } => {
            out.push(3);
            write_var_u64(*from_rev, out);
            write_var_u32(*event_pos, out);
            write_var_u32(*sub_pos, out);
        }
        CursorTarget::Findings {
            tier,
            handle,
            finding_pos,
            sub_pos,
        } => {
            out.push(4);
            match tier {
                Some(t) => {
                    out.push(1);
                    out.push(*t);
                }
                None => out.push(0),
            }
            match handle {
                Some(h) => {
                    out.push(1);
                    encode_entity(*h, out);
                }
                None => out.push(0),
            }
            write_var_u32(*finding_pos, out);
            write_var_u32(*sub_pos, out);
        }
        CursorTarget::Path {
            from,
            to,
            step_pos,
            sub_pos,
        } => {
            out.push(5);
            encode_entity(*from, out);
            encode_entity(*to, out);
            write_var_u32(*step_pos, out);
            write_var_u32(*sub_pos, out);
        }
        CursorTarget::CheckPinOnNet {
            part,
            pin,
            net_rank,
            step_pos,
        } => {
            out.push(6);
            write_var_u32(part.0, out);
            write_var_u32(*pin, out);
            write_var_u32(*net_rank, out);
            write_var_u32(*step_pos, out);
        }
        CursorTarget::CheckShareNet { a, b, step_pos } => {
            out.push(7);
            encode_entity(*a, out);
            encode_entity(*b, out);
            write_var_u32(*step_pos, out);
        }
        CursorTarget::Summary { item_pos } => {
            out.push(8);
            write_var_u32(*item_pos, out);
        }
        CursorTarget::Text {
            target,
            byte_offset,
        } => {
            out.push(9);
            match target {
                TextTarget::PartDesignator(id) => {
                    out.push(0);
                    write_var_u32(id.0, out);
                }
                TextTarget::PartValue(id) => {
                    out.push(1);
                    write_var_u32(id.0, out);
                }
                TextTarget::LabelText(id) => {
                    out.push(2);
                    write_var_u32(id.0, out);
                }
            }
            write_var_u32(*byte_offset, out);
        }
    }
}

fn decode_target(buf: &[u8], pos: &mut usize) -> Result<CursorTarget, ViewError> {
    let tag = read_u8(buf, pos)?;
    match tag {
        0 => {
            let has_limit = read_u8(buf, pos)?;
            let limit = match has_limit {
                0 => None,
                1 => Some(read_var_u32(buf, pos)?),
                _ => {
                    return Err(ViewError::InvalidCursor {
                        reason: "invalid outline limit flag",
                    });
                }
            };
            let part_pos = read_var_u32(buf, pos)?;
            let pin_pos = read_var_u32(buf, pos)?;
            Ok(CursorTarget::Outline {
                limit,
                part_pos,
                pin_pos,
            })
        }
        1 => {
            let net_rank = read_var_u32(buf, pos)?;
            let alias_pos = read_var_u32(buf, pos)?;
            let member_pos = read_var_u32(buf, pos)?;
            let include_header = match read_u8(buf, pos)? {
                0 => false,
                1 => true,
                _ => {
                    return Err(ViewError::InvalidCursor {
                        reason: "invalid net header flag",
                    });
                }
            };
            Ok(CursorTarget::Net {
                net_rank,
                alias_pos,
                member_pos,
                include_header,
            })
        }
        2 => {
            let root = decode_entity(buf, pos)?;
            let depth = read_u8(buf, pos)?;
            let step_pos = read_var_u32(buf, pos)?;
            let sub_pos = read_var_u32(buf, pos)?;
            Ok(CursorTarget::Focus {
                root,
                depth,
                step_pos,
                sub_pos,
            })
        }
        3 => {
            let from_rev = read_var_u64(buf, pos)?;
            let event_pos = read_var_u32(buf, pos)?;
            let sub_pos = read_var_u32(buf, pos)?;
            Ok(CursorTarget::Since {
                from_rev,
                event_pos,
                sub_pos,
            })
        }
        4 => {
            let tier = match read_u8(buf, pos)? {
                0 => None,
                1 => Some(read_u8(buf, pos)?),
                _ => {
                    return Err(ViewError::InvalidCursor {
                        reason: "invalid findings tier flag",
                    });
                }
            };
            let handle = match read_u8(buf, pos)? {
                0 => None,
                1 => Some(decode_entity(buf, pos)?),
                _ => {
                    return Err(ViewError::InvalidCursor {
                        reason: "invalid findings handle flag",
                    });
                }
            };
            let finding_pos = read_var_u32(buf, pos)?;
            let sub_pos = read_var_u32(buf, pos)?;
            Ok(CursorTarget::Findings {
                tier,
                handle,
                finding_pos,
                sub_pos,
            })
        }
        5 => {
            let from = decode_entity(buf, pos)?;
            let to = decode_entity(buf, pos)?;
            let step_pos = read_var_u32(buf, pos)?;
            let sub_pos = read_var_u32(buf, pos)?;
            Ok(CursorTarget::Path {
                from,
                to,
                step_pos,
                sub_pos,
            })
        }
        6 => {
            let part = PartId(read_var_u32(buf, pos)?);
            let pin = read_var_u32(buf, pos)?;
            let net_rank = read_var_u32(buf, pos)?;
            let step_pos = read_var_u32(buf, pos)?;
            Ok(CursorTarget::CheckPinOnNet {
                part,
                pin,
                net_rank,
                step_pos,
            })
        }
        7 => {
            let a = decode_entity(buf, pos)?;
            let b = decode_entity(buf, pos)?;
            let step_pos = read_var_u32(buf, pos)?;
            Ok(CursorTarget::CheckShareNet { a, b, step_pos })
        }
        8 => {
            let item_pos = read_var_u32(buf, pos)?;
            Ok(CursorTarget::Summary { item_pos })
        }
        9 => {
            let kind = read_u8(buf, pos)?;
            let id = read_var_u32(buf, pos)?;
            let target = match kind {
                0 => TextTarget::PartDesignator(PartId(id)),
                1 => TextTarget::PartValue(PartId(id)),
                2 => TextTarget::LabelText(LabelId(id)),
                _ => {
                    return Err(ViewError::InvalidCursor {
                        reason: "invalid text target kind",
                    });
                }
            };
            let byte_offset = read_var_u32(buf, pos)?;
            Ok(CursorTarget::Text {
                target,
                byte_offset,
            })
        }
        _ => Err(ViewError::InvalidCursor {
            reason: "unknown cursor view tag",
        }),
    }
}

fn read_u8(buf: &[u8], pos: &mut usize) -> Result<u8, ViewError> {
    let b = *buf.get(*pos).ok_or(ViewError::InvalidCursor {
        reason: "unexpected end of cursor",
    })?;
    *pos += 1;
    Ok(b)
}

fn read_u64(buf: &[u8], pos: &mut usize) -> Result<u64, ViewError> {
    let slice = buf.get(*pos..(*pos + 8)).ok_or(ViewError::InvalidCursor {
        reason: "unexpected end of cursor",
    })?;
    *pos += 8;
    Ok(u64::from_le_bytes(slice.try_into().expect("8 bytes")))
}

fn write_var_u32(mut v: u32, out: &mut Vec<u8>) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn write_var_u64(mut v: u64, out: &mut Vec<u8>) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn read_var_u32(buf: &[u8], pos: &mut usize) -> Result<u32, ViewError> {
    let mut result = 0u32;
    let mut shift = 0u32;
    for _ in 0..5 {
        let byte = read_u8(buf, pos)?;
        let low = u32::from(byte & 0x7f);
        if shift == 28 && (byte & 0x70) != 0 {
            return Err(ViewError::InvalidCursor {
                reason: "varint u32 overflow",
            });
        }
        result |= low << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err(ViewError::InvalidCursor {
        reason: "unterminated varint u32",
    })
}

fn read_var_u64(buf: &[u8], pos: &mut usize) -> Result<u64, ViewError> {
    let mut result = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let byte = read_u8(buf, pos)?;
        let low = u64::from(byte & 0x7f);
        if shift == 63 && (byte & 0x7e) != 0 {
            return Err(ViewError::InvalidCursor {
                reason: "varint u64 overflow",
            });
        }
        result |= low << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    Err(ViewError::InvalidCursor {
        reason: "unterminated varint u64",
    })
}

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_base64url(input: &[u8], out: &mut String) {
    let mut i = 0usize;
    while i + 3 <= input.len() {
        let n =
            (u32::from(input[i]) << 16) | (u32::from(input[i + 1]) << 8) | u32::from(input[i + 2]);
        out.push(B64_ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(B64_ALPHABET[((n >> 6) & 63) as usize] as char);
        out.push(B64_ALPHABET[(n & 63) as usize] as char);
        i += 3;
    }
    match input.len() - i {
        1 => {
            let n = u32::from(input[i]) << 16;
            out.push(B64_ALPHABET[((n >> 18) & 63) as usize] as char);
            out.push(B64_ALPHABET[((n >> 12) & 63) as usize] as char);
        }
        2 => {
            let n = (u32::from(input[i]) << 16) | (u32::from(input[i + 1]) << 8);
            out.push(B64_ALPHABET[((n >> 18) & 63) as usize] as char);
            out.push(B64_ALPHABET[((n >> 12) & 63) as usize] as char);
            out.push(B64_ALPHABET[((n >> 6) & 63) as usize] as char);
        }
        _ => {}
    }
}

fn decode_base64url_into(input: &str, out: &mut Vec<u8>) -> bool {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return false;
    }
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        let Some(a) = b64_val(bytes[i]) else {
            return false;
        };
        let Some(b) = b64_val(bytes[i + 1]) else {
            return false;
        };
        let Some(c) = b64_val(bytes[i + 2]) else {
            return false;
        };
        let Some(d) = b64_val(bytes[i + 3]) else {
            return false;
        };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
        i += 4;
    }
    match bytes.len() - i {
        2 => {
            let Some(a) = b64_val(bytes[i]) else {
                return false;
            };
            let Some(b) = b64_val(bytes[i + 1]) else {
                return false;
            };
            let n = (a << 18) | (b << 12);
            out.push((n >> 16) as u8);
        }
        3 => {
            let Some(a) = b64_val(bytes[i]) else {
                return false;
            };
            let Some(b) = b64_val(bytes[i + 1]) else {
                return false;
            };
            let Some(c) = b64_val(bytes[i + 2]) else {
                return false;
            };
            let n = (a << 18) | (b << 12) | (c << 6);
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
        }
        _ => {}
    }
    true
}

#[inline]
fn b64_val(b: u8) -> Option<u32> {
    match b {
        b'A'..=b'Z' => Some(u32::from(b - b'A')),
        b'a'..=b'z' => Some(u32::from(b - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(b - b'0') + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}
