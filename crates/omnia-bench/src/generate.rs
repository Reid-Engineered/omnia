//! Deterministic test sheets. SplitMix64 is specified here so seeds survive dependency updates.

use omnia_doc::{
    Command, Doc, EmbeddedPartDef, Label, Orient, PIN_LATTICE_NM, Params, Part, PlaceDef, Pt,
    SymbolId, Wire, part_def::validate,
};
use omnia_parts::Catalog;
use omnia_symbols::SymbolLibrary;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Fixed list of the six original built-in symbols in their original `SymbolId` order (`PD11`).
///
/// Existing stress sheets back certified reference budgets and must remain item-for-item
/// identical when new symbols are added to `omnia-symbols`; a workload that exercises new
/// symbols uses a new [`StressSheet`] variant.
const STRESS_SYMBOLS: [SymbolId; 6] = [
    SymbolId(0),
    SymbolId(1),
    SymbolId(2),
    SymbolId(3),
    SymbolId(4),
    SymbolId(5),
];

/// Number of unique embedded definitions placed on [`StressSheet::Embedded10k`] (`PB4`, `P2.5`).
pub const EMBEDDED_10K_DEF_COUNT: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StressSheet {
    Parts100,
    Parts1k,
    Parts10k,
    Embedded10k,
    Modelled1k,
    Modelled10k,
    DenseWiring,
    TextHeavy,
}

impl StressSheet {
    pub const ALL: [Self; 8] = [
        Self::Parts100,
        Self::Parts1k,
        Self::Parts10k,
        Self::Embedded10k,
        Self::Modelled1k,
        Self::Modelled10k,
        Self::DenseWiring,
        Self::TextHeavy,
    ];

    /// Number of parts and axis-aligned wire segments in this workload.
    pub const fn counts(self) -> (usize, usize) {
        match self {
            Self::Parts100 => (100, 200),
            Self::Parts1k | Self::Modelled1k | Self::TextHeavy => (1_000, 2_000),
            Self::Parts10k | Self::Embedded10k | Self::Modelled10k => (10_000, 20_000),
            Self::DenseWiring => (1_000, 12_000),
        }
    }
}

