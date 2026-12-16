//! Structure recognition (`C4.1`): `CTC-rec-01`; positive, negative and symmetric fixtures for
//! every pattern (`CD12`); evidence tiers (`CK6`, `CINV8`); the step cap and hub exclusion
//! (`CK11`); local rematch equal to a full pass (`CINV2`); insertion-order independence
//! (`CINV3`); and the warm zero-allocation proof for the rematch (`CB9`, `CINV6`).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use omnia_circuit::{
    Circuit, DerivedName, EvidenceTier, PATTERN_RADIUS_HOPS, RECOGNITION_STEPS_PER_ANCHOR,
    Recognition, RematchOutcome, StructureKind,
};
use omnia_doc::{
    Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, FiniteF64,
    ItemId, Label, LabelId, Orient, ParamKind, ParamValue, Params, Part, PartId, PinRole, PlaceDef,
    PrimitiveKind, Pt, parse_value,
};
use omnia_symbols::SymbolLibrary;
use proptest::prelude::*;

// ---- counting allocator (CB9, same shape as `alloc_circuit.rs`) ---------------------------

struct CountingAlloc;

thread_local! {
    static COUNT_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static ALLOC_CALLS: Cell<usize> = const { Cell::new(0) };
}
static TEST_SERIALIZE: Mutex<()> = Mutex::new(());

#[inline]
fn record_alloc() {
    if COUNT_ACTIVE.try_with(Cell::get).unwrap_or(false) {
        let _ = ALLOC_CALLS.try_with(|c| c.set(c.get().wrapping_add(1)));
    }
}

// SAFETY: every method forwards to `System` unchanged and touches only const-initialized
// thread-local integers that never allocate.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_alloc();
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record_alloc();
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_alloc();
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn lock_allocator() -> MutexGuard<'static, ()> {
    TEST_SERIALIZE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs `f` and returns its result with the number of `alloc` and `realloc` calls it made.
fn measure<R>(_guard: &MutexGuard<'static, ()>, f: impl FnOnce() -> R) -> (R, usize) {
    ALLOC_CALLS.with(|c| c.set(0));
    COUNT_ACTIVE.with(|c| c.set(true));
    let r = f();
    COUNT_ACTIVE.with(|c| c.set(false));
    (r, ALLOC_CALLS.with(Cell::get))
}

// ---- fixtures -----------------------------------------------------------------------------

const STEP: i32 = 2_540_000;

const fn pt(gx: i32, gy: i32) -> Pt {
    Pt {
        x: gx * STEP,
        y: gy * STEP,
    }
}

fn real(raw: &str, unit: Option<&str>) -> ParamValue {
    ParamValue::Real {
        raw: Arc::from(raw),
        value: parse_value(raw, unit).expect("valid real value"),
    }
}

/// A modelled two-terminal primitive with two `passive` pins and a real primary parameter.
fn passive_def(
    symbols: &SymbolLibrary,
    symbol: &str,
    kind: PrimitiveKind,
    param: &str,
    unit: &str,
    default: &str,
    with_primary: bool,
) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name(symbol).unwrap();
    let sym = symbols.get(sym_id);
    Arc::new(EmbeddedPartDef {
        source_id: Arc::from(format!("test:{param}:{with_primary}")),
        content_hash: Some([0x41; 32]),
        name: Arc::from(param),
        category: Arc::from("Passives"),
        description: Arc::from("C4.1 test passive"),
        designator_prefix: Arc::from("X"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: vec![
            EmbeddedPin {
                number: Arc::from(sym.pins[0].number),
                name: Arc::from("a"),
                role: PinRole::Passive,
            },
            EmbeddedPin {
                number: Arc::from(sym.pins[1].number),
                name: Arc::from("b"),
                role: PinRole::Passive,
            },
        ],
        params: vec![EmbeddedParamSpec {
            name: Arc::from(param),
            label: Arc::from(param),
            kind: ParamKind::Real {
                unit: Some(Arc::from(unit)),
                min: Some(FiniteF64::new(1e-15).unwrap()),
                max: Some(FiniteF64::new(1e12).unwrap()),
            },
            default: real(default, Some(unit)),
            optional: false,
        }],
        primary_param: with_primary.then(|| Arc::from(param)),
        sim: EmbeddedSimBinding::Primitive {
            kind,
            terminals: vec![0, 1],
        },
    })
}

/// An op-amp: `in+`, `in-` inputs, `out` output, `v+`/`v-` power, on the built-in symbol.
fn opamp_def(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    opamp_def_with(
        symbols,
        "test:opamp",
        [
            ("in+", PinRole::Input),
            ("in-", PinRole::Input),
            ("out", PinRole::Output),
            ("v+", PinRole::Power),
            ("v-", PinRole::Power),
        ],
    )
}

/// The same symbol with other pin roles: `in-` becomes a `power` pin and `v-` a `ground` pin,
/// so a definition swap changes net kinds and hub status without changing net membership.
fn opamp_variant_def(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    opamp_def_with(
        symbols,
        "test:opamp-variant",
        [
            ("in+", PinRole::Input),
            ("in-", PinRole::Power),
            ("out", PinRole::Output),
            ("v+", PinRole::Power),
            ("v-", PinRole::Ground),
        ],
    )
}

