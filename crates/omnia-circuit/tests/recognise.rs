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
    Recognition, RematchOutcome, StructureKind, cmp_natural,
};
use omnia_doc::{
    Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, ExtEntry,
    ExtOp, ExtPayload, FiniteF64, ItemId, Label, LabelId, Orient, ParamKind, ParamValue, Params,
    Part, PartId, PinRole, PlaceDef, PluginNamespace, PrimitiveKind, Pt, TextField, parse_value,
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
    let change = doc
        .apply(place_command(defs, spec, slot, def_override))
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

/// The `PlacePart` command for `spec` in grid slot `slot` (no labels).
fn place_command(
    defs: &Defs,
    spec: &Spec,
    slot: usize,
    def_override: Option<&Arc<EmbeddedPartDef>>,
) -> Command {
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
    Command::PlacePart {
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
    }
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
    // A second update with the same state is a no-op (fallbacks: `cd12_rejected_transitions_rebuild`).
    assert_eq!(
        rec.update(&circuit, &doc, &symbols, &change),
        RematchOutcome::NoOp
    );
}

/// `M1` regression (`CD12`): a validated no-op arriving while the recognition lags the circuit
/// by one edit is a full pass, not a local rematch over the earlier edit's `derived_*` lists.
#[test]
fn cd12_lagging_validated_noop_is_a_full_pass() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let (mut doc, ids) = build_doc(
        &defs,
        &[
            two(K::C, "C1", "100n", "VCC", "0"),
            two(K::C, "C2", "100n", "VCC", "0"),
            opamp("U1", "IN", "FB", "OUT"),
        ],
    );
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let built_at = circuit.revision();
    // r1: rename C1 so it sorts after C2. Its nets are hubs whose class does not change.
    let rename = doc
        .apply(Command::SetText {
            item: ItemId::Part(ids[0]),
            field: TextField::Designator,
            text: Arc::from("Z9"),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &rename);
    // The recognition skips r1, then sees a validated no-op at r1.
    let noop = doc
        .apply(Command::SetText {
            item: ItemId::Part(ids[0]),
            field: TextField::Designator,
            text: Arc::from("Z9"),
        })
        .unwrap();
    assert!(
        noop.dirty.is_none(),
        "same-text SetText is a validated no-op"
    );
    circuit.update(&doc, &symbols, &noop);
    assert_eq!(
        rec.update(&circuit, &doc, &symbols, &noop),
        RematchOutcome::Rebuilt
    );
    let fresh = Recognition::build(&circuit, &doc, &symbols);
    assert_eq!(
        canonical_lines(&rec, &circuit, &doc),
        canonical_lines(&fresh, &circuit, &doc)
    );
    assert_eq!(
        canonical_lines(&rec, &circuit, &doc)[..2],
        [
            r#"S decoupling exact part:C2 | net:"VCC" net:"0""#,
            r#"S decoupling exact part:Z9 | net:"VCC" net:"0""#,
        ]
    );
    // R2-L9: the fallback full pass backdates unchanged structures (same lineage, CD5).
    assert!(rec.structures().iter().all(|s| s.changed_at() == built_at));
}

/// `L2`: every transition the incremental guard rejects runs a full pass: a skipped revision,
/// a lineage change and a circuit rebuilt from scratch.
#[test]
fn cd12_rejected_transitions_rebuild() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let specs = [
        two(K::R, "R1", "10k", "VCC", "TAP"),
        two(K::R, "R2", "10k", "TAP", "0"),
        opamp("U1", "TAP", "FB", "OUT"),
        two(K::C, "C1", "100n", "VCC", "0"),
    ];
    let (mut doc, ids) = build_doc(&defs, &specs);
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let set = |doc: &mut Doc, raw: &str| {
        doc.apply(Command::SetParam {
            part: ids[1],
            name: Arc::from("resistance"),
            value: Some(real(raw, Some("ohm"))),
        })
        .unwrap()
    };

    // Skipped revision: two edits reach the circuit, only the second reaches the recognition.
    let stamp_of = |rec: &Recognition, kind: StructureKind| {
        rec.structures()
            .iter()
            .find(|s| s.kind() == kind)
            .map(|s| s.changed_at())
            .expect("structure of kind")
    };
    let built_at = rec.revision();
    assert_eq!(stamp_of(&rec, StructureKind::Decoupling), built_at);
    let c1 = set(&mut doc, "20k");
    circuit.update(&doc, &symbols, &c1);
    let c2 = set(&mut doc, "30k");
    circuit.update(&doc, &symbols, &c2);
    assert_eq!(
        rec.update(&circuit, &doc, &symbols, &c2),
        RematchOutcome::Rebuilt
    );
    assert_eq!(rec.revision(), doc.revision());
    // R3-L7: on the same-lineage fallback the changed divider (new ratio) is restamped and the
    // unchanged decoupling capacitor keeps its stamp (CD5).
    assert_eq!(stamp_of(&rec, StructureKind::Divider), doc.revision());
    assert_eq!(stamp_of(&rec, StructureKind::Decoupling), built_at);

    // A circuit rebuilt from scratch has no `derived_*` lists for the edit.
    let c3 = set(&mut doc, "40k");
    let rebuilt = Circuit::build(&doc, &symbols);
    assert_eq!(
        rec.update(&rebuilt, &doc, &symbols, &c3),
        RematchOutcome::Rebuilt
    );
    circuit = rebuilt;

    // A lineage change: a fork is a different document.
    let mut fork = doc.fork();
    let c4 = fork
        .apply(Command::SetParam {
            part: ids[1],
            name: Arc::from("resistance"),
            value: Some(real("50k", Some("ohm"))),
        })
        .unwrap();
    let mut fork_circuit = circuit.clone();
    fork_circuit.update(&fork, &symbols, &c4);
    assert_eq!(
        rec.update(&fork_circuit, &fork, &symbols, &c4),
        RematchOutcome::Rebuilt
    );
    assert_eq!(rec.lineage(), fork.lineage());
    let fresh = Recognition::build(&fork_circuit, &fork, &symbols);
    assert_eq!(
        canonical_lines(&rec, &fork_circuit, &fork),
        canonical_lines(&fresh, &fork_circuit, &fork)
    );
}