/// The `Embedded10k` fixture and its matching unmodelled baseline (`PB4`, `PB5`, `P2.5`).
///
/// Both sheets carry the same parts, designators, value text, wires, labels and revision, and
/// both have empty undo history (obtained via a `save`/`load` round trip so measurements
/// represent an opened sheet).
pub struct Embedded10kPair {
    pub embedded: Doc,
    pub unmodelled: Doc,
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

/// Generates a bounded, lattice-aligned sheet using the fixed [`STRESS_SYMBOLS`] list and all
/// eight orientations.
/// Each part's first pin is shared by its outgoing wires, providing real junction work.
/// `TextHeavy` has exactly 12,000 designator/value characters (six per field).
/// `Embedded10k` embeds 50 distinct built-in-derived definitions across the 10,000 parts of
/// `Parts10k` (`PB4`, `PB5`, `PD11`, `P2.5`).
pub fn generate(sheet: StressSheet, seed: u64) -> Doc {
    if sheet == StressSheet::Embedded10k {
        return build_embedded_10k(seed, false).0;
    }
    if matches!(sheet, StressSheet::Modelled1k | StressSheet::Modelled10k) {
        return build_modelled(sheet, seed);
    }
    let symbols = SymbolLibrary::builtin();
    let defs: Vec<_> = STRESS_SYMBOLS.iter().map(|&id| symbols.get(id)).collect();
    let (count, wire_count) = sheet.counts();
    let columns = if count == 10_000 {
        100
    } else if count == 100 {
        10
    } else {
        32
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
            // Dense rays are consecutive unit segments, so no endpoint can lie
            // on another segment's interior (INV2), even where rays cross.
            let a = pin
                + Pt {
                    x: delta.x * (j / 4) as i32,
                    y: delta.y * (j / 4) as i32,
                };
            wires.push(Wire { a, b: a + delta });
        }
        let (designator, value) = if sheet == StressSheet::TextHeavy {
            (format!("R{i:05}"), format!("{:06}", rng.next() % 1_000_000))
        } else {
            (format!("U{}", i + 1), format!("{}k", 1 + rng.next() % 999))
        };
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
        .expect("generator geometry fits K1 and INV1")
}

fn primary_default_value(def: &EmbeddedPartDef) -> Arc<str> {
    match def
        .primary_param
        .as_deref()
        .and_then(|name| def.param(name))
    {
        Some(spec) => Arc::from(spec.default.display_text().as_ref()),
        None => Arc::from(""),
    }
}

fn round_trip_clear_history(doc: &Doc) -> Doc {
    let mut bytes = Vec::new();
    doc.save(&mut bytes)
        .expect("generated embedded fixture saves");
    Doc::load(bytes.as_slice()).expect("generated embedded fixture reloads")
}

/// Builds the deterministic `Embedded10k` workload (`PB4`, `PB5`, `P2.5`) through public APIs
/// only, and optionally its matching unmodelled baseline.
fn build_embedded_10k(seed: u64, with_baseline: bool) -> (Doc, Option<Doc>) {
    let base_doc = generate(StressSheet::Parts10k, seed);
    let occurring: BTreeSet<SymbolId> = base_doc.parts().map(|(_, p)| p.symbol).collect();

    // (1) The built-in catalog definitions whose symbol occurred in `Parts10k` when `PB4` and
    // `PB5` were recorded. The list is fixed, so the workload and its recorded numbers stay
    // comparable as the catalog grows (`parts-plan.md` "Stress sheets stay fixed").
    const BASE_PARTS: [&str; 8] = [
        "capacitor",
        "diode-signal",
        "ground",
        "opamp-generic",
        "opamp-gp",
        "opamp-jfet",
        "potentiometer",
        "resistor",
    ];
    let catalog = Catalog::builtin();
    let mut base_defs: Vec<(String, Arc<str>, Arc<EmbeddedPartDef>)> = Vec::new();
    for id in BASE_PARTS {
        let source_id: Arc<str> = format!("omnia:{id}").into();
        let embedded = catalog
            .to_embedded(&source_id)
            .expect("built-in catalog entry embeds");
        assert!(
            occurring.contains(&embedded.symbol),
            "{id} does not occur in Parts10k"
        );
        base_defs.push((id.to_owned(), source_id, embedded));
    }
    base_defs.sort_by(|a, b| a.1.cmp(&b.1));
    assert!(
        !base_defs.is_empty(),
        "built-in catalog must cover symbols occurring in Parts10k"
    );

    // (2) 50 distinct validated variants V[0..50].
    let mut variants: Vec<Arc<EmbeddedPartDef>> = Vec::with_capacity(EMBEDDED_10K_DEF_COUNT);
    for i in 0..EMBEDDED_10K_DEF_COUNT {
        let (base_id, _, base_embedded) = &base_defs[i % base_defs.len()];
        let mut variant = (**base_embedded).clone();
        variant.source_id = Arc::from(format!("bench:{base_id}-{i:02}"));
        variant.description = Arc::from(format!("{} #{i:02}", variant.description));
        variant.content_hash = None;
        validate(&variant).expect("generated benchmark variant passes PD10 validate");
        variants.push(Arc::new(variant));
    }

    struct VariantSlot {
        def: Arc<EmbeddedPartDef>,
        value: Arc<str>,
    }

    let mut by_symbol: BTreeMap<SymbolId, Vec<VariantSlot>> = BTreeMap::new();
    for variant in &variants {
        let value = primary_default_value(variant);
        by_symbol
            .entry(variant.symbol)
            .or_default()
            .push(VariantSlot {
                def: Arc::clone(variant),
                value,
            });
    }

    // (3) Seed wires and labels from `base_doc` via public `Doc::from_items` so all 20,000
    // generated wire segments survive verbatim alongside `Parts10k`, then walk `base_doc`'s parts
    // in id order and apply `PlacePart { def: Embed(V[j]) }` (round-robin per symbol).
    let wires: Vec<Wire> = base_doc.wires().map(|(_, &w)| w).collect();
    let labels: Vec<Label> = base_doc.labels().map(|(_, l)| l.clone()).collect();
    let mut embedded_doc = Doc::from_items(
        std::iter::empty(),
        wires.iter().copied(),
        labels.iter().cloned(),
    )
    .expect("Parts10k wires and labels fit K1");
    let mut unmodelled_doc = with_baseline.then(|| {
        Doc::from_items(std::iter::empty(), wires, labels)
            .expect("Parts10k wires and labels fit K1")
    });
    let mut next_for_symbol: BTreeMap<SymbolId, usize> = BTreeMap::new();

    for (_, part) in base_doc.parts() {
        let list = by_symbol
            .get(&part.symbol)
            .expect("every Parts10k symbol has at least one built-in variant");
        let cursor = next_for_symbol.entry(part.symbol).or_insert(0);
        let slot = &list[*cursor % list.len()];
        *cursor += 1;

        let placed = Part {
            symbol: part.symbol,
            at: part.at,
            orient: part.orient,
            designator: Arc::clone(&part.designator),
            value: Arc::clone(&slot.value),
        };
        embedded_doc
            .apply(Command::PlacePart {
                part: placed.clone(),
                local_pins: slot.def.local_pins.clone(),
                local_bounds: slot.def.local_bounds,
                def: PlaceDef::Embed(Arc::clone(&slot.def)),
                params: Params::new(),
            })
            .expect("embedded PlacePart succeeds");

        if let Some(baseline) = unmodelled_doc.as_mut() {
            baseline
                .apply(Command::PlacePart {
                    part: placed,
                    local_pins: slot.def.local_pins.clone(),
                    local_bounds: slot.def.local_bounds,
                    def: PlaceDef::Unmodelled,
                    params: Params::new(),
                })
                .expect("unmodelled baseline PlacePart succeeds");
        }
    }

    assert_eq!(
        embedded_doc.part_defs().count(),
        EMBEDDED_10K_DEF_COUNT,
        "Embedded10k fixture must embed exactly {EMBEDDED_10K_DEF_COUNT} unique definitions"
    );

    let embedded = round_trip_clear_history(&embedded_doc);
    assert_eq!(embedded.part_defs().count(), EMBEDDED_10K_DEF_COUNT);
    let baseline = unmodelled_doc.as_ref().map(round_trip_clear_history);
    (embedded, baseline)
}

/// Generates the `Embedded10k` workload together with its matching unmodelled baseline (`PB4`,
/// `PB5`, `P2.5`). Both documents have empty undo history so benchmarks measure an opened sheet.
pub fn generate_embedded_10k_pair(seed: u64) -> Embedded10kPair {
    let (embedded, unmodelled) = build_embedded_10k(seed, true);
    Embedded10kPair {
        embedded,
        unmodelled: unmodelled.expect("baseline requested"),
    }
}

/// Builds `Modelled1k` or `Modelled10k` (`SB1`, `SB2`, `S2.3`) strictly through public APIs
/// (`Catalog::place_symbol` and `Doc::apply`), binding every part to a built-in library
/// definition with `15 * PIN_LATTICE_NM` spacing so no neighbour wire touches an op-amp supply
/// pin (`ERC008`) and every sheet clears ERC and lowers to `CircuitIr` + SPICE text.
fn build_modelled(sheet: StressSheet, seed: u64) -> Doc {
    struct SymbolTemplate {
        value: Arc<str>,
        local_pins: Vec<Pt>,
        local_bounds: omnia_doc::Rect,
        def: PlaceDef,
        params: Params,
    }

    let symbols = SymbolLibrary::builtin();
    let catalog = Catalog::builtin();
    let templates: Vec<SymbolTemplate> = STRESS_SYMBOLS
        .iter()
        .map(|&sym_id| {
            match catalog
                .place_symbol(sym_id, Pt::ZERO, Orient::IDENTITY, Arc::from(""), None)
                .expect("built-in stress symbol has a valid default placement")
            {
                Command::PlacePart {
                    part,
                    local_pins,
                    local_bounds,
                    def,
                    params,
                } => {
                    assert!(
                        matches!(def, PlaceDef::Embed(_)),
                        "stress symbol {sym_id:?} must resolve to an embedded library definition"
                    );
                    SymbolTemplate {
                        value: part.value,
                        local_pins,
                        local_bounds,
                        def,
                        params,
                    }
                }
                other => unreachable!("Catalog::place_symbol returned non-PlacePart: {other:?}"),
            }
        })
        .collect();

    let (count, wire_count) = sheet.counts();
    let columns = if count == 10_000 { 100 } else { 32 };
    let rows = count.div_ceil(columns);
    let pitch = 15 * PIN_LATTICE_NM;
    let mut rng = SplitMix64(seed);
    let mut wires = Vec::with_capacity(wire_count);
    let mut placements = Vec::with_capacity(count);

    for i in 0..count {
        let sym_idx = (rng.next() % STRESS_SYMBOLS.len() as u64) as usize;
        let sym_id = STRESS_SYMBOLS[sym_idx];
        let def = symbols.get(sym_id);
        let tmpl = &templates[sym_idx];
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
        placements.push(Command::PlacePart {
            part: Part {
                symbol: sym_id,
                at,
                orient,
                designator: Arc::from(format!("U{}", i + 1)),
                value: Arc::clone(&tmpl.value),
            },
            local_pins: tmpl.local_pins.clone(),
            local_bounds: tmpl.local_bounds,
            def: tmpl.def.clone(),
            params: tmpl.params.clone(),
        });
    }

    let mut doc = Doc::from_items(std::iter::empty(), wires, std::iter::empty::<Label>())
        .expect("modelled sheet wires fit K1");
    for cmd in placements {
        doc.apply(cmd).expect("modelled PlacePart succeeds");
    }
    round_trip_clear_history(&doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use omnia_doc::{PartId, Rect, SHEET_LIMIT_NM, WireId};
    use std::{collections::HashMap, time::Instant};

    #[test]
    fn embedded_10k_fixture_invariants_and_byte_identity() {
        use omnia_doc::EmbeddedSimBinding;

        let pair_a = generate_embedded_10k_pair(crate::scene::STRESS_SEED);
        let pair_b = generate_embedded_10k_pair(crate::scene::STRESS_SEED);

        assert_eq!(pair_a.embedded.parts().count(), 10_000);
        assert_eq!(pair_a.embedded.wires().count(), 20_000);
        assert_eq!(pair_a.embedded.part_defs().count(), EMBEDDED_10K_DEF_COUNT);
        assert!(!pair_a.embedded.can_undo());
        assert!(!pair_a.embedded.can_redo());

        assert_eq!(pair_a.unmodelled.parts().count(), 10_000);
        assert_eq!(pair_a.unmodelled.wires().count(), 20_000);
        assert!(!pair_a.unmodelled.can_undo());
        assert!(!pair_a.unmodelled.can_redo());
        assert_eq!(pair_a.embedded.revision(), pair_a.unmodelled.revision());

        // Same parts (designator, value, geometry) and wires across embedded and baseline.
        for ((id_e, part_e), (id_u, part_u)) in
            pair_a.embedded.parts().zip(pair_a.unmodelled.parts())
        {
            assert_eq!(id_e, id_u);
            assert_eq!(part_e, part_u);
        }
        for ((id_e, wire_e), (id_u, wire_u)) in
            pair_a.embedded.wires().zip(pair_a.unmodelled.wires())
        {
            assert_eq!(id_e, id_u);
            assert_eq!(wire_e, wire_u);
        }

        // The 50 definitions are the eight recorded base parts in turn, whatever the catalog holds
        // today. The stress-sheet fingerprints cover geometry and values, not definitions.
        let base = [
            "capacitor",
            "diode-signal",
            "ground",
            "opamp-generic",
            "opamp-gp",
            "opamp-jfet",
            "potentiometer",
            "resistor",
        ];
        let mut expected: Vec<String> = (0..EMBEDDED_10K_DEF_COUNT)
            .map(|i| format!("bench:{}-{i:02}", base[i % base.len()]))
            .collect();
        let mut actual: Vec<String> = pair_a
            .embedded
            .part_defs()
            .map(|(_, def)| def.source_id.to_string())
            .collect();
        expected.sort();
        actual.sort();
        assert_eq!(actual, expected);

        // Mix of primitives, `.model` (diode-signal) and `.subckt` (opamp-generic).
        let mut primitives = 0usize;
        let mut models = 0usize;
        let mut subckts = 0usize;
        for (_, def) in pair_a.embedded.part_defs() {
            assert!(def.source_id.starts_with("bench:"));
            assert_eq!(def.content_hash, None);
            match &def.sim {
                EmbeddedSimBinding::Primitive { .. } => primitives += 1,
                EmbeddedSimBinding::Model { .. } => models += 1,
                EmbeddedSimBinding::Subckt { .. } => subckts += 1,
                EmbeddedSimBinding::None => panic!("unexpected unmodelled def in Embedded10k"),
            }
        }
        assert!(primitives > 0 && models > 0 && subckts > 0);
        assert_eq!(primitives + models + subckts, EMBEDDED_10K_DEF_COUNT);

        // Saves byte-identical across two runs (`PINV4`, `P2.5`).
        let mut bytes_a = Vec::new();
        let mut bytes_b = Vec::new();
        pair_a.embedded.save(&mut bytes_a).unwrap();
        pair_b.embedded.save(&mut bytes_b).unwrap();
        assert_eq!(bytes_a, bytes_b);

        let mut base_a = Vec::new();
        let mut base_b = Vec::new();
        pair_a.unmodelled.save(&mut base_a).unwrap();
        pair_b.unmodelled.save(&mut base_b).unwrap();
        assert_eq!(base_a, base_b);

        // `generate(StressSheet::Embedded10k, seed)` matches the pair's embedded doc.
        assert_eq!(
            generate(StressSheet::Embedded10k, crate::scene::STRESS_SEED),
            pair_a.embedded
        );
    }

    #[test]
    fn deterministic_counts_round_trip_and_invariants() {
        let symbols = SymbolLibrary::builtin();
        for sheet in StressSheet::ALL {
            for seed in [0, 42, u64::MAX] {
                let doc = generate(sheet, seed);
                assert_eq!(doc, generate(sheet, seed));
                assert_ne!(doc, generate(sheet, seed.wrapping_add(1)));
                let mut bytes = Vec::new();
                doc.save(&mut bytes).unwrap();
                assert_eq!(doc, Doc::load(bytes.as_slice()).unwrap());
                let (parts, wires) = sheet.counts();
                assert!(doc.part(PartId(parts as u32)).is_none());
                assert!(doc.wire(WireId(wires as u32)).is_none());
                let mut incidence = HashMap::<Pt, usize>::new();
                let mut characters = 0;
                for i in 0..parts {
                    let p = doc.part(PartId(i as u32)).unwrap();
                    characters += p.designator.len() + p.value.len();
                    for pin in symbols.get(p.symbol).pins {
                        let at = p.at + p.orient.apply(pin.at);
                        assert!(at.is_in_bounds());
                        assert_eq!((at.x % PIN_LATTICE_NM, at.y % PIN_LATTICE_NM), (0, 0));
                        *incidence.entry(at).or_default() += 1;
                    }
                }
                if sheet == StressSheet::TextHeavy {
                    assert_eq!(characters, 12_000);
                }
                for i in 0..wires {
                    let w = doc.wire(WireId(i as u32)).unwrap();
                    assert_ne!(w.a, w.b);
                    assert_eq!(w.a.manhattan_distance(w.b), i64::from(PIN_LATTICE_NM));
                    assert!(w.a.x == w.b.x || w.a.y == w.b.y);
                    for at in [w.a, w.b] {
                        assert!(at.is_in_bounds());
                        assert_eq!((at.x % PIN_LATTICE_NM, at.y % PIN_LATTICE_NM), (0, 0));
                        *incidence.entry(at).or_default() += 1;
                    }
                }
                let mut expected: Vec<_> = incidence
                    .into_iter()
                    .filter_map(|(p, n)| (n >= 3).then_some(p))
                    .collect();
                let mut dots = Vec::new();
                doc.junctions(
                    Rect::from_points(
                        Pt {
                            x: -SHEET_LIMIT_NM,
                            y: -SHEET_LIMIT_NM,
                        },
                        Pt {
                            x: SHEET_LIMIT_NM,
                            y: SHEET_LIMIT_NM,
                        },
                    )
                    .unwrap(),
                    &mut dots,
                );
                expected.sort_by_key(|p| (p.x, p.y));
                dots.sort_by_key(|p| (p.x, p.y));
                assert_eq!(dots, expected);
            }
        }
    }

    /// 64-bit FNV-1a over a generated sheet's items, independent of file format (`PD11`, `P1.4`):
    /// every part's id, symbol id, position, orientation, stored world pin coordinates, local
    /// bounds, designator and value; every wire; every label.
    fn fingerprint(doc: &Doc) -> u64 {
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

    #[test]
    fn modelled_sheets_bound_to_builtin_defs_clear_erc_and_lower() {
        use omnia_circuit::Circuit;
        use omnia_doc::EmbeddedSimBinding;
        use omnia_sim::{Analysis, CircuitIr, SolverOptions, blocks_run, emit_netlist, run_erc};

        let symbols = SymbolLibrary::builtin();
        for sheet in [StressSheet::Modelled1k, StressSheet::Modelled10k] {
            let (expected_parts, expected_wires) = sheet.counts();
            for seed in [42_u64, 0] {
                let doc = generate(sheet, seed);
                assert_eq!(doc.parts().count(), expected_parts);
                assert_eq!(doc.wires().count(), expected_wires);
                assert!(!doc.can_undo());
                assert!(!doc.can_redo());

                let mut primitives = 0usize;
                let mut models = 0usize;
                let mut subckts = 0usize;
                for (pid, _) in doc.parts() {
                    let def_id = doc.part_def_id(pid).expect("every part has embedded def");
                    let def = doc.part_def(def_id).expect("def exists in table");
                    assert!(
                        def.source_id.starts_with("omnia:"),
                        "expected built-in source_id, got {}",
                        def.source_id
                    );
                    assert!(def.content_hash.is_some(), "expected built-in PK5 hash");
                    match &def.sim {
                        EmbeddedSimBinding::Primitive { .. } => primitives += 1,
                        EmbeddedSimBinding::Model { .. } => models += 1,
                        EmbeddedSimBinding::Subckt { .. } => subckts += 1,
                        EmbeddedSimBinding::None => {
                            panic!("unexpected unmodelled part {pid:?} in {sheet:?}")
                        }
                    }
                }
                assert!(primitives > 0 && models > 0 && subckts > 0);

                let circuit = Circuit::build(&doc, &symbols);
                let bindings = circuit.bindings(&doc).expect("fresh bindings");
                let diags = run_erc(&doc, &bindings).expect("fresh ERC");
                assert!(
                    !blocks_run(&diags),
                    "{sheet:?} seed={seed} has blocking ERC errors: {:?}",
                    diags
                        .iter()
                        .filter(|d| d.severity.blocks_run())
                        .collect::<Vec<_>>()
                );
                let (ir, _sm) = CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[])
                    .expect("modelled sheet lowers cleanly");
                let netlist =
                    emit_netlist(&ir, &SolverOptions::INTERACTIVE).expect("netlist emits cleanly");
                assert!(!netlist.is_empty());
            }
        }
    }

    #[test]
    fn stress_sheet_fingerprints_stay_fixed_across_symbol_additions() {
        // Expected 64-bit FNV-1a fingerprints: the original five stress sheets were computed on
        // `main` before adding new symbols to `crates/omnia-symbols/pins.toml` (PD11, P1.4), and
        // `Embedded10k` was recorded when added in `P2.5`. `Modelled1k` and `Modelled10k` were
        // recorded when added in `S2.3`.
        const EXPECTED: [(StressSheet, u64, u64); 16] = [
            (StressSheet::Parts100, 42, 0x30a1_33dc_d049_3e6c),
            (StressSheet::Parts100, 0, 0xd5fe_6d0d_75ee_ae8f),
            (StressSheet::Parts1k, 42, 0xf5c4_aef3_7200_22c0),
            (StressSheet::Parts1k, 0, 0x2d65_1bd0_9c9e_1f7e),
            (StressSheet::Parts10k, 42, 0x8e2c_84ae_42a7_d2b6),
            (StressSheet::Parts10k, 0, 0xe083_fb50_1369_ea9f),
            (StressSheet::Embedded10k, 42, 0xeffa_39cf_91a2_3590),
            (StressSheet::Embedded10k, 0, 0x46df_b4fe_ec81_8de4),
            (StressSheet::Modelled1k, 42, 0xe878_47da_68e0_a2b5),
            (StressSheet::Modelled1k, 0, 0xe479_d4d2_da76_e255),
            (StressSheet::Modelled10k, 42, 0xfb49_80a4_6cbb_8cf7),
            (StressSheet::Modelled10k, 0, 0x0523_3da8_2b61_995e),
            (StressSheet::DenseWiring, 42, 0x103a_ab79_5b4e_ba2b),
            (StressSheet::DenseWiring, 0, 0x9498_8e48_0e27_6044),
            (StressSheet::TextHeavy, 42, 0x8438_4af0_5621_420e),
            (StressSheet::TextHeavy, 0, 0x1675_8688_e412_6abe),
        ];

        for sheet in StressSheet::ALL {
            assert!(
                EXPECTED
                    .iter()
                    .any(|&(s, seed, _)| s == sheet && seed == crate::scene::STRESS_SEED),
                "missing baseline fingerprint for {sheet:?} at STRESS_SEED"
            );
        }
        for (sheet, seed, expected) in EXPECTED {
            let actual = fingerprint(&generate(sheet, seed));
            assert_eq!(
                actual, expected,
                "stress sheet {sheet:?} (seed {seed}) changed: got {actual:#018x}, expected {expected:#018x}"
            );
        }
    }

    /// Explicit measurement only: timing is recorded with hardware, never a noisy CI gate.
    #[test]
    #[ignore]
    fn measure_10k() {
        for seed in 0..10 {
            let start = Instant::now();
            let doc = generate(StressSheet::Parts10k, seed);
            let elapsed = start.elapsed();
            std::hint::black_box(doc);
            println!("10k seed={seed}: {:.3} ms", elapsed.as_secs_f64() * 1000.0);
        }
    }
}
