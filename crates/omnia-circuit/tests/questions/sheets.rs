//! Deterministic sheet library for the C2.4 circuit question set (`context-plan.md` section 10).
//!
//! Includes:
//! - The three generated benchmark sheets (`100`, `1k`, `10k`), reproducing `omnia-bench`'s
//!   `SplitMix64` generator item-for-item (verified against the frozen 64-bit FNV-1a fingerprints
//!   of `Parts100`, `Parts1k`, `Parts10k` at seed `42`).
//! - Twenty hand-built circuits (`hb01`..`hb20`) covering dividers, RC/LC filters, op-amp stages,
//!   channel arrays, multi-rail power distribution, hub nets, absence/ERC anomalies, transistor
//!   and isolated stages, and `CK9` special-character / unlabelled-net cases.

use std::sync::Arc;

use omnia_doc::{
    Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, FiniteF64,
    ItemId, Label, LabelId, Orient, PIN_LATTICE_NM, ParamKind, ParamValue, Params, Part, PartId,
    PinRole, PlaceDef, PrimitiveKind, Pt, SymbolId, Wire, WireId, parse_value, part_def::validate,
};
use omnia_symbols::SymbolLibrary;

pub const BENCH_SEED: u64 = 42;
pub const STEP: i32 = 2 * PIN_LATTICE_NM; // 2.54 mm

/// Frozen 64-bit FNV-1a fingerprints matching `crates/omnia-bench/src/generate.rs` at seed `42`.
pub const FINGERPRINT_PARTS_100: u64 = 0x30a1_33dc_d049_3e6c;
pub const FINGERPRINT_PARTS_1K: u64 = 0xf5c4_aef3_7200_22c0;
pub const FINGERPRINT_PARTS_10K: u64 = 0x8e2c_84ae_42a7_d2b6;

/// Fixed list of the six original built-in symbols in their original `SymbolId` order (`PD11`).
const STRESS_SYMBOLS: [SymbolId; 6] = [
    SymbolId(0),
    SymbolId(1),
    SymbolId(2),
    SymbolId(3),
    SymbolId(4),
    SymbolId(5),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SheetKind {
    Generated100,
    Generated1k,
    Generated10k,
    HandBuilt,
}

impl SheetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Generated100 => "generated_100",
            Self::Generated1k => "generated_1k",
            Self::Generated10k => "generated_10k",
            Self::HandBuilt => "hand_built",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GeneratedScale {
    Parts100,
    Parts1k,
    Parts10k,
}

impl GeneratedScale {
    pub const fn counts(self) -> (usize, usize) {
        match self {
            Self::Parts100 => (100, 200),
            Self::Parts1k => (1_000, 2_000),
            Self::Parts10k => (10_000, 20_000),
        }
    }

    pub const fn sheet_name(self) -> &'static str {
        match self {
            Self::Parts100 => "gen_100",
            Self::Parts1k => "gen_1k",
            Self::Parts10k => "gen_10k",
        }
    }

    pub const fn sheet_kind(self) -> SheetKind {
        match self {
            Self::Parts100 => SheetKind::Generated100,
            Self::Parts1k => SheetKind::Generated1k,
            Self::Parts10k => SheetKind::Generated10k,
        }
    }

    pub const fn expected_fingerprint(self) -> u64 {
        match self {
            Self::Parts100 => FINGERPRINT_PARTS_100,
            Self::Parts1k => FINGERPRINT_PARTS_1K,
            Self::Parts10k => FINGERPRINT_PARTS_10K,
        }
    }
}

struct SplitMix64(u64);
impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
}

/// Generates `Parts100`, `Parts1k`, or `Parts10k` with the exact deterministic layout of
/// `crates/omnia-bench/src/generate.rs`, keeping `omnia-circuit` free of GPUI/bench dependencies.
pub fn generate_bench_sheet(scale: GeneratedScale, seed: u64) -> Doc {
    let symbols = SymbolLibrary::builtin();
    let defs: Vec<_> = STRESS_SYMBOLS.iter().map(|&id| symbols.get(id)).collect();
    let (count, wire_count) = scale.counts();
    let columns = match scale {
        GeneratedScale::Parts10k => 100,
        GeneratedScale::Parts100 => 10,
        GeneratedScale::Parts1k => 32,
    };
    let rows = count.div_ceil(columns);
    let pitch = 12 * PIN_LATTICE_NM;
    let mut rng = SplitMix64(seed);
    let mut parts = Vec::with_capacity(count);
    let mut wires = Vec::with_capacity(wire_count);
    for i in 0..count {
        let def = defs[(rng.next() % defs.len() as u64) as usize];
        let orient = Orient::ALL[(rng.next() % 8) as usize];
        let at = Pt {
            x: (i % columns) as i32 * pitch
                - (columns as i32 - 1) * pitch / 2 / PIN_LATTICE_NM * PIN_LATTICE_NM,
            y: (i / columns) as i32 * pitch
                - (rows as i32 - 1) * pitch / 2 / PIN_LATTICE_NM * PIN_LATTICE_NM,
        };
        let pin = at + orient.apply(def.pins[0].at);
        for j in 0..wire_count / count {
            let distance = PIN_LATTICE_NM;
            let delta = match j % 4 {
                0 => Pt { x: distance, y: 0 },
                1 => Pt { x: 0, y: distance },
                2 => Pt { x: -distance, y: 0 },
                _ => Pt { x: 0, y: -distance },
            };
            let a = pin
                + Pt {
                    x: delta.x * (j / 4) as i32,
                    y: delta.y * (j / 4) as i32,
                };
            wires.push(Wire { a, b: a + delta });
        }
        let designator = format!("U{}", i + 1);
        let value = format!("{}k", 1 + rng.next() % 999);
        parts.push((
            Part {
                symbol: def.id,
                at,
                orient,
                designator: designator.into(),
                value: value.into(),
            },
            def.pins.iter().map(|p| p.at).collect(),
            def.bounds,
        ));
    }
    Doc::from_items(parts, wires, std::iter::empty::<Label>())
        .expect("generated benchmark sheet fits K1 and INV1")
}

/// 64-bit FNV-1a fingerprint matching `crates/omnia-bench/src/generate.rs::tests::fingerprint`.
pub fn sheet_fingerprint(doc: &Doc) -> u64 {
    struct Fnv1a(u64);
    impl Fnv1a {
        const fn new() -> Self {
            Self(0xcbf2_9ce4_8422_2325)
        }
        fn bytes(&mut self, bytes: &[u8]) {
            for &b in bytes {
                self.0 ^= u64::from(b);
                self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
            }
        }
        fn u8(&mut self, v: u8) {
            self.bytes(&[v]);
        }
        fn u16(&mut self, v: u16) {
            self.bytes(&v.to_le_bytes());
        }
        fn u32(&mut self, v: u32) {
            self.bytes(&v.to_le_bytes());
        }
        fn i32(&mut self, v: i32) {
            self.bytes(&v.to_le_bytes());
        }
        fn usize(&mut self, v: usize) {
            self.bytes(&(v as u64).to_le_bytes());
        }
        fn pt(&mut self, p: Pt) {
            self.i32(p.x);
            self.i32(p.y);
        }
        fn str(&mut self, s: &str) {
            self.usize(s.len());
            self.bytes(s.as_bytes());
        }
    }

    let mut h = Fnv1a::new();
    h.u8(b'P');
    let parts: Vec<_> = doc.parts().collect();
    h.usize(parts.len());
    for (id, part) in parts {
        h.u32(id.0);
        h.u16(part.symbol.raw());
        h.pt(part.at);
        h.u8(part.orient.to_raw());
        let pins = doc.pins(id).expect("live part has stored pins");
        h.usize(pins.len());
        for &pin in pins {
            h.pt(pin);
        }
        let def_id = doc.part_def_id(id).expect("live part has definition id");
        let bounds = doc
            .part_def(def_id)
            .expect("live part definition exists")
            .local_bounds;
        h.pt(bounds.min);
        h.pt(bounds.max);
        h.str(&part.designator);
        h.str(&part.value);
    }
    h.u8(b'W');
    let wires: Vec<_> = doc.wires().collect();
    h.usize(wires.len());
    for (id, wire) in wires {
        h.u32(id.0);
        h.pt(wire.a);
        h.pt(wire.b);
    }
    h.u8(b'L');
    let labels: Vec<_> = doc.labels().collect();
    h.usize(labels.len());
    for (id, label) in labels {
        h.u32(id.0);
        h.pt(label.at);
        h.str(&label.text);
    }
    h.0
}

