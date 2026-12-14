//! Handle parsing, resolution, `ambiguous_handle` bounded prefixes, and closeness-ordered
//! unknown-handle suggestions (`CK13`, `CINV13`, `CTC-handle-01`, `CTC-handle-02`).

use std::{borrow::Cow, fmt::Write as _};

use omnia_doc::{Doc, LabelId, PartId, WireId};
use smallvec::SmallVec;

use crate::{
    graph::{Circuit, NetRow, PartRow, PinRow, ROW_NONE},
    keys::{CircuitKey, is_ck9_bare_component},
};

/// Bitmask of entity kinds accepted by a view argument (`CK13`, section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntityKinds(u8);

impl EntityKinds {
    pub const PART: Self = Self(1 << 0);
    pub const PIN: Self = Self(1 << 1);
    pub const NET: Self = Self(1 << 2);
    pub const WIRE: Self = Self(1 << 3);
    pub const LABEL: Self = Self(1 << 4);
    pub const ALL: Self = Self(0b0001_1111);

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

/// Concrete resolved entity in [`Circuit`] (`CK13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Entity {
    Part(PartRow),
    Pin(PinRow),
    Net(NetRow),
    Wire(WireId),
    Label(LabelId),
}

impl Entity {
    /// Formats the canonical unambiguous typed handle for this entity (`CK13`).
    pub fn typed_handle(self, circuit: &Circuit) -> String {
        let mut out = String::new();
        self.write_typed_handle(circuit, &mut out);
        out
    }

    /// Appends the canonical unambiguous typed handle for this entity (`CK13`).
    pub fn write_typed_handle(self, circuit: &Circuit, out: &mut String) {
        match self {
            Self::Part(row) => {
                let _ = write!(out, "part:{}", circuit.part_id(row).0);
            }
            Self::Pin(row) => {
                let _ = write!(
                    out,
                    "part:{}#{}",
                    circuit.pin_part_id(row).0,
                    circuit.pin_index(row)
                );
            }
            Self::Net(row) => {
                let _ = write!(out, "{}", circuit.net_key(row));
            }
            Self::Wire(id) => {
                let _ = write!(out, "wire:{}", id.0);
            }
            Self::Label(id) => {
                let _ = write!(out, "label:{}", id.0);
            }
        }
    }
}

/// Result of [`Circuit::resolve`] (`CK13`, section 12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// Unambiguous single match.
    One(Entity),
    /// Multiple entities matched an alias: carries exact total count and sorted typed handles
    /// (`CINV13`, `CTC-handle-01`).
    Many {
        candidate_count: usize,
        candidates: Vec<String>,
    },
    /// No entity matched: carries closeness-ordered typed handle suggestions (`CK13`).
    None { suggestions: Vec<String> },
}

/// Parsed unambiguous typed handle (`CK13`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ParsedTypedHandle<'a> {
    Part(PartId),
    Pin { part: PartId, pin: u32 },
    Wire(WireId),
    Label(LabelId),
    Net(CircuitKey),
    NetLabel(Cow<'a, str>),
}

/// Parsed pin alias (`<des>.<num>` or `<des>#<idx>`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum PinAlias<'a> {
    Number {
        designator: Cow<'a, str>,
        number: Cow<'a, str>,
    },
    Index {
        designator: Cow<'a, str>,
        index: u32,
    },
}

impl Circuit {
    /// Resolves a typed handle or alias against `allowed` entity kinds (`CB3`, `CK13`, `CINV13`).
    pub fn resolve(&self, handle: &str, allowed: EntityKinds) -> Resolution {
        self.resolve_inner(None, handle, allowed)
    }

    /// Resolves a typed handle or alias against `allowed` entity kinds, using `doc` when
    /// checking `wire:<id>` handles (`CK13`).
    pub fn resolve_with_doc(&self, doc: &Doc, handle: &str, allowed: EntityKinds) -> Resolution {
        self.resolve_inner(Some(doc), handle, allowed)
    }

