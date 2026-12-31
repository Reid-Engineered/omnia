//! Stable circuit keys (CK1), display names (CK2), CK9 string escaping, and CD18 ordering.
//!
//! [`CircuitKey`] is a distinct type from `omnia-agent`'s `NetKey` (AD8), `omnia-doc`'s
//! [`NetId`](omnia_doc::NetId), and simulation's solver `NodeId` (CK1, XD4). It intentionally
//! implements no conversion to or from `NetId`.

use std::{cmp::Ordering, fmt, sync::Arc};

use omnia_doc::{
    EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, LabelId, Orient,
    ParamKind, ParamValue, Params, PartId, PinRole as DocPinRole, PrimitiveKind, Pt, Rect,
    SupplyDecl, SymbolId, Wire, WireId,
};

/// Stable circuit key of a logical net derived from the document at the current revision (CK1).
///
/// Distinct from `omnia-doc`'s `NetId` (no conversion exists), `omnia-agent`'s `NetKey`, and
/// `omnia-sim`'s `NodeId` (CK1, XD4).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CircuitKey {
    /// Labelled net: `net:"<text>"`, using the lowest label text by byte order.
    Label(Arc<str>),
    /// Unlabelled net with at least one pin: `net:pin:<part id>.<pin index>` using the lowest
    /// member pin in CD18 order as the anchor.
    Pin { part: PartId, pin: u32 },
    /// Bare wire island (no labels and no pins): `net:wire:<wire id>` using the lowest wire by
    /// `(lower endpoint, upper endpoint, wire id)`.
    Wire(WireId),
}

impl CircuitKey {
    /// Returns the label text if this is a label key.
    #[inline]
    pub fn label_text(&self) -> Option<&str> {
        match self {
            Self::Label(text) => Some(text),
            Self::Pin { .. } | Self::Wire(_) => None,
        }
    }
}

impl Ord for CircuitKey {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Label(a), Self::Label(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Self::Label(_), _) => Ordering::Less,
            (_, Self::Label(_)) => Ordering::Greater,
            (
                Self::Pin {
                    part: pa,
                    pin: pina,
                },
                Self::Pin {
                    part: pb,
                    pin: pinb,
                },
            ) => (pa.0, *pina).cmp(&(pb.0, *pinb)),
            (Self::Pin { .. }, Self::Wire(_)) => Ordering::Less,
            (Self::Wire(_), Self::Pin { .. }) => Ordering::Greater,
            (Self::Wire(a), Self::Wire(b)) => a.0.cmp(&b.0),
        }
    }
}

impl PartialOrd for CircuitKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for CircuitKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Label(text) => {
                f.write_str("net:")?;
                write_ck9_quoted(f, text)
            }
            Self::Pin { part, pin } => write!(f, "net:pin:{}.{pin}", part.0),
            Self::Wire(wire) => write!(f, "net:wire:{}", wire.0),
        }
    }
}

/// Natural string ordering (`R2` before `R10`, `2` before `10`), total and overflow-free (CD18,
/// section 9.1).
///
/// Compares non-digit bytes in byte order and contiguous ASCII digit runs by numeric magnitude
/// (leading zeros stripped). Strings whose canonical token streams tie (for example `"R01"` and
/// `"R1"`) break ties by raw byte order so the relation is a strict total order.
pub fn cmp_natural(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut ia = 0usize;
    let mut ib = 0usize;

    while ia < ab.len() && ib < bb.len() {
        let ca = ab[ia];
        let cb = bb[ib];
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let start_a = ia;
            while ia < ab.len() && ab[ia].is_ascii_digit() {
                ia += 1;
            }
            let start_b = ib;
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }
            let trim_a = trim_leading_zeros(&ab[start_a..ia]);
            let trim_b = trim_leading_zeros(&bb[start_b..ib]);
            match trim_a
                .len()
                .cmp(&trim_b.len())
                .then_with(|| trim_a.cmp(trim_b))
            {
                Ordering::Equal => {}
                non_eq => return non_eq,
            }
        } else {
            // Because ASCII digits `0x30..=0x39` form one contiguous byte range, comparing
            // raw bytes when at least one side is non-digit places every byte < '0' before
            // every digit run and every byte > '9' after every digit run, preserving strict
            // transitivity.
            match ca.cmp(&cb) {
                Ordering::Equal => {
                    ia += 1;
                    ib += 1;
                }
                non_eq => return non_eq,
            }
        }
    }

    match (ia < ab.len(), ib < bb.len()) {
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        (false, false) => ab.cmp(bb),
        (true, true) => unreachable!(),
    }
}

