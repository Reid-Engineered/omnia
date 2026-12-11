//! Document bridge (`PartDef` -> `omnia_doc::EmbeddedPartDef`), placement command builders,
//! and embedded definition diffing (`P2.4`; `PD8`, `PD9`, `PD10`, `PD11`, `PINV2`,
//! `PTC-library-update`, `PTC-offline-omnia`, `PTC-unknown-symbol`).

use std::fmt;
use std::sync::Arc;

use omnia_doc::{
    Command, Doc, EmbeddedPartDef, EmbeddedSimBinding, Orient, ParamKind, ParamValue, Params, Part,
    PartDefId, PlaceDef, PrimitiveKind, Pt, SymbolId, parse_value,
    part_def::{MAX_PARAM_STRING_BYTES, validate, validate_instance},
};
use omnia_symbols::{SymbolDef, SymbolLibrary};

use crate::{Catalog, ContentHash, LibraryError, PartDef};

/// Difference reported by [`Catalog::diff_embedded`] for one referenced definition in a [`Doc`]
/// (`PD8`, `PD9`, `PTC-library-update`, `PTC-unknown-symbol`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefUpdateAvailable {
    /// The mounted library has an entry with the same `source_id` whose verified `PK5` content
    /// hash differs from the embedded record's hash (`PD9`).
    Newer { def: PartDefId, to: Arc<PartDef> },
    /// The embedded record's `source_id` is absent from the catalog, but a verified catalog entry
    /// carries identical content under a different `source_id` (`PD9`). Never offered as an
    /// update.
    SameContentDifferentSource {
        def: PartDefId,
        library_source_id: Arc<str>,
    },
    /// The embedded record claims a `PK5` hash matching a catalog entry, but its embedded fields
    /// no longer match that canonical definition (`PD9`).
    LocallyModified { def: PartDefId },
    /// The embedded definition's `local_pins`, `local_bounds`, or pin numbers disagree with the
    /// built-in symbol it names (`PD8`, `PD9`).
    SymbolMismatch { def: PartDefId },
    /// The embedded definition names a [`SymbolId`] not present in the built-in symbol library
    /// (`PD8`, `PD9`, `PTC-unknown-symbol`).
    UnknownSymbol { def: PartDefId },
}

impl DefUpdateAvailable {
    /// Returns the document's [`PartDefId`] this finding refers to.
    #[inline]
    pub const fn def_id(&self) -> PartDefId {
        match *self {
            Self::Newer { def, .. }
            | Self::SameContentDifferentSource { def, .. }
            | Self::LocallyModified { def }
            | Self::SymbolMismatch { def }
            | Self::UnknownSymbol { def } => def,
        }
    }
}

/// Typed refusal returned by [`Catalog::place_symbol`] and [`Catalog::place_command_with_value`]
/// when a placement command cannot be constructed (`PD6`, `PD11`, `PK4`).
#[derive(Debug)]
pub enum PlaceError {
    /// The requested [`SymbolId`] is not present in the built-in [`SymbolLibrary`].
    UnknownSymbol(SymbolId),
    /// A non-empty `value` was supplied for a definition that declares no `primary_param`
    /// (for example `ground` or `opamp-generic`) (`PD6`, `PD11`).
    NoPrimaryParam { source_id: Arc<str> },
    /// The supplied `value` failed parsing, bounds, variant, or `PK7` length validation for the
    /// definition's `primary_param` (`PK4`, `PD6`).
    InvalidValue {
        source_id: Arc<str>,
        param: Arc<str>,
        reason: String,
    },
    /// Underlying library resolution or `PD10` definition validation error.
    Library(LibraryError),
}

impl fmt::Display for PlaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownSymbol(id) => write!(f, "unknown built-in symbol id {}", id.raw()),
            Self::NoPrimaryParam { source_id } => write!(
                f,
                "part {source_id:?} has no primary parameter and cannot take a value override"
            ),
            Self::InvalidValue {
                source_id,
                param,
                reason,
            } => write!(
                f,
                "invalid value for primary parameter {param:?} of {source_id:?}: {reason}"
            ),
            Self::Library(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for PlaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Library(err) => Some(err),
            Self::UnknownSymbol(_) | Self::NoPrimaryParam { .. } | Self::InvalidValue { .. } => {
                None
            }
        }
    }
}

impl From<LibraryError> for PlaceError {
    fn from(err: LibraryError) -> Self {
        Self::Library(err)
    }
}

/// Converts a resolved [`PartDef`] into a validated [`EmbeddedPartDef`] anchored to the built-in
/// symbol's geometry via [`SymbolLibrary::try_get`] and checked by `omnia_doc::part_def::validate`
/// (`PD8`, `PD10`).
pub(crate) fn to_embedded(def: &PartDef) -> Result<Arc<EmbeddedPartDef>, LibraryError> {
    let symbols = SymbolLibrary::builtin();
    let sym = symbols.try_get(def.embedded.symbol).ok_or_else(|| {
        LibraryError::UnknownSymbol(format!("SymbolId({})", def.embedded.symbol.raw()))
    })?;
    if !def.embedded.pins.is_empty()
        && (def.embedded.pins.len() != sym.pins.len()
            || !def
                .embedded
                .pins
                .iter()
                .zip(sym.pins.iter())
                .all(|(pin, sym_pin)| &*pin.number == sym_pin.number))
    {
        return Err(LibraryError::PinMismatch(sym.name.to_owned()));
    }
    let geom_matches = def.embedded.local_bounds == sym.bounds
        && def.embedded.local_pins.len() == sym.pins.len()
        && def
            .embedded
            .local_pins
            .iter()
            .zip(sym.pins.iter())
            .all(|(&pt, sym_pin)| pt == sym_pin.at);
    if geom_matches {
        validate(&def.embedded).map_err(LibraryError::InvalidDef)?;
        return Ok(Arc::clone(&def.embedded));
    }
    let mut embedded = (*def.embedded).clone();
    embedded.local_pins = sym.pins.iter().map(|p| p.at).collect();
    embedded.local_bounds = sym.bounds;
    validate(&embedded).map_err(LibraryError::InvalidDef)?;
    Ok(Arc::new(embedded))
}

fn is_rail_def(embedded: &EmbeddedPartDef) -> bool {
    matches!(
        embedded.sim,
        EmbeddedSimBinding::Primitive {
            kind: PrimitiveKind::Rail,
            ..
        }
    )
}

/// The preset `SD10` net name a rail definition places with (`"+5V"`, `"-12V"`), or `None` for
/// a definition that is not a rail. The inspector uses it to carry an untouched rail name over
/// a variant switch.
pub fn rail_default_name(embedded: &EmbeddedPartDef) -> Option<Arc<str>> {
    is_rail_def(embedded).then(|| default_rail_display_name(embedded))
}

fn default_rail_display_name(embedded: &EmbeddedPartDef) -> Arc<str> {
    if let Some(spec) = embedded.param("dc")
        && let ParamValue::Real { raw, value } = &spec.default
    {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let needs_plus = !trimmed.starts_with(['+', '-']) && value.get() > 0.0;
            let suffix = if trimmed.ends_with(['V', 'v']) {
                ""
            } else {
                "V"
            };
            return if needs_plus {
                Arc::from(format!("+{trimmed}{suffix}"))
            } else {
                Arc::from(format!("{trimmed}{suffix}"))
            };
        }
    }
    Arc::clone(&embedded.name)
}

/// Builds a [`Command::PlacePart`] for an already-validated [`EmbeddedPartDef`] with an optional
/// primary-parameter value override (`PD6`, `PD8`, `PD11`) or free-text rail name (`SD10`).
pub(crate) fn place_embedded(
    embedded: Arc<EmbeddedPartDef>,
    at: Pt,
    orient: Orient,
    designator: Arc<str>,
    value: Option<&str>,
) -> Result<Command, PlaceError> {
    let mut params = Params::new();
    let requested = value.filter(|s| !s.is_empty());

    let display_value: Arc<str> = match (&embedded.primary_param, requested) {
        (Some(primary), Some(raw)) => {
            let spec = embedded.param(primary).ok_or_else(|| {
                PlaceError::Library(LibraryError::InvalidDef(
                    omnia_doc::DefError::UnknownPrimary {
                        name: Arc::clone(primary),
                    },
                ))
            })?;
            let parsed = parse_param_override(&embedded.source_id, primary, &spec.kind, raw)?;
            if parsed == spec.default {
                param_display_arc(&spec.default)
            } else {
                let text = param_display_arc(&parsed);
                params.insert(Arc::clone(primary), parsed);
                text
            }
        }
        (Some(primary), None) => {
            let spec = embedded.param(primary).ok_or_else(|| {
                PlaceError::Library(LibraryError::InvalidDef(
                    omnia_doc::DefError::UnknownPrimary {
                        name: Arc::clone(primary),
                    },
                ))
            })?;
            param_display_arc(&spec.default)
        }
        (None, Some(raw)) if is_rail_def(&embedded) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.len() > MAX_PARAM_STRING_BYTES
                || trimmed.chars().any(char::is_control)
            {
                return Err(PlaceError::InvalidValue {
                    source_id: Arc::clone(&embedded.source_id),
                    param: Arc::from(""),
                    reason: "rail display name must be non-empty printable text within PK7 length"
                        .into(),
                });
            }
            Arc::from(trimmed)
        }
        (None, None) if is_rail_def(&embedded) => default_rail_display_name(&embedded),
        (None, Some(_)) => {
            return Err(PlaceError::NoPrimaryParam {
                source_id: Arc::clone(&embedded.source_id),
            });
        }
        (None, None) => Arc::from(""),
    };

    validate_instance(
        &embedded,
        embedded.symbol,
        &embedded.local_pins,
        embedded.local_bounds,
        &display_value,
        &params,
    )
    .map_err(|err| PlaceError::InvalidValue {
        source_id: Arc::clone(&embedded.source_id),
        param: embedded
            .primary_param
            .clone()
            .unwrap_or_else(|| Arc::from("")),
        reason: err.to_string(),
    })?;

    Ok(Command::PlacePart {
        part: Part {
            symbol: embedded.symbol,
            at,
            orient,
            designator,
            value: display_value,
        },
        local_pins: embedded.local_pins.clone(),
        local_bounds: embedded.local_bounds,
        def: PlaceDef::Embed(embedded),
        params,
    })
}

