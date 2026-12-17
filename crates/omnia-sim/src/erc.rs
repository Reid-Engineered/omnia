//! Deterministic Electrical Rules Check (ERC) engine (`S1.3`, `SD3`, `SD8`, `SD10`, `SB1`,
//! `SK10`, `SQ3`, `SQ8`, `SINV2`, `SINV3`, `STC-erc-01`, `STC-erc-03`, `XD6`, `CD18`).
//!
//! Reads pin-to-net bindings and declared ground evidence strictly from [`omnia_circuit::Bindings`]
//! (`C1.9`, `XD4`) after verifying `(bindings.lineage(), bindings.revision()) == (doc.lineage(),
//! doc.revision())` (`CD18`). Never mutates [`Doc`] (`SINV3`), never iterates over hash maps
//! (`SINV2`), and never emits the retired `ERC007` code (`XD2`).

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
    sync::Arc,
};

use omnia_circuit::{Bindings, BoundNet};
use omnia_doc::{
    Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedSimBinding, FiniteF64, NetId, ParamKind,
    ParamValue, Part, PartId, PinRole, PrimitiveKind, Pt, parse_value,
};
use omnia_symbols::{SymbolClass, SymbolLibrary};

use crate::{
    LowerOptions, MAX_PROBES, MultimeterFunction, ProbeSpec, ProbeTarget, StaleBindings,
    binding::{SupplyStatus, classify_supply_status, fold_ascii_name},
    ir::{NetIdLookup, validate_pin_current_target},
};

/// Severity level of an ERC diagnostic (`SD8`).
///
/// Ordered from most severe to least severe (`Error < Warning < Info`) for deterministic sorting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErcSeverity {
    /// Blocks simulation start (`SD8` Run gate).
    Error,
    /// Permits simulation start; surfaced in status bar and Diagnostics (`SD8`).
    Warning,
    /// Informational diagnostic (`SD8`).
    Info,
}

impl ErcSeverity {
    /// Returns `true` iff this severity blocks simulation start (`SD8`).
    #[inline]
    pub const fn blocks_run(self) -> bool {
        matches!(self, Self::Error)
    }

    /// Lowercase canonical string name for display and serialization.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

impl fmt::Display for ErcSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Registered ERC diagnostic code (`SD8`, `XD9`).
///
/// `ERC007` was retired by `XD2` (`M` is always mega in `PK4`) and is intentionally absent so it
/// can never be constructed or emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErcCode {
    /// Missing reference ground (`SD8`, `SK10`, `SQ3`, `CK4`).
    Erc001,
    /// Duplicate designator (`SD8`, context section 9.4 ASCII case folding).
    Erc002,
    /// Parameter or legacy value parse/validation failure (`SD8`, `PK4`, `PD6`, `PD10`).
    Erc003,
    /// Zero-resistance loop of ideal voltage sources or supply rails (`SD8`, `SD10`).
    Erc004,
    /// Unwired instrument port (S3.2) or headless probe referencing a missing/invalid net (S1.3).
    Erc005,
    /// Floating pin or single-pin net (`PinRole::NoConnect` exempt; `SD8`, `PD5`).
    Erc006,
    /// Model-required supply check (`SD3`, `SD8`, `SQ8`, `PD5`).
    Erc008,
    /// Connected `Component`-class part with no simulation model (`SD3`, `SD8`).
    Erc009,
    /// Conflicting rail voltage across `rail` parts sharing a rail name (`SD8`, `SD10`).
    Erc010,
}

impl ErcCode {
    /// Canonical diagnostic code string (`"ERC001"`..`"ERC010"`, excluding retired `"ERC007"`).
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Erc001 => "ERC001",
            Self::Erc002 => "ERC002",
            Self::Erc003 => "ERC003",
            Self::Erc004 => "ERC004",
            Self::Erc005 => "ERC005",
            Self::Erc006 => "ERC006",
            Self::Erc008 => "ERC008",
            Self::Erc009 => "ERC009",
            Self::Erc010 => "ERC010",
        }
    }
}