#[inline]
fn trim_leading_zeros(digits: &[u8]) -> &[u8] {
    let first_nonzero = digits
        .iter()
        .position(|&b| b != b'0')
        .unwrap_or(digits.len());
    &digits[first_nonzero..]
}

/// Packs a strictly order-preserving `u64` prefix key for [`cmp_natural`] whenever the examined
/// prefix contains no NUL byte (`\0`).
///
/// High 32 bits encode up to 4 non-digit leading bytes (stopping at the first ASCII digit, marked
/// as `b'0'`, or end-of-string `0`). Low 32 bits hold the numeric value of that leading digit run
/// clamped to `u32::MAX` (or `0` when no digit starts in the first 4 bytes).
#[inline]
pub(crate) fn pack_natural_key(s: &str) -> (u64, bool) {
    let bytes = s.as_bytes();
    let mut hi: u32 = 0;
    let mut lo: u32 = 0;
    let mut has_nul = false;
    let limit = bytes.len().min(4);
    let mut i = 0usize;
    while i < limit {
        let b = bytes[i];
        if b == 0 {
            has_nul = true;
            break;
        }
        if b.is_ascii_digit() {
            hi |= u32::from(b'0') << (24 - i * 8);
            let mut val: u64 = 0;
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                if val < u64::from(u32::MAX) {
                    val = val * 10 + u64::from(bytes[j] - b'0');
                }
                j += 1;
            }
            lo = val.min(u64::from(u32::MAX)) as u32;
            break;
        }
        hi |= u32::from(b) << (24 - i * 8);
        i += 1;
    }
    ((u64::from(hi) << 32) | u64::from(lo), has_nul)
}

/// Full comparison tuple for a pin under CD18.
///
/// Order: designator (natural), pin number (natural), pin world position `(x, y)`, part symbol
/// (numeric id), part value (byte order), part orientation (encoded `Orient` raw order), part
/// world body bounds (`min.x, min.y, max.x, max.y`), part full stored world pin positions in
/// stored pin index order (lexicographical by `(x, y)`), part world origin `(x, y)`, parameter
/// overrides (`Params`), embedded part definition (`EmbeddedPartDef`), part id, stored pin index.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PinSortKey<'a> {
    pub(crate) designator: &'a str,
    pub(crate) pin_number: Option<&'a str>,
    pub(crate) at: Pt,
    pub(crate) symbol: SymbolId,
    pub(crate) value: &'a str,
    pub(crate) orient: Orient,
    pub(crate) bounds: Rect,
    pub(crate) part_pins: &'a [Pt],
    pub(crate) part_at: Pt,
    pub(crate) part_params: Option<&'a Params>,
    pub(crate) part_def: Option<&'a EmbeddedPartDef>,
    pub(crate) part: PartId,
    pub(crate) pin_index: u32,
}