/// Builds a [`Command::PlacePart`] with [`PlaceDef::Unmodelled`] for a symbol that has no built-in
/// default definition (`PD11`). Any supplied `value` is kept as legacy display text.
pub(crate) fn place_unmodelled(
    sym: &SymbolDef,
    at: Pt,
    orient: Orient,
    designator: Arc<str>,
    value: Option<&str>,
) -> Command {
    Command::PlacePart {
        part: Part {
            symbol: sym.id,
            at,
            orient,
            designator,
            value: Arc::from(value.unwrap_or("")),
        },
        local_pins: sym.pins.iter().map(|pin| pin.at).collect(),
        local_bounds: sym.bounds,
        def: PlaceDef::Unmodelled,
        params: Params::new(),
    }
}

/// Compares every referenced definition in `doc` against `catalog` and the built-in symbol
/// library in ascending [`PartDefId`] order (`PD8`, `PD9`, `PINV2`).
pub(crate) fn diff_embedded_doc(catalog: &Catalog, doc: &Doc) -> Vec<DefUpdateAvailable> {
    let symbols = SymbolLibrary::builtin();
    let mut out = Vec::new();

    for (def_id, def) in doc.part_defs() {
        let Some(sym) = symbols.try_get(def.symbol) else {
            out.push(DefUpdateAvailable::UnknownSymbol { def: def_id });
            continue;
        };
        if !matches_symbol(def, sym) {
            out.push(DefUpdateAvailable::SymbolMismatch { def: def_id });
            continue;
        }
        let Some(hash_bytes) = def.content_hash else {
            continue;
        };
        let doc_hash = ContentHash(hash_bytes);

        // PD9: verify the embedded record's own PK5 hash directly from its content before
        // comparing against mounted libraries, so local edits are reported as `LocallyModified`
        // even when a newer version is mounted or no library is mounted.
        if crate::hash::hash_embedded(def, sym.name) != Some(doc_hash) {
            out.push(DefUpdateAvailable::LocallyModified { def: def_id });
            continue;
        }

        match catalog.resolve_exact_source(&def.source_id) {
            Some(Ok(lib_part)) => {
                if lib_part.content_hash != doc_hash {
                    out.push(DefUpdateAvailable::Newer {
                        def: def_id,
                        to: lib_part,
                    });
                } else if *def != *lib_part.embedded {
                    out.push(DefUpdateAvailable::LocallyModified { def: def_id });
                }
            }
            Some(Err(_)) => {
                // Entry exists under this `source_id` in the catalog, but failed verification
                // (for example `HashMismatch`); per `PD9` it is unusable and never offered as an
                // update.
            }
            None => {
                if let Some(matched) = catalog.find_by_content_hash(doc_hash) {
                    if embedded_content_eq(def, &matched.embedded) {
                        out.push(DefUpdateAvailable::SameContentDifferentSource {
                            def: def_id,
                            library_source_id: Arc::clone(&matched.source_id),
                        });
                    } else {
                        out.push(DefUpdateAvailable::LocallyModified { def: def_id });
                    }
                }
            }
        }
    }

    out
}

fn param_display_arc(value: &ParamValue) -> Arc<str> {
    match value {
        ParamValue::Real { raw, .. } => Arc::clone(raw),
        ParamValue::Enum(text) | ParamValue::Text(text) => Arc::clone(text),
        ParamValue::Int(n) => Arc::from(n.to_string()),
        ParamValue::Bool(b) => Arc::from(if *b { "true" } else { "false" }),
    }
}

fn parse_param_override(
    source_id: &Arc<str>,
    param: &Arc<str>,
    kind: &ParamKind,
    raw: &str,
) -> Result<ParamValue, PlaceError> {
    let invalid = |reason: String| PlaceError::InvalidValue {
        source_id: Arc::clone(source_id),
        param: Arc::clone(param),
        reason,
    };
    match kind {
        ParamKind::Real { unit, min, max } => {
            if raw.len() > MAX_PARAM_STRING_BYTES {
                return Err(invalid(format!(
                    "longer than {MAX_PARAM_STRING_BYTES} bytes"
                )));
            }
            let value =
                parse_value(raw, unit.as_deref()).map_err(|err| invalid(err.to_string()))?;
            if min.is_some_and(|lo| value < lo) {
                return Err(invalid("below minimum".to_owned()));
            }
            if max.is_some_and(|hi| value > hi) {
                return Err(invalid("above maximum".to_owned()));
            }
            Ok(ParamValue::Real {
                raw: Arc::from(raw),
                value,
            })
        }
        ParamKind::Int { min, max } => {
            let value = raw
                .trim()
                .parse::<i64>()
                .map_err(|err| invalid(err.to_string()))?;
            if min.is_some_and(|lo| value < lo) {
                return Err(invalid("below minimum".to_owned()));
            }
            if max.is_some_and(|hi| value > hi) {
                return Err(invalid("above maximum".to_owned()));
            }
            Ok(ParamValue::Int(value))
        }
        ParamKind::Bool => match raw.trim() {
            "true" => Ok(ParamValue::Bool(true)),
            "false" => Ok(ParamValue::Bool(false)),
            _ => Err(invalid("expected \"true\" or \"false\"".to_owned())),
        },
        ParamKind::Enum(variants) => {
            if variants.iter().any(|v| &**v == raw) {
                Ok(ParamValue::Enum(Arc::from(raw)))
            } else {
                Err(invalid(format!("{raw:?} is not a declared variant")))
            }
        }
        ParamKind::Text => {
            if raw.len() > MAX_PARAM_STRING_BYTES {
                return Err(invalid(format!(
                    "longer than {MAX_PARAM_STRING_BYTES} bytes"
                )));
            }
            Ok(ParamValue::Text(Arc::from(raw)))
        }
    }
}

fn matches_symbol(def: &EmbeddedPartDef, sym: &SymbolDef) -> bool {
    if def.local_bounds != sym.bounds || def.local_pins.len() != sym.pins.len() {
        return false;
    }
    if !def
        .local_pins
        .iter()
        .zip(sym.pins.iter())
        .all(|(&pt, sym_pin)| pt == sym_pin.at)
    {
        return false;
    }
    if !def.pins.is_empty()
        && (def.pins.len() != sym.pins.len()
            || !def
                .pins
                .iter()
                .zip(sym.pins.iter())
                .all(|(pin, sym_pin)| &*pin.number == sym_pin.number))
    {
        return false;
    }
    true
}