    fn resolve_inner(&self, doc: Option<&Doc>, handle: &str, allowed: EntityKinds) -> Resolution {
        if let Some(parsed) = parse_typed_handle(handle)
            && typed_handle_allowed(&parsed, allowed)
        {
            match parsed {
                ParsedTypedHandle::Part(id) => {
                    if let Some(row) = self.part_row(id) {
                        return Resolution::One(Entity::Part(row));
                    }
                    return Resolution::None {
                        suggestions: self.collect_suggestions(doc, handle, allowed),
                    };
                }
                ParsedTypedHandle::Pin { part, pin } => {
                    if let Some(row) = self.pin_row(part, pin) {
                        return Resolution::One(Entity::Pin(row));
                    }
                    return Resolution::None {
                        suggestions: self.collect_suggestions(doc, handle, allowed),
                    };
                }
                ParsedTypedHandle::Wire(id) => {
                    let exists = doc.is_some_and(|d| d.wire(id).is_some());
                    if exists {
                        return Resolution::One(Entity::Wire(id));
                    }
                    return Resolution::None {
                        suggestions: self.collect_suggestions(doc, handle, allowed),
                    };
                }
                ParsedTypedHandle::Label(id) => {
                    let exists = self
                        .label_id_to_net
                        .get(id.0 as usize)
                        .copied()
                        .is_some_and(|raw| raw != ROW_NONE);
                    if exists {
                        return Resolution::One(Entity::Label(id));
                    }
                    return Resolution::None {
                        suggestions: self.collect_suggestions(doc, handle, allowed),
                    };
                }
                ParsedTypedHandle::Net(ref key) => {
                    if let Some(net_ref) = self.net_by_key(key) {
                        return Resolution::One(Entity::Net(net_ref.row()));
                    }
                    return Resolution::None {
                        suggestions: self.collect_suggestions(doc, handle, allowed),
                    };
                }
                ParsedTypedHandle::NetLabel(ref label_name) => {
                    if let Some(&net_row) = self.nets_by_name(label_name.as_ref()).iter().find(
                        |&&row| matches!(self.net_key(row), CircuitKey::Label(l) if l.as_ref() == label_name.as_ref()),
                    ) {
                        return Resolution::One(Entity::Net(net_row));
                    }
                    return Resolution::None {
                        suggestions: self.collect_suggestions(doc, handle, allowed),
                    };
                }
            }
        }

        // Alias collection: collect every entity of the allowed kinds whose alias matches.
        let mut matched: SmallVec<[Entity; 4]> = SmallVec::new();

        if allowed.contains(EntityKinds::PART) {
            for part_row in self.part_rows() {
                if self.part_designator(part_row) == handle {
                    matched.push(Entity::Part(part_row));
                }
            }
        }

        if allowed.contains(EntityKinds::PIN)
            && let Some(pin_alias) = parse_pin_alias(handle)
        {
            match pin_alias {
                PinAlias::Number { designator, number } => {
                    let before = matched.len();
                    for part_row in self.part_rows() {
                        if self.part_designator(part_row) == designator.as_ref() {
                            for pin_row in self.part_pin_rows(part_row) {
                                if self.pin_number(pin_row) == Some(number.as_ref()) {
                                    matched.push(Entity::Pin(pin_row));
                                }
                            }
                        }
                    }
                    if matched.len() == before {
                        for part_row in self.part_rows() {
                            if self.part_designator(part_row) == designator.as_ref() {
                                for pin_row in self.part_pin_rows(part_row) {
                                    if self.pin_name(pin_row) == Some(number.as_ref()) {
                                        matched.push(Entity::Pin(pin_row));
                                    }
                                }
                            }
                        }
                    }
                }
                PinAlias::Index { designator, index } => {
                    for part_row in self.part_rows() {
                        if self.part_designator(part_row) == designator.as_ref() {
                            for pin_row in self.part_pin_rows(part_row) {
                                if self.pin_index(pin_row) == index {
                                    matched.push(Entity::Pin(pin_row));
                                }
                            }
                        }
                    }
                }
            }
        }

        if allowed.contains(EntityKinds::NET) {
            for &net_row in self.nets_by_name(handle) {
                matched.push(Entity::Net(net_row));
            }
        }

        if matched.is_empty() {
            return Resolution::None {
                suggestions: self.collect_suggestions(doc, handle, allowed),
            };
        }

        if matched.len() == 1 {
            return Resolution::One(matched[0]);
        }

        let mut handles: Vec<String> = matched.into_iter().map(|e| e.typed_handle(self)).collect();
        handles.sort_unstable();
        handles.dedup();
        if handles.len() == 1 {
            // Two aliases resolved to the same typed entity (should not normally occur, safe guard).
            return Resolution::One(
                self.resolve_typed_only(doc, &handles[0])
                    .expect("formatted typed handle resolves"),
            );
        }

        Resolution::Many {
            candidate_count: handles.len(),
            candidates: handles,
        }
    }