/// `L3`: a circuit that does not describe the document is refused and nothing changes.
#[test]
fn cd18_update_refuses_a_stale_circuit() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let (mut doc, ids) = build_doc(
        &defs,
        &[
            two(K::R, "R1", "10k", "VCC", "TAP"),
            two(K::R, "R2", "10k", "TAP", "0"),
            opamp("U1", "TAP", "FB", "OUT"),
        ],
    );
    let circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let mut before = String::new();
    rec.write_lines(&circuit, &mut before);
    let stamps_before: Vec<u64> = rec.structures().iter().map(|s| s.changed_at()).collect();
    let change = doc
        .apply(Command::Delete {
            items: vec![ItemId::Part(ids[1])],
            with_wires: false,
        })
        .unwrap();
    // The circuit was not updated: it is one revision behind the document.
    assert_eq!(
        rec.update(&circuit, &doc, &symbols, &change),
        RematchOutcome::Stale
    );
    assert_eq!(rec.revision(), circuit.revision());
    // R2-L8: the exact lines and every stamp are unchanged.
    let mut after = String::new();
    rec.write_lines(&circuit, &mut after);
    assert_eq!(after, before);
    assert_eq!(
        rec.structures()
            .iter()
            .map(|s| s.changed_at())
            .collect::<Vec<_>>(),
        stamps_before
    );
}

/// `CD5`: a rematched structure equal to the one it replaces keeps its `changed_at`; a changed
/// one is restamped; a full pass stamps the circuit's revision.
#[test]
fn cd5_structures_store_changed_at_with_backdating() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let (mut doc, ids) = build_doc(
        &defs,
        &[
            two(K::R, "R1", "10k", "VCC", "TAP"),
            two(K::R, "R2", "10k", "TAP", "0"),
            opamp("U1", "TAP", "FB", "OUT"),
        ],
    );
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let built_at = circuit.revision();
    assert_eq!(rec.structures()[0].changed_at(), built_at);

    // Renaming U1 makes it core and rematches the divider through the tap: equal, so backdated.
    let rename = doc
        .apply(Command::SetText {
            item: ItemId::Part(ids[2]),
            field: TextField::Designator,
            text: Arc::from("U7"),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &rename);
    assert!(matches!(
        rec.update(&circuit, &doc, &symbols, &rename),
        RematchOutcome::Local { anchors } if anchors >= 3
    ));
    assert_eq!(rec.structures()[0].changed_at(), built_at);

    // A new value changes the derived ratio: restamped at this revision.
    let value = doc
        .apply(Command::SetParam {
            part: ids[1],
            name: Arc::from("resistance"),
            value: Some(real("30k", Some("ohm"))),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &value);
    rec.update(&circuit, &doc, &symbols, &value);
    assert_eq!(rec.structures()[0].changed_at(), doc.revision());
    assert!(doc.revision() > built_at);
}

/// `L2`, section 9.2: the exact `S truncated` record for a capped anchor.
#[test]
fn ck11_truncated_line_form() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let (doc, ids) = build_doc(
        &defs,
        &[
            two(K::R, "R1", "10k", "VCC", "TAP"),
            two(K::R, "R2", "10k", "TAP", "0"),
        ],
    );
    let circuit = Circuit::build(&doc, &symbols);
    let rec = Recognition::with_step_limit(&circuit, &doc, &symbols, 1);
    let mut out = String::new();
    rec.write_lines(&circuit, &mut out);
    let line = format!("S truncated divider part:{}", ids[0].0);
    assert!(out.lines().any(|l| l == line), "{out}");
    assert!(out.ends_with('\n'));
}

fn divider_sheet() -> (Doc, Vec<PartId>) {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    build_doc(
        &defs,
        &[
            two(K::R, "R1", "10k", "VCC", "TAP"),
            two(K::R, "R2", "10k", "TAP", "0"),
            two(K::R, "R3", "1k", "VCC", "EN"),
            opamp("U1", "TAP", "EN", "OUT"),
            two(K::C, "C1", "100n", "VCC", "0"),
        ],
    )
}

/// R2-M1: a circuit rebuilt at the recognition's revision has another row layout (deleting a
/// middle part frees rows that a fresh build packs). It is a full pass, not a `NoOp`.
#[test]
fn cd12_same_revision_rebuild_is_a_full_pass() {
    let symbols = SymbolLibrary::builtin();
    let (mut doc, ids) = divider_sheet();
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let change = doc
        .apply(Command::Delete {
            items: vec![ItemId::Part(ids[1])],
            with_wires: false,
        })
        .unwrap();
    circuit.update(&doc, &symbols, &change);
    assert!(matches!(
        rec.update(&circuit, &doc, &symbols, &change),
        RematchOutcome::Local { .. }
    ));
    let rebuilt = Circuit::build(&doc, &symbols);
    assert_eq!(rebuilt.revision(), rec.revision());
    assert_eq!(
        rec.update(&rebuilt, &doc, &symbols, &change),
        RematchOutcome::Rebuilt
    );
    let fresh = Recognition::build(&rebuilt, &doc, &symbols);
    assert_eq!(
        canonical_lines(&rec, &rebuilt, &doc),
        canonical_lines(&fresh, &rebuilt, &doc)
    );
    assert_eq!(
        rec.update(&rebuilt, &doc, &symbols, &change),
        RematchOutcome::NoOp
    );
}

/// R2-M1: a circuit rebuilt and then advanced incrementally by one edit passes every revision
/// check, but descends from another build: a full pass, with output equal to a fresh one.
#[test]
fn cd12_rebuild_then_advance_is_a_full_pass() {
    let symbols = SymbolLibrary::builtin();
    let (mut doc, ids) = divider_sheet();
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let change = doc
        .apply(Command::Delete {
            items: vec![ItemId::Part(ids[1])],
            with_wires: false,
        })
        .unwrap();
    circuit.update(&doc, &symbols, &change);
    rec.update(&circuit, &doc, &symbols, &change);
    // The host rebuilds its circuit, then the next edit advances it incrementally.
    let mut rebuilt = Circuit::build(&doc, &symbols);
    let next = doc
        .apply(Command::SetParam {
            part: ids[2],
            name: Arc::from("resistance"),
            value: Some(real("4.7k", Some("ohm"))),
        })
        .unwrap();
    rebuilt.update(&doc, &symbols, &next);
    assert_eq!(rebuilt.revision(), rec.revision() + 1);
    assert_eq!(
        rec.update(&rebuilt, &doc, &symbols, &next),
        RematchOutcome::Rebuilt
    );
    let fresh = Recognition::build(&rebuilt, &doc, &symbols);
    assert_eq!(
        canonical_lines(&rec, &rebuilt, &doc),
        canonical_lines(&fresh, &rebuilt, &doc)
    );
}

