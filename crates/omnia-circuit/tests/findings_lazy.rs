//! C3.2 tier 2 findings (`CD11`, `CK5`, `CB7`, section 9.4): `dc_path.none`,
//! `power.via_capacitor_only`, `ground.fragmented` and `source_loop`, each with a positive and a
//! negative fixture; `CINV2` (incremental update equals rebuild), `CINV3` (build-order
//! independence), an independent oracle over label-built sheets, the per-revision cache, the
//! stale-state refusal and the warm zero-allocation proof (`CINV6`, `CB9`).

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use omnia_circuit::{
    Circuit, EvidenceTier, FindingItem, FindingSeverity, Format, OutlineCache, RenderBudget, Stale,
    ViewContext, ViewRequest, ViewSpec,
};
use omnia_doc::{
    Command, Doc, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, ItemId, Label, Orient, Params,
    Part, PartId, PinRole, PlaceDef, PrimitiveKind, Pt, Rect,
};
use omnia_symbols::SymbolLibrary;
use proptest::prelude::*;

const STEP: i32 = 2_540_000;

const fn pt(gx: i32, gy: i32) -> Pt {
    Pt {
        x: gx * STEP,
        y: gy * STEP,
    }
}

// ---------------------------------------------------------------------------------------------
// Counting allocator (per thread), for the warm-path proof.
// ---------------------------------------------------------------------------------------------

struct CountingAlloc;

thread_local! {
    static COUNT_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static ALLOC_CALLS: Cell<usize> = const { Cell::new(0) };
}

#[inline]
fn record_alloc() {
    if COUNT_ACTIVE.try_with(Cell::get).unwrap_or(false) {
        let _ = ALLOC_CALLS.try_with(|c| c.set(c.get().wrapping_add(1)));
    }
}

// SAFETY: every method forwards to `System` unchanged and touches only const-initialised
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

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            record_alloc();
        }
        new_ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn count_allocs<R>(f: impl FnOnce() -> R) -> (R, usize) {
    ALLOC_CALLS.with(|c| c.set(0));
    COUNT_ACTIVE.with(|c| c.set(true));
    let out = f();
    COUNT_ACTIVE.with(|c| c.set(false));
    (out, ALLOC_CALLS.with(Cell::get))
}

// ---------------------------------------------------------------------------------------------
// Fixtures: parts are placed with embedded definitions and wired only by labels, so every net is
// named and a sheet is described completely by its part list.
// ---------------------------------------------------------------------------------------------

/// A part kind of the fixture vocabulary and what the engine must read from its definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    /// Resistor primitive, passive pins.
    R,
    /// Capacitor primitive.
    C,
    /// Independent voltage source primitive: pin 0 is `+`.
    V,
    /// Independent current source primitive.
    I,
    /// Supply rail primitive (one pin).
    Rail,
    /// Resistor whose pin 0 has role `power`, so its net is a `power` net.
    Load,
    /// Resistor whose pin 1 has role `output`: drives its net.
    Drv,
    /// Unmodelled legacy resistor symbol: conducts between its pins.
    Legacy,
}

impl Kind {
    const ALL: [Kind; 8] = [
        Kind::R,
        Kind::C,
        Kind::V,
        Kind::I,
        Kind::Rail,
        Kind::Load,
        Kind::Drv,
        Kind::Legacy,
    ];

    const fn pins(self) -> usize {
        match self {
            Kind::Rail => 1,
            _ => 2,
        }
    }

    fn roles(self) -> Vec<PinRole> {
        match self {
            Kind::Load => vec![PinRole::Power, PinRole::Passive],
            Kind::Drv => vec![PinRole::Passive, PinRole::Output],
            Kind::Rail => vec![PinRole::Passive],
            _ => vec![PinRole::Passive; 2],
        }
    }

    fn primitive(self) -> Option<PrimitiveKind> {
        Some(match self {
            Kind::R | Kind::Load | Kind::Drv => PrimitiveKind::Resistor,
            Kind::C => PrimitiveKind::Capacitor,
            Kind::V => PrimitiveKind::VSource,
            Kind::I => PrimitiveKind::ISource,
            Kind::Rail => PrimitiveKind::Rail,
            Kind::Legacy => return None,
        })
    }
}

fn embedded_def(symbols: &SymbolLibrary, kind: Kind) -> Arc<EmbeddedPartDef> {
    let sym = symbols.by_name("IC-COM-OpAmp").expect("symbol");
    let count = kind.pins();
    let local_pins: Vec<Pt> = (0..count).map(|i| pt(0, i as i32)).collect();
    let local_bounds = Rect::new(pt(-1, -1), pt(1, count as i32)).expect("bounds");
    let tag = Kind::ALL.iter().position(|&k| k == kind).expect("kind") as u8;
    Arc::new(EmbeddedPartDef {
        source_id: Arc::from(format!("test:c32-{kind:?}")),
        content_hash: Some([0x60 + tag; 32]),
        name: Arc::from(format!("{kind:?}")),
        category: Arc::from("Test"),
        description: Arc::from("C3.2 fixture"),
        designator_prefix: Arc::from("X"),
        symbol: sym,
        local_pins,
        local_bounds,
        pins: kind
            .roles()
            .into_iter()
            .enumerate()
            .map(|(i, role)| EmbeddedPin {
                number: Arc::from((i + 1).to_string()),
                name: Arc::from(format!("p{}", i + 1)),
                role,
            })
            .collect(),
        params: Vec::new(),
        primary_param: None,
        sim: EmbeddedSimBinding::Primitive {
            kind: kind.primitive().expect("modelled kind"),
            terminals: (0..count as u16).collect(),
        },
    })
}