    fn resolve_typed_only(&self, doc: Option<&Doc>, handle: &str) -> Option<Entity> {
        match parse_typed_handle(handle)? {
            ParsedTypedHandle::Part(id) => self.part_row(id).map(Entity::Part),
            ParsedTypedHandle::Pin { part, pin } => self.pin_row(part, pin).map(Entity::Pin),
            ParsedTypedHandle::Wire(id) => doc.and_then(|d| d.wire(id).map(|_| Entity::Wire(id))),
            ParsedTypedHandle::Label(id) => self
                .label_id_to_net
                .get(id.0 as usize)
                .copied()
                .filter(|&raw| raw != ROW_NONE)
                .map(|_| Entity::Label(id)),
            ParsedTypedHandle::Net(key) => self.net_by_key(&key).map(|r| Entity::Net(r.row())),
            ParsedTypedHandle::NetLabel(label_name) => self
                .nets_by_name(label_name.as_ref())
                .iter()
                .copied()
                .find(
                    |&row| matches!(self.net_key(row), CircuitKey::Label(l) if l.as_ref() == label_name.as_ref()),
                )
                .map(Entity::Net),
        }
    }

    /// Collects closeness-ordered typed handle suggestions for an unknown handle (`CK13`).
    fn collect_suggestions(
        &self,
        doc: Option<&Doc>,
        query: &str,
        allowed: EntityKinds,
    ) -> Vec<String> {
        let mut scored: Vec<(u32, String)> = Vec::new();
        let query_lower = query.to_ascii_lowercase();

        if allowed.contains(EntityKinds::PART) {
            for part_row in self.part_rows() {
                let des = self.part_designator(part_row);
                let typed = Entity::Part(part_row).typed_handle(self);
                let score = alias_closeness(query, &query_lower, des, &typed);
                scored.push((score, typed));
            }
        }

        if allowed.contains(EntityKinds::PIN) {
            let mut pin_alias_buf = String::new();
            for part_row in self.part_rows() {
                let des = self.part_designator(part_row);
                for pin_row in self.part_pin_rows(part_row) {
                    let typed = Entity::Pin(pin_row).typed_handle(self);
                    pin_alias_buf.clear();
                    pin_alias_buf.push_str(des);
                    if let Some(num) = self.pin_number(pin_row) {
                        pin_alias_buf.push('.');
                        pin_alias_buf.push_str(num);
                    } else {
                        let _ = write!(pin_alias_buf, "#{}", self.pin_index(pin_row));
                    }
                    let mut score = alias_closeness(query, &query_lower, &pin_alias_buf, &typed);
                    if let Some(name) = self.pin_name(pin_row)
                        && self.pin_number(pin_row) != Some(name)
                    {
                        pin_alias_buf.clear();
                        pin_alias_buf.push_str(des);
                        pin_alias_buf.push('.');
                        pin_alias_buf.push_str(name);
                        score =
                            score.min(alias_closeness(query, &query_lower, &pin_alias_buf, &typed));
                    }
                    scored.push((score, typed));
                }
            }
        }

        if allowed.contains(EntityKinds::NET) {
            for net_row in self.net_rows() {
                let name = self.net_display_name(net_row);
                let typed = Entity::Net(net_row).typed_handle(self);
                let mut best = alias_closeness(query, &query_lower, name, &typed);
                for cand in self.net_candidate_names(net_row) {
                    best = best.min(alias_closeness(query, &query_lower, cand, &typed));
                }
                scored.push((best, typed));
            }
        }

        if allowed.contains(EntityKinds::LABEL) {
            for (idx, &net_raw) in self.label_id_to_net.iter().enumerate() {
                if net_raw != ROW_NONE {
                    let lid = LabelId(idx as u32);
                    let typed = Entity::Label(lid).typed_handle(self);
                    let alias = doc
                        .and_then(|d| d.label(lid))
                        .map_or("", |l| l.text.as_ref());
                    let score = alias_closeness(query, &query_lower, alias, &typed);
                    scored.push((score, typed));
                }
            }
        }

        if allowed.contains(EntityKinds::WIRE)
            && let Some(doc) = doc
        {
            for (wid, _) in doc.wires() {
                let typed = Entity::Wire(wid).typed_handle(self);
                let score = alias_closeness(query, &query_lower, &typed, &typed);
                scored.push((score, typed));
            }
        }

        scored.sort_unstable_by(|(sa, ha), (sb, hb)| sa.cmp(sb).then_with(|| ha.cmp(hb)));
        scored.dedup_by(|a, b| a.1 == b.1);
        scored.into_iter().take(16).map(|(_, h)| h).collect()
    }
}

