//! PK5 canonical encoding of a resolved v1 definition (`PD3`, `PD9`, `PINV2`).
//!
//! Both [`hash_part`] (from `PartToml` + extracted SPICE) and [`hash_embedded`] (from
//! `omnia_doc::EmbeddedPartDef` + built-in symbol name) feed the exact same canonical encoder so
//! `omnia-parts` can recompute and verify a document record's `PK5` hash offline without the
//! original TOML (`PD9`).

use std::fmt;
use std::sync::Arc;

use omnia_doc::{
    EmbeddedPartDef, EmbeddedSimBinding, ParamKind as DocParamKind, ParamValue,
    PinRole as DocPinRole, PrimitiveKind as DocPrimitiveKind, parse_value,
};
use sha2::{Digest, Sha256};

use crate::schema::{
    ParamKind as TomlParamKind, ParamLiteral, PartToml, PinRole as TomlPinRole,
    PrimitiveKind as TomlPrimitiveKind, SimToml,
};

/// SHA-256 of canonical part content, independent of its library provenance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentHash(pub [u8; 32]);

impl ContentHash {
    /// Parses a 64-character lowercase hexadecimal `PK5` SHA-256 digest.
    pub fn from_hex(hex: &str) -> Option<Self> {
        let bytes = hex.as_bytes();
        if bytes.len() != 64 {
            return None;
        }
        let nibble = |b: u8| -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                _ => None,
            }
        };
        let (pairs, remainder) = bytes.as_chunks::<2>();
        debug_assert!(remainder.is_empty());
        let mut out = [0u8; 32];
        for (slot, &[hi, lo]) in out.iter_mut().zip(pairs) {
            *slot = (nibble(hi)? << 4) | nibble(lo)?;
        }
        Some(Self(out))
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// Each atom is prefixed by its little-endian u64 byte length. Records have fixed field
/// order, options start with a presence atom, and sequences start with a count atom.
struct Encoder(Sha256);

impl Encoder {
    fn bytes(&mut self, bytes: &[u8]) {
        self.0.update((bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }

    fn text(&mut self, text: &str) {
        self.bytes(text.as_bytes());
    }

    fn count(&mut self, count: usize) {
        self.bytes(&(count as u64).to_le_bytes());
    }

    fn option<T>(&mut self, value: Option<T>, field: impl FnOnce(&mut Self, T)) {
        self.bytes(&[u8::from(value.is_some())]);
        if let Some(value) = value {
            field(self, value);
        }
    }

    fn texts(&mut self, strings: &[&str]) {
        self.count(strings.len());
        for string in strings {
            self.text(string);
        }
    }

    fn u64_le(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    fn i64_le(&mut self, value: i64) {
        self.bytes(&value.to_le_bytes());
    }
}

struct CanonicalPin<'a> {
    number: &'a str,
    name: &'a str,
    role: &'static str,
}

enum CanonicalParam<'a> {
    Real {
        unit: Option<&'a str>,
        min_bits: Option<u64>,
        max_bits: Option<u64>,
        default_raw: &'a str,
        default_bits: u64,
    },
    Int {
        min: Option<i64>,
        max: Option<i64>,
        default: i64,
    },
    Bool {
        default: bool,
    },
    Enum {
        variants: Vec<&'a str>,
        default: &'a str,
    },
    Text {
        default: &'a str,
    },
}

struct CanonicalParamEntry<'a> {
    name: &'a str,
    label: &'a str,
    optional: bool,
    value: CanonicalParam<'a>,
}

struct CanonicalSupply<'a> {
    pos: &'a str,
    neg: &'a str,
    implicit_bits: Option<(u64, u64)>,
}

enum CanonicalSim<'a> {
    None,
    Primitive {
        kind: &'static str,
        terminals: Vec<&'a str>,
    },
    Model {
        spice_prefix: char,
        entry: &'a str,
        terminals: Vec<&'a str>,
        supply: Option<CanonicalSupply<'a>>,
        spice: &'a str,
    },
    Subckt {
        entry: &'a str,
        terminals: Vec<&'a str>,
        supply: Option<CanonicalSupply<'a>>,
        spice: &'a str,
    },
}

struct CanonicalContent<'a> {
    name: &'a str,
    category: &'a str,
    description: &'a str,
    designator_prefix: &'a str,
    primary_param: Option<&'a str>,
    symbol_name: &'a str,
    pins: Vec<CanonicalPin<'a>>,
    params: Vec<CanonicalParamEntry<'a>>,
    sim: CanonicalSim<'a>,
}