// ---------------------------------------------------------------------------------------------
// Low-level placement & wiring helpers for the 20 hand-built circuits
// ---------------------------------------------------------------------------------------------

pub const fn pt(gx: i32, gy: i32) -> Pt {
    Pt {
        x: gx * STEP,
        y: gy * STEP,
    }
}

/// Grid cell origin for non-overlapping hand-built parts (`16 * STEP` pitch guarantees zero
/// accidental overlap even for 180px op-amps).
const fn cell(col: i32, row: i32) -> Pt {
    pt(col * 16, row * 16)
}

fn real_param(raw: &str, unit: Option<&str>) -> ParamValue {
    ParamValue::Real {
        raw: Arc::from(raw),
        value: parse_value(raw, unit).expect("valid real value"),
    }
}

fn place_legacy(
    doc: &mut Doc,
    symbols: &SymbolLibrary,
    sym_name: &str,
    at: Pt,
    orient: Orient,
    designator: &str,
    value: &str,
) -> PartId {
    let sym = symbols.by_name(sym_name).expect("built-in symbol exists");
    let cmd = symbols.place_command(sym, at, orient, Arc::from(designator), Arc::from(value));
    let change = doc.apply(cmd).expect("place legacy part succeeds");
    match change.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected one placed part, got {other:?}"),
    }
}

fn place_embedded(
    doc: &mut Doc,
    def: &Arc<EmbeddedPartDef>,
    at: Pt,
    orient: Orient,
    designator: &str,
    value: &str,
    params: Params,
) -> PartId {
    let cmd = Command::PlacePart {
        part: Part {
            symbol: def.symbol,
            at,
            orient,
            designator: Arc::from(designator),
            value: Arc::from(value),
        },
        local_pins: def.local_pins.clone(),
        local_bounds: def.local_bounds,
        def: PlaceDef::Embed(Arc::clone(def)),
        params,
    };
    let change = doc.apply(cmd).expect("place embedded part succeeds");
    match change.added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected one placed embedded part, got {other:?}"),
    }
}

pub fn add_label_at(doc: &mut Doc, at: Pt, text: &str) -> LabelId {
    let change = doc
        .apply(Command::AddLabel(Label {
            at,
            text: Arc::from(text),
        }))
        .expect("add label succeeds");
    match change.added[..] {
        [ItemId::Label(id)] => id,
        ref other => panic!("expected one added label, got {other:?}"),
    }
}

pub fn label_pin(doc: &mut Doc, part: PartId, pin_idx: usize, text: &str) -> LabelId {
    let pos = doc.pins(part).expect("part has pins")[pin_idx];
    add_label_at(doc, pos, text)
}

pub fn add_wire(doc: &mut Doc, a: Pt, b: Pt) -> WireId {
    let change = doc
        .apply(Command::AddWires(vec![Wire { a, b }]))
        .expect("add wire succeeds");
    match change.added[..] {
        [ItemId::Wire(id), ..] => id,
        ref other => panic!("expected added wire, got {other:?}"),
    }
}

pub fn wire_pins_manhattan(
    doc: &mut Doc,
    a_part: PartId,
    a_pin: usize,
    b_part: PartId,
    b_pin: usize,
) {
    let a = doc.pins(a_part).expect("part a pins")[a_pin];
    let b = doc.pins(b_part).expect("part b pins")[b_pin];
    assert_ne!(a, b, "pins already coincident");
    if a.x == b.x || a.y == b.y {
        add_wire(doc, a, b);
    } else {
        let elbow = Pt { x: b.x, y: a.y };
        doc.apply(Command::AddWires(vec![
            Wire { a, b: elbow },
            Wire { a: elbow, b },
        ]))
        .expect("add manhattan wire succeeds");
    }
}

// ---------------------------------------------------------------------------------------------
// Validated embedded part definitions for realistic role-aware circuits
// ---------------------------------------------------------------------------------------------

struct PassiveDefSpec<'a> {
    sym_name: &'a str,
    source_id: &'a str,
    name: &'a str,
    prefix: &'a str,
    param_name: &'a str,
    unit: &'a str,
    default_raw: &'a str,
    prim: PrimitiveKind,
}

fn make_two_pin_passive_def(
    symbols: &SymbolLibrary,
    spec: PassiveDefSpec<'_>,
) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name(spec.sym_name).expect("symbol exists");
    let sym = symbols.get(sym_id);
    let def = EmbeddedPartDef {
        source_id: Arc::from(spec.source_id),
        content_hash: None,
        name: Arc::from(spec.name),
        category: Arc::from("Passives"),
        description: Arc::from(spec.name),
        designator_prefix: Arc::from(spec.prefix),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("1"),
                role: PinRole::Passive,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("2"),
                role: PinRole::Passive,
            },
        ],
        params: vec![EmbeddedParamSpec {
            name: Arc::from(spec.param_name),
            label: Arc::from(spec.param_name),
            kind: ParamKind::Real {
                unit: Some(Arc::from(spec.unit)),
                min: Some(FiniteF64::new(1e-15).unwrap()),
                max: Some(FiniteF64::new(1e12).unwrap()),
            },
            default: real_param(spec.default_raw, Some(spec.unit)),
            optional: false,
        }],
        primary_param: Some(Arc::from(spec.param_name)),
        sim: EmbeddedSimBinding::Primitive {
            kind: spec.prim,
            terminals: vec![0, 1],
        },
    };
    validate(&def).expect("two-pin passive embedded def validates");
    Arc::new(def)
}

pub fn def_resistor(symbols: &SymbolLibrary, default_raw: &str) -> Arc<EmbeddedPartDef> {
    make_two_pin_passive_def(
        symbols,
        PassiveDefSpec {
            sym_name: "Resistor-IEEE-Standard",
            source_id: "questions:resistor",
            name: "Resistor",
            prefix: "R",
            param_name: "resistance",
            unit: "ohm",
            default_raw,
            prim: PrimitiveKind::Resistor,
        },
    )
}

pub fn def_capacitor(symbols: &SymbolLibrary, default_raw: &str) -> Arc<EmbeddedPartDef> {
    make_two_pin_passive_def(
        symbols,
        PassiveDefSpec {
            sym_name: "Capacitor-IEEE-NonPolarized",
            source_id: "questions:capacitor",
            name: "Capacitor",
            prefix: "C",
            param_name: "capacitance",
            unit: "F",
            default_raw,
            prim: PrimitiveKind::Capacitor,
        },
    )
}

fn def_inductor(symbols: &SymbolLibrary, default_raw: &str) -> Arc<EmbeddedPartDef> {
    make_two_pin_passive_def(
        symbols,
        PassiveDefSpec {
            sym_name: "Inductor-COM-Air",
            source_id: "questions:inductor",
            name: "Inductor",
            prefix: "L",
            param_name: "inductance",
            unit: "H",
            default_raw,
            prim: PrimitiveKind::Inductor,
        },
    )
}

fn def_vsource(symbols: &SymbolLibrary, default_raw: &str) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("Source-COM-DC").unwrap();
    let sym = symbols.get(sym_id);
    let def = EmbeddedPartDef {
        source_id: Arc::from("questions:vsource"),
        content_hash: None,
        name: Arc::from("DC Source"),
        category: Arc::from("Sources"),
        description: Arc::from("Independent DC voltage source"),
        designator_prefix: Arc::from("V"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("+"),
                role: PinRole::Power,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("-"),
                role: PinRole::Ground,
            },
        ],
        params: vec![EmbeddedParamSpec {
            name: Arc::from("dc"),
            label: Arc::from("DC Voltage"),
            kind: ParamKind::Real {
                unit: Some(Arc::from("V")),
                min: Some(FiniteF64::new(-1e6).unwrap()),
                max: Some(FiniteF64::new(1e6).unwrap()),
            },
            default: real_param(default_raw, Some("V")),
            optional: false,
        }],
        primary_param: Some(Arc::from("dc")),
        sim: EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::VSource,
            terminals: vec![0, 1],
        },
    };
    validate(&def).expect("vsource def validates");
    Arc::new(def)
}