/// Bounds a sorted candidate/suggestion list so that the serialized JSON string array (including
/// JSON string escaping, quotes, and separating commas) fits inside `max_array_content_bytes`.
///
/// Always keeps a prefix (possibly empty if even the first element exceeds the budget, `CK13`,
/// `CINV13`, `CTC-handle-02`).
pub fn bound_handles_for_json_budget(
    handles: &[String],
    max_array_content_bytes: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for (idx, h) in handles.iter().enumerate() {
        let encoded_len = json_encoded_string_len(h) + usize::from(idx > 0);
        if used.saturating_add(encoded_len) > max_array_content_bytes {
            break;
        }
        used += encoded_len;
        out.push(h.clone());
    }
    out
}

/// Returns the exact UTF-8 byte length of `s` when serialized as a JSON string (including outer
/// quotes). Allocates nothing (`CD7`).
pub(crate) fn json_encoded_string_len(s: &str) -> usize {
    let mut len = 2usize; // opening and closing `"`
    for b in s.bytes() {
        match b {
            b'"' | b'\\' | 0x08 | 0x0c | b'\n' | b'\r' | b'\t' => len += 2,
            0x00..=0x1f => len += 6, // `\u00xx`
            _ => len += 1,
        }
    }
    len
}

fn typed_handle_allowed(parsed: &ParsedTypedHandle<'_>, allowed: EntityKinds) -> bool {
    match parsed {
        ParsedTypedHandle::Part(_) => allowed.contains(EntityKinds::PART),
        ParsedTypedHandle::Pin { .. } => allowed.contains(EntityKinds::PIN),
        ParsedTypedHandle::Net(_) | ParsedTypedHandle::NetLabel(_) => {
            allowed.contains(EntityKinds::NET)
        }
        ParsedTypedHandle::Wire(_) => allowed.contains(EntityKinds::WIRE),
        ParsedTypedHandle::Label(_) => allowed.contains(EntityKinds::LABEL),
    }
}