fn place(doc: &mut Doc, symbols: &SymbolLibrary, kind: Kind, gx: i32, designator: &str) -> PartId {
    let command = if kind == Kind::Legacy {
        let sym = symbols.by_name("Resistor-IEEE-Standard").expect("symbol");
        symbols.place_command(
            sym,
            pt(gx, 0),
            Orient::IDENTITY,
            designator.into(),
            "1k".into(),
        )
    } else {
        let def = embedded_def(symbols, kind);
        Command::PlacePart {
            part: Part {
                symbol: def.symbol,
                at: pt(gx, 0),
                orient: Orient::IDENTITY,
                designator: Arc::from(designator),
                value: Arc::from("x"),
            },
            local_pins: def.local_pins.clone(),
            local_bounds: def.local_bounds,
            def: PlaceDef::Embed(def),
            params: Params::new(),
        }
    };
    match doc.apply(command).expect("place").added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected one part, got {other:?}"),
    }
}

fn pin_point(doc: &Doc, part: PartId, index: usize) -> Pt {
    doc.pins(part).expect("pins")[index]
}

fn label(doc: &mut Doc, at: Pt, text: &str) -> omnia_doc::Change {
    doc.apply(Command::AddLabel(Label {
        at,
        text: Arc::from(text),
    }))
    .expect("label")
}

/// A sheet described by `(kind, [label per pin])` rows, built part by part in `order`.
#[derive(Debug, Clone)]
struct Spec {
    kind: Kind,
    labels: Vec<Option<&'static str>>,
}

fn designator(i: usize) -> String {
    format!("X{}", i + 1)
}

fn build_sheet(specs: &[Spec], order: &[usize]) -> (Doc, Arc<SymbolLibrary>) {
    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    let mut placed = BTreeMap::new();
    for &i in order {
        // Fixed geometry: the part sits at a column set by its index, not by build order.
        let id = place(
            &mut doc,
            &symbols,
            specs[i].kind,
            (i as i32) * 8,
            &designator(i),
        );
        placed.insert(i, id);
    }
    for &i in order {
        let id = placed[&i];
        for (pin, text) in specs[i].labels.iter().enumerate() {
            if let Some(text) = text {
                let at = pin_point(&doc, id, pin);
                label(&mut doc, at, text);
            }
        }
    }
    (doc, symbols)
}

fn natural(specs: &[Spec]) -> Vec<usize> {
    (0..specs.len()).collect()
}

fn spec(kind: Kind, labels: &[&'static str]) -> Spec {
    Spec {
        kind,
        labels: labels
            .iter()
            .map(|&l| (!l.is_empty()).then_some(l))
            .collect(),
    }
}

/// Maps `part:<id>` and `net:pin:<id>.<n>` to designators so two builds with different ids
/// compare equal (`CINV3`).
fn normalise_handle(doc: &Doc, handle: &str) -> String {
    let designator_of = |raw: &str| {
        let id = PartId(raw.parse().expect("part id"));
        doc.part(id).expect("live part").designator.to_string()
    };
    if let Some(rest) = handle.strip_prefix("part:") {
        return format!("part:{}", designator_of(rest));
    }
    if let Some(rest) = handle.strip_prefix("net:pin:") {
        let (part, pin) = rest.split_once('.').expect("pin handle");
        return format!("net:pin:{}.{pin}", designator_of(part));
    }
    handle.to_owned()
}

type Normalised = Vec<(String, u8, FindingSeverity, u8, Vec<String>)>;

fn evidence_rank(e: EvidenceTier) -> u8 {
    match e {
        EvidenceTier::Declared => 0,
        EvidenceTier::Exact => 1,
        EvidenceTier::Derived => 2,
        EvidenceTier::Heuristic => 3,
        EvidenceTier::Suggested => 4,
    }
}

fn tier2(circuit: &mut Circuit, doc: &Doc, symbols: &SymbolLibrary) -> Vec<FindingItem> {
    circuit
        .tier2_findings(doc, symbols)
        .expect("fresh circuit")
        .iter()
        .cloned()
        .collect()
}

fn normalised(items: &[FindingItem], doc: &Doc) -> Normalised {
    items
        .iter()
        .map(|f| {
            (
                f.id.clone(),
                f.tier,
                f.severity,
                evidence_rank(f.evidence),
                f.handles.iter().map(|h| normalise_handle(doc, h)).collect(),
            )
        })
        .collect()
}

fn find<'a>(items: &'a [FindingItem], id: &str) -> Vec<&'a FindingItem> {
    items.iter().filter(|f| f.id == id).collect()
}

fn run(specs: &[Spec]) -> (Doc, Arc<SymbolLibrary>, Circuit, Vec<FindingItem>) {
    let (doc, symbols) = build_sheet(specs, &natural(specs));
    let mut circuit = Circuit::build(&doc, &symbols);
    let items = tier2(&mut circuit, &doc, &symbols);
    (doc, symbols, circuit, items)
}