impl PinSortKey<'_> {
    pub(crate) fn cmp_cd18(&self, other: &Self) -> Ordering {
        cmp_natural(self.designator, other.designator)
            .then_with(|| cmp_pin_number(self.pin_number, other.pin_number))
            .then_with(|| (self.at.x, self.at.y).cmp(&(other.at.x, other.at.y)))
            .then_with(|| self.symbol.raw().cmp(&other.symbol.raw()))
            .then_with(|| self.value.as_bytes().cmp(other.value.as_bytes()))
            .then_with(|| self.orient.to_raw().cmp(&other.orient.to_raw()))
            .then_with(|| {
                (
                    self.bounds.min.x,
                    self.bounds.min.y,
                    self.bounds.max.x,
                    self.bounds.max.y,
                )
                    .cmp(&(
                        other.bounds.min.x,
                        other.bounds.min.y,
                        other.bounds.max.x,
                        other.bounds.max.y,
                    ))
            })
            .then_with(|| {
                self.part_pins
                    .iter()
                    .map(|p| (p.x, p.y))
                    .cmp(other.part_pins.iter().map(|p| (p.x, p.y)))
            })
            .then_with(|| (self.part_at.x, self.part_at.y).cmp(&(other.part_at.x, other.part_at.y)))
            .then_with(|| cmp_params(self.part_params, other.part_params))
            .then_with(|| cmp_embedded_part_def(self.part_def, other.part_def))
            .then_with(|| self.part.0.cmp(&other.part.0))
            .then_with(|| self.pin_index.cmp(&other.pin_index))
    }
}