fn def_opamp(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("IC-COM-OpAmp").unwrap();
    let sym = symbols.get(sym_id);
    let def = EmbeddedPartDef {
        source_id: Arc::from("questions:opamp"),
        content_hash: None,
        name: Arc::from("OpAmp"),
        category: Arc::from("Amplifiers"),
        description: Arc::from("Generic operational amplifier"),
        designator_prefix: Arc::from("U"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("3"),
                name: Arc::from("IN+"),
                role: PinRole::Input,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("IN-"),
                role: PinRole::Input,
            },
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("OUT"),
                role: PinRole::Output,
            },
            EmbeddedPin {
                number: Arc::from("8"),
                name: Arc::from("V+"),
                role: PinRole::Power,
            },
            EmbeddedPin {
                number: Arc::from("4"),
                name: Arc::from("V-"),
                role: PinRole::Power,
            },
        ],
        params: Vec::new(),
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    };
    validate(&def).expect("opamp def validates");
    Arc::new(def)
}

fn def_rail_pos(symbols: &SymbolLibrary, default_raw: &str) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("Power-Omnia-RailPos").unwrap();
    let sym = symbols.get(sym_id);
    let def = EmbeddedPartDef {
        source_id: Arc::from("questions:rail_pos"),
        content_hash: None,
        name: Arc::from("Positive Rail"),
        category: Arc::from("Power"),
        description: Arc::from("Positive supply rail"),
        designator_prefix: Arc::from("PWR"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![EmbeddedPin {
            number: Arc::from("1"),
            name: Arc::from("1"),
            role: PinRole::Power,
        }],
        params: vec![EmbeddedParamSpec {
            name: Arc::from("dc"),
            label: Arc::from("Rail Voltage"),
            kind: ParamKind::Real {
                unit: Some(Arc::from("V")),
                min: Some(FiniteF64::new(-1e6).unwrap()),
                max: Some(FiniteF64::new(1e6).unwrap()),
            },
            default: real_param(default_raw, Some("V")),
            optional: false,
        }],
        primary_param: Some(Arc::from("dc")),
        sim: EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Rail,
            terminals: vec![0],
        },
    };
    validate(&def).expect("rail_pos def validates");
    Arc::new(def)
}

fn def_rail_neg(symbols: &SymbolLibrary, default_raw: &str) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("Power-Omnia-RailNeg").unwrap();
    let sym = symbols.get(sym_id);
    let def = EmbeddedPartDef {
        source_id: Arc::from("questions:rail_neg"),
        content_hash: None,
        name: Arc::from("Negative Rail"),
        category: Arc::from("Power"),
        description: Arc::from("Negative supply rail"),
        designator_prefix: Arc::from("PWR"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![EmbeddedPin {
            number: Arc::from("1"),
            name: Arc::from("1"),
            role: PinRole::Power,
        }],
        params: vec![EmbeddedParamSpec {
            name: Arc::from("dc"),
            label: Arc::from("Rail Voltage"),
            kind: ParamKind::Real {
                unit: Some(Arc::from("V")),
                min: Some(FiniteF64::new(-1e6).unwrap()),
                max: Some(FiniteF64::new(1e6).unwrap()),
            },
            default: real_param(default_raw, Some("V")),
            optional: false,
        }],
        primary_param: Some(Arc::from("dc")),
        sim: EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Rail,
            terminals: vec![0],
        },
    };
    validate(&def).expect("rail_neg def validates");
    Arc::new(def)
}

fn def_bjt_npn(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("Transistor-COM-BJT-NPN").unwrap();
    let sym = symbols.get(sym_id);
    let def = EmbeddedPartDef {
        source_id: Arc::from("questions:bjt_npn"),
        content_hash: None,
        name: Arc::from("NPN BJT"),
        category: Arc::from("Transistors"),
        description: Arc::from("General-purpose NPN BJT"),
        designator_prefix: Arc::from("Q"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("C"),
                role: PinRole::Passive,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("B"),
                role: PinRole::Input,
            },
            EmbeddedPin {
                number: Arc::from("3"),
                name: Arc::from("E"),
                role: PinRole::Passive,
            },
        ],
        params: Vec::new(),
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    };
    validate(&def).expect("bjt def validates");
    Arc::new(def)
}

fn def_mosfet_n(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols
        .by_name("Transistor-COM-MOSFET-N-Enhancement")
        .unwrap();
    let sym = symbols.get(sym_id);
    let def = EmbeddedPartDef {
        source_id: Arc::from("questions:nmos"),
        content_hash: None,
        name: Arc::from("NMOS"),
        category: Arc::from("Transistors"),
        description: Arc::from("Enhancement-mode N-channel MOSFET"),
        designator_prefix: Arc::from("Q"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("D"),
                role: PinRole::Passive,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("G"),
                role: PinRole::Input,
            },
            EmbeddedPin {
                number: Arc::from("3"),
                name: Arc::from("S"),
                role: PinRole::Passive,
            },
        ],
        params: Vec::new(),
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    };
    validate(&def).expect("nmos def validates");
    Arc::new(def)
}

fn def_optocoupler(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("Optocoupler-Omnia-NPN").unwrap();
    let sym = symbols.get(sym_id);
    let def = EmbeddedPartDef {
        source_id: Arc::from("questions:opto"),
        content_hash: None,
        name: Arc::from("Optocoupler"),
        category: Arc::from("Isolation"),
        description: Arc::from("NPN phototransistor optocoupler"),
        designator_prefix: Arc::from("U"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("A"),
                role: PinRole::Input,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("K"),
                role: PinRole::Passive,
            },
            EmbeddedPin {
                number: Arc::from("3"),
                name: Arc::from("E"),
                role: PinRole::Passive,
            },
            EmbeddedPin {
                number: Arc::from("4"),
                name: Arc::from("C"),
                role: PinRole::Output,
            },
        ],
        params: Vec::new(),
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    };
    validate(&def).expect("opto def validates");
    Arc::new(def)
}

fn def_pot_with_nc(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("Resistor-IEEE-Potentiometer").unwrap();
    let sym = symbols.get(sym_id);
    let def = EmbeddedPartDef {
        source_id: Arc::from("questions:three_pin_nc"),
        content_hash: None,
        name: Arc::from("ThreePinNC"),
        category: Arc::from("IC"),
        description: Arc::from("3-pin test IC with a dedicated NC pin"),
        designator_prefix: Arc::from("U"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("IN"),
                role: PinRole::Input,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("OUT"),
                role: PinRole::Output,
            },
            EmbeddedPin {
                number: Arc::from("3"),
                name: Arc::from("NC"),
                role: PinRole::NoConnect,
            },
        ],
        params: Vec::new(),
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    };
    validate(&def).expect("three_pin_nc def validates");
    Arc::new(def)
}

fn def_ground_pin_ic(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    let sym = symbols.get(sym_id);
    let def = EmbeddedPartDef {
        source_id: Arc::from("questions:agnd_sensor"),
        content_hash: None,
        name: Arc::from("AnalogSensor"),
        category: Arc::from("Sensors"),
        description: Arc::from("Two-pin sensor with signal output and ground-role pin"),
        designator_prefix: Arc::from("U"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from("1"),
                name: Arc::from("SIG"),
                role: PinRole::Output,
            },
            EmbeddedPin {
                number: Arc::from("2"),
                name: Arc::from("AGND"),
                role: PinRole::Ground,
            },
        ],
        params: Vec::new(),
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    };
    validate(&def).expect("agnd_sensor def validates");
    Arc::new(def)
}

fn override_if_diff(def: &EmbeddedPartDef, param_name: &str, val: ParamValue) -> Params {
    let mut p = Params::new();
    let matches_default = def
        .param(param_name)
        .is_some_and(|spec| spec.default == val);
    if !matches_default {
        p.insert(Arc::from(param_name), val);
    }
    p
}

fn place_r(doc: &mut Doc, def: &Arc<EmbeddedPartDef>, at: Pt, des: &str, raw: &str) -> PartId {
    let params = override_if_diff(def, "resistance", real_param(raw, Some("ohm")));
    place_embedded(doc, def, at, Orient::IDENTITY, des, raw, params)
}

fn place_c(doc: &mut Doc, def: &Arc<EmbeddedPartDef>, at: Pt, des: &str, raw: &str) -> PartId {
    let params = override_if_diff(def, "capacitance", real_param(raw, Some("F")));
    place_embedded(doc, def, at, Orient::IDENTITY, des, raw, params)
}