// ---------------------------------------------------------------------------------------------
// dc_path.none
// ---------------------------------------------------------------------------------------------

/// Positive: two capacitors in series leave the middle node without a DC path (CTC-find-05).
#[test]
fn ctc_find_05_dc_path_none_positive_series_capacitors() {
    let (_, _, _, items) = run(&[
        spec(Kind::V, &["IN", "0"]),
        spec(Kind::C, &["IN", "MID"]),
        spec(Kind::C, &["MID", "0"]),
    ]);
    let found = find(&items, "dc_path.none");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].handles, vec!["net:\"MID\"".to_owned()]);
    assert_eq!(found[0].tier, 2);
    assert_eq!(found[0].severity, FindingSeverity::Warning);
    assert_eq!(found[0].evidence, EvidenceTier::Exact);
    assert!(find(&items, "source_loop").is_empty());
}

/// Positive: a current source only reaches a node that a capacitor leaves floating.
#[test]
fn ctc_find_05_dc_path_none_positive_current_source_node() {
    let (_, _, _, items) = run(&[
        spec(Kind::V, &["IN", "0"]),
        spec(Kind::I, &["A", "0"]),
        spec(Kind::C, &["A", "0"]),
    ]);
    let found = find(&items, "dc_path.none");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].handles, vec!["net:\"A\"".to_owned()]);
}

/// One finding per floating component, naming its nets with at least two pins in order.
#[test]
fn ctc_find_05_dc_path_none_one_finding_per_component() {
    let (_, _, _, items) = run(&[
        spec(Kind::V, &["IN", "0"]),
        spec(Kind::C, &["IN", "A"]),
        spec(Kind::R, &["A", "B"]),
        spec(Kind::C, &["B", "0"]),
        spec(Kind::C, &["IN", "P"]),
        spec(Kind::C, &["P", "0"]),
    ]);
    let found = find(&items, "dc_path.none");
    let handles: Vec<Vec<String>> = found.iter().map(|f| f.handles.clone()).collect();
    assert_eq!(
        handles,
        vec![
            vec!["net:\"A\"".to_owned(), "net:\"B\"".to_owned()],
            vec!["net:\"P\"".to_owned()],
        ]
    );
}

/// Negative: a resistor gives the same node a DC path, and a legacy unmodelled part is assumed
/// to conduct, so neither is reported.
#[test]
fn ctc_find_05_dc_path_none_negative_resistor_and_unknown_parts() {
    let (_, _, _, items) = run(&[
        spec(Kind::V, &["IN", "0"]),
        spec(Kind::C, &["IN", "MID"]),
        spec(Kind::R, &["MID", "0"]),
        spec(Kind::C, &["IN", "L"]),
        spec(Kind::Legacy, &["L", "0"]),
    ]);
    assert!(find(&items, "dc_path.none").is_empty());
}

/// Negative: with no declared ground evidence the rule stays silent (`ground.missing` speaks).
#[test]
fn ctc_find_05_dc_path_none_negative_without_reference() {
    let (_, _, circuit, items) = run(&[
        spec(Kind::V, &["IN", "N"]),
        spec(Kind::C, &["IN", "MID"]),
        spec(Kind::C, &["MID", "N"]),
    ]);
    assert!(find(&items, "dc_path.none").is_empty());
    assert!(
        circuit
            .tier0_findings()
            .iter()
            .any(|f| f.id == "ground.missing")
    );
}

// ---------------------------------------------------------------------------------------------
// power.via_capacitor_only
// ---------------------------------------------------------------------------------------------

/// Positive: a `power` net with its load to ground and a supply only through a series capacitor.
#[test]
fn ctc_find_05_power_via_capacitor_only_positive() {
    let (doc, _, _, items) = run(&[
        spec(Kind::V, &["SRC", "0"]),
        spec(Kind::C, &["SRC", "VCC"]),
        spec(Kind::Load, &["VCC", "0"]),
    ]);
    let found = find(&items, "power.via_capacitor_only");
    assert_eq!(found.len(), 1);
    assert_eq!(
        normalised(&items, &doc)[0].4,
        vec!["net:\"VCC\"".to_owned(), "part:X2".to_owned()]
    );
    assert_eq!(found[0].severity, FindingSeverity::Warning);
    assert_eq!(found[0].evidence, EvidenceTier::Exact);
}

/// Negative: a resistor from the source feeds the net at DC; a bypass capacitor to ground does
/// not count as a feed; an `output` pin drives it.
#[test]
fn ctc_find_05_power_via_capacitor_only_negative() {
    let (_, _, _, items) = run(&[
        spec(Kind::V, &["SRC", "0"]),
        spec(Kind::R, &["SRC", "VCC"]),
        spec(Kind::Load, &["VCC", "0"]),
        spec(Kind::C, &["VCC", "0"]),
    ]);
    assert!(find(&items, "power.via_capacitor_only").is_empty());

    let (_, _, _, items) = run(&[
        spec(Kind::V, &["SRC", "0"]),
        spec(Kind::Load, &["VCC", "0"]),
        spec(Kind::C, &["VCC", "0"]),
    ]);
    assert!(
        find(&items, "power.via_capacitor_only").is_empty(),
        "a bypass capacitor to the reference feeds nothing"
    );

    let (_, _, _, items) = run(&[
        spec(Kind::V, &["SRC", "0"]),
        spec(Kind::C, &["SRC", "VCC"]),
        spec(Kind::Load, &["VCC", "0"]),
        spec(Kind::Drv, &["X", "VCC"]),
    ]);
    assert!(
        find(&items, "power.via_capacitor_only").is_empty(),
        "an output pin on the net is a source"
    );
}