fn opamp_def_with(
    symbols: &SymbolLibrary,
    source_id: &str,
    names: [(&str, PinRole); 5],
) -> Arc<EmbeddedPartDef> {
    let sym_id = symbols.by_name("IC-COM-OpAmp").unwrap();
    let sym = symbols.get(sym_id);
    Arc::new(EmbeddedPartDef {
        source_id: Arc::from(source_id),
        content_hash: Some([0x42; 32]),
        name: Arc::from("opamp"),
        category: Arc::from("Op-Amps"),
        description: Arc::from("C4.1 test op-amp"),
        designator_prefix: Arc::from("U"),
        symbol: sym_id,
        local_pins: sym.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym.bounds,
        pins: sym
            .pins
            .iter()
            .zip(names)
            .map(|(p, (name, role))| EmbeddedPin {
                number: Arc::from(p.number),
                name: Arc::from(name),
                role,
            })
            .collect(),
        params: Vec::new(),
        primary_param: None,
        sim: EmbeddedSimBinding::None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum K {
    R,
    C,
    L,
    U,
}

struct Defs {
    r: Arc<EmbeddedPartDef>,
    c: Arc<EmbeddedPartDef>,
    l: Arc<EmbeddedPartDef>,
    u: Arc<EmbeddedPartDef>,
    u_variant: Arc<EmbeddedPartDef>,
    r_no_value: Arc<EmbeddedPartDef>,
}

impl Defs {
    fn new(symbols: &SymbolLibrary) -> Self {
        Self {
            r: passive_def(
                symbols,
                "Resistor-IEEE-Standard",
                PrimitiveKind::Resistor,
                "resistance",
                "ohm",
                "1k",
                true,
            ),
            c: passive_def(
                symbols,
                "Capacitor-IEEE-NonPolarized",
                PrimitiveKind::Capacitor,
                "capacitance",
                "F",
                "100n",
                true,
            ),
            l: passive_def(
                symbols,
                "Inductor-COM-Air",
                PrimitiveKind::Inductor,
                "inductance",
                "H",
                "10u",
                true,
            ),
            u: opamp_def(symbols),
            u_variant: opamp_variant_def(symbols),
            r_no_value: passive_def(
                symbols,
                "Resistor-IEEE-Standard",
                PrimitiveKind::Resistor,
                "resistance",
                "ohm",
                "1k",
                false,
            ),
        }
    }

    fn unit(k: K) -> Option<(&'static str, &'static str)> {
        match k {
            K::R => Some(("resistance", "ohm")),
            K::C => Some(("capacitance", "F")),
            K::L => Some(("inductance", "H")),
            K::U => None,
        }
    }

    fn of(&self, k: K) -> &Arc<EmbeddedPartDef> {
        match k {
            K::R => &self.r,
            K::C => &self.c,
            K::L => &self.l,
            K::U => &self.u,
        }
    }
}

/// One part to place: kind, designator, value text, and the net label for each stored pin
/// (`None` leaves a pin on its own net). Op-amp pins are `in+`, `in-`, `out`, `v+`, `v-`.
#[derive(Clone, Debug)]
struct Spec {
    kind: K,
    des: String,
    value: String,
    nets: Vec<Option<String>>,
}

fn two(kind: K, des: &str, value: &str, a: &str, b: &str) -> Spec {
    Spec {
        kind,
        des: des.into(),
        value: value.into(),
        nets: vec![Some(a.into()), Some(b.into())],
    }
}

fn opamp(des: &str, inp: &str, inn: &str, out: &str) -> Spec {
    Spec {
        kind: K::U,
        des: des.into(),
        value: String::new(),
        nets: vec![
            Some(inp.into()),
            Some(inn.into()),
            Some(out.into()),
            Some("VCC".into()),
            Some("0".into()),
        ],
    }
}

/// Places `spec` in grid slot `slot` and labels its pins; returns the part and its labels.
fn place(
    doc: &mut Doc,
    defs: &Defs,
    spec: &Spec,
    slot: usize,
    def_override: Option<&Arc<EmbeddedPartDef>>,
) -> (PartId, Vec<LabelId>) {
    let def = def_override.unwrap_or_else(|| defs.of(spec.kind)).clone();
    let at = pt((slot % 10) as i32 * 20 - 90, (slot / 10) as i32 * 20 - 90);
    let mut params = Params::new();
    if let Some((name, unit)) = Defs::unit(spec.kind)
        && def.primary_param.is_some()
    {
        let value = real(&spec.value, Some(unit));
        // PD6: overrides store only values that differ from the default.
        if def.param(name).is_some_and(|p| p.default != value) {
            params.insert(Arc::from(name), value);
        }
    }
    let change = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: def.symbol,
                at,
                orient: Orient::IDENTITY,
                designator: Arc::from(spec.des.as_str()),
                value: Arc::from(spec.value.as_str()),
            },
            local_pins: def.local_pins.clone(),
            local_bounds: def.local_bounds,
            def: PlaceDef::Embed(def),
            params,
        })
        .expect("place part");
    let [ItemId::Part(id)] = change.added[..] else {
        panic!("expected one part: {:?}", change.added);
    };
    let pins = doc.pins(id).unwrap().to_vec();
    let mut labels = Vec::new();
    for (pin, net) in pins.iter().zip(&spec.nets) {
        if let Some(net) = net {
            labels.push(add_label(doc, *pin, net));
        }
    }
    (id, labels)
}

fn add_label(doc: &mut Doc, at: Pt, text: &str) -> LabelId {
    let change = doc
        .apply(Command::AddLabel(Label {
            at,
            text: Arc::from(text),
        }))
        .expect("add label");
    let [ItemId::Label(id)] = change.added[..] else {
        panic!("expected one label");
    };
    id
}

fn build_doc(defs: &Defs, specs: &[Spec]) -> (Doc, Vec<PartId>) {
    let mut doc = Doc::new();
    let ids = specs
        .iter()
        .enumerate()
        .map(|(i, s)| place(&mut doc, defs, s, i, None).0)
        .collect();
    (doc, ids)
}