fn hash_canonical(mut content: CanonicalContent<'_>) -> ContentHash {
    let mut out = Encoder(Sha256::new());
    out.text(content.name);
    out.text(content.category);
    out.text(content.description);
    out.text(content.designator_prefix);
    out.option(content.primary_param, Encoder::text);
    out.text(content.symbol_name);

    content.pins.sort_unstable_by(|a, b| a.number.cmp(b.number));
    out.count(content.pins.len());
    for pin in &content.pins {
        out.text(pin.number);
        out.text(pin.name);
        out.text(pin.role);
    }

    content.params.sort_unstable_by(|a, b| a.name.cmp(b.name));
    out.count(content.params.len());
    for param in &content.params {
        out.text(param.name);
        out.text(param.label);
        out.bytes(&[u8::from(param.optional)]);
        match &param.value {
            CanonicalParam::Real {
                unit,
                min_bits,
                max_bits,
                default_raw,
                default_bits,
            } => {
                out.text("real");
                out.option(*unit, Encoder::text);
                out.option(*min_bits, Encoder::u64_le);
                out.option(*max_bits, Encoder::u64_le);
                out.text(default_raw);
                out.u64_le(*default_bits);
            }
            CanonicalParam::Int { min, max, default } => {
                out.text("int");
                out.option(*min, Encoder::i64_le);
                out.option(*max, Encoder::i64_le);
                out.i64_le(*default);
            }
            CanonicalParam::Bool { default } => {
                out.text("bool");
                out.bytes(&[u8::from(*default)]);
            }
            CanonicalParam::Enum { variants, default } => {
                out.text("enum");
                out.texts(variants);
                out.text(default);
            }
            CanonicalParam::Text { default } => {
                out.text("text");
                out.text(default);
            }
        }
    }

    match &content.sim {
        CanonicalSim::None => out.text("none"),
        CanonicalSim::Primitive { kind, terminals } => {
            out.text("primitive");
            out.text(kind);
            out.texts(terminals);
        }
        CanonicalSim::Model {
            spice_prefix,
            entry,
            terminals,
            supply,
            spice,
        } => {
            out.text("model");
            out.bytes(&u32::from(spice_prefix.to_ascii_uppercase()).to_le_bytes());
            out.text(entry);
            out.texts(terminals);
            encode_supply(&mut out, supply.as_ref());
            out.text(spice);
        }
        CanonicalSim::Subckt {
            entry,
            terminals,
            supply,
            spice,
        } => {
            out.text("subckt");
            out.text(entry);
            out.texts(terminals);
            encode_supply(&mut out, supply.as_ref());
            out.text(spice);
        }
    }

    ContentHash(out.0.finalize().into())
}

fn encode_supply(out: &mut Encoder, supply: Option<&CanonicalSupply<'_>>) {
    out.option(supply, |out, supply| {
        out.text(supply.pos);
        out.text(supply.neg);
        out.option(supply.implicit_bits, |out, (pos_bits, neg_bits)| {
            out.u64_le(pos_bits);
            out.u64_le(neg_bits);
        });
    });
}

fn toml_pin_role_str(role: TomlPinRole) -> &'static str {
    match role {
        TomlPinRole::Passive => "passive",
        TomlPinRole::Input => "input",
        TomlPinRole::Output => "output",
        TomlPinRole::Bidir => "bidir",
        TomlPinRole::Power => "power",
        TomlPinRole::Ground => "ground",
        TomlPinRole::NoConnect => "no_connect",
    }
}

fn doc_pin_role_str(role: DocPinRole) -> &'static str {
    match role {
        DocPinRole::Passive => "passive",
        DocPinRole::Input => "input",
        DocPinRole::Output => "output",
        DocPinRole::Bidir => "bidir",
        DocPinRole::Power => "power",
        DocPinRole::Ground => "ground",
        DocPinRole::NoConnect => "no_connect",
    }
}

fn toml_primitive_str(kind: TomlPrimitiveKind) -> &'static str {
    match kind {
        TomlPrimitiveKind::Resistor => "resistor",
        TomlPrimitiveKind::Capacitor => "capacitor",
        TomlPrimitiveKind::Inductor => "inductor",
        TomlPrimitiveKind::Potentiometer => "potentiometer",
        TomlPrimitiveKind::VSource => "vsource",
        TomlPrimitiveKind::ISource => "isource",
        TomlPrimitiveKind::Vcvs => "vcvs",
        TomlPrimitiveKind::Cccs => "cccs",
        TomlPrimitiveKind::Vccs => "vccs",
        TomlPrimitiveKind::Ccvs => "ccvs",
        TomlPrimitiveKind::Ground => "ground",
        TomlPrimitiveKind::Switch => "switch",
        TomlPrimitiveKind::Rail => "rail",
    }
}