// ---------------------------------------------------------------------------------------------
// ground.fragmented
// ---------------------------------------------------------------------------------------------

/// Positive: a second ground name that no DC path joins to the reference.
#[test]
fn ctc_find_05_ground_fragmented_positive() {
    let (_, _, _, items) = run(&[
        spec(Kind::V, &["IN", "0"]),
        spec(Kind::C, &["IN", "0"]),
        spec(Kind::R, &["AGND", "LOAD"]),
        spec(Kind::C, &["LOAD", "0"]),
    ]);
    let found = find(&items, "ground.fragmented");
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].handles,
        vec!["net:\"0\"".to_owned(), "net:\"AGND\"".to_owned()]
    );
    assert_eq!(found[0].evidence, EvidenceTier::Heuristic);
    assert_eq!(found[0].severity, FindingSeverity::Warning);
}

/// Negative: a resistor joins the two ground names; and declared ground nets are one node.
#[test]
fn ctc_find_05_ground_fragmented_negative() {
    let (_, _, _, items) = run(&[
        spec(Kind::V, &["IN", "0"]),
        spec(Kind::C, &["IN", "0"]),
        spec(Kind::R, &["AGND", "0"]),
    ]);
    assert!(find(&items, "ground.fragmented").is_empty());

    let symbols = SymbolLibrary::builtin();
    let mut doc = Doc::new();
    for (i, gx) in [0, 8].into_iter().enumerate() {
        let sym = symbols
            .by_name("Ground-COM-General")
            .expect("ground symbol");
        doc.apply(symbols.place_command(sym, pt(gx, 0), Orient::IDENTITY, "".into(), "".into()))
            .expect("place ground");
        let _ = i;
    }
    place(&mut doc, &symbols, Kind::R, 16, "R1");
    let mut circuit = Circuit::build(&doc, &symbols);
    assert!(find(&tier2(&mut circuit, &doc, &symbols), "ground.fragmented").is_empty());
}

// ---------------------------------------------------------------------------------------------
// source_loop
// ---------------------------------------------------------------------------------------------

/// Positive: two sources in parallel, a rail against a source, a triangle of sources and a
/// source shorted across itself (ERC004 predicate).
#[test]
fn ctc_find_05_source_loop_positive() {
    let (doc, _, _, items) = run(&[spec(Kind::V, &["N", "0"]), spec(Kind::V, &["N", "0"])]);
    let found = find(&items, "source_loop");
    assert_eq!(found.len(), 1);
    assert_eq!(normalised(&items, &doc)[0].4, vec!["part:X1", "part:X2"]);
    assert_eq!(found[0].severity, FindingSeverity::Error);
    assert_eq!(found[0].evidence, EvidenceTier::Exact);

    let (doc, _, _, items) = run(&[spec(Kind::V, &["N", "0"]), spec(Kind::Rail, &["N"])]);
    let found = find(&items, "source_loop");
    assert_eq!(found.len(), 1);
    assert_eq!(normalised(&items, &doc)[0].4, vec!["part:X1", "part:X2"]);

    let (_, _, _, items) = run(&[
        spec(Kind::V, &["A", "B"]),
        spec(Kind::V, &["B", "0"]),
        spec(Kind::V, &["A", "0"]),
    ]);
    assert_eq!(find(&items, "source_loop")[0].handles.len(), 3);

    let (_, _, _, items) = run(&[spec(Kind::V, &["N", "N"])]);
    assert_eq!(find(&items, "source_loop").len(), 1);
}

/// Negative: sources in series, rails on different nets, and a source hanging off a loop by a
/// bridge (named only for the loop itself).
#[test]
fn ctc_find_05_source_loop_negative_and_bridges() {
    let (_, _, _, items) = run(&[
        spec(Kind::V, &["A", "0"]),
        spec(Kind::V, &["B", "A"]),
        spec(Kind::Rail, &["C"]),
        spec(Kind::Rail, &["D"]),
    ]);
    assert!(find(&items, "source_loop").is_empty());

    let (doc, _, _, items) = run(&[
        spec(Kind::V, &["N", "0"]),
        spec(Kind::V, &["N", "0"]),
        spec(Kind::V, &["M", "N"]),
    ]);
    let found = find(&items, "source_loop");
    assert_eq!(found.len(), 1);
    assert_eq!(normalised(&items, &doc)[0].4, vec!["part:X1", "part:X2"]);
}

// ---------------------------------------------------------------------------------------------
// Cache, staleness, ordering, views
// ---------------------------------------------------------------------------------------------