fn place_l(doc: &mut Doc, def: &Arc<EmbeddedPartDef>, at: Pt, des: &str, raw: &str) -> PartId {
    let params = override_if_diff(def, "inductance", real_param(raw, Some("H")));
    place_embedded(doc, def, at, Orient::IDENTITY, des, raw, params)
}

fn place_v(doc: &mut Doc, def: &Arc<EmbeddedPartDef>, at: Pt, des: &str, raw: &str) -> PartId {
    let params = override_if_diff(def, "dc", real_param(raw, Some("V")));
    place_embedded(doc, def, at, Orient::IDENTITY, des, raw, params)
}

fn place_rail_pos(
    doc: &mut Doc,
    def: &Arc<EmbeddedPartDef>,
    at: Pt,
    des: &str,
    raw: &str,
    net: &str,
) -> PartId {
    let params = override_if_diff(def, "dc", real_param(raw, Some("V")));
    let p = place_embedded(doc, def, at, Orient::IDENTITY, des, raw, params);
    label_pin(doc, p, 0, net);
    p
}

fn place_rail_neg(
    doc: &mut Doc,
    def: &Arc<EmbeddedPartDef>,
    at: Pt,
    des: &str,
    raw: &str,
    net: &str,
) -> PartId {
    let params = override_if_diff(def, "dc", real_param(raw, Some("V")));
    let p = place_embedded(doc, def, at, Orient::IDENTITY, des, raw, params);
    label_pin(doc, p, 0, net);
    p
}

fn place_gnd(doc: &mut Doc, symbols: &SymbolLibrary, at: Pt, des: &str, net: &str) -> PartId {
    let p = place_legacy(
        doc,
        symbols,
        "Ground-COM-General",
        at,
        Orient::IDENTITY,
        des,
        "",
    );
    label_pin(doc, p, 0, net);
    p
}

// ---------------------------------------------------------------------------------------------
// Twenty hand-built circuits (`hb01` .. `hb20`)
// ---------------------------------------------------------------------------------------------

pub struct HandBuiltSheet {
    pub id: &'static str,
    pub description: &'static str,
    pub doc: Doc,
}

pub fn build_all_hand_built_sheets(symbols: &SymbolLibrary) -> Vec<HandBuiltSheet> {
    vec![
        hb01_voltage_divider(symbols),
        hb02_rc_lowpass(symbols),
        hb03_lc_bandpass(symbols),
        hb04_opamp_inverting(symbols),
        hb05_opamp_noninverting(symbols),
        hb06_opamp_follower_cascade(symbols),
        hb07_channel_array_4ch(symbols),
        hb08_channel_array_8ch_mismatch(symbols),
        hb09_dual_rail_regulator_tree(symbols),
        hb10_decoupling_hub_36pins(symbols),
        hb11_unconnected_pins_audit(symbols),
        hb12_missing_ground_name_only(symbols),
        hb13_zero_label_reference(symbols),
        hb14_duplicate_and_blank_designators(symbols),
        hb15_multiple_and_case_labels(symbols),
        hb16_tier1_role_conflicts(symbols),
        hb17_bjt_common_emitter(symbols),
        hb18_mosfet_hbridge_half(symbols),
        hb19_opto_isolated_stage(symbols),
        hb20_special_names_and_unlabelled(symbols),
    ]
}

/// 1. Resistive voltage divider (`V1`, `R1` 10k, `R2` 4.7k, `GND1`) with physical wires.
fn hb01_voltage_divider(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "10k");
    let dv = def_vsource(symbols, "5V");
    let v1 = place_v(&mut doc, &dv, cell(0, 0), "V1", "5V");
    let r1 = place_r(&mut doc, &dr, cell(1, 0), "R1", "10k");
    let r2 = place_r(&mut doc, &dr, cell(2, 0), "R2", "4.7k");
    place_gnd(&mut doc, symbols, cell(0, 1), "GND1", "GND");

    // Wire V1.+ -> R1.1 (VIN), R1.2 -> R2.1 (VOUT), R2.2 & V1.- -> GND.
    wire_pins_manhattan(&mut doc, v1, 0, r1, 0);
    label_pin(&mut doc, v1, 0, "VIN");
    wire_pins_manhattan(&mut doc, r1, 1, r2, 0);
    label_pin(&mut doc, r1, 1, "VOUT");
    label_pin(&mut doc, v1, 1, "GND");
    label_pin(&mut doc, r2, 1, "GND");

    HandBuiltSheet {
        id: "hb01_voltage_divider",
        description: "Resistive voltage divider (V1 5V, R1 10k, R2 4.7k, GND)",
        doc,
    }
}

/// 2. First-order RC low-pass filter (`V1`, `R1` 1k, `C1` 100n, `R2` 100k load, `GND1`).
fn hb02_rc_lowpass(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "1k");
    let dc = def_capacitor(symbols, "100n");
    let dv = def_vsource(symbols, "3.3V");

    let v1 = place_v(&mut doc, &dv, cell(0, 0), "V1", "3.3V");
    let r1 = place_r(&mut doc, &dr, cell(1, 0), "R1", "1k");
    let c1 = place_c(&mut doc, &dc, cell(2, 0), "C1", "100n");
    let r2 = place_r(&mut doc, &dr, cell(3, 0), "R2", "100k");
    place_gnd(&mut doc, symbols, cell(0, 1), "GND1", "GND");

    label_pin(&mut doc, v1, 0, "VIN");
    label_pin(&mut doc, v1, 1, "GND");
    label_pin(&mut doc, r1, 0, "VIN");
    label_pin(&mut doc, r1, 1, "FILT");
    label_pin(&mut doc, c1, 0, "FILT");
    label_pin(&mut doc, c1, 1, "GND");
    label_pin(&mut doc, r2, 0, "FILT");
    label_pin(&mut doc, r2, 1, "GND");

    HandBuiltSheet {
        id: "hb02_rc_lowpass",
        description: "First-order RC low-pass filter (R1 1k, C1 100n, R2 100k)",
        doc,
    }
}

/// 3. Two-section LC ladder filter (`L1`, `C1`, `L2`, `C2`, `R1` 50 ohm termination).
fn hb03_lc_bandpass(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dl = def_inductor(symbols, "10u");
    let dc = def_capacitor(symbols, "100n");
    let dr = def_resistor(symbols, "50");
    let dv = def_vsource(symbols, "1V");

    let v1 = place_v(&mut doc, &dv, cell(0, 0), "V1", "1V");
    let l1 = place_l(&mut doc, &dl, cell(1, 0), "L1", "10u");
    let c1 = place_c(&mut doc, &dc, cell(2, 0), "C1", "100n");
    let l2 = place_l(&mut doc, &dl, cell(3, 0), "L2", "4.7u");
    let c2 = place_c(&mut doc, &dc, cell(4, 0), "C2", "47n");
    let r1 = place_r(&mut doc, &dr, cell(5, 0), "R1", "50");
    place_gnd(&mut doc, symbols, cell(0, 1), "GND1", "GND");

    label_pin(&mut doc, v1, 0, "RF_IN");
    label_pin(&mut doc, v1, 1, "GND");
    label_pin(&mut doc, l1, 0, "RF_IN");
    label_pin(&mut doc, l1, 1, "LC_MID");
    label_pin(&mut doc, c1, 0, "LC_MID");
    label_pin(&mut doc, c1, 1, "GND");
    label_pin(&mut doc, l2, 0, "LC_MID");
    label_pin(&mut doc, l2, 1, "RF_OUT");
    label_pin(&mut doc, c2, 0, "RF_OUT");
    label_pin(&mut doc, c2, 1, "GND");
    label_pin(&mut doc, r1, 0, "RF_OUT");
    label_pin(&mut doc, r1, 1, "GND");

    HandBuiltSheet {
        id: "hb03_lc_bandpass",
        description: "Two-section LC ladder filter with 50 ohm termination",
        doc,
    }
}