fn doc_primitive_str(kind: DocPrimitiveKind) -> &'static str {
    match kind {
        DocPrimitiveKind::Resistor => "resistor",
        DocPrimitiveKind::Capacitor => "capacitor",
        DocPrimitiveKind::Inductor => "inductor",
        DocPrimitiveKind::Potentiometer => "potentiometer",
        DocPrimitiveKind::VSource => "vsource",
        DocPrimitiveKind::ISource => "isource",
        DocPrimitiveKind::Vcvs => "vcvs",
        DocPrimitiveKind::Cccs => "cccs",
        DocPrimitiveKind::Vccs => "vccs",
        DocPrimitiveKind::Ccvs => "ccvs",
        DocPrimitiveKind::Ground => "ground",
        DocPrimitiveKind::Switch => "switch",
        DocPrimitiveKind::Rail => "rail",
    }
}

/// Hashes a validated [`PartToml`] with its extracted SPICE text using the canonical `PK5`
/// embedded-content encoding (`PD3`, `PD9`, `PINV2`).
///
/// Provenance (`id`), source deck location, and catalog-only metadata (`schema`, `tags`,
/// `datasheet`, `symbol.default`, `license`) are outside the content encoding so
/// [`hash_embedded`] reproduces the exact same digest from an [`EmbeddedPartDef`].
pub(crate) fn hash_part(part: &PartToml, spice: Option<&str>) -> ContentHash {
    let pins = part
        .pins
        .iter()
        .map(|pin| CanonicalPin {
            number: &pin.number,
            name: &pin.name,
            role: toml_pin_role_str(pin.role),
        })
        .collect();

    let params = part
        .params
        .iter()
        .map(|(name, param)| {
            let label = param.label.as_deref().unwrap_or(name.as_str());
            let value = match param.kind {
                TomlParamKind::Real => {
                    let unit = param.unit.as_deref();
                    fn parse_real<'a>(lit: &'a ParamLiteral, unit: Option<&str>) -> (&'a str, u64) {
                        let ParamLiteral::String(raw) = lit else {
                            unreachable!("validated PartToml real must be a string literal");
                        };
                        let val =
                            parse_value(raw, unit).expect("validated PartToml real must parse");
                        (raw.as_str(), val.get().to_bits())
                    }
                    let (default_raw, default_bits) = parse_real(&param.default, unit);
                    let min_bits = param.min.as_ref().map(|lit| parse_real(lit, unit).1);
                    let max_bits = param.max.as_ref().map(|lit| parse_real(lit, unit).1);
                    CanonicalParam::Real {
                        unit,
                        min_bits,
                        max_bits,
                        default_raw,
                        default_bits,
                    }
                }
                TomlParamKind::Int => {
                    let as_int = |lit: &ParamLiteral| -> i64 {
                        match lit {
                            ParamLiteral::Int(v) => *v,
                            _ => unreachable!("validated PartToml int must be an integer literal"),
                        }
                    };
                    CanonicalParam::Int {
                        min: param.min.as_ref().map(as_int),
                        max: param.max.as_ref().map(as_int),
                        default: as_int(&param.default),
                    }
                }
                TomlParamKind::Bool => {
                    let ParamLiteral::Bool(default) = param.default else {
                        unreachable!("validated PartToml bool must be a boolean literal");
                    };
                    CanonicalParam::Bool { default }
                }
                TomlParamKind::Enum => {
                    let ParamLiteral::String(default) = &param.default else {
                        unreachable!("validated PartToml enum default must be a string");
                    };
                    let variants = param
                        .variants
                        .as_deref()
                        .expect("validated PartToml enum must have variants")
                        .iter()
                        .map(String::as_str)
                        .collect();
                    CanonicalParam::Enum {
                        variants,
                        default: default.as_str(),
                    }
                }
                TomlParamKind::Text => {
                    let ParamLiteral::String(default) = &param.default else {
                        unreachable!("validated PartToml text default must be a string");
                    };
                    CanonicalParam::Text {
                        default: default.as_str(),
                    }
                }
            };
            CanonicalParamEntry {
                name: name.as_str(),
                label,
                optional: param.optional,
                value,
            }
        })
        .collect();

    fn map_toml_supply(supply: &Option<crate::schema::SupplyToml>) -> Option<CanonicalSupply<'_>> {
        let supply = supply.as_ref()?;
        let implicit_bits = supply
            .implicit_volts()
            .expect("validated PartToml supply.implicit must parse")
            .map(|[pos, neg]| (pos.get().to_bits(), neg.get().to_bits()));
        Some(CanonicalSupply {
            pos: supply.pins[0].as_str(),
            neg: supply.pins[1].as_str(),
            implicit_bits,
        })
    }

    let sim = match &part.sim {
        SimToml::None => CanonicalSim::None,
        SimToml::Primitive { primitive, pins } => CanonicalSim::Primitive {
            kind: toml_primitive_str(*primitive),
            terminals: pins.iter().map(String::as_str).collect(),
        },
        SimToml::Model {
            spice_prefix,
            entry,
            pins,
            supply,
            ..
        } => CanonicalSim::Model {
            spice_prefix: *spice_prefix,
            entry: entry.as_str(),
            terminals: pins.iter().map(String::as_str).collect(),
            supply: map_toml_supply(supply),
            spice: spice.unwrap_or(""),
        },
        SimToml::Subckt {
            entry,
            pins,
            supply,
            ..
        } => CanonicalSim::Subckt {
            entry: entry.as_str(),
            terminals: pins.iter().map(String::as_str).collect(),
            supply: map_toml_supply(supply),
            spice: spice.unwrap_or(""),
        },
    };

    hash_canonical(CanonicalContent {
        name: &part.name,
        category: &part.category,
        description: &part.description,
        designator_prefix: part.designator_prefix.as_deref().unwrap_or(""),
        primary_param: part.primary_param.as_deref(),
        symbol_name: &part.symbol.builtin,
        pins,
        params,
        sim,
    })
}