/// `CD11`: computed on the first request, cached for the revision, recomputed after an edit, and
/// refused on a stale state. Repeats at one revision allocate nothing; the first request does
/// (negative control, `CINV6`).
#[test]
fn cd11_tier2_is_lazy_cached_per_revision_and_refuses_stale_state() {
    let (mut doc, symbols) = build_sheet(
        &[
            spec(Kind::V, &["IN", "0"]),
            spec(Kind::C, &["IN", "MID"]),
            spec(Kind::C, &["MID", "0"]),
        ],
        &[0, 1, 2],
    );
    let mut circuit = Circuit::build(&doc, &symbols);
    assert_eq!(
        circuit.tier2_cached_revision(),
        None,
        "nothing is computed at build"
    );
    assert_eq!(circuit.finding_tier_counts().tier2, 0);

    let (first_len, first_allocs) =
        count_allocs(|| circuit.tier2_findings(&doc, &symbols).expect("fresh").len());
    assert_eq!(first_len, 1);
    assert!(
        first_allocs > 0,
        "negative control: the first request computes"
    );
    assert_eq!(circuit.tier2_cached_revision(), Some(doc.revision()));

    let (second_len, second_allocs) =
        count_allocs(|| circuit.tier2_findings(&doc, &symbols).expect("fresh").len());
    assert_eq!(second_len, 1);
    assert_eq!(
        second_allocs, 0,
        "a repeat at one revision allocates nothing"
    );

    // A different document revision is refused, never answered from the cache.
    let first = doc.parts().next().expect("a part").0;
    let at = pin_point(&doc, first, 1);
    let change = label(&mut doc, at, "EXTRA");
    let err = circuit.tier2_findings(&doc, &symbols).unwrap_err();
    assert_eq!(err.circuit_revision + 1, err.doc_revision);
    let _: Stale = err;
    circuit.update(&doc, &symbols, &change);
    let after = tier2(&mut circuit, &doc, &symbols);
    assert_eq!(circuit.tier2_cached_revision(), Some(doc.revision()));
    let mut rebuilt = Circuit::build(&doc, &symbols);
    assert_eq!(after, tier2(&mut rebuilt, &doc, &symbols));
}

/// Tier 2 stays out of the tier 0 and tier 1 stores and of the views until a view task wires it.
#[test]
fn cd11_tier2_does_not_change_existing_tiers_or_views() {
    let (doc, symbols, mut circuit, items) = run(&[
        spec(Kind::V, &["IN", "0"]),
        spec(Kind::C, &["IN", "MID"]),
        spec(Kind::C, &["MID", "0"]),
    ]);
    assert!(!items.is_empty());
    assert!(circuit.all_findings().iter().all(|f| f.tier < 2));
    assert!(circuit.findings(omnia_circuit::Tier::Tier2).is_empty());
    let render = |circuit: &Circuit| {
        let req = ViewRequest {
            views: vec![ViewSpec::Findings {
                tier: None,
                handle: None,
            }],
            budget: RenderBudget::Unlimited,
            format: Format::Lines,
        };
        let mut out = Vec::new();
        let outline = OutlineCache::build(circuit, &doc, &symbols);
        let _ = outline;
        Circuit::render_with_context(
            &mut ViewContext::new(circuit, &doc, &symbols),
            &req,
            &mut out,
        )
        .expect("render");
        out
    };
    let before = render(&circuit);
    let _ = tier2(&mut circuit, &doc, &symbols);
    assert_eq!(render(&circuit), before);
}

/// Findings come out in section 9.1 order: severity, then rule id, then handles.
#[test]
fn cd11_tier2_findings_are_in_canonical_order() {
    let (_, _, _, items) = run(&[
        spec(Kind::V, &["N", "0"]),
        spec(Kind::V, &["N", "0"]),
        spec(Kind::V, &["IN", "0"]),
        spec(Kind::C, &["IN", "MID"]),
        spec(Kind::C, &["MID", "0"]),
        spec(Kind::C, &["IN", "VCC"]),
        spec(Kind::Load, &["VCC", "0"]),
        spec(Kind::R, &["AGND", "L"]),
        spec(Kind::C, &["L", "0"]),
    ]);
    let ids: Vec<&str> = items.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "source_loop",
            "dc_path.none",
            "dc_path.none",
            "ground.fragmented",
            "power.via_capacitor_only"
        ]
    );
    for f in &items {
        assert!(!f.handles.is_empty(), "CINV8: every finding names a handle");
    }
}

// ---------------------------------------------------------------------------------------------
// Independent oracle over label-built sheets, CINV2 and CINV3.
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct OracleNet {
    text: Option<&'static str>,
    pins: Vec<(usize, usize)>,
}

struct Oracle {
    nets: Vec<OracleNet>,
    net_of: BTreeMap<(usize, usize), usize>,
}

impl Oracle {
    fn new(specs: &[Spec]) -> Self {
        let mut nets: Vec<OracleNet> = Vec::new();
        let mut by_text: BTreeMap<&'static str, usize> = BTreeMap::new();
        let mut net_of = BTreeMap::new();
        for (i, s) in specs.iter().enumerate() {
            for (pin, text) in s.labels.iter().enumerate() {
                let idx = match text {
                    Some(t) => *by_text.entry(t).or_insert_with(|| {
                        nets.push(OracleNet {
                            text: Some(t),
                            pins: Vec::new(),
                        });
                        nets.len() - 1
                    }),
                    None => {
                        nets.push(OracleNet::default());
                        nets.len() - 1
                    }
                };
                nets[idx].pins.push((i, pin));
                net_of.insert((i, pin), idx);
            }
        }
        Self { nets, net_of }
    }