/// 4. Inverting op-amp stage (`U1`, `R1` 10k, `R2` 100k, `R3` 10k load, `VCC`/`VEE`/`GND`).
fn hb04_opamp_inverting(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "10k");
    let du = def_opamp(symbols);
    let dp = def_rail_pos(symbols, "15V");
    let dn = def_rail_neg(symbols, "-15V");

    let u1 = place_embedded(
        &mut doc,
        &du,
        cell(2, 0),
        Orient::IDENTITY,
        "U1",
        "OPA2134",
        Params::new(),
    );
    let r1 = place_r(&mut doc, &dr, cell(0, 0), "R1", "10k");
    let r2 = place_r(&mut doc, &dr, cell(1, 0), "R2", "100k");
    let r3 = place_r(&mut doc, &dr, cell(3, 0), "R3", "10k");
    place_rail_pos(&mut doc, &dp, cell(0, 1), "PWR1", "15V", "VCC");
    place_rail_neg(&mut doc, &dn, cell(1, 1), "PWR2", "-15V", "VEE");
    place_gnd(&mut doc, symbols, cell(2, 1), "GND1", "GND");

    label_pin(&mut doc, r1, 0, "VIN");
    label_pin(&mut doc, r1, 1, "SUM");
    label_pin(&mut doc, r2, 0, "SUM");
    label_pin(&mut doc, r2, 1, "VOUT");
    label_pin(&mut doc, r3, 0, "VOUT");
    label_pin(&mut doc, r3, 1, "GND");

    // OpAmp pins: 0=IN+, 1=IN-, 2=OUT, 3=V+, 4=V-
    label_pin(&mut doc, u1, 0, "GND");
    label_pin(&mut doc, u1, 1, "SUM");
    label_pin(&mut doc, u1, 2, "VOUT");
    label_pin(&mut doc, u1, 3, "VCC");
    label_pin(&mut doc, u1, 4, "VEE");

    HandBuiltSheet {
        id: "hb04_opamp_inverting",
        description: "Inverting op-amp amplifier (gain -10) with dual supplies",
        doc,
    }
}

/// 5. Non-inverting op-amp stage (`U1`, `R1` 1k, `R2` 9k, `R3` 10k input, `C1` decoupling).
fn hb05_opamp_noninverting(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "1k");
    let dc = def_capacitor(symbols, "100n");
    let du = def_opamp(symbols);
    let dp = def_rail_pos(symbols, "12V");
    let dn = def_rail_neg(symbols, "-12V");

    let u1 = place_embedded(
        &mut doc,
        &du,
        cell(2, 0),
        Orient::IDENTITY,
        "U1",
        "TL072",
        Params::new(),
    );
    let r1 = place_r(&mut doc, &dr, cell(0, 0), "R1", "1k");
    let r2 = place_r(&mut doc, &dr, cell(1, 0), "R2", "9k");
    let r3 = place_r(&mut doc, &dr, cell(3, 0), "R3", "10k");
    let c1 = place_c(&mut doc, &dc, cell(4, 0), "C1", "100n");
    place_rail_pos(&mut doc, &dp, cell(0, 1), "PWR1", "12V", "VCC");
    place_rail_neg(&mut doc, &dn, cell(1, 1), "PWR2", "-12V", "VEE");
    place_gnd(&mut doc, symbols, cell(2, 1), "GND1", "GND");

    label_pin(&mut doc, r3, 0, "SIG_IN");
    label_pin(&mut doc, r3, 1, "IN_NODE");
    label_pin(&mut doc, r1, 0, "FB");
    label_pin(&mut doc, r1, 1, "GND");
    label_pin(&mut doc, r2, 0, "FB");
    label_pin(&mut doc, r2, 1, "AMP_OUT");
    label_pin(&mut doc, c1, 0, "VCC");
    label_pin(&mut doc, c1, 1, "GND");

    label_pin(&mut doc, u1, 0, "IN_NODE");
    label_pin(&mut doc, u1, 1, "FB");
    label_pin(&mut doc, u1, 2, "AMP_OUT");
    label_pin(&mut doc, u1, 3, "VCC");
    label_pin(&mut doc, u1, 4, "VEE");

    HandBuiltSheet {
        id: "hb05_opamp_noninverting",
        description: "Non-inverting op-amp stage (gain +10) with decoupling cap",
        doc,
    }
}

/// 6. Two-stage op-amp cascade (`U1` unity-gain follower -> `R1` -> `U2` inverting stage).
fn hb06_opamp_follower_cascade(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "10k");
    let dc = def_capacitor(symbols, "22p");
    let du = def_opamp(symbols);
    let dp = def_rail_pos(symbols, "15V");
    let dn = def_rail_neg(symbols, "-15V");

    let u1 = place_embedded(
        &mut doc,
        &du,
        cell(0, 0),
        Orient::IDENTITY,
        "U1",
        "OPA2134",
        Params::new(),
    );
    let u2 = place_embedded(
        &mut doc,
        &du,
        cell(3, 0),
        Orient::IDENTITY,
        "U2",
        "OPA2134",
        Params::new(),
    );
    let r1 = place_r(&mut doc, &dr, cell(1, 0), "R1", "10k");
    let r2 = place_r(&mut doc, &dr, cell(2, 0), "R2", "47k");
    let c1 = place_c(&mut doc, &dc, cell(4, 0), "C1", "22p");
    let r3 = place_r(&mut doc, &dr, cell(5, 0), "R3", "100k");
    place_rail_pos(&mut doc, &dp, cell(0, 1), "PWR1", "15V", "VCC");
    place_rail_neg(&mut doc, &dn, cell(1, 1), "PWR2", "-15V", "VEE");
    place_gnd(&mut doc, symbols, cell(2, 1), "GND1", "GND");

    // Stage 1: follower J1_IN -> U1.IN+, U1.OUT tied back to U1.IN- (BUF_OUT)
    label_pin(&mut doc, r3, 0, "STAGE_IN");
    label_pin(&mut doc, r3, 1, "GND");
    label_pin(&mut doc, u1, 0, "STAGE_IN");
    label_pin(&mut doc, u1, 1, "BUF_OUT");
    label_pin(&mut doc, u1, 2, "BUF_OUT");
    label_pin(&mut doc, u1, 3, "VCC");
    label_pin(&mut doc, u1, 4, "VEE");

    // Coupling resistor R1: BUF_OUT -> SUM2
    label_pin(&mut doc, r1, 0, "BUF_OUT");
    label_pin(&mut doc, r1, 1, "SUM2");

    // Stage 2: inverting with R2 || C1 feedback
    label_pin(&mut doc, r2, 0, "SUM2");
    label_pin(&mut doc, r2, 1, "STAGE2_OUT");
    label_pin(&mut doc, c1, 0, "SUM2");
    label_pin(&mut doc, c1, 1, "STAGE2_OUT");
    label_pin(&mut doc, u2, 0, "GND");
    label_pin(&mut doc, u2, 1, "SUM2");
    label_pin(&mut doc, u2, 2, "STAGE2_OUT");
    label_pin(&mut doc, u2, 3, "VCC");
    label_pin(&mut doc, u2, 4, "VEE");

    HandBuiltSheet {
        id: "hb06_opamp_follower_cascade",
        description: "Two-stage op-amp follower feeding an inverting stage",
        doc,
    }
}

/// 7. 4-channel parallel RC sensor front-end sharing `AVCC` and `GND`.
fn hb07_channel_array_4ch(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "10k");
    let dc = def_capacitor(symbols, "10n");
    let dp = def_rail_pos(symbols, "3.3V");

    place_rail_pos(&mut doc, &dp, cell(0, 0), "PWR1", "3.3V", "AVCC");
    place_gnd(&mut doc, symbols, cell(1, 0), "GND1", "GND");

    for ch in 1..=4 {
        let row = ch;
        let r_in = place_r(&mut doc, &dr, cell(0, row), &format!("R{ch}"), "10k");
        let c_f = place_c(&mut doc, &dc, cell(1, row), &format!("C{ch}"), "10n");
        let r_pu = place_r(&mut doc, &dr, cell(2, row), &format!("R{}", ch + 4), "100k");

        let net_in = format!("CH{ch}_IN");
        let net_f = format!("CH{ch}_FILT");
        label_pin(&mut doc, r_in, 0, &net_in);
        label_pin(&mut doc, r_in, 1, &net_f);
        label_pin(&mut doc, c_f, 0, &net_f);
        label_pin(&mut doc, c_f, 1, "GND");
        label_pin(&mut doc, r_pu, 0, "AVCC");
        label_pin(&mut doc, r_pu, 1, &net_f);
    }

    HandBuiltSheet {
        id: "hb07_channel_array_4ch",
        description: "4-channel RC sensor front-end array sharing AVCC and GND",
        doc,
    }
}