fn ext_patch(doc: &mut Doc, text: &str) -> omnia_doc::Change {
    doc.apply(Command::PluginPatch {
        namespace: PluginNamespace::parse("example.omnia.c4-1").unwrap(),
        label: Arc::from("ext"),
        schematic_ops: Vec::new(),
        ext_ops: vec![ExtOp::SetDoc(ExtEntry {
            schema_version: 1,
            payload: ExtPayload::Text(Arc::from(text)),
        })],
    })
    .unwrap()
}

/// R2-M2: an `ext`-only edit (`dirty: None`, `ext_changed`) and its undo advance the revision
/// and are rematched locally with no anchors, keeping every stamp (CB8, CD5). While the
/// recognition lags by an earlier edit, the same change is a full pass.
#[test]
fn cd12_ext_only_edits_are_local_in_sync_and_full_when_lagging() {
    let symbols = SymbolLibrary::builtin();
    let (mut doc, ids) = divider_sheet();
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let built_at = circuit.revision();
    let before = canonical_lines(&rec, &circuit, &doc);

    let ext = ext_patch(&mut doc, "v1");
    assert!(ext.dirty.is_none() && ext.ext_changed);
    circuit.update(&doc, &symbols, &ext);
    assert_eq!(
        rec.update(&circuit, &doc, &symbols, &ext),
        RematchOutcome::Local { anchors: 0 }
    );
    let undo = doc.undo().unwrap();
    assert!(undo.dirty.is_none() && undo.ext_changed);
    circuit.update(&doc, &symbols, &undo);
    assert_eq!(
        rec.update(&circuit, &doc, &symbols, &undo),
        RematchOutcome::Local { anchors: 0 }
    );
    let redo = doc.redo().unwrap();
    circuit.update(&doc, &symbols, &redo);
    assert_eq!(
        rec.update(&circuit, &doc, &symbols, &redo),
        RematchOutcome::Local { anchors: 0 }
    );
    assert_eq!(canonical_lines(&rec, &circuit, &doc), before);
    assert!(rec.structures().iter().all(|s| s.changed_at() == built_at));

    // Lagging: a real edit reaches only the circuit, then an `ext`-only edit arrives.
    let skipped = doc
        .apply(Command::SetParam {
            part: ids[1],
            name: Arc::from("resistance"),
            value: Some(real("30k", Some("ohm"))),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &skipped);
    let ext = ext_patch(&mut doc, "v2");
    circuit.update(&doc, &symbols, &ext);
    assert_eq!(
        rec.update(&circuit, &doc, &symbols, &ext),
        RematchOutcome::Rebuilt
    );
    let fresh = Recognition::build(&circuit, &doc, &symbols);
    assert_eq!(
        canonical_lines(&rec, &circuit, &doc),
        canonical_lines(&fresh, &circuit, &doc)
    );
}

/// R2-M3: a hub net re-keyed in place (a label `AAA` added to `VCC` sorts first, CK1) keeps
/// its row and class, so structures on it are not rematched; their printed key changes, so
/// they are restamped, and removing the label restamps them again (CD5).
#[test]
fn cd5_hub_rekey_restamps() {
    let symbols = SymbolLibrary::builtin();
    let (mut doc, ids) = divider_sheet();
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let built_at = circuit.revision();
    let decoupling = |rec: &Recognition| {
        rec.structures()
            .iter()
            .find(|s| s.kind() == StructureKind::Decoupling)
            .copied()
            .expect("decoupling structure")
    };
    let vcc_row = decoupling(&rec).nets()[0];
    let c1_vcc_pin = doc.pins(ids[4]).unwrap()[0];
    let add = doc
        .apply(Command::AddLabel(Label {
            at: c1_vcc_pin,
            text: Arc::from("AAA"),
        }))
        .unwrap();
    let [ItemId::Label(aaa)] = add.added[..] else {
        panic!()
    };
    circuit.update(&doc, &symbols, &add);
    assert!(matches!(
        rec.update(&circuit, &doc, &symbols, &add),
        RematchOutcome::Local { .. }
    ));
    let d = decoupling(&rec);
    assert_eq!(d.nets()[0], vcc_row, "same row");
    assert_eq!(circuit.net_key(d.nets()[0]).to_string(), "net:\"AAA\"");
    assert_eq!(d.changed_at(), doc.revision());
    assert!(d.changed_at() > built_at);
    let fresh = Recognition::build(&circuit, &doc, &symbols);
    assert_eq!(
        canonical_lines(&rec, &circuit, &doc),
        canonical_lines(&fresh, &circuit, &doc)
    );

    let remove = doc
        .apply(Command::Delete {
            items: vec![ItemId::Label(aaa)],
            with_wires: false,
        })
        .unwrap();
    circuit.update(&doc, &symbols, &remove);
    rec.update(&circuit, &doc, &symbols, &remove);
    let d = decoupling(&rec);
    assert_eq!(circuit.net_key(d.nets()[0]).to_string(), "net:\"VCC\"");
    assert_eq!(d.changed_at(), doc.revision());
    // Every structure equals a fresh pass, stamp aside (the fingerprint follows the keys).
    let fresh = Recognition::build(&circuit, &doc, &symbols);
    assert_eq!(rec.structures().len(), fresh.structures().len());
    for (a, b) in rec.structures().iter().zip(fresh.structures()) {
        assert!(a.same_content(b), "{a:?} != {b:?}");
    }
}

/// R2-M3: an unlabelled net keyed by its anchor pin (`net:pin:`) changes key when a lower pin
/// joins it; a structure on it is restamped although its parts and evidence are unchanged.
/// Undo re-keys it back and restamps again. (Genuine row reuse: `cd5_row_reuse_never_carries_a_stamp`.)
#[test]
fn cd5_pin_anchor_key_change_restamps() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let mut doc = Doc::new();
    // An op-amp follower whose `in+` pin is alone: its net is keyed `net:pin:<U1>.0`.
    let mut u = opamp("U1", "IN", "OUT", "OUT");
    u.nets[0] = None;
    let (u1, _) = place(&mut doc, &defs, &u, 5, None);
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let built_at = circuit.revision();
    let follower = |rec: &Recognition| rec.structures()[0];
    assert_eq!(
        circuit.net_key(follower(&rec).nets()[1]).to_string(),
        format!("net:pin:{}.0", u1.0)
    );

    // A resistor placed to the left with a pin on the same point joins the net and becomes its
    // anchor pin (lower in CD18 order): the key changes, so the follower is restamped.
    let in_plus = doc.pins(u1).unwrap()[0];
    let rdef = defs.r.clone();
    let offset = Pt {
        x: in_plus.x - rdef.local_pins[1].x,
        y: in_plus.y - rdef.local_pins[1].y,
    };
    let change = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: rdef.symbol,
                at: offset,
                orient: Orient::IDENTITY,
                designator: Arc::from("R9"),
                value: Arc::from("1k"),
            },
            local_pins: rdef.local_pins.clone(),
            local_bounds: rdef.local_bounds,
            def: PlaceDef::Embed(rdef.clone()),
            params: Params::new(),
        })
        .unwrap();
    circuit.update(&doc, &symbols, &change);
    rec.update(&circuit, &doc, &symbols, &change);
    let f = follower(&rec);
    assert_ne!(
        circuit.net_key(f.nets()[1]).to_string(),
        format!("net:pin:{}.0", u1.0),
        "a lower pin re-keys the net"
    );
    assert_eq!(f.changed_at(), doc.revision());
    assert!(f.changed_at() > built_at);
    let fresh = Recognition::build(&circuit, &doc, &symbols);
    assert_eq!(
        canonical_lines(&rec, &circuit, &doc),
        canonical_lines(&fresh, &circuit, &doc)
    );

    // Undo: the key returns to the op-amp pin; the stamp follows the key change.
    // follows the key, never the row, so it is the new revision, not the stale one.
    let undo = doc.undo().unwrap();
    circuit.update(&doc, &symbols, &undo);
    rec.update(&circuit, &doc, &symbols, &undo);
    let f = follower(&rec);
    assert_eq!(
        circuit.net_key(f.nets()[1]).to_string(),
        format!("net:pin:{}.0", u1.0)
    );
    assert_eq!(f.changed_at(), doc.revision());
    // Every structure equals a fresh pass, stamp aside (the fingerprint follows the keys).
    let fresh = Recognition::build(&circuit, &doc, &symbols);
    assert_eq!(rec.structures().len(), fresh.structures().len());
    for (a, b) in rec.structures().iter().zip(fresh.structures()) {
        assert!(a.same_content(b), "{a:?} != {b:?}");
    }
}