    fn handle(&self, specs: &[Spec], net: usize) -> String {
        match self.nets[net].text {
            Some(t) => format!("net:\"{t}\""),
            None => {
                let (i, pin) = self.nets[net].pins[0];
                let _ = specs;
                format!("net:pin:{}.{pin}", designator(i))
            }
        }
    }

    fn is_ref(&self, net: usize) -> bool {
        self.nets[net].text == Some("0")
    }

    fn has_role(&self, specs: &[Spec], net: usize, role: PinRole) -> bool {
        self.nets[net]
            .pins
            .iter()
            .any(|&(i, pin)| specs[i].kind.roles()[pin] == role)
    }

    /// Kind precedence of `compute_net_derived`: ground evidence or role, power, name hint.
    fn kind(&self, specs: &[Spec], net: usize) -> (char, bool) {
        if self.is_ref(net) {
            ('g', false)
        } else if self.has_role(specs, net, PinRole::Power) {
            ('p', false)
        } else if self.nets[net].text == Some("AGND") {
            ('g', true)
        } else {
            ('s', false)
        }
    }

    fn components(count: usize, edges: &[(usize, usize)]) -> Vec<usize> {
        let mut parent: Vec<usize> = (0..count).collect();
        fn find(parent: &mut [usize], x: usize) -> usize {
            let mut x = x;
            while parent[x] != x {
                parent[x] = parent[parent[x]];
                x = parent[x];
            }
            x
        }
        for &(a, b) in edges {
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            parent[ra.max(rb)] = ra.min(rb);
        }
        (0..count).map(|x| find(&mut parent, x)).collect()
    }

    fn expected(&self, specs: &[Spec]) -> BTreeSet<(String, BTreeSet<String>)> {
        let n = self.nets.len();
        let node0 = n;
        let net = |i: usize, pin: usize| self.net_of[&(i, pin)];
        let mut passive: Vec<(usize, usize)> = Vec::new();
        let mut source_dc: Vec<(usize, usize)> = Vec::new();
        let mut caps: Vec<(usize, usize, usize)> = Vec::new();
        let mut sources: Vec<(usize, usize, usize)> = Vec::new();
        let mut driven: Vec<usize> = Vec::new();
        for (i, s) in specs.iter().enumerate() {
            match s.kind {
                Kind::R | Kind::Load | Kind::Legacy => passive.push((net(i, 0), net(i, 1))),
                Kind::Drv => {
                    passive.push((net(i, 0), net(i, 1)));
                    driven.push(net(i, 1));
                }
                Kind::C => caps.push((net(i, 0), net(i, 1), i)),
                Kind::V => {
                    source_dc.push((net(i, 0), net(i, 1)));
                    sources.push((net(i, 0), net(i, 1), i));
                    driven.extend([net(i, 0), net(i, 1)]);
                }
                Kind::I => {}
                Kind::Rail => {
                    source_dc.push((net(i, 0), node0));
                    sources.push((net(i, 0), node0, i));
                    driven.push(net(i, 0));
                }
            }
        }
        // `Drv` pins with an output role drive their net whatever the binding.
        let ref_edges: Vec<(usize, usize)> = (0..n)
            .filter(|&x| self.is_ref(x))
            .map(|x| (x, node0))
            .collect();
        let mut all_dc = ref_edges.clone();
        all_dc.extend(&passive);
        all_dc.extend(&source_dc);
        let dc = Self::components(n + 1, &all_dc);

        let mut out = BTreeSet::new();

        // dc_path.none
        if (0..n).any(|x| self.is_ref(x)) {
            let mut groups: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
            for x in 0..n {
                if self.nets[x].pins.len() >= 2 && dc[x] != dc[node0] {
                    groups
                        .entry(dc[x])
                        .or_default()
                        .insert(self.handle(specs, x));
                }
            }
            for handles in groups.into_values() {
                out.insert(("dc_path.none".to_owned(), handles));
            }
        }

        // source_loop: an edge is on a loop exactly when its ends stay joined without it.
        let ref_dc = Self::components(n + 1, &ref_edges);
        let ends: Vec<(usize, usize, usize)> = sources
            .iter()
            .map(|&(a, b, i)| (ref_dc[a], ref_dc[b], i))
            .collect();
        let mut on_loop: Vec<bool> = Vec::new();
        for (k, &(a, b, _)) in ends.iter().enumerate() {
            let rest: Vec<(usize, usize)> = ends
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != k)
                .map(|(_, &(x, y, _))| (x, y))
                .collect();
            let comp = Self::components(n + 1, &rest);
            on_loop.push(a == b || comp[a] == comp[b]);
        }
        let loop_edges: Vec<(usize, usize)> = ends
            .iter()
            .zip(&on_loop)
            .filter(|&(_, &l)| l)
            .map(|(&(a, b, _), _)| (a, b))
            .collect();
        let groups = Self::components(n + 1, &loop_edges);
        let mut by_group: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
        for (&(a, _, i), &l) in ends.iter().zip(&on_loop) {
            if l {
                by_group
                    .entry(groups[a])
                    .or_default()
                    .insert(format!("part:{}", designator(i)));
            }
        }
        for handles in by_group.into_values() {
            out.insert(("source_loop".to_owned(), handles));
        }