/// 8. 8-channel RC array where channel 5 has `R5 = 4.7k` instead of `10k`.
fn hb08_channel_array_8ch_mismatch(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "10k");
    let dc = def_capacitor(symbols, "100n");
    let dp = def_rail_pos(symbols, "5V");

    place_rail_pos(&mut doc, &dp, cell(0, 0), "PWR1", "5V", "VCC");
    place_gnd(&mut doc, symbols, cell(1, 0), "GND1", "GND");

    for ch in 1..=8 {
        let row = ch;
        let r_val = if ch == 5 { "4.7k" } else { "10k" };
        let r = place_r(&mut doc, &dr, cell(0, row), &format!("R{ch}"), r_val);
        let c = place_c(&mut doc, &dc, cell(1, row), &format!("C{ch}"), "100n");
        let node = format!("TAP{ch}");
        label_pin(&mut doc, r, 0, "VCC");
        label_pin(&mut doc, r, 1, &node);
        label_pin(&mut doc, c, 0, &node);
        label_pin(&mut doc, c, 1, "GND");
    }

    HandBuiltSheet {
        id: "hb08_channel_array_8ch_mismatch",
        description: "8-channel RC array with mismatched R5 = 4.7k on channel 5",
        doc,
    }
}

/// 9. Multi-rail power distribution tree (`VBUS` 12V -> `L1` -> `V5V` -> `R1` -> `V3V3`, `GND`).
fn hb09_dual_rail_regulator_tree(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dv = def_vsource(symbols, "12V");
    let dl = def_inductor(symbols, "22u");
    let dr = def_resistor(symbols, "10");
    let dc = def_capacitor(symbols, "10u");
    let dp = def_rail_pos(symbols, "5V");

    let v1 = place_v(&mut doc, &dv, cell(0, 0), "V1", "12V");
    let l1 = place_l(&mut doc, &dl, cell(1, 0), "L1", "22u");
    let c1 = place_c(&mut doc, &dc, cell(2, 0), "C1", "10u");
    let r1 = place_r(&mut doc, &dr, cell(3, 0), "R1", "10");
    let c2 = place_c(&mut doc, &dc, cell(4, 0), "C2", "4.7u");
    let r_load = place_r(&mut doc, &dr, cell(5, 0), "R2", "1k");
    place_rail_pos(&mut doc, &dp, cell(0, 1), "PWR_5V", "5V", "V5V");
    place_rail_pos(&mut doc, &dp, cell(1, 1), "PWR_3V3", "3.3V", "V3V3");
    place_gnd(&mut doc, symbols, cell(2, 1), "GND1", "GND");

    label_pin(&mut doc, v1, 0, "VBUS");
    label_pin(&mut doc, v1, 1, "GND");
    label_pin(&mut doc, l1, 0, "VBUS");
    label_pin(&mut doc, l1, 1, "V5V");
    label_pin(&mut doc, c1, 0, "V5V");
    label_pin(&mut doc, c1, 1, "GND");
    label_pin(&mut doc, r1, 0, "V5V");
    label_pin(&mut doc, r1, 1, "V3V3");
    label_pin(&mut doc, c2, 0, "V3V3");
    label_pin(&mut doc, c2, 1, "GND");
    label_pin(&mut doc, r_load, 0, "V3V3");
    label_pin(&mut doc, r_load, 1, "GND");

    HandBuiltSheet {
        id: "hb09_dual_rail_regulator_tree",
        description: "Multi-rail power tree (VBUS 12V -> V5V -> V3V3, GND)",
        doc,
    }
}

/// 10. Hub-scale decoupling array: `VCC` (36 pins) and `GND` (36 pins) exceeding `CK7` (32 pins).
fn hb10_decoupling_hub_36pins(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dc = def_capacitor(symbols, "100n");
    let dr = def_resistor(symbols, "1k");
    let dp = def_rail_pos(symbols, "3.3V");

    place_rail_pos(&mut doc, &dp, cell(0, 0), "PWR1", "3.3V", "VCC");
    place_gnd(&mut doc, symbols, cell(1, 0), "GND1", "GND");

    for i in 1..=20 {
        let c = place_c(
            &mut doc,
            &dc,
            cell(i % 10, 1 + i / 10),
            &format!("C{i}"),
            "100n",
        );
        label_pin(&mut doc, c, 0, "VCC");
        label_pin(&mut doc, c, 1, "GND");
    }
    for i in 1..=15 {
        let r = place_r(
            &mut doc,
            &dr,
            cell(i % 10, 4 + i / 10),
            &format!("R{i}"),
            "1k",
        );
        label_pin(&mut doc, r, 0, "VCC");
        label_pin(&mut doc, r, 1, "GND");
    }

    HandBuiltSheet {
        id: "hb10_decoupling_hub_36pins",
        description: "36-pin VCC and GND hub decoupling and load array (CK7 hub > 32 pins)",
        doc,
    }
}

/// Hand-built 11: absence audit with unconnected op-amp `IN-`, floating `R1.2`, floating `D1.2`,
/// plus a `NoConnect` pin on `U2.NC` (which must NOT raise `pin.unconnected`).
fn hb11_unconnected_pins_audit(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "10k");
    let du = def_opamp(symbols);
    let dnc = def_pot_with_nc(symbols);
    let dp = def_rail_pos(symbols, "5V");

    let u1 = place_embedded(
        &mut doc,
        &du,
        cell(0, 0),
        Orient::IDENTITY,
        "U1",
        "LM358",
        Params::new(),
    );
    let u2 = place_embedded(
        &mut doc,
        &dnc,
        cell(1, 0),
        Orient::IDENTITY,
        "U2",
        "BUF1",
        Params::new(),
    );
    let r1 = place_r(&mut doc, &dr, cell(2, 0), "R1", "10k");
    let r2 = place_r(&mut doc, &dr, cell(3, 0), "R2", "4.7k");
    let d1 = place_legacy(
        &mut doc,
        symbols,
        "Diode-COM-Standard",
        cell(4, 0),
        Orient::IDENTITY,
        "D1",
        "1N4148",
    );
    place_rail_pos(&mut doc, &dp, cell(0, 1), "PWR1", "5V", "VCC");
    place_gnd(&mut doc, symbols, cell(1, 1), "GND1", "GND");

    // U1: IN- (pin index 1) deliberately left unconnected!
    label_pin(&mut doc, u1, 0, "SIG_A");
    label_pin(&mut doc, u1, 2, "SIG_OUT");
    label_pin(&mut doc, u1, 3, "VCC");
    label_pin(&mut doc, u1, 4, "GND");

    // U2: IN on SIG_OUT, OUT on SIG_A, NC (pin index 2) left unconnected (role=NoConnect -> exempt).
    label_pin(&mut doc, u2, 0, "SIG_OUT");
    label_pin(&mut doc, u2, 1, "SIG_A");

    // R1: pin 1 on VCC, pin 2 deliberately unconnected!
    label_pin(&mut doc, r1, 0, "VCC");

    // R2: properly connected between SIG_OUT and GND.
    label_pin(&mut doc, r2, 0, "SIG_OUT");
    label_pin(&mut doc, r2, 1, "GND");

    // D1: anode on VCC, cathode (pin index 1) deliberately unconnected!
    label_pin(&mut doc, d1, 0, "VCC");

    HandBuiltSheet {
        id: "hb11_unconnected_pins_audit",
        description: "Absence audit with unconnected pins and an exempt NoConnect pin",
        doc,
    }
}

/// 12. Missing declared ground with heuristic `GND` label (`ground.missing` + `ground.name_only`).
fn hb12_missing_ground_name_only(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "10k");
    let dv = def_vsource(symbols, "5V");

    let v1 = place_v(&mut doc, &dv, cell(0, 0), "V1", "5V");
    let r1 = place_r(&mut doc, &dr, cell(1, 0), "R1", "10k");
    let r2 = place_r(&mut doc, &dr, cell(2, 0), "R2", "10k");

    // No Ground-class symbol and no "0" label — only a "GND" label!
    label_pin(&mut doc, v1, 0, "VIN");
    label_pin(&mut doc, v1, 1, "GND");
    label_pin(&mut doc, r1, 0, "VIN");
    label_pin(&mut doc, r1, 1, "MID");
    label_pin(&mut doc, r2, 0, "MID");
    label_pin(&mut doc, r2, 1, "GND");

    HandBuiltSheet {
        id: "hb12_missing_ground_name_only",
        description: "Divider labelled GND with no Ground symbol (ground.missing + ground.name_only)",
        doc,
    }
}