impl fmt::Display for ErcCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One deterministic Electrical Rules Check diagnostic (`SD8`, `SINV2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErcDiagnostic {
    pub severity: ErcSeverity,
    pub code: ErcCode,
    /// Schematic parts attributed to this diagnostic, in deterministic geometry/id order.
    /// Empty for sheet-wide (`ERC001`) and headless-probe (`ERC005`, `STC-erc-03`) diagnostics.
    pub parts: Vec<PartId>,
    /// Stored pin index when attributed to a specific pin (`ERC006`, instrument-port `ERC005`).
    pub pin: Option<u32>,
    /// Schematic nets attributed to this diagnostic, in deterministic order.
    pub nets: Vec<NetId>,
    /// Headless probe name when attributed to a [`ProbeSpec`] (`ERC005`, `STC-erc-03`).
    pub probe: Option<String>,
    /// Missing or invalid net name requested by a headless [`ProbeSpec`] (`ERC005`, `STC-erc-03`).
    pub requested_net: Option<String>,
    /// Human-readable diagnostic message (never embeds raw arena ids for `run_erc`, `SINV2`).
    pub message: String,
    /// Optional actionable fix hint (e.g., `ERC001` `GND` hint, `ERC009` replacement hint).
    pub hint: Option<String>,
}

/// Returns `true` iff any diagnostic in `diagnostics` has [`ErcSeverity::Error`] (`SD8` Run gate).
#[inline]
pub fn blocks_run(diagnostics: &[ErcDiagnostic]) -> bool {
    diagnostics.iter().any(|d| d.severity.blocks_run())
}

/// Context section 9.4 blank-designator predicate (`XD6`): empty or contains only ASCII spaces
/// (`' '`) and horizontal tabs (`'\t'`).
#[inline]
fn is_blank_designator(designator: &str) -> bool {
    designator.bytes().all(|b| b == b' ' || b == b'\t')
}

/// Context section 9.4 `ground.name_only` predicate (`XD6`, `SD8`): ASCII case-folded label text
/// matching a common ground name without declared ground evidence.
#[inline]
fn is_ground_like_label(text: &str) -> bool {
    matches!(
        fold_ascii_name(text).as_str(),
        "gnd" | "agnd" | "dgnd" | "pgnd" | "vss"
    )
}

/// Verifies that `bindings` matches `doc`'s exact `(lineage, revision)` state (`CD18`, `SD8`).
fn check_bindings_fresh(doc: &Doc, bindings: &Bindings<'_>) -> Result<(), StaleBindings> {
    if bindings.lineage() != doc.lineage() || bindings.revision() != doc.revision() {
        return Err(StaleBindings {
            bindings_lineage: bindings.lineage(),
            bindings_revision: bindings.revision(),
            doc_lineage: doc.lineage(),
            doc_revision: doc.revision(),
        });
    }
    Ok(())
}

/// Runs deterministic document Electrical Rules Checks on `doc` using its state-matched
/// `bindings` (`SD8`, `SINV2`, `SINV3`, `CD18`), with every multimeter defaulting to
/// [`MultimeterFunction::Voltage`].
///
/// Covers `ERC001`–`ERC004`, `ERC006`, `ERC008`, `ERC009`, and `ERC010` (never emitting retired
/// `ERC007`). Headless probe validation (`ERC005`, `STC-erc-03`) lives in [`validate_probes`];
/// this function reports on-sheet instrument-port `ERC005` (`STC-erc-02`).
pub fn run_erc(doc: &Doc, bindings: &Bindings<'_>) -> Result<Vec<ErcDiagnostic>, StaleBindings> {
    run_erc_with_options(doc, bindings, &LowerOptions::default())
}

/// Runs deterministic document Electrical Rules Checks using per-run [`LowerOptions`] (`SD8`,
/// `SD10`, `SINV2`, `SINV3`, `CD18`).
pub fn run_erc_with_options(
    doc: &Doc,
    bindings: &Bindings<'_>,
    options: &LowerOptions,
) -> Result<Vec<ErcDiagnostic>, StaleBindings> {
    check_bindings_fresh(doc, bindings)?;

    let symbols = SymbolLibrary::builtin();
    let mut bound_nets_cache: Option<Vec<BoundNet<'_>>> = None;

    let mut entries: Vec<(DiagSortMeta, Option<ErcDiagnostic>)> = Vec::new();
    let mut wire_buf: Vec<omnia_doc::WireId> = Vec::new();

    // ---- Shared per-sheet state ----
    let mut has_non_ground_part = false;
    let mut has_instrument_part = false;
    let mut has_declared_ground = false;
    let mut total_ground_pins: usize = 0;

    for bnet in bindings.nets() {
        if bnet.is_ground_reference() {
            has_declared_ground = true;
            total_ground_pins += bnet.pins.len();
        }
    }

    // Collect parts for ERC002 (zero-allocation flat Vec sorted by ASCII-folded designator),
    // supply rails for ERC010/ERC004, and ideal voltage-source parts for ERC004.
    let part_hint = doc.parts().size_hint().0;
    let mut non_blank_designators: Vec<(PartId, &str)> = Vec::with_capacity(part_hint);
    let mut rail_groups: BTreeMap<String, Vec<RailEntry>> = BTreeMap::new();
    let mut vsource_parts: Vec<PartId> = Vec::new();
    let mut ammeter_parts: Vec<PartId> = Vec::new();
    let mut ohmmeter_parts: Vec<PartId> = Vec::new();
    let mut net_id_to_idx: Option<NetIdLookup> = None;

    // Cache default-parameter validation per PartDefId so thousands of parts sharing a built-in
    // definition with no per-part overrides validate defaults once rather than per part.
    let mut def_default_ok: Vec<Option<bool>> = Vec::new();

    for (part_id, part) in doc.parts() {
        let sym = symbols.try_get(part.symbol);
        let sym_class = sym.map_or(SymbolClass::Component, |s| s.class);
        let sym_name = sym.map(|s| s.name);
        if sym_class != SymbolClass::Ground {
            has_non_ground_part = true;
        }
        if sym_class == SymbolClass::Instrument {
            has_instrument_part = true;
        }

        // ERC002 grouping: ASCII case folding only, blank designators excluded (context §9.4).
        if !is_blank_designator(&part.designator) {
            non_blank_designators.push((part_id, part.designator.as_ref()));
        }

        // ERC009: definitions that lowering cannot read (SD8, mirroring `CircuitIr::lower`).
        if sym.is_none() {
            emit_erc009(
                &mut entries,
                part_id,
                part,
                None,
                "uses a symbol that is not in the library",
            );
            continue;
        }
        let Some(def_id) = doc.part_def_id(part_id) else {
            emit_erc009(
                &mut entries,
                part_id,
                part,
                sym_name,
                "is missing its embedded part definition",
            );
            continue;
        };
        let Some(def) = doc.part_def(def_id) else {
            emit_erc009(
                &mut entries,
                part_id,
                part,
                sym_name,
                "is missing its embedded part definition",
            );
            continue;
        };

        // `Instrument` and `Probe` parts are lowered by class, not by binding (SD10).
        let lowered_by_binding = !matches!(sym_class, SymbolClass::Instrument | SymbolClass::Probe);
        if lowered_by_binding && let Some(reason) = primitive_arity_fault(&def.sim) {
            emit_erc009(&mut entries, part_id, part, sym_name, &reason);
            continue;
        }

        // ERC003: fast path when a modelled non-rail part has no overrides and its definition's
        // default parameters have already passed all spec and simulator-required checks.
        let has_overrides = doc.part_params(part_id).is_some_and(|p| !p.is_empty());
        let can_use_def_cache = !has_overrides
            && def.sim != EmbeddedSimBinding::None
            && !matches!(
                def.sim,
                EmbeddedSimBinding::Primitive {
                    kind: PrimitiveKind::Rail,
                    ..
                }
            );
        let skip_erc003 = if can_use_def_cache {
            let idx = def_id.0 as usize;
            if idx >= def_default_ok.len() {
                def_default_ok.resize(idx + 1, None);
            }
            match def_default_ok[idx] {
                Some(ok) => ok,
                None => {
                    let ok = def_defaults_valid_for_erc003(def);
                    def_default_ok[idx] = Some(ok);
                    ok
                }
            }
        } else {
            false
        };
        let mm_fn = if sym_class == SymbolClass::Instrument
            && sym_name == Some("Instrument-Omnia-XMM")
            && def.pins.len() == 2
        {
            options.multimeter_function(part_id)
        } else {
            MultimeterFunction::Voltage
        };
        if sym_class == SymbolClass::Instrument {
            match mm_fn {
                MultimeterFunction::Voltage => {}
                MultimeterFunction::Current => ammeter_parts.push(part_id),
                MultimeterFunction::Resistance => ohmmeter_parts.push(part_id),
            }
        }

        if !skip_erc003 {
            check_erc003_for_part(doc, part_id, part, def, sym, mm_fn, &mut entries);
        }

        // ERC009: binding None on a connected Component-class part, or on any PowerRail-class
        // part, which lowering refuses whether or not it is connected (SD3, SD8, SD10).
        if def.sim == EmbeddedSimBinding::None
            && (sym_class == SymbolClass::PowerRail
                || (sym_class == SymbolClass::Component
                    && part_has_connected_pin(doc, bindings, part_id, &mut wire_buf)))
        {
            emit_erc009(
                &mut entries,
                part_id,
                part,
                sym_name,
                "has no simulation model",
            );
        }

        // ERC008: model-required supply check via shared SD3/SQ8 predicate.
        if def.sim.supply().is_some() {
            check_erc008_for_part(bindings, part_id, part, sym_name, def, &mut entries);
        }

        // Collect ideal voltage-source parts and supply rails for ERC010 / ERC004.
        if let EmbeddedSimBinding::Primitive { kind, terminals } = &def.sim {
            match kind {
                PrimitiveKind::Rail if terminals.len() == 1 && !part.value.trim().is_empty() => {
                    if let Some(bnet) = bindings.net_of_pin(part_id, u32::from(terminals[0])) {
                        let bound_nets =
                            bound_nets_cache.get_or_insert_with(|| bindings.nets().collect());
                        let lut =
                            net_id_to_idx.get_or_insert_with(|| NetIdLookup::build(bound_nets));
                        if let Some(net_idx) = lut.get(bnet.net) {
                            let dc = match doc.resolved_param(part_id, "dc") {
                                Some(ParamValue::Real { value, .. }) => Some(*value),
                                _ => None,
                            };
                            let folded = fold_ascii_name(&part.value);
                            rail_groups.entry(folded).or_default().push(RailEntry {
                                part_id,
                                net_id: bnet.net,
                                net_idx,
                                dc,
                                display_name: Arc::clone(&part.value),
                                sort_key: part_content_key(part_id, part),
                                at: part.at,
                            });
                        }
                    }
                }
                PrimitiveKind::VSource if terminals.len() == 2 => vsource_parts.push(part_id),
                PrimitiveKind::Vcvs | PrimitiveKind::Cccs | PrimitiveKind::Ccvs
                    if terminals.len() == 4 =>
                {
                    vsource_parts.push(part_id);
                }
                _ => {}
            }
        }
    }

    // ---- ERC001: Missing reference ground (SD8, SK10, SQ3, CK4) ----
    if has_non_ground_part && !has_declared_ground {
        #[derive(PartialEq, Eq, PartialOrd, Ord)]
        struct GndLikeHit {
            y: i32,
            x: i32,
            text: String,
            net_raw: u32,
        }
        let mut gnd_like_nets: Vec<GndLikeHit> = Vec::new();
        for bnet in bindings.nets() {
            for &label_id in bnet.labels {
                if let Some(label) = doc.label(label_id)
                    && is_ground_like_label(&label.text)
                {
                    gnd_like_nets.push(GndLikeHit {
                        y: label.at.y,
                        x: label.at.x,
                        text: label.text.to_string(),
                        net_raw: bnet.net.0,
                    });
                }
            }
        }
        gnd_like_nets.sort();

        let mut hint_nets: Vec<NetId> = Vec::new();
        let mut seen_nets: BTreeSet<NetId> = BTreeSet::new();
        let mut hint_labels: Vec<String> = Vec::new();
        let mut seen_labels: BTreeSet<String> = BTreeSet::new();
        let mut first_geom: Option<(i32, i32)> = None;

        for hit in gnd_like_nets {
            if first_geom.is_none() {
                first_geom = Some((hit.y, hit.x));
            }
            let net_id = NetId(hit.net_raw);
            if seen_nets.insert(net_id) {
                hint_nets.push(net_id);
            }
            if seen_labels.insert(hit.text.clone()) {
                hint_labels.push(hit.text);
            }
        }

        let hint = if hint_labels.is_empty() {
            None
        } else {
            let quoted: Vec<String> = hint_labels.iter().map(|s| format!("\"{s}\"")).collect();
            Some(format!(
                "Net label {} does not set reference ground; label it \"0\" or place a Ground symbol.",
                quoted.join(", ")
            ))
        };

        let item_id = hint_nets.first().map_or((2, 0), |n| (1, n.0));
        push_diag(
            &mut entries,
            first_geom,
            item_id,
            ErcDiagnostic {
                severity: ErcSeverity::Error,
                code: ErcCode::Erc001,
                parts: Vec::new(),
                pin: None,
                nets: hint_nets,
                probe: None,
                requested_net: None,
                message: "Circuit has no reference ground (no Ground symbol or net labelled \"0\")"
                    .to_owned(),
                hint,
            },
        );
    }

    // ---- ERC002: Duplicate designators (SD8, context §9.4) ----
    let mut des_any_nul = false;
    let mut des_order: Vec<(u64, u32)> = non_blank_designators
        .iter()
        .enumerate()
        .map(|(idx, &(_, des))| {
            let (packed, has_nul) = pack_ascii_lower8(des);
            if has_nul {
                des_any_nul = true;
            }
            (packed, idx as u32)
        })
        .collect();
    if des_any_nul {
        des_order.sort_unstable_by(|a, b| {
            cmp_ascii_folded(
                non_blank_designators[a.1 as usize].1,
                non_blank_designators[b.1 as usize].1,
            )
        });
    } else {
        des_order.sort_unstable_by_key(|&(k, _)| k);
        let mut tie_start = 0usize;
        while tie_start < des_order.len() {
            let k = des_order[tie_start].0;
            let mut tie_end = tie_start + 1;
            while tie_end < des_order.len() && des_order[tie_end].0 == k {
                tie_end += 1;
            }
            if tie_end - tie_start > 1 {
                des_order[tie_start..tie_end].sort_unstable_by(|a, b| {
                    cmp_ascii_folded(
                        non_blank_designators[a.1 as usize].1,
                        non_blank_designators[b.1 as usize].1,
                    )
                });
            }
            tie_start = tie_end;
        }
    }
    let mut run_start = 0usize;
    while run_start < des_order.len() {
        let head_des = non_blank_designators[des_order[run_start].1 as usize].1;
        let mut run_end = run_start + 1;
        while run_end < des_order.len()
            && head_des.eq_ignore_ascii_case(non_blank_designators[des_order[run_end].1 as usize].1)
        {
            run_end += 1;
        }
        if run_end - run_start > 1 {
            let mut members: Vec<(PartContentKey, PartId)> = des_order[run_start..run_end]
                .iter()
                .map(|&(_, idx)| {
                    let pid = non_blank_designators[idx as usize].0;
                    let part = doc.part(pid).expect("live part exists");
                    (part_content_key(pid, part), pid)
                })
                .collect();
            members.sort_by(|a, b| a.0.cmp(&b.0));
            let first_pid = members[0].1;
            let first_part = doc.part(first_pid).expect("live part exists");
            let parts: Vec<PartId> = members.iter().map(|(_, pid)| *pid).collect();
            push_diag(
                &mut entries,
                Some((first_part.at.y, first_part.at.x)),
                (0, first_pid.0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc002,
                    parts,
                    pin: None,
                    nets: Vec::new(),
                    probe: None,
                    requested_net: None,
                    message: format!(
                        "Duplicate designator \"{}\" ({} parts)",
                        first_part.designator,
                        members.len()
                    ),
                    hint: Some("Assign a unique designator to each component.".to_owned()),
                },
            );
        }
        run_start = run_end;
    }

    // ---- ERC010: Conflicting rail voltages (SD8, SD10) ----
    for members in rail_groups.values_mut() {
        members.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
        let mut distinct_voltages: BTreeSet<FiniteF64> = BTreeSet::new();
        for m in members.iter() {
            if let Some(dc) = m.dc {
                distinct_voltages.insert(dc);
            }
        }
        if distinct_voltages.len() > 1 {
            let first = &members[0];
            let parts: Vec<PartId> = members.iter().map(|m| m.part_id).collect();
            let mut nets: Vec<NetId> = Vec::new();
            let mut seen_nets: BTreeSet<NetId> = BTreeSet::new();
            for m in members.iter() {
                if seen_nets.insert(m.net_id) {
                    nets.push(m.net_id);
                }
            }
            let voltages: Vec<String> = distinct_voltages
                .iter()
                .map(|v| format!("{} V", v.get()))
                .collect();
            push_diag(
                &mut entries,
                Some((first.at.y, first.at.x)),
                (0, first.part_id.0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc010,
                    parts,
                    pin: None,
                    nets,
                    probe: None,
                    requested_net: None,
                    message: format!(
                        "Conflicting voltage on supply rail \"{}\": {}",
                        first.display_name,
                        voltages.join(", ")
                    ),
                    hint: Some(
                        "Use the same `dc` voltage on every rail sharing a name, or rename one rail."
                            .to_owned(),
                    ),
                },
            );
        }
    }

    // ---- ERC004: Zero-resistance loop of ideal voltage sources, supply rails, or ammeters ----
    if !vsource_parts.is_empty() || !rail_groups.is_empty() || !ammeter_parts.is_empty() {
        let bound_nets = bound_nets_cache.get_or_insert_with(|| bindings.nets().collect());
        let lut = net_id_to_idx.get_or_insert_with(|| NetIdLookup::build(bound_nets));
        check_erc004_voltage_source_loops(
            Erc004Input {
                doc,
                symbols: &symbols,
                bindings,
                bound_nets,
                net_id_to_idx: lut,
                rail_groups: &rail_groups,
                vsource_parts: &vsource_parts,
                ammeter_parts: &ammeter_parts,
            },
            &mut entries,
        );
    }

    // ---- ERC005 (ohmmeter energized-circuit guard, SD10) ----
    if !ohmmeter_parts.is_empty() {
        check_ohmmeter_energized_sources(doc, &symbols, bindings, &ohmmeter_parts, &mut entries);
    }

    // ---- ERC005 (on-sheet instrument ports): only scan nets if an instrument is placed ----
    if has_instrument_part {
        for bnet in bindings.nets() {
            if bnet.is_ground_reference()
                || bnet.pins.iter().any(|&(part_id, _)| {
                    doc.part(part_id)
                        .and_then(|part| symbols.try_get(part.symbol))
                        .is_some_and(|symbol| {
                            matches!(
                                symbol.class,
                                SymbolClass::Component | SymbolClass::PowerRail
                            )
                        })
                })
            {
                continue;
            }
            for (part_id, pin) in bnet.pins {
                let Some(part) = doc.part(*part_id) else {
                    continue;
                };
                let Some(symbol) = symbols.try_get(part.symbol) else {
                    continue;
                };
                if symbol.class != SymbolClass::Instrument {
                    continue;
                }
                let port = doc
                    .part_def_id(*part_id)
                    .and_then(|id| doc.part_def(id))
                    .and_then(|definition| definition.pins.get(*pin as usize))
                    .map(|port| port.name.as_ref())
                    .or_else(|| symbol.pins.get(*pin as usize).map(|port| port.number))
                    .unwrap_or("?");
                let position = doc
                    .pins(*part_id)
                    .and_then(|positions| positions.get(*pin as usize))
                    .copied()
                    .unwrap_or(part.at);
                let name = part_display_name(part, Some(symbol.name));
                push_diag(
                    &mut entries,
                    Some((position.y, position.x)),
                    (0, part_id.0),
                    ErcDiagnostic {
                        severity: ErcSeverity::Error,
                        code: ErcCode::Erc005,
                        parts: vec![*part_id],
                        pin: Some(*pin),
                        nets: vec![bnet.net],
                        probe: None,
                        requested_net: None,
                        message: format!("Unconnected port {port} on instrument {name}"),
                        hint: Some("Connect this port to a circuit node.".to_owned()),
                    },
                );
            }
        }
    }

    // ---- ERC006: Floating pin or single-pin net (`no_connect` exempt) ----
    if entries.is_empty() {
        return Ok(collect_sorted_erc006_only(
            doc,
            &symbols,
            bindings,
            total_ground_pins,
        ));
    }
    check_erc006_floating_pins(doc, &symbols, bindings, total_ground_pins, &mut entries);

    // Final deterministic sort by (severity, code, geometry, content tie-breaks, item id).
    Ok(finalize_sorted_diags(entries))
}

/// Validates a run request's headless [`ProbeSpec`] list against `doc` and its state-matched
/// `bindings` (`SD8`, `STC-erc-03`, `CD18`).
///
/// Reports `ERC005` (`ErcSeverity::Error`) for any probe referencing a missing or ambiguous net,
/// naming the probe and requested net with no `PartId` (`parts` empty).
pub fn validate_probes(
    doc: &Doc,
    bindings: &Bindings<'_>,
    probes: &[ProbeSpec],
) -> Result<Vec<ErcDiagnostic>, StaleBindings> {
    validate_probes_with_options(doc, bindings, probes, &LowerOptions::default())
}

/// Validates a run request's headless [`ProbeSpec`] list using per-run [`LowerOptions`] (`SD8`,
/// `SD10`, `STC-erc-03`, `CD18`).
pub fn validate_probes_with_options(
    doc: &Doc,
    bindings: &Bindings<'_>,
    probes: &[ProbeSpec],
    options: &LowerOptions,
) -> Result<Vec<ErcDiagnostic>, StaleBindings> {
    check_bindings_fresh(doc, bindings)?;

    let symbols = SymbolLibrary::builtin();
    let bound_nets: Vec<BoundNet<'_>> = bindings.nets().collect();
    let lookup = ErcProbeLookup::build(doc, bindings, &bound_nets);
    let total_ground_pins: usize = bound_nets
        .iter()
        .filter(|b| b.is_ground_reference())
        .map(|b| b.pins.len())
        .sum();

    let mut entries: Vec<(DiagSortMeta, Option<ErcDiagnostic>)> = Vec::new();
    let mut seen_names: BTreeSet<String> = BTreeSet::new();

    if probes.len() > MAX_PROBES {
        push_diag(
            &mut entries,
            None,
            (2, 0),
            ErcDiagnostic {
                severity: ErcSeverity::Error,
                code: ErcCode::Erc005,
                parts: Vec::new(),
                pin: None,
                nets: Vec::new(),
                probe: None,
                requested_net: None,
                message: format!(
                    "Too many probes requested: {} exceeds maximum of {MAX_PROBES}",
                    probes.len()
                ),
                hint: Some(format!(
                    "Reduce the probe list to at most {MAX_PROBES} channels."
                )),
            },
        );
    }

    for probe in probes {
        if probe.name.trim().is_empty() {
            push_diag(
                &mut entries,
                None,
                (2, 0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc005,
                    parts: Vec::new(),
                    pin: None,
                    nets: Vec::new(),
                    probe: Some(probe.name.clone()),
                    requested_net: None,
                    message: "Probe name must not be empty".to_owned(),
                    hint: Some("Give each probe a non-empty name.".to_owned()),
                },
            );
        } else if !seen_names.insert(fold_ascii_name(&probe.name)) {
            push_diag(
                &mut entries,
                None,
                (2, 0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc005,
                    parts: Vec::new(),
                    pin: None,
                    nets: Vec::new(),
                    probe: Some(probe.name.clone()),
                    requested_net: None,
                    message: format!("Duplicate probe name \"{}\"", probe.name),
                    hint: Some("Use a unique name for each probe channel.".to_owned()),
                },
            );
        }

        let mut check_probe_net_id = |net: NetId| {
            if bindings.net_by_doc_id(net).is_none() {
                push_diag(
                    &mut entries,
                    None,
                    (1, net.0),
                    ErcDiagnostic {
                        severity: ErcSeverity::Error,
                        code: ErcCode::Erc005,
                        parts: Vec::new(),
                        pin: None,
                        nets: vec![net],
                        probe: Some(probe.name.clone()),
                        requested_net: Some(format!("net:{}", net.0)),
                        message: format!(
                            "Probe \"{}\" targets missing net net:{}",
                            probe.name, net.0
                        ),
                        hint: Some("Target a live net in the current schematic.".to_owned()),
                    },
                );
            }
        };

        match &probe.target {
            ProbeTarget::NetVoltage { net } => {
                check_probe_net_name(&lookup, &probe.name, net, &mut entries);
            }
            ProbeTarget::DiffVoltage { pos, neg } => {
                check_probe_net_name(&lookup, &probe.name, pos, &mut entries);
                check_probe_net_name(&lookup, &probe.name, neg, &mut entries);
            }
            ProbeTarget::NetIdVoltage { net } => {
                check_probe_net_id(*net);
            }
            ProbeTarget::DiffNetIdVoltage { pos, neg } => {
                if let Some(net) = *pos {
                    check_probe_net_id(net);
                }
                if let Some(net) = *neg
                    && Some(net) != *pos
                {
                    check_probe_net_id(net);
                }
            }
            ProbeTarget::BranchCurrent { part } => {
                let is_observable = doc
                    .part_def_id(*part)
                    .and_then(|id| doc.part_def(id))
                    .is_some_and(|def| {
                        let primitive_observable = matches!(
                            def.sim,
                            EmbeddedSimBinding::Primitive {
                                kind: PrimitiveKind::VSource
                                    | PrimitiveKind::Rail
                                    | PrimitiveKind::Cccs
                                    | PrimitiveKind::Ccvs,
                                ..
                            }
                        );
                        let ammeter_observable = doc
                            .part(*part)
                            .and_then(|p| symbols.try_get(p.symbol))
                            .is_some_and(|sym| {
                                sym.class == SymbolClass::Instrument
                                    && sym.name == "Instrument-Omnia-XMM"
                                    && def.pins.len() == 2
                                    && options.multimeter_function(*part)
                                        == MultimeterFunction::Current
                            });
                        primitive_observable || ammeter_observable
                    });
                if !is_observable {
                    let target_desc = doc
                        .part(*part)
                        .filter(|p| !is_blank_designator(&p.designator))
                        .map_or_else(|| format!("part:{}", part.0), |p| p.designator.to_string());
                    push_diag(
                        &mut entries,
                        None,
                        (2, 0),
                        ErcDiagnostic {
                            severity: ErcSeverity::Error,
                            code: ErcCode::Erc005,
                            parts: Vec::new(),
                            pin: None,
                            nets: Vec::new(),
                            probe: Some(probe.name.clone()),
                            requested_net: Some(target_desc.clone()),
                            message: format!(
                                "Probe \"{}\" targets \"{}\" which is not a current-observable voltage source",
                                probe.name, target_desc
                            ),
                            hint: Some(
                                "Branch current probes require a live voltage source or supply rail."
                                    .to_owned(),
                            ),
                        },
                    );
                }
            }
            ProbeTarget::PinCurrent { part, pin, .. } => {
                if let Err(fault) = validate_pin_current_target(
                    doc,
                    &symbols,
                    bindings,
                    total_ground_pins,
                    *part,
                    *pin,
                ) {
                    let requested = fault.requested_target(*part, *pin);
                    let (message, hint) = fault.erc_message_and_hint(&probe.name, *part, *pin);
                    push_diag(
                        &mut entries,
                        None,
                        (2, 0),
                        ErcDiagnostic {
                            severity: ErcSeverity::Error,
                            code: ErcCode::Erc005,
                            parts: Vec::new(),
                            pin: None,
                            nets: Vec::new(),
                            probe: Some(probe.name.clone()),
                            requested_net: Some(requested),
                            message,
                            hint: Some(hint),
                        },
                    );
                }
            }
        }
    }

    Ok(finalize_sorted_diags(entries))
}

// ============================================================================
// Deterministic sorting & helper keys
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiagSortMeta {
    geometry: Option<(i32, i32)>,
    item_id: (u8, u32),
}

fn cmp_diag_tie(
    entries: &[(DiagSortMeta, Option<ErcDiagnostic>)],
    idx_a: u32,
    idx_b: u32,
) -> Ordering {
    let (ma, sa) = &entries[idx_a as usize];
    let (mb, sb) = &entries[idx_b as usize];
    let da = sa.as_ref().expect("slot populated");
    let db = sb.as_ref().expect("slot populated");
    da.pin
        .cmp(&db.pin)
        .then_with(|| da.probe.cmp(&db.probe))
        .then_with(|| da.requested_net.cmp(&db.requested_net))
        .then_with(|| da.message.cmp(&db.message))
        .then_with(|| ma.item_id.cmp(&mb.item_id))
        .then_with(|| idx_a.cmp(&idx_b))
}

fn finalize_sorted_diags(
    mut entries: Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
) -> Vec<ErcDiagnostic> {
    if entries.len() <= 1 {
        return entries.into_iter().filter_map(|(_, d)| d).collect();
    }
    // Partition into 3 × 9 = 27 `(severity, code)` buckets in canonical enum order so each bucket
    // sorts compact 16-byte `(packed_yx_u64, idx)` pairs with pure integer comparisons and runs
    // the full tie-breaker only on identical `(y, x)` runs.
    const BUCKETS: usize = 27;
    let mut no_geom: [Vec<u32>; BUCKETS] = std::array::from_fn(|_| Vec::new());
    let mut with_geom: [Vec<(u64, u32)>; BUCKETS] = std::array::from_fn(|_| Vec::new());

    for (idx, (meta, slot)) in entries.iter().enumerate() {
        let diag = slot.as_ref().expect("slot populated");
        let bucket = (diag.severity as usize) * 9 + (diag.code as usize);
        match meta.geometry {
            Some((y, x)) => {
                let yx = (u64::from((y as u32) ^ 0x8000_0000) << 32)
                    | u64::from((x as u32) ^ 0x8000_0000);
                with_geom[bucket].push((yx, idx as u32));
            }
            None => no_geom[bucket].push(idx as u32),
        }
    }

    let mut out = Vec::with_capacity(entries.len());
    for bucket in 0..BUCKETS {
        let ng = &mut no_geom[bucket];
        if ng.len() > 1 {
            ng.sort_unstable_by(|&a, &b| cmp_diag_tie(&entries, a, b));
        }
        for &idx in ng.iter() {
            out.push(entries[idx as usize].1.take().expect("unique index"));
        }

        let wg = &mut with_geom[bucket];
        if wg.len() > 1 {
            wg.sort_unstable_by_key(|&(yx, _)| yx);
            let mut tie_start = 0usize;
            while tie_start < wg.len() {
                let yx = wg[tie_start].0;
                let mut tie_end = tie_start + 1;
                while tie_end < wg.len() && wg[tie_end].0 == yx {
                    tie_end += 1;
                }
                if tie_end - tie_start > 1 {
                    wg[tie_start..tie_end]
                        .sort_unstable_by(|&(_, a), &(_, b)| cmp_diag_tie(&entries, a, b));
                }
                tie_start = tie_end;
            }
        }
        for &(_, idx) in wg.iter() {
            out.push(entries[idx as usize].1.take().expect("unique index"));
        }
    }
    out
}

/// Packs up to 8 ASCII-lowercased bytes of `s` big-endian into a `u64`. Strictly monotonic with
/// `cmp_ascii_folded` whenever those bytes contain no `\0` byte.
#[inline]
fn pack_ascii_lower8(s: &str) -> (u64, bool) {
    let bytes = s.as_bytes();
    let len = bytes.len().min(8);
    let mut acc = 0u64;
    let mut has_nul = false;
    let mut i = 0;
    while i < len {
        let b = bytes[i].to_ascii_lowercase();
        if b == 0 {
            has_nul = true;
        }
        acc |= u64::from(b) << (56 - i * 8);
        i += 1;
    }
    (acc, has_nul)
}

#[inline]
fn cmp_ascii_folded(a: &str, b: &str) -> Ordering {
    a.bytes()
        .map(|byte| byte.to_ascii_lowercase())
        .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PartContentKey {
    y: i32,
    x: i32,
    designator: Arc<str>,
    symbol_raw: u16,
    value: Arc<str>,
    orient_raw: u8,
    part_id_raw: u32,
}

fn part_content_key(part_id: PartId, part: &Part) -> PartContentKey {
    PartContentKey {
        y: part.at.y,
        x: part.at.x,
        designator: Arc::clone(&part.designator),
        symbol_raw: part.symbol.raw(),
        value: Arc::clone(&part.value),
        orient_raw: part.orient.to_raw(),
        part_id_raw: part_id.0,
    }
}

#[inline]
fn push_diag(
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
    geometry: Option<(i32, i32)>,
    item_id: (u8, u32),
    diag: ErcDiagnostic,
) {
    entries.push((DiagSortMeta { geometry, item_id }, Some(diag)));
}

fn push_part_display_name(out: &mut String, part: &Part, sym_name: Option<&str>) {
    if !is_blank_designator(&part.designator) {
        out.push('"');
        out.push_str(&part.designator);
        out.push('"');
    } else if !part.value.trim().is_empty() {
        out.push('"');
        out.push_str(&part.value);
        out.push('"');
    } else if let Some(name) = sym_name {
        out.push('<');
        out.push_str(name);
        out.push('>');
    } else {
        out.push_str("<unnamed part>");
    }
}

fn part_display_name(part: &Part, sym_name: Option<&str>) -> String {
    let mut out = String::with_capacity(16);
    push_part_display_name(&mut out, part, sym_name);
    out
}

/// Pushes one `ERC009` Error naming `part` with the replacement hint (`SD8`).
fn emit_erc009(
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
    part_id: PartId,
    part: &Part,
    sym_name: Option<&str>,
    reason: &str,
) {
    let label = part_display_name(part, sym_name);
    push_diag(
        entries,
        Some((part.at.y, part.at.x)),
        (0, part_id.0),
        ErcDiagnostic {
            severity: ErcSeverity::Error,
            code: ErcCode::Erc009,
            parts: vec![part_id],
            pin: None,
            nets: Vec::new(),
            probe: None,
            requested_net: None,
            message: format!("Part {label} {reason}"),
            hint: Some("Replace this part with a modelled library part.".to_owned()),
        },
    );
}

/// Returns why a primitive binding's terminal list does not match its kind's arity, as
/// lowering refuses it (`PK6`, `PD5`); `ground` terminals are never read by lowering.
fn primitive_arity_fault(sim: &EmbeddedSimBinding) -> Option<String> {
    let EmbeddedSimBinding::Primitive { kind, terminals } = sim else {
        return None;
    };
    if *kind == PrimitiveKind::Ground || terminals.len() == kind.arity() {
        return None;
    }
    Some(format!(
        "has an invalid simulation binding: primitive {kind:?} requires {} terminal(s), got {}",
        kind.arity(),
        terminals.len()
    ))
}

fn part_has_connected_pin(
    doc: &Doc,
    bindings: &Bindings<'_>,
    part_id: PartId,
    wire_buf: &mut Vec<omnia_doc::WireId>,
) -> bool {
    let pin_count = doc.pins(part_id).map_or(0, <[Pt]>::len);
    for pin_idx in 0..pin_count {
        if let Some(bnet) = bindings.net_of_pin(part_id, pin_idx as u32) {
            if bnet.pins.len() > 1 || bnet.is_ground_reference() || !bnet.labels.is_empty() {
                return true;
            }
            doc.net_wires(bnet.net, wire_buf);
            if !wire_buf.is_empty() {
                return true;
            }
        }
    }
    false
}

// ============================================================================
// ERC003: Typed parameter validation & legacy unmodelled PK4 value check
// ============================================================================

/// Validates one resolved typed parameter value against its declared `EmbeddedParamSpec`
/// (`PD6`, `PD10`, `ERC003`).
pub(crate) fn validate_param_against_spec(
    spec: &EmbeddedParamSpec,
    value: &ParamValue,
) -> Result<(), String> {
    match (&spec.kind, value) {
        (ParamKind::Real { unit, min, max }, ParamValue::Real { raw, value: v }) => {
            check_param_text_len(spec, raw)?;
            let parsed = parse_value(raw, unit.as_deref()).map_err(|err| {
                format!(
                    "parameter `{}` value {:?} failed PK4 parse: {err}",
                    spec.name, raw
                )
            })?;
            if parsed != *v {
                return Err(format!(
                    "parameter `{}` raw text {:?} does not match stored value {}",
                    spec.name,
                    raw,
                    v.get()
                ));
            }
            if let Some(lo) = min
                && *v < *lo
            {
                return Err(format!(
                    "parameter `{}` value {} is below minimum {}",
                    spec.name,
                    v.get(),
                    lo.get()
                ));
            }
            if let Some(hi) = max
                && *v > *hi
            {
                return Err(format!(
                    "parameter `{}` value {} exceeds maximum {}",
                    spec.name,
                    v.get(),
                    hi.get()
                ));
            }
            Ok(())
        }
        (ParamKind::Int { min, max }, ParamValue::Int(v)) => {
            if let Some(lo) = min
                && v < lo
            {
                return Err(format!(
                    "parameter `{}` value {v} is below minimum {lo}",
                    spec.name
                ));
            }
            if let Some(hi) = max
                && v > hi
            {
                return Err(format!(
                    "parameter `{}` value {v} exceeds maximum {hi}",
                    spec.name
                ));
            }
            Ok(())
        }
        (ParamKind::Bool, ParamValue::Bool(_)) => Ok(()),
        (ParamKind::Text, ParamValue::Text(text)) => check_param_text_len(spec, text),
        (ParamKind::Enum(variants), ParamValue::Enum(selected)) => {
            if variants.iter().any(|v| v == selected) {
                Ok(())
            } else {
                Err(format!(
                    "parameter `{}` variant {:?} is not declared",
                    spec.name, selected
                ))
            }
        }
        _ => Err(format!(
            "parameter `{}` has wrong value kind {}",
            spec.name,
            value.kind_name()
        )),
    }
}

/// `PK7` string cap shared with `omnia_doc::part_def` (`PD6`).
fn check_param_text_len(spec: &EmbeddedParamSpec, text: &str) -> Result<(), String> {
    let max = omnia_doc::part_def::MAX_PARAM_STRING_BYTES;
    if text.len() > max {
        return Err(format!(
            "parameter `{}` text is {} bytes, longer than {max}",
            spec.name,
            text.len()
        ));
    }
    Ok(())
}

/// Returns the expected `PK4` unit token(s) for a legacy unmodelled numeric-value symbol, or
/// `None` for symbols whose legacy `Part::value` is a non-numeric model/part name (such as a
/// diode, transistor, or op-amp).
fn legacy_numeric_units(symbol_name: &str) -> Option<&'static [Option<&'static str>]> {
    match symbol_name {
        "Resistor-IEEE-Standard" => Some(&[Some("ohm")]),
        "Resistor-IEEE-Potentiometer" => Some(&[Some("ohm"), Some("ratio")]),
        "Capacitor-IEEE-NonPolarized" => Some(&[Some("F")]),
        "Inductor-COM-Air" => Some(&[Some("H")]),
        "Source-COM-DC" | "Source-COM-AC" | "Source-COM-Square" => Some(&[Some("V")]),
        "Source-COM-Current" => Some(&[Some("A")]),
        "Source-Omnia-VCVS" => Some(&[None]),
        "Source-Omnia-VCCS" => Some(&[Some("S"), None]),
        _ => None,
    }
}

/// Returns `true` iff every declared default parameter in `def` passes both `PD6`/`PD10` spec
/// validation and the simulator-required `ERC003` checks for non-rail modelled parts.
///
/// Only called for definitions with `def.sim != EmbeddedSimBinding::None` and non-`Rail` bindings,
/// for parts with no per-part parameter overrides. Returning `false` falls through to
/// `check_erc003_for_part`, which emits the exact diagnostic(s).
fn def_defaults_valid_for_erc003(def: &EmbeddedPartDef) -> bool {
    for spec in &def.params {
        if validate_param_against_spec(spec, &spec.default).is_err() {
            return false;
        }
    }

    let default_param = |name: &str| def.param(name).map(|spec| &spec.default);
    let is_positive = |name: &str| {
        matches!(
            default_param(name),
            Some(ParamValue::Real { value, .. }) if value.get() > 0.0
        )
    };

    match &def.sim {
        EmbeddedSimBinding::None => false,
        EmbeddedSimBinding::Primitive { kind, .. } => match kind {
            PrimitiveKind::Ground => true,
            PrimitiveKind::Rail => false,
            PrimitiveKind::Resistor => is_positive("resistance"),
            PrimitiveKind::Capacitor => is_positive("capacitance"),
            PrimitiveKind::Inductor => is_positive("inductance"),
            PrimitiveKind::Potentiometer => {
                is_positive("resistance")
                    && matches!(
                        default_param("wiper"),
                        Some(ParamValue::Real { value, .. }) if (0.0..=1.0).contains(&value.get())
                    )
            }
            PrimitiveKind::VSource | PrimitiveKind::ISource => {
                if matches!(
                    default_param("ac_mag"),
                    Some(ParamValue::Real { value, .. }) if value.get() < 0.0
                ) {
                    return false;
                }
                match default_param("waveform") {
                    None => true,
                    Some(ParamValue::Enum(v)) => {
                        match v.as_ref() {
                            "dc" => true,
                            "sin" => ["freq", "delay"].iter().all(|name| {
                                !matches!(
                                    default_param(name),
                                    Some(ParamValue::Real { value, .. }) if value.get() < 0.0
                                )
                            }),
                            "pulse" => is_positive("period")
                                && ["delay", "rise", "fall", "width"].iter().all(|name| {
                                    !matches!(
                                        default_param(name),
                                        Some(ParamValue::Real { value, .. }) if value.get() < 0.0
                                    )
                                }),
                            _ => false,
                        }
                    }
                    Some(_) => false,
                }
            }
            PrimitiveKind::Switch => ["ron", "roff"].iter().all(|name| {
                !matches!(
                    default_param(name),
                    Some(ParamValue::Real { value, .. }) if value.get() <= 0.0
                )
            }),
            PrimitiveKind::Vcvs | PrimitiveKind::Cccs => def_has_valid_real_chain(def, &["gain"]),
            PrimitiveKind::Vccs => def_has_valid_real_chain(def, &["gm", "gain"]),
            PrimitiveKind::Ccvs => {
                def_has_valid_real_chain(def, &["rm", "transresistance", "gain"])
            }
        },
        EmbeddedSimBinding::Model { .. } | EmbeddedSimBinding::Subckt { .. } => def
            .param("model")
            .is_none_or(|spec| matches!(spec.default, ParamValue::Enum(_))),
    }
}

fn def_has_valid_real_chain(def: &EmbeddedPartDef, names: &[&str]) -> bool {
    for &name in names {
        match def.param(name).map(|spec| &spec.default) {
            None => {}
            Some(ParamValue::Real { .. }) => return true,
            Some(_) => return false,
        }
    }
    false
}

fn check_erc003_for_part(
    doc: &Doc,
    part_id: PartId,
    part: &Part,
    def: &EmbeddedPartDef,
    sym: Option<&omnia_symbols::SymbolDef>,
    mm_fn: MultimeterFunction,
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
) {
    let sym_name = sym.map(|s| s.name);
    let sym_class = sym.map_or(SymbolClass::Component, |s| s.class);
    let label = part_display_name(part, sym_name);

    // Legacy unmodelled part: check `value.unparsed` predicate using the shared PK4 parser (XD2,
    // XD6).
    if def.sim == EmbeddedSimBinding::None {
        if def.is_unmodelled()
            && sym_class == SymbolClass::Component
            && let Some(units) = sym_name.and_then(legacy_numeric_units)
        {
            let parsed = units
                .iter()
                .any(|&unit| parse_value(&part.value, unit).is_ok());
            if !parsed {
                push_diag(
                    entries,
                    Some((part.at.y, part.at.x)),
                    (0, part_id.0),
                    ErcDiagnostic {
                        severity: ErcSeverity::Error,
                        code: ErcCode::Erc003,
                        parts: vec![part_id],
                        pin: None,
                        nets: Vec::new(),
                        probe: None,
                        requested_net: None,
                        message: format!(
                            "Part {label} has unparseable legacy value {:?}",
                            part.value
                        ),
                        hint: Some(
                            "Enter a valid numeric value (e.g. 10k, 22nF, 10M) or replace with a library part."
                                .to_owned(),
                        ),
                    },
                );
            }
        } else if sym_class == SymbolClass::Instrument {
            let mut failed_params: BTreeSet<String> = BTreeSet::new();
            for spec in &def.params {
                if let Some(val) = doc.resolved_param(part_id, &spec.name)
                    && let Err(reason) = validate_param_against_spec(spec, val)
                {
                    failed_params.insert(spec.name.to_string());
                    emit_erc003(entries, part_id, part, &label, reason);
                }
            }
            if mm_fn == MultimeterFunction::Voltage
                && !matches!(
                    doc.resolved_param(part_id, "ideal_open"),
                    Some(ParamValue::Bool(true))
                )
                && !failed_params.contains("input_resistance")
            {
                match doc.resolved_param(part_id, "input_resistance") {
                    Some(ParamValue::Real { value, .. }) if value.get() > 0.0 => {}
                    Some(ParamValue::Real { value, .. }) => emit_erc003(
                        entries,
                        part_id,
                        part,
                        &label,
                        format!(
                            "parameter `input_resistance` must be strictly positive, got {}",
                            value.get()
                        ),
                    ),
                    Some(other) => emit_erc003(
                        entries,
                        part_id,
                        part,
                        &label,
                        format!(
                            "parameter `input_resistance` expected real, got {}",
                            other.kind_name()
                        ),
                    ),
                    None => emit_erc003(
                        entries,
                        part_id,
                        part,
                        &label,
                        "missing required parameter `input_resistance`".to_owned(),
                    ),
                }
            }
        }
        return;
    }

    // Defensive check of every declared parameter's resolved value against its `PD6`/`PD10` spec.
    let mut failed_params: BTreeSet<String> = BTreeSet::new();
    for spec in &def.params {
        if let Some(val) = doc.resolved_param(part_id, &spec.name)
            && let Err(reason) = validate_param_against_spec(spec, val)
        {
            failed_params.insert(spec.name.to_string());
            emit_erc003(entries, part_id, part, &label, reason);
        }
    }

    // Defensive simulator-required parameter checks (catches previously embedded definitions
    // missing bounds such as `resistance <= 0` or `PULSE` `period <= 0`).
    let check_positive =
        |entries: &mut Vec<_>, failed: &mut BTreeSet<String>, name: &'static str| {
            if failed.contains(name) {
                return;
            }
            match doc.resolved_param(part_id, name) {
                Some(ParamValue::Real { value, .. }) if value.get() > 0.0 => {}
                Some(ParamValue::Real { value, .. }) => {
                    failed.insert(name.to_owned());
                    emit_erc003(
                        entries,
                        part_id,
                        part,
                        &label,
                        format!(
                            "parameter `{name}` must be strictly positive, got {}",
                            value.get()
                        ),
                    );
                }
                Some(other) => {
                    failed.insert(name.to_owned());
                    emit_erc003(
                        entries,
                        part_id,
                        part,
                        &label,
                        format!(
                            "parameter `{name}` expected real, got {}",
                            other.kind_name()
                        ),
                    );
                }
                None => {
                    failed.insert(name.to_owned());
                    emit_erc003(
                        entries,
                        part_id,
                        part,
                        &label,
                        format!("missing required parameter `{name}`"),
                    );
                }
            }
        };

    match &def.sim {
        EmbeddedSimBinding::None => {}
        EmbeddedSimBinding::Primitive { kind, .. } => match kind {
            PrimitiveKind::Ground => {}
            PrimitiveKind::Rail => {
                if !failed_params.contains("dc") {
                    match doc.resolved_param(part_id, "dc") {
                        Some(ParamValue::Real { .. }) => {}
                        Some(other) => emit_erc003(
                            entries,
                            part_id,
                            part,
                            &label,
                            format!("parameter `dc` expected real, got {}", other.kind_name()),
                        ),
                        None => emit_erc003(
                            entries,
                            part_id,
                            part,
                            &label,
                            "missing required parameter `dc`".to_owned(),
                        ),
                    }
                }
                if part.value.trim().is_empty() {
                    emit_erc003(
                        entries,
                        part_id,
                        part,
                        &label,
                        "supply rail name must not be empty".to_owned(),
                    );
                }
            }
            PrimitiveKind::Resistor => check_positive(entries, &mut failed_params, "resistance"),
            PrimitiveKind::Capacitor => check_positive(entries, &mut failed_params, "capacitance"),
            PrimitiveKind::Inductor => check_positive(entries, &mut failed_params, "inductance"),
            PrimitiveKind::Potentiometer => {
                check_positive(entries, &mut failed_params, "resistance");
                if !failed_params.contains("wiper") {
                    match doc.resolved_param(part_id, "wiper") {
                        Some(ParamValue::Real { value, .. })
                            if (0.0..=1.0).contains(&value.get()) => {}
                        Some(ParamValue::Real { value, .. }) => emit_erc003(
                            entries,
                            part_id,
                            part,
                            &label,
                            format!("parameter `wiper` must lie in 0..=1, got {}", value.get()),
                        ),
                        Some(other) => emit_erc003(
                            entries,
                            part_id,
                            part,
                            &label,
                            format!("parameter `wiper` expected real, got {}", other.kind_name()),
                        ),
                        None => emit_erc003(
                            entries,
                            part_id,
                            part,
                            &label,
                            "missing required parameter `wiper`".to_owned(),
                        ),
                    }
                }
            }
            PrimitiveKind::VSource | PrimitiveKind::ISource => {
                check_source_params_erc003(doc, part_id, part, &label, &mut failed_params, entries);
            }
            PrimitiveKind::Switch => {
                for name in ["ron", "roff"] {
                    if !failed_params.contains(name)
                        && let Some(ParamValue::Real { value, .. }) =
                            doc.resolved_param(part_id, name)
                        && value.get() <= 0.0
                    {
                        emit_erc003(
                            entries,
                            part_id,
                            part,
                            &label,
                            format!(
                                "parameter `{name}` must be strictly positive, got {}",
                                value.get()
                            ),
                        );
                    }
                }
            }
            // Required real parameters, tried in lowering's order (`expand_primitive`).
            PrimitiveKind::Vcvs | PrimitiveKind::Cccs => {
                check_required_real_chain(
                    doc,
                    part_id,
                    part,
                    &label,
                    &failed_params,
                    &["gain"],
                    entries,
                );
            }
            PrimitiveKind::Vccs => {
                check_required_real_chain(
                    doc,
                    part_id,
                    part,
                    &label,
                    &failed_params,
                    &["gm", "gain"],
                    entries,
                );
            }
            PrimitiveKind::Ccvs => {
                check_required_real_chain(
                    doc,
                    part_id,
                    part,
                    &label,
                    &failed_params,
                    &["rm", "transresistance", "gain"],
                    entries,
                );
            }
        },
        EmbeddedSimBinding::Model { .. } | EmbeddedSimBinding::Subckt { .. } => {
            if def.param("model").is_some() && !failed_params.contains("model") {
                match doc.resolved_param(part_id, "model") {
                    Some(ParamValue::Enum(_)) => {}
                    Some(other) => emit_erc003(
                        entries,
                        part_id,
                        part,
                        &label,
                        format!("parameter `model` expected enum, got {}", other.kind_name()),
                    ),
                    None => emit_erc003(
                        entries,
                        part_id,
                        part,
                        &label,
                        "missing required parameter `model`".to_owned(),
                    ),
                }
            }
        }
    }
}

/// Mirrors lowering's fallback chain of real parameters (`expand_primitive`): the first name
/// that resolves must be real, and at least one must resolve (`ERC003`).
fn check_required_real_chain(
    doc: &Doc,
    part_id: PartId,
    part: &Part,
    label: &str,
    failed: &BTreeSet<String>,
    names: &[&str],
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
) {
    for &name in names {
        if failed.contains(name) {
            return;
        }
        match doc.resolved_param(part_id, name) {
            None => {}
            Some(ParamValue::Real { .. }) => return,
            Some(other) => {
                emit_erc003(
                    entries,
                    part_id,
                    part,
                    label,
                    format!(
                        "parameter `{name}` expected real, got {}",
                        other.kind_name()
                    ),
                );
                return;
            }
        }
    }
    let listed: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    emit_erc003(
        entries,
        part_id,
        part,
        label,
        format!("missing required parameter {}", listed.join(" or ")),
    );
}

fn check_source_params_erc003(
    doc: &Doc,
    part_id: PartId,
    part: &Part,
    label: &str,
    failed: &mut BTreeSet<String>,
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
) {
    if !failed.contains("ac_mag")
        && let Some(ParamValue::Real { value, .. }) = doc.resolved_param(part_id, "ac_mag")
        && value.get() < 0.0
    {
        failed.insert("ac_mag".to_owned());
        emit_erc003(
            entries,
            part_id,
            part,
            label,
            format!(
                "parameter `ac_mag` must be non-negative, got {}",
                value.get()
            ),
        );
    }

    let waveform = match doc.resolved_param(part_id, "waveform") {
        None => "dc",
        Some(ParamValue::Enum(v)) => v.as_ref(),
        Some(other) => {
            if !failed.contains("waveform") {
                emit_erc003(
                    entries,
                    part_id,
                    part,
                    label,
                    format!(
                        "parameter `waveform` expected enum, got {}",
                        other.kind_name()
                    ),
                );
            }
            return;
        }
    };

    match waveform {
        "dc" => {}
        "sin" => {
            for name in ["freq", "delay"] {
                if !failed.contains(name)
                    && let Some(ParamValue::Real { value, .. }) = doc.resolved_param(part_id, name)
                    && value.get() < 0.0
                {
                    failed.insert(name.to_owned());
                    emit_erc003(
                        entries,
                        part_id,
                        part,
                        label,
                        format!(
                            "parameter `{name}` must be non-negative, got {}",
                            value.get()
                        ),
                    );
                }
            }
        }
        "pulse" => {
            if !failed.contains("period") {
                match doc.resolved_param(part_id, "period") {
                    Some(ParamValue::Real { value, .. }) if value.get() > 0.0 => {}
                    Some(ParamValue::Real { value, .. }) => {
                        failed.insert("period".to_owned());
                        emit_erc003(
                            entries,
                            part_id,
                            part,
                            label,
                            format!(
                                "pulse `period` must be strictly positive, got {}",
                                value.get()
                            ),
                        );
                    }
                    Some(other) => {
                        failed.insert("period".to_owned());
                        emit_erc003(
                            entries,
                            part_id,
                            part,
                            label,
                            format!(
                                "parameter `period` expected real, got {}",
                                other.kind_name()
                            ),
                        );
                    }
                    None => {
                        failed.insert("period".to_owned());
                        emit_erc003(
                            entries,
                            part_id,
                            part,
                            label,
                            "missing required pulse parameter `period`".to_owned(),
                        );
                    }
                }
            }
            for name in ["delay", "rise", "fall", "width"] {
                if !failed.contains(name)
                    && let Some(ParamValue::Real { value, .. }) = doc.resolved_param(part_id, name)
                    && value.get() < 0.0
                {
                    failed.insert(name.to_owned());
                    emit_erc003(
                        entries,
                        part_id,
                        part,
                        label,
                        format!(
                            "parameter `{name}` must be non-negative, got {}",
                            value.get()
                        ),
                    );
                }
            }
        }
        other => {
            if !failed.contains("waveform") {
                emit_erc003(
                    entries,
                    part_id,
                    part,
                    label,
                    format!("unsupported source waveform {other:?}"),
                );
            }
        }
    }
}

fn emit_erc003(
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
    part_id: PartId,
    part: &Part,
    label: &str,
    reason: String,
) {
    push_diag(
        entries,
        Some((part.at.y, part.at.x)),
        (0, part_id.0),
        ErcDiagnostic {
            severity: ErcSeverity::Error,
            code: ErcCode::Erc003,
            parts: vec![part_id],
            pin: None,
            nets: Vec::new(),
            probe: None,
            requested_net: None,
            message: format!("Invalid parameter on part {label}: {reason}"),
            hint: None,
        },
    );
}

// ============================================================================
// ERC008: Model-required supply check (SD3, SD8, SQ8)
// ============================================================================

fn check_erc008_for_part(
    bindings: &Bindings<'_>,
    part_id: PartId,
    part: &Part,
    sym_name: Option<&str>,
    def: &EmbeddedPartDef,
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
) {
    match classify_supply_status(def, part_id, bindings) {
        Ok(None) | Ok(Some(SupplyStatus::Connected)) => {}
        Ok(Some(SupplyStatus::ImplicitFallback { pos_v, neg_v })) => {
            let label = part_display_name(part, sym_name);
            push_diag(
                entries,
                Some((part.at.y, part.at.x)),
                (0, part_id.0),
                ErcDiagnostic {
                    severity: ErcSeverity::Warning,
                    code: ErcCode::Erc008,
                    parts: vec![part_id],
                    pin: None,
                    nets: Vec::new(),
                    probe: None,
                    requested_net: None,
                    message: format!(
                        "Part {label} supply pins are unconnected; using implicit {} V / {} V supplies",
                        pos_v.get(),
                        neg_v.get()
                    ),
                    hint: Some(
                        "Connect both supply pins to explicit power rails or sources.".to_owned(),
                    ),
                },
            );
        }
        Ok(Some(SupplyStatus::Partial {
            pos_connected,
            neg_connected,
        })) => {
            let label = part_display_name(part, sym_name);
            let missing_side = match (pos_connected, neg_connected) {
                (true, false) => "negative",
                (false, true) => "positive",
                _ => unreachable!("Partial has exactly one side connected"),
            };
            push_diag(
                entries,
                Some((part.at.y, part.at.x)),
                (0, part_id.0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc008,
                    parts: vec![part_id],
                    pin: None,
                    nets: Vec::new(),
                    probe: None,
                    requested_net: None,
                    message: format!(
                        "Part {label} has only one supply pin connected ({missing_side} supply pin is unconnected)"
                    ),
                    hint: Some(
                        "Connect both positive and negative supply pins, or leave both unconnected if an implicit supply is available."
                            .to_owned(),
                    ),
                },
            );
        }
        Ok(Some(SupplyStatus::Missing)) => {
            let label = part_display_name(part, sym_name);
            push_diag(
                entries,
                Some((part.at.y, part.at.x)),
                (0, part_id.0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc008,
                    parts: vec![part_id],
                    pin: None,
                    nets: Vec::new(),
                    probe: None,
                    requested_net: None,
                    message: format!(
                        "Part {label} requires connected power supply pins (no implicit supply fallback)"
                    ),
                    hint: Some(
                        "Connect both positive and negative supply pins to power rails or sources."
                            .to_owned(),
                    ),
                },
            );
        }
        Err(err) => {
            let label = part_display_name(part, sym_name);
            push_diag(
                entries,
                Some((part.at.y, part.at.x)),
                (0, part_id.0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc008,
                    parts: vec![part_id],
                    pin: None,
                    nets: Vec::new(),
                    probe: None,
                    requested_net: None,
                    message: format!("Invalid supply declaration on part {label}: {err}"),
                    hint: None,
                },
            );
        }
    }
}

// ============================================================================
// ERC004: Zero-resistance loop of ideal voltage sources or supply rails
// ============================================================================

struct RailEntry {
    part_id: PartId,
    net_id: NetId,
    net_idx: usize,
    dc: Option<FiniteF64>,
    display_name: Arc<str>,
    sort_key: PartContentKey,
    at: Pt,
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) -> bool {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return false;
        }
        if ra < rb {
            self.parent[rb] = ra;
        } else {
            self.parent[ra] = rb;
        }
        true
    }
}

#[derive(Clone)]
struct VSourceEdge {
    u: usize,
    v: usize,
    parts: Vec<(PartContentKey, PartId)>,
    nets: Vec<NetId>,
    label: String,
    sort_key: (PartContentKey, u8, String),
}

struct Erc004Input<'a> {
    doc: &'a Doc,
    symbols: &'a SymbolLibrary,
    bindings: &'a Bindings<'a>,
    bound_nets: &'a [BoundNet<'a>],
    net_id_to_idx: &'a NetIdLookup,
    rail_groups: &'a BTreeMap<String, Vec<RailEntry>>,
    vsource_parts: &'a [PartId],
    ammeter_parts: &'a [PartId],
}

fn check_erc004_voltage_source_loops(
    input: Erc004Input<'_>,
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
) {
    let Erc004Input {
        doc,
        symbols,
        bindings,
        bound_nets,
        net_id_to_idx,
        rail_groups,
        vsource_parts,
        ammeter_parts,
    } = input;
    // Node index 0 is the virtual reference ground node; net indices map to `1 + net_idx`.
    const VIRTUAL_GROUND: usize = 0;
    let total_nodes = 1 + bound_nets.len();
    let mut node_uf = UnionFind::new(total_nodes);

    // Collapse all declared ground-reference nets to VIRTUAL_GROUND.
    for (idx, bnet) in bound_nets.iter().enumerate() {
        if bnet.is_ground_reference() {
            node_uf.union(VIRTUAL_GROUND, 1 + idx);
        }
    }

    // Collapse nets sharing a folded supply-rail name (SD10).
    for members in rail_groups.values() {
        if members.len() > 1 {
            let first = 1 + members[0].net_idx;
            for m in &members[1..] {
                node_uf.union(first, 1 + m.net_idx);
            }
        }
    }

    let mut edges: Vec<VSourceEdge> = Vec::new();

    // 1. Ideal DC source edge for each folded supply-rail group: `(rail_node, VIRTUAL_GROUND)`.
    for (folded, members) in rail_groups {
        let rep = &members[0];
        let u = node_uf.find(1 + rep.net_idx);
        let v = node_uf.find(VIRTUAL_GROUND);
        let parts: Vec<(PartContentKey, PartId)> = members
            .iter()
            .map(|m| (m.sort_key.clone(), m.part_id))
            .collect();
        let mut nets: Vec<NetId> = Vec::new();
        let mut seen: BTreeSet<NetId> = BTreeSet::new();
        for m in members {
            if seen.insert(m.net_id) {
                nets.push(m.net_id);
            }
        }
        edges.push(VSourceEdge {
            u,
            v,
            parts,
            nets,
            label: format!("rail \"{}\"", rep.display_name),
            sort_key: (rep.sort_key.clone(), 0, folded.clone()),
        });
    }

    // 2. Ideal voltage-source branches from schematic parts: VSource, Vcvs output, Ccvs output +
    //    sense, Cccs sense.
    for &part_id in vsource_parts {
        let Some(part) = doc.part(part_id) else {
            continue;
        };
        let Some(def_id) = doc.part_def_id(part_id) else {
            continue;
        };
        let Some(def) = doc.part_def(def_id) else {
            continue;
        };
        let EmbeddedSimBinding::Primitive { kind, terminals } = &def.sim else {
            continue;
        };

        let pin_pairs: &[(usize, usize, u8)] = match kind {
            PrimitiveKind::VSource if terminals.len() == 2 => &[(0, 1, 1)],
            PrimitiveKind::Vcvs if terminals.len() == 4 => &[(0, 1, 1)],
            PrimitiveKind::Cccs if terminals.len() == 4 => &[(2, 3, 2)],
            PrimitiveKind::Ccvs if terminals.len() == 4 => &[(0, 1, 1), (2, 3, 2)],
            _ => continue,
        };

        let pkey = part_content_key(part_id, part);
        let label = part_display_name(part, symbols.try_get(part.symbol).map(|s| s.name));

        for &(t_pos, t_neg, sub_tag) in pin_pairs {
            let Some(net_pos) = bindings.net_of_pin(part_id, u32::from(terminals[t_pos])) else {
                continue;
            };
            let Some(net_neg) = bindings.net_of_pin(part_id, u32::from(terminals[t_neg])) else {
                continue;
            };
            let (Some(idx_pos), Some(idx_neg)) = (
                net_id_to_idx.get(net_pos.net),
                net_id_to_idx.get(net_neg.net),
            ) else {
                continue;
            };
            let u = node_uf.find(1 + idx_pos);
            let v = node_uf.find(1 + idx_neg);
            let mut nets = vec![net_pos.net];
            if net_neg.net != net_pos.net {
                nets.push(net_neg.net);
            }
            edges.push(VSourceEdge {
                u,
                v,
                parts: vec![(pkey.clone(), part_id)],
                nets,
                label: label.clone(),
                sort_key: (pkey.clone(), sub_tag, String::new()),
            });
        }
    }

    // 3. Zero-volt ammeter branches from `XMM` multimeters in `MultimeterFunction::Current` (SD10).
    for &part_id in ammeter_parts {
        let Some(part) = doc.part(part_id) else {
            continue;
        };
        let Some(net_pos) = bindings.net_of_pin(part_id, 0) else {
            continue;
        };
        let Some(net_neg) = bindings.net_of_pin(part_id, 1) else {
            continue;
        };
        let (Some(idx_pos), Some(idx_neg)) = (
            net_id_to_idx.get(net_pos.net),
            net_id_to_idx.get(net_neg.net),
        ) else {
            continue;
        };
        let u = node_uf.find(1 + idx_pos);
        let v = node_uf.find(1 + idx_neg);
        let mut nets = vec![net_pos.net];
        if net_neg.net != net_pos.net {
            nets.push(net_neg.net);
        }
        let pkey = part_content_key(part_id, part);
        let base_label = part_display_name(part, symbols.try_get(part.symbol).map(|s| s.name));
        edges.push(VSourceEdge {
            u,
            v,
            parts: vec![(pkey.clone(), part_id)],
            nets,
            label: format!("{base_label} (ammeter)"),
            sort_key: (pkey, 3, String::new()),
        });
    }

    if edges.len() <= 1 && edges.iter().all(|edge| edge.u != edge.v) {
        return;
    }

    // Sort edges deterministically before cycle detection (SINV2).
    edges.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));

    // Spanning forest DSU + adjacency list over collapsed node roots.
    let mut cycle_uf = UnionFind::new(total_nodes);
    let mut tree_adj: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();

    for (edge_idx, edge) in edges.iter().enumerate() {
        if edge.u == edge.v {
            // Self-loop: voltage source shorted across itself, or rail shorted to ground.
            let first = &edge.parts[0];
            let parts: Vec<PartId> = edge.parts.iter().map(|(_, pid)| *pid).collect();
            let (msg, hint) =
                if edge.u == node_uf.find(VIRTUAL_GROUND) && edge.label.starts_with("rail ") {
                    (
                        format!("Supply {} is shorted to reference ground", edge.label),
                        "Break the zero-resistance voltage-source short or add series resistance."
                            .to_owned(),
                    )
                } else if let Some(base) = edge.label.strip_suffix(" (ammeter)") {
                    (
                        format!("Ammeter {base} terminals + and - are shorted to the same node"),
                        "Wire the ammeter in series across two distinct circuit nodes.".to_owned(),
                    )
                } else {
                    (
                        format!(
                            "Ideal voltage source {} is shorted across itself",
                            edge.label
                        ),
                        "Break the zero-resistance voltage-source short or add series resistance."
                            .to_owned(),
                    )
                };
            push_diag(
                entries,
                Some((first.0.y, first.0.x)),
                (0, first.1.0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc004,
                    parts,
                    pin: None,
                    nets: edge.nets.clone(),
                    probe: None,
                    requested_net: None,
                    message: msg,
                    hint: Some(hint),
                },
            );
            continue;
        }

        if cycle_uf.union(edge.u, edge.v) {
            tree_adj.entry(edge.u).or_default().push((edge.v, edge_idx));
            tree_adj.entry(edge.v).or_default().push((edge.u, edge_idx));
        } else {
            // Edge closes a fundamental cycle with the unique path between `u` and `v` in the
            // spanning forest.
            let mut cycle_edges = find_tree_path(&tree_adj, edge.u, edge.v);
            cycle_edges.push(edge_idx);

            let mut part_entries: Vec<(PartContentKey, PartId)> = Vec::new();
            let mut seen_parts: BTreeSet<u32> = BTreeSet::new();
            let mut nets: Vec<NetId> = Vec::new();
            let mut seen_nets: BTreeSet<NetId> = BTreeSet::new();
            let mut labels: Vec<String> = Vec::new();
            let mut seen_labels: BTreeSet<String> = BTreeSet::new();

            for idx in cycle_edges {
                let ce = &edges[idx];
                if seen_labels.insert(ce.label.clone()) {
                    labels.push(ce.label.clone());
                }
                for (pkey, pid) in &ce.parts {
                    if seen_parts.insert(pid.0) {
                        part_entries.push((pkey.clone(), *pid));
                    }
                }
                for &nid in &ce.nets {
                    if seen_nets.insert(nid) {
                        nets.push(nid);
                    }
                }
            }
            part_entries.sort_by(|a, b| a.0.cmp(&b.0));
            labels.sort();

            let first = &part_entries[0];
            let parts: Vec<PartId> = part_entries.iter().map(|(_, pid)| *pid).collect();
            push_diag(
                entries,
                Some((first.0.y, first.0.x)),
                (0, first.1.0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc004,
                    parts,
                    pin: None,
                    nets,
                    probe: None,
                    requested_net: None,
                    message: format!(
                        "Zero-resistance voltage-source loop involving {}",
                        labels.join(", ")
                    ),
                    hint: Some(
                        "Remove the parallel/conflicting ideal voltage source or add series resistance."
                            .to_owned(),
                    ),
                },
            );
        }
    }
}

fn real_param_nonzero(doc: &Doc, part_id: PartId, name: &str) -> bool {
    matches!(
        doc.resolved_param(part_id, name),
        Some(ParamValue::Real { value, .. }) if value.get() != 0.0
    )
}

fn independent_source_is_energized(doc: &Doc, part_id: PartId) -> bool {
    let waveform = match doc.resolved_param(part_id, "waveform") {
        Some(ParamValue::Enum(v)) => v.as_ref(),
        _ => "dc",
    };
    match waveform {
        "sin" => {
            real_param_nonzero(doc, part_id, "dc")
                || real_param_nonzero(doc, part_id, "offset")
                || real_param_nonzero(doc, part_id, "ampl")
        }
        "pulse" => {
            real_param_nonzero(doc, part_id, "dc")
                || real_param_nonzero(doc, part_id, "v1")
                || real_param_nonzero(doc, part_id, "v2")
        }
        _ => real_param_nonzero(doc, part_id, "dc"),
    }
}

/// `SD10`: resistance mode requires a de-energized circuit. Blocks Run with `ERC005` when any
/// independent source, supply rail, or implicit op-amp supply in `doc` is energized.
fn check_ohmmeter_energized_sources(
    doc: &Doc,
    symbols: &SymbolLibrary,
    bindings: &Bindings<'_>,
    ohmmeter_parts: &[PartId],
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
) {
    let mut energized: Vec<(PartContentKey, String)> = Vec::new();
    for (part_id, part) in doc.parts() {
        let Some(def_id) = doc.part_def_id(part_id) else {
            continue;
        };
        let Some(def) = doc.part_def(def_id) else {
            continue;
        };
        let sym_name = symbols.try_get(part.symbol).map(|s| s.name);
        let is_energized = match &def.sim {
            EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::VSource | PrimitiveKind::ISource,
                ..
            } => independent_source_is_energized(doc, part_id),
            EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::Rail,
                ..
            } => real_param_nonzero(doc, part_id, "dc"),
            _ => {
                if def.sim.supply().is_some() {
                    matches!(
                        classify_supply_status(def, part_id, bindings),
                        Ok(Some(SupplyStatus::ImplicitFallback { pos_v, neg_v, .. }))
                            if pos_v.get() != 0.0 || neg_v.get() != 0.0
                    )
                } else {
                    false
                }
            }
        };
        if is_energized {
            let label = if matches!(
                def.sim,
                EmbeddedSimBinding::Primitive {
                    kind: PrimitiveKind::Rail,
                    ..
                }
            ) && !part.value.trim().is_empty()
            {
                format!("rail \"{}\"", part.value)
            } else {
                part_display_name(part, sym_name)
            };
            energized.push((part_content_key(part_id, part), label));
        }
    }

    if energized.is_empty() {
        return;
    }

    energized.sort_by(|a, b| a.0.cmp(&b.0));
    let mut labels: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (_, label) in energized {
        if seen.insert(label.clone()) {
            labels.push(label);
        }
    }
    let sources_list = labels.join(", ");

    for &xmm_id in ohmmeter_parts {
        let Some(part) = doc.part(xmm_id) else {
            continue;
        };
        let sym_name = symbols.try_get(part.symbol).map(|s| s.name);
        let xmm_label = part_display_name(part, sym_name);
        push_diag(
            entries,
            Some((part.at.y, part.at.x)),
            (0, xmm_id.0),
            ErcDiagnostic {
                severity: ErcSeverity::Error,
                code: ErcCode::Erc005,
                parts: vec![xmm_id],
                pin: None,
                nets: Vec::new(),
                probe: None,
                requested_net: None,
                message: format!(
                    "Multimeter {xmm_label} cannot measure resistance while active source(s) ({sources_list}) are energized"
                ),
                hint: Some(
                    "Remove active sources or set them to 0 V / 0 A before measuring resistance."
                        .to_owned(),
                ),
            },
        );
    }
}

/// Finds the unique edge-index path between `start` and `goal` in a spanning forest.
fn find_tree_path(
    adj: &BTreeMap<usize, Vec<(usize, usize)>>,
    start: usize,
    goal: usize,
) -> Vec<usize> {
    let mut parent: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut visited: BTreeSet<usize> = BTreeSet::new();
    visited.insert(start);
    queue.push_back(start);

    while let Some(node) = queue.pop_front() {
        if node == goal {
            break;
        }
        if let Some(neighbors) = adj.get(&node) {
            for &(next, edge_idx) in neighbors {
                if visited.insert(next) {
                    parent.insert(next, (node, edge_idx));
                    queue.push_back(next);
                }
            }
        }
    }

    let mut path = Vec::new();
    let mut cur = goal;
    while let Some(&(prev, edge_idx)) = parent.get(&cur) {
        path.push(edge_idx);
        cur = prev;
    }
    path
}

// ============================================================================
// ERC006: Floating pin or single-pin net (`no_connect` exempt)
// ============================================================================

fn build_erc006_diag(
    part_id: PartId,
    part: &Part,
    def: Option<&EmbeddedPartDef>,
    sym: Option<&omnia_symbols::SymbolDef>,
    pin_idx: u32,
    net_id: NetId,
) -> ErcDiagnostic {
    let mut message = String::with_capacity(64);
    message.push_str("Floating pin #");
    if let Some(p) = def.and_then(|d| d.pins.get(pin_idx as usize)) {
        message.push_str(&p.number);
        if !p.name.is_empty() && p.name != p.number {
            message.push_str(" (");
            message.push_str(&p.name);
            message.push(')');
        }
    } else if let Some(p) = sym.and_then(|s| s.pins.get(pin_idx as usize)) {
        message.push_str(p.number);
    } else {
        use std::fmt::Write as _;
        let _ = write!(message, "{}", pin_idx + 1);
    }
    message.push_str(" on part ");
    push_part_display_name(&mut message, part, sym.map(|s| s.name));

    ErcDiagnostic {
        severity: ErcSeverity::Warning,
        code: ErcCode::Erc006,
        parts: vec![part_id],
        pin: Some(pin_idx),
        nets: vec![net_id],
        probe: None,
        requested_net: None,
        message,
        hint: Some("Connect this pin to a net or mark it no-connect.".to_owned()),
    }
}

#[derive(Clone, Copy)]
struct Erc006Meta<'a> {
    part_id: PartId,
    part: &'a Part,
    def: Option<&'a EmbeddedPartDef>,
    sym: Option<&'a omnia_symbols::SymbolDef>,
    pin_idx: u32,
    net_id: NetId,
}

/// Fast path when no earlier ERC rule emitted a diagnostic: collects compact 16-byte `(yx_u64,
/// seq)` sort keys alongside borrowed part/definition metadata (avoiding a second lookup pass),
/// sorts in canonical `(y, x)` order, and materialises `ErcDiagnostic` directly into the output
/// vector with zero intermediate moves (`SB1`).
fn collect_sorted_erc006_only(
    doc: &Doc,
    symbols: &SymbolLibrary,
    bindings: &Bindings<'_>,
    total_ground_pins: usize,
) -> Vec<ErcDiagnostic> {
    let est = bindings.net_count() / 2;
    let mut order: Vec<(u64, u32)> = Vec::with_capacity(est);
    let mut meta: Vec<Erc006Meta<'_>> = Vec::with_capacity(est);

    for bnet in bindings.nets() {
        if bnet.pins.len() != 1 {
            continue;
        }
        if bnet.is_ground_reference() && total_ground_pins > 1 {
            continue;
        }
        let (part_id, pin_idx) = bnet.pins[0];
        let Some(part) = doc.part(part_id) else {
            continue;
        };
        let def = doc.part_def_id(part_id).and_then(|id| doc.part_def(id));
        let sym = symbols.try_get(part.symbol);
        if sym.is_some_and(|symbol| symbol.class == SymbolClass::Instrument) {
            continue;
        }
        if def
            .and_then(|d| d.pins.get(pin_idx as usize))
            .is_some_and(|p| p.role == PinRole::NoConnect)
        {
            continue;
        }
        let pin_pt = doc
            .pins(part_id)
            .and_then(|pts| pts.get(pin_idx as usize).copied())
            .unwrap_or(part.at);
        let yx = (u64::from((pin_pt.y as u32) ^ 0x8000_0000) << 32)
            | u64::from((pin_pt.x as u32) ^ 0x8000_0000);
        let seq = meta.len() as u32;
        meta.push(Erc006Meta {
            part_id,
            part,
            def,
            sym,
            pin_idx,
            net_id: bnet.net,
        });
        order.push((yx, seq));
    }

    if order.len() > 1 {
        order.sort_unstable_by_key(|&(yx, _)| yx);
    }

    let mut out = Vec::with_capacity(order.len());
    let mut i = 0usize;
    while i < order.len() {
        let yx = order[i].0;
        let mut j = i + 1;
        while j < order.len() && order[j].0 == yx {
            j += 1;
        }
        if j - i == 1 {
            let m = meta[order[i].1 as usize];
            out.push(build_erc006_diag(
                m.part_id, m.part, m.def, m.sym, m.pin_idx, m.net_id,
            ));
        } else {
            let mut tied: Vec<(u32, u32, ErcDiagnostic)> = Vec::with_capacity(j - i);
            for &(_, orig_seq) in &order[i..j] {
                let m = meta[orig_seq as usize];
                tied.push((
                    m.part_id.0,
                    orig_seq,
                    build_erc006_diag(m.part_id, m.part, m.def, m.sym, m.pin_idx, m.net_id),
                ));
            }
            tied.sort_unstable_by(|a, b| {
                a.2.pin
                    .cmp(&b.2.pin)
                    .then_with(|| a.2.probe.cmp(&b.2.probe))
                    .then_with(|| a.2.requested_net.cmp(&b.2.requested_net))
                    .then_with(|| a.2.message.cmp(&b.2.message))
                    .then_with(|| a.0.cmp(&b.0))
                    .then_with(|| a.1.cmp(&b.1))
            });
            out.extend(tied.into_iter().map(|(_, _, d)| d));
        }
        i = j;
    }
    out
}

fn check_erc006_floating_pins(
    doc: &Doc,
    symbols: &SymbolLibrary,
    bindings: &Bindings<'_>,
    total_ground_pins: usize,
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
) {
    for bnet in bindings.nets() {
        if bnet.pins.len() != 1 {
            continue;
        }
        // A single pin on a ground-reference net (e.g. labelled "0") is electrically joined to
        // every other ground-reference pin on the sheet (SK10).
        if bnet.is_ground_reference() && total_ground_pins > 1 {
            continue;
        }

        let (part_id, pin_idx) = bnet.pins[0];
        let Some(part) = doc.part(part_id) else {
            continue;
        };
        let def = doc.part_def_id(part_id).and_then(|id| doc.part_def(id));
        let sym = symbols.try_get(part.symbol);

        // Instrument connectivity is reported by ERC005 (SD8).
        if sym.is_some_and(|symbol| symbol.class == SymbolClass::Instrument) {
            continue;
        }

        // Exempt pins whose embedded role is `PinRole::NoConnect` (SD8, PD5).
        if def
            .and_then(|d| d.pins.get(pin_idx as usize))
            .is_some_and(|p| p.role == PinRole::NoConnect)
        {
            continue;
        }

        let pin_pt = doc
            .pins(part_id)
            .and_then(|pts| pts.get(pin_idx as usize).copied())
            .unwrap_or(part.at);

        push_diag(
            entries,
            Some((pin_pt.y, pin_pt.x)),
            (0, part_id.0),
            build_erc006_diag(part_id, part, def, sym, pin_idx, bnet.net),
        );
    }
}

// ============================================================================
// Headless probe net lookup (ERC005, STC-erc-03)
// ============================================================================

struct ErcProbeLookup {
    exact_labels: BTreeMap<String, BTreeSet<usize>>,
    exact_rails: BTreeMap<String, BTreeSet<usize>>,
    folded_rails: BTreeMap<String, BTreeSet<usize>>,
}

impl ErcProbeLookup {
    fn build(doc: &Doc, bindings: &Bindings<'_>, bound_nets: &[BoundNet<'_>]) -> Self {
        const VIRTUAL_GROUND: usize = 0;
        let mut net_id_to_idx: BTreeMap<NetId, usize> = BTreeMap::new();
        for (idx, bnet) in bound_nets.iter().enumerate() {
            net_id_to_idx.insert(bnet.net, idx);
        }

        let mut uf = UnionFind::new(1 + bound_nets.len());
        for (idx, bnet) in bound_nets.iter().enumerate() {
            if bnet.is_ground_reference() {
                uf.union(VIRTUAL_GROUND, 1 + idx);
            }
        }

        let mut rail_first: BTreeMap<String, usize> = BTreeMap::new();
        let mut rail_entries: Vec<(String, String, usize)> = Vec::new();
        for (part_id, part) in doc.parts() {
            let Some(def) = doc.part_def_id(part_id).and_then(|id| doc.part_def(id)) else {
                continue;
            };
            if let EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::Rail,
                terminals,
            } = &def.sim
                && terminals.len() == 1
                && !part.value.trim().is_empty()
                && let Some(bnet) = bindings.net_of_pin(part_id, u32::from(terminals[0]))
                && let Some(&net_idx) = net_id_to_idx.get(&bnet.net)
            {
                let folded = fold_ascii_name(&part.value);
                if let Some(&first_idx) = rail_first.get(&folded) {
                    uf.union(1 + first_idx, 1 + net_idx);
                } else {
                    rail_first.insert(folded.clone(), net_idx);
                }
                rail_entries.push((part.value.to_string(), folded, net_idx));
            }
        }

        let mut exact_labels: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        for (idx, bnet) in bound_nets.iter().enumerate() {
            let root = uf.find(1 + idx);
            for &label_id in bnet.labels {
                if let Some(label) = doc.label(label_id) {
                    exact_labels
                        .entry(label.text.to_string())
                        .or_default()
                        .insert(root);
                }
            }
        }

        let mut exact_rails: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        let mut folded_rails: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        for (display, folded, net_idx) in rail_entries {
            let root = uf.find(1 + net_idx);
            exact_rails.entry(display).or_default().insert(root);
            folded_rails.entry(folded).or_default().insert(root);
        }

        Self {
            exact_labels,
            exact_rails,
            folded_rails,
        }
    }

    fn resolve(&self, name: &str) -> ProbeLookupResult {
        if name == "0" {
            return ProbeLookupResult::Found;
        }
        let classify = |set: &BTreeSet<usize>| {
            if set.len() == 1 {
                ProbeLookupResult::Found
            } else {
                ProbeLookupResult::Ambiguous
            }
        };
        if let Some(set) = self.exact_labels.get(name) {
            return classify(set);
        }
        if let Some(set) = self.exact_rails.get(name) {
            return classify(set);
        }
        let folded = fold_ascii_name(name);
        if let Some(set) = self.folded_rails.get(&folded) {
            return classify(set);
        }
        ProbeLookupResult::Missing
    }
}