/// R2-M3, R3-L6: a net row that is retired and then handed to a different net never carries a
/// stamp across. The follower's `in+` label is renamed `A` -> `B`: the pin joins the existing
/// net `B`, which survives in the follower's old row while `B`'s own row is retired (same row,
/// different net). Then `B` -> `C`: the pin leaves for a new net that takes the row `B`
/// retired (a reused row). Each step restamps, and the output always equals a fresh pass.
#[test]
fn cd5_row_reuse_never_carries_a_stamp() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let mut doc = Doc::new();
    let (_u1, u1_labels) = place(&mut doc, &defs, &opamp("U1", "A", "OUT", "OUT"), 5, None);
    place(&mut doc, &defs, &two(K::R, "RZ", "1k", "B", "Z"), 0, None);
    let mut circuit = Circuit::build(&doc, &symbols);
    let mut rec = Recognition::build(&circuit, &doc, &symbols);
    let in_plus = |rec: &Recognition| rec.structures()[0].nets()[1];
    let row_of = |c: &Circuit, key: &str| {
        c.net_rows()
            .find(|&r| c.net_key(r).to_string() == key)
            .expect("net by key")
    };
    let a_row = in_plus(&rec);
    let b_row = row_of(&circuit, "net:\"B\"");
    assert_ne!(a_row, b_row);
    let rename = |doc: &mut Doc, text: &str| {
        doc.apply(Command::SetText {
            item: ItemId::Label(u1_labels[0]),
            field: TextField::Label,
            text: Arc::from(text),
        })
        .unwrap()
    };
    let check_fresh = |rec: &Recognition, circuit: &Circuit, doc: &Doc| {
        let fresh = Recognition::build(circuit, doc, &symbols);
        assert_eq!(rec.structures().len(), fresh.structures().len());
        for (a, b) in rec.structures().iter().zip(fresh.structures()) {
            assert!(a.same_content(b), "{a:?} != {b:?}");
        }
    };

    // A -> B: the merged net keeps the follower's row, which now holds a different net.
    let ch = rename(&mut doc, "B");
    assert!(
        !ch.net_delta.retired.is_empty(),
        "a net is retired by the merge"
    );
    circuit.update(&doc, &symbols, &ch);
    rec.update(&circuit, &doc, &symbols, &ch);
    assert_eq!(in_plus(&rec), a_row, "same row");
    assert_eq!(circuit.net_key(in_plus(&rec)).to_string(), "net:\"B\"");
    assert_eq!(
        rec.structures()[0].changed_at(),
        doc.revision(),
        "restamped"
    );
    check_fresh(&rec, &circuit, &doc);

    // B -> C: the pin leaves for a created net, which reuses the row `B` retired.
    let ch = rename(&mut doc, "C");
    assert!(!ch.net_delta.created.is_empty(), "a net is created");
    circuit.update(&doc, &symbols, &ch);
    rec.update(&circuit, &doc, &symbols, &ch);
    assert_eq!(in_plus(&rec), b_row, "the retired row is reused for net C");
    assert_eq!(circuit.net_key(in_plus(&rec)).to_string(), "net:\"C\"");
    assert_eq!(
        rec.structures()[0].changed_at(),
        doc.revision(),
        "restamped"
    );
    check_fresh(&rec, &circuit, &doc);
}