/// `S` lines with every id-bearing token replaced by its designator form (`CINV3`):
/// `part:<id>` -> `part:<designator>`, `net:pin:<id>.<pin>` -> `net:pin:<designator>.<pin>`.
fn canonical_lines(rec: &Recognition, circuit: &Circuit, doc: &Doc) -> Vec<String> {
    let mut out = String::new();
    rec.write_lines(circuit, &mut out);
    let des = |raw: &str| -> String {
        let id = PartId(raw.parse().expect("part id"));
        doc.part(id).expect("live part").designator.to_string()
    };
    out.lines()
        .map(|line| {
            line.split(' ')
                .map(|tok| {
                    if let Some(raw) = tok.strip_prefix("part:") {
                        format!("part:{}", des(raw))
                    } else if let Some(rest) = tok.strip_prefix("net:pin:") {
                        let (id, pin) = rest.split_once('.').expect("pin key");
                        format!("net:pin:{}.{pin}", des(id))
                    } else {
                        tok.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn recognise(specs: &[Spec]) -> Vec<String> {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let (doc, _) = build_doc(&defs, specs);
    let circuit = Circuit::build(&doc, &symbols);
    let rec = Recognition::build(&circuit, &doc, &symbols);
    assert_cinv8(&rec);
    canonical_lines(&rec, &circuit, &doc)
}

/// `CINV8`: every recognised structure carries an evidence tier no lower than `heuristic` and
/// at least one handle; derived values carry `derived` (or the structure's lower tier).
fn assert_cinv8(rec: &Recognition) {
    for s in rec.structures() {
        assert!(matches!(
            s.evidence(),
            EvidenceTier::Exact | EvidenceTier::Heuristic
        ));
        assert!(!s.parts().is_empty() && !s.nets().is_empty());
        if let Some(d) = s.derived() {
            let expect = if s.evidence() == EvidenceTier::Exact {
                EvidenceTier::Derived
            } else {
                s.evidence()
            };
            assert_eq!(d.evidence, expect);
            assert!(d.value.is_finite());
        }
    }
}

/// Flips every two-terminal part end for end (the symmetric fixture, `CD12` role classes).
fn flipped(specs: &[Spec]) -> Vec<Spec> {
    specs
        .iter()
        .map(|s| {
            let mut s = s.clone();
            if s.kind != K::U {
                s.nets.reverse();
            }
            s
        })
        .collect()
}

/// Positive, negative and symmetric fixtures for one pattern: the positive fixture yields
/// exactly `expected`, its flipped twin yields the same lines, and the negative yields none.
fn check_pattern(positive: &[Spec], negative: &[Spec], expected: &[&str]) {
    let expected: Vec<String> = expected.iter().map(|s| (*s).to_string()).collect();
    assert_eq!(recognise(positive), expected, "positive fixture");
    assert_eq!(recognise(&flipped(positive)), expected, "symmetric fixture");
    assert_eq!(
        recognise(negative),
        Vec::<String>::new(),
        "negative fixture"
    );
    assert_eq!(
        recognise(&flipped(negative)),
        Vec::<String>::new(),
        "flipped negative fixture"
    );
}

// ---- CTC-rec-01 and per-pattern fixtures --------------------------------------------------

/// `CTC-rec-01`: two resistors in series from a declared rail to ground, tap to an op-amp
/// input. Divider at `exact`, ratio at `derived`, citing both resistors and three nets.
#[test]
fn ctc_rec_01_divider_to_opamp_input() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let (mut doc, ids) = build_doc(
        &defs,
        &[
            two(K::R, "R1", "30k", "VCC", "TAP"),
            two(K::R, "R2", "10k", "TAP", "0"),
            opamp("U1", "TAP", "FB", "OUT"),
        ],
    );
    // A declared rail: the power-rail symbol on `VCC`.
    let rail = symbols.by_name("Power-Omnia-RailPos").unwrap();
    let change = doc
        .apply(symbols.place_command(
            rail,
            pt(60, 60),
            Orient::IDENTITY,
            Arc::from("V1"),
            Arc::from(""),
        ))
        .unwrap();
    let [ItemId::Part(rail_id)] = change.added[..] else {
        panic!()
    };
    let rail_pin = doc.pins(rail_id).unwrap()[0];
    add_label(&mut doc, rail_pin, "VCC");

    let circuit = Circuit::build(&doc, &symbols);
    let rec = Recognition::build(&circuit, &doc, &symbols);
    assert_cinv8(&rec);
    let structures = rec.structures();
    assert_eq!(
        structures.len(),
        1,
        "{:?}",
        canonical_lines(&rec, &circuit, &doc)
    );
    let s = &structures[0];
    assert_eq!(s.kind(), StructureKind::Divider);
    assert_eq!(s.evidence(), EvidenceTier::Exact);
    assert_eq!(s.parts(), &ids[..2]);
    let keys: Vec<String> = s
        .nets()
        .iter()
        .map(|&n| circuit.net_key(n).to_string())
        .collect();
    assert_eq!(keys, ["net:\"VCC\"", "net:\"TAP\"", "net:\"0\""]);
    let d = s.derived().expect("ratio");
    assert_eq!(d.name, DerivedName::Ratio);
    assert_eq!(d.evidence, EvidenceTier::Derived);
    assert!((d.value - 0.25).abs() < 1e-12);
    assert_eq!(
        canonical_lines(&rec, &circuit, &doc),
        [r#"S divider exact part:R1 part:R2 | net:"VCC" net:"TAP" net:"0" | ratio=0.25 derived"#]
    );
    assert!(rec.truncated().is_empty());
}

#[test]
fn c4_1_divider_fixtures() {
    check_pattern(
        &[
            two(K::R, "R1", "10k", "VCC", "TAP"),
            two(K::R, "R2", "10k", "TAP", "0"),
            opamp("U1", "TAP", "FB", "OUT"),
        ],
        // The bottom resistor ends on a signal net, not ground.
        &[
            two(K::R, "R1", "10k", "VCC", "TAP"),
            two(K::R, "R2", "10k", "TAP", "SIG"),
            opamp("U1", "TAP", "FB", "OUT"),
        ],
        &[r#"S divider exact part:R1 part:R2 | net:"VCC" net:"TAP" net:"0" | ratio=0.5 derived"#],
    );
    // A third resistor on the tap is not a two-resistor divider.
    assert!(
        recognise(&[
            two(K::R, "R1", "10k", "VCC", "TAP"),
            two(K::R, "R2", "10k", "TAP", "0"),
            two(K::R, "R3", "10k", "TAP", "0"),
        ])
        .is_empty()
    );
}

#[test]
fn c4_1_rc_filter_fixtures() {
    check_pattern(
        &[
            two(K::R, "R1", "1k", "IN", "NODE"),
            two(K::C, "C1", "100n", "NODE", "0"),
        ],
        // A second capacitor on the node: not a single RC section.
        &[
            two(K::R, "R1", "1k", "IN", "NODE"),
            two(K::C, "C1", "100n", "NODE", "0"),
            two(K::C, "C2", "100n", "NODE", "0"),
        ],
        &[
            "S rc_lowpass exact part:C1 part:R1 | net:\"NODE\" net:\"0\" net:\"IN\" | cutoff_hz=1591.5494309189537 derived",
        ],
    );
    check_pattern(
        &[
            two(K::C, "C1", "100n", "IN", "NODE"),
            two(K::R, "R1", "1k", "NODE", "0"),
        ],
        // Neither element reaches ground.
        &[
            two(K::C, "C1", "100n", "IN", "NODE"),
            two(K::R, "R1", "1k", "NODE", "SIG"),
        ],
        &[
            "S rc_highpass exact part:C1 part:R1 | net:\"NODE\" net:\"IN\" net:\"0\" | cutoff_hz=1591.5494309189537 derived",
        ],
    );
}

#[test]
fn c4_1_lc_filter_fixtures() {
    check_pattern(
        &[
            two(K::L, "L1", "10u", "IN", "NODE"),
            two(K::C, "C1", "100n", "NODE", "0"),
        ],
        &[
            two(K::L, "L1", "10u", "IN", "NODE"),
            two(K::C, "C1", "100n", "NODE", "SIG"),
        ],
        &[
            "S lc_lowpass exact part:L1 part:C1 | net:\"NODE\" net:\"IN\" net:\"0\" | resonance_hz=159154.94309189534 derived",
        ],
    );
    check_pattern(
        &[
            two(K::C, "C1", "100n", "IN", "NODE"),
            two(K::L, "L1", "10u", "NODE", "0"),
        ],
        // An extra resistor on the node.
        &[
            two(K::C, "C1", "100n", "IN", "NODE"),
            two(K::L, "L1", "10u", "NODE", "0"),
            two(K::R, "R9", "1k", "NODE", "SIG"),
        ],
        &[
            "S lc_highpass exact part:L1 part:C1 | net:\"NODE\" net:\"0\" net:\"IN\" | resonance_hz=159154.94309189534 derived",
        ],
    );
}

#[test]
fn c4_1_pull_up_and_pull_down_fixtures() {
    check_pattern(
        &[
            two(K::R, "R1", "10k", "VCC", "EN"),
            opamp("U1", "EN", "FB", "OUT"),
        ],
        // A capacitor on the pulled net: not only active pins.
        &[
            two(K::R, "R1", "10k", "VCC", "EN"),
            two(K::C, "C1", "1n", "EN", "SIG"),
            opamp("U1", "EN", "FB", "OUT"),
        ],
        &[r#"S pull_up exact part:R1 | net:"VCC" net:"EN""#],
    );
    check_pattern(
        &[
            two(K::R, "R1", "10k", "0", "EN"),
            opamp("U1", "EN", "FB", "OUT"),
        ],
        // Nothing active on the pulled net.
        &[
            two(K::R, "R1", "10k", "0", "EN"),
            opamp("U1", "IN", "FB", "OUT"),
        ],
        &[r#"S pull_down exact part:R1 | net:"0" net:"EN""#],
    );
}

#[test]
fn c4_1_decoupling_fixtures() {
    check_pattern(
        &[
            two(K::C, "C1", "100n", "VCC", "0"),
            opamp("U1", "IN", "FB", "OUT"),
        ],
        &[
            two(K::C, "C1", "100n", "VCC", "SIG"),
            opamp("U1", "IN", "FB", "OUT"),
        ],
        &[r#"S decoupling exact part:C1 | net:"VCC" net:"0""#],
    );
}

#[test]
fn c4_1_opamp_inverting_fixtures() {
    check_pattern(
        &[
            opamp("U1", "0", "N", "OUT"),
            two(K::R, "R1", "100k", "OUT", "N"),
            two(K::R, "R2", "10k", "IN", "N"),
        ],
        // `in+` on a signal net instead of ground.
        &[
            opamp("U1", "REF", "N", "OUT"),
            two(K::R, "R1", "100k", "OUT", "N"),
            two(K::R, "R2", "10k", "IN", "N"),
        ],
        &[
            r#"S opamp_inverting exact part:U1 part:R1 part:R2 | net:"OUT" net:"N" net:"0" net:"IN" | gain=-10 derived"#,
        ],
    );
}

#[test]
fn c4_1_opamp_non_inverting_fixtures() {
    check_pattern(
        &[
            opamp("U1", "IN", "N", "OUT"),
            two(K::R, "R1", "90k", "OUT", "N"),
            two(K::R, "R2", "10k", "N", "0"),
        ],
        // The gain resistor ends on a signal net.
        &[
            opamp("U1", "IN", "N", "OUT"),
            two(K::R, "R1", "90k", "OUT", "N"),
            two(K::R, "R2", "10k", "N", "SIG"),
        ],
        &[
            r#"S opamp_non_inverting exact part:U1 part:R1 part:R2 | net:"OUT" net:"N" net:"IN" net:"0" | gain=10 derived"#,
        ],
    );
}

#[test]
fn c4_1_opamp_follower_fixtures() {
    check_pattern(
        &[opamp("U1", "IN", "OUT", "OUT")],
        &[opamp("U1", "IN", "FB", "OUT")],
        &[r#"S opamp_follower exact part:U1 | net:"OUT" net:"IN""#],
    );
}

// ---- evidence, values, roles --------------------------------------------------------------

/// `CK4`, `CK6`: a ground known only by name makes the structure `heuristic`, and its
/// derived value no higher.
#[test]
fn c4_1_name_only_ground_is_heuristic() {
    assert_eq!(
        recognise(&[
            two(K::R, "R1", "10k", "VCC", "TAP"),
            two(K::R, "R2", "10k", "TAP", "GND"),
            opamp("U1", "TAP", "FB", "OUT"),
        ])
        .into_iter()
        .filter(|l| l.starts_with("S divider"))
        .collect::<Vec<_>>(),
        [
            r#"S divider heuristic part:R1 part:R2 | net:"VCC" net:"TAP" net:"GND" | ratio=0.5 heuristic"#
        ]
    );
}

/// `CK6`: without values the structure stays `exact` and has no derived value.
#[test]
fn c4_1_no_values_no_derived() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let mut doc = Doc::new();
    let specs = [
        two(K::R, "R1", "10k", "VCC", "TAP"),
        two(K::R, "R2", "10k", "TAP", "0"),
        opamp("U1", "TAP", "FB", "OUT"),
    ];
    place(&mut doc, &defs, &specs[0], 0, Some(&defs.r_no_value));
    place(&mut doc, &defs, &specs[1], 1, Some(&defs.r_no_value));
    place(&mut doc, &defs, &specs[2], 2, None);
    let circuit = Circuit::build(&doc, &symbols);
    let rec = Recognition::build(&circuit, &doc, &symbols);
    assert_eq!(
        canonical_lines(&rec, &circuit, &doc),
        [r#"S divider exact part:R1 part:R2 | net:"VCC" net:"TAP" net:"0""#]
    );
}

/// `CK6` `exact` needs role-correct pins: unmodelled resistors (pins `unspecified`) never match.
#[test]
fn c4_1_unmodelled_parts_never_match() {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
    for (i, (a, b)) in [("VCC", "TAP"), ("TAP", "0")].into_iter().enumerate() {
        let change = doc
            .apply(symbols.place_command(
                sym,
                pt(i as i32 * 20, 0),
                Orient::IDENTITY,
                Arc::from(format!("R{i}")),
                Arc::from("10k"),
            ))
            .unwrap();
        let [ItemId::Part(id)] = change.added[..] else {
            panic!()
        };
        let pins = doc.pins(id).unwrap().to_vec();
        add_label(&mut doc, pins[0], a);
        add_label(&mut doc, pins[1], b);
    }
    let circuit = Circuit::build(&doc, &symbols);
    let rec = Recognition::build(&circuit, &doc, &symbols);
    assert!(rec.structures().is_empty());
}

// ---- CK11: step cap and hub exclusion -----------------------------------------------------

#[test]
fn ck11_constants() {
    assert_eq!(RECOGNITION_STEPS_PER_ANCHOR, 10_000);
    assert_eq!(PATTERN_RADIUS_HOPS, 3);
}

/// `CK11`: a capped search says `truncated`, keeps what it found, and is deterministic; the
/// same cap survives incremental updates.
#[test]
fn ck11_step_cap_reports_truncated() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let specs = [
        two(K::R, "R1", "10k", "VCC", "TAP"),
        two(K::R, "R2", "10k", "TAP", "0"),
        opamp("U1", "TAP", "FB", "OUT"),
    ];
    let (mut doc, ids) = build_doc(&defs, &specs);
    let circuit = Circuit::build(&doc, &symbols);
    let full = Recognition::build(&circuit, &doc, &symbols);
    assert!(full.truncated().is_empty());
    assert_eq!(full.structures().len(), 1);

    let capped = Recognition::with_step_limit(&circuit, &doc, &symbols, 3);
    assert_eq!(capped.step_limit(), 3);
    assert!(!capped.truncated().is_empty());
    assert!(
        capped
            .truncated()
            .iter()
            .any(|t| t.pattern == StructureKind::Divider && t.anchor == ids[0])
    );
    let again = Recognition::with_step_limit(&circuit, &doc, &symbols, 3);
    assert_eq!(capped.truncated(), again.truncated());
    assert_eq!(capped.structures(), again.structures());

    // Incremental with the cap equals a capped full pass.
    let mut circuit = circuit;
    let mut capped = capped;
    let change = doc
        .apply(Command::SetParam {
            part: ids[1],
            name: Arc::from("resistance"),
            value: Some(real("20k", Some("ohm"))),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &change);
    assert!(matches!(
        capped.update(&circuit, &doc, &symbols, &change),
        RematchOutcome::Local { .. }
    ));
    let fresh = Recognition::with_step_limit(&circuit, &doc, &symbols, 3);
    assert_eq!(capped.truncated(), fresh.truncated());
    assert_eq!(
        canonical_lines(&capped, &circuit, &doc),
        canonical_lines(&fresh, &circuit, &doc)
    );
}

/// `CK7`, `CK11`, `CD12`: a tap that is a hub is never walked, so no divider; when the hub
/// status changes, the patterns using the net are rematched and agree with a full pass.
#[test]
fn ck11_hub_nets_are_not_walked_and_hub_change_rematches() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let mut specs = vec![
        two(K::R, "R1", "10k", "VCC", "TAP"),
        two(K::R, "R2", "10k", "TAP", "0"),
    ];
    // 16 op-amps put 32 input pins on the tap: 34 pins, a hub (CK7: more than 32).
    for i in 0..16 {
        specs.push(opamp(&format!("U{i}"), "TAP", "TAP", &format!("O{i}")));
    }
    let (mut doc, ids) = build_doc(&defs, &specs);
    let mut circuit = Circuit::build(&doc, &symbols);
    let tap = circuit.net_of_pin(ids[0], 1).unwrap().row();
    assert!(circuit.net_is_hub(tap));
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    assert!(
        rec.structures()
            .iter()
            .all(|s| s.kind() != StructureKind::Divider)
    );

    // Delete one op-amp: 32 pins, no longer a hub. The divider appears through local rematch.
    let change = doc
        .apply(Command::Delete {
            items: vec![ItemId::Part(ids[17])],
            with_wires: false,
        })
        .unwrap();
    circuit.update(&doc, &symbols, &change);
    assert!(!circuit.net_is_hub(circuit.net_of_pin(ids[0], 1).unwrap().row()));
    assert!(matches!(
        rec.update(&circuit, &doc, &symbols, &change),
        RematchOutcome::Local { .. }
    ));
    let fresh = Recognition::build(&circuit, &doc, &symbols);
    assert_eq!(
        canonical_lines(&rec, &circuit, &doc),
        canonical_lines(&fresh, &circuit, &doc)
    );
    assert!(
        rec.structures()
            .iter()
            .any(|s| s.kind() == StructureKind::Divider)
    );

    // Undo: a hub again, the divider goes.
    let change = doc.undo().unwrap();
    circuit.update(&doc, &symbols, &change);
    rec.update(&circuit, &doc, &symbols, &change);
    assert!(
        rec.structures()
            .iter()
            .all(|s| s.kind() != StructureKind::Divider)
    );
}

/// `CB8`: an edit far from every structure rematches only its own neighbourhood.
#[test]
fn cb8_local_rematch_is_local() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let mut specs = Vec::new();
    for i in 0..20 {
        specs.push(two(K::R, &format!("R{i}a"), "10k", "VCC", &format!("T{i}")));
        specs.push(two(K::R, &format!("R{i}b"), "10k", &format!("T{i}"), "0"));
    }
    // The op-amp's supply pins declare `VCC` as power and tie `0` in.
    specs.push(opamp("U0", "X", "Y", "Z"));
    specs.push(two(K::R, "RX", "1k", "LONE1", "LONE2"));
    let (mut doc, ids) = build_doc(&defs, &specs);
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    assert_eq!(rec.structures().len(), 20);
    let change = doc
        .apply(Command::SetParam {
            part: *ids.last().unwrap(),
            name: Arc::from("resistance"),
            value: Some(real("2k", Some("ohm"))),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &change);
    assert_eq!(
        rec.update(&circuit, &doc, &symbols, &change),
        RematchOutcome::Local { anchors: 1 }
    );
    assert_eq!(rec.structures().len(), 20);
    // A second update with the same state is a no-op; a skipped revision rebuilds.
    assert_eq!(
        rec.update(&circuit, &doc, &symbols, &change),
        RematchOutcome::NoOp
    );
}

// ---- CINV2 / CINV3 property tests ---------------------------------------------------------

const NET_POOL: [&str; 10] = ["A", "B", "C", "D", "E", "F", "VCC", "0", "GND", "G"];

fn spec_strategy() -> impl Strategy<Value = (u8, u8, Vec<u8>)> {
    (0u8..4, 0u8..4, prop::collection::vec(0u8..12, 3))
}

fn make_spec(i: usize, (kind, value, nets): &(u8, u8, Vec<u8>)) -> Spec {
    let kind = [K::R, K::C, K::L, K::U][usize::from(*kind)];
    let net = |k: usize| -> Option<String> {
        // 10 and 11 leave the pin on its own net.
        NET_POOL.get(usize::from(nets[k])).map(|s| (*s).to_string())
    };
    let values = match kind {
        K::R => ["1k", "10k", "4.7k", "100k"],
        K::C => ["1n", "100n", "10u", "22p"],
        K::L => ["1u", "10u", "1m", "47u"],
        K::U => ["", "", "", ""],
    };
    let (des, pins) = match kind {
        K::U => (
            format!("U{i}"),
            vec![net(0), net(1), net(2), Some("VCC".into()), Some("0".into())],
        ),
        _ => (
            format!("{}{i}", ["R", "C", "L"][usize::from(kind as u8)]),
            vec![net(0), net(1)],
        ),
    };
    Spec {
        kind,
        des,
        value: values[usize::from(*value)].into(),
        nets: pins,
    }
}

#[derive(Clone, Debug)]
enum Op {
    SetValue(usize, u8),
    Delete(usize),
    Move(usize),
    Label(usize, u8, u8),
    Unlabel(usize),
    SwapDef(usize, bool),
    Undo,
    Redo,
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0usize..64, 0u8..4).prop_map(|(i, v)| Op::SetValue(i, v)),
        (0usize..64).prop_map(Op::Delete),
        (0usize..64).prop_map(Op::Move),
        (0usize..64, 0u8..5, 0u8..10).prop_map(|(i, p, n)| Op::Label(i, p, n)),
        (0usize..64).prop_map(Op::Unlabel),
        (0usize..64, any::<bool>()).prop_map(|(i, b)| Op::SwapDef(i, b)),
        Just(Op::Undo),
        Just(Op::Redo),
    ]
}

/// `CINV2`: after every step of a random sequence of edits, undos and redos, the locally
/// rematched recognition equals a full pass on the same circuit and on a fresh
/// `Circuit::build`.
#[test]
fn cinv2_recognition_incremental_equals_rebuild() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let follow = omnia_doc::prefs::FollowPolicy::new(false, 2, false).unwrap();
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(256));
    let strat = (
        prop::collection::vec(spec_strategy(), 2..14),
        prop::collection::vec(op_strategy(), 1..24),
    );
    // Coverage guard: the run must see structures and take the local path.
    let seen_structures = Cell::new(0usize);
    let seen_local = Cell::new(0usize);
    let seen_swaps = Cell::new(0usize);
    runner
        .run(&strat, |(raw, ops)| {
            let specs: Vec<Spec> = raw
                .iter()
                .enumerate()
                .map(|(i, r)| make_spec(i, r))
                .collect();
            let mut doc = Doc::new();
            let mut parts = Vec::new();
            let mut labels = Vec::new();
            for (i, s) in specs.iter().enumerate() {
                let (id, ls) = place(&mut doc, &defs, s, i, None);
                parts.push((id, s.kind));
                labels.extend(ls);
            }
            let mut circuit = Circuit::build(&doc, &symbols);
            let mut rec = Recognition::build(&circuit, &doc, &symbols);
            for op in ops {
                let change = match op {
                    Op::SetValue(i, v) => {
                        let (id, kind) = parts[i % parts.len()];
                        let Some((name, unit)) = Defs::unit(kind) else {
                            continue;
                        };
                        let raw = ["2.2k", "33n", "5", "1m"][usize::from(v)];
                        doc.apply(Command::SetParam {
                            part: id,
                            name: Arc::from(name),
                            value: Some(real(raw, Some(unit))),
                        })
                        .ok()
                    }
                    Op::Delete(i) => {
                        let (id, _) = parts[i % parts.len()];
                        doc.apply(Command::Delete {
                            items: vec![ItemId::Part(id)],
                            with_wires: false,
                        })
                        .ok()
                    }
                    Op::Move(i) => {
                        let (id, _) = parts[i % parts.len()];
                        doc.apply(Command::Move {
                            items: vec![ItemId::Part(id)],
                            delta: pt(0, 7),
                            follow,
                        })
                        .ok()
                    }
                    Op::Label(i, p, n) => {
                        let (id, _) = parts[i % parts.len()];
                        let Some(pins) = doc.pins(id) else { continue };
                        let at = pins[usize::from(p) % pins.len()];
                        doc.apply(Command::AddLabel(Label {
                            at,
                            text: Arc::from(NET_POOL[usize::from(n)]),
                        }))
                        .inspect(|c| {
                            if let [ItemId::Label(l)] = c.added[..] {
                                labels.push(l);
                            }
                        })
                        .ok()
                    }
                    Op::Unlabel(i) => {
                        if labels.is_empty() {
                            continue;
                        }
                        let l = labels[i % labels.len()];
                        doc.apply(Command::Delete {
                            items: vec![ItemId::Label(l)],
                            with_wires: false,
                        })
                        .ok()
                    }
                    Op::SwapDef(i, alt) => {
                        // Resistors toggle their primary value; op-amps toggle pin roles.
                        let (id, kind) = parts[i % parts.len()];
                        let to = match (kind, alt) {
                            (K::R, false) => &defs.r,
                            (K::R, true) => &defs.r_no_value,
                            (K::U, false) => &defs.u,
                            (K::U, true) => &defs.u_variant,
                            _ => continue,
                        };
                        doc.apply(Command::SetPartDef {
                            part: id,
                            to: to.clone(),
                        })
                        .inspect(|_| seen_swaps.set(seen_swaps.get() + 1))
                        .ok()
                    }
                    Op::Undo => doc.undo(),
                    Op::Redo => doc.redo(),
                };
                let Some(change) = change else { continue };
                circuit.update(&doc, &symbols, &change);
                if matches!(
                    rec.update(&circuit, &doc, &symbols, &change),
                    RematchOutcome::Local { .. }
                ) {
                    seen_local.set(seen_local.get() + 1);
                }
                seen_structures.set(seen_structures.get() + rec.structures().len());
                assert_cinv8(&rec);

                let same = Recognition::build(&circuit, &doc, &symbols);
                prop_assert_eq!(rec.structures(), same.structures());
                prop_assert_eq!(rec.truncated(), same.truncated());

                let fresh_circuit = Circuit::build(&doc, &symbols);
                let fresh = Recognition::build(&fresh_circuit, &doc, &symbols);
                let mut a = String::new();
                let mut b = String::new();
                rec.write_lines(&circuit, &mut a);
                fresh.write_lines(&fresh_circuit, &mut b);
                prop_assert_eq!(a, b);
            }
            Ok(())
        })
        .expect("CINV2 recognition proptest failed");
    assert!(seen_structures.get() > 0 && seen_local.get() > 0 && seen_swaps.get() > 0);
    eprintln!(
        "CINV2 coverage: {} structures over all steps, {} local rematches, {} definition swaps",
        seen_structures.get(),
        seen_local.get(),
        seen_swaps.get()
    );
}

/// `CINV3`: the same sheet built with its parts inserted in reverse order renders identical
/// recognition lines after replacing every id-bearing token by its designator form.
#[test]
fn cinv3_recognition_insertion_order_independent() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(256));
    let strat = prop::collection::vec(spec_strategy(), 1..16);
    runner
        .run(&strat, |raw| {
            let specs: Vec<Spec> = raw
                .iter()
                .enumerate()
                .map(|(i, r)| make_spec(i, r))
                .collect();
            let order: Vec<usize> = (0..specs.len()).collect();
            let render = |order: &[usize]| {
                let mut doc = Doc::new();
                // Each part keeps its own grid slot, so only ids differ between orders.
                for &i in order {
                    place(&mut doc, &defs, &specs[i], i, None);
                }
                let circuit = Circuit::build(&doc, &symbols);
                let rec = Recognition::build(&circuit, &doc, &symbols);
                canonical_lines(&rec, &circuit, &doc)
            };
            let forward = render(&order);
            let reversed: Vec<usize> = order.iter().rev().copied().collect();
            prop_assert_eq!(&forward, &render(&reversed));
            Ok(())
        })
        .expect("CINV3 recognition proptest failed");
}

/// `CINV3` on a fixed sheet where every pattern appears once.
#[test]
fn cinv3_every_pattern_reversed_order() {
    let all = all_patterns_sheet();
    let lines = recognise(&all);
    let kinds: BTreeMap<String, usize> = lines.iter().fold(BTreeMap::new(), |mut m, l| {
        *m.entry(l.split(' ').nth(1).unwrap().to_string())
            .or_default() += 1;
        m
    });
    for kind in StructureKind::ALL {
        assert!(
            kinds.contains_key(kind.as_str()),
            "{kind:?} missing: {lines:#?}"
        );
    }
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let mut doc = Doc::new();
    for i in (0..all.len()).rev() {
        place(&mut doc, &defs, &all[i], i, None);
    }
    let circuit = Circuit::build(&doc, &symbols);
    let rec = Recognition::build(&circuit, &doc, &symbols);
    assert_eq!(canonical_lines(&rec, &circuit, &doc), lines);
}

fn all_patterns_sheet() -> Vec<Spec> {
    vec![
        two(K::R, "R1", "10k", "VCC", "TAP"),
        two(K::R, "R2", "10k", "TAP", "0"),
        two(K::R, "R3", "1k", "IN1", "N1"),
        two(K::C, "C1", "100n", "N1", "0"),
        two(K::C, "C2", "100n", "IN2", "N2"),
        two(K::R, "R4", "1k", "N2", "0"),
        two(K::L, "L1", "10u", "IN3", "N3"),
        two(K::C, "C3", "100n", "N3", "0"),
        two(K::C, "C4", "100n", "IN4", "N4"),
        two(K::L, "L2", "10u", "N4", "0"),
        two(K::R, "R5", "10k", "VCC", "EN1"),
        opamp("U1", "EN1", "F1", "O1"),
        two(K::R, "R6", "10k", "0", "EN2"),
        opamp("U2", "EN2", "F2", "O2"),
        two(K::C, "C5", "100n", "VCC", "0"),
        opamp("U3", "0", "N5", "O3"),
        two(K::R, "R7", "100k", "O3", "N5"),
        two(K::R, "R8", "10k", "IN5", "N5"),
        opamp("U4", "IN6", "N6", "O4"),
        two(K::R, "R9", "90k", "O4", "N6"),
        two(K::R, "R10", "10k", "N6", "0"),
        opamp("U5", "IN7", "O5", "O5"),
    ]
}

// ---- CB9: warm rematch allocates nothing --------------------------------------------------

/// `CB9`, `CINV6`: after a warm pass over a fixed edit cycle, rerunning the same cycle through
/// `Recognition::update` allocates nothing. Negative control: a full pass allocates.
#[test]
fn cb9_warm_rematch_zero_allocs() {
    let guard = lock_allocator();
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let all = all_patterns_sheet();
    let (mut doc, ids) = build_doc(&defs, &all);
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let follow = omnia_doc::prefs::FollowPolicy::new(false, 2, false).unwrap();

    let cycle = |doc: &mut Doc, circuit: &mut Circuit, rec: &mut Recognition, count: bool| {
        let mut total = 0usize;
        let edits = [
            Command::SetParam {
                part: ids[0],
                name: Arc::from("resistance"),
                value: Some(real("22k", Some("ohm"))),
            },
            Command::Move {
                items: vec![ItemId::Part(ids[3])],
                delta: pt(0, 7),
                follow,
            },
            Command::Delete {
                items: vec![ItemId::Part(ids[14])],
                with_wires: false,
            },
        ];
        for edit in edits {
            let change = doc.apply(edit).unwrap();
            circuit.update(doc, &symbols, &change);
            if count {
                let (outcome, n) = measure(&guard, || rec.update(circuit, doc, &symbols, &change));
                assert!(matches!(outcome, RematchOutcome::Local { .. }));
                total += n;
            } else {
                rec.update(circuit, doc, &symbols, &change);
            }
            let undo = doc.undo().unwrap();
            circuit.update(doc, &symbols, &undo);
            if count {
                let (_, n) = measure(&guard, || rec.update(circuit, doc, &symbols, &undo));
                total += n;
            } else {
                rec.update(circuit, doc, &symbols, &undo);
            }
        }
        total
    };
    cycle(&mut doc, &mut circuit, &mut rec, false);
    let warm = cycle(&mut doc, &mut circuit, &mut rec, true);
    assert_eq!(warm, 0, "warm local rematch allocated");
    assert_eq!(
        canonical_lines(&rec, &circuit, &doc),
        canonical_lines(
            &Recognition::build(&circuit, &doc, &symbols),
            &circuit,
            &doc
        )
    );

    let (_, cold) = measure(&guard, || Recognition::build(&circuit, &doc, &symbols));
    assert!(cold > 0, "negative control must allocate");
}