/// 13. Zero-label declared ground reference (`"0"`) plus declared `AGND` ground-role net.
fn hb13_zero_label_reference(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "1k");
    let ds = def_ground_pin_ic(symbols);
    let dp = def_rail_pos(symbols, "5V");

    let u1 = place_embedded(
        &mut doc,
        &ds,
        cell(0, 0),
        Orient::IDENTITY,
        "U1",
        "SENS1",
        Params::new(),
    );
    let r1 = place_r(&mut doc, &dr, cell(1, 0), "R1", "1k");
    let r2 = place_r(&mut doc, &dr, cell(2, 0), "R2", "100");
    place_rail_pos(&mut doc, &dp, cell(0, 1), "PWR1", "5V", "VCC");

    label_pin(&mut doc, u1, 0, "SIG");
    label_pin(&mut doc, u1, 1, "AGND");
    label_pin(&mut doc, r1, 0, "VCC");
    label_pin(&mut doc, r1, 1, "SIG");
    label_pin(&mut doc, r2, 0, "AGND");
    label_pin(&mut doc, r2, 1, "0");

    HandBuiltSheet {
        id: "hb13_zero_label_reference",
        description: "Zero-label declared ground reference alongside AGND ground-role net",
        doc,
    }
}

/// 14. Duplicate designators (`R3` 1k and `R3` 2k) and blank designator (`"  "`).
fn hb14_duplicate_and_blank_designators(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "1k");

    let r3a = place_r(&mut doc, &dr, cell(0, 0), "R3", "1k");
    let r3b = place_r(&mut doc, &dr, cell(1, 0), "R3", "2k");
    let r_blank = place_r(&mut doc, &dr, cell(2, 0), "  ", "4.7k");
    let r4 = place_r(&mut doc, &dr, cell(3, 0), "R4", "10k");
    // Ground parts with blank designators are allowed and never trigger designator.blank.
    place_gnd(&mut doc, symbols, cell(0, 1), "", "GND");
    place_gnd(&mut doc, symbols, cell(1, 1), " ", "GND");

    label_pin(&mut doc, r3a, 0, "A");
    label_pin(&mut doc, r3a, 1, "GND");
    label_pin(&mut doc, r3b, 0, "A");
    label_pin(&mut doc, r3b, 1, "B");
    label_pin(&mut doc, r_blank, 0, "B");
    label_pin(&mut doc, r_blank, 1, "GND");
    label_pin(&mut doc, r4, 0, "A");
    label_pin(&mut doc, r4, 1, "B");

    HandBuiltSheet {
        id: "hb14_duplicate_and_blank_designators",
        description: "Duplicate R3 designators and blank resistor designator audit",
        doc,
    }
}

/// Hand-built 15: multiple labels (`VCC` + `V3V3`), case-conflicting labels (`clk` + `CLK`),
/// dangling label `SPARE`, and a bare wire island (`net.no_pins`).
fn hb15_multiple_and_case_labels(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "1k");
    let dp = def_rail_pos(symbols, "3.3V");

    let r1 = place_r(&mut doc, &dr, cell(0, 0), "R1", "1k");
    let r2 = place_r(&mut doc, &dr, cell(1, 0), "R2", "2.2k");
    place_rail_pos(&mut doc, &dp, cell(0, 1), "PWR1", "3.3V", "V3V3");
    place_gnd(&mut doc, symbols, cell(1, 1), "GND1", "GND");

    // R1.1 carries both V3V3 and VCC -> names.multiple (key/display name V3V3, alias VCC).
    label_pin(&mut doc, r1, 0, "V3V3");
    label_pin(&mut doc, r1, 0, "VCC");
    // R1.2 & R2.1 carry clk and CLK -> names.case.
    wire_pins_manhattan(&mut doc, r1, 1, r2, 0);
    label_pin(&mut doc, r1, 1, "CLK");
    label_pin(&mut doc, r2, 0, "clk");
    label_pin(&mut doc, r2, 1, "GND");

    // Dangling label (not on any wire or pin).
    add_label_at(&mut doc, cell(4, 0), "SPARE");
    // Bare wire island with no pins or labels (net.no_pins).
    add_wire(&mut doc, cell(4, 1), cell(4, 1) + Pt { x: STEP, y: 0 });

    HandBuiltSheet {
        id: "hb15_multiple_and_case_labels",
        description: "Multiple net names, case-conflicting labels, dangling label and wire island",
        doc,
    }
}

/// 16. Tier 1 electrical role findings: `output.conflict`, `input.undriven`, `pin.no_connect_wired`.
fn hb16_tier1_role_conflicts(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let du = def_opamp(symbols);
    let dnc = def_pot_with_nc(symbols);
    let dp = def_rail_pos(symbols, "5V");

    let u1 = place_embedded(
        &mut doc,
        &du,
        cell(0, 0),
        Orient::IDENTITY,
        "U1",
        "DRV1",
        Params::new(),
    );
    let u2 = place_embedded(
        &mut doc,
        &du,
        cell(1, 0),
        Orient::IDENTITY,
        "U2",
        "DRV2",
        Params::new(),
    );
    let u3 = place_embedded(
        &mut doc,
        &dnc,
        cell(2, 0),
        Orient::IDENTITY,
        "U3",
        "IC3",
        Params::new(),
    );
    place_rail_pos(&mut doc, &dp, cell(0, 1), "PWR1", "5V", "VCC");
    place_gnd(&mut doc, symbols, cell(1, 1), "GND1", "GND");

    // Two outputs shorted on BUS -> output.conflict
    label_pin(&mut doc, u1, 2, "BUS");
    label_pin(&mut doc, u2, 2, "BUS");
    // Two inputs sharing FLOAT_IN with no driver -> input.undriven
    label_pin(&mut doc, u1, 0, "FLOAT_IN");
    label_pin(&mut doc, u2, 0, "FLOAT_IN");
    // Other inputs tied to driven BUS
    label_pin(&mut doc, u1, 1, "BUS");
    label_pin(&mut doc, u2, 1, "BUS");
    // Supplies
    label_pin(&mut doc, u1, 3, "VCC");
    label_pin(&mut doc, u1, 4, "GND");
    label_pin(&mut doc, u2, 3, "VCC");
    label_pin(&mut doc, u2, 4, "GND");
    // U3: IN on BUS, OUT on U3_OUT, NC wired to GND -> pin.no_connect_wired
    label_pin(&mut doc, u3, 0, "BUS");
    label_pin(&mut doc, u3, 1, "U3_OUT");
    label_pin(&mut doc, u3, 2, "GND");

    HandBuiltSheet {
        id: "hb16_tier1_role_conflicts",
        description: "Tier 1 role findings: output.conflict, input.undriven, pin.no_connect_wired",
        doc,
    }
}

/// Hand-built 17: NPN BJT common-emitter amplifier (`Q1`, bias `R1`/`R2`, `R3` collector, `R4`
/// emitter, `C1`/`C2` coupling caps).
fn hb17_bjt_common_emitter(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "10k");
    let dc = def_capacitor(symbols, "1u");
    let dq = def_bjt_npn(symbols);
    let dp = def_rail_pos(symbols, "12V");

    let q1 = place_embedded(
        &mut doc,
        &dq,
        cell(2, 0),
        Orient::IDENTITY,
        "Q1",
        "2N3904",
        Params::new(),
    );
    let r1 = place_r(&mut doc, &dr, cell(0, 0), "R1", "47k");
    let r2 = place_r(&mut doc, &dr, cell(1, 0), "R2", "10k");
    let r3 = place_r(&mut doc, &dr, cell(3, 0), "R3", "2.2k");
    let r4 = place_r(&mut doc, &dr, cell(4, 0), "R4", "470");
    let c1 = place_c(&mut doc, &dc, cell(0, 1), "C1", "1u");
    let c2 = place_c(&mut doc, &dc, cell(1, 1), "C2", "1u");
    place_rail_pos(&mut doc, &dp, cell(2, 1), "PWR1", "12V", "VCC");
    place_gnd(&mut doc, symbols, cell(3, 1), "GND1", "GND");

    label_pin(&mut doc, c1, 0, "AUD_IN");
    label_pin(&mut doc, c1, 1, "BASE");
    label_pin(&mut doc, r1, 0, "VCC");
    label_pin(&mut doc, r1, 1, "BASE");
    label_pin(&mut doc, r2, 0, "BASE");
    label_pin(&mut doc, r2, 1, "GND");
    label_pin(&mut doc, q1, 0, "COLL");
    label_pin(&mut doc, q1, 1, "BASE");
    label_pin(&mut doc, q1, 2, "EMIT");
    label_pin(&mut doc, r3, 0, "VCC");
    label_pin(&mut doc, r3, 1, "COLL");
    label_pin(&mut doc, r4, 0, "EMIT");
    label_pin(&mut doc, r4, 1, "GND");
    label_pin(&mut doc, c2, 0, "COLL");
    label_pin(&mut doc, c2, 1, "AUD_OUT");

    HandBuiltSheet {
        id: "hb17_bjt_common_emitter",
        description: "NPN BJT common-emitter amplifier with voltage-divider bias",
        doc,
    }
}