// ---- CINV2 / CINV3 property tests ---------------------------------------------------------

/// Net names; `"A B"` exercises a quoted key. Indices past the end leave a pin on its own net.
const NET_POOL: [&str; 11] = ["A", "B", "C", "D", "E", "F", "VCC", "0", "GND", "G", "A B"];

/// Designators shared across parts, so duplicate designators occur (`CINV2`, `CINV3`).
const DES_POOL: [&str; 4] = ["R1", "U1", "X", "Z9"];

/// One raw part: kind, value, pin nets, designator mode, tie flag and tie target.
type RawSpec = (u8, u8, Vec<u8>, u8, u8, usize);

fn spec_strategy() -> impl Strategy<Value = RawSpec> {
    (
        0u8..4,
        0u8..4,
        prop::collection::vec(0u8..13, 3),
        0u8..8,
        0u8..5,
        0usize..64,
    )
}

/// Builds `(spec, grid slot, labelled)` entries. A raw spec with tie flag 0 copies an earlier
/// entry onto the same slot, unlabelled: a content-and-geometry tied group (`CINV3`). Designator
/// modes 5 to 7 draw from [`DES_POOL`] (duplicate designators).
fn build_entries(raw: &[RawSpec]) -> Vec<(Spec, usize, bool)> {
    let mut out: Vec<(Spec, usize, bool)> = Vec::new();
    for (i, r) in raw.iter().enumerate() {
        if r.4 == 0 && i > 0 {
            let (spec, slot, _) = out[r.5 % i].clone();
            out.push((spec, slot, false));
        } else {
            out.push((make_spec(i, r), i, true));
        }
    }
    out
}

/// Places one entry; an unlabelled entry adds no labels (its pins coincide with labelled ones).
fn place_entry(doc: &mut Doc, defs: &Defs, entry: &(Spec, usize, bool)) -> (PartId, Vec<LabelId>) {
    let (spec, slot, labelled) = entry;
    if *labelled {
        place(doc, defs, spec, *slot, None)
    } else {
        let mut bare = spec.clone();
        bare.nets.iter_mut().for_each(|n| *n = None);
        place(doc, defs, &bare, *slot, None)
    }
}