fn parse_typed_handle(s: &str) -> Option<ParsedTypedHandle<'_>> {
    if let Some(rest) = s.strip_prefix("part:") {
        if let Some((part_str, pin_str)) = rest.split_once('#') {
            let part = parse_strict_u32(part_str)?;
            let pin = parse_strict_u32(pin_str)?;
            return Some(ParsedTypedHandle::Pin {
                part: PartId(part),
                pin,
            });
        }
        let part = parse_strict_u32(rest)?;
        return Some(ParsedTypedHandle::Part(PartId(part)));
    }
    if let Some(rest) = s.strip_prefix("wire:") {
        let wire = parse_strict_u32(rest)?;
        return Some(ParsedTypedHandle::Wire(WireId(wire)));
    }
    if let Some(rest) = s.strip_prefix("label:") {
        let label = parse_strict_u32(rest)?;
        return Some(ParsedTypedHandle::Label(LabelId(label)));
    }
    if let Some(rest) = s.strip_prefix("net:") {
        if let Some(pin_rest) = rest.strip_prefix("pin:") {
            let (part_str, pin_str) = pin_rest.split_once('.')?;
            let part = parse_strict_u32(part_str)?;
            let pin = parse_strict_u32(pin_str)?;
            return Some(ParsedTypedHandle::Net(CircuitKey::Pin {
                part: PartId(part),
                pin,
            }));
        }
        if let Some(wire_rest) = rest.strip_prefix("wire:") {
            let wire = parse_strict_u32(wire_rest)?;
            return Some(ParsedTypedHandle::Net(CircuitKey::Wire(WireId(wire))));
        }
        if rest.starts_with('"') {
            let (text, rem) = parse_ck9_quoted_prefix_cow(rest)?;
            if rem.is_empty() {
                return Some(ParsedTypedHandle::NetLabel(text));
            }
        }
    }
    None
}

#[inline]
fn parse_strict_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if s.len() > 1 && s.starts_with('0') {
        return None;
    }
    s.parse().ok()
}

fn parse_pin_alias(s: &str) -> Option<PinAlias<'_>> {
    // First try CK9 compound pin reference (`"A.B".C`, `A."B.C"`, `R3.2`, `R3#1`).
    if s.contains('"') {
        let (des, rest) = parse_ck9_field_prefix_cow(s)?;
        if let Some(after_dot) = rest.strip_prefix('.') {
            let (num, tail) = parse_ck9_field_prefix_cow(after_dot)?;
            if tail.is_empty() {
                return Some(PinAlias::Number {
                    designator: des,
                    number: num,
                });
            }
            return None;
        }
        if let Some(after_hash) = rest.strip_prefix('#') {
            let index = parse_strict_u32(after_hash)?;
            return Some(PinAlias::Index {
                designator: des,
                index,
            });
        }
        return None;
    }

    // Unquoted alias: split on `#` or `.` when unambiguous.
    if let Some((des, idx_str)) = s.split_once('#')
        && !des.is_empty()
        && let Some(index) = parse_strict_u32(idx_str)
    {
        return Some(PinAlias::Index {
            designator: Cow::Borrowed(des),
            index,
        });
    }

    if let Some((des, num)) = s.split_once('.')
        && !des.is_empty()
        && !num.is_empty()
        && !num.contains('.')
    {
        return Some(PinAlias::Number {
            designator: Cow::Borrowed(des),
            number: Cow::Borrowed(num),
        });
    }

    None
}

fn parse_ck9_field_prefix_cow(s: &str) -> Option<(Cow<'_, str>, &str)> {
    if s.starts_with('"') {
        return parse_ck9_quoted_prefix_cow(s);
    }
    let end = s
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-')))
        .unwrap_or(s.len());
    let tok = &s[..end];
    if is_ck9_bare_component(tok) {
        Some((Cow::Borrowed(tok), &s[end..]))
    } else {
        None
    }
}