/// Structural equality of all embedded content fields, ignoring `source_id` (`PD9`).
fn embedded_content_eq(a: &EmbeddedPartDef, b: &EmbeddedPartDef) -> bool {
    let EmbeddedPartDef {
        source_id: _,
        content_hash,
        name,
        category,
        description,
        designator_prefix,
        symbol,
        local_pins,
        local_bounds,
        pins,
        params,
        primary_param,
        sim,
    } = a;
    *content_hash == b.content_hash
        && *name == b.name
        && *category == b.category
        && *description == b.description
        && *designator_prefix == b.designator_prefix
        && *symbol == b.symbol
        && *local_pins == b.local_pins
        && *local_bounds == b.local_bounds
        && *pins == b.pins
        && *params == b.params
        && *primary_param == b.primary_param
        && *sim == b.sim
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use omnia_doc::{
        Doc, EmbeddedSimBinding, FiniteF64, ItemId, Orient, PIN_LATTICE_NM, ParamValue, Part,
        PinRole, PlaceDef, Pt, Rect, SupplyDecl, SymbolId,
    };
    use omnia_symbols::SymbolLibrary;
    use proptest::prelude::*;

    use super::*;
    use crate::{pack_olib, pack_opart};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let path = std::env::temp_dir().join(format!(
                    "omnia-p24-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("{error}"),
                }
            }
        }

        fn populate<'a>(
            &self,
            dir: &str,
            files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
        ) -> PathBuf {
            let root = self.0.join(dir);
            fs::create_dir_all(&root).unwrap();
            for (name, bytes) in files {
                let path = root.join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap();
            }
            root
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn custom_opamp_toml(id: &str, name: &str, file: &str) -> String {
        format!(
            r#"
schema = 1
id = "{id}"
name = "{name}"
category = "Op-Amps"
description = "Custom behavioural op-amp fixture"
tags = ["opamp", "custom", "analog"]
designator_prefix = "U"

[symbol]
builtin = "IC-COM-OpAmp"

[[pins]]
number = "3"
name = "in+"
role = "input"

[[pins]]
number = "2"
name = "in-"
role = "input"

[[pins]]
number = "8"
name = "v+"
role = "power"

[[pins]]
number = "4"
name = "v-"
role = "power"

[[pins]]
number = "1"
name = "out"
role = "output"

[sim]
kind = "subckt"
file = "{file}"
entry = "CUSTOM_OPAMP"
pins = ["3", "2", "8", "4", "1"]

[sim.supply]
pins = ["8", "4"]
implicit = ["15", "-15"]

[license]
spdx = "CC0-1.0"
source = "{file}"
"#
        )
    }

    fn custom_opamp_spice(rin: &str) -> String {
        format!(
            "* SPDX-License-Identifier: CC0-1.0\n\
             .subckt CUSTOM_OPAMP inp inn vcc vee out\n\
             Rin inp inn {rin}\n\
             E1 out 0 inp inn 1e5\n\
             .ends CUSTOM_OPAMP\n"
        )
    }

    fn custom_resistor_toml(id: &str, default_val: &str) -> String {
        format!(
            r#"
schema = 1
id = "{id}"
name = "Custom resistor"
category = "Passives"
description = "Custom parametric resistor fixture"
tags = ["passive", "resistor"]
designator_prefix = "R"
primary_param = "resistance"

[symbol]
builtin = "Resistor-IEEE-Standard"

[[pins]]
number = "1"
name = "a"
role = "passive"

[[pins]]
number = "2"
name = "b"
role = "passive"

[params.resistance]
kind = "real"
unit = "ohm"
default = "{default_val}"
min = "1e-6"
label = "Resistance"

[sim]
kind = "primitive"
primitive = "resistor"
pins = ["1", "2"]
"#
        )
    }

    fn manifest_toml(id: &str, version: &str) -> String {
        format!(
            r#"
schema = 1
id = "{id}"
name = "Fixture pack {id}"
version = "{version}"
description = "P2.4 test library pack"
license = "CC0-1.0"
"#
        )
    }

    fn single_part_id(change: &omnia_doc::Change) -> omnia_doc::PartId {
        match change.added[..] {
            [ItemId::Part(id)] => id,
            _ => panic!("expected one added part, got {:?}", change.added),
        }
    }

    /// `PTC-library-update` (`PD9`, `PINV5`, `PINV7`): mount v1 library, place two instances,
    /// remount v2 library, `diff_embedded` detects 1 `Newer` update -> `Command::UpdatePartDef`
    /// updates both instances and lists them in `Change::modified` -> `undo` restores the exact
    /// prior record and `PartDefId`.
    #[test]
    fn ptc_library_update_end_to_end() {
        let scratch = Scratch::new();
        let v1_dir = scratch.populate(
            "pack-v1",
            [
                (
                    "manifest.toml",
                    manifest_toml("user-pack", "1.0.0").as_bytes(),
                ),
                (
                    "parts/opamps/amp-custom.toml",
                    custom_opamp_toml("amp-custom", "Custom op-amp v1", "models/amp.lib")
                        .as_bytes(),
                ),
                ("models/amp.lib", custom_opamp_spice("1meg").as_bytes()),
            ],
        );
        let v1_olib = scratch.0.join("pack-v1.olib");
        pack_olib(&v1_dir, &v1_olib).unwrap();

        let v2_dir = scratch.populate(
            "pack-v2",
            [
                (
                    "manifest.toml",
                    manifest_toml("user-pack", "2.0.0").as_bytes(),
                ),
                (
                    "parts/opamps/amp-custom.toml",
                    custom_opamp_toml("amp-custom", "Custom op-amp v2", "models/amp.lib")
                        .as_bytes(),
                ),
                ("models/amp.lib", custom_opamp_spice("2meg").as_bytes()),
            ],
        );
        let v2_olib = scratch.0.join("pack-v2.olib");
        pack_olib(&v2_dir, &v2_olib).unwrap();

        let mut cat_v1 = Catalog::builtin();
        cat_v1.mount_olib(&v1_olib).unwrap();

        let mut doc = Doc::new();
        let u1 = single_part_id(
            &doc.apply(
                cat_v1
                    .place_command(
                        "user-pack/amp-custom",
                        Pt::ZERO,
                        Orient::IDENTITY,
                        "U1".into(),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        let u2 = single_part_id(
            &doc.apply(
                cat_v1
                    .place_command(
                        "user-pack/amp-custom",
                        Pt {
                            x: 20 * PIN_LATTICE_NM,
                            y: 0,
                        },
                        Orient::IDENTITY,
                        "U2".into(),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        assert_eq!(doc.part_defs().count(), 1, "PINV5 dedup");
        let old_def_id = doc.part_def_id(u1).unwrap();
        assert_eq!(doc.part_def_id(u2), Some(old_def_id));
        let old_def = doc.part_def(old_def_id).unwrap().clone();
        assert!(old_def.sim.spice().unwrap().contains("1meg"));
        assert!(
            cat_v1.diff_embedded(&doc).is_empty(),
            "v1 catalog sees no update"
        );

        // Save and reload RON v3 so the update flow starts from a loaded v3 document.
        let mut saved_v1 = Vec::new();
        doc.save(&mut saved_v1).unwrap();
        let mut doc = Doc::load(saved_v1.as_slice()).unwrap();
        assert_eq!(doc.part_def_id(u1), Some(old_def_id));
        assert_eq!(doc.part_def_id(u2), Some(old_def_id));

        // Remount v2 library into a fresh catalog.
        let mut cat_v2 = Catalog::builtin();
        cat_v2.mount_olib(&v2_olib).unwrap();

        let diffs = cat_v2.diff_embedded(&doc);
        assert_eq!(diffs.len(), 1);
        let (detected_id, to_part) = match &diffs[0] {
            DefUpdateAvailable::Newer { def, to } => (*def, Arc::clone(to)),
            other => panic!("expected Newer update, got {other:?}"),
        };
        assert_eq!(detected_id, old_def_id);
        assert_eq!(&*to_part.source_id, "user-pack/amp-custom");
        assert_ne!(Some(to_part.content_hash.0), old_def.content_hash);
        assert!(to_part.embedded.sim.spice().unwrap().contains("2meg"));

        // Apply Command::UpdatePartDef and verify both instances move together.
        let update_change = doc
            .apply(Command::UpdatePartDef {
                from: old_def_id,
                to: Arc::clone(&to_part.embedded),
            })
            .unwrap();
        assert_eq!(update_change.modified, vec![u1, u2]);
        let new_def_id = doc.part_def_id(u1).unwrap();
        assert_ne!(new_def_id, old_def_id);
        assert_eq!(doc.part_def_id(u2), Some(new_def_id));
        let updated = doc.part_def(new_def_id).unwrap();
        assert_eq!(updated.content_hash, Some(to_part.content_hash.0));
        assert!(updated.sim.spice().unwrap().contains("2meg"));
        assert!(
            cat_v2.diff_embedded(&doc).is_empty(),
            "after update, v2 catalog sees UpToDate"
        );

        // Undo restores the exact prior record and PartDefId.
        let undo_change = doc.undo().expect("undo update");
        assert_eq!(undo_change.modified, vec![u1, u2]);
        assert_eq!(doc.part_def_id(u1), Some(old_def_id));
        assert_eq!(doc.part_def_id(u2), Some(old_def_id));
        assert_eq!(doc.part_def(old_def_id), Some(&old_def));
        assert_eq!(cat_v2.diff_embedded(&doc).len(), 1);
    }

    /// `PTC-unknown-symbol` (`diff_embedded` half, `PD8`, `PD9`): out-of-range `SymbolId` is
    /// reported as `DefUpdateAvailable::UnknownSymbol` and never panics, for both unmodelled and
    /// modelled embedded definitions.
    #[test]
    fn ptc_unknown_symbol_diff_embedded() {
        let catalog = Catalog::builtin();
        let bounds = Rect::new(
            Pt {
                x: -PIN_LATTICE_NM,
                y: -PIN_LATTICE_NM,
            },
            Pt {
                x: PIN_LATTICE_NM,
                y: PIN_LATTICE_NM,
            },
        )
        .unwrap();

        // Unmodelled part with SymbolId(999).
        let bad_part = Part {
            symbol: SymbolId(999),
            at: Pt::ZERO,
            orient: Orient::IDENTITY,
            designator: "X1".into(),
            value: "".into(),
        };
        let mut doc = Doc::from_items(
            [(bad_part, vec![Pt::ZERO], bounds)],
            std::iter::empty(),
            std::iter::empty(),
        )
        .unwrap();
        let unmodelled_def_id = doc.part_defs().next().unwrap().0;

        // Modelled embedded definition with SymbolId(998).
        let mut modelled = (*catalog.to_embedded("omnia:resistor").unwrap()).clone();
        modelled.symbol = SymbolId(998);
        let modelled_arc = Arc::new(modelled);
        let p2 = single_part_id(
            &doc.apply(Command::PlacePart {
                part: Part {
                    symbol: SymbolId(998),
                    at: Pt {
                        x: 10 * PIN_LATTICE_NM,
                        y: 0,
                    },
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                local_pins: modelled_arc.local_pins.clone(),
                local_bounds: modelled_arc.local_bounds,
                def: PlaceDef::Embed(modelled_arc),
                params: Params::new(),
            })
            .unwrap(),
        );
        let modelled_def_id = doc.part_def_id(p2).unwrap();

        // Save and reload RON v3 so `diff_embedded` and `SymbolLibrary::check_doc` run on the
        // `Doc` returned by `Doc::load` (`PTC-unknown-symbol`).
        let mut saved = Vec::new();
        doc.save(&mut saved).unwrap();
        let loaded = Doc::load(saved.as_slice()).unwrap();
        assert!(SymbolLibrary::builtin().check_doc(&loaded).is_err());

        let diffs = catalog.diff_embedded(&loaded);
        assert_eq!(
            diffs,
            vec![
                DefUpdateAvailable::UnknownSymbol {
                    def: unmodelled_def_id,
                },
                DefUpdateAvailable::UnknownSymbol {
                    def: modelled_def_id,
                },
            ]
        );
    }

    /// `PD8` / `PD9`: `SymbolMismatch` (altered bounds, swapped pins, swapped pin numbers),
    /// `LocallyModified` (matching hash with altered embedded field), `SameContentDifferentSource`
    /// (never offered as `Newer`, lowest `source_id` wins per `PINV2`), and retained definitions
    /// excluded.
    #[test]
    fn diff_embedded_symbol_mismatch_locally_modified_and_same_content() {
        let scratch = Scratch::new();
        let symbols = SymbolLibrary::builtin();
        let res_sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();

        // Build two packs with identical part content under different source_ids.
        let pack_b_dir = scratch.populate(
            "pack-b",
            [
                ("manifest.toml", manifest_toml("pack-b", "1.0.0").as_bytes()),
                (
                    "parts/passives/r-cust.toml",
                    custom_resistor_toml("r-cust", "4.7k").as_bytes(),
                ),
            ],
        );
        let pack_c_dir = scratch.populate(
            "pack-c",
            [
                ("manifest.toml", manifest_toml("pack-c", "1.0.0").as_bytes()),
                (
                    "parts/passives/r-cust.toml",
                    custom_resistor_toml("r-cust", "4.7k").as_bytes(),
                ),
            ],
        );
        let pack_src_dir = scratch.populate(
            "pack-src",
            [
                (
                    "manifest.toml",
                    manifest_toml("pack-src", "1.0.0").as_bytes(),
                ),
                (
                    "parts/passives/r-cust.toml",
                    custom_resistor_toml("r-cust", "4.7k").as_bytes(),
                ),
            ],
        );

        let mut src_cat = Catalog::builtin();
        src_cat.mount_dir(&pack_src_dir).unwrap();

        let mut doc = Doc::new();

        // 1) SymbolMismatch via altered local_bounds.
        let mut bad_bounds = (*src_cat.to_embedded("omnia:resistor").unwrap()).clone();
        bad_bounds.local_bounds = Rect::new(
            Pt {
                x: -PIN_LATTICE_NM,
                y: -PIN_LATTICE_NM,
            },
            Pt {
                x: PIN_LATTICE_NM,
                y: PIN_LATTICE_NM,
            },
        )
        .unwrap();
        let bad_bounds = Arc::new(bad_bounds);
        let p_bounds = single_part_id(
            &doc.apply(Command::PlacePart {
                part: Part {
                    symbol: res_sym,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                local_pins: bad_bounds.local_pins.clone(),
                local_bounds: bad_bounds.local_bounds,
                def: PlaceDef::Embed(bad_bounds),
                params: Params::new(),
            })
            .unwrap(),
        );
        let def_bounds = doc.part_def_id(p_bounds).unwrap();

        // 2) SymbolMismatch via swapped local_pins.
        let mut bad_pins = (*src_cat.to_embedded("omnia:resistor").unwrap()).clone();
        bad_pins.local_pins.reverse();
        let bad_pins = Arc::new(bad_pins);
        let p_pins = single_part_id(
            &doc.apply(Command::PlacePart {
                part: Part {
                    symbol: res_sym,
                    at: Pt {
                        x: 10 * PIN_LATTICE_NM,
                        y: 0,
                    },
                    orient: Orient::IDENTITY,
                    designator: "R2".into(),
                    value: "10k".into(),
                },
                local_pins: bad_pins.local_pins.clone(),
                local_bounds: bad_pins.local_bounds,
                def: PlaceDef::Embed(bad_pins),
                params: Params::new(),
            })
            .unwrap(),
        );
        let def_pins = doc.part_def_id(p_pins).unwrap();

        // 3) SymbolMismatch via swapped pin numbers (geometry matches, pin numbers don't).
        let mut bad_pin_nums = (*src_cat.to_embedded("omnia:resistor").unwrap()).clone();
        bad_pin_nums.pins.reverse();
        let bad_pin_nums = Arc::new(bad_pin_nums);
        let p_pin_nums = single_part_id(
            &doc.apply(Command::PlacePart {
                part: Part {
                    symbol: res_sym,
                    at: Pt {
                        x: 20 * PIN_LATTICE_NM,
                        y: 0,
                    },
                    orient: Orient::IDENTITY,
                    designator: "R3".into(),
                    value: "10k".into(),
                },
                local_pins: bad_pin_nums.local_pins.clone(),
                local_bounds: bad_pin_nums.local_bounds,
                def: PlaceDef::Embed(bad_pin_nums),
                params: Params::new(),
            })
            .unwrap(),
        );
        let def_pin_nums = doc.part_def_id(p_pin_nums).unwrap();

        // 4) LocallyModified: same source_id & content_hash as omnia:resistor, altered description.
        let mut tampered = (*src_cat.to_embedded("omnia:resistor").unwrap()).clone();
        tampered.description = Arc::from("Locally edited resistor description");
        let tampered = Arc::new(tampered);
        let p_tampered = single_part_id(
            &doc.apply(Command::PlacePart {
                part: Part {
                    symbol: res_sym,
                    at: Pt {
                        x: 30 * PIN_LATTICE_NM,
                        y: 0,
                    },
                    orient: Orient::IDENTITY,
                    designator: "R4".into(),
                    value: "10k".into(),
                },
                local_pins: tampered.local_pins.clone(),
                local_bounds: tampered.local_bounds,
                def: PlaceDef::Embed(tampered),
                params: Params::new(),
            })
            .unwrap(),
        );
        let def_tampered = doc.part_def_id(p_tampered).unwrap();

        // 5) SameContentDifferentSource: placed from pack-src, diffed against pack-c + pack-b.
        let p_same = single_part_id(
            &doc.apply(
                src_cat
                    .place_command(
                        "pack-src/r-cust",
                        Pt {
                            x: 40 * PIN_LATTICE_NM,
                            y: 0,
                        },
                        Orient::IDENTITY,
                        "R5".into(),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        let def_same = doc.part_def_id(p_same).unwrap();

        // 6) LocallyModified with absent source_id whose hash matches pack-b/r-cust, but altered
        //    description.
        let mut tampered_other = (*src_cat.to_embedded("pack-src/r-cust").unwrap()).clone();
        tampered_other.source_id = Arc::from("other-pack/r-cust");
        tampered_other.description = Arc::from("Edited after copy");
        let tampered_other = Arc::new(tampered_other);
        let p_tampered_other = single_part_id(
            &doc.apply(Command::PlacePart {
                part: Part {
                    symbol: res_sym,
                    at: Pt {
                        x: 50 * PIN_LATTICE_NM,
                        y: 0,
                    },
                    orient: Orient::IDENTITY,
                    designator: "R6".into(),
                    value: "4.7k".into(),
                },
                local_pins: tampered_other.local_pins.clone(),
                local_bounds: tampered_other.local_bounds,
                def: PlaceDef::Embed(tampered_other),
                params: Params::new(),
            })
            .unwrap(),
        );
        let def_tampered_other = doc.part_def_id(p_tampered_other).unwrap();

        // 7) Retained (deleted-part) definition must not appear in diff_embedded.
        let p_deleted = single_part_id(
            &doc.apply(Command::PlacePart {
                part: Part {
                    symbol: SymbolId(997),
                    at: Pt {
                        x: 60 * PIN_LATTICE_NM,
                        y: 0,
                    },
                    orient: Orient::IDENTITY,
                    designator: "X9".into(),
                    value: "".into(),
                },
                local_pins: vec![Pt::ZERO],
                local_bounds: Rect::new(
                    Pt {
                        x: -PIN_LATTICE_NM,
                        y: -PIN_LATTICE_NM,
                    },
                    Pt {
                        x: PIN_LATTICE_NM,
                        y: PIN_LATTICE_NM,
                    },
                )
                .unwrap(),
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap(),
        );
        doc.apply(Command::Delete {
            items: vec![ItemId::Part(p_deleted)],
            with_wires: false,
        })
        .unwrap();

        // Mount pack-c before pack-b to prove mount order does not change winner ("pack-b/r-cust").
        let mut cat_cb = Catalog::builtin();
        cat_cb.mount_dir(&pack_c_dir).unwrap();
        cat_cb.mount_dir(&pack_b_dir).unwrap();

        let mut cat_bc = Catalog::builtin();
        cat_bc.mount_dir(&pack_b_dir).unwrap();
        cat_bc.mount_dir(&pack_c_dir).unwrap();

        let expected = vec![
            DefUpdateAvailable::SymbolMismatch { def: def_bounds },
            DefUpdateAvailable::SymbolMismatch { def: def_pins },
            DefUpdateAvailable::SymbolMismatch { def: def_pin_nums },
            DefUpdateAvailable::LocallyModified { def: def_tampered },
            DefUpdateAvailable::SameContentDifferentSource {
                def: def_same,
                library_source_id: Arc::from("pack-b/r-cust"),
            },
            DefUpdateAvailable::LocallyModified {
                def: def_tampered_other,
            },
        ];

        assert_eq!(cat_cb.diff_embedded(&doc), expected);
        assert_eq!(cat_bc.diff_embedded(&doc), expected);
    }

    /// `PD9`: a mounted library entry whose manifest declares a mismatched hash fails verification
    /// and is never offered as an update by `diff_embedded`.
    #[test]
    fn diff_embedded_skips_hash_mismatched_library_entry() {
        let scratch = Scratch::new();
        let v1_dir = scratch.populate(
            "v1",
            [
                (
                    "manifest.toml",
                    manifest_toml("bad-pack", "1.0.0").as_bytes(),
                ),
                (
                    "parts/passives/r-cust.toml",
                    custom_resistor_toml("r-cust", "10k").as_bytes(),
                ),
            ],
        );
        let mut cat_v1 = Catalog::builtin();
        cat_v1.mount_dir(&v1_dir).unwrap();

        let mut doc = Doc::new();
        doc.apply(
            cat_v1
                .place_command("bad-pack/r-cust", Pt::ZERO, Orient::IDENTITY, "R1".into())
                .unwrap(),
        )
        .unwrap();

        let bad_manifest = format!(
            "{}\n[hashes]\nr-cust = \"{}\"\n",
            manifest_toml("bad-pack", "2.0.0"),
            "0".repeat(64)
        );
        let v2_dir = scratch.populate(
            "v2",
            [
                ("manifest.toml", bad_manifest.as_bytes()),
                (
                    "parts/passives/r-cust.toml",
                    custom_resistor_toml("r-cust", "22k").as_bytes(),
                ),
            ],
        );
        let mut cat_v2 = Catalog::builtin();
        cat_v2.mount_dir(&v2_dir).unwrap();

        assert!(cat_v2.diff_embedded(&doc).is_empty());
        assert!(matches!(
            cat_v2.resolve("bad-pack/r-cust"),
            Err(LibraryError::HashMismatch { .. })
        ));
    }

    /// `PD11` / `XD3`: `place_symbol` on `IC-COM-OpAmp` embeds `opamp-generic` with its
    /// `[sim.supply]` declaration (`pins 8/4`, ±15 V implicit fallback); on `Source-COM-AC`
    /// it embeds `omnia:vsource-ac`; on a catalog with no symbol default it produces
    /// `PlaceDef::Unmodelled`.
    #[test]
    fn place_symbol_opamp_default_and_unmodelled_fallback() {
        let catalog = Catalog::builtin();
        let empty_catalog = Catalog::empty_for_test();
        let symbols = SymbolLibrary::builtin();
        let opamp_sym = symbols.by_name("IC-COM-OpAmp").unwrap();
        let ac_sym = symbols.by_name("Source-COM-AC").unwrap();

        let cmd = catalog
            .place_symbol(opamp_sym, Pt::ZERO, Orient::IDENTITY, "U1".into(), None)
            .unwrap();
        match &cmd {
            Command::PlacePart {
                part, def, params, ..
            } => {
                assert_eq!(part.symbol, opamp_sym);
                assert_eq!(&*part.designator, "U1");
                assert_eq!(&*part.value, "");
                assert!(params.is_empty());
                match def {
                    PlaceDef::Embed(embedded) => {
                        assert_eq!(&*embedded.source_id, "omnia:opamp-generic");
                        let sym_def = symbols.get(opamp_sym);
                        let idx_8 =
                            sym_def.pins.iter().position(|p| p.number == "8").unwrap() as u16;
                        let idx_4 =
                            sym_def.pins.iter().position(|p| p.number == "4").unwrap() as u16;
                        assert_eq!(
                            embedded.sim.supply(),
                            Some(&SupplyDecl {
                                pos: idx_8,
                                neg: idx_4,
                                implicit: Some((
                                    FiniteF64::new(15.0).unwrap(),
                                    FiniteF64::new(-15.0).unwrap(),
                                )),
                            })
                        );
                    }
                    other => panic!("expected PlaceDef::Embed(opamp-generic), got {other:?}"),
                }
            }
            other => panic!("expected PlacePart, got {other:?}"),
        }

        let mut doc = Doc::new();
        let u1 = single_part_id(&doc.apply(cmd).unwrap());
        let def_id = doc.part_def_id(u1).unwrap();
        let stored_def = doc.part_def(def_id).unwrap();
        assert_eq!(&*stored_def.source_id, "omnia:opamp-generic");
        assert!(stored_def.sim.supply().is_some());

        // Empty string on opamp-generic behaves like None (no override, empty value).
        let u2_cmd = catalog
            .place_symbol(
                opamp_sym,
                Pt {
                    x: 20 * PIN_LATTICE_NM,
                    y: 0,
                },
                Orient::IDENTITY,
                "U2".into(),
                Some(""),
            )
            .unwrap();
        let u2 = single_part_id(&doc.apply(u2_cmd).unwrap());
        assert_eq!(doc.part_def_id(u2), Some(def_id));
        assert!(doc.part_params(u2).unwrap().is_empty());

        // Built-in Source-COM-AC resolves to omnia:vsource-ac via its symbol default.
        let ac_builtin_cmd = catalog
            .place_symbol(
                ac_sym,
                Pt {
                    x: 30 * PIN_LATTICE_NM,
                    y: 0,
                },
                Orient::IDENTITY,
                "V0".into(),
                None,
            )
            .unwrap();
        match &ac_builtin_cmd {
            Command::PlacePart { def, params, .. } => {
                assert!(params.is_empty());
                match def {
                    PlaceDef::Embed(embedded) => {
                        assert_eq!(&*embedded.source_id, "omnia:vsource-ac");
                    }
                    other => panic!("expected PlaceDef::Embed(vsource-ac), got {other:?}"),
                }
            }
            other => panic!("expected PlacePart, got {other:?}"),
        }

        // Symbol without a default produces PlaceDef::Unmodelled and keeps legacy display text.
        let ac_cmd = empty_catalog
            .place_symbol(
                ac_sym,
                Pt {
                    x: 40 * PIN_LATTICE_NM,
                    y: 0,
                },
                Orient::IDENTITY,
                "V1".into(),
                Some("1V AC"),
            )
            .unwrap();
        match &ac_cmd {
            Command::PlacePart {
                part, def, params, ..
            } => {
                assert_eq!(*def, PlaceDef::Unmodelled);
                assert!(params.is_empty());
                assert_eq!(&*part.value, "1V AC");
            }
            other => panic!("expected PlacePart, got {other:?}"),
        }
        let v1 = single_part_id(&doc.apply(ac_cmd).unwrap());
        let v1_def = doc.part_def(doc.part_def_id(v1).unwrap()).unwrap();
        assert!(v1_def.is_unmodelled());

        // Unknown SymbolId is refused without panicking.
        assert!(matches!(
            catalog.place_symbol(SymbolId(999), Pt::ZERO, Orient::IDENTITY, "X1".into(), None),
            Err(PlaceError::UnknownSymbol(SymbolId(999)))
        ));
    }

    /// `PD6` / `PD11` / `PK4`: `place_symbol` on resistor with `"4.7k"` commits one `PlacePart`
    /// with a 4,700 Ω override in `params` and `Part::value == "4.7k"`; `None`, `Some("")`, and
    /// `Some("10k")` give empty `params`; `opamp-generic` with `Some("10k")` is refused; a refused
    /// value leaves the document unchanged.
    #[test]
    fn place_symbol_resistor_overrides_and_refusals() {
        let catalog = Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let res_sym = symbols.by_name("Resistor-IEEE-Standard").unwrap();
        let opamp_sym = symbols.by_name("IC-COM-OpAmp").unwrap();

        let mut doc = Doc::new();

        // 4.7k override in a single PlacePart command.
        let cmd_4k7 = catalog
            .place_symbol(
                res_sym,
                Pt::ZERO,
                Orient::IDENTITY,
                "R1".into(),
                Some("4.7k"),
            )
            .unwrap();
        let r1 = single_part_id(&doc.apply(cmd_4k7).unwrap());
        assert_eq!(&*doc.part(r1).unwrap().value, "4.7k");
        let expected_4k7 = ParamValue::Real {
            raw: Arc::from("4.7k"),
            value: FiniteF64::new(4700.0).unwrap(),
        };
        assert_eq!(doc.part_params(r1).unwrap().len(), 1);
        assert_eq!(
            doc.part_params(r1).unwrap().get("resistance"),
            Some(&expected_4k7)
        );
        assert_eq!(doc.resolved_param(r1, "resistance"), Some(&expected_4k7));

        // None, Some(""), and Some("10k") (equal to default) give empty params and value "10k".
        for (idx, val) in [None, Some(""), Some("10k")].into_iter().enumerate() {
            let cmd = catalog
                .place_symbol(
                    res_sym,
                    Pt {
                        x: ((idx as i32) + 1) * 10 * PIN_LATTICE_NM,
                        y: 0,
                    },
                    Orient::IDENTITY,
                    format!("R{}", idx + 2).into(),
                    val,
                )
                .unwrap();
            let part_id = single_part_id(&doc.apply(cmd).unwrap());
            assert!(
                doc.part_params(part_id).unwrap().is_empty(),
                "value {val:?} must produce no override"
            );
            assert_eq!(&*doc.part(part_id).unwrap().value, "10k");
            assert_eq!(
                doc.resolved_param(part_id, "resistance"),
                Some(&ParamValue::Real {
                    raw: Arc::from("10k"),
                    value: FiniteF64::new(10_000.0).unwrap(),
                })
            );
        }

        // Snapshot doc before refused calls.
        let before = doc.fork();
        let rev_before = doc.revision();

        // opamp-generic with a non-empty value is refused with NoPrimaryParam.
        let err = catalog
            .place_symbol(
                opamp_sym,
                Pt::ZERO,
                Orient::IDENTITY,
                "U1".into(),
                Some("10k"),
            )
            .unwrap_err();
        assert!(
            matches!(&err, PlaceError::NoPrimaryParam { source_id } if &**source_id == "omnia:opamp-generic"),
            "unexpected error: {err:?}"
        );

        // Invalid resistor values are refused with InvalidValue.
        let too_long = "1".repeat(MAX_PARAM_STRING_BYTES + 1);
        for bad in ["-5", "4k7", "10uF", "bogus", "1e999", "   ", &too_long] {
            let err = catalog
                .place_symbol(res_sym, Pt::ZERO, Orient::IDENTITY, "R9".into(), Some(bad))
                .unwrap_err();
            assert!(
                matches!(
                    &err,
                    PlaceError::InvalidValue { source_id, param, .. }
                        if &**source_id == "omnia:resistor" && &**param == "resistance"
                ),
                "expected InvalidValue for {bad:?}, got {err:?}"
            );
        }

        assert!(doc.content_eq(&before));
        assert_eq!(doc.revision(), rev_before);
    }

    /// `PTC-offline-omnia` (`PINV4`): mount a `.opart` archive with a typed primary parameter,
    /// place via `Catalog::place_command_with_value` with a non-default override (and a second
    /// default instance via `Catalog::place_command`), save RON v3, drop the catalog and delete
    /// the `.opart` file from disk, reload RON v3 with no library mounted, and verify the
    /// override, resolved parameter, `Part::value`, definition, pins, supply declaration and SPICE
    /// deck survive intact and re-save byte-identically.
    #[test]
    fn ptc_offline_omnia_mounted_opart() {
        let scratch = Scratch::new();
        let opamp_with_param = r#"
schema = 1
id = "offline-amp"
name = "Offline op-amp"
category = "Op-Amps"
description = "Custom behavioural op-amp with primary parameter"
tags = ["opamp", "custom"]
designator_prefix = "U"
primary_param = "gbw"

[symbol]
builtin = "IC-COM-OpAmp"

[[pins]]
number = "3"
name = "in+"
role = "input"

[[pins]]
number = "2"
name = "in-"
role = "input"

[[pins]]
number = "8"
name = "v+"
role = "power"

[[pins]]
number = "4"
name = "v-"
role = "power"

[[pins]]
number = "1"
name = "out"
role = "output"

[params.gbw]
kind = "real"
unit = "Hz"
default = "1M"
min = "1k"
label = "Gain-bandwidth product"

[sim]
kind = "subckt"
file = "model.lib"
entry = "CUSTOM_OPAMP"
pins = ["3", "2", "8", "4", "1"]

[sim.supply]
pins = ["8", "4"]
implicit = ["15", "-15"]

[license]
spdx = "CC0-1.0"
source = "model.lib"
"#;
        let opart_src = scratch.populate(
            "opamp-src",
            [
                ("part.toml", opamp_with_param.as_bytes()),
                ("model.lib", custom_opamp_spice("1.5meg").as_bytes()),
            ],
        );
        let opart_path = scratch.0.join("offline-amp.opart");
        let packed_hash = pack_opart(&opart_src, &opart_path).unwrap();

        let mut catalog = Catalog::builtin();
        let slug = catalog.mount_opart(&opart_path).unwrap();
        assert_eq!(slug.as_str(), "offline-amp");

        let mut doc = Doc::new();
        // Place with a non-default override ("10M" Hz vs default "1M" Hz).
        let u1 = single_part_id(
            &doc.apply(
                catalog
                    .place_command_with_value(
                        "custom:offline-amp",
                        Pt {
                            x: 4 * PIN_LATTICE_NM,
                            y: -2 * PIN_LATTICE_NM,
                        },
                        Orient::ROT_90,
                        "U1".into(),
                        Some("10M"),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        // Place a second default instance via `place_command` to exercise dedup (`PINV5`).
        let u2 = single_part_id(
            &doc.apply(
                catalog
                    .place_command(
                        "custom:offline-amp",
                        Pt {
                            x: 30 * PIN_LATTICE_NM,
                            y: 0,
                        },
                        Orient::IDENTITY,
                        "U2".into(),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        let def_id = doc.part_def_id(u1).unwrap();
        assert_eq!(doc.part_def_id(u2), Some(def_id));

        let mut saved = Vec::new();
        doc.save(&mut saved).unwrap();

        // Drop Catalog and remove all source/archive files from disk.
        drop(catalog);
        fs::remove_file(&opart_path).unwrap();
        fs::remove_dir_all(&opart_src).unwrap();
        assert!(!opart_path.exists());

        // Reload RON v3 with no library mounted.
        let reloaded = Doc::load(saved.as_slice()).unwrap();
        assert_eq!(reloaded, doc, "PINV4 persistent equality");
        assert!(reloaded.content_eq(&doc));

        let mut resaved = Vec::new();
        reloaded.save(&mut resaved).unwrap();
        assert_eq!(resaved, saved, "PINV4 byte-identical resave");

        // Non-default override, resolved param and display value survive offline reload.
        let expected_10m = ParamValue::Real {
            raw: Arc::from("10M"),
            value: FiniteF64::new(10_000_000.0).unwrap(),
        };
        assert_eq!(&*reloaded.part(u1).unwrap().value, "10M");
        assert_eq!(
            reloaded.part_params(u1).unwrap().get("gbw"),
            Some(&expected_10m)
        );
        assert_eq!(reloaded.resolved_param(u1, "gbw"), Some(&expected_10m));

        // Default instance stays override-free and displays "1M".
        assert_eq!(&*reloaded.part(u2).unwrap().value, "1M");
        assert!(reloaded.part_params(u2).unwrap().is_empty());

        assert_eq!(reloaded.part_def_id(u1), Some(def_id));
        let def = reloaded.part_def(def_id).unwrap();
        assert_eq!(&*def.source_id, "custom:offline-amp");
        assert_eq!(def.content_hash, Some(packed_hash.0));
        assert_eq!(&*def.name, "Offline op-amp");
        assert_eq!(def.pins.len(), 5);
        assert_eq!(def.pins[0].role, PinRole::Input);
        assert!(def.sim.supply().is_some());
        match &def.sim {
            EmbeddedSimBinding::Subckt {
                entry,
                spice,
                terminals,
                ..
            } => {
                assert_eq!(&**entry, "CUSTOM_OPAMP");
                assert_eq!(terminals.len(), 5);
                assert!(spice.contains("Rin inp inn 1.5meg"));
            }
            other => panic!("expected Subckt binding, got {other:?}"),
        }
    }

    /// `PK5` / `PD9`: `hash_embedded(embedded, symbol_name)` reproduces `hash_part(part, spice)`
    /// bit-for-bit across every compiled built-in part and mounted custom parts covering `None`,
    /// `Primitive`, `Model`, `Subckt`, `SupplyDecl`, and all five `ParamKind`s.
    #[test]
    fn pk5_hash_embedded_matches_hash_part_for_all_builtins_and_custom_parts() {
        let symbols = SymbolLibrary::builtin();
        let catalog = Catalog::builtin();

        for entry in catalog.builtins() {
            let def = catalog.resolve(entry.source_id).unwrap();
            let sym = symbols.try_get(def.embedded.symbol).unwrap();
            let recomputed = crate::hash::hash_embedded(&def.embedded, sym.name)
                .expect("hash_embedded must succeed for built-in");
            assert_eq!(
                recomputed, def.content_hash,
                "PK5 hash_embedded mismatch for built-in {}",
                entry.source_id
            );
        }

        // Also check custom mounted parts covering Model, Subckt+SupplyDecl, Primitive, None, and
        // all five ParamKind variants (Real, Int, Bool, Enum, Text).
        let scratch = Scratch::new();
        let diode_toml = r#"
schema = 1
id = "custom-diode"
name = "Custom diode"
category = "Diodes"
description = "Custom diode model fixture"
designator_prefix = "D"

[symbol]
builtin = "Diode-COM-Standard"

[[pins]]
number = "1"
name = "a"
role = "passive"

[[pins]]
number = "2"
name = "k"
role = "passive"

[sim]
kind = "model"
spice_prefix = "d"
entry = "D_CUST"
spice = ".model D_CUST D(IS=1e-14 N=1.1)\n"
pins = ["1", "2"]
"#;
        let all_kinds_toml = r#"
schema = 1
id = "all-kinds"
name = "All param kinds"
category = "Passives"
description = "Exercises every ParamKind in PK5"
primary_param = "r"

[symbol]
builtin = "Resistor-IEEE-Standard"

[[pins]]
number = "2"
name = "b"
role = "passive"

[[pins]]
number = "1"
name = "a"
role = "passive"

[params.r]
kind = "real"
unit = "ohm"
default = "4.7k"
min = "1e-3"
max = "10M"

[params.count]
kind = "int"
default = 3
min = 1
max = 9
optional = true

[params.flag]
kind = "bool"
default = true

[params.mode]
kind = "enum"
variants = ["fast", "slow"]
default = "fast"

[params.note]
kind = "text"
default = "abc"
label = "Custom label"

[sim]
kind = "none"
"#;
        let dir = scratch.populate(
            "pk5-parity",
            [
                (
                    "manifest.toml",
                    manifest_toml("pk5-pack", "1.0.0").as_bytes(),
                ),
                (
                    "parts/opamps/amp.toml",
                    custom_opamp_toml("amp", "Custom amp", "models/amp.lib").as_bytes(),
                ),
                ("models/amp.lib", custom_opamp_spice("1meg").as_bytes()),
                ("parts/diodes/custom-diode.toml", diode_toml.as_bytes()),
                ("parts/passives/all-kinds.toml", all_kinds_toml.as_bytes()),
                (
                    "parts/passives/r-cust.toml",
                    custom_resistor_toml("r-cust", "2.2k").as_bytes(),
                ),
            ],
        );
        let mut custom_cat = Catalog::builtin();
        custom_cat.mount_dir(&dir).unwrap();
        for sid in [
            "pk5-pack/amp",
            "pk5-pack/custom-diode",
            "pk5-pack/all-kinds",
            "pk5-pack/r-cust",
        ] {
            let def = custom_cat.resolve(sid).unwrap();
            let sym = symbols.try_get(def.embedded.symbol).unwrap();
            let recomputed = crate::hash::hash_embedded(&def.embedded, sym.name)
                .expect("hash_embedded must succeed for custom part");
            assert_eq!(recomputed, def.content_hash, "PK5 mismatch for {sid}");
        }
    }

    /// `PD9` regression: an embedded definition whose fields were locally modified while keeping
    /// its stored `content_hash` MUST report `LocallyModified` both (a) when a newer v2 library of
    /// the same `source_id` is mounted (never `Newer`) and (b) when no matching library is mounted
    /// at all.
    #[test]
    fn diff_embedded_locally_modified_even_when_newer_mounted_or_unmounted() {
        let scratch = Scratch::new();
        let symbols = SymbolLibrary::builtin();
        let opamp_sym = symbols.by_name("IC-COM-OpAmp").unwrap();

        let v1_dir = scratch.populate(
            "lm-v1",
            [
                (
                    "manifest.toml",
                    manifest_toml("lm-pack", "1.0.0").as_bytes(),
                ),
                (
                    "parts/opamps/amp.toml",
                    custom_opamp_toml("amp", "Amp v1", "models/amp.lib").as_bytes(),
                ),
                ("models/amp.lib", custom_opamp_spice("1meg").as_bytes()),
            ],
        );
        let v2_dir = scratch.populate(
            "lm-v2",
            [
                (
                    "manifest.toml",
                    manifest_toml("lm-pack", "2.0.0").as_bytes(),
                ),
                (
                    "parts/opamps/amp.toml",
                    custom_opamp_toml("amp", "Amp v2", "models/amp.lib").as_bytes(),
                ),
                ("models/amp.lib", custom_opamp_spice("2meg").as_bytes()),
            ],
        );

        let mut cat_v1 = Catalog::builtin();
        cat_v1.mount_dir(&v1_dir).unwrap();
        let mut edited_v1 = (*cat_v1.to_embedded("lm-pack/amp").unwrap()).clone();
        // Edit the embedded definition while retaining v1's stored `content_hash`.
        edited_v1.description = Arc::from("Locally edited v1 description");
        let edited_v1 = Arc::new(edited_v1);

        let mut doc = Doc::new();
        let u1 = single_part_id(
            &doc.apply(Command::PlacePart {
                part: Part {
                    symbol: opamp_sym,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "U1".into(),
                    value: "".into(),
                },
                local_pins: edited_v1.local_pins.clone(),
                local_bounds: edited_v1.local_bounds,
                def: PlaceDef::Embed(edited_v1),
                params: Params::new(),
            })
            .unwrap(),
        );
        let def_id = doc.part_def_id(u1).unwrap();

        // Save and reload RON v3 so the check runs on a loaded document.
        let mut saved = Vec::new();
        doc.save(&mut saved).unwrap();
        let loaded = Doc::load(saved.as_slice()).unwrap();

        // (a) v2 of the same `source_id` is mounted: MUST report LocallyModified, NOT Newer.
        let mut cat_v2 = Catalog::builtin();
        cat_v2.mount_dir(&v2_dir).unwrap();
        assert_eq!(
            cat_v2.diff_embedded(&loaded),
            vec![DefUpdateAvailable::LocallyModified { def: def_id }]
        );

        // (b) No user library is mounted at all: MUST still report LocallyModified.
        let cat_builtin_only = Catalog::builtin();
        assert_eq!(
            cat_builtin_only.diff_embedded(&loaded),
            vec![DefUpdateAvailable::LocallyModified { def: def_id }]
        );
    }

    /// `PD8` / `PD10`: `to_embedded` validates through `omnia_doc::part_def::validate`, uses
    /// `SymbolLibrary::try_get`, refuses unknown symbols and mismatched pins, and re-anchors
    /// stale symbol geometry.
    #[test]
    fn to_embedded_validates_and_checks_symbol() {
        let catalog = Catalog::builtin();
        let res_def = catalog.resolve("omnia:resistor").unwrap();
        let emb = to_embedded(&res_def).unwrap();
        assert_eq!(emb, res_def.embedded);

        // Unknown symbol refused without panic.
        let mut bad_sym_emb = (*res_def.embedded).clone();
        bad_sym_emb.symbol = SymbolId(999);
        let bad_sym_def = PartDef {
            embedded: Arc::new(bad_sym_emb),
            ..(*res_def).clone()
        };
        assert!(matches!(
            to_embedded(&bad_sym_def),
            Err(LibraryError::UnknownSymbol(_))
        ));

        // Swapped pin numbers refused.
        let mut bad_pins_emb = (*res_def.embedded).clone();
        bad_pins_emb.pins.reverse();
        let bad_pins_def = PartDef {
            embedded: Arc::new(bad_pins_emb),
            ..(*res_def).clone()
        };
        assert!(matches!(
            to_embedded(&bad_pins_def),
            Err(LibraryError::PinMismatch(_))
        ));

        // Stale local_bounds are re-anchored from SymbolLibrary::try_get.
        let mut stale_geom_emb = (*res_def.embedded).clone();
        stale_geom_emb.local_bounds = Rect::new(
            Pt {
                x: -PIN_LATTICE_NM,
                y: -PIN_LATTICE_NM,
            },
            Pt {
                x: PIN_LATTICE_NM,
                y: PIN_LATTICE_NM,
            },
        )
        .unwrap();
        let stale_geom_def = PartDef {
            embedded: Arc::new(stale_geom_emb),
            ..(*res_def).clone()
        };
        let reanchored = to_embedded(&stale_geom_def).unwrap();
        assert_eq!(reanchored.local_bounds, res_def.embedded.local_bounds);

        // Invalid definition fails PD10 validate.
        let mut invalid_emb = (*res_def.embedded).clone();
        invalid_emb.source_id = Arc::from("");
        let invalid_def = PartDef {
            embedded: Arc::new(invalid_emb),
            ..(*res_def).clone()
        };
        assert!(matches!(
            to_embedded(&invalid_def),
            Err(LibraryError::InvalidDef(_))
        ));
    }

    /// Non-Real primary parameter kinds (`Int`, `Bool`, `Enum`, `Text`) and
    /// `place_command_with_value` parse, validate, omit equal-to-default overrides, and refuse
    /// invalid values cleanly.
    #[test]
    fn place_command_with_value_covers_all_param_kinds() {
        let scratch = Scratch::new();
        let multi_toml = |id: &str, kind_block: &str| {
            format!(
                r#"
schema = 1
id = "{id}"
name = "Typed {id}"
category = "Passives"
description = "Typed primary param test"
designator_prefix = "R"
primary_param = "p"

[symbol]
builtin = "Resistor-IEEE-Standard"

[[pins]]
number = "1"
name = "a"
role = "passive"

[[pins]]
number = "2"
name = "b"
role = "passive"

[params.p]
{kind_block}

[sim]
kind = "none"
"#
            )
        };
        let dir = scratch.populate(
            "typed-pack",
            [
                ("manifest.toml", manifest_toml("typed", "1.0.0").as_bytes()),
                (
                    "parts/passives/p-int.toml",
                    multi_toml("p-int", "kind = \"int\"\ndefault = 5\nmin = 1\nmax = 10")
                        .as_bytes(),
                ),
                (
                    "parts/passives/p-bool.toml",
                    multi_toml("p-bool", "kind = \"bool\"\ndefault = false").as_bytes(),
                ),
                (
                    "parts/passives/p-enum.toml",
                    multi_toml(
                        "p-enum",
                        "kind = \"enum\"\nvariants = [\"a\", \"b\"]\ndefault = \"a\"",
                    )
                    .as_bytes(),
                ),
                (
                    "parts/passives/p-text.toml",
                    multi_toml("p-text", "kind = \"text\"\ndefault = \"hi\"").as_bytes(),
                ),
            ],
        );
        let mut catalog = Catalog::builtin();
        catalog.mount_dir(&dir).unwrap();
        let mut doc = Doc::new();

        // Int: override, equal-to-default, out-of-range.
        let p_int = single_part_id(
            &doc.apply(
                catalog
                    .place_command_with_value(
                        "typed/p-int",
                        Pt::ZERO,
                        Orient::IDENTITY,
                        "R1".into(),
                        Some(" 8 "),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        assert_eq!(&*doc.part(p_int).unwrap().value, "8");
        assert_eq!(
            doc.part_params(p_int).unwrap().get("p"),
            Some(&ParamValue::Int(8))
        );
        let p_int_def = single_part_id(
            &doc.apply(
                catalog
                    .place_command_with_value(
                        "typed/p-int",
                        Pt {
                            x: 10 * PIN_LATTICE_NM,
                            y: 0,
                        },
                        Orient::IDENTITY,
                        "R2".into(),
                        Some("5"),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        assert!(doc.part_params(p_int_def).unwrap().is_empty());
        assert!(matches!(
            catalog.place_command_with_value(
                "typed/p-int",
                Pt::ZERO,
                Orient::IDENTITY,
                "R3".into(),
                Some("11"),
            ),
            Err(PlaceError::InvalidValue { .. })
        ));

        // Bool: override, equal-to-default, invalid.
        let p_bool = single_part_id(
            &doc.apply(
                catalog
                    .place_command_with_value(
                        "typed/p-bool",
                        Pt {
                            x: 20 * PIN_LATTICE_NM,
                            y: 0,
                        },
                        Orient::IDENTITY,
                        "R4".into(),
                        Some("true"),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        assert_eq!(&*doc.part(p_bool).unwrap().value, "true");
        assert_eq!(
            doc.part_params(p_bool).unwrap().get("p"),
            Some(&ParamValue::Bool(true))
        );
        assert!(matches!(
            catalog.place_command_with_value(
                "typed/p-bool",
                Pt::ZERO,
                Orient::IDENTITY,
                "R5".into(),
                Some("yes"),
            ),
            Err(PlaceError::InvalidValue { .. })
        ));

        // Enum: override, unknown variant.
        let p_enum = single_part_id(
            &doc.apply(
                catalog
                    .place_command_with_value(
                        "typed/p-enum",
                        Pt {
                            x: 30 * PIN_LATTICE_NM,
                            y: 0,
                        },
                        Orient::IDENTITY,
                        "R6".into(),
                        Some("b"),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        assert_eq!(&*doc.part(p_enum).unwrap().value, "b");
        assert!(matches!(
            catalog.place_command_with_value(
                "typed/p-enum",
                Pt::ZERO,
                Orient::IDENTITY,
                "R7".into(),
                Some("c"),
            ),
            Err(PlaceError::InvalidValue { .. })
        ));

        // Text: override, too long.
        let p_text = single_part_id(
            &doc.apply(
                catalog
                    .place_command_with_value(
                        "typed/p-text",
                        Pt {
                            x: 40 * PIN_LATTICE_NM,
                            y: 0,
                        },
                        Orient::IDENTITY,
                        "R8".into(),
                        Some("custom"),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        assert_eq!(&*doc.part(p_text).unwrap().value, "custom");
        let long_text = "x".repeat(MAX_PARAM_STRING_BYTES + 1);
        assert!(matches!(
            catalog.place_command_with_value(
                "typed/p-text",
                Pt::ZERO,
                Orient::IDENTITY,
                "R9".into(),
                Some(&long_text),
            ),
            Err(PlaceError::InvalidValue { .. })
        ));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(12))]

        /// `PINV2`: `diff_embedded` returns identical findings in identical order regardless of
        /// the order in which user packs are mounted.
        #[test]
        fn pinv2_diff_embedded_order_independent_of_mount_order(
            order in Just(vec![0usize, 1, 2, 3]).prop_shuffle()
        ) {
            let scratch = Scratch::new();
            let pack_names = ["pack-d", "pack-b", "pack-a", "pack-c"];
            let pack_dirs: Vec<PathBuf> = pack_names
                .iter()
                .map(|name| {
                    scratch.populate(
                        name,
                        [
                            ("manifest.toml", manifest_toml(name, "1.0.0").as_bytes()),
                            (
                                "parts/passives/shared.toml",
                                custom_resistor_toml("shared", "3.3k").as_bytes(),
                            ),
                            (
                                "parts/opamps/amp.toml",
                                custom_opamp_toml("amp", "Amp v2", "models/amp.lib").as_bytes(),
                            ),
                            ("models/amp.lib", custom_opamp_spice("5meg").as_bytes()),
                        ],
                    )
                })
                .collect();

            // Build a doc with: (0) SameContentDifferentSource for "shared", (1) Newer for
            // "pack-c/amp", (2) UnknownSymbol.
            let origin_dir = scratch.populate(
                "origin",
                [
                    ("manifest.toml", manifest_toml("pack-z", "1.0.0").as_bytes()),
                    (
                        "parts/passives/shared.toml",
                        custom_resistor_toml("shared", "3.3k").as_bytes(),
                    ),
                ],
            );
            let old_c_dir = scratch.populate(
                "old-c",
                [
                    ("manifest.toml", manifest_toml("pack-c", "0.9.0").as_bytes()),
                    (
                        "parts/opamps/amp.toml",
                        custom_opamp_toml("amp", "Amp v1", "models/amp.lib").as_bytes(),
                    ),
                    ("models/amp.lib", custom_opamp_spice("1meg").as_bytes()),
                ],
            );
            let mut setup_cat = Catalog::builtin();
            setup_cat.mount_dir(&origin_dir).unwrap();
            setup_cat.mount_dir(&old_c_dir).unwrap();

            let mut doc = Doc::new();
            let p0 = single_part_id(
                &doc.apply(
                    setup_cat
                        .place_command("pack-z/shared", Pt::ZERO, Orient::IDENTITY, "R1".into())
                        .unwrap(),
                )
                .unwrap(),
            );
            let p1 = single_part_id(
                &doc.apply(
                    setup_cat
                        .place_command(
                            "pack-c/amp",
                            Pt { x: 20 * PIN_LATTICE_NM, y: 0 },
                            Orient::IDENTITY,
                            "U1".into(),
                        )
                        .unwrap(),
                )
                .unwrap(),
            );
            let def0 = doc.part_def_id(p0).unwrap();
            let def1 = doc.part_def_id(p1).unwrap();

            let mut cat_canon = Catalog::builtin();
            for dir in &pack_dirs {
                cat_canon.mount_dir(dir).unwrap();
            }

            let mut cat_shuffled = Catalog::builtin();
            for idx in order {
                cat_shuffled.mount_dir(&pack_dirs[idx]).unwrap();
            }

            let canon_diff = cat_canon.diff_embedded(&doc);
            let shuf_diff = cat_shuffled.diff_embedded(&doc);
            prop_assert_eq!(&canon_diff, &shuf_diff);
            prop_assert_eq!(canon_diff.len(), 2);
            prop_assert_eq!(canon_diff[0].def_id(), def0);
            prop_assert_eq!(canon_diff[1].def_id(), def1);
            let first_ok = matches!(
                &canon_diff[0],
                DefUpdateAvailable::SameContentDifferentSource { library_source_id, .. }
                    if &**library_source_id == "pack-a/shared"
            );
            prop_assert!(first_ok, "unexpected first diff: {:?}", canon_diff[0]);
            let second_ok = matches!(
                &canon_diff[1],
                DefUpdateAvailable::Newer { to, .. } if &*to.source_id == "pack-c/amp"
            );
            prop_assert!(second_ok, "unexpected second diff: {:?}", canon_diff[1]);
        }
    }

    #[test]
    fn diff_embedded_model_spice_prefix_case_change_is_newer_not_locally_modified() {
        let scratch = Scratch::new();
        let diode_toml = |prefix: &str| {
            format!(
                "schema = 1\n\
id = \"diode-case\"\n\
name = \"Case Test Diode\"\n\
category = \"Diodes\"\n\
description = \"Checks verbatim spice_prefix hashing\"\n\
designator_prefix = \"D\"\n\
\n\
[symbol]\n\
builtin = \"Diode-COM-Standard\"\n\
\n\
[[pins]]\n\
number = \"1\"\n\
name = \"A\"\n\
role = \"passive\"\n\
\n\
[[pins]]\n\
number = \"2\"\n\
name = \"K\"\n\
role = \"passive\"\n\
\n\
[sim]\n\
kind = \"model\"\n\
spice_prefix = \"{prefix}\"\n\
entry = \"DTEST\"\n\
pins = [\"1\", \"2\"]\n\
spice = \".model DTEST D(IS=1e-14)\"\n"
            )
        };
        let manifest = |id: &str| {
            format!("schema = 1\nid = \"{id}\"\nname = \"Pack {id}\"\nversion = \"1.0.0\"\n")
        };

        let lower_dir = scratch.populate(
            "diode-lower",
            [
                ("manifest.toml", manifest("lab").as_bytes()),
                ("parts/diodes/diode-case.toml", diode_toml("d").as_bytes()),
            ],
        );
        let upper_same_source = scratch.populate(
            "diode-upper-same",
            [
                ("manifest.toml", manifest("lab").as_bytes()),
                ("parts/diodes/diode-case.toml", diode_toml("D").as_bytes()),
            ],
        );
        let upper_other_source = scratch.populate(
            "diode-upper-other",
            [
                ("manifest.toml", manifest("alt").as_bytes()),
                ("parts/diodes/diode-case.toml", diode_toml("D").as_bytes()),
            ],
        );
        let lower_other_source = scratch.populate(
            "diode-lower-other",
            [
                ("manifest.toml", manifest("alt").as_bytes()),
                ("parts/diodes/diode-case.toml", diode_toml("d").as_bytes()),
            ],
        );

        let mut cat_v1 = Catalog::builtin();
        cat_v1.mount_dir(&lower_dir).unwrap();
        let mut doc = Doc::new();
        let pid = single_part_id(
            &doc.apply(
                cat_v1
                    .place_command("lab/diode-case", Pt::ZERO, Orient::IDENTITY, "D1".into())
                    .unwrap(),
            )
            .unwrap(),
        );
        let def_id = doc.part_def_id(pid).unwrap();
        let mut saved = Vec::new();
        doc.save(&mut saved).unwrap();
        let reloaded = Doc::load(saved.as_slice()).unwrap();

        // Same source_id with opposite spice_prefix case has a distinct PK5 hash -> Newer.
        let mut cat_v2 = Catalog::builtin();
        cat_v2.mount_dir(&upper_same_source).unwrap();
        let diff_same = cat_v2.diff_embedded(&reloaded);
        assert_eq!(diff_same.len(), 1);
        assert!(
            matches!(&diff_same[0], DefUpdateAvailable::Newer { def, to } if *def == def_id && &*to.source_id == "lab/diode-case"),
            "expected Newer for spice_prefix case change, got {diff_same:?}"
        );

        // Different source_id with opposite spice_prefix case does not collide on PK5.
        let mut cat_alt_upper = Catalog::builtin();
        cat_alt_upper.mount_dir(&upper_other_source).unwrap();
        assert!(
            cat_alt_upper.diff_embedded(&reloaded).is_empty(),
            "opposite spice_prefix case must not match by hash or report LocallyModified"
        );

        // Different source_id with identical lowercase spice_prefix matches as SameContentDifferentSource.
        let mut cat_alt_lower = Catalog::builtin();
        cat_alt_lower.mount_dir(&lower_other_source).unwrap();
        let diff_alt = cat_alt_lower.diff_embedded(&reloaded);
        assert_eq!(
            diff_alt,
            vec![DefUpdateAvailable::SameContentDifferentSource {
                def: def_id,
                library_source_id: Arc::from("alt/diode-case"),
            }]
        );
    }

    #[test]
    fn s1_1_sd10_rail_placement_sets_distinct_preset_or_explicit_names_keeping_dc_separate() {
        let catalog = Catalog::builtin();
        let symbols = SymbolLibrary::builtin();
        let pos_sym = symbols
            .by_name("Power-Omnia-RailPos")
            .expect("Power-Omnia-RailPos");
        let neg_sym = symbols
            .by_name("Power-Omnia-RailNeg")
            .expect("Power-Omnia-RailNeg");

        let mut doc = Doc::new();
        let pos_id = single_part_id(
            &doc.apply(
                catalog
                    .place_symbol(pos_sym, Pt::ZERO, Orient::IDENTITY, "".into(), None)
                    .unwrap(),
            )
            .unwrap(),
        );
        let neg_id = single_part_id(
            &doc.apply(
                catalog
                    .place_symbol(
                        neg_sym,
                        Pt::new(10_160_000, 0).unwrap(),
                        Orient::IDENTITY,
                        "".into(),
                        None,
                    )
                    .unwrap(),
            )
            .unwrap(),
        );
        let custom_id = single_part_id(
            &doc.apply(
                catalog
                    .place_command_with_value(
                        "omnia:rail-pos-5v",
                        Pt::new(20_320_000, 0).unwrap(),
                        Orient::IDENTITY,
                        "".into(),
                        Some("VDD_IO"),
                    )
                    .unwrap(),
            )
            .unwrap(),
        );

        assert_eq!(doc.part(pos_id).unwrap().value.as_ref(), "+5V");
        assert_eq!(doc.part(neg_id).unwrap().value.as_ref(), "-12V");
        assert_ne!(
            doc.part(pos_id).unwrap().value,
            doc.part(neg_id).unwrap().value
        );
        assert_eq!(doc.part(custom_id).unwrap().value.as_ref(), "VDD_IO");

        // `dc` remains a separate typed parameter with empty overrides on default placement.
        assert!(doc.part_params(pos_id).unwrap().is_empty());
        assert!(doc.part_params(neg_id).unwrap().is_empty());
        assert!(doc.part_params(custom_id).unwrap().is_empty());
        assert!(matches!(
            doc.resolved_param(pos_id, "dc"),
            Some(ParamValue::Real { value, .. }) if (value.get() - 5.0).abs() < 1e-12
        ));
        assert!(matches!(
            doc.resolved_param(neg_id, "dc"),
            Some(ParamValue::Real { value, .. }) if (value.get() - (-12.0)).abs() < 1e-12
        ));
        assert!(matches!(
            doc.resolved_param(custom_id, "dc"),
            Some(ParamValue::Real { value, .. }) if (value.get() - 5.0).abs() < 1e-12
        ));

        // Explicit rail name with `place_symbol` works and control chars are rejected.
        let explicit_pos = catalog
            .place_symbol(pos_sym, Pt::ZERO, Orient::IDENTITY, "".into(), Some("+5V"))
            .unwrap();
        assert!(matches!(
            explicit_pos,
            Command::PlacePart { ref part, ref params, .. } if part.value.as_ref() == "+5V" && params.is_empty()
        ));
        assert!(matches!(
            catalog.place_command_with_value(
                "omnia:rail-pos-5v",
                Pt::ZERO,
                Orient::IDENTITY,
                "".into(),
                Some("BAD\nNAME"),
            ),
            Err(PlaceError::InvalidValue { .. })
        ));

        // Every built-in rail preset places with its own distinct non-empty name.
        let mut names = std::collections::BTreeSet::new();
        for (id, expected) in [
            ("omnia:rail-pos-3v3", "+3.3V"),
            ("omnia:rail-pos-5v", "+5V"),
            ("omnia:rail-pos-12v", "+12V"),
            ("omnia:rail-pos-15v", "+15V"),
            ("omnia:rail-neg-5v", "-5V"),
            ("omnia:rail-neg-12v", "-12V"),
            ("omnia:rail-neg-15v", "-15V"),
        ] {
            let cmd = catalog
                .place_command(id, Pt::ZERO, Orient::IDENTITY, "".into())
                .unwrap();
            let Command::PlacePart { part, .. } = cmd else {
                panic!("expected PlacePart for {id}");
            };
            assert_eq!(part.value.as_ref(), expected);
            assert!(names.insert(part.value));
        }
        assert_eq!(names.len(), 7);
    }

    #[test]
    fn s1_1_pulse_sources_refuse_zero_period() {
        let catalog = Catalog::builtin();
        for (source_id, designator) in [
            ("omnia:vsource-pulse", "V1"),
            ("omnia:isource-dc", "I1"),
            ("omnia:vsource-ac", "V2"),
            ("omnia:vsource-dc", "V3"),
        ] {
            let mut doc = Doc::new();
            let pid = single_part_id(
                &doc.apply(
                    catalog
                        .place_command(source_id, Pt::ZERO, Orient::IDENTITY, designator.into())
                        .unwrap(),
                )
                .unwrap(),
            );
            let zero = ParamValue::Real {
                raw: Arc::from("0"),
                value: omnia_doc::FiniteF64::new(0.0).unwrap(),
            };
            let err = doc
                .apply(Command::SetParam {
                    part: pid,
                    name: Arc::from("period"),
                    value: Some(zero),
                })
                .expect_err("zero PULSE period must be refused by schema min");
            assert!(
                matches!(
                    err,
                    omnia_doc::CommandError::InvalidParam { part, ref name }
                        if part == pid && &**name == "period"
                ),
                "expected InvalidParam for zero period on {source_id}, got {err:?}"
            );
        }
    }
}