/// `CINV3` canonical form: `part:<id>` becomes `part:#<rank>`, and `net:pin:<id>.<pin>` becomes
/// `net:pin:#<rank>.<pin>`, where the rank is the `outline` part order: designator (natural
/// order), value, symbol name then symbol id, position, then ascending id. Inside a
/// content-and-geometry tied group that is the plan's ascending-id mapping, with
/// order-preserving ranks.
fn rank_lines(rec: &Recognition, circuit: &Circuit, doc: &Doc) -> Vec<String> {
    let mut ids: Vec<PartId> = circuit.part_rows().map(|r| circuit.part_id(r)).collect();
    let symbols = SymbolLibrary::builtin();
    let key = |id: PartId| {
        let row = circuit.part_row(id).unwrap();
        let at = doc.part(id).unwrap().at;
        let sym = circuit.part_symbol(row);
        (
            circuit.part_designator(row).to_string(),
            circuit.part_value(row).to_string(),
            symbols.get(sym).name,
            sym.raw(),
            (at.x, at.y),
        )
    };
    ids.sort_by(|&a, &b| {
        let (ka, kb) = (key(a), key(b));
        cmp_natural(&ka.0, &kb.0)
            .then_with(|| ka.1.as_bytes().cmp(kb.1.as_bytes()))
            .then_with(|| ka.2.as_bytes().cmp(kb.2.as_bytes()))
            .then_with(|| (ka.3, ka.4).cmp(&(kb.3, kb.4)))
            .then_with(|| a.0.cmp(&b.0))
    });
    let rank: BTreeMap<u32, usize> = ids.iter().enumerate().map(|(r, id)| (id.0, r)).collect();
    let mut out = String::new();
    rec.write_lines(circuit, &mut out);
    out.lines()
        .map(|line| {
            line.split(' ')
                .map(|tok| {
                    if let Some(raw) = tok.strip_prefix("part:") {
                        format!("part:#{}", rank[&raw.parse::<u32>().unwrap()])
                    } else if let Some(rest) = tok.strip_prefix("net:pin:") {
                        let (id, pin) = rest.split_once('.').expect("pin key");
                        format!("net:pin:#{}.{pin}", rank[&id.parse::<u32>().unwrap()])
                    } else {
                        tok.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn make_spec(i: usize, (kind, value, nets, des_mode, _, _): &RawSpec) -> Spec {
    let kind = [K::R, K::C, K::L, K::U][usize::from(*kind)];
    let net = |k: usize| -> Option<String> {
        // 11 and 12 are past the end of `NET_POOL`: they leave the pin on its own net.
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
    let des = match des_mode {
        5..=7 => DES_POOL[usize::from(*des_mode - 5)].to_string(),
        _ => des,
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
    RenameDesignator(usize, u8),
    RenameLabel(usize, u8),
    SetValueText(usize, u8),
    Place(RawSpec),
    AddWire(usize, u8, usize, u8),
    DeleteWire(usize),
    Undo,
    Redo,
}

impl Op {
    /// The operation's name in the per-operation coverage counts.
    const fn name(&self) -> &'static str {
        match self {
            Self::SetValue(..) => "SetParam value",
            Self::Delete(..) => "Delete part",
            Self::Move(..) => "Move part",
            Self::Label(..) => "AddLabel",
            Self::Unlabel(..) => "Delete label",
            Self::SwapDef(..) => "SetPartDef",
            Self::RenameDesignator(..) => "SetText designator",
            Self::RenameLabel(..) => "SetText label",
            Self::SetValueText(..) => "SetText value",
            Self::Place(..) => "PlacePart",
            Self::AddWire(..) => "AddWires",
            Self::DeleteWire(..) => "Delete wire",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
        }
    }

    const ALL_NAMES: [&'static str; 14] = [
        "SetParam value",
        "Delete part",
        "Move part",
        "AddLabel",
        "Delete label",
        "SetPartDef",
        "SetText designator",
        "SetText label",
        "SetText value",
        "PlacePart",
        "AddWires",
        "Delete wire",
        "Undo",
        "Redo",
    ];
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0usize..64, 0u8..4).prop_map(|(i, v)| Op::SetValue(i, v)),
        (0usize..64).prop_map(Op::Delete),
        (0usize..64).prop_map(Op::Move),
        (0usize..64, 0u8..5, 0u8..10).prop_map(|(i, p, n)| Op::Label(i, p, n)),
        (0usize..64).prop_map(Op::Unlabel),
        (0usize..64, any::<bool>()).prop_map(|(i, b)| Op::SwapDef(i, b)),
        (0usize..64, 0u8..4).prop_map(|(i, d)| Op::RenameDesignator(i, d)),
        (0usize..64, 0u8..11).prop_map(|(i, n)| Op::RenameLabel(i, n)),
        (0usize..64, 0u8..4).prop_map(|(i, v)| Op::SetValueText(i, v)),
        spec_strategy().prop_map(Op::Place),
        (0usize..64, 0u8..5, 0usize..64, 0u8..5).prop_map(|(i, p, j, q)| Op::AddWire(i, p, j, q)),
        (0usize..64).prop_map(Op::DeleteWire),
        Just(Op::Undo),
        Just(Op::Redo),
    ]
}

/// A fixed seed, so the per-operation and per-feature coverage guards are deterministic rather
/// than depending on a random draw (override with `PROPTEST_RNG_SEED` to explore).
fn seeded_config(cases: u32) -> ProptestConfig {
    let seed = std::env::var("PROPTEST_RNG_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x0C41_2026);
    ProptestConfig {
        rng_seed: proptest::test_runner::RngSeed::Fixed(seed),
        ..ProptestConfig::with_cases(cases)
    }
}

/// Step cap for the capped recognition run beside the default one in CINV2: small enough that
/// real searches truncate, so the `truncated` list is compared non-vacuously.
const CINV2_CAPPED_STEPS: u32 = 6;

/// `CINV2`: after every step of a random sequence of edits, undos and redos, the locally
/// rematched recognition equals a full pass on the same circuit and on a fresh
/// `Circuit::build`, both at the default step cap and at a cap small enough to truncate.
/// Operations: value `SetParam` and `SetText`, part `PlacePart`, `Delete` and `Move`, wire
/// `AddWires` and `Delete`, label add, delete and `SetText`, designator `SetText`,
/// `SetPartDef`, undo and redo; sheets include duplicate designators and stacked identical
/// parts. Each operation must apply at least once over the run.
#[test]
fn cinv2_recognition_incremental_equals_rebuild() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let follow = omnia_doc::prefs::FollowPolicy::new(false, 2, false).unwrap();
    let mut runner = proptest::test_runner::TestRunner::new(seeded_config(256));
    let strat = (
        prop::collection::vec(spec_strategy(), 2..14),
        prop::collection::vec(op_strategy(), 1..24),
    );
    // Coverage guard: the run must see structures and take the local path.
    let seen_structures = Cell::new(0usize);
    let seen_local = Cell::new(0usize);
    let seen_swaps = Cell::new(0usize);
    let seen_des_renames = Cell::new(0usize);
    let seen_label_renames = Cell::new(0usize);
    let seen_duplicates = Cell::new(0usize);
    let seen_truncated = Cell::new(0usize);
    // Per operation: real edits (`dirty` set or `ext_changed`; validated no-ops excluded) and,
    // of those, local rematches.
    let applied: std::cell::RefCell<BTreeMap<&'static str, usize>> = Default::default();
    let local_by_op: std::cell::RefCell<BTreeMap<&'static str, usize>> = Default::default();
    runner
        .run(&strat, |(raw, ops)| {
            let entries = build_entries(&raw);
            let mut doc = Doc::new();
            let mut parts = Vec::new();
            let mut labels = Vec::new();
            for entry in &entries {
                let (id, ls) = place_entry(&mut doc, &defs, entry);
                parts.push((id, entry.0.kind));
                labels.extend(ls);
            }
            let mut designators: Vec<&str> = entries.iter().map(|e| e.0.des.as_str()).collect();
            designators.sort_unstable();
            if designators.windows(2).any(|w| w[0] == w[1]) {
                seen_duplicates.set(seen_duplicates.get() + 1);
            }
            let mut circuit = Circuit::build(&doc, &symbols);
            let mut rec = Recognition::build(&circuit, &doc, &symbols);
            let mut capped =
                Recognition::with_step_limit(&circuit, &doc, &symbols, CINV2_CAPPED_STEPS);
            let mut wires: Vec<omnia_doc::WireId> = Vec::new();
            let mut placed = 0usize;
            for op in ops {
                let name = op.name();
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
                        .inspect(|c| {
                            if c.dirty.is_some() {
                                seen_swaps.set(seen_swaps.get() + 1);
                            }
                        })
                        .ok()
                    }
                    Op::RenameDesignator(i, d) => {
                        let (id, _) = parts[i % parts.len()];
                        doc.apply(Command::SetText {
                            item: ItemId::Part(id),
                            field: TextField::Designator,
                            text: Arc::from(DES_POOL[usize::from(d)]),
                        })
                        .inspect(|c| {
                            if c.dirty.is_some() {
                                seen_des_renames.set(seen_des_renames.get() + 1);
                            }
                        })
                        .ok()
                    }
                    Op::RenameLabel(i, n) => {
                        if labels.is_empty() {
                            continue;
                        }
                        let l = labels[i % labels.len()];
                        doc.apply(Command::SetText {
                            item: ItemId::Label(l),
                            field: TextField::Label,
                            text: Arc::from(NET_POOL[usize::from(n)]),
                        })
                        .inspect(|c| {
                            if c.dirty.is_some() {
                                seen_label_renames.set(seen_label_renames.get() + 1);
                            }
                        })
                        .ok()
                    }
                    Op::SetValueText(i, v) => {
                        let (id, kind) = parts[i % parts.len()];
                        let text = match kind {
                            K::R => ["2.2k", "10k", "47", "1M"],
                            K::C => ["10n", "100n", "1u", "4.7p"],
                            K::L => ["2.2u", "10u", "1m", "100n"],
                            K::U => ["LM358", "TL072", "", "x"],
                        }[usize::from(v)];
                        doc.apply(Command::SetText {
                            item: ItemId::Part(id),
                            field: TextField::Value,
                            text: Arc::from(text),
                        })
                        .ok()
                    }
                    Op::Place(raw) => {
                        // One transition: the part alone. Later `AddLabel` and `AddWires`
                        // operations (which pick any part, this one included) connect it.
                        let spec = make_spec(100 + parts.len(), &raw);
                        let slot = 40 + placed;
                        placed += 1;
                        doc.apply(place_command(&defs, &spec, slot, None))
                            .inspect(|c| {
                                if let [ItemId::Part(id)] = c.added[..] {
                                    parts.push((id, spec.kind));
                                }
                            })
                            .ok()
                    }
                    Op::AddWire(i, p, j, q) => {
                        let (a_id, _) = parts[i % parts.len()];
                        let (b_id, _) = parts[j % parts.len()];
                        let (Some(pa), Some(pb)) = (doc.pins(a_id), doc.pins(b_id)) else {
                            continue;
                        };
                        let a = pa[usize::from(p) % pa.len()];
                        let b = pb[usize::from(q) % pb.len()];
                        if a == b {
                            continue;
                        }
                        let ws = if a.x == b.x || a.y == b.y {
                            vec![omnia_doc::Wire { a, b }]
                        } else {
                            let corner = Pt { x: b.x, y: a.y };
                            vec![
                                omnia_doc::Wire { a, b: corner },
                                omnia_doc::Wire { a: corner, b },
                            ]
                        };
                        doc.apply(Command::AddWires(ws))
                            .inspect(|c| {
                                for item in &c.added {
                                    if let ItemId::Wire(w) = item {
                                        wires.push(*w);
                                    }
                                }
                            })
                            .ok()
                    }
                    Op::DeleteWire(i) => {
                        if wires.is_empty() {
                            continue;
                        }
                        let w = wires[i % wires.len()];
                        doc.apply(Command::Delete {
                            items: vec![ItemId::Wire(w)],
                            with_wires: false,
                        })
                        .ok()
                    }
                    Op::Undo => doc.undo(),
                    Op::Redo => doc.redo(),
                };
                let Some(change) = change else { continue };
                let real = change.dirty.is_some() || change.ext_changed;
                if real {
                    *applied.borrow_mut().entry(name).or_default() += 1;
                }
                circuit.update(&doc, &symbols, &change);
                let outcome = rec.update(&circuit, &doc, &symbols, &change);
                // The recognition is in sync before every step, so every real edit must take the
                // local path (CB8); a validated no-op is a `NoOp`.
                if real {
                    prop_assert!(
                        matches!(outcome, RematchOutcome::Local { .. }),
                        "{} took {:?}",
                        name,
                        outcome
                    );
                    seen_local.set(seen_local.get() + 1);
                    *local_by_op.borrow_mut().entry(name).or_default() += 1;
                } else {
                    prop_assert_eq!(outcome, RematchOutcome::NoOp);
                }
                seen_structures.set(seen_structures.get() + rec.structures().len());
                assert_cinv8(&rec);

                // Structures equal a full pass in everything but their stamps, which only the
                // incremental path backdates (CD5); every stamp is at most the revision.
                let same = Recognition::build(&circuit, &doc, &symbols);
                prop_assert_eq!(rec.structures().len(), same.structures().len());
                for (a, b) in rec.structures().iter().zip(same.structures()) {
                    prop_assert!(a.same_content(b), "{:?} != {:?}", a, b);
                    prop_assert!(a.changed_at() <= circuit.revision());
                }
                prop_assert_eq!(rec.truncated(), same.truncated());

                // The same at a step cap that truncates.
                capped.update(&circuit, &doc, &symbols, &change);
                let capped_same =
                    Recognition::with_step_limit(&circuit, &doc, &symbols, CINV2_CAPPED_STEPS);
                prop_assert_eq!(capped.truncated(), capped_same.truncated());
                prop_assert_eq!(capped.structures().len(), capped_same.structures().len());
                for (a, b) in capped.structures().iter().zip(capped_same.structures()) {
                    prop_assert!(a.same_content(b), "{:?} != {:?}", a, b);
                }
                if !capped.truncated().is_empty() {
                    seen_truncated.set(seen_truncated.get() + 1);
                }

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
    let counts = [
        ("structures over all steps", seen_structures.get()),
        ("local rematches", seen_local.get()),
        ("non-no-op definition swaps", seen_swaps.get()),
        ("non-no-op designator renames", seen_des_renames.get()),
        ("non-no-op label renames", seen_label_renames.get()),
        ("sheets with duplicate designators", seen_duplicates.get()),
        (
            "steps with truncated anchors (capped run)",
            seen_truncated.get(),
        ),
    ];
    let applied = applied.into_inner();
    let local_by_op = local_by_op.into_inner();
    eprintln!(
        "CINV2 coverage: {counts:?}; real edits per operation: {applied:?}; \
         local rematches per operation: {local_by_op:?}"
    );
    for (what, n) in counts {
        assert!(n > 0, "CINV2 never exercised {what}");
    }
    for name in Op::ALL_NAMES {
        assert!(
            applied.get(name).copied().unwrap_or(0) > 0,
            "CINV2 never applied a real {name}"
        );
        assert!(
            local_by_op.get(name).copied().unwrap_or(0) > 0,
            "CINV2 never rematched a {name} locally"
        );
    }
}

/// `CINV3`: the same sheet built with its parts inserted in reverse order renders identical
/// recognition lines after the id mapping: ids become outline-order ranks, ties broken by
/// ascending id within each content-and-geometry tied group. The generator makes duplicate
/// designators, stacked identical parts (tied groups) and a quoted net key.
#[test]
fn cinv3_recognition_insertion_order_independent() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let mut runner = proptest::test_runner::TestRunner::new(seeded_config(256));
    let strat = prop::collection::vec(spec_strategy(), 1..16);
    let seen_ties = Cell::new(0usize);
    let seen_structures = Cell::new(0usize);
    let seen_quoted = Cell::new(0usize);
    let seen_pin_keys = Cell::new(0usize);
    runner
        .run(&strat, |raw| {
            let entries = build_entries(&raw);
            if entries.iter().any(|e| !e.2) {
                seen_ties.set(seen_ties.get() + 1);
            }
            let order: Vec<usize> = (0..entries.len()).collect();
            let render = |order: &[usize]| {
                let mut doc = Doc::new();
                // Each part keeps its own grid slot, so only ids differ between orders.
                for &i in order {
                    place_entry(&mut doc, &defs, &entries[i]);
                }
                let circuit = Circuit::build(&doc, &symbols);
                let rec = Recognition::build(&circuit, &doc, &symbols);
                assert_cinv8(&rec);
                rank_lines(&rec, &circuit, &doc)
            };
            let forward = render(&order);
            seen_structures.set(seen_structures.get() + forward.len());
            if forward.iter().any(|l| l.contains(r#"net:"A B""#)) {
                seen_quoted.set(seen_quoted.get() + 1);
            }
            if forward.iter().any(|l| l.contains("net:pin:#")) {
                seen_pin_keys.set(seen_pin_keys.get() + 1);
            }
            let reversed: Vec<usize> = order.iter().rev().copied().collect();
            prop_assert_eq!(&forward, &render(&reversed));
            Ok(())
        })
        .expect("CINV3 recognition proptest failed");
    let guards = [
        ("sheets with tied groups", seen_ties.get()),
        ("structure lines", seen_structures.get()),
        (
            "structures on the quoted key net:\"A B\"",
            seen_quoted.get(),
        ),
        ("structures on a net:pin: key", seen_pin_keys.get()),
    ];
    eprintln!("CINV3 coverage: {guards:?}");
    for (what, n) in guards {
        assert!(n > 0, "CINV3 never exercised {what}");
    }
}

/// `CINV3` with wires (R2-L1): a divider whose tap is joined by a wire (no label, so the tap is
/// keyed `net:pin:`) and a follower whose `in+` pin is alone, built in both insertion orders.
#[test]
fn cinv3_wired_tap_and_pin_keys_reversed_order() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let mut r1 = two(K::R, "R1", "10k", "VCC", "TAP");
    r1.nets[1] = None;
    let mut r2 = two(K::R, "R2", "10k", "TAP", "0");
    r2.nets[0] = None;
    let mut u = opamp("U1", "IN", "OUT", "OUT");
    u.nets[0] = None;
    // R1 and R2 in adjacent slots on one row: R1's right pin and R2's left pin share y.
    let specs = [(r1, 0usize), (r2, 1usize), (u, 5usize)];
    let render = |order: &[usize]| {
        let mut doc = Doc::new();
        let mut ids = [PartId(0); 3];
        for &i in order {
            ids[i] = place(&mut doc, &defs, &specs[i].0, specs[i].1, None).0;
        }
        let a = doc.pins(ids[0]).unwrap()[1];
        let b = doc.pins(ids[1]).unwrap()[0];
        assert_eq!(a.y, b.y, "fixture: tap pins on one row");
        doc.apply(Command::AddWires(vec![omnia_doc::Wire { a, b }]))
            .expect("tap wire");
        let circuit = Circuit::build(&doc, &symbols);
        let rec = Recognition::build(&circuit, &doc, &symbols);
        rank_lines(&rec, &circuit, &doc)
    };
    let forward = render(&[0, 1, 2]);
    assert!(
        forward
            .iter()
            .any(|l| l.starts_with("S divider") && l.contains("net:pin:#")),
        "{forward:#?}"
    );
    assert!(
        forward
            .iter()
            .any(|l| l.starts_with("S opamp_follower") && l.contains("net:pin:#")),
        "{forward:#?}"
    );
    assert_eq!(forward, render(&[2, 1, 0]));
}

/// `CINV3`, R3-L4: two parts tie on designator (`X1`) and value (`1k`) but differ in symbol. The
/// outline order compares symbol *name* before symbol id; for these two the orders disagree
/// (`Inductor-COM-Air` sorts before `Resistor-IEEE-Standard` by name, but the resistor's symbol
/// id is lower), so the inductor must take the lower rank. Checked in both insertion orders.
#[test]
fn cinv3_rank_orders_symbol_name_before_id() {
    let symbols = SymbolLibrary::builtin();
    let defs = Defs::new(&symbols);
    let (res, ind) = (defs.r.symbol, defs.l.symbol);
    assert!(res.raw() < ind.raw(), "fixture: resistor id sorts first");
    assert!(
        symbols.get(ind).name < symbols.get(res).name,
        "fixture: inductor name sorts first"
    );
    let specs = [
        two(K::R, "X1", "1k", "IN1", "N1"),
        two(K::C, "C1", "100n", "N1", "0"),
        two(K::L, "X1", "1k", "IN2", "N2"),
        two(K::C, "C2", "100n", "N2", "0"),
        opamp("U1", "IN1", "IN2", "O1"),
    ];
    let render = |order: &[usize]| {
        let mut doc = Doc::new();
        for &i in order {
            place(&mut doc, &defs, &specs[i], i, None);
        }
        let circuit = Circuit::build(&doc, &symbols);
        let rec = Recognition::build(&circuit, &doc, &symbols);
        rank_lines(&rec, &circuit, &doc)
    };
    let forward = render(&[0, 1, 2, 3, 4]);
    // Ranks: C1 #0, C2 #1, U1 #2, X1 (inductor) #3, X1 (resistor) #4.
    assert!(
        forward
            .iter()
            .any(|l| l.starts_with("S rc_lowpass") && l.contains("part:#0 part:#4")),
        "{forward:#?}"
    );
    assert!(
        forward
            .iter()
            .any(|l| l.starts_with("S lc_lowpass") && l.contains("part:#3 part:#1")),
        "{forward:#?}"
    );
    assert_eq!(forward, render(&[4, 3, 2, 1, 0]));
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