        // power.via_capacitor_only: the reference is a barrier and sources do not conduct.
        let barrier = |x: usize| x == node0 || self.is_ref(x);
        let passive_edges: Vec<(usize, usize)> = passive
            .iter()
            .copied()
            .filter(|&(a, b)| !barrier(a) && !barrier(b))
            .collect();
        let p = Self::components(n + 1, &passive_edges);
        let mut closure_edges = passive_edges.clone();
        closure_edges.extend(
            caps.iter()
                .filter(|&&(a, b, _)| !barrier(a) && !barrier(b))
                .map(|&(a, b, _)| (a, b)),
        );
        let c = Self::components(n + 1, &closure_edges);
        let drives = |comp: &[usize], root: usize| {
            driven.iter().any(|&d| !barrier(d) && comp[d] == comp[root])
        };
        for x in 0..n {
            if self.kind(specs, x).0 != 'p' || barrier(x) {
                continue;
            }
            if !drives(&p, x) && drives(&c, x) {
                let mut handles = BTreeSet::from([self.handle(specs, x)]);
                for &(a, b, i) in &caps {
                    if !barrier(a) && !barrier(b) && (p[a] == p[x]) != (p[b] == p[x]) {
                        handles.insert(format!("part:{}", designator(i)));
                    }
                }
                out.insert(("power.via_capacitor_only".to_owned(), handles));
            }
        }
        out
    }

    /// Number of DC components holding a ground-kind net with a pin, when it exceeds one.
    fn fragments(&self, specs: &[Spec]) -> Option<usize> {
        let n = self.nets.len();
        let node0 = n;
        let net = |i: usize, pin: usize| self.net_of[&(i, pin)];
        let mut edges: Vec<(usize, usize)> = (0..n)
            .filter(|&x| self.is_ref(x))
            .map(|x| (x, node0))
            .collect();
        for (i, s) in specs.iter().enumerate() {
            match s.kind {
                Kind::R | Kind::Load | Kind::Legacy | Kind::Drv | Kind::V => {
                    edges.push((net(i, 0), net(i, 1)));
                }
                Kind::Rail => edges.push((net(i, 0), node0)),
                Kind::C | Kind::I => {}
            }
        }
        let dc = Self::components(n + 1, &edges);
        let comps: BTreeSet<usize> = (0..n)
            .filter(|&x| self.kind(specs, x).0 == 'g' && !self.nets[x].pins.is_empty())
            .map(|x| dc[x])
            .collect();
        (comps.len() > 1).then_some(comps.len())
    }
}

fn check_against_oracle(specs: &[Spec], doc: &Doc, items: &[FindingItem]) {
    let oracle = Oracle::new(specs);
    let expected = oracle.expected(specs);
    let got: BTreeSet<(String, BTreeSet<String>)> = items
        .iter()
        .filter(|f| f.id != "ground.fragmented")
        .map(|f| {
            (
                f.id.clone(),
                f.handles.iter().map(|h| normalise_handle(doc, h)).collect(),
            )
        })
        .collect();
    assert_eq!(got, expected, "specs: {specs:?}");
    let fragments: Vec<&FindingItem> = items
        .iter()
        .filter(|f| f.id == "ground.fragmented")
        .collect();
    match oracle.fragments(specs) {
        Some(count) => {
            assert_eq!(fragments.len(), 1, "specs: {specs:?}");
            assert_eq!(fragments[0].handles.len(), count, "specs: {specs:?}");
        }
        None => assert!(fragments.is_empty(), "specs: {specs:?}"),
    }
    for f in items {
        assert!(!f.handles.is_empty());
        assert_eq!(f.tier, 2);
    }
}

fn label_pool() -> Vec<&'static str> {
    vec!["0", "A", "B", "C", "D", "AGND", ""]
}

fn spec_strategy() -> impl Strategy<Value = Vec<Spec>> {
    let one = (0..Kind::ALL.len(), 0..7usize, 0..7usize).prop_map(|(k, a, b)| {
        let pool = label_pool();
        let kind = Kind::ALL[k];
        let pick = |i: usize| (!pool[i].is_empty()).then_some(pool[i]);
        Spec {
            kind,
            labels: vec![pick(a), pick(b)][..kind.pins()].to_vec(),
        }
    });
    proptest::collection::vec(one, 2..10)
}

fn permutation_strategy(len: usize) -> impl Strategy<Value = Vec<usize>> {
    Just((0..len).collect::<Vec<usize>>()).prop_shuffle()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Independent oracle over label-built sheets (`CINV8`-style), plus `CINV3`: building the
    /// same sheet in a shuffled order gives the same findings once ids are mapped to designators.
    #[test]
    fn cinv3_tier2_matches_oracle_and_is_build_order_independent(
        (specs, order) in spec_strategy().prop_flat_map(|s| {
            let len = s.len();
            (Just(s), permutation_strategy(len))
        })
    ) {
        let (doc, symbols) = build_sheet(&specs, &natural(&specs));
        let mut circuit = Circuit::build(&doc, &symbols);
        let items = tier2(&mut circuit, &doc, &symbols);
        check_against_oracle(&specs, &doc, &items);

        let (doc2, symbols2) = build_sheet(&specs, &order);
        let mut circuit2 = Circuit::build(&doc2, &symbols2);
        let items2 = tier2(&mut circuit2, &doc2, &symbols2);
        check_against_oracle(&specs, &doc2, &items2);
        prop_assert_eq!(normalised(&items, &doc), normalised(&items2, &doc2));
    }
}