fn cmp_params(a: Option<&Params>, b: Option<&Params>) -> Ordering {
    let mut ia = a.into_iter().flat_map(|m| m.iter());
    let mut ib = b.into_iter().flat_map(|m| m.iter());
    loop {
        match (ia.next(), ib.next()) {
            (Some((ka, va)), Some((kb, vb))) => {
                let ord = ka
                    .as_bytes()
                    .cmp(kb.as_bytes())
                    .then_with(|| cmp_param_value(va, vb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

fn cmp_param_value(a: &ParamValue, b: &ParamValue) -> Ordering {
    let rank = |v: &ParamValue| -> u8 {
        match v {
            ParamValue::Real { .. } => 0,
            ParamValue::Int(_) => 1,
            ParamValue::Bool(_) => 2,
            ParamValue::Enum(_) => 3,
            ParamValue::Text(_) => 4,
        }
    };
    rank(a).cmp(&rank(b)).then_with(|| match (a, b) {
        (ParamValue::Real { raw: ra, value: va }, ParamValue::Real { raw: rb, value: vb }) => {
            ra.as_bytes().cmp(rb.as_bytes()).then_with(|| va.cmp(vb))
        }
        (ParamValue::Int(x), ParamValue::Int(y)) => x.cmp(y),
        (ParamValue::Bool(x), ParamValue::Bool(y)) => x.cmp(y),
        (ParamValue::Enum(x), ParamValue::Enum(y)) | (ParamValue::Text(x), ParamValue::Text(y)) => {
            x.as_bytes().cmp(y.as_bytes())
        }
        _ => unreachable!("variants matched by rank"),
    })
}

fn cmp_opt_str_bytes(a: Option<&Arc<str>>, b: Option<&Arc<str>>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(x), Some(y)) => x.as_bytes().cmp(y.as_bytes()),
    }
}

fn cmp_doc_pin_role(a: DocPinRole, b: DocPinRole) -> Ordering {
    let rank = |r: DocPinRole| -> u8 {
        match r {
            DocPinRole::Passive => 0,
            DocPinRole::Input => 1,
            DocPinRole::Output => 2,
            DocPinRole::Bidir => 3,
            DocPinRole::Power => 4,
            DocPinRole::Ground => 5,
            DocPinRole::NoConnect => 6,
        }
    };
    rank(a).cmp(&rank(b))
}

fn cmp_primitive_kind(a: PrimitiveKind, b: PrimitiveKind) -> Ordering {
    let rank = |k: PrimitiveKind| -> u8 {
        match k {
            PrimitiveKind::Resistor => 0,
            PrimitiveKind::Capacitor => 1,
            PrimitiveKind::Inductor => 2,
            PrimitiveKind::Potentiometer => 3,
            PrimitiveKind::VSource => 4,
            PrimitiveKind::ISource => 5,
            PrimitiveKind::Vcvs => 6,
            PrimitiveKind::Cccs => 7,
            PrimitiveKind::Vccs => 8,
            PrimitiveKind::Ccvs => 9,
            PrimitiveKind::Ground => 10,
            PrimitiveKind::Switch => 11,
            PrimitiveKind::Rail => 12,
        }
    };
    rank(a).cmp(&rank(b))
}

fn cmp_embedded_pin(a: &EmbeddedPin, b: &EmbeddedPin) -> Ordering {
    let EmbeddedPin {
        number: na,
        name: name_a,
        role: ra,
    } = a;
    let EmbeddedPin {
        number: nb,
        name: name_b,
        role: rb,
    } = b;
    na.as_bytes()
        .cmp(nb.as_bytes())
        .then_with(|| name_a.as_bytes().cmp(name_b.as_bytes()))
        .then_with(|| cmp_doc_pin_role(*ra, *rb))
}

fn cmp_param_kind(a: &ParamKind, b: &ParamKind) -> Ordering {
    let rank = |k: &ParamKind| -> u8 {
        match k {
            ParamKind::Real { .. } => 0,
            ParamKind::Int { .. } => 1,
            ParamKind::Bool => 2,
            ParamKind::Enum(_) => 3,
            ParamKind::Text => 4,
        }
    };
    rank(a).cmp(&rank(b)).then_with(|| match (a, b) {
        (
            ParamKind::Real {
                unit: ua,
                min: mina,
                max: maxa,
            },
            ParamKind::Real {
                unit: ub,
                min: minb,
                max: maxb,
            },
        ) => cmp_opt_str_bytes(ua.as_ref(), ub.as_ref())
            .then_with(|| mina.cmp(minb))
            .then_with(|| maxa.cmp(maxb)),
        (
            ParamKind::Int {
                min: mina,
                max: maxa,
            },
            ParamKind::Int {
                min: minb,
                max: maxb,
            },
        ) => mina.cmp(minb).then_with(|| maxa.cmp(maxb)),
        (ParamKind::Bool, ParamKind::Bool) | (ParamKind::Text, ParamKind::Text) => Ordering::Equal,
        (ParamKind::Enum(va), ParamKind::Enum(vb)) => va
            .iter()
            .map(|s| s.as_bytes())
            .cmp(vb.iter().map(|s| s.as_bytes())),
        _ => unreachable!("variants matched by rank"),
    })
}

fn cmp_embedded_param_spec(a: &EmbeddedParamSpec, b: &EmbeddedParamSpec) -> Ordering {
    let EmbeddedParamSpec {
        name: na,
        label: la,
        kind: ka,
        default: da,
        optional: oa,
    } = a;
    let EmbeddedParamSpec {
        name: nb,
        label: lb,
        kind: kb,
        default: db,
        optional: ob,
    } = b;
    na.as_bytes()
        .cmp(nb.as_bytes())
        .then_with(|| la.as_bytes().cmp(lb.as_bytes()))
        .then_with(|| cmp_param_kind(ka, kb))
        .then_with(|| cmp_param_value(da, db))
        .then_with(|| oa.cmp(ob))
}

fn cmp_supply_decl(a: Option<&SupplyDecl>, b: Option<&SupplyDecl>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (
            Some(SupplyDecl {
                pos: pa,
                neg: na,
                implicit: ia,
            }),
            Some(SupplyDecl {
                pos: pb,
                neg: nb,
                implicit: ib,
            }),
        ) => pa.cmp(pb).then_with(|| na.cmp(nb)).then_with(|| ia.cmp(ib)),
    }
}

fn cmp_sim_binding(a: &EmbeddedSimBinding, b: &EmbeddedSimBinding) -> Ordering {
    let rank = |s: &EmbeddedSimBinding| -> u8 {
        match s {
            EmbeddedSimBinding::None => 0,
            EmbeddedSimBinding::Primitive { .. } => 1,
            EmbeddedSimBinding::Model { .. } => 2,
            EmbeddedSimBinding::Subckt { .. } => 3,
        }
    };
    rank(a).cmp(&rank(b)).then_with(|| match (a, b) {
        (EmbeddedSimBinding::None, EmbeddedSimBinding::None) => Ordering::Equal,
        (
            EmbeddedSimBinding::Primitive {
                kind: ka,
                terminals: ta,
            },
            EmbeddedSimBinding::Primitive {
                kind: kb,
                terminals: tb,
            },
        ) => cmp_primitive_kind(*ka, *kb).then_with(|| ta.cmp(tb)),
        (
            EmbeddedSimBinding::Model {
                spice_prefix: pa,
                entry: ea,
                terminals: ta,
                spice: sa,
                supply: sua,
            },
            EmbeddedSimBinding::Model {
                spice_prefix: pb,
                entry: eb,
                terminals: tb,
                spice: sb,
                supply: sub,
            },
        ) => pa
            .cmp(pb)
            .then_with(|| ea.as_bytes().cmp(eb.as_bytes()))
            .then_with(|| ta.cmp(tb))
            .then_with(|| sa.as_bytes().cmp(sb.as_bytes()))
            .then_with(|| cmp_supply_decl(sua.as_ref(), sub.as_ref())),
        (
            EmbeddedSimBinding::Subckt {
                entry: ea,
                terminals: ta,
                spice: sa,
                supply: sua,
            },
            EmbeddedSimBinding::Subckt {
                entry: eb,
                terminals: tb,
                spice: sb,
                supply: sub,
            },
        ) => ea
            .as_bytes()
            .cmp(eb.as_bytes())
            .then_with(|| ta.cmp(tb))
            .then_with(|| sa.as_bytes().cmp(sb.as_bytes()))
            .then_with(|| cmp_supply_decl(sua.as_ref(), sub.as_ref())),
        _ => unreachable!("variants matched by rank"),
    })
}

fn cmp_slice_by<T>(a: &[T], b: &[T], mut cmp: impl FnMut(&T, &T) -> Ordering) -> Ordering {
    for (x, y) in a.iter().zip(b.iter()) {
        let ord = cmp(x, y);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

fn cmp_embedded_part_def(a: Option<&EmbeddedPartDef>, b: Option<&EmbeddedPartDef>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(a), Some(b)) => {
            if std::ptr::eq(a, b) {
                return Ordering::Equal;
            }
            let EmbeddedPartDef {
                source_id: sa,
                content_hash: ha,
                name: na,
                category: ca,
                description: da,
                designator_prefix: dpa,
                symbol: syma,
                local_pins: lpa,
                local_bounds: lba,
                pins: pins_a,
                params: params_a,
                primary_param: ppa,
                sim: sim_a,
            } = a;
            let EmbeddedPartDef {
                source_id: sb,
                content_hash: hb,
                name: nb,
                category: cb,
                description: db,
                designator_prefix: dpb,
                symbol: symb,
                local_pins: lpb,
                local_bounds: lbb,
                pins: pins_b,
                params: params_b,
                primary_param: ppb,
                sim: sim_b,
            } = b;
            sa.as_bytes()
                .cmp(sb.as_bytes())
                .then_with(|| ha.cmp(hb))
                .then_with(|| na.as_bytes().cmp(nb.as_bytes()))
                .then_with(|| ca.as_bytes().cmp(cb.as_bytes()))
                .then_with(|| da.as_bytes().cmp(db.as_bytes()))
                .then_with(|| dpa.as_bytes().cmp(dpb.as_bytes()))
                .then_with(|| syma.raw().cmp(&symb.raw()))
                .then_with(|| {
                    lpa.iter()
                        .map(|p| (p.x, p.y))
                        .cmp(lpb.iter().map(|p| (p.x, p.y)))
                })
                .then_with(|| {
                    (lba.min.x, lba.min.y, lba.max.x, lba.max.y)
                        .cmp(&(lbb.min.x, lbb.min.y, lbb.max.x, lbb.max.y))
                })
                .then_with(|| cmp_slice_by(pins_a, pins_b, cmp_embedded_pin))
                .then_with(|| cmp_slice_by(params_a, params_b, cmp_embedded_param_spec))
                .then_with(|| cmp_opt_str_bytes(ppa.as_ref(), ppb.as_ref()))
                .then_with(|| cmp_sim_binding(sim_a, sim_b))
        }
    }
}

/// Compares pin numbers in natural order (CD18). Two pins without library pin metadata tie at the
/// pin-number step so geometry and the remaining CD18 tie-breakers decide before stored pin index.
#[inline]
pub(crate) fn cmp_pin_number(a_num: Option<&str>, b_num: Option<&str>) -> Ordering {
    match (a_num, b_num) {
        (Some(a), Some(b)) => cmp_natural(a, b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Full comparison tuple for a label under CD18 and CK2: kind priority (global before local),
/// text in byte order, position `(x, y)`, label id.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LabelSortKey<'a> {
    pub(crate) priority: u8,
    pub(crate) text: &'a str,
    pub(crate) at: Pt,
    pub(crate) id: LabelId,
}

impl LabelSortKey<'_> {
    pub(crate) fn cmp_cd18(&self, other: &Self) -> Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| self.text.as_bytes().cmp(other.text.as_bytes()))
            .then_with(|| (self.at.x, self.at.y).cmp(&(other.at.x, other.at.y)))
            .then_with(|| self.id.0.cmp(&other.id.0))
    }
}

/// Full comparison tuple for a bare wire under CK1 and CD18: lower endpoint `(x, y)`, upper
/// endpoint `(x, y)`, then wire id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct WireSortKey {
    pub(crate) lower: (i32, i32),
    pub(crate) upper: (i32, i32),
    pub(crate) id: u32,
}

impl WireSortKey {
    #[inline]
    pub(crate) fn from_wire(id: WireId, wire: Wire) -> Self {
        let a = (wire.a.x, wire.a.y);
        let b = (wire.b.x, wire.b.y);
        let (lower, upper) = if a <= b { (a, b) } else { (b, a) };
        Self {
            lower,
            upper,
            id: id.0,
        }
    }
}

/// Formats an unlabelled pin-net display name per CK2, CK9 and CK13:
/// `N(<designator>.<pin number>)`, or `N(<designator>#<pin index>)` if library metadata for the
/// pin is absent.
#[inline]
pub(crate) fn format_pin_net_name(
    designator: &str,
    pin_number: Option<&str>,
    pin_index: u32,
    out: &mut String,
) {
    out.clear();
    out.push_str("N(");
    push_ck9_field(out, designator);
    match pin_number {
        Some(number) => {
            out.push('.');
            push_ck9_field(out, number);
        }
        None => {
            out.push('#');
            crate::findings::push_decimal(out, pin_index);
        }
    }
    out.push(')');
}

/// Formats a bare wire-island display name per CK2: `N(wire:<wire id>)`.
#[inline]
pub(crate) fn format_wire_net_name(wire: WireId, out: &mut String) {
    out.clear();
    out.push_str("N(wire:");
    crate::findings::push_decimal(out, wire.0);
    out.push(')');
}

/// Returns `true` if `s` is one of the fixed `lines/1` record tags (section 9.2).
#[inline]
fn is_line_record_tag(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 1
        && matches!(
            bytes[0],
            b'#' | b'=' | b'P' | b'N' | b'A' | b'M' | b'E' | b'F' | b'S' | b'+' | b'.'
        )
}

/// Returns `true` if `s` can be written bare as a CK9 compound-field string component
/// (`[A-Za-z0-9_+-]{1,64}` and not a section 9.2 record tag).
#[inline]
pub(crate) fn is_ck9_bare_component(s: &str) -> bool {
    let bytes = s.as_bytes();
    let len = bytes.len();
    len != 0
        && len <= 64
        && !is_line_record_tag(s)
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-'))
}

/// Appends `s` in CK9 string form for a compound-field component (bare if plain identifier,
/// otherwise quoted with CK9 escapes).
#[inline]
pub(crate) fn push_ck9_field(out: &mut String, s: &str) {
    if is_ck9_bare_component(s) {
        out.push_str(s);
    } else {
        let _ = write_ck9_quoted(out, s);
    }
}

/// Writes `s` enclosed in `"` with CK9 escaping (`\\`, `\"`, and `\u{hex}` for anything outside
/// printable ASCII `0x20..=0x7E`).
pub fn write_ck9_quoted(w: &mut impl fmt::Write, s: &str) -> fmt::Result {
    w.write_str("\"")?;
    for ch in s.chars() {
        match ch {
            '\\' => w.write_str("\\\\")?,
            '"' => w.write_str("\\\"")?,
            ' '..='~' => w.write_char(ch)?,
            other => write!(w, "\\u{{{:x}}}", other as u32)?,
        }
    }
    w.write_str("\"")
}

/// ASCII case-folding comparison against an already-lowercase ASCII target (section 9.4, XD6).
#[inline]
pub(crate) fn eq_ascii_folded(text: &str, lowercase_ascii: &str) -> bool {
    text.eq_ignore_ascii_case(lowercase_ascii)
}

/// Returns `true` if `text` folds (ASCII case-folding only, section 9.4) to one of the five
/// advisory ground-name hints (`gnd`, `agnd`, `dgnd`, `pgnd`, `vss`).
#[inline]
pub(crate) fn is_ground_name_hint(text: &str) -> bool {
    eq_ascii_folded(text, "gnd")
        || eq_ascii_folded(text, "agnd")
        || eq_ascii_folded(text, "dgnd")
        || eq_ascii_folded(text, "pgnd")
        || eq_ascii_folded(text, "vss")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn key_form_label_formatting_and_escaping() {
        let plain = CircuitKey::Label(Arc::from("VCC"));
        assert_eq!(plain.to_string(), r#"net:"VCC""#);
        assert_eq!(plain.label_text(), Some("VCC"));

        let escaped = CircuitKey::Label(Arc::from("a\"b\\c\n→"));
        assert_eq!(escaped.to_string(), r#"net:"a\"b\\c\u{a}\u{2192}""#);
    }

    #[test]
    fn key_form_pin_formatting() {
        let key = CircuitKey::Pin {
            part: PartId(3),
            pin: 1,
        };
        assert_eq!(key.to_string(), "net:pin:3.1");
        assert_eq!(key.label_text(), None);
    }

    #[test]
    fn key_form_wire_formatting() {
        let key = CircuitKey::Wire(WireId(7));
        assert_eq!(key.to_string(), "net:wire:7");
        assert_eq!(key.label_text(), None);
    }

    #[test]
    fn display_name_helpers_follow_ck2_ck9_ck13() {
        let mut buf = String::new();

        format_pin_net_name("R3", Some("2"), 1, &mut buf);
        assert_eq!(buf, "N(R3.2)");

        format_pin_net_name("A.B", Some("C"), 0, &mut buf);
        assert_eq!(buf, r#"N("A.B".C)"#);

        format_pin_net_name("A", Some("B.C"), 0, &mut buf);
        // "A" is a section 9.2 record tag (Alias), so CK9 quotes it too.
        assert_eq!(buf, r#"N("A"."B.C")"#);

        format_pin_net_name("X", Some("B.C"), 0, &mut buf);
        assert_eq!(buf, r#"N(X."B.C")"#);

        format_pin_net_name("R3", None, 1, &mut buf);
        assert_eq!(buf, "N(R3#1)");

        format_pin_net_name("", Some("1"), 0, &mut buf);
        assert_eq!(buf, r#"N("".1)"#);

        // CK9 / section 9.2: every reserved record tag must be quoted in both components.
        for tag in ["#", "=", "P", "N", "A", "M", "E", "F", "S", "+", "."] {
            format_pin_net_name(tag, Some("1"), 0, &mut buf);
            assert_eq!(buf, format!(r#"N("{tag}".1)"#));
            format_pin_net_name("R1", Some(tag), 0, &mut buf);
            assert_eq!(buf, format!(r#"N(R1."{tag}")"#));
        }

        format_wire_net_name(WireId(7), &mut buf);
        assert_eq!(buf, "N(wire:7)");
    }

    #[test]
    fn natural_order_known_cases() {
        assert_eq!(cmp_natural("R2", "R10"), Ordering::Less);
        assert_eq!(cmp_natural("R1", "R2"), Ordering::Less);
        assert_eq!(cmp_natural("2", "10"), Ordering::Less);
        assert_eq!(cmp_natural("R01", "R1"), Ordering::Less);
        assert_eq!(cmp_natural("R01A", "R1B"), Ordering::Less);
        assert_eq!(
            cmp_natural(
                "R999999999999999999999999999999999999999",
                "R1000000000000000000000000000000000000000"
            ),
            Ordering::Less
        );
    }

    #[test]
    fn wire_sort_key_orders_endpoints_before_comparing() {
        let pos_y = WireSortKey::from_wire(
            WireId(1),
            Wire {
                a: Pt { x: 0, y: 10 },
                b: Pt { x: 0, y: 0 },
            },
        );
        let pos_x = WireSortKey::from_wire(
            WireId(0),
            Wire {
                a: Pt { x: 0, y: 0 },
                b: Pt { x: 10, y: 0 },
            },
        );
        // Same lower endpoint (0, 0); upper endpoint (0, 10) < (10, 0) regardless of wire id or direction.
        assert!(pos_y < pos_x);
    }

    proptest! {
        #[test]
        fn cmp_natural_is_a_strict_total_order(
            a in "[A-Za-z0-9_!.+-]{0,12}",
            b in "[A-Za-z0-9_!.+-]{0,12}",
            c in "[A-Za-z0-9_!.+-]{0,12}",
        ) {
            // Reflexive
            prop_assert_eq!(cmp_natural(&a, &a), Ordering::Equal);
            // Antisymmetric
            prop_assert_eq!(cmp_natural(&a, &b), cmp_natural(&b, &a).reverse());
            // Equal iff byte-equal
            prop_assert_eq!(cmp_natural(&a, &b) == Ordering::Equal, a == b);
            // Transitive
            let ab = cmp_natural(&a, &b);
            let bc = cmp_natural(&b, &c);
            let ac = cmp_natural(&a, &c);
            if ab != Ordering::Greater && bc != Ordering::Greater {
                prop_assert_ne!(ac, Ordering::Greater);
                if ab == Ordering::Less || bc == Ordering::Less {
                    prop_assert_eq!(ac, Ordering::Less);
                }
            }
        }

        #[test]
        fn pack_natural_key_is_strictly_monotonic(
            a in "[A-Za-z0-9_!.+\\-\x00]{0,12}",
            b in "[A-Za-z0-9_!.+\\-\x00]{0,12}",
        ) {
            let (ka, na) = pack_natural_key(&a);
            let (kb, nb) = pack_natural_key(&b);
            if !na && !nb {
                match ka.cmp(&kb) {
                    Ordering::Less => prop_assert_eq!(cmp_natural(&a, &b), Ordering::Less),
                    Ordering::Greater => prop_assert_eq!(cmp_natural(&a, &b), Ordering::Greater),
                    Ordering::Equal => {}
                }
            }
        }
    }
}