/// Hand-built 18: MOSFET half-bridge power stage (`Q1` high-side, `Q2` low-side, gate resistors
/// `R1`/`R2`, clamp diodes `D1`/`D2`, bootstrap `C1`).
fn hb18_mosfet_hbridge_half(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "10");
    let dc = def_capacitor(symbols, "100n");
    let dq = def_mosfet_n(symbols);
    let dp = def_rail_pos(symbols, "24V");

    let q1 = place_embedded(
        &mut doc,
        &dq,
        cell(1, 0),
        Orient::IDENTITY,
        "Q1",
        "IRFZ44N",
        Params::new(),
    );
    let q2 = place_embedded(
        &mut doc,
        &dq,
        cell(2, 0),
        Orient::IDENTITY,
        "Q2",
        "IRFZ44N",
        Params::new(),
    );
    let r1 = place_r(&mut doc, &dr, cell(0, 0), "R1", "10");
    let r2 = place_r(&mut doc, &dr, cell(3, 0), "R2", "10");
    let c1 = place_c(&mut doc, &dc, cell(4, 0), "C1", "100n");
    let d1 = place_legacy(
        &mut doc,
        symbols,
        "Diode-COM-Standard",
        cell(0, 1),
        Orient::IDENTITY,
        "D1",
        "1N5819",
    );
    let d2 = place_legacy(
        &mut doc,
        symbols,
        "Diode-COM-Standard",
        cell(1, 1),
        Orient::IDENTITY,
        "D2",
        "1N5819",
    );
    place_rail_pos(&mut doc, &dp, cell(2, 1), "PWR1", "24V", "VBUS");
    place_gnd(&mut doc, symbols, cell(3, 1), "GND1", "GND");

    label_pin(&mut doc, q1, 0, "VBUS");
    label_pin(&mut doc, q1, 1, "GATE_HI");
    label_pin(&mut doc, q1, 2, "SW");
    label_pin(&mut doc, q2, 0, "SW");
    label_pin(&mut doc, q2, 1, "GATE_LO");
    label_pin(&mut doc, q2, 2, "GND");
    label_pin(&mut doc, r1, 0, "PWM_HI");
    label_pin(&mut doc, r1, 1, "GATE_HI");
    label_pin(&mut doc, r2, 0, "PWM_LO");
    label_pin(&mut doc, r2, 1, "GATE_LO");
    label_pin(&mut doc, c1, 0, "BOOT");
    label_pin(&mut doc, c1, 1, "SW");
    label_pin(&mut doc, d1, 0, "SW");
    label_pin(&mut doc, d1, 1, "VBUS");
    label_pin(&mut doc, d2, 0, "GND");
    label_pin(&mut doc, d2, 1, "SW");

    HandBuiltSheet {
        id: "hb18_mosfet_hbridge_half",
        description: "MOSFET half-bridge power stage with bootstrap cap and diodes",
        doc,
    }
}

/// 19. Optocoupler-isolated digital interface (`U1` across isolated primary/secondary domains).
fn hb19_opto_isolated_stage(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let dr = def_resistor(symbols, "330");
    let du = def_optocoupler(symbols);
    let dp = def_rail_pos(symbols, "3.3V");

    let u1 = place_embedded(
        &mut doc,
        &du,
        cell(1, 0),
        Orient::IDENTITY,
        "U1",
        "PC817",
        Params::new(),
    );
    let r1 = place_r(&mut doc, &dr, cell(0, 0), "R1", "330");
    let r2 = place_r(&mut doc, &dr, cell(2, 0), "R2", "4.7k");
    place_rail_pos(&mut doc, &dp, cell(0, 1), "PWR_MCU", "3.3V", "V3V3");
    place_gnd(&mut doc, symbols, cell(1, 1), "GND1", "GND");

    // Primary side (galvanically isolated from secondary)
    label_pin(&mut doc, r1, 0, "VIN_ISO");
    label_pin(&mut doc, r1, 1, "LED_A");
    label_pin(&mut doc, u1, 0, "LED_A");
    label_pin(&mut doc, u1, 1, "GND_ISO");
    // Secondary side (MCU domain)
    label_pin(&mut doc, u1, 2, "GND");
    label_pin(&mut doc, u1, 3, "OUT_MCU");
    label_pin(&mut doc, r2, 0, "V3V3");
    label_pin(&mut doc, r2, 1, "OUT_MCU");

    HandBuiltSheet {
        id: "hb19_opto_isolated_stage",
        description: "Optocoupler-isolated interface with separate primary and MCU domains",
        doc,
    }
}

/// 20. `CK9` quoted/escaped values & labels alongside unlabelled anchor nets (`N(J1.2)`).
fn hb20_special_names_and_unlabelled(symbols: &SymbolLibrary) -> HandBuiltSheet {
    let mut doc = Doc::new();
    let du = def_opamp(symbols);
    let dp = def_rail_pos(symbols, "5V");

    // Legacy parts with spaces/punctuation in values so CK9 quoting is exercised.
    let j1 = place_legacy(
        &mut doc,
        symbols,
        "Resistor-IEEE-Standard",
        cell(0, 0),
        Orient::IDENTITY,
        "J1",
        "2-pin hdr",
    );
    let r1 = place_legacy(
        &mut doc,
        symbols,
        "Resistor-IEEE-Standard",
        cell(1, 0),
        Orient::IDENTITY,
        "R1",
        "4.7 k",
    );
    let r2 = place_legacy(
        &mut doc,
        symbols,
        "Resistor-IEEE-Standard",
        cell(2, 0),
        Orient::IDENTITY,
        "R2",
        "10k 1%",
    );
    let u1 = place_embedded(
        &mut doc,
        &du,
        cell(2, 2),
        Orient::IDENTITY,
        "U1",
        "LM358",
        Params::new(),
    );
    place_rail_pos(&mut doc, &dp, cell(0, 2), "PWR1", "5V", "VCC");
    place_gnd(&mut doc, symbols, cell(1, 2), "GND1", "GND");

    // Unlabelled wire net joining J1.2, R1.1, and U1.IN+ (pin index 0 -> symbol pin 3):
    // - J1.2 -> R1.1 runs cleanly along y = 0 between J1 and R1.
    // - U1.IN+ -> R1.1 runs horizontally at y = U1.IN+.y, then straight up at x = R1.1.x.
    wire_pins_manhattan(&mut doc, j1, 1, r1, 0);
    wire_pins_manhattan(&mut doc, u1, 0, r1, 0);
    // Labelled net with punctuation & space (forces CK9 quoting)
    label_pin(&mut doc, j1, 0, "In -> bus");
    label_pin(&mut doc, r1, 1, "Bus.A");
    label_pin(&mut doc, r2, 0, "Bus.A");
    label_pin(&mut doc, r2, 1, "GND");
    label_pin(&mut doc, u1, 1, "Bus.A");
    label_pin(&mut doc, u1, 2, "OUT_A");
    label_pin(&mut doc, u1, 3, "VCC");
    label_pin(&mut doc, u1, 4, "GND");

    HandBuiltSheet {
        id: "hb20_special_names_and_unlabelled",
        description: "CK9 quoted values/labels plus unlabelled multi-pin anchor net",
        doc,
    }
}