/// The generator must reach every rule, or the oracle comparison above proves little.
#[test]
fn cinv3_oracle_generator_exercises_every_tier2_rule() {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let pool = label_pool();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for _ in 0..3000 {
        let count = 2 + (next() % 8) as usize;
        let specs: Vec<Spec> = (0..count)
            .map(|_| {
                let kind = Kind::ALL[(next() % Kind::ALL.len() as u64) as usize];
                let labels = (0..kind.pins())
                    .map(|_| {
                        let text = pool[(next() % pool.len() as u64) as usize];
                        (!text.is_empty()).then_some(text)
                    })
                    .collect();
                Spec { kind, labels }
            })
            .collect();
        let (doc, _, _, items) = run(&specs);
        check_against_oracle(&specs, &doc, &items);
        for f in &items {
            *seen.entry(f.id.clone()).or_default() += 1;
        }
    }
    for rule in [
        "dc_path.none",
        "power.via_capacitor_only",
        "ground.fragmented",
        "source_loop",
    ] {
        assert!(
            seen.get(rule).copied().unwrap_or(0) >= 5,
            "rule {rule} rarely generated: {seen:?}"
        );
    }
}

#[derive(Debug, Clone)]
enum Op {
    Label {
        part: usize,
        pin: usize,
        text: usize,
    },
    DeleteLabel {
        pick: usize,
    },
    Move {
        part: usize,
        dx: i32,
    },
    Undo,
    Redo,
}

fn op_strategy() -> impl Strategy<Value = Vec<Op>> {
    let op = prop_oneof![
        (0usize..8, 0usize..2, 0usize..6).prop_map(|(part, pin, text)| Op::Label {
            part,
            pin,
            text
        }),
        (0usize..32).prop_map(|pick| Op::DeleteLabel { pick }),
        (0usize..8, -2i32..3).prop_map(|(part, dx)| Op::Move { part, dx }),
        Just(Op::Undo),
        Just(Op::Redo),
    ];
    proptest::collection::vec(op, 6..24)
}

/// Applies `ops` to a sheet built from `specs`, comparing incremental findings with a rebuild
/// after every edit (`CINV2`).
fn check_incremental_equals_rebuild(specs: &[Spec], ops: Vec<Op>) -> Result<(), TestCaseError> {
    let (mut doc, symbols) = build_sheet(specs, &natural(specs));
    let mut circuit = Circuit::build(&doc, &symbols);
    let _ = tier2(&mut circuit, &doc, &symbols);
    let pool = label_pool();
    for op in ops {
        let parts: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
        let change = match op {
            // Undo reaches back through the sheet's own placements, so it can empty the sheet.
            Op::Label { .. } | Op::Move { .. } if parts.is_empty() => None,
            Op::Label { part, pin, text } => {
                let id = parts[part % parts.len()];
                let pins = doc.pins(id).unwrap().to_vec();
                let text = pool[text % pool.len()];
                if text.is_empty() {
                    None
                } else {
                    doc.apply(Command::AddLabel(Label {
                        at: pins[pin % pins.len()],
                        text: Arc::from(text),
                    }))
                    .ok()
                }
            }
            Op::DeleteLabel { pick } => {
                let labels: Vec<ItemId> = doc.labels().map(|(id, _)| ItemId::Label(id)).collect();
                if labels.is_empty() {
                    None
                } else {
                    doc.apply(Command::Delete {
                        items: vec![labels[pick % labels.len()]],
                        with_wires: false,
                    })
                    .ok()
                }
            }
            Op::Move { part, dx } => {
                let id = parts[part % parts.len()];
                if dx == 0 {
                    None
                } else {
                    doc.apply(Command::Move {
                        follow: omnia_doc::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                        items: vec![ItemId::Part(id)],
                        delta: pt(dx, 0),
                    })
                    .ok()
                }
            }
            Op::Undo => doc.undo(),
            Op::Redo => doc.redo(),
        };
        let Some(change) = change else { continue };
        circuit.update(&doc, &symbols, &change);
        let incremental = tier2(&mut circuit, &doc, &symbols);
        let mut fresh = Circuit::build(&doc, &symbols);
        let rebuilt = tier2(&mut fresh, &doc, &symbols);
        prop_assert_eq!(incremental, rebuilt);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// `CINV2`: after every edit, the incrementally updated circuit gives the same tier 2
    /// findings as a rebuild, including after undo and redo.
    #[test]
    fn cinv2_tier2_incremental_update_equals_rebuild(
        specs in spec_strategy(),
        ops in op_strategy(),
    ) {
        check_incremental_equals_rebuild(&specs, ops)?;
    }
}

/// `CINV2` regression: undoing every placement leaves no part to label or move. The property
/// test used to divide by zero here.
#[test]
fn cinv2_edits_after_undo_empties_the_sheet() {
    let specs = [spec(Kind::R, &["0", "0"]), spec(Kind::R, &["", ""])];
    let mut ops = vec![Op::Undo; 4];
    ops.push(Op::Label {
        part: 0,
        pin: 0,
        text: 0,
    });
    ops.push(Op::Move { part: 0, dx: 1 });
    ops.extend(vec![Op::Redo; 4]);
    ops.push(Op::Move { part: 0, dx: 1 });
    check_incremental_equals_rebuild(&specs, ops).unwrap();
}