enum ProbeLookupResult {
    Found,
    Missing,
    Ambiguous,
}

fn check_probe_net_name(
    lookup: &ErcProbeLookup,
    probe_name: &str,
    net_name: &str,
    entries: &mut Vec<(DiagSortMeta, Option<ErcDiagnostic>)>,
) {
    match lookup.resolve(net_name) {
        ProbeLookupResult::Found => {}
        ProbeLookupResult::Missing => {
            push_diag(
                entries,
                None,
                (2, 0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc005,
                    parts: Vec::new(),
                    pin: None,
                    nets: Vec::new(),
                    probe: Some(probe_name.to_owned()),
                    requested_net: Some(net_name.to_owned()),
                    message: format!("Probe \"{probe_name}\" targets missing net \"{net_name}\""),
                    hint: Some(
                        "Add a net label or supply rail matching the probe target, or update the probe."
                            .to_owned(),
                    ),
                },
            );
        }
        ProbeLookupResult::Ambiguous => {
            push_diag(
                entries,
                None,
                (2, 0),
                ErcDiagnostic {
                    severity: ErcSeverity::Error,
                    code: ErcCode::Erc005,
                    parts: Vec::new(),
                    pin: None,
                    nets: Vec::new(),
                    probe: Some(probe_name.to_owned()),
                    requested_net: Some(net_name.to_owned()),
                    message: format!(
                        "Probe \"{probe_name}\" targets ambiguous net name \"{net_name}\" (matches multiple disconnected nets)"
                    ),
                    hint: Some(
                        "Connect the nets with wires or give each probed net a unique label."
                            .to_owned(),
                    ),
                },
            );
        }
    }
}