/// Recomputes the canonical `PK5` content hash directly from an [`EmbeddedPartDef`] and the name
/// of its built-in symbol (`PD9`).
///
/// Returns `None` if a parameter default does not match its declared kind or if any simulation
/// terminal or supply pin index is out of range of `def.pins`.
pub(crate) fn hash_embedded(def: &EmbeddedPartDef, symbol_name: &str) -> Option<ContentHash> {
    let pins = def
        .pins
        .iter()
        .map(|pin| CanonicalPin {
            number: &pin.number,
            name: &pin.name,
            role: doc_pin_role_str(pin.role),
        })
        .collect();

    let mut params = Vec::with_capacity(def.params.len());
    for spec in &def.params {
        let value = match (&spec.kind, &spec.default) {
            (DocParamKind::Real { unit, min, max }, ParamValue::Real { raw, value }) => {
                CanonicalParam::Real {
                    unit: unit.as_deref(),
                    min_bits: min.map(|v| v.get().to_bits()),
                    max_bits: max.map(|v| v.get().to_bits()),
                    default_raw: raw,
                    default_bits: value.get().to_bits(),
                }
            }
            (DocParamKind::Int { min, max }, ParamValue::Int(default)) => CanonicalParam::Int {
                min: *min,
                max: *max,
                default: *default,
            },
            (DocParamKind::Bool, ParamValue::Bool(default)) => {
                CanonicalParam::Bool { default: *default }
            }
            (DocParamKind::Enum(variants), ParamValue::Enum(default)) => CanonicalParam::Enum {
                variants: variants.iter().map(Arc::as_ref).collect(),
                default,
            },
            (DocParamKind::Text, ParamValue::Text(default)) => CanonicalParam::Text { default },
            _ => return None,
        };
        params.push(CanonicalParamEntry {
            name: &spec.name,
            label: &spec.label,
            optional: spec.optional,
            value,
        });
    }

    let pin_number =
        |idx: u16| -> Option<&str> { def.pins.get(usize::from(idx)).map(|p| &*p.number) };
    let map_terminals = |terminals: &[u16]| -> Option<Vec<&str>> {
        terminals.iter().copied().map(pin_number).collect()
    };
    let map_supply =
        |supply: &Option<omnia_doc::SupplyDecl>| -> Option<Option<CanonicalSupply<'_>>> {
            match supply {
                None => Some(None),
                Some(s) => Some(Some(CanonicalSupply {
                    pos: pin_number(s.pos)?,
                    neg: pin_number(s.neg)?,
                    implicit_bits: s
                        .implicit
                        .map(|(pos, neg)| (pos.get().to_bits(), neg.get().to_bits())),
                })),
            }
        };

    let sim = match &def.sim {
        EmbeddedSimBinding::None => CanonicalSim::None,
        EmbeddedSimBinding::Primitive { kind, terminals } => CanonicalSim::Primitive {
            kind: doc_primitive_str(*kind),
            terminals: map_terminals(terminals)?,
        },
        EmbeddedSimBinding::Model {
            spice_prefix,
            entry,
            terminals,
            spice,
            supply,
        } => CanonicalSim::Model {
            spice_prefix: *spice_prefix,
            entry,
            terminals: map_terminals(terminals)?,
            supply: map_supply(supply)?,
            spice,
        },
        EmbeddedSimBinding::Subckt {
            entry,
            terminals,
            spice,
            supply,
        } => CanonicalSim::Subckt {
            entry,
            terminals: map_terminals(terminals)?,
            supply: map_supply(supply)?,
            spice,
        },
    };

    Some(hash_canonical(CanonicalContent {
        name: &def.name,
        category: &def.category,
        description: &def.description,
        designator_prefix: &def.designator_prefix,
        primary_param: def.primary_param.as_deref(),
        symbol_name,
        pins,
        params,
        sim,
    }))
}