/// Parses one CK9 field (either `"..."` quoted or bare `[A-Za-z0-9_+-]{1,64}`) at the start of `s`.
pub(crate) fn parse_ck9_field_prefix(s: &str) -> Option<(String, &str)> {
    parse_ck9_field_prefix_cow(s).map(|(c, rem)| (c.into_owned(), rem))
}

fn parse_ck9_quoted_prefix_cow(s: &str) -> Option<(Cow<'_, str>, &str)> {
    let bytes = s.as_bytes();
    if bytes.first().copied() != Some(b'"') {
        return None;
    }
    // Fast zero-alloc path when no backslash escapes appear before the closing quote.
    let mut scan = 1usize;
    while scan < bytes.len() {
        let b = bytes[scan];
        match b {
            b'"' => return Some((Cow::Borrowed(&s[1..scan]), &s[scan + 1..])),
            b'\\' => break,
            0x20..=0x7E => scan += 1,
            _ => return None,
        }
    }
    let mut out = String::new();
    let mut i = 1usize;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b'"' => {
                return Some((Cow::Owned(out), &s[i + 1..]));
            }
            b'\\' => {
                i += 1;
                let esc = *bytes.get(i)?;
                match esc {
                    b'\\' => {
                        out.push('\\');
                        i += 1;
                    }
                    b'"' => {
                        out.push('"');
                        i += 1;
                    }
                    b'u' => {
                        i += 1;
                        if bytes.get(i).copied() != Some(b'{') {
                            return None;
                        }
                        i += 1;
                        let hex_start = i;
                        while i < bytes.len() && bytes[i] != b'}' {
                            if !bytes[i].is_ascii_hexdigit() {
                                return None;
                            }
                            i += 1;
                        }
                        if i == hex_start || bytes.get(i).copied() != Some(b'}') {
                            return None;
                        }
                        let hex_str = &s[hex_start..i];
                        let code = u32::from_str_radix(hex_str, 16).ok()?;
                        let ch = char::from_u32(code)?;
                        out.push(ch);
                        i += 1;
                    }
                    _ => return None,
                }
            }
            0x20..=0x7E => {
                out.push(b as char);
                i += 1;
            }
            _ => return None,
        }
    }
    None
}

/// Parses a CK9 `"..."` quoted string at the start of `s`, returning the unescaped string and
/// remaining slice.
pub(crate) fn parse_ck9_quoted_prefix(s: &str) -> Option<(String, &str)> {
    parse_ck9_quoted_prefix_cow(s).map(|(c, rem)| (c.into_owned(), rem))
}

fn alias_closeness(query: &str, query_lower: &str, alias: &str, typed: &str) -> u32 {
    if query.is_empty() {
        return 100;
    }
    let alias_lower = alias.to_ascii_lowercase();
    let typed_lower = typed.to_ascii_lowercase();
    if alias == query || typed == query {
        return 0;
    }
    if alias_lower == *query_lower || typed_lower == *query_lower {
        return 1;
    }
    if alias_lower.starts_with(query_lower) || typed_lower.starts_with(query_lower) {
        return 2;
    }
    if alias_lower.contains(query_lower) || typed_lower.contains(query_lower) {
        return 3;
    }
    let dist_alias = bounded_levenshtein(query_lower.as_bytes(), alias_lower.as_bytes(), 63);
    let dist_typed = bounded_levenshtein(query_lower.as_bytes(), typed_lower.as_bytes(), 63);
    10 + dist_alias.min(dist_typed) as u32
}

fn bounded_levenshtein(a: &[u8], b: &[u8], cap: usize) -> usize {
    let a = &a[..a.len().min(cap)];
    let b = &b[..b.len().min(cap)];
    let m = b.len();
    let mut prev: SmallVec<[usize; 64]> = (0..=m).collect();
    let mut curr: SmallVec<[usize; 64]> = smallvec::smallvec![0; m + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        prev.copy_from_slice(&curr);
    }
    prev[m]
}