// ============================================================================
// Tests (STC-erc-01, STC-erc-03, CD18, SINV2, SINV3)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Analysis, CircuitIr};
    use omnia_circuit::Circuit;
    use omnia_doc::{Command, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, Params, PlaceDef, Wire};
    use omnia_parts::Catalog;
    use proptest::prelude::*;

    const G: i32 = PIN_LATTICE_NM;

    fn pt(gx: i32, gy: i32) -> Pt {
        Pt {
            x: gx * G,
            y: gy * G,
        }
    }

    fn wire(doc: &mut Doc, a: Pt, b: Pt) {
        if a == b {
            return;
        }
        if a.x == b.x || a.y == b.y {
            doc.apply(Command::AddWires(vec![Wire { a, b }])).unwrap();
        } else {
            let corner = Pt { x: b.x, y: a.y };
            doc.apply(Command::AddWires(vec![
                Wire { a, b: corner },
                Wire { a: corner, b },
            ]))
            .unwrap();
        }
    }

    fn place(
        doc: &mut Doc,
        catalog: &Catalog,
        source_id: &str,
        at: Pt,
        designator: &str,
        value: Option<&str>,
    ) -> PartId {
        let cmd = catalog
            .place_command_with_value(source_id, at, Orient::IDENTITY, designator.into(), value)
            .unwrap();
        let ch = doc.apply(cmd).unwrap();
        let [ItemId::Part(pid)] = ch.added.as_slice() else {
            panic!("expected one part");
        };
        *pid
    }

    fn place_unmodelled(
        doc: &mut Doc,
        symbols: &SymbolLibrary,
        symbol_name: &str,
        at: Pt,
        designator: &str,
        value: &str,
    ) -> PartId {
        let symbol = symbols.by_name(symbol_name).unwrap();
        let def = symbols.get(symbol);
        let ch = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol,
                    at,
                    orient: Orient::IDENTITY,
                    designator: designator.into(),
                    value: value.into(),
                },
                local_pins: def.pins.iter().map(|p| p.at).collect(),
                local_bounds: def.bounds,
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(pid)] = ch.added.as_slice() else {
            panic!("expected one part");
        };
        *pid
    }

    fn add_label(doc: &mut Doc, at: Pt, text: &str) {
        doc.apply(Command::AddLabel(Label {
            at,
            text: text.into(),
        }))
        .unwrap();
    }

    fn erc_on(doc: &Doc) -> Vec<ErcDiagnostic> {
        let symbols = SymbolLibrary::builtin();
        let circuit = Circuit::build(doc, &symbols);
        let bindings = circuit.bindings(doc).unwrap();
        run_erc(doc, &bindings).unwrap()
    }

    #[test]
    fn stc_erc_02_unwired_scope_channel_blocks_run() {
        let mut doc = Doc::new();
        let catalog = Catalog::builtin();
        let scope = place(
            &mut doc,
            &catalog,
            "omnia:oscilloscope",
            pt(0, 0),
            "XSC1",
            None,
        );
        let channel_a = doc.pins(scope).unwrap()[0];
        add_label(&mut doc, channel_a, "0");
        let diagnostics = erc_on(&doc);
        let [error] = diagnostics.as_slice() else {
            panic!("expected only ERC005: {diagnostics:?}");
        };
        assert_eq!(error.code, ErcCode::Erc005);
        assert_eq!(error.parts, [scope]);
        assert_eq!(error.pin, Some(1));
        assert_eq!(error.message, r#"Unconnected port B on instrument "XSC1""#);
        assert!(blocks_run(&diagnostics));
    }

    #[test]
    fn stc_erc_02_instrument_only_net_reports_both_ports() {
        let mut doc = Doc::new();
        let catalog = Catalog::builtin();
        let first = place(
            &mut doc,
            &catalog,
            "omnia:oscilloscope",
            pt(0, 0),
            "XSC1",
            None,
        );
        let second = place(
            &mut doc,
            &catalog,
            "omnia:oscilloscope",
            pt(12, 0),
            "XSC2",
            None,
        );
        let [a1, b1] = *doc.pins(first).unwrap().first_chunk::<2>().unwrap();
        let [a2, b2] = *doc.pins(second).unwrap().first_chunk::<2>().unwrap();
        add_label(&mut doc, b1, "0");
        add_label(&mut doc, a2, "0");
        wire(&mut doc, a1, b2);

        let diagnostics = erc_on(&doc);
        assert_eq!(diagnostics.len(), 2);
        for (diagnostic, (part, pin)) in diagnostics.iter().zip([(first, 0), (second, 1)]) {
            assert_eq!(diagnostic.code, ErcCode::Erc005);
            assert_eq!(diagnostic.parts, [part]);
            assert_eq!(diagnostic.pin, Some(pin));
        }
        assert!(blocks_run(&diagnostics));
    }

    /// Empty sheet raises nothing (`STC-erc-01`, `SD8`).
    #[test]
    fn stc_erc_01_empty_sheet_raises_nothing() {
        let doc = Doc::new();
        let diags = erc_on(&doc);
        assert!(
            diags.is_empty(),
            "expected empty ERC on empty sheet, got {diags:?}"
        );
        assert!(!blocks_run(&diags));
    }

    /// `STC-erc-01`: missing ground (with and without `GND` label), `"0"` label satisfies ground,
    /// and ground-only sheet raises no `ERC001`.
    #[test]
    fn stc_erc_01_ground_missing_and_gnd_hint() {
        let catalog = Catalog::builtin();

        // 1. Non-ground part with no ground -> ERC001 Error, no GND hint.
        let mut doc = Doc::new();
        let v1 = place(
            &mut doc,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let r1 = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(0, 8),
            "R1",
            Some("10M"),
        );
        let v1_pins = doc.pins(v1).unwrap().to_vec();
        let r1_pins = doc.pins(r1).unwrap().to_vec();
        // VSource pin 0 is at +x, pin 1 is at -x; Resistor pin 0 is at -x, pin 1 is at +x.
        wire(&mut doc, v1_pins[0], r1_pins[1]);
        wire(&mut doc, v1_pins[1], r1_pins[0]);

        let diags = erc_on(&doc);
        assert!(blocks_run(&diags));
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, ErcCode::Erc001);
        assert_eq!(diags[0].severity, ErcSeverity::Error);
        assert!(diags[0].hint.is_none());
        assert!(diags[0].nets.is_empty());

        // 2. Labelling return net "GND" still raises ERC001, now with the GND hint & NetId.
        add_label(&mut doc, v1_pins[1], "GND");
        let diags = erc_on(&doc);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, ErcCode::Erc001);
        assert_eq!(diags[0].severity, ErcSeverity::Error);
        let hint = diags[0]
            .hint
            .as_deref()
            .expect("GND label should add ERC001 hint");
        assert!(
            hint.contains("GND") && hint.contains("\"0\""),
            "hint: {hint}"
        );
        assert_eq!(diags[0].nets.len(), 1);

        // 3. Labelling return net "0" clears ERC001; 10M resistor passes cleanly (XD2, no ERC007).
        add_label(&mut doc, v1_pins[1], "0");
        let diags = erc_on(&doc);
        assert!(
            diags.is_empty(),
            "expected clean ERC with 0 label & 10M resistor, got {diags:?}"
        );
        assert!(!blocks_run(&diags));
    }

    /// `STC-erc-01`: duplicate `R1` (ASCII case-folded) raises `ERC002`; two blank-designator
    /// grounds pass cleanly.
    #[test]
    fn stc_erc_01_duplicate_designator_and_blank_grounds() {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();

        let v1 = place(
            &mut doc,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let r1a = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(10, 0),
            "R1",
            Some("10k"),
        );
        let r1b = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(10, 10),
            "r1",
            Some("20k"),
        );
        let g1 = place(&mut doc, &catalog, "omnia:ground", pt(0, 16), "", None);
        let g2 = place(&mut doc, &catalog, "omnia:ground", pt(10, 16), " \t ", None);

        let vp = doc.pins(v1).unwrap().to_vec();
        let r1ap = doc.pins(r1a).unwrap().to_vec();
        let r1bp = doc.pins(r1b).unwrap().to_vec();
        let g1p = doc.pins(g1).unwrap()[0];
        let g2p = doc.pins(g2).unwrap()[0];

        wire(&mut doc, vp[0], r1ap[0]);
        wire(&mut doc, r1ap[1], r1bp[0]);
        wire(&mut doc, vp[1], g1p);
        wire(&mut doc, r1bp[1], g2p);

        let diags = erc_on(&doc);
        assert!(blocks_run(&diags));
        assert_eq!(diags.len(), 1, "expected only ERC002, got {diags:?}");
        assert_eq!(diags[0].code, ErcCode::Erc002);
        assert_eq!(diags[0].severity, ErcSeverity::Error);
        assert_eq!(diags[0].parts, vec![r1a, r1b]);
    }

    /// `STC-erc-01`: hand-built RON v3 file with `resistance = 0` is refused at `Doc::load`
    /// (`PD8`, `PD10`), and defensive typed `ERC003` catches invalid typed data via an internal
    /// fixture.
    #[test]
    fn stc_erc_01_zero_resistance_refused_at_v3_load_and_defensive_erc003() {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let r1 = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(0, 0),
            "R1",
            Some("10k"),
        );

        // Save valid v3 RON, then hand-edit the resistor's default resistance to 0.
        let mut buf = Vec::new();
        doc.save(&mut buf).unwrap();
        let saved = String::from_utf8(buf).unwrap();
        let tampered = saved
            .replace("raw: \"10k\"", "raw: \"0\"")
            .replace("value: 10000.0", "value: 0.0");
        assert_ne!(
            saved, tampered,
            "expected saved v3 RON to contain 10k default"
        );

        let load_err = Doc::load(tampered.as_bytes());
        assert!(
            load_err.is_err(),
            "v3 loader must refuse resistance = 0 (PD8, PD10)"
        );

        // Defensive typed ERC003 test 1: internal fixture with a resistor definition that lacks a
        // positive `min` bound and has `resistance = 0` (admitted by PD10, caught by ERC003).
        let def_id = doc.part_def_id(r1).unwrap();
        let mut relaxed = doc.part_def(def_id).unwrap().clone();
        relaxed.source_id = "test:relaxed-resistor".into();
        relaxed.content_hash = None;
        for spec in &mut relaxed.params {
            if spec.name.as_ref() == "resistance" {
                spec.kind = ParamKind::Real {
                    unit: Some("ohm".into()),
                    min: None,
                    max: None,
                };
                spec.default = ParamValue::Real {
                    raw: "0".into(),
                    value: FiniteF64::new(0.0).unwrap(),
                };
            }
        }
        let mut doc2 = Doc::new();
        let p = doc.part(r1).unwrap();
        let ch = doc2
            .apply(Command::PlacePart {
                part: Part {
                    symbol: p.symbol,
                    at: pt(0, 0),
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "0".into(),
                },
                local_pins: relaxed.local_pins.clone(),
                local_bounds: relaxed.local_bounds,
                def: PlaceDef::Embed(Arc::new(relaxed.clone())),
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(pid)] = ch.added.as_slice() else {
            panic!("expected one part");
        };
        let g = place(&mut doc2, &catalog, "omnia:ground", pt(0, 10), "", None);
        let rp = doc2.pins(*pid).unwrap().to_vec();
        let gp = doc2.pins(g).unwrap()[0];
        wire(&mut doc2, rp[0], gp);
        wire(&mut doc2, rp[1], gp);

        let diags = erc_on(&doc2);
        assert!(
            diags
                .iter()
                .any(|d| d.code == ErcCode::Erc003 && d.parts == vec![*pid]),
            "expected defensive ERC003 for zero resistance, got {diags:?}"
        );

        // Defensive typed ERC003 test 2: direct `validate_param_against_spec` check for out-of-bounds
        // and mismatched raw/value real.
        let strict_spec = doc.part_def(def_id).unwrap().param("resistance").unwrap();
        let zero_val = ParamValue::Real {
            raw: "0".into(),
            value: FiniteF64::new(0.0).unwrap(),
        };
        assert!(validate_param_against_spec(strict_spec, &zero_val).is_err());
        let bad_raw = ParamValue::Real {
            raw: "not-a-number".into(),
            value: FiniteF64::new(10.0).unwrap(),
        };
        assert!(validate_param_against_spec(strict_spec, &bad_raw).is_err());
    }

    /// `STC-erc-01`: migrated/unmodelled v2 resistors wired into a circuit with parseable and
    /// unparseable values — both raise `ERC009`, and only the unparseable value raises `ERC003`.
    #[test]
    fn stc_erc_01_unmodelled_legacy_resistors_erc009_and_erc003() {
        let symbols = SymbolLibrary::builtin();
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();

        let r_ok = place_unmodelled(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            pt(0, 0),
            "R1",
            "10 kΩ",
        );
        let r_bad = place_unmodelled(
            &mut doc,
            &symbols,
            "Resistor-IEEE-Standard",
            pt(12, 0),
            "R2",
            "not-a-value",
        );
        let g = place(&mut doc, &catalog, "omnia:ground", pt(0, 12), "", None);

        let r_ok_p = doc.pins(r_ok).unwrap().to_vec();
        let r_bad_p = doc.pins(r_bad).unwrap().to_vec();
        let gp = doc.pins(g).unwrap()[0];
        wire(&mut doc, r_ok_p[0], r_bad_p[0]);
        wire(&mut doc, r_ok_p[1], gp);
        wire(&mut doc, r_bad_p[1], gp);

        let diags = erc_on(&doc);
        assert!(blocks_run(&diags));

        let erc009_parts: Vec<PartId> = diags
            .iter()
            .filter(|d| d.code == ErcCode::Erc009)
            .flat_map(|d| d.parts.iter().copied())
            .collect();
        assert_eq!(erc009_parts, vec![r_ok, r_bad]);
        for d in diags.iter().filter(|d| d.code == ErcCode::Erc009) {
            assert_eq!(d.severity, ErcSeverity::Error);
            assert!(d.hint.is_some());
        }

        let erc003_parts: Vec<PartId> = diags
            .iter()
            .filter(|d| d.code == ErcCode::Erc003)
            .flat_map(|d| d.parts.iter().copied())
            .collect();
        assert_eq!(erc003_parts, vec![r_bad]);
    }

    /// `STC-erc-01`: shorted DC voltage sources, self-shorted source, and shorted rails raise
    /// `ERC004`.
    #[test]
    fn stc_erc_01_shorted_voltage_sources_erc004() {
        let catalog = Catalog::builtin();

        // 1. Parallel DC voltage sources V1 and V2.
        let mut doc = Doc::new();
        let v1 = place(
            &mut doc,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let v2 = place(
            &mut doc,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 8),
            "V2",
            Some("12"),
        );
        let g = place(&mut doc, &catalog, "omnia:ground", pt(-10, 14), "", None);
        let v1p = doc.pins(v1).unwrap().to_vec();
        let v2p = doc.pins(v2).unwrap().to_vec();
        let gp = doc.pins(g).unwrap()[0];
        wire(&mut doc, v1p[0], v2p[0]);
        wire(&mut doc, v1p[1], v2p[1]);
        wire(&mut doc, v2p[1], gp);

        let diags = erc_on(&doc);
        assert!(blocks_run(&diags));
        let e4: Vec<_> = diags.iter().filter(|d| d.code == ErcCode::Erc004).collect();
        assert_eq!(e4.len(), 1);
        assert_eq!(e4[0].severity, ErcSeverity::Error);
        assert_eq!(e4[0].parts, vec![v1, v2]);

        // 2. Source shorted across itself.
        let mut doc2 = Doc::new();
        let vs = place(
            &mut doc2,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let gs = place(&mut doc2, &catalog, "omnia:ground", pt(0, 12), "", None);
        let vsp = doc2.pins(vs).unwrap().to_vec();
        let gsp = doc2.pins(gs).unwrap()[0];
        wire(&mut doc2, vsp[0], vsp[1]);
        wire(&mut doc2, vsp[1], gsp);

        let diags2 = erc_on(&doc2);
        let e4_self: Vec<_> = diags2
            .iter()
            .filter(|d| d.code == ErcCode::Erc004)
            .collect();
        assert_eq!(e4_self.len(), 1);
        assert_eq!(e4_self[0].parts, vec![vs]);

        // 3. Rail shorted to ground.
        let mut doc3 = Doc::new();
        let rail = place(
            &mut doc3,
            &catalog,
            "omnia:rail-pos-12v",
            pt(0, 0),
            "",
            Some("+12V"),
        );
        let gr = place(&mut doc3, &catalog, "omnia:ground", pt(0, 10), "", None);
        let rail_p = doc3.pins(rail).unwrap()[0];
        let gr_p = doc3.pins(gr).unwrap()[0];
        wire(&mut doc3, rail_p, gr_p);

        let diags3 = erc_on(&doc3);
        let e4_rail: Vec<_> = diags3
            .iter()
            .filter(|d| d.code == ErcCode::Erc004)
            .collect();
        assert_eq!(e4_rail.len(), 1);
        assert_eq!(e4_rail[0].parts, vec![rail]);
    }

    /// `STC-erc-01`: floating pin raises `ERC006` Warning (does not block Run), while
    /// `PinRole::NoConnect` is exempt.
    #[test]
    fn stc_erc_01_floating_pin_and_no_connect_exempt() {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let r1 = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(0, 0),
            "R1",
            Some("10k"),
        );
        let g = place(&mut doc, &catalog, "omnia:ground", pt(0, 10), "", None);
        let rp = doc.pins(r1).unwrap().to_vec();
        let gp = doc.pins(g).unwrap()[0];
        wire(&mut doc, rp[0], gp);
        // rp[1] is left floating!

        let diags = erc_on(&doc);
        assert!(
            !blocks_run(&diags),
            "ERC006 is a Warning and must permit Run"
        );
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, ErcCode::Erc006);
        assert_eq!(diags[0].severity, ErcSeverity::Warning);
        assert_eq!(diags[0].parts, vec![r1]);
        assert_eq!(diags[0].pin, Some(1));
        assert_eq!(diags[0].nets.len(), 1);

        // Now mark pin 1 as PinRole::NoConnect in an embedded definition -> exempt from ERC006.
        let mut def = doc.part_def(doc.part_def_id(r1).unwrap()).unwrap().clone();
        def.source_id = "test:nc-resistor".into();
        def.content_hash = None;
        def.pins[1].role = PinRole::NoConnect;
        def.sim = EmbeddedSimBinding::None;
        let mut doc2 = Doc::new();
        let p = doc.part(r1).unwrap();
        let ch = doc2
            .apply(Command::PlacePart {
                part: Part {
                    symbol: p.symbol,
                    at: pt(0, 0),
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                local_pins: def.local_pins.clone(),
                local_bounds: def.local_bounds,
                def: PlaceDef::Embed(Arc::new(def)),
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(pid)] = ch.added.as_slice() else {
            panic!("expected one part");
        };
        let g2 = place(&mut doc2, &catalog, "omnia:ground", pt(0, 10), "", None);
        let pid_p0 = doc2.pins(*pid).unwrap()[0];
        let g2_p0 = doc2.pins(g2).unwrap()[0];
        wire(&mut doc2, pid_p0, g2_p0);

        let diags2 = erc_on(&doc2);
        assert!(
            !diags2.iter().any(|d| d.code == ErcCode::Erc006),
            "NoConnect pin must be exempt from ERC006, got {diags2:?}"
        );
    }

    /// `STC-erc-01`: `ERC008` covers all 4 supply cases:
    /// 1. Neither connected + no implicit -> Error (blocks Run)
    /// 2. Partial (1 connected, even with implicit) -> Error (blocks Run)
    /// 3. Generic op-amp implicit ±15 V -> Warning (permits Run)
    /// 4. Both connected -> passes (no ERC008)
    #[test]
    fn stc_erc_01_opamp_supply_erc008_all_four_cases() {
        let catalog = Catalog::builtin();

        // Helper: wire an op-amp's signal pins (0, 1, 2) to resistors/ground so only supply pins
        // are under test.
        let wire_signal_pins = |doc: &mut Doc, u1: PartId, g: PartId| {
            let up = doc.pins(u1).unwrap().to_vec();
            let gp = doc.pins(g).unwrap()[0];
            let r_in = place(
                doc,
                &catalog,
                "omnia:resistor",
                pt(-14, 0),
                "R1",
                Some("10k"),
            );
            let r_fb = place(
                doc,
                &catalog,
                "omnia:resistor",
                pt(0, -14),
                "R2",
                Some("10k"),
            );
            let rip = doc.pins(r_in).unwrap().to_vec();
            let rfp = doc.pins(r_fb).unwrap().to_vec();
            wire(doc, up[0], gp);
            wire(doc, rip[0], gp);
            wire(doc, rip[1], up[1]);
            wire(doc, up[1], rfp[0]);
            wire(doc, rfp[1], up[2]);
        };

        // Case 1: Generic op-amp using implicit ±15 V -> ERC008 Warning, permits Run.
        let mut doc_imp = Doc::new();
        let u_imp = place(
            &mut doc_imp,
            &catalog,
            "omnia:opamp-generic",
            pt(0, 0),
            "U1",
            None,
        );
        let g_imp = place(
            &mut doc_imp,
            &catalog,
            "omnia:ground",
            pt(-14, 14),
            "",
            None,
        );
        wire_signal_pins(&mut doc_imp, u_imp, g_imp);

        let diags_imp = erc_on(&doc_imp);
        assert!(
            !blocks_run(&diags_imp),
            "implicit supply Warning must permit Run: {diags_imp:?}"
        );
        let e8_imp: Vec<_> = diags_imp
            .iter()
            .filter(|d| d.code == ErcCode::Erc008)
            .collect();
        assert_eq!(e8_imp.len(), 1);
        assert_eq!(e8_imp[0].severity, ErcSeverity::Warning);
        assert_eq!(e8_imp[0].parts, vec![u_imp]);

        // Case 2: Partial supply (only V+ connected) -> ERC008 Error, blocks Run.
        let mut doc_part = Doc::new();
        let u_part = place(
            &mut doc_part,
            &catalog,
            "omnia:opamp-generic",
            pt(0, 0),
            "U1",
            None,
        );
        let g_part = place(
            &mut doc_part,
            &catalog,
            "omnia:ground",
            pt(-14, 14),
            "",
            None,
        );
        let vp_rail = place(
            &mut doc_part,
            &catalog,
            "omnia:rail-pos-15v",
            pt(14, -10),
            "",
            Some("+15V"),
        );
        wire_signal_pins(&mut doc_part, u_part, g_part);
        let u_part_vpos = doc_part.pins(u_part).unwrap()[3];
        let vp_rail_p = doc_part.pins(vp_rail).unwrap()[0];
        wire(&mut doc_part, u_part_vpos, vp_rail_p);

        let diags_part = erc_on(&doc_part);
        assert!(blocks_run(&diags_part));
        let e8_part: Vec<_> = diags_part
            .iter()
            .filter(|d| d.code == ErcCode::Erc008)
            .collect();
        assert_eq!(e8_part.len(), 1);
        assert_eq!(e8_part[0].severity, ErcSeverity::Error);
        assert_eq!(e8_part[0].parts, vec![u_part]);

        // Case 3: Neither connected and no `SupplyDecl::implicit` -> ERC008 Error, blocks Run.
        let mut doc_req = Doc::new();
        let u_req = place(
            &mut doc_req,
            &catalog,
            "omnia:opamp-jfet",
            pt(0, 0),
            "U1",
            None,
        );
        let g_req = place(
            &mut doc_req,
            &catalog,
            "omnia:ground",
            pt(-14, 14),
            "",
            None,
        );
        wire_signal_pins(&mut doc_req, u_req, g_req);

        let diags_req = erc_on(&doc_req);
        assert!(blocks_run(&diags_req));
        let e8_req: Vec<_> = diags_req
            .iter()
            .filter(|d| d.code == ErcCode::Erc008)
            .collect();
        assert_eq!(e8_req.len(), 1);
        assert_eq!(e8_req[0].severity, ErcSeverity::Error);
        assert_eq!(e8_req[0].parts, vec![u_req]);

        // Case 4: Both supply pins connected -> passes with zero ERC008.
        let rp_rail = place(
            &mut doc_req,
            &catalog,
            "omnia:rail-pos-12v",
            pt(14, -10),
            "",
            Some("+12V"),
        );
        let rn_rail = place(
            &mut doc_req,
            &catalog,
            "omnia:rail-neg-12v",
            pt(14, 14),
            "",
            Some("-12V"),
        );
        let u_req_pins = doc_req.pins(u_req).unwrap().to_vec();
        let rp_rail_p = doc_req.pins(rp_rail).unwrap()[0];
        let rn_rail_p = doc_req.pins(rn_rail).unwrap()[0];
        wire(&mut doc_req, u_req_pins[3], rp_rail_p);
        wire(&mut doc_req, u_req_pins[4], rn_rail_p);
        let diags_ok = erc_on(&doc_req);
        assert!(
            diags_ok.is_empty(),
            "expected zero ERC diagnostics, got {diags_ok:?}"
        );
        assert!(!blocks_run(&diags_ok));
    }

    /// `STC-erc-01`: two `+12V` rails with `dc = 12` and `dc = 15` raise `ERC010` naming both.
    #[test]
    fn stc_erc_01_conflicting_rail_voltage_erc010() {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let r1 = place(
            &mut doc,
            &catalog,
            "omnia:rail-pos-12v",
            pt(0, 0),
            "",
            Some("+12V"),
        );
        let r2 = place(
            &mut doc,
            &catalog,
            "omnia:rail-pos-15v",
            pt(12, 0),
            "",
            Some("+12v"),
        );
        let load = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(6, 8),
            "R1",
            Some("10k"),
        );
        let g = place(&mut doc, &catalog, "omnia:ground", pt(6, 18), "", None);

        let lp = doc.pins(load).unwrap().to_vec();
        let r1p = doc.pins(r1).unwrap()[0];
        let r2p = doc.pins(r2).unwrap()[0];
        let gp = doc.pins(g).unwrap()[0];
        wire(&mut doc, r1p, lp[0]);
        wire(&mut doc, r2p, lp[0]);
        wire(&mut doc, lp[1], gp);

        let diags = erc_on(&doc);
        assert!(blocks_run(&diags));
        let e10: Vec<_> = diags.iter().filter(|d| d.code == ErcCode::Erc010).collect();
        assert_eq!(e10.len(), 1);
        assert_eq!(e10[0].severity, ErcSeverity::Error);
        assert_eq!(e10[0].parts, vec![r1, r2]);
    }

    /// `STC-erc-03`: headless `ProbeSpec` targeting an absent net emits `ERC005` with probe name
    /// and requested net, no `PartId`, and blocks Run.
    #[test]
    fn stc_erc_03_headless_probe_missing_net_erc005() {
        let catalog = Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let v1 = place(
            &mut doc,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let r1 = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(10, 0),
            "R1",
            Some("1k"),
        );
        let g = place(&mut doc, &catalog, "omnia:ground", pt(0, 12), "", None);
        let vp = doc.pins(v1).unwrap().to_vec();
        let rp = doc.pins(r1).unwrap().to_vec();
        let gp = doc.pins(g).unwrap()[0];
        wire(&mut doc, vp[0], rp[0]);
        wire(&mut doc, vp[1], gp);
        wire(&mut doc, rp[1], gp);
        add_label(&mut doc, vp[0], "OUT");

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();

        // Valid probes pass cleanly.
        let ok_probes = [
            ProbeSpec::net_voltage("vout", "OUT"),
            ProbeSpec::net_voltage("vgnd", "0"),
            ProbeSpec::branch_current("iv1", v1),
        ];
        let ok_diags = validate_probes(&doc, &bindings, &ok_probes).unwrap();
        assert!(
            ok_diags.is_empty(),
            "expected valid probes to pass, got {ok_diags:?}"
        );

        // Missing net probe raises ERC005 with probe name & requested net and no PartId.
        let bad_probes = [ProbeSpec::net_voltage("ch_a", "NO_SUCH_NET")];
        let diags = validate_probes(&doc, &bindings, &bad_probes).unwrap();
        assert!(blocks_run(&diags));
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, ErcCode::Erc005);
        assert_eq!(diags[0].severity, ErcSeverity::Error);
        assert!(
            diags[0].parts.is_empty(),
            "headless probe ERC005 must have no PartId"
        );
        assert_eq!(diags[0].probe.as_deref(), Some("ch_a"));
        assert_eq!(diags[0].requested_net.as_deref(), Some("NO_SUCH_NET"));
    }

    /// `CD18`: `run_erc` and `validate_probes` refuse both a stale revision in one lineage and
    /// same-revision bindings from a divergent fork.
    #[test]
    fn cd18_refuses_stale_revision_and_same_revision_divergent_fork() {
        let catalog = Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let mut base = Doc::new();
        let _r1 = place(
            &mut base,
            &catalog,
            "omnia:resistor",
            pt(0, 0),
            "R1",
            Some("1k"),
        );

        // 1. Stale revision in same lineage.
        let mut stale_doc = base.fork();
        let old_circuit = Circuit::build(&stale_doc, &symbols);
        let old_bindings = old_circuit.bindings(&stale_doc).unwrap();
        let mut edited = stale_doc.fork();
        let _r2 = place(
            &mut edited,
            &catalog,
            "omnia:resistor",
            pt(10, 0),
            "R2",
            Some("2k"),
        );
        assert!(run_erc(&edited, &old_bindings).is_err());
        assert!(validate_probes(&edited, &old_bindings, &[]).is_err());

        // Same-lineage stale revision.
        let rev_before = stale_doc.revision();
        let c_before = Circuit::build(&stale_doc, &symbols);
        let b_before = c_before.bindings(&stale_doc).unwrap();
        let _r3 = place(
            &mut stale_doc,
            &catalog,
            "omnia:resistor",
            pt(10, 0),
            "R3",
            Some("3k"),
        );
        assert!(stale_doc.revision() > rev_before);
        assert_eq!(b_before.lineage(), stale_doc.lineage());
        assert!(run_erc(&stale_doc, &b_before).is_err());
        assert!(validate_probes(&stale_doc, &b_before, &[]).is_err());

        // 2. Divergent forks at the exact same revision.
        let mut fork_a = base.fork();
        let mut fork_b = base.fork();
        let _pa = place(
            &mut fork_a,
            &catalog,
            "omnia:resistor",
            pt(10, 0),
            "R2",
            Some("2k"),
        );
        let _pb = place(
            &mut fork_b,
            &catalog,
            "omnia:capacitor",
            pt(10, 0),
            "C1",
            Some("1u"),
        );
        assert_eq!(fork_a.revision(), fork_b.revision());
        assert_ne!(fork_a.lineage(), fork_b.lineage());

        let circuit_a = Circuit::build(&fork_a, &symbols);
        let bindings_a = circuit_a.bindings(&fork_a).unwrap();
        let err_erc = run_erc(&fork_b, &bindings_a).unwrap_err();
        assert_eq!(err_erc.bindings_revision, err_erc.doc_revision);
        assert_ne!(err_erc.bindings_lineage, err_erc.doc_lineage);

        let err_probe = validate_probes(&fork_b, &bindings_a, &[]).unwrap_err();
        assert_eq!(err_probe.bindings_revision, err_probe.doc_revision);
        assert_ne!(err_probe.bindings_lineage, err_probe.doc_lineage);
    }

    /// `SINV2` & `SINV3` property test: rebuilding a multi-fault schematic in any insertion order
    /// yields identical ERC diagnostics (modulo PartId remapping) and never mutates `Doc`.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct CanonicalDiag {
        severity: ErcSeverity,
        code: ErcCode,
        logical_parts: Vec<usize>,
        pin: Option<u32>,
        probe: Option<String>,
        requested_net: Option<String>,
        message: String,
        hint: Option<String>,
    }

    fn run_permuted_erc(
        part_perm: &[usize],
        wire_perm: &[usize],
        label_perm: &[usize],
    ) -> Vec<CanonicalDiag> {
        let catalog = Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();

        // 8 logical parts triggering ERC001 (with GND hint), ERC002 (dup R1), ERC003 + ERC009
        // (unmodelled bad resistor), ERC004 (shorted V1/V2), ERC006 (floating pin), ERC008
        // (implicit op-amp), ERC010 (conflicting +12V rails).
        enum Kind {
            Modelled(&'static str, Pt, &'static str, Option<&'static str>),
            Unmodelled(&'static str, Pt, &'static str, &'static str),
        }
        let specs = [
            Kind::Modelled("omnia:vsource-dc", pt(0, 0), "V1", Some("5")),
            Kind::Modelled("omnia:vsource-dc", pt(10, 0), "V2", Some("12")),
            Kind::Modelled("omnia:resistor", pt(20, 0), "R1", Some("10k")),
            Kind::Modelled("omnia:resistor", pt(20, 10), "r1", Some("20k")),
            Kind::Unmodelled("Resistor-IEEE-Standard", pt(30, 0), "R3", "bad-val"),
            Kind::Modelled("omnia:opamp-generic", pt(44, 0), "U1", None),
            Kind::Modelled("omnia:rail-pos-12v", pt(0, -12), "", Some("+12V")),
            Kind::Modelled("omnia:rail-pos-15v", pt(12, -12), "", Some("+12v")),
        ];

        let mut pids: Vec<Option<PartId>> = vec![None; specs.len()];
        for &idx in part_perm {
            let pid = match specs[idx] {
                Kind::Modelled(src, at, des, val) => place(&mut doc, &catalog, src, at, des, val),
                Kind::Unmodelled(sym, at, des, val) => {
                    place_unmodelled(&mut doc, &symbols, sym, at, des, val)
                }
            };
            pids[idx] = Some(pid);
        }

        let pin = |i: usize, p: usize| doc.pins(pids[i].unwrap()).unwrap()[p];
        let wires = [
            (pin(0, 0), pin(1, 0)), // V1+ to V2+
            (pin(0, 1), pin(1, 1)), // V1- to V2- (parallel short -> ERC004)
            (pin(0, 0), pin(2, 0)), // V1+ to R1a
            (pin(2, 1), pin(3, 0)), // R1a to R1b
            (pin(3, 1), pin(4, 0)), // R1b to unmodelled R3 (connected -> ERC009)
            (pin(6, 0), pin(7, 0)), // +12V and +12v rails (conflicting -> ERC010)
        ];
        let labels = [(pin(0, 1), "GND"), (pin(2, 1), "MID")];
        for &widx in wire_perm {
            wire(&mut doc, wires[widx].0, wires[widx].1);
        }
        for &lidx in label_perm {
            add_label(&mut doc, labels[lidx].0, labels[lidx].1);
        }

        // SINV3: snapshot state before ERC and verify immutability.
        let rev_before = doc.revision();
        let lin_before = doc.lineage();
        let snap_before = doc.fork();

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let diags = run_erc(&doc, &bindings).unwrap();
        let probe_diags =
            validate_probes(&doc, &bindings, &[ProbeSpec::net_voltage("p1", "MISSING")]).unwrap();

        assert_eq!(doc.revision(), rev_before, "SINV3: revision changed");
        assert_eq!(doc.lineage(), lin_before, "SINV3: lineage changed");
        assert_eq!(doc, snap_before, "SINV3: Doc mutated by ERC");

        // Map PartId back to logical index.
        let mut pid_to_logical: BTreeMap<u32, usize> = BTreeMap::new();
        for (logical, pid) in pids.iter().enumerate() {
            pid_to_logical.insert(pid.unwrap().0, logical);
        }

        diags
            .into_iter()
            .chain(probe_diags)
            .map(|d| CanonicalDiag {
                severity: d.severity,
                code: d.code,
                logical_parts: d.parts.iter().map(|p| pid_to_logical[&p.0]).collect(),
                pin: d.pin,
                probe: d.probe,
                requested_net: d.requested_net,
                message: d.message,
                hint: d.hint,
            })
            .collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn sinv2_sinv3_erc_insertion_order_determinism_and_immutability(
            part_perm in Just((0usize..8).collect::<Vec<_>>()).prop_shuffle(),
            wire_perm in Just((0usize..6).collect::<Vec<_>>()).prop_shuffle(),
            label_perm in Just((0usize..2).collect::<Vec<_>>()).prop_shuffle(),
        ) {
            let baseline = run_permuted_erc(
                &(0usize..8).collect::<Vec<_>>(),
                &(0usize..6).collect::<Vec<_>>(),
                &(0usize..2).collect::<Vec<_>>(),
            );
            let permuted = run_permuted_erc(&part_perm, &wire_perm, &label_perm);
            prop_assert_eq!(permuted, baseline);
        }
    }

    /// Ground-only sheet raises no `ERC001` (`SD8`, context `ground.missing` predicate).
    #[test]
    fn erc001_ground_only_sheet_raises_no_erc001() {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let _g1 = place(&mut doc, &catalog, "omnia:ground", pt(0, 0), "", None);
        let _g2 = place(&mut doc, &catalog, "omnia:ground", pt(10, 0), "", None);
        let diags = erc_on(&doc);
        assert!(
            !diags.iter().any(|d| d.code == ErcCode::Erc001),
            "ground-only sheet must not raise ERC001: {diags:?}"
        );
        assert!(
            !diags.iter().any(|d| d.code == ErcCode::Erc002),
            "blank-designator grounds must not raise ERC002: {diags:?}"
        );
    }

    /// `ERC004`: distinct rail names shorted onto one net (even at equal voltage) and a 3-source
    /// loop of ideal voltage sources.
    #[test]
    fn erc004_distinct_rails_shorted_and_three_source_loop() {
        let catalog = Catalog::builtin();

        // 1. Two distinct rail names at equal voltage (12 V) shorted onto one node.
        let mut doc = Doc::new();
        let r1 = place(
            &mut doc,
            &catalog,
            "omnia:rail-pos-12v",
            pt(0, 0),
            "",
            Some("+12V"),
        );
        let r2 = place(
            &mut doc,
            &catalog,
            "omnia:rail-pos-12v",
            pt(10, 0),
            "",
            Some("VCC"),
        );
        let g = place(&mut doc, &catalog, "omnia:ground", pt(0, 12), "", None);
        let r1p = doc.pins(r1).unwrap()[0];
        let r2p = doc.pins(r2).unwrap()[0];
        let _gp = doc.pins(g).unwrap()[0];
        wire(&mut doc, r1p, r2p);

        let diags = erc_on(&doc);
        let e4: Vec<_> = diags.iter().filter(|d| d.code == ErcCode::Erc004).collect();
        assert_eq!(e4.len(), 1);
        assert_eq!(e4[0].parts, vec![r1, r2]);

        // 2. Three-source loop: V1 (n0 -> n1), V2 (n1 -> n2), V3 (n2 -> n0).
        let mut doc2 = Doc::new();
        let v1 = place(
            &mut doc2,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let v2 = place(
            &mut doc2,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 8),
            "V2",
            Some("3"),
        );
        let v3 = place(
            &mut doc2,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 16),
            "V3",
            Some("2"),
        );
        let g2 = place(&mut doc2, &catalog, "omnia:ground", pt(-10, 24), "", None);
        let v1p = doc2.pins(v1).unwrap().to_vec();
        let v2p = doc2.pins(v2).unwrap().to_vec();
        let v3p = doc2.pins(v3).unwrap().to_vec();
        let g2p = doc2.pins(g2).unwrap()[0];
        // Chain V1+ -> V2-, V2+ -> V3-, V3+ -> V1- (using non-overlapping x routes).
        wire(&mut doc2, v1p[0], pt(8, 0));
        wire(&mut doc2, pt(8, 0), pt(8, 4));
        wire(&mut doc2, pt(8, 4), pt(-8, 4));
        wire(&mut doc2, pt(-8, 4), pt(-8, 8));
        wire(&mut doc2, pt(-8, 8), v2p[1]);

        wire(&mut doc2, v2p[0], pt(8, 8));
        wire(&mut doc2, pt(8, 8), pt(8, 12));
        wire(&mut doc2, pt(8, 12), pt(-8, 12));
        wire(&mut doc2, pt(-8, 12), pt(-8, 16));
        wire(&mut doc2, pt(-8, 16), v3p[1]);

        wire(&mut doc2, v3p[0], pt(12, 16));
        wire(&mut doc2, pt(12, 16), pt(12, -4));
        wire(&mut doc2, pt(12, -4), pt(-10, -4));
        wire(&mut doc2, pt(-10, -4), pt(-10, 0));
        wire(&mut doc2, pt(-10, 0), v1p[1]);
        wire(&mut doc2, pt(-10, 0), g2p);

        let diags2 = erc_on(&doc2);
        let e4_ring: Vec<_> = diags2
            .iter()
            .filter(|d| d.code == ErcCode::Erc004)
            .collect();
        assert_eq!(
            e4_ring.len(),
            1,
            "expected one 3-source loop ERC004, got {diags2:?}"
        );
        assert_eq!(e4_ring[0].parts, vec![v1, v2, v3]);
    }

    /// `ERC005` (`validate_probes`): covers `DiffVoltage` missing net, `NetIdVoltage` missing id,
    /// `BranchCurrent` on non-voltage-source, duplicate probe names, and empty probe name.
    #[test]
    fn erc005_validate_probes_edge_cases() {
        let catalog = Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let v1 = place(
            &mut doc,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let r1 = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(0, 8),
            "R1",
            Some("1k"),
        );
        let g = place(&mut doc, &catalog, "omnia:ground", pt(-10, 14), "", None);
        let vp = doc.pins(v1).unwrap().to_vec();
        let rp = doc.pins(r1).unwrap().to_vec();
        let gp = doc.pins(g).unwrap()[0];
        wire(&mut doc, vp[0], rp[1]);
        wire(&mut doc, vp[1], rp[0]);
        wire(&mut doc, rp[0], gp);
        add_label(&mut doc, vp[0], "IN");

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();

        let probes = [
            ProbeSpec::diff_voltage("diff_bad", "IN", "ABSENT"),
            ProbeSpec::net_id_voltage("nid_bad", NetId(99_999)),
            ProbeSpec::branch_current("i_r1", r1),
            ProbeSpec::net_voltage("dup", "IN"),
            ProbeSpec::net_voltage("DUP", "IN"),
            ProbeSpec::net_voltage("  ", "IN"),
        ];
        let diags = validate_probes(&doc, &bindings, &probes).unwrap();
        assert!(blocks_run(&diags));
        assert_eq!(
            diags.len(),
            5,
            "expected 5 ERC005 diagnostics, got {diags:?}"
        );
        assert!(
            diags
                .iter()
                .all(|d| d.code == ErcCode::Erc005 && d.parts.is_empty())
        );
        assert!(diags.iter().any(|d| {
            d.probe.as_deref() == Some("diff_bad") && d.requested_net.as_deref() == Some("ABSENT")
        }));
    }

    /// Embeds `def` as a fresh part at `at` through `Command::PlacePart` (internal fixture).
    fn embed(
        doc: &mut Doc,
        def: EmbeddedPartDef,
        symbol: omnia_doc::SymbolId,
        at: Pt,
        designator: &str,
    ) -> PartId {
        let ch = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol,
                    at,
                    orient: Orient::IDENTITY,
                    designator: designator.into(),
                    value: "".into(),
                },
                local_pins: def.local_pins.clone(),
                local_bounds: def.local_bounds,
                def: PlaceDef::Embed(Arc::new(def)),
                params: Params::new(),
            })
            .unwrap();
        let [ItemId::Part(pid)] = ch.added.as_slice() else {
            panic!("expected one part");
        };
        *pid
    }

    /// `ERC009` (`SD8`, `SD10`): a `PowerRail`-class part with binding `None` is refused by
    /// lowering whether or not it is connected, so ERC must block Run for it too.
    #[test]
    fn erc009_unmodelled_power_rail_connected_or_not() {
        let symbols = SymbolLibrary::builtin();
        let catalog = Catalog::builtin();

        // Connected: +12V rail (migrated, binding None) feeding a resistor to ground.
        let mut doc = Doc::new();
        let rail = place_unmodelled(
            &mut doc,
            &symbols,
            "Power-Omnia-RailPos",
            pt(0, 0),
            "",
            "+12V",
        );
        let r1 = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(0, 6),
            "R1",
            Some("1k"),
        );
        let g = place(&mut doc, &catalog, "omnia:ground", pt(0, 16), "", None);
        let railp = doc.pins(rail).unwrap()[0];
        let rp = doc.pins(r1).unwrap().to_vec();
        let gp = doc.pins(g).unwrap()[0];
        wire(&mut doc, railp, rp[0]);
        wire(&mut doc, rp[1], gp);
        let diags = erc_on(&doc);
        assert!(blocks_run(&diags));
        assert!(
            diags
                .iter()
                .any(|d| d.code == ErcCode::Erc009 && d.parts == vec![rail]),
            "expected ERC009 for the unmodelled rail, got {diags:?}"
        );

        // Unconnected: lowering still refuses it.
        let mut lone = Doc::new();
        let lone_rail = place_unmodelled(
            &mut lone,
            &symbols,
            "Power-Omnia-RailNeg",
            pt(0, 0),
            "",
            "-12V",
        );
        let diags = erc_on(&lone);
        assert!(
            diags
                .iter()
                .any(|d| d.code == ErcCode::Erc009 && d.parts == vec![lone_rail]),
            "expected ERC009 for an unconnected unmodelled rail, got {diags:?}"
        );
    }

    /// Defensive `ERC009` (`SD8`): a primitive whose terminal list does not match its arity is
    /// refused by lowering. `Doc::apply` refuses such a definition, so the predicate is tested
    /// directly.
    #[test]
    fn erc009_primitive_arity_fault_predicate() {
        let rail_two = EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Rail,
            terminals: vec![0, 1],
        };
        assert!(primitive_arity_fault(&rail_two).is_some());
        let rail_one = EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Rail,
            terminals: vec![0],
        };
        assert!(primitive_arity_fault(&rail_one).is_none());
        let vcvs_two = EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Vcvs,
            terminals: vec![0, 1],
        };
        assert!(primitive_arity_fault(&vcvs_two).is_some());
        // Lowering never reads ground terminals.
        let ground_none = EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Ground,
            terminals: Vec::new(),
        };
        assert!(primitive_arity_fault(&ground_none).is_none());
        assert!(primitive_arity_fault(&EmbeddedSimBinding::None).is_none());
    }

    /// Defensive typed `ERC003` (`SD8`, internal fixture): a VCVS definition without `gain`
    /// is refused by lowering (`MissingParameter`), so ERC reports it.
    #[test]
    fn erc003_controlled_source_missing_gain_internal_fixture() {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let e1 = place(&mut doc, &catalog, "omnia:vcvs", pt(0, 0), "E1", None);
        assert!(
            !erc_on(&doc).iter().any(|d| d.code == ErcCode::Erc003),
            "library VCVS must not raise ERC003"
        );

        let symbol = doc.part(e1).unwrap().symbol;
        let mut gainless = doc.part_def(doc.part_def_id(e1).unwrap()).unwrap().clone();
        gainless.source_id = "test:gainless-vcvs".into();
        gainless.content_hash = None;
        gainless.primary_param = None;
        gainless.params.retain(|spec| spec.name.as_ref() != "gain");

        let mut doc2 = Doc::new();
        let pid = embed(&mut doc2, gainless, symbol, pt(0, 0), "E1");
        let diags = erc_on(&doc2);
        assert!(
            diags.iter().any(|d| d.code == ErcCode::Erc003
                && d.parts == vec![pid]
                && d.message.contains("`gain`")),
            "expected ERC003 for missing VCVS gain, got {diags:?}"
        );
    }

    /// `PD6`/`PK7`: `ERC003`'s defensive predicate keeps the shared string cap on real `raw`
    /// text and on text values.
    #[test]
    fn erc003_param_predicate_keeps_pk7_string_cap() {
        let max = omnia_doc::part_def::MAX_PARAM_STRING_BYTES;
        let text_spec = EmbeddedParamSpec {
            name: "note".into(),
            label: "Note".into(),
            kind: ParamKind::Text,
            default: ParamValue::Text("".into()),
            optional: false,
        };
        assert!(
            validate_param_against_spec(&text_spec, &ParamValue::Text("x".repeat(max).into()))
                .is_ok()
        );
        assert!(
            validate_param_against_spec(&text_spec, &ParamValue::Text("x".repeat(max + 1).into()))
                .is_err()
        );

        let real_spec = EmbeddedParamSpec {
            name: "gain".into(),
            label: "Gain".into(),
            kind: ParamKind::Real {
                unit: None,
                min: None,
                max: None,
            },
            default: ParamValue::Real {
                raw: "1".into(),
                value: FiniteF64::new(1.0).unwrap(),
            },
            optional: false,
        };
        let padded = format!("1{}", "0".repeat(max));
        let long_real = ParamValue::Real {
            value: parse_value(&padded, None).unwrap(),
            raw: padded.into(),
        };
        assert!(validate_param_against_spec(&real_spec, &long_real).is_err());
    }

    /// `ERC008` names the part by its symbol when designator and value are blank.
    #[test]
    fn erc008_message_names_symbol_for_blank_part() {
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        let u1 = place(
            &mut doc,
            &catalog,
            "omnia:opamp-generic",
            pt(0, 0),
            "",
            Some(""),
        );
        let diags = erc_on(&doc);
        let erc008 = diags
            .iter()
            .find(|d| d.code == ErcCode::Erc008 && d.parts == vec![u1])
            .expect("implicit-supply ERC008");
        assert!(
            erc008.message.contains("<IC-COM-OpAmp>"),
            "got {:?}",
            erc008.message
        );
    }

    /// Defensive typed `ERC003` (`SD8`, internal fixtures): VCCS and CCVS follow lowering's
    /// fallback order (`gm` then `gain`; `rm` then `transresistance` then `gain`), and a
    /// required parameter that resolves to a non-real kind is reported.
    #[test]
    fn erc003_controlled_source_fallback_chains_internal_fixture() {
        let catalog = Catalog::builtin();
        let mut lib_doc = Doc::new();
        let g1 = place(&mut lib_doc, &catalog, "omnia:vccs", pt(0, 0), "G1", None);
        let symbol = lib_doc.part(g1).unwrap().symbol;
        let base = lib_doc
            .part_def(lib_doc.part_def_id(g1).unwrap())
            .unwrap()
            .clone();
        let gm_spec = base.param("gm").unwrap().clone();
        let real_named = |name: &str| EmbeddedParamSpec {
            name: name.into(),
            ..gm_spec.clone()
        };
        let text_named = |name: &str| EmbeddedParamSpec {
            name: name.into(),
            label: "Text".into(),
            kind: ParamKind::Text,
            default: ParamValue::Text("x".into()),
            optional: false,
        };

        // Returns the ERC003 messages for `base` re-bound as `kind` with `params`.
        let erc003_for = |tag: &str, kind: PrimitiveKind, params: Vec<EmbeddedParamSpec>| {
            let mut def = base.clone();
            def.source_id = format!("test:{tag}").into();
            def.content_hash = None;
            def.primary_param = None;
            def.params = params;
            // `PD6` keeps parameter specs in name order.
            def.params.sort_by(|a, b| a.name.cmp(&b.name));
            if let EmbeddedSimBinding::Primitive { kind: k, .. } = &mut def.sim {
                *k = kind;
            }
            let mut doc = Doc::new();
            let pid = embed(&mut doc, def, symbol, pt(0, 0), "X1");
            erc_on(&doc)
                .into_iter()
                .filter(|d| d.code == ErcCode::Erc003 && d.parts == vec![pid])
                .map(|d| d.message)
                .collect::<Vec<_>>()
        };

        // Library VCCS (`gm`) passes.
        assert!(!erc_on(&lib_doc).iter().any(|d| d.code == ErcCode::Erc003));

        // VCCS: `gain` alone is accepted; neither `gm` nor `gain` is refused.
        assert!(erc003_for("vccs-gain", PrimitiveKind::Vccs, vec![real_named("gain")]).is_empty());
        let none = erc003_for("vccs-none", PrimitiveKind::Vccs, Vec::new());
        assert_eq!(none.len(), 1, "{none:?}");
        assert!(none[0].contains("`gm` or `gain`"), "{none:?}");

        // VCCS: `gm` present but text is refused even though `gain` is real (lowering reads
        // `gm` first).
        let text_gm = erc003_for(
            "vccs-text-gm",
            PrimitiveKind::Vccs,
            vec![text_named("gm"), real_named("gain")],
        );
        assert_eq!(text_gm.len(), 1, "{text_gm:?}");
        assert!(text_gm[0].contains("`gm` expected real"), "{text_gm:?}");

        // CCVS: each name in the chain is accepted alone; none is refused.
        for name in ["rm", "transresistance", "gain"] {
            assert!(
                erc003_for(
                    &format!("ccvs-{name}"),
                    PrimitiveKind::Ccvs,
                    vec![real_named(name)]
                )
                .is_empty(),
                "CCVS with only `{name}` must pass"
            );
        }
        let none = erc003_for("ccvs-none", PrimitiveKind::Ccvs, Vec::new());
        assert_eq!(none.len(), 1, "{none:?}");
        assert!(
            none[0].contains("`rm` or `transresistance` or `gain`"),
            "{none:?}"
        );

        // CCCS: `gain` present but text is refused.
        let text_gain = erc003_for(
            "cccs-text-gain",
            PrimitiveKind::Cccs,
            vec![text_named("gain")],
        );
        assert_eq!(text_gain.len(), 1, "{text_gain:?}");
        assert!(
            text_gain[0].contains("`gain` expected real"),
            "{text_gain:?}"
        );
    }

    #[test]
    fn sinv2_prefix_sort_helpers_preserve_exact_order_across_edges() {
        let samples = [
            "",
            "A",
            "a1",
            "A10",
            "U1",
            "u10",
            "U123456",
            "U1234567",
            "u12345678",
            "U12345679",
            "z",
        ];
        for &a in &samples {
            let (pa, na) = pack_ascii_lower8(a);
            assert!(!na);
            for &b in &samples {
                let (pb, nb) = pack_ascii_lower8(b);
                assert!(!nb);
                let expected = cmp_ascii_folded(a, b);
                if pa != pb {
                    assert_eq!(pa.cmp(&pb), expected, "{a:?} vs {b:?}");
                }
            }
        }
        assert!(pack_ascii_lower8("A\0B").1);

        let mk = |sev, code, geom, pin, msg: &str, id: (u8, u32)| {
            (
                DiagSortMeta {
                    geometry: geom,
                    item_id: id,
                },
                Some(ErcDiagnostic {
                    severity: sev,
                    code,
                    parts: Vec::new(),
                    pin,
                    nets: Vec::new(),
                    probe: None,
                    requested_net: None,
                    message: msg.to_owned(),
                    hint: None,
                }),
            )
        };
        let entries = vec![
            mk(
                ErcSeverity::Warning,
                ErcCode::Erc006,
                Some((i32::MAX, 0)),
                Some(1),
                "e",
                (0, 5),
            ),
            mk(
                ErcSeverity::Warning,
                ErcCode::Erc006,
                Some((0, -1)),
                Some(0),
                "d",
                (0, 4),
            ),
            mk(
                ErcSeverity::Warning,
                ErcCode::Erc006,
                Some((i32::MIN, i32::MIN)),
                Some(0),
                "c",
                (0, 3),
            ),
            mk(
                ErcSeverity::Warning,
                ErcCode::Erc006,
                None,
                None,
                "b",
                (0, 2),
            ),
            mk(
                ErcSeverity::Error,
                ErcCode::Erc010,
                Some((100, 100)),
                None,
                "a",
                (0, 1),
            ),
            mk(
                ErcSeverity::Warning,
                ErcCode::Erc006,
                Some((0, -1)),
                Some(0),
                "d",
                (0, 0),
            ),
            mk(
                ErcSeverity::Error,
                ErcCode::Erc004,
                Some((0, 0)),
                None,
                "tie",
                (0, 9),
            ),
            mk(
                ErcSeverity::Error,
                ErcCode::Erc004,
                Some((0, 0)),
                None,
                "tie",
                (0, 9),
            ),
        ];
        // Distinguish the two tied ERC004 entries by their `nets` payload (e.g. CCVS output vs
        // sense short) and confirm `finalize_sorted_diags` preserves emission order.
        let mut entries = entries;
        entries[6].1.as_mut().unwrap().nets.push(NetId(10));
        entries[7].1.as_mut().unwrap().nets.push(NetId(20));
        let sorted = finalize_sorted_diags(entries);
        let msgs: Vec<&str> = sorted.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(msgs, vec!["tie", "tie", "a", "b", "c", "d", "d", "e"]);
        assert_eq!(sorted[0].nets, vec![NetId(10)]);
        assert_eq!(sorted[1].nets, vec![NetId(20)]);
    }

    fn wire_dc_loop_with_instrument(doc: &mut Doc, v1: PartId, r1: PartId, xmm: PartId) {
        let catalog = Catalog::builtin();
        let v1_pins = doc.pins(v1).unwrap().to_vec();
        let r1_pins = doc.pins(r1).unwrap().to_vec();
        let xmm_pins = doc.pins(xmm).unwrap().to_vec();
        let g = place(
            doc,
            &catalog,
            "omnia:ground",
            Pt {
                x: r1_pins[0].x,
                y: r1_pins[0].y + 8 * G,
            },
            "",
            None,
        );
        let g_pin = doc.pins(g).unwrap()[0];
        wire(doc, v1_pins[0], r1_pins[1]);
        wire(doc, xmm_pins[0], v1_pins[0]);
        wire(doc, v1_pins[1], r1_pins[0]);
        wire(doc, xmm_pins[1], v1_pins[1]);
        wire(doc, r1_pins[0], g_pin);
    }

    /// `SD8` / `SD10` / `ERC003`: an unmodelled `Instrument-Omnia-XMM` (or an instrument with a
    /// non-positive `input_resistance` and `ideal_open = false`) emits blocking `ERC003`.
    #[test]
    fn sd10_unmodelled_and_non_positive_instrument_emit_erc003() {
        let catalog = Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();

        let v1 = place(
            &mut doc,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let r1 = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(0, 8),
            "R1",
            Some("1k"),
        );
        let xmm = place_unmodelled(
            &mut doc,
            &symbols,
            "Instrument-Omnia-XMM",
            pt(0, -10),
            "XMM1",
            "",
        );
        wire_dc_loop_with_instrument(&mut doc, v1, r1, xmm);

        let diags = erc_on(&doc);
        assert!(blocks_run(&diags));
        assert!(
            diags.iter().any(|d| {
                d.code == ErcCode::Erc003
                    && d.severity == ErcSeverity::Error
                    && d.parts == vec![xmm]
                    && d.message.contains("input_resistance")
            }),
            "expected blocking ERC003 mentioning input_resistance, got {diags:?}"
        );

        // Non-positive `input_resistance` with `ideal_open = false` also emits blocking ERC003.
        let mut doc_zero = Doc::new();
        let v1_z = place(
            &mut doc_zero,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let r1_z = place(
            &mut doc_zero,
            &catalog,
            "omnia:resistor",
            pt(0, 8),
            "R1",
            Some("1k"),
        );
        let mut zero_def = (*catalog.to_embedded("omnia:multimeter").unwrap()).clone();
        zero_def.source_id = "test:zero-rin-xmm".into();
        zero_def.content_hash = None;
        let rin_spec = zero_def
            .params
            .iter_mut()
            .find(|s| s.name.as_ref() == "input_resistance")
            .unwrap();
        rin_spec.kind = ParamKind::Real {
            unit: Some(Arc::from("Ohm")),
            min: None,
            max: None,
        };
        rin_spec.default = ParamValue::Real {
            raw: Arc::from("0"),
            value: FiniteF64::new(0.0).unwrap(),
        };
        let xmm_sym = symbols.by_name("Instrument-Omnia-XMM").unwrap();
        let xmm_z = embed(&mut doc_zero, zero_def, xmm_sym, pt(0, -10), "XMM1");
        wire_dc_loop_with_instrument(&mut doc_zero, v1_z, r1_z, xmm_z);

        let diags_zero = erc_on(&doc_zero);
        assert!(blocks_run(&diags_zero));
        assert!(
            diags_zero.iter().any(|d| {
                d.code == ErcCode::Erc003
                    && d.severity == ErcSeverity::Error
                    && d.parts == vec![xmm_z]
                    && d.message.contains("input_resistance")
                    && d.message.contains("strictly positive")
            }),
            "expected blocking ERC003 for zero input_resistance, got {diags_zero:?}"
        );

        // Wrong-type `input_resistance` (non-real) with `ideal_open = false` emits blocking ERC003.
        let mut doc_wrong_type = Doc::new();
        let v1_w = place(
            &mut doc_wrong_type,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let r1_w = place(
            &mut doc_wrong_type,
            &catalog,
            "omnia:resistor",
            pt(0, 8),
            "R1",
            Some("1k"),
        );
        let mut wrong_def = (*catalog.to_embedded("omnia:multimeter").unwrap()).clone();
        wrong_def.source_id = "test:bool-rin-xmm".into();
        wrong_def.content_hash = None;
        let wrong_rin = wrong_def
            .params
            .iter_mut()
            .find(|s| s.name.as_ref() == "input_resistance")
            .unwrap();
        wrong_rin.kind = ParamKind::Bool;
        wrong_rin.default = ParamValue::Bool(false);
        let xmm_w = embed(&mut doc_wrong_type, wrong_def, xmm_sym, pt(0, -10), "XMM1");
        wire_dc_loop_with_instrument(&mut doc_wrong_type, v1_w, r1_w, xmm_w);

        let diags_wrong = erc_on(&doc_wrong_type);
        assert!(blocks_run(&diags_wrong));
        assert!(
            diags_wrong.iter().any(|d| {
                d.code == ErcCode::Erc003
                    && d.severity == ErcSeverity::Error
                    && d.parts == vec![xmm_w]
                    && d.message.contains("input_resistance")
                    && d.message.contains("expected real, got bool")
            }),
            "expected blocking ERC003 for non-real input_resistance, got {diags_wrong:?}"
        );
    }

    /// `SD10` / `ERC003`: an instrument with `ideal_open = true` and no `input_resistance`
    /// parameter passes ERC cleanly and lowers via `CircuitIr::lower`, while declared parameter
    /// spec validation (`PD6`/`PD10`) still catches invalid parameters when `ideal_open = true`.
    #[test]
    fn sd10_instrument_ideal_open_without_input_resistance_passes_erc() {
        let catalog = Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();

        let v1 = place(
            &mut doc,
            &catalog,
            "omnia:vsource-dc",
            pt(0, 0),
            "V1",
            Some("5"),
        );
        let r1 = place(
            &mut doc,
            &catalog,
            "omnia:resistor",
            pt(0, 8),
            "R1",
            Some("1k"),
        );
        let mut ideal_def = (*catalog.to_embedded("omnia:multimeter").unwrap()).clone();
        ideal_def.source_id = "test:ideal-open-xmm".into();
        ideal_def.content_hash = None;
        ideal_def
            .params
            .retain(|spec| spec.name.as_ref() != "input_resistance");
        ideal_def
            .params
            .iter_mut()
            .find(|spec| spec.name.as_ref() == "ideal_open")
            .unwrap()
            .default = ParamValue::Bool(true);
        let xmm_sym = symbols.by_name("Instrument-Omnia-XMM").unwrap();
        let xmm = embed(&mut doc, ideal_def, xmm_sym, pt(0, -10), "XMM1");
        wire_dc_loop_with_instrument(&mut doc, v1, r1, xmm);

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let diags = run_erc(&doc, &bindings).unwrap();
        assert!(
            diags.is_empty(),
            "ideal_open = true instrument without input_resistance should pass ERC cleanly, got {diags:?}"
        );
        assert!(!blocks_run(&diags));
        CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[])
            .expect("ideal_open instrument lowers cleanly");

        // Declared parameters still undergo `PD6`/`PD10` spec validation when `ideal_open = true`.
        let mut doc_bad_param = Doc::new();
        let xmm_b = place(
            &mut doc_bad_param,
            &catalog,
            "omnia:multimeter",
            pt(0, -10),
            "XMM1",
            None,
        );
        doc_bad_param
            .apply(Command::SetParam {
                part: xmm_b,
                name: "ideal_open".into(),
                value: Some(ParamValue::Bool(true)),
            })
            .unwrap();
        let mut strict_def = (*catalog.to_embedded("omnia:multimeter").unwrap()).clone();
        strict_def
            .params
            .iter_mut()
            .find(|s| s.name.as_ref() == "input_resistance")
            .unwrap()
            .kind = ParamKind::Real {
            unit: Some(Arc::from("Ohm")),
            min: Some(FiniteF64::new(1e9).unwrap()),
            max: None,
        };
        let mut entries = Vec::new();
        let xmm_sym_def = symbols
            .by_name("Instrument-Omnia-XMM")
            .map(|id| symbols.get(id));
        check_erc003_for_part(
            &doc_bad_param,
            xmm_b,
            doc_bad_param.part(xmm_b).unwrap(),
            &strict_def,
            xmm_sym_def,
            MultimeterFunction::Voltage,
            &mut entries,
        );
        let bad_diags = finalize_sorted_diags(entries);
        assert!(blocks_run(&bad_diags));
        assert_eq!(bad_diags.len(), 1);
        assert_eq!(bad_diags[0].code, ErcCode::Erc003);
        assert_eq!(bad_diags[0].severity, ErcSeverity::Error);
        assert_eq!(bad_diags[0].parts, vec![xmm_b]);
        assert!(
            bad_diags[0].message.contains("input_resistance")
                && bad_diags[0].message.contains("below minimum"),
            "expected ERC003 below-minimum diagnostic when ideal_open=true, got {bad_diags:?}"
        );
    }

    /// `PD11` / `SD10` / `S3.6`: placing `Source-COM-DC`, `Resistor-IEEE-Standard`,
    /// `Ground-COM-General`, and `Instrument-Omnia-XMM` via `Catalog::builtin().place_symbol`
    /// passes `run_erc` with 0 diagnostics and lowers cleanly via `CircuitIr::lower`.
    #[test]
    fn sd10_place_symbol_dc_instrument_passes_erc_and_lowers() {
        let catalog = Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let mut doc = Doc::new();

        let place_sym = |doc: &mut Doc, sym_name: &str, at: Pt, designator: &str| {
            let sym_id = symbols.by_name(sym_name).expect(sym_name);
            let cmd = catalog
                .place_symbol(sym_id, at, Orient::IDENTITY, designator.into(), None)
                .expect("place_symbol");
            let ch = doc.apply(cmd).expect("apply place_symbol");
            let [ItemId::Part(pid)] = ch.added.as_slice() else {
                panic!("expected one part");
            };
            *pid
        };

        let v1 = place_sym(&mut doc, "Source-COM-DC", pt(0, 0), "V1");
        let r1 = place_sym(&mut doc, "Resistor-IEEE-Standard", pt(0, 8), "R1");
        let xmm = place_sym(&mut doc, "Instrument-Omnia-XMM", pt(0, -10), "XMM1");

        let v1_pins = doc.pins(v1).unwrap().to_vec();
        let r1_pins = doc.pins(r1).unwrap().to_vec();
        let xmm_pins = doc.pins(xmm).unwrap().to_vec();
        let g = place_sym(
            &mut doc,
            "Ground-COM-General",
            Pt {
                x: r1_pins[0].x,
                y: r1_pins[0].y + 8 * G,
            },
            "",
        );
        let g_pin = doc.pins(g).unwrap()[0];

        wire(&mut doc, v1_pins[0], r1_pins[1]);
        wire(&mut doc, xmm_pins[0], v1_pins[0]);
        wire(&mut doc, v1_pins[1], r1_pins[0]);
        wire(&mut doc, xmm_pins[1], v1_pins[1]);
        wire(&mut doc, r1_pins[0], g_pin);

        let circuit = Circuit::build(&doc, &symbols);
        let bindings = circuit.bindings(&doc).unwrap();
        let diags = run_erc(&doc, &bindings).unwrap();
        assert!(
            diags.is_empty(),
            "place_symbol circuit should pass ERC with 0 diagnostics, got {diags:?}"
        );
        assert!(!blocks_run(&diags));
        CircuitIr::lower(&doc, &bindings, &Analysis::Op, &[])
            .expect("place_symbol circuit lowers cleanly via CircuitIr::lower");
    }
}
