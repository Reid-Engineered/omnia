//! Versioned RON test sheets (`PK9`, `PD8`, `EK7`, `EQ3`). Derived state is rebuilt through
//! validated inserts.
//!
//! `Doc::save` writes RON `version: 3` when `ext` is empty (`EQ3`) or `version: 4` when any `ext`
//! block is present (`EK7`), preserving the deduplicated `part_defs` table indexed by
//! `PartDefId` (`None` for retained or empty slots, trailing `None`s kept so the arena length
//! survives without renumbering), per-part `def` + `params` (no duplicated pin/bound geometry),
//! and sorted `DocExt` metadata.
//! `Doc::load` reads `version: 3` and `version: 4` through `validate` and `validate_instance`,
//! migrates `version: 2` strictly into unmodelled definitions (`PD8`, `XD1`), and refuses every
//! other version (`v1` and `v5+`).

use std::{
    collections::BTreeMap,
    fmt,
    io::{self, Read, Write},
    sync::Arc,
};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, Visitor},
    ser::{SerializeMap, SerializeSeq},
};

use crate::{
    DocExt, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, ExtEntry,
    ExtPayload, FiniteF64, MAX_EXT_NAMESPACE_BYTES, MAX_EXT_NAMESPACES, ParamKind, ParamValue,
    Params, PartDefId, PinRole, PluginNamespace, PrimitiveKind, SupplyDecl,
    ext::{decode_base64, encode_base64},
};

use super::*;

type Coords = (i32, i32);

/// Typed error payload wrapped in an `io::Error` (`InvalidData`) when [`Doc::load`] encounters an
/// unsupported RON test-sheet version (`PK9`, `PTC-version-refuse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsupportedVersionError {
    pub version: u32,
}

impl fmt::Display for UnsupportedVersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unsupported test-sheet version: {}", self.version)
    }
}

impl std::error::Error for UnsupportedVersionError {}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename = "Sheet", deny_unknown_fields)]
struct SheetV2 {
    version: u32,
    revision: u64,
    parts: Vec<Option<PartRecordV2>>,
    wires: Vec<Option<(Coords, Coords)>>,
    labels: Vec<Option<(Coords, String)>>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename = "PartRecord", deny_unknown_fields)]
struct PartRecordV2 {
    symbol: u16,
    at: Coords,
    orient: u8,
    designator: String,
    value: String,
    local_pins: Vec<Coords>,
    local_bounds: (Coords, Coords),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename = "Sheet", deny_unknown_fields)]
struct SheetV3 {
    version: u32,
    revision: u64,
    part_defs: Vec<Option<PartDefRecord>>,
    parts: Vec<Option<PartRecordV3>>,
    wires: Vec<Option<(Coords, Coords)>>,
    labels: Vec<Option<(Coords, String)>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename = "Sheet", deny_unknown_fields)]
struct SheetV4 {
    version: u32,
    revision: u64,
    part_defs: Vec<Option<PartDefRecord>>,
    parts: Vec<Option<PartRecordV3>>,
    wires: Vec<Option<(Coords, Coords)>>,
    labels: Vec<Option<(Coords, String)>>,
    ext: UniqueExtMap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum GlobalLabelShapeRecord {
    Input,
    Output,
    Bidirectional,
    TriState,
    Passive,
}

impl From<GlobalLabelShape> for GlobalLabelShapeRecord {
    fn from(shape: GlobalLabelShape) -> Self {
        match shape {
            GlobalLabelShape::Input => Self::Input,
            GlobalLabelShape::Output => Self::Output,
            GlobalLabelShape::Bidirectional => Self::Bidirectional,
            GlobalLabelShape::TriState => Self::TriState,
            GlobalLabelShape::Passive => Self::Passive,
        }
    }
}

impl From<GlobalLabelShapeRecord> for GlobalLabelShape {
    fn from(shape: GlobalLabelShapeRecord) -> Self {
        match shape {
            GlobalLabelShapeRecord::Input => Self::Input,
            GlobalLabelShapeRecord::Output => Self::Output,
            GlobalLabelShapeRecord::Bidirectional => Self::Bidirectional,
            GlobalLabelShapeRecord::TriState => Self::TriState,
            GlobalLabelShapeRecord::Passive => Self::Passive,
        }
    }
}

fn default_scale_pct() -> u16 {
    GlobalLabelScale::DEFAULT_PERCENT
}

fn is_default_scale_pct(scale: &u16) -> bool {
    *scale == GlobalLabelScale::DEFAULT_PERCENT
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum LabelKindRecord {
    #[default]
    Local,
    Global {
        shape: GlobalLabelShapeRecord,
        orient: u8,
        #[serde(
            default = "default_scale_pct",
            skip_serializing_if = "is_default_scale_pct"
        )]
        scale: u16,
    },
}

fn is_local_kind_record(kind: &LabelKindRecord) -> bool {
    matches!(kind, LabelKindRecord::Local)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelRecordV5 {
    at: Coords,
    text: String,
    #[serde(default, skip_serializing_if = "is_local_kind_record")]
    kind: LabelKindRecord,
}

#[derive(Debug, Deserialize)]
#[serde(rename = "Sheet", deny_unknown_fields)]
struct SheetV5 {
    version: u32,
    revision: u64,
    part_defs: Vec<Option<PartDefRecord>>,
    parts: Vec<Option<PartRecordV3>>,
    wires: Vec<Option<(Coords, Coords)>>,
    labels: Vec<Option<LabelRecordV5>>,
    #[serde(default)]
    ext: UniqueExtMap,
}

#[derive(Debug, Default)]
struct UniqueExtMap(BTreeMap<PluginNamespace, NamespaceExtRecord>);

impl<'de> Deserialize<'de> for UniqueExtMap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ExtMapVisitor;

        impl<'de> Visitor<'de> for ExtMapVisitor {
            type Value = UniqueExtMap;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of unique EK2 plugin namespaces to extension blocks")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    if out.len() >= MAX_EXT_NAMESPACES {
                        return Err(de::Error::custom(
                            "ext exceeds EK6 maximum of 32 namespaces",
                        ));
                    }
                    let ns = PluginNamespace::parse(&key).map_err(|_| {
                        de::Error::custom(format!("invalid EK2 plugin namespace {key:?}"))
                    })?;
                    if out.contains_key(&ns) {
                        return Err(de::Error::custom(format!(
                            "duplicate plugin namespace {key:?}"
                        )));
                    }
                    let value = map.next_value::<NamespaceExtRecord>()?;
                    out.insert(ns, value);
                }
                Ok(UniqueExtMap(out))
            }
        }

        deserializer.deserialize_map(ExtMapVisitor)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NamespaceExtRecord {
    doc: Option<ExtEntryRecord>,
    items: UniqueItemExtMap,
}

#[derive(Debug)]
struct UniqueItemExtMap(BTreeMap<ItemIdRecord, ExtEntryRecord>);

impl<'de> Deserialize<'de> for UniqueItemExtMap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Even the smallest compact RON item entry exceeds 32 bytes, so > 8,192 entries cannot
        // fit within the 256 KiB per-namespace cap (`EK6`).
        const MAX_ITEMS_IN_NAMESPACE: usize = MAX_EXT_NAMESPACE_BYTES / 32;

        struct ItemExtVisitor;

        impl<'de> Visitor<'de> for ItemExtVisitor {
            type Value = UniqueItemExtMap;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of unique ItemIds to extension entries")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = BTreeMap::new();
                while let Some(key) = map.next_key::<ItemIdRecord>()? {
                    if out.len() >= MAX_ITEMS_IN_NAMESPACE {
                        return Err(de::Error::custom(
                            "ext namespace exceeds maximum item entry count",
                        ));
                    }
                    if out.contains_key(&key) {
                        return Err(de::Error::custom(format!(
                            "duplicate item extension entry for {key:?}"
                        )));
                    }
                    let value = map.next_value::<ExtEntryRecord>()?;
                    out.insert(key, value);
                }
                Ok(UniqueItemExtMap(out))
            }
        }

        deserializer.deserialize_map(ItemExtVisitor)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum ItemIdRecord {
    Part(u32),
    Wire(u32),
    Label(u32),
}

impl From<ItemId> for ItemIdRecord {
    fn from(id: ItemId) -> Self {
        match id {
            ItemId::Part(p) => Self::Part(p.0),
            ItemId::Wire(w) => Self::Wire(w.0),
            ItemId::Label(l) => Self::Label(l.0),
        }
    }
}

impl From<ItemIdRecord> for ItemId {
    fn from(rec: ItemIdRecord) -> Self {
        match rec {
            ItemIdRecord::Part(p) => Self::Part(PartId(p)),
            ItemIdRecord::Wire(w) => Self::Wire(WireId(w)),
            ItemIdRecord::Label(l) => Self::Label(LabelId(l)),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtEntryRecord {
    schema_version: u32,
    payload: ExtPayloadRecord,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
enum ExtPayloadRecord {
    Text(String),
    Bytes(String),
}

impl ExtEntryRecord {
    fn into_entry(self) -> io::Result<ExtEntry> {
        let payload = match self.payload {
            ExtPayloadRecord::Text(text) => {
                if text.len() > MAX_EXT_NAMESPACE_BYTES {
                    return Err(invalid("ext text payload exceeds EK6 256 KiB cap"));
                }
                ExtPayload::Text(text.into())
            }
            ExtPayloadRecord::Bytes(b64) => {
                const MAX_DECODED_BYTES: usize = (MAX_EXT_NAMESPACE_BYTES / 4) * 3;
                let bytes = decode_base64(&b64, MAX_DECODED_BYTES).map_err(invalid)?;
                ExtPayload::Bytes(bytes.into())
            }
        };
        Ok(ExtEntry {
            schema_version: self.schema_version,
            payload,
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartRecordV3 {
    symbol: u16,
    at: Coords,
    orient: u8,
    designator: String,
    value: String,
    def: u32,
    #[serde(deserialize_with = "deserialize_unique_params")]
    params: BTreeMap<String, ParamValueRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    designator_offset: Option<Coords>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value_offset: Option<Coords>,
}

/// Deserializes a part's parameter override map, refusing duplicate keys instead of silently
/// overwriting earlier entries (`PD8`, `PINV12`).
fn deserialize_unique_params<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, ParamValueRecord>, D::Error>
where
    D: Deserializer<'de>,
{
    struct UniqueParamsVisitor;

    impl<'de> Visitor<'de> for UniqueParamsVisitor {
        type Value = BTreeMap<String, ParamValueRecord>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a parameter override map with unique keys")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, ParamValueRecord>()? {
                if out.insert(key.clone(), value).is_some() {
                    return Err(de::Error::custom(format!(
                        "duplicate parameter override {key:?}"
                    )));
                }
            }
            Ok(out)
        }
    }

    deserializer.deserialize_map(UniqueParamsVisitor)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartDefRecord {
    source_id: String,
    content_hash: Option<String>,
    name: String,
    category: String,
    description: String,
    designator_prefix: String,
    symbol: u16,
    local_pins: Vec<Coords>,
    local_bounds: (Coords, Coords),
    pins: Vec<EmbeddedPinRecord>,
    params: Vec<EmbeddedParamSpecRecord>,
    primary_param: Option<String>,
    sim: EmbeddedSimBindingRecord,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmbeddedPinRecord {
    number: String,
    name: String,
    role: PinRoleRecord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum PinRoleRecord {
    Passive,
    Input,
    Output,
    Bidir,
    Power,
    Ground,
    NoConnect,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmbeddedParamSpecRecord {
    name: String,
    label: String,
    kind: ParamKindRecord,
    default: ParamValueRecord,
    optional: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum ParamKindRecord {
    Real {
        unit: Option<String>,
        min: Option<f64>,
        max: Option<f64>,
    },
    Int {
        min: Option<i64>,
        max: Option<i64>,
    },
    Bool,
    Enum(Vec<String>),
    Text,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum ParamValueRecord {
    Real { raw: String, value: f64 },
    Int(i64),
    Bool(bool),
    Enum(String),
    Text(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum PrimitiveKindRecord {
    Resistor,
    Capacitor,
    Inductor,
    Potentiometer,
    VSource,
    ISource,
    Vcvs,
    Cccs,
    Vccs,
    Ccvs,
    Ground,
    Switch,
    Rail,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SupplyDeclRecord {
    pos: u16,
    neg: u16,
    implicit: Option<(f64, f64)>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum EmbeddedSimBindingRecord {
    None,
    Primitive {
        kind: PrimitiveKindRecord,
        terminals: Vec<u16>,
    },
    Model {
        spice_prefix: char,
        entry: String,
        terminals: Vec<u16>,
        spice: String,
        supply: Option<SupplyDeclRecord>,
    },
    Subckt {
        entry: String,
        terminals: Vec<u16>,
        spice: String,
        supply: Option<SupplyDeclRecord>,
    },
}

/// Result of single-pass version-dispatched top-level struct deserialization.
///
/// When `version` is the first field (every `Doc::save` output and standard fixture), the sheet
/// is deserialized directly in one pass without buffering. Hand-edited files that place `version`
/// after another field return `Fallback(version)` so `Doc::load` re-parses with the matching
/// strict schema.
enum ParsedSheet {
    V2(SheetV2),
    V3(SheetV3),
    V4(SheetV4),
    V5(SheetV5),
    Unsupported(u32),
    Fallback(u32),
}

enum MaybeVersionKey {
    Version,
    Other,
}

impl<'de> Deserialize<'de> for MaybeVersionKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl Visitor<'_> for KeyVisitor {
            type Value = MaybeVersionKey;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a field identifier")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(if v == "version" {
                    MaybeVersionKey::Version
                } else {
                    MaybeVersionKey::Other
                })
            }
        }
        deserializer.deserialize_identifier(KeyVisitor)
    }
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum FieldV2 {
    Version,
    Revision,
    Parts,
    Wires,
    Labels,
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum FieldV3 {
    Version,
    Revision,
    PartDefs,
    Parts,
    Wires,
    Labels,
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum FieldV4 {
    Version,
    Revision,
    PartDefs,
    Parts,
    Wires,
    Labels,
    Ext,
}

impl<'de> Deserialize<'de> for ParsedSheet {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SheetVisitor;
        impl<'de> Visitor<'de> for SheetVisitor {
            type Value = ParsedSheet;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a versioned Omnia RON sheet")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let Some(first) = map.next_key::<MaybeVersionKey>()? else {
                    return Err(de::Error::missing_field("version"));
                };
                if matches!(first, MaybeVersionKey::Other) {
                    let _ = map.next_value::<de::IgnoredAny>()?;
                    let mut version: Option<u32> = None;
                    while let Some(key) = map.next_key::<MaybeVersionKey>()? {
                        match key {
                            MaybeVersionKey::Version => {
                                if version.is_some() {
                                    return Err(de::Error::duplicate_field("version"));
                                }
                                version = Some(map.next_value::<u32>()?);
                            }
                            MaybeVersionKey::Other => {
                                let _ = map.next_value::<de::IgnoredAny>()?;
                            }
                        }
                    }
                    let version = version.ok_or_else(|| de::Error::missing_field("version"))?;
                    return Ok(ParsedSheet::Fallback(version));
                }

                let version: u32 = map.next_value()?;
                match version {
                    2 => {
                        let mut revision = None;
                        let mut parts = None;
                        let mut wires = None;
                        let mut labels = None;
                        while let Some(key) = map.next_key::<FieldV2>()? {
                            match key {
                                FieldV2::Version => {
                                    return Err(de::Error::duplicate_field("version"));
                                }
                                FieldV2::Revision => {
                                    if revision.is_some() {
                                        return Err(de::Error::duplicate_field("revision"));
                                    }
                                    revision = Some(map.next_value()?);
                                }
                                FieldV2::Parts => {
                                    if parts.is_some() {
                                        return Err(de::Error::duplicate_field("parts"));
                                    }
                                    parts = Some(map.next_value()?);
                                }
                                FieldV2::Wires => {
                                    if wires.is_some() {
                                        return Err(de::Error::duplicate_field("wires"));
                                    }
                                    wires = Some(map.next_value()?);
                                }
                                FieldV2::Labels => {
                                    if labels.is_some() {
                                        return Err(de::Error::duplicate_field("labels"));
                                    }
                                    labels = Some(map.next_value()?);
                                }
                            }
                        }
                        Ok(ParsedSheet::V2(SheetV2 {
                            version,
                            revision: revision
                                .ok_or_else(|| de::Error::missing_field("revision"))?,
                            parts: parts.ok_or_else(|| de::Error::missing_field("parts"))?,
                            wires: wires.ok_or_else(|| de::Error::missing_field("wires"))?,
                            labels: labels.ok_or_else(|| de::Error::missing_field("labels"))?,
                        }))
                    }
                    3 => {
                        let mut revision = None;
                        let mut part_defs = None;
                        let mut parts = None;
                        let mut wires = None;
                        let mut labels = None;
                        while let Some(key) = map.next_key::<FieldV3>()? {
                            match key {
                                FieldV3::Version => {
                                    return Err(de::Error::duplicate_field("version"));
                                }
                                FieldV3::Revision => {
                                    if revision.is_some() {
                                        return Err(de::Error::duplicate_field("revision"));
                                    }
                                    revision = Some(map.next_value()?);
                                }
                                FieldV3::PartDefs => {
                                    if part_defs.is_some() {
                                        return Err(de::Error::duplicate_field("part_defs"));
                                    }
                                    part_defs = Some(map.next_value()?);
                                }
                                FieldV3::Parts => {
                                    if parts.is_some() {
                                        return Err(de::Error::duplicate_field("parts"));
                                    }
                                    parts = Some(map.next_value()?);
                                }
                                FieldV3::Wires => {
                                    if wires.is_some() {
                                        return Err(de::Error::duplicate_field("wires"));
                                    }
                                    wires = Some(map.next_value()?);
                                }
                                FieldV3::Labels => {
                                    if labels.is_some() {
                                        return Err(de::Error::duplicate_field("labels"));
                                    }
                                    labels = Some(map.next_value()?);
                                }
                            }
                        }
                        Ok(ParsedSheet::V3(SheetV3 {
                            version,
                            revision: revision
                                .ok_or_else(|| de::Error::missing_field("revision"))?,
                            part_defs: part_defs
                                .ok_or_else(|| de::Error::missing_field("part_defs"))?,
                            parts: parts.ok_or_else(|| de::Error::missing_field("parts"))?,
                            wires: wires.ok_or_else(|| de::Error::missing_field("wires"))?,
                            labels: labels.ok_or_else(|| de::Error::missing_field("labels"))?,
                        }))
                    }
                    4 => {
                        let mut revision = None;
                        let mut part_defs = None;
                        let mut parts = None;
                        let mut wires = None;
                        let mut labels = None;
                        let mut ext = None;
                        while let Some(key) = map.next_key::<FieldV4>()? {
                            match key {
                                FieldV4::Version => {
                                    return Err(de::Error::duplicate_field("version"));
                                }
                                FieldV4::Revision => {
                                    if revision.is_some() {
                                        return Err(de::Error::duplicate_field("revision"));
                                    }
                                    revision = Some(map.next_value()?);
                                }
                                FieldV4::PartDefs => {
                                    if part_defs.is_some() {
                                        return Err(de::Error::duplicate_field("part_defs"));
                                    }
                                    part_defs = Some(map.next_value()?);
                                }
                                FieldV4::Parts => {
                                    if parts.is_some() {
                                        return Err(de::Error::duplicate_field("parts"));
                                    }
                                    parts = Some(map.next_value()?);
                                }
                                FieldV4::Wires => {
                                    if wires.is_some() {
                                        return Err(de::Error::duplicate_field("wires"));
                                    }
                                    wires = Some(map.next_value()?);
                                }
                                FieldV4::Labels => {
                                    if labels.is_some() {
                                        return Err(de::Error::duplicate_field("labels"));
                                    }
                                    labels = Some(map.next_value()?);
                                }
                                FieldV4::Ext => {
                                    if ext.is_some() {
                                        return Err(de::Error::duplicate_field("ext"));
                                    }
                                    ext = Some(map.next_value()?);
                                }
                            }
                        }
                        Ok(ParsedSheet::V4(SheetV4 {
                            version,
                            revision: revision
                                .ok_or_else(|| de::Error::missing_field("revision"))?,
                            part_defs: part_defs
                                .ok_or_else(|| de::Error::missing_field("part_defs"))?,
                            parts: parts.ok_or_else(|| de::Error::missing_field("parts"))?,
                            wires: wires.ok_or_else(|| de::Error::missing_field("wires"))?,
                            labels: labels.ok_or_else(|| de::Error::missing_field("labels"))?,
                            ext: ext.ok_or_else(|| de::Error::missing_field("ext"))?,
                        }))
                    }
                    5 => {
                        let mut revision = None;
                        let mut part_defs = None;
                        let mut parts = None;
                        let mut wires = None;
                        let mut labels = None;
                        let mut ext = None;
                        while let Some(key) = map.next_key::<FieldV4>()? {
                            match key {
                                FieldV4::Version => {
                                    return Err(de::Error::duplicate_field("version"));
                                }
                                FieldV4::Revision => {
                                    if revision.is_some() {
                                        return Err(de::Error::duplicate_field("revision"));
                                    }
                                    revision = Some(map.next_value()?);
                                }
                                FieldV4::PartDefs => {
                                    if part_defs.is_some() {
                                        return Err(de::Error::duplicate_field("part_defs"));
                                    }
                                    part_defs = Some(map.next_value()?);
                                }
                                FieldV4::Parts => {
                                    if parts.is_some() {
                                        return Err(de::Error::duplicate_field("parts"));
                                    }
                                    parts = Some(map.next_value()?);
                                }
                                FieldV4::Wires => {
                                    if wires.is_some() {
                                        return Err(de::Error::duplicate_field("wires"));
                                    }
                                    wires = Some(map.next_value()?);
                                }
                                FieldV4::Labels => {
                                    if labels.is_some() {
                                        return Err(de::Error::duplicate_field("labels"));
                                    }
                                    labels = Some(map.next_value()?);
                                }
                                FieldV4::Ext => {
                                    if ext.is_some() {
                                        return Err(de::Error::duplicate_field("ext"));
                                    }
                                    ext = Some(map.next_value()?);
                                }
                            }
                        }
                        Ok(ParsedSheet::V5(SheetV5 {
                            version,
                            revision: revision
                                .ok_or_else(|| de::Error::missing_field("revision"))?,
                            part_defs: part_defs
                                .ok_or_else(|| de::Error::missing_field("part_defs"))?,
                            parts: parts.ok_or_else(|| de::Error::missing_field("parts"))?,
                            wires: wires.ok_or_else(|| de::Error::missing_field("wires"))?,
                            labels: labels.ok_or_else(|| de::Error::missing_field("labels"))?,
                            ext: ext.unwrap_or_default(),
                        }))
                    }
                    other => {
                        while let Some(key) = map.next_key::<MaybeVersionKey>()? {
                            if matches!(key, MaybeVersionKey::Version) {
                                return Err(de::Error::duplicate_field("version"));
                            }
                            let _ = map.next_value::<de::IgnoredAny>()?;
                        }
                        Ok(ParsedSheet::Unsupported(other))
                    }
                }
            }
        }

        const FIELDS: &[&str] = &[
            "version",
            "revision",
            "part_defs",
            "parts",
            "wires",
            "labels",
            "ext",
        ];
        deserializer.deserialize_struct("Sheet", FIELDS, SheetVisitor)
    }
}

fn coords(p: Pt) -> Coords {
    (p.x, p.y)
}

fn point(p: Coords) -> Pt {
    Pt { x: p.0, y: p.1 }
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
fn encode_hash(hash: [u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in hash {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

struct HexHash([u8; 32]);

impl Serialize for HexHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut buf = [0u8; 64];
        for (i, byte) in self.0.iter().copied().enumerate() {
            buf[i * 2] = HEX[(byte >> 4) as usize];
            buf[i * 2 + 1] = HEX[(byte & 0x0f) as usize];
        }
        let s = std::str::from_utf8(&buf).expect("ASCII hex is valid UTF-8");
        serializer.serialize_str(s)
    }
}

fn decode_hash(text: &str) -> io::Result<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return Err(invalid("content hash must be 64 lowercase hex characters"));
    }
    let nibble = |b: u8| -> io::Result<u8> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            _ => Err(invalid("content hash must be lowercase hex")),
        }
    };
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = (nibble(bytes[i * 2])? << 4) | nibble(bytes[i * 2 + 1])?;
    }
    Ok(out)
}

impl From<PinRole> for PinRoleRecord {
    fn from(role: PinRole) -> Self {
        match role {
            PinRole::Passive => Self::Passive,
            PinRole::Input => Self::Input,
            PinRole::Output => Self::Output,
            PinRole::Bidir => Self::Bidir,
            PinRole::Power => Self::Power,
            PinRole::Ground => Self::Ground,
            PinRole::NoConnect => Self::NoConnect,
        }
    }
}

impl From<PinRoleRecord> for PinRole {
    fn from(role: PinRoleRecord) -> Self {
        match role {
            PinRoleRecord::Passive => Self::Passive,
            PinRoleRecord::Input => Self::Input,
            PinRoleRecord::Output => Self::Output,
            PinRoleRecord::Bidir => Self::Bidir,
            PinRoleRecord::Power => Self::Power,
            PinRoleRecord::Ground => Self::Ground,
            PinRoleRecord::NoConnect => Self::NoConnect,
        }
    }
}

impl From<PrimitiveKind> for PrimitiveKindRecord {
    fn from(kind: PrimitiveKind) -> Self {
        match kind {
            PrimitiveKind::Resistor => Self::Resistor,
            PrimitiveKind::Capacitor => Self::Capacitor,
            PrimitiveKind::Inductor => Self::Inductor,
            PrimitiveKind::Potentiometer => Self::Potentiometer,
            PrimitiveKind::VSource => Self::VSource,
            PrimitiveKind::ISource => Self::ISource,
            PrimitiveKind::Vcvs => Self::Vcvs,
            PrimitiveKind::Cccs => Self::Cccs,
            PrimitiveKind::Vccs => Self::Vccs,
            PrimitiveKind::Ccvs => Self::Ccvs,
            PrimitiveKind::Ground => Self::Ground,
            PrimitiveKind::Switch => Self::Switch,
            PrimitiveKind::Rail => Self::Rail,
        }
    }
}

impl From<PrimitiveKindRecord> for PrimitiveKind {
    fn from(kind: PrimitiveKindRecord) -> Self {
        match kind {
            PrimitiveKindRecord::Resistor => Self::Resistor,
            PrimitiveKindRecord::Capacitor => Self::Capacitor,
            PrimitiveKindRecord::Inductor => Self::Inductor,
            PrimitiveKindRecord::Potentiometer => Self::Potentiometer,
            PrimitiveKindRecord::VSource => Self::VSource,
            PrimitiveKindRecord::ISource => Self::ISource,
            PrimitiveKindRecord::Vcvs => Self::Vcvs,
            PrimitiveKindRecord::Cccs => Self::Cccs,
            PrimitiveKindRecord::Vccs => Self::Vccs,
            PrimitiveKindRecord::Ccvs => Self::Ccvs,
            PrimitiveKindRecord::Ground => Self::Ground,
            PrimitiveKindRecord::Switch => Self::Switch,
            PrimitiveKindRecord::Rail => Self::Rail,
        }
    }
}

impl ParamValueRecord {
    #[cfg(test)]
    fn from_value(value: &ParamValue) -> Self {
        match value {
            ParamValue::Real { raw, value } => Self::Real {
                raw: raw.to_string(),
                value: value.get(),
            },
            ParamValue::Int(v) => Self::Int(*v),
            ParamValue::Bool(v) => Self::Bool(*v),
            ParamValue::Enum(v) => Self::Enum(v.to_string()),
            ParamValue::Text(v) => Self::Text(v.to_string()),
        }
    }

    fn into_value(self) -> io::Result<ParamValue> {
        Ok(match self {
            Self::Real { raw, value } => ParamValue::Real {
                raw: raw.into(),
                value: FiniteF64::new(value).map_err(invalid)?,
            },
            Self::Int(v) => ParamValue::Int(v),
            Self::Bool(v) => ParamValue::Bool(v),
            Self::Enum(v) => ParamValue::Enum(v.into()),
            Self::Text(v) => ParamValue::Text(v.into()),
        })
    }
}

impl ParamKindRecord {
    #[cfg(test)]
    fn from_kind(kind: &ParamKind) -> Self {
        match kind {
            ParamKind::Real { unit, min, max } => Self::Real {
                unit: unit.as_ref().map(|u| u.to_string()),
                min: min.map(FiniteF64::get),
                max: max.map(FiniteF64::get),
            },
            ParamKind::Int { min, max } => Self::Int {
                min: *min,
                max: *max,
            },
            ParamKind::Bool => Self::Bool,
            ParamKind::Enum(variants) => {
                Self::Enum(variants.iter().map(|v| v.to_string()).collect())
            }
            ParamKind::Text => Self::Text,
        }
    }

    fn into_kind(self) -> io::Result<ParamKind> {
        Ok(match self {
            Self::Real { unit, min, max } => ParamKind::Real {
                unit: unit.map(Into::into),
                min: min.map(FiniteF64::new).transpose().map_err(invalid)?,
                max: max.map(FiniteF64::new).transpose().map_err(invalid)?,
            },
            Self::Int { min, max } => ParamKind::Int { min, max },
            Self::Bool => ParamKind::Bool,
            Self::Enum(variants) => ParamKind::Enum(variants.into_iter().map(Into::into).collect()),
            Self::Text => ParamKind::Text,
        })
    }
}

impl SupplyDeclRecord {
    #[cfg(test)]
    fn from_supply(supply: &SupplyDecl) -> Self {
        Self {
            pos: supply.pos,
            neg: supply.neg,
            implicit: supply.implicit.map(|(p, n)| (p.get(), n.get())),
        }
    }

    fn into_supply(self) -> io::Result<SupplyDecl> {
        let implicit = match self.implicit {
            Some((p, n)) => Some((
                FiniteF64::new(p).map_err(invalid)?,
                FiniteF64::new(n).map_err(invalid)?,
            )),
            None => None,
        };
        Ok(SupplyDecl {
            pos: self.pos,
            neg: self.neg,
            implicit,
        })
    }
}

impl EmbeddedSimBindingRecord {
    #[cfg(test)]
    fn from_binding(sim: &EmbeddedSimBinding) -> Self {
        match sim {
            EmbeddedSimBinding::None => Self::None,
            EmbeddedSimBinding::Primitive { kind, terminals } => Self::Primitive {
                kind: (*kind).into(),
                terminals: terminals.clone(),
            },
            EmbeddedSimBinding::Model {
                spice_prefix,
                entry,
                terminals,
                spice,
                supply,
            } => Self::Model {
                spice_prefix: *spice_prefix,
                entry: entry.to_string(),
                terminals: terminals.clone(),
                spice: spice.to_string(),
                supply: supply.as_ref().map(SupplyDeclRecord::from_supply),
            },
            EmbeddedSimBinding::Subckt {
                entry,
                terminals,
                spice,
                supply,
            } => Self::Subckt {
                entry: entry.to_string(),
                terminals: terminals.clone(),
                spice: spice.to_string(),
                supply: supply.as_ref().map(SupplyDeclRecord::from_supply),
            },
        }
    }

    fn into_binding(self) -> io::Result<EmbeddedSimBinding> {
        Ok(match self {
            Self::None => EmbeddedSimBinding::None,
            Self::Primitive { kind, terminals } => EmbeddedSimBinding::Primitive {
                kind: kind.into(),
                terminals,
            },
            Self::Model {
                spice_prefix,
                entry,
                terminals,
                spice,
                supply,
            } => EmbeddedSimBinding::Model {
                spice_prefix,
                entry: entry.into(),
                terminals,
                spice: spice.into(),
                supply: supply.map(SupplyDeclRecord::into_supply).transpose()?,
            },
            Self::Subckt {
                entry,
                terminals,
                spice,
                supply,
            } => EmbeddedSimBinding::Subckt {
                entry: entry.into(),
                terminals,
                spice: spice.into(),
                supply: supply.map(SupplyDeclRecord::into_supply).transpose()?,
            },
        })
    }
}

impl PartDefRecord {
    #[cfg(test)]
    fn from_def(def: &EmbeddedPartDef) -> Self {
        Self {
            source_id: def.source_id.to_string(),
            content_hash: def.content_hash.map(encode_hash),
            name: def.name.to_string(),
            category: def.category.to_string(),
            description: def.description.to_string(),
            designator_prefix: def.designator_prefix.to_string(),
            symbol: def.symbol.raw(),
            local_pins: def.local_pins.iter().copied().map(coords).collect(),
            local_bounds: (coords(def.local_bounds.min), coords(def.local_bounds.max)),
            pins: def
                .pins
                .iter()
                .map(|p| EmbeddedPinRecord {
                    number: p.number.to_string(),
                    name: p.name.to_string(),
                    role: p.role.into(),
                })
                .collect(),
            params: def
                .params
                .iter()
                .map(|spec| EmbeddedParamSpecRecord {
                    name: spec.name.to_string(),
                    label: spec.label.to_string(),
                    kind: ParamKindRecord::from_kind(&spec.kind),
                    default: ParamValueRecord::from_value(&spec.default),
                    optional: spec.optional,
                })
                .collect(),
            primary_param: def.primary_param.as_ref().map(|p| p.to_string()),
            sim: EmbeddedSimBindingRecord::from_binding(&def.sim),
        }
    }

    fn into_def(self) -> io::Result<EmbeddedPartDef> {
        let content_hash = self.content_hash.as_deref().map(decode_hash).transpose()?;
        let local_bounds =
            Rect::new(point(self.local_bounds.0), point(self.local_bounds.1)).map_err(invalid)?;
        let pins = self
            .pins
            .into_iter()
            .map(|p| EmbeddedPin {
                number: p.number.into(),
                name: p.name.into(),
                role: p.role.into(),
            })
            .collect();
        let params = self
            .params
            .into_iter()
            .map(|spec| {
                Ok(EmbeddedParamSpec {
                    name: spec.name.into(),
                    label: spec.label.into(),
                    kind: spec.kind.into_kind()?,
                    default: spec.default.into_value()?,
                    optional: spec.optional,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(EmbeddedPartDef {
            source_id: self.source_id.into(),
            content_hash,
            name: self.name.into(),
            category: self.category.into(),
            description: self.description.into(),
            designator_prefix: self.designator_prefix.into(),
            symbol: SymbolId(self.symbol),
            local_pins: self.local_pins.into_iter().map(point).collect(),
            local_bounds,
            pins,
            params,
            primary_param: self.primary_param.map(Into::into),
            sim: self.sim.into_binding()?,
        })
    }
}

/// Zero-copy borrowed serialization views matching [`SheetV3`] and [`SheetV4`] byte-for-byte
/// (`PB4`, `UB10`, `EK7`).
#[derive(Serialize)]
#[serde(rename = "Sheet")]
struct SheetV3Ref<'a> {
    version: u32,
    revision: u64,
    part_defs: PartDefsSeq<'a>,
    parts: PartsSeq<'a>,
    wires: WiresSeq<'a>,
    labels: LabelsSeq<'a>,
}

#[derive(Serialize)]
#[serde(rename = "Sheet")]
struct SheetV4Ref<'a> {
    version: u32,
    revision: u64,
    part_defs: PartDefsSeq<'a>,
    parts: PartsSeq<'a>,
    wires: WiresSeq<'a>,
    labels: LabelsSeq<'a>,
    ext: ExtMapRef<'a>,
}

#[derive(Serialize)]
#[serde(rename = "Sheet")]
struct SheetV5Ref<'a> {
    version: u32,
    revision: u64,
    part_defs: PartDefsSeq<'a>,
    parts: PartsSeq<'a>,
    wires: WiresSeq<'a>,
    labels: LabelsV5Seq<'a>,
    #[serde(skip_serializing_if = "ExtMapRef::is_empty")]
    ext: ExtMapRef<'a>,
}

struct ExtMapRef<'a>(&'a DocExt);

impl ExtMapRef<'_> {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Serialize for ExtMapRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.namespaces.len()))?;
        for (ns, block) in &self.0.namespaces {
            map.serialize_entry(
                ns.as_str(),
                &NamespaceExtRecordRef {
                    doc: block
                        .doc
                        .as_ref()
                        .map(|stored| ExtEntryRecordRef::from_entry(&stored.entry)),
                    items: ItemExtMapRef(&block.items),
                },
            )?;
        }
        map.end()
    }
}

#[derive(Serialize)]
struct NamespaceExtRecordRef<'a> {
    doc: Option<ExtEntryRecordRef<'a>>,
    items: ItemExtMapRef<'a>,
}

struct ItemExtMapRef<'a>(&'a BTreeMap<ItemId, crate::ext::StoredExtEntry>);

impl Serialize for ItemExtMapRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (&item, stored) in self.0 {
            map.serialize_entry(
                &ItemIdRecord::from(item),
                &ExtEntryRecordRef::from_entry(&stored.entry),
            )?;
        }
        map.end()
    }
}

#[derive(Serialize)]
struct ExtEntryRecordRef<'a> {
    schema_version: u32,
    payload: ExtPayloadRecordRef<'a>,
}

impl<'a> ExtEntryRecordRef<'a> {
    fn from_entry(entry: &'a ExtEntry) -> Self {
        let payload = match &entry.payload {
            ExtPayload::Text(text) => ExtPayloadRecordRef::Text(text.as_ref()),
            ExtPayload::Bytes(bytes) => ExtPayloadRecordRef::Bytes(Base64Bytes(bytes.as_ref())),
        };
        Self {
            schema_version: entry.schema_version,
            payload,
        }
    }
}

#[derive(Serialize)]
enum ExtPayloadRecordRef<'a> {
    Text(&'a str),
    Bytes(Base64Bytes<'a>),
}

struct Base64Bytes<'a>(&'a [u8]);

impl Serialize for Base64Bytes<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&encode_base64(self.0))
    }
}

struct PartDefsSeq<'a>(&'a DefArena);

impl Serialize for PartDefsSeq<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = self.0.slots_for_save().count();
        let mut seq = serializer.serialize_seq(Some(len))?;
        for slot in self.0.slots_for_save() {
            seq.serialize_element(&slot.map(PartDefRecordRef::from_def))?;
        }
        seq.end()
    }
}

struct PartsSeq<'a>(&'a Arena<StoredPart>);

impl Serialize for PartsSeq<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.slots.len()))?;
        for slot in self.0.slots.iter() {
            let entry = slot.as_ref().map(|s| PartRecordV3Ref {
                symbol: s.part.symbol.raw(),
                at: coords(s.part.at),
                orient: s.part.orient.to_raw(),
                designator: &s.part.designator,
                value: &s.part.value,
                def: s.def.0,
                params: ParamsMapRef(&s.params),
                designator_offset: s.designator_offset.map(coords),
                value_offset: s.value_offset.map(coords),
            });
            seq.serialize_element(&entry)?;
        }
        seq.end()
    }
}

struct WiresSeq<'a>(&'a Arena<Wire>);

impl Serialize for WiresSeq<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.slots.len()))?;
        for slot in self.0.slots.iter() {
            let entry = slot.map(|w| (coords(w.a), coords(w.b)));
            seq.serialize_element(&entry)?;
        }
        seq.end()
    }
}

struct LabelsSeq<'a>(&'a Arena<StoredLabel>);

impl Serialize for LabelsSeq<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.slots.len()))?;
        for slot in self.0.slots.iter() {
            let entry = slot
                .as_ref()
                .map(|s| (coords(s.label.at), s.label.text.as_ref()));
            seq.serialize_element(&entry)?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct LabelRecordV5Ref<'a> {
    at: Coords,
    text: &'a str,
    #[serde(skip_serializing_if = "is_local_kind_record")]
    kind: LabelKindRecord,
}

struct LabelsV5Seq<'a>(&'a Arena<StoredLabel>);

impl Serialize for LabelsV5Seq<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.slots.len()))?;
        for slot in self.0.slots.iter() {
            let entry = slot.as_ref().map(|s| {
                let kind = match s.kind {
                    LabelKind::Local => LabelKindRecord::Local,
                    LabelKind::Global {
                        shape,
                        orient,
                        scale,
                    } => LabelKindRecord::Global {
                        shape: shape.into(),
                        orient: orient.to_raw(),
                        scale: scale.percent(),
                    },
                };
                LabelRecordV5Ref {
                    at: coords(s.label.at),
                    text: s.label.text.as_ref(),
                    kind,
                }
            });
            seq.serialize_element(&entry)?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct PartRecordV3Ref<'a> {
    symbol: u16,
    at: Coords,
    orient: u8,
    designator: &'a str,
    value: &'a str,
    def: u32,
    params: ParamsMapRef<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    designator_offset: Option<Coords>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value_offset: Option<Coords>,
}

struct ParamsMapRef<'a>(&'a Params);

impl Serialize for ParamsMapRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (k, v) in self.0 {
            map.serialize_entry(k.as_ref(), &ParamValueRecordRef::from_value(v))?;
        }
        map.end()
    }
}

#[derive(Serialize)]
enum ParamValueRecordRef<'a> {
    Real { raw: &'a str, value: f64 },
    Int(i64),
    Bool(bool),
    Enum(&'a str),
    Text(&'a str),
}

impl<'a> ParamValueRecordRef<'a> {
    fn from_value(value: &'a ParamValue) -> Self {
        match value {
            ParamValue::Real { raw, value } => Self::Real {
                raw,
                value: value.get(),
            },
            ParamValue::Int(v) => Self::Int(*v),
            ParamValue::Bool(v) => Self::Bool(*v),
            ParamValue::Enum(v) => Self::Enum(v),
            ParamValue::Text(v) => Self::Text(v),
        }
    }
}

struct LocalPinsSeq<'a>(&'a [Pt]);

impl Serialize for LocalPinsSeq<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for &p in self.0 {
            seq.serialize_element(&coords(p))?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct EmbeddedPinRecordRef<'a> {
    number: &'a str,
    name: &'a str,
    role: PinRoleRecord,
}

struct PinsSeq<'a>(&'a [EmbeddedPin]);

impl Serialize for PinsSeq<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for p in self.0 {
            seq.serialize_element(&EmbeddedPinRecordRef {
                number: &p.number,
                name: &p.name,
                role: p.role.into(),
            })?;
        }
        seq.end()
    }
}

struct ArcStrSeq<'a>(&'a [Arc<str>]);

impl Serialize for ArcStrSeq<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for s in self.0 {
            seq.serialize_element(s.as_ref())?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
enum ParamKindRecordRef<'a> {
    Real {
        unit: Option<&'a str>,
        min: Option<f64>,
        max: Option<f64>,
    },
    Int {
        min: Option<i64>,
        max: Option<i64>,
    },
    Bool,
    Enum(ArcStrSeq<'a>),
    Text,
}

impl<'a> ParamKindRecordRef<'a> {
    fn from_kind(kind: &'a ParamKind) -> Self {
        match kind {
            ParamKind::Real { unit, min, max } => Self::Real {
                unit: unit.as_deref(),
                min: min.map(FiniteF64::get),
                max: max.map(FiniteF64::get),
            },
            ParamKind::Int { min, max } => Self::Int {
                min: *min,
                max: *max,
            },
            ParamKind::Bool => Self::Bool,
            ParamKind::Enum(variants) => Self::Enum(ArcStrSeq(variants)),
            ParamKind::Text => Self::Text,
        }
    }
}

#[derive(Serialize)]
struct EmbeddedParamSpecRecordRef<'a> {
    name: &'a str,
    label: &'a str,
    kind: ParamKindRecordRef<'a>,
    default: ParamValueRecordRef<'a>,
    optional: bool,
}

struct ParamSpecsSeq<'a>(&'a [EmbeddedParamSpec]);

impl Serialize for ParamSpecsSeq<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for spec in self.0 {
            seq.serialize_element(&EmbeddedParamSpecRecordRef {
                name: &spec.name,
                label: &spec.label,
                kind: ParamKindRecordRef::from_kind(&spec.kind),
                default: ParamValueRecordRef::from_value(&spec.default),
                optional: spec.optional,
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct SupplyDeclRecordRef {
    pos: u16,
    neg: u16,
    implicit: Option<(f64, f64)>,
}

impl SupplyDeclRecordRef {
    fn from_supply(supply: &SupplyDecl) -> Self {
        Self {
            pos: supply.pos,
            neg: supply.neg,
            implicit: supply.implicit.map(|(p, n)| (p.get(), n.get())),
        }
    }
}

#[derive(Serialize)]
enum EmbeddedSimBindingRecordRef<'a> {
    None,
    Primitive {
        kind: PrimitiveKindRecord,
        terminals: &'a [u16],
    },
    Model {
        spice_prefix: char,
        entry: &'a str,
        terminals: &'a [u16],
        spice: &'a str,
        supply: Option<SupplyDeclRecordRef>,
    },
    Subckt {
        entry: &'a str,
        terminals: &'a [u16],
        spice: &'a str,
        supply: Option<SupplyDeclRecordRef>,
    },
}

impl<'a> EmbeddedSimBindingRecordRef<'a> {
    fn from_binding(sim: &'a EmbeddedSimBinding) -> Self {
        match sim {
            EmbeddedSimBinding::None => Self::None,
            EmbeddedSimBinding::Primitive { kind, terminals } => Self::Primitive {
                kind: (*kind).into(),
                terminals,
            },
            EmbeddedSimBinding::Model {
                spice_prefix,
                entry,
                terminals,
                spice,
                supply,
            } => Self::Model {
                spice_prefix: *spice_prefix,
                entry,
                terminals,
                spice,
                supply: supply.as_ref().map(SupplyDeclRecordRef::from_supply),
            },
            EmbeddedSimBinding::Subckt {
                entry,
                terminals,
                spice,
                supply,
            } => Self::Subckt {
                entry,
                terminals,
                spice,
                supply: supply.as_ref().map(SupplyDeclRecordRef::from_supply),
            },
        }
    }
}

#[derive(Serialize)]
struct PartDefRecordRef<'a> {
    source_id: &'a str,
    content_hash: Option<HexHash>,
    name: &'a str,
    category: &'a str,
    description: &'a str,
    designator_prefix: &'a str,
    symbol: u16,
    local_pins: LocalPinsSeq<'a>,
    local_bounds: (Coords, Coords),
    pins: PinsSeq<'a>,
    params: ParamSpecsSeq<'a>,
    primary_param: Option<&'a str>,
    sim: EmbeddedSimBindingRecordRef<'a>,
}

impl<'a> PartDefRecordRef<'a> {
    fn from_def(def: &'a EmbeddedPartDef) -> Self {
        Self {
            source_id: &def.source_id,
            content_hash: def.content_hash.map(HexHash),
            name: &def.name,
            category: &def.category,
            description: &def.description,
            designator_prefix: &def.designator_prefix,
            symbol: def.symbol.raw(),
            local_pins: LocalPinsSeq(&def.local_pins),
            local_bounds: (coords(def.local_bounds.min), coords(def.local_bounds.max)),
            pins: PinsSeq(&def.pins),
            params: ParamSpecsSeq(&def.params),
            primary_param: def.primary_param.as_deref(),
            sim: EmbeddedSimBindingRecordRef::from_binding(&def.sim),
        }
    }
}

impl Doc {
    /// Builds a sheet atomically through the same validation as command insertion.
    /// Pins and bounds are symbol-local; callers obtain them from their symbol library.
    pub fn from_items(
        parts: impl IntoIterator<Item = (Part, Vec<Pt>, Rect)>,
        wires: impl IntoIterator<Item = Wire>,
        labels: impl IntoIterator<Item = Label>,
    ) -> Result<Self, StoreError> {
        let mut doc = Self::new();
        for (part, pins, bounds) in parts {
            // Enforce the PK7 pin cap and K1 local-bounds limits up front so every constructed
            // document passes v3 validation on save/load (`PINV4`).
            if pins.len() > crate::part_def::MAX_PINS
                || !bounds.min.is_in_bounds()
                || !bounds.max.is_in_bounds()
            {
                return Err(StoreError::OutOfBounds);
            }
            doc.insert_part(part, &pins, bounds)?;
        }
        for wire in wires {
            doc.insert_wire(wire)?;
        }
        for label in labels {
            doc.insert_label(label)?;
        }
        Ok(doc)
    }

    #[cfg(test)]
    fn sheet_v3(&self) -> SheetV3 {
        SheetV3 {
            version: 3,
            revision: self.revision,
            part_defs: self
                .part_defs
                .slots_for_save()
                .map(|slot| slot.map(PartDefRecord::from_def))
                .collect(),
            parts: self
                .parts
                .slots
                .iter()
                .map(|slot| {
                    slot.as_ref().map(|s| PartRecordV3 {
                        symbol: s.part.symbol.raw(),
                        at: coords(s.part.at),
                        orient: s.part.orient.to_raw(),
                        designator: s.part.designator.to_string(),
                        value: s.part.value.to_string(),
                        def: s.def.0,
                        params: s
                            .params
                            .iter()
                            .map(|(k, v)| (k.to_string(), ParamValueRecord::from_value(v)))
                            .collect(),
                        designator_offset: s.designator_offset.map(coords),
                        value_offset: s.value_offset.map(coords),
                    })
                })
                .collect(),
            wires: self
                .wires
                .slots
                .iter()
                .map(|slot| slot.map(|w| (coords(w.a), coords(w.b))))
                .collect(),
            labels: self
                .labels
                .slots
                .iter()
                .map(|slot| {
                    slot.as_ref()
                        .map(|s| (coords(s.label.at), s.label.text.to_string()))
                })
                .collect(),
        }
    }

    fn sheet_v3_ref(&self) -> SheetV3Ref<'_> {
        SheetV3Ref {
            version: 3,
            revision: self.revision,
            part_defs: PartDefsSeq(&self.part_defs),
            parts: PartsSeq(&self.parts),
            wires: WiresSeq(&self.wires),
            labels: LabelsSeq(&self.labels),
        }
    }

    fn sheet_v4_ref(&self) -> SheetV4Ref<'_> {
        SheetV4Ref {
            version: 4,
            revision: self.revision,
            part_defs: PartDefsSeq(&self.part_defs),
            parts: PartsSeq(&self.parts),
            wires: WiresSeq(&self.wires),
            labels: LabelsSeq(&self.labels),
            ext: ExtMapRef(&self.ext),
        }
    }

    fn sheet_v5_ref(&self) -> SheetV5Ref<'_> {
        SheetV5Ref {
            version: 5,
            revision: self.revision,
            part_defs: PartDefsSeq(&self.part_defs),
            parts: PartsSeq(&self.parts),
            wires: WiresSeq(&self.wires),
            labels: LabelsV5Seq(&self.labels),
            ext: ExtMapRef(&self.ext),
        }
    }

    /// Serializes version 3 RON (when `ext` is empty and all labels are local, `EQ3`),
    /// version 4 RON (when `ext` is non-empty and all labels are local, `EK7`), or
    /// version 5 RON (when any live label is a global label) directly into a pre-sized byte buffer
    /// without allocating an intermediate owned sheet snapshot (`PB4`, `UB10`).
    pub fn save_to_bytes(&self) -> io::Result<Vec<u8>> {
        let est = 4096usize
            .saturating_add(self.parts.slots.len().saturating_mul(260))
            .saturating_add(self.wires.slots.len().saturating_mul(64))
            .saturating_add(self.labels.slots.len().saturating_mul(96))
            .saturating_add(self.ext.estimated_pretty_ron_bytes());
        let mut text = String::with_capacity(est);
        let mut ser = ron::ser::Serializer::new(&mut text, Some(ron::ser::PrettyConfig::default()))
            .map_err(invalid)?;
        if self.has_global_labels() {
            self.sheet_v5_ref().serialize(&mut ser).map_err(invalid)?;
        } else if self.ext.is_empty() {
            self.sheet_v3_ref().serialize(&mut ser).map_err(invalid)?;
        } else {
            self.sheet_v4_ref().serialize(&mut ser).map_err(invalid)?;
        }
        Ok(text.into_bytes())
    }

    /// Writes RON (`PK9`, `PD8`, `EK7`, `EQ3`), including the deduplicated `part_defs` table
    /// (with `None` at retained or empty slots and trailing `None`s preserved so arena length and
    /// ids survive without renumbering), per-part `def` + `params`, reserved item slots,
    /// revision, and (when non-empty, `version: 4`) sorted `ext` metadata.
    pub fn save(&self, mut w: impl Write) -> io::Result<()> {
        let bytes = self.save_to_bytes()?;
        w.write_all(&bytes)
    }

    /// Loads a self-contained RON test sheet (`PK9`, `PD8`, `EK7`), validating definitions,
    /// instances, geometry and extension metadata and rebuilding incidence, spatial index and
    /// connectivity.
    ///
    /// - `version: 4`: same schema as `version: 3`, plus namespaced `ext` validated under `EK2`,
    ///   `EK6` and `EQ2` (refusing orphaned item references, duplicate keys and invalid base64).
    /// - `version: 3`: validates every definition through [`crate::part_def::validate`] (`PD10`)
    ///   and every part through [`crate::part_def::validate_instance`] (`PD8`, `PINV12`), taking
    ///   part pin and art geometry from the referenced definition.
    /// - `version: 2`: strict migration (`PD8`, `XD1`): each unique
    ///   `(symbol, local_pins, local_bounds)` tuple becomes one unmodelled definition in part-slot
    ///   order, with empty `params` on every loaded part.
    /// - Any other version (`v1`, `v5+`) is refused with `InvalidData` (`UnsupportedVersionError`).
    pub fn load(mut r: impl Read) -> io::Result<Self> {
        let mut bytes = Vec::new();
        r.read_to_end(&mut bytes)?;
        let parsed: ParsedSheet = ron::de::from_bytes(&bytes).map_err(invalid)?;
        match parsed {
            ParsedSheet::V2(sheet) => Self::load_v2(sheet),
            ParsedSheet::V3(sheet) => Self::load_v3(sheet),
            ParsedSheet::V4(sheet) => Self::load_v4(sheet),
            ParsedSheet::V5(sheet) => Self::load_v5(sheet),
            ParsedSheet::Fallback(2) => {
                let sheet: SheetV2 = ron::de::from_bytes(&bytes).map_err(invalid)?;
                Self::load_v2(sheet)
            }
            ParsedSheet::Fallback(3) => {
                let sheet: SheetV3 = ron::de::from_bytes(&bytes).map_err(invalid)?;
                Self::load_v3(sheet)
            }
            ParsedSheet::Fallback(4) => {
                let sheet: SheetV4 = ron::de::from_bytes(&bytes).map_err(invalid)?;
                Self::load_v4(sheet)
            }
            ParsedSheet::Fallback(5) => {
                let sheet: SheetV5 = ron::de::from_bytes(&bytes).map_err(invalid)?;
                Self::load_v5(sheet)
            }
            ParsedSheet::Unsupported(version) | ParsedSheet::Fallback(version) => {
                Err(invalid(UnsupportedVersionError { version }))
            }
        }
    }

    fn load_v2(sheet: SheetV2) -> io::Result<Self> {
        debug_assert_eq!(sheet.version, 2);
        for len in [sheet.parts.len(), sheet.wires.len(), sheet.labels.len()] {
            if len > u32::MAX as usize {
                return Err(invalid("arena id space exhausted"));
            }
        }
        let mut doc = Self::new();
        for (idx, slot) in sheet.parts.into_iter().enumerate() {
            if let Some(p) = slot {
                let orient = Orient::from_raw(p.orient)
                    .ok_or_else(|| invalid(format!("part {idx}: invalid orientation")))?;
                let local_pins: Vec<Pt> = p.local_pins.into_iter().map(point).collect();
                let local_bounds =
                    Rect::new(point(p.local_bounds.0), point(p.local_bounds.1)).map_err(invalid)?;
                let pid = doc
                    .insert_part(
                        Part {
                            symbol: SymbolId(p.symbol),
                            at: point(p.at),
                            orient,
                            designator: p.designator.into(),
                            value: p.value.into(),
                        },
                        &local_pins,
                        local_bounds,
                    )
                    .map_err(|err| invalid(format!("part {idx}: {err}")))?;
                let def_id = doc.part_def_id(pid).expect("inserted part has definition");
                let def = doc.part_def(def_id).expect("definition exists");
                crate::part_def::validate(def)
                    .map_err(|err| invalid(format!("part {idx}: {err}")))?;
            } else {
                doc.parts.slots.push(None);
            }
        }
        Self::load_wires_and_labels(&mut doc, sheet.wires, sheet.labels)?;
        doc.revision = sheet.revision;
        Ok(doc)
    }

    fn load_v3(sheet: SheetV3) -> io::Result<Self> {
        debug_assert_eq!(sheet.version, 3);
        Self::load_v3_body(
            sheet.revision,
            sheet.part_defs,
            sheet.parts,
            sheet.wires,
            sheet.labels,
        )
    }

    fn load_v4(sheet: SheetV4) -> io::Result<Self> {
        debug_assert_eq!(sheet.version, 4);
        let mut doc = Self::load_v3_body(
            sheet.revision,
            sheet.part_defs,
            sheet.parts,
            sheet.wires,
            sheet.labels,
        )?;
        Self::load_ext(&mut doc, sheet.ext)?;
        Ok(doc)
    }

    fn load_v5(sheet: SheetV5) -> io::Result<Self> {
        debug_assert_eq!(sheet.version, 5);
        let mut stored_labels: Vec<Option<StoredLabel>> = Vec::with_capacity(sheet.labels.len());
        for slot in sheet.labels {
            let Some(rec) = slot else {
                stored_labels.push(None);
                continue;
            };
            let kind = match rec.kind {
                LabelKindRecord::Local => LabelKind::Local,
                LabelKindRecord::Global {
                    shape,
                    orient,
                    scale,
                } => {
                    let orient = Orient::from_raw(orient)
                        .ok_or_else(|| invalid(format!("invalid global label orient: {orient}")))?;
                    let scale = GlobalLabelScale::from_percent(scale)
                        .ok_or_else(|| invalid(format!("invalid global label scale: {scale}")))?;
                    LabelKind::Global {
                        shape: shape.into(),
                        orient,
                        scale,
                    }
                }
            };
            stored_labels.push(Some(StoredLabel {
                label: Label {
                    at: point(rec.at),
                    text: rec.text.into(),
                },
                kind,
            }));
        }
        let mut doc = Self::load_v3_body(
            sheet.revision,
            sheet.part_defs,
            sheet.parts,
            sheet.wires,
            Vec::new(),
        )?;
        if stored_labels.len() > u32::MAX as usize {
            return Err(invalid("arena id space exhausted"));
        }
        for slot in stored_labels {
            if let Some(stored) = slot {
                doc.insert_stored_label_raw(stored).map_err(invalid)?;
            } else {
                doc.labels.slots.push(None);
            }
        }
        doc.revision = sheet.revision;
        Self::load_ext(&mut doc, sheet.ext)?;
        Ok(doc)
    }

    fn load_ext(doc: &mut Self, ext: UniqueExtMap) -> io::Result<()> {
        for (ns, block) in ext.0 {
            let doc_entry = block
                .doc
                .map(ExtEntryRecord::into_entry)
                .transpose()
                .map_err(|err| invalid(format!("ext {ns}: {err}")))?;
            let mut items = Vec::with_capacity(block.items.0.len());
            for (item_rec, entry_rec) in block.items.0 {
                let item = ItemId::from(item_rec);
                if !doc.item_exists(item) {
                    return Err(invalid(format!(
                        "ext {ns}: item {item:?} does not exist in document"
                    )));
                }
                let entry = entry_rec
                    .into_entry()
                    .map_err(|err| invalid(format!("ext {ns} item {item:?}: {err}")))?;
                items.push((item, entry));
            }
            doc.ext
                .insert_loaded_namespace(ns, doc_entry, items)
                .map_err(|msg| invalid(format!("ext: {msg}")))?;
        }
        Ok(())
    }

    fn load_v3_body(
        revision: u64,
        part_defs: Vec<Option<PartDefRecord>>,
        parts: Vec<Option<PartRecordV3>>,
        wires: Vec<Option<(Coords, Coords)>>,
        labels: Vec<Option<(Coords, String)>>,
    ) -> io::Result<Self> {
        for len in [part_defs.len(), parts.len(), wires.len(), labels.len()] {
            if len > u32::MAX as usize {
                return Err(invalid("arena id space exhausted"));
            }
        }
        let mut doc = Self::new();
        for (idx, slot) in part_defs.into_iter().enumerate() {
            match slot {
                Some(rec) => {
                    let def = rec
                        .into_def()
                        .map_err(|err| invalid(format!("part definition {idx}: {err}")))?;
                    crate::part_def::validate(&def)
                        .map_err(|err| invalid(format!("part definition {idx}: {err}")))?;
                    doc.part_defs.push_slot(Some(Arc::new(def)));
                }
                None => doc.part_defs.push_slot(None),
            }
        }
        for (idx, slot) in parts.into_iter().enumerate() {
            if let Some(p) = slot {
                let def_id = PartDefId(p.def);
                let def = doc.part_defs.get_arc(def_id).ok_or_else(|| {
                    invalid(format!("part {idx}: missing part definition {}", p.def))
                })?;
                let orient = Orient::from_raw(p.orient)
                    .ok_or_else(|| invalid(format!("part {idx}: invalid orientation")))?;
                let mut params = Params::new();
                for (name, val_rec) in p.params {
                    let val = val_rec
                        .into_value()
                        .map_err(|err| invalid(format!("part {idx}: parameter {name:?}: {err}")))?;
                    params.insert(name.into(), val);
                }
                let part = Part {
                    symbol: SymbolId(p.symbol),
                    at: point(p.at),
                    orient,
                    designator: p.designator.into(),
                    value: p.value.into(),
                };
                crate::part_def::validate_instance(
                    &def,
                    part.symbol,
                    &def.local_pins,
                    def.local_bounds,
                    &part.value,
                    &params,
                )
                .map_err(|err| invalid(format!("part {idx}: {err}")))?;
                check_point(part.at).map_err(|err| invalid(format!("part {idx}: {err}")))?;
                let pins = def
                    .local_pins
                    .iter()
                    .map(|&pin| {
                        check_point(pin)?;
                        part.at
                            .checked_add(part.orient.apply(pin))
                            .map_err(|_| StoreError::OutOfBounds)
                    })
                    .collect::<Result<smallvec::SmallVec<[Pt; 4]>, _>>()
                    .map_err(|err| invalid(format!("part {idx}: {err}")))?;
                let local_bounds = def.local_bounds;
                let area = Self::part_envelope_raw(part.at, part.orient, local_bounds, &pins)
                    .map_err(|err| invalid(format!("part {idx}: {err}")))?;
                // K15: offsets are bounded per axis, like `Command::SetPartLabelOffset`.
                let label_offset = |name: &str, c: Option<Coords>| {
                    c.map(point)
                        .map(|off| {
                            if crate::command::part_label_offset_in_range(off) {
                                Ok(off)
                            } else {
                                Err(invalid(format!(
                                    "part {idx}: {name}: exceeds {} nm",
                                    crate::MAX_PART_LABEL_OFFSET_NM
                                )))
                            }
                        })
                        .transpose()
                };
                let designator_offset = label_offset("designator_offset", p.designator_offset)?;
                let value_offset = label_offset("value_offset", p.value_offset)?;
                doc.part_defs.acquire(def_id);
                let id = PartId(doc.parts.insert(StoredPart {
                    part,
                    pins,
                    local_bounds,
                    def: def_id,
                    params,
                    designator_offset,
                    value_offset,
                }));
                debug_assert_eq!(id.0 as usize, idx);
                doc.index.insert(ItemId::Part(id), area).unwrap();
                let pins_slice = &doc.parts.get(id.0).unwrap().pins;
                doc.connectivity.add_part(id, pins_slice);
                for (pin, &at) in pins_slice.iter().enumerate() {
                    doc.points.insert(at, End::Pin { part: id, pin });
                }
            } else {
                doc.parts.slots.push(None);
            }
        }
        doc.part_defs.prune_unreferenced();
        // PD3: every unique referenced definition appears at most once in the definition table.
        // Traverse in ascending PartDefId order with an O(n) structural lookup so duplicate
        // diagnostics remain deterministic without quadratic pairwise scanning.
        let mut seen_defs: std::collections::HashMap<&EmbeddedPartDef, PartDefId> =
            std::collections::HashMap::new();
        for (def_id, def) in doc.part_defs.referenced() {
            if let Some(&first_id) = seen_defs.get(def) {
                return Err(invalid(format!(
                    "part definition {} duplicates part definition {}",
                    def_id.0, first_id.0
                )));
            }
            seen_defs.insert(def, def_id);
        }
        Self::load_wires_and_labels(&mut doc, wires, labels)?;
        doc.revision = revision;
        Ok(doc)
    }

    fn load_wires_and_labels(
        doc: &mut Self,
        wires: Vec<Option<(Coords, Coords)>>,
        labels: Vec<Option<(Coords, String)>>,
    ) -> io::Result<()> {
        for slot in wires {
            if let Some((a, b)) = slot {
                doc.insert_wire(Wire {
                    a: point(a),
                    b: point(b),
                })
                .map_err(invalid)?;
            } else {
                doc.wires.slots.push(None);
            }
        }
        for slot in labels {
            if let Some((at, text)) = slot {
                doc.insert_label(Label {
                    at: point(at),
                    text: text.into(),
                })
                .map_err(invalid)?;
            } else {
                doc.labels.slots.push(None);
            }
        }
        Ok(())
    }
}

impl Doc {
    /// Compares live content and exact live IDs, including interior holes and pin/art geometry.
    ///
    /// Unlike `PartialEq`, this ignores revision and trailing reserved slots. Undo restores
    /// this content while advancing revision and retaining issued IDs for redo (INV4/D2/D8).
    /// Equal content does not imply equal serialization or equal future ID allocation.
    ///
    /// Live equality (`PD8`, `PINV7`): each live part's `def` id and `params` are compared with
    /// its slot, and so is the record that id resolves to. The arena length is not compared.
    pub fn content_eq(&self, other: &Self) -> bool {
        self.parts.slots.eq_trimmed(&other.parts.slots)
            && self.wires.slots.eq_trimmed(&other.wires.slots)
            && self.labels.slots.eq_trimmed(&other.labels.slots)
            && self
                .parts
                .slots
                .iter()
                .flatten()
                .all(|stored| self.part_defs.get(stored.def) == other.part_defs.get(stored.def))
            && self.ext == other.ext
    }
}

// Persistent-state equality retains the pre-command contract: revision and all reserved
// slots matter. History and derived caches are not serialized and are not compared.
// PD8: every slot's `def` and `params`, the definition arena length and the records of
// referenced definitions are persistent too; retained records are history state and are
// neither saved nor compared.
// E2.1 / ED5: namespaced `DocExt` blocks are persistent content and participate in both `==` and `content_eq`.
impl PartialEq for Doc {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.parts.slots == other.parts.slots
            && self.wires.slots == other.wires.slots
            && self.labels.slots == other.labels.slots
            && self.part_defs.referenced_eq(&other.part_defs)
            && self.ext == other.ext
    }
}
impl Eq for Doc {}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::{Command, GRID_NM, PIN_LATTICE_NM, PlaceDef, parse_value};

    #[derive(Serialize)]
    struct SheetV2Ser {
        version: u32,
        revision: u64,
        parts: Vec<Option<PartRecordV2>>,
        wires: Vec<Option<(Coords, Coords)>>,
        labels: Vec<Option<(Coords, String)>>,
    }

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::new(Pt { x: x0, y: y0 }, Pt { x: x1, y: y1 }).unwrap()
    }

    fn real(raw: &str, unit: Option<&str>) -> ParamValue {
        ParamValue::Real {
            raw: raw.into(),
            value: parse_value(raw, unit).unwrap(),
        }
    }

    fn f(v: f64) -> FiniteF64 {
        FiniteF64::new(v).unwrap()
    }

    fn resistor_def() -> EmbeddedPartDef {
        EmbeddedPartDef {
            source_id: "omnia:resistor".into(),
            content_hash: Some([0xab; 32]),
            name: "Resistor".into(),
            category: "Passives".into(),
            description: "Ideal linear two-terminal resistor".into(),
            designator_prefix: "R".into(),
            symbol: SymbolId(5),
            local_pins: vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            local_bounds: rect(-10, -5, 10, 5),
            pins: vec![
                EmbeddedPin {
                    number: "1".into(),
                    name: "a".into(),
                    role: PinRole::Passive,
                },
                EmbeddedPin {
                    number: "2".into(),
                    name: "b".into(),
                    role: PinRole::Passive,
                },
            ],
            params: vec![
                EmbeddedParamSpec {
                    name: "resistance".into(),
                    label: "Resistance".into(),
                    kind: ParamKind::Real {
                        unit: Some("ohm".into()),
                        min: Some(f(1e-6)),
                        max: Some(f(1e12)),
                    },
                    default: real("10k", Some("ohm")),
                    optional: false,
                },
                EmbeddedParamSpec {
                    name: "tc1".into(),
                    label: "Linear tempco".into(),
                    kind: ParamKind::Real {
                        unit: None,
                        min: Some(f(-1.0)),
                        max: Some(f(1.0)),
                    },
                    default: real("0", None),
                    optional: true,
                },
            ],
            primary_param: Some("resistance".into()),
            sim: EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::Resistor,
                terminals: vec![0, 1],
            },
        }
    }

    fn opamp_def() -> EmbeddedPartDef {
        let spice = "* Behavioural op-amp\n.subckt OPAMP_GENERIC inp inn vcc vee out\nRin inp inn 1e6\n+ ; continuation comment\nE1 out 0 inp inn 1e5\n.ends OPAMP_GENERIC\n";
        EmbeddedPartDef {
            source_id: "custom:opamp-generic".into(),
            content_hash: Some([
                0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
                0x32, 0x10, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc,
                0xdd, 0xee, 0xff, 0x00,
            ]),
            name: "Op-amp (generic)".into(),
            category: "Op-Amps".into(),
            description: "Behavioural voltage-feedback op-amp".into(),
            designator_prefix: "U".into(),
            symbol: SymbolId(3),
            local_pins: vec![
                Pt { x: -20, y: 10 },
                Pt { x: -20, y: -10 },
                Pt { x: 0, y: 20 },
                Pt { x: 0, y: -20 },
                Pt { x: 20, y: 0 },
            ],
            local_bounds: rect(-20, -20, 20, 20),
            pins: vec![
                EmbeddedPin {
                    number: "3".into(),
                    name: "in+".into(),
                    role: PinRole::Input,
                },
                EmbeddedPin {
                    number: "2".into(),
                    name: "in-".into(),
                    role: PinRole::Input,
                },
                EmbeddedPin {
                    number: "8".into(),
                    name: "v+".into(),
                    role: PinRole::Power,
                },
                EmbeddedPin {
                    number: "4".into(),
                    name: "v-".into(),
                    role: PinRole::Power,
                },
                EmbeddedPin {
                    number: "1".into(),
                    name: "out".into(),
                    role: PinRole::Output,
                },
            ],
            params: vec![
                EmbeddedParamSpec {
                    name: "enabled".into(),
                    label: "Enabled".into(),
                    kind: ParamKind::Bool,
                    default: ParamValue::Bool(true),
                    optional: true,
                },
                EmbeddedParamSpec {
                    name: "grade".into(),
                    label: "Grade".into(),
                    kind: ParamKind::Enum(vec!["std".into(), "low-noise".into()]),
                    default: ParamValue::Enum("std".into()),
                    optional: true,
                },
                EmbeddedParamSpec {
                    name: "note".into(),
                    label: "Note".into(),
                    kind: ParamKind::Text,
                    default: ParamValue::Text("default".into()),
                    optional: true,
                },
                EmbeddedParamSpec {
                    name: "stages".into(),
                    label: "Stages".into(),
                    kind: ParamKind::Int {
                        min: Some(1),
                        max: Some(4),
                    },
                    default: ParamValue::Int(2),
                    optional: true,
                },
            ],
            primary_param: None,
            sim: EmbeddedSimBinding::Subckt {
                entry: "OPAMP_GENERIC".into(),
                terminals: vec![0, 1, 2, 3, 4],
                spice: spice.into(),
                supply: Some(SupplyDecl {
                    pos: 2,
                    neg: 3,
                    implicit: Some((f(15.0), f(-15.0))),
                }),
            },
        }
    }

    fn diode_def() -> EmbeddedPartDef {
        let spice = ".model DIODE_SIG D(IS=2.52n RS=0.568 N=1.752)\n";
        EmbeddedPartDef {
            source_id: "omnia:diode-signal".into(),
            content_hash: None,
            name: "Signal diode".into(),
            category: "Diodes".into(),
            description: "Generic small-signal silicon diode".into(),
            designator_prefix: "D".into(),
            symbol: SymbolId(1),
            local_pins: vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }, Pt { x: 0, y: 10 }],
            local_bounds: rect(-10, -10, 10, 10),
            pins: vec![
                EmbeddedPin {
                    number: "1".into(),
                    name: "a".into(),
                    role: PinRole::Passive,
                },
                EmbeddedPin {
                    number: "2".into(),
                    name: "k".into(),
                    role: PinRole::Passive,
                },
                EmbeddedPin {
                    number: "3".into(),
                    name: "nc".into(),
                    role: PinRole::NoConnect,
                },
            ],
            params: vec![EmbeddedParamSpec {
                name: "model".into(),
                label: "Model".into(),
                kind: ParamKind::Enum(vec!["DIODE_SIG".into()]),
                default: ParamValue::Enum("DIODE_SIG".into()),
                optional: false,
            }],
            primary_param: None,
            sim: EmbeddedSimBinding::Model {
                spice_prefix: 'D',
                entry: "DIODE_SIG".into(),
                terminals: vec![0, 1],
                spice: spice.into(),
                supply: None,
            },
        }
    }

    fn assert_pinv12_all_live_parts(doc: &Doc) {
        for (pid, part) in doc.parts() {
            let def_id = doc.part_def_id(pid).expect("live part has def id");
            let def = doc.part_def(def_id).expect("def id resolves");
            assert_eq!(crate::part_def::validate(def), Ok(()));
            let params = doc.part_params(pid).expect("live part has params");
            assert_eq!(
                crate::part_def::validate_instance(
                    def,
                    part.symbol,
                    &def.local_pins,
                    def.local_bounds,
                    &part.value,
                    params,
                ),
                Ok(())
            );
            let expected_pins: Vec<Pt> = def
                .local_pins
                .iter()
                .map(|&p| part.at + part.orient.apply(p))
                .collect();
            assert_eq!(doc.pins(pid).unwrap(), expected_pins.as_slice());
        }
    }

    #[test]
    fn content_equality_does_not_hide_revision_or_reserved_ids() {
        let fresh = Doc::new();
        let mut edited = Doc::new();
        let label = Label {
            at: Pt::ZERO,
            text: "GND".into(),
        };
        edited
            .apply(crate::Command::AddLabel(label.clone()))
            .unwrap();
        edited.undo().unwrap();
        assert!(edited.content_eq(&fresh));
        assert_ne!(edited, fresh);
        let mut saved = Vec::new();
        edited.save(&mut saved).unwrap();
        let mut loaded = Doc::load(saved.as_slice()).unwrap();
        assert_eq!(edited, loaded);
        let mut same_revision = Doc::new();
        same_revision.revision = edited.revision;
        assert_ne!(
            edited, same_revision,
            "reserved slots remain part of equality"
        );
        let mut different_revision = Doc::load(saved.as_slice()).unwrap();
        different_revision.revision += 1;
        assert_ne!(
            edited, different_revision,
            "revision remains part of equality"
        );
        let mut fresh = fresh;
        let fresh_id = fresh
            .apply(crate::Command::AddLabel(label.clone()))
            .unwrap()
            .added;
        let edited_id = loaded.apply(crate::Command::AddLabel(label)).unwrap().added;
        assert_eq!(fresh_id, vec![ItemId::Label(LabelId(0))]);
        assert_eq!(edited_id, vec![ItemId::Label(LabelId(1))]);
        assert!(
            !fresh.content_eq(&loaded),
            "live IDs remain part of content comparison"
        );
    }

    #[test]
    fn round_trip_preserves_holes_revision_pins_and_future_ids() {
        let mut doc = Doc::from_items(
            [(
                Part {
                    symbol: SymbolId(4),
                    at: Pt::ZERO,
                    orient: Orient::ROT_90,
                    designator: "R\"1\nΩ".into(),
                    value: "".into(),
                },
                vec![Pt::ZERO],
                Rect::new(Pt::ZERO, Pt::ZERO).unwrap(),
            )],
            [
                Wire {
                    a: Pt::ZERO,
                    b: Pt { x: 1, y: 0 },
                },
                Wire {
                    a: Pt::ZERO,
                    b: Pt { x: 0, y: 1 },
                },
            ],
            [Label {
                at: Pt::ZERO,
                text: "net".into(),
            }],
        )
        .unwrap();
        let removed = doc
            .insert_part(
                Part {
                    symbol: SymbolId(0),
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "gone".into(),
                    value: "".into(),
                },
                &[],
                Rect::new(Pt::ZERO, Pt::ZERO).unwrap(),
            )
            .unwrap();
        doc.remove_part(removed);
        doc.remove_label(LabelId(0));
        let wire = doc
            .insert_wire(Wire {
                a: Pt::ZERO,
                b: Pt { x: -1, y: 0 },
            })
            .unwrap();
        doc.remove_wire(wire);
        let mut bytes = Vec::new();
        doc.save(&mut bytes).unwrap();
        let mut loaded = Doc::load(bytes.as_slice()).unwrap();
        // RON v3 preserves the trailing retained definition slot as `None` (`PINV4`).
        assert_eq!(loaded, doc);
        assert!(doc.content_eq(&loaded));
        assert_eq!(doc.revision(), loaded.revision());
        assert_eq!(loaded.part_def(PartDefId(1)), None);
        let mut again = Vec::new();
        loaded.save(&mut again).unwrap();
        assert_eq!(again, bytes);
        let area = Rect::from_points(Pt { x: -10, y: -10 }, Pt { x: 10, y: 10 }).unwrap();
        let mut dots = Vec::new();
        loaded.junctions(area, &mut dots);
        assert_eq!(dots, [Pt::ZERO]);
        assert_eq!(
            loaded
                .insert_wire(Wire {
                    a: Pt::ZERO,
                    b: Pt { x: 2, y: 0 }
                })
                .unwrap(),
            WireId(3)
        );
        assert_eq!(
            loaded
                .insert_label(Label {
                    at: Pt::ZERO,
                    text: "new".into()
                })
                .unwrap(),
            LabelId(1)
        );
        let new_pid = loaded
            .insert_part(
                Part {
                    symbol: SymbolId(0),
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "new".into(),
                    value: "".into(),
                },
                &[],
                Rect::new(Pt::ZERO, Pt::ZERO).unwrap(),
            )
            .unwrap();
        assert_eq!(new_pid, PartId(2));
        // Future definition id skips the trailing `None` slot at id 1 (`PD8`).
        assert_eq!(loaded.part_def_id(new_pid), Some(PartDefId(2)));
    }

    /// `PTC-version-refuse` (doc half) and corrupt geometry checks (`PK9`, `EK7`).
    #[test]
    fn rejects_corrupt_geometry_and_versions() {
        for text in [
            "garbage",
            "(version:5,revision:0,parts:[],wires:[],labels:[])",
            "(version:5,revision:0,part_defs:[],parts:[],wires:[],labels:[],ext:{},future:1)",
            "(version:1,revision:0,parts:[],wires:[],labels:[])",
            "(version:1,parts:[],wires:[],labels:[])",
            "(revision:0,version:5,parts:[],wires:[],labels:[])",
            "(version:0,revision:0,part_defs:[],parts:[],wires:[],labels:[])",
            "(version:2,revision:0,parts:[],wires:[Some(((0,0),(1,1)))],labels:[])",
            "(version:2,revision:0,parts:[],wires:[Some(((0,0),(0,0)))],labels:[])",
            "(version:2,revision:0,parts:[],wires:[],labels:[Some(((1000000001,0),\"bad\"))])",
            "(version:3,revision:0,part_defs:[],parts:[],wires:[Some(((0,0),(1,1)))],labels:[])",
            "(version:3,revision:0,part_defs:[],parts:[],wires:[],labels:[],extra:1)",
            "(version:3,revision:0,part_defs:[],parts:[],wires:[],labels:[],ext:{})",
            "(version:4,revision:0,part_defs:[],parts:[],wires:[],labels:[])",
            "(version:4,revision:0,part_defs:[],parts:[],wires:[],labels:[],ext:{},future:1)",
            "(version:2,revision:0,part_defs:[],parts:[],wires:[],labels:[])",
        ] {
            assert_eq!(
                Doc::load(text.as_bytes()).unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "expected refusal for: {text}"
            );
        }
        // Unsupported versions specifically wrap `UnsupportedVersionError`.
        for (expected_ver, text) in [
            (6, "(version:6,revision:0,parts:[],wires:[],labels:[])"),
            (
                6,
                "(version:6,revision:0,part_defs:[],parts:[],wires:[],labels:[],ext:{},future:1)",
            ),
            (6, "(revision:0,version:6,parts:[],wires:[],labels:[])"),
            (1, "(version:1,parts:[],wires:[],labels:[])"),
            (1, "(revision:0,version:1,parts:[],wires:[],labels:[])"),
        ] {
            let err = Doc::load(text.as_bytes()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            let typed = err
                .get_ref()
                .and_then(|e| e.downcast_ref::<UnsupportedVersionError>());
            assert_eq!(
                typed,
                Some(&UnsupportedVersionError {
                    version: expected_ver
                }),
                "expected typed UnsupportedVersionError for {text}, got: {err}"
            );
        }
    }

    #[test]
    fn loads_out_of_order_and_named_v2_and_v3_sheets() {
        let v2 = "(revision:3,parts:[],wires:[],labels:[],version:2)";
        let d2 = Doc::load(v2.as_bytes()).unwrap();
        assert_eq!(d2.revision(), 3);

        let v3 = "(labels:[],wires:[],parts:[],part_defs:[],revision:9,version:3)";
        let d3 = Doc::load(v3.as_bytes()).unwrap();
        assert_eq!(d3.revision(), 9);

        let v4 = "(ext:{\"org.example.tool\":(doc:Some((schema_version:2,payload:Text(\"ok\"))),items:{})},labels:[],wires:[],parts:[],part_defs:[],revision:11,version:4)";
        let d4 = Doc::load(v4.as_bytes()).unwrap();
        assert_eq!(d4.revision(), 11);
        assert_eq!(
            d4.doc_ext("org.example.tool"),
            Some(&ExtEntry {
                schema_version: 2,
                payload: ExtPayload::Text("ok".into()),
            })
        );

        // Named v2 structs (`Sheet(...)` / `PartRecord(...)`) with `version` first and later.
        let named_v2_first = r#"Sheet(
            version: 2,
            revision: 4,
            parts: [Some(PartRecord(
                symbol: 5,
                at: (0, 0),
                orient: 0,
                designator: "R1",
                value: "10k",
                local_pins: [(-10, 0), (10, 0)],
                local_bounds: ((-10, -5), (10, 5)),
            ))],
            wires: [Some(((10, 0), (20, 0)))],
            labels: [Some(((20, 0), "OUT"))],
        )"#;
        let named_v2_later = r#"Sheet(
            revision: 4,
            parts: [Some(PartRecord(
                symbol: 5,
                at: (0, 0),
                orient: 0,
                designator: "R1",
                value: "10k",
                local_pins: [(-10, 0), (10, 0)],
                local_bounds: ((-10, -5), (10, 5)),
            ))],
            wires: [Some(((10, 0), (20, 0)))],
            labels: [Some(((20, 0), "OUT"))],
            version: 2,
        )"#;
        let d_first = Doc::load(named_v2_first.as_bytes()).unwrap();
        let d_later = Doc::load(named_v2_later.as_bytes()).unwrap();
        assert_eq!(d_first, d_later);
        assert_eq!(d_first.revision(), 4);
        assert_eq!(d_first.part_count(), 1);
        assert_eq!(d_first.part(PartId(0)).unwrap().symbol, SymbolId(5));
        assert_pinv12_all_live_parts(&d_first);
    }

    #[test]
    fn from_items_enforces_max_pins_and_local_bounds_for_pinv4() {
        let p = Part {
            symbol: SymbolId(0),
            at: Pt::ZERO,
            orient: Orient::IDENTITY,
            designator: "U1".into(),
            value: "".into(),
        };
        let bounds = Rect::new(Pt::ZERO, Pt::ZERO).unwrap();

        // Exactly MAX_PINS (256) succeeds and satisfies PINV4 round-trip.
        let pins_256: Vec<Pt> = (0..crate::part_def::MAX_PINS as i32)
            .map(|x| Pt { x, y: 0 })
            .collect();
        let doc = Doc::from_items([(p.clone(), pins_256, bounds)], [], []).unwrap();
        let mut bytes = Vec::new();
        doc.save(&mut bytes).unwrap();
        assert_eq!(Doc::load(bytes.as_slice()).unwrap(), doc);

        // MAX_PINS + 1 (257) is refused by `Doc::from_items`.
        let pins_257: Vec<Pt> = (0..=(crate::part_def::MAX_PINS as i32))
            .map(|x| Pt { x, y: 0 })
            .collect();
        assert_eq!(
            Doc::from_items([(p.clone(), pins_257, bounds)], [], []).unwrap_err(),
            StoreError::OutOfBounds
        );

        // Out-of-bounds `local_bounds` (bypassing `Rect::new`) is also refused by `Doc::from_items`.
        let oob_bounds = Rect {
            min: Pt {
                x: -crate::SHEET_LIMIT_NM - 1,
                y: 0,
            },
            max: Pt::ZERO,
        };
        assert_eq!(
            Doc::from_items([(p, vec![Pt::ZERO], oob_bounds)], [], []).unwrap_err(),
            StoreError::OutOfBounds
        );
    }

    #[test]
    fn v3_load_rejects_duplicate_param_override_keys() {
        let mut doc = Doc::new();
        let resistor = Arc::new(resistor_def());
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: resistor.symbol,
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: "R1".into(),
                value: "4.7k".into(),
            },
            local_pins: resistor.local_pins.clone(),
            local_bounds: resistor.local_bounds,
            def: PlaceDef::Embed(resistor),
            params: Params::from([("resistance".into(), real("4.7k", Some("ohm")))]),
        })
        .unwrap();
        let mut bytes = Vec::new();
        doc.save(&mut bytes).unwrap();
        let valid_ron = String::from_utf8(bytes).unwrap();
        let needle = "\"resistance\": Real(";
        assert!(valid_ron.contains(needle));

        // Invalid entry shadowed by a later valid entry for the same key must be refused.
        let dup_invalid_then_valid = valid_ron.replacen(
            needle,
            "\"resistance\": Real(raw: \"-5\", value: -5.0), \"resistance\": Real(",
            1,
        );
        let err = Doc::load(dup_invalid_then_valid.as_bytes()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // Identical duplicate keys must also be refused.
        let dup_same = valid_ron.replacen(
            needle,
            "\"resistance\": Real(raw: \"4.7k\", value: 4700.0), \"resistance\": Real(",
            1,
        );
        let err = Doc::load(dup_same.as_bytes()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn v3_load_rejects_duplicate_live_definitions_and_keeps_distinct_ids() {
        let mut doc = Doc::new();
        let resistor = Arc::new(resistor_def());
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: resistor.symbol,
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: "R1".into(),
                value: "10k".into(),
            },
            local_pins: resistor.local_pins.clone(),
            local_bounds: resistor.local_bounds,
            def: PlaceDef::Embed(resistor.clone()),
            params: Params::new(),
        })
        .unwrap();

        // Two live parts referencing structurally identical definitions at id 0 and id 2 (with
        // `None` at id 1) violate PD3 and must be refused.
        let mut sheet = doc.sheet_v3();
        let dup_def = PartDefRecord::from_def(&resistor);
        sheet.part_defs.push(None);
        sheet.part_defs.push(Some(dup_def));
        sheet.parts.push(Some(PartRecordV3 {
            symbol: resistor.symbol.raw(),
            at: (40, 0),
            orient: 0,
            designator: "R2".into(),
            value: "10k".into(),
            def: 2,
            params: BTreeMap::new(),
            designator_offset: None,
            value_offset: None,
        }));
        let err = Doc::load(ron::ser::to_string(&sheet).unwrap().as_bytes()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // Two live parts referencing definitions with equal content/hash but different `source_id`
        // are distinct records (`PD9`) and load with their original ids (0 and 2) and hole (1)
        // preserved.
        sheet.part_defs[2].as_mut().unwrap().source_id = "custom:resistor-copy".into();
        let loaded = Doc::load(ron::ser::to_string(&sheet).unwrap().as_bytes()).unwrap();
        assert_eq!(loaded.part_def_id(PartId(0)), Some(PartDefId(0)));
        assert_eq!(loaded.part_def_id(PartId(1)), Some(PartDefId(2)));
        assert_eq!(loaded.part_def(PartDefId(1)), None);
        assert_eq!(loaded.part_defs().count(), 2);
    }

    #[test]
    fn bulk_constructor_and_load_reject_invalid_parts() {
        let p = Part {
            symbol: SymbolId(0),
            at: Pt::ZERO,
            orient: Orient::IDENTITY,
            designator: "R1".into(),
            value: "1k".into(),
        };
        assert_eq!(
            Doc::from_items(
                [],
                [Wire {
                    a: Pt::ZERO,
                    b: Pt::ZERO
                }],
                []
            )
            .unwrap_err(),
            StoreError::InvalidWire
        );
        assert_eq!(
            Doc::from_items(
                [(
                    p.clone(),
                    vec![Pt {
                        x: crate::SHEET_LIMIT_NM + 1,
                        y: 0
                    }],
                    Rect::new(Pt::ZERO, Pt::ZERO).unwrap()
                )],
                [],
                []
            )
            .unwrap_err(),
            StoreError::OutOfBounds
        );
        // Invalid v2 part orientation / out-of-bounds pin / overflow.
        for (orient, at, pin) in [
            (8, (0, 0), (0, 0)),
            (0, (crate::SHEET_LIMIT_NM, 0), (1, 0)),
            (0, (0, 0), (i32::MIN, 0)),
        ] {
            let sheet = SheetV2Ser {
                version: 2,
                revision: 1,
                parts: vec![Some(PartRecordV2 {
                    symbol: 0,
                    at,
                    orient,
                    designator: "R1".into(),
                    value: "1k".into(),
                    local_pins: vec![pin],
                    local_bounds: ((0, 0), (0, 0)),
                })],
                wires: vec![],
                labels: vec![],
            };
            let text = ron::ser::to_string(&sheet).unwrap();
            assert_eq!(
                Doc::load(text.as_bytes()).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        // Invalid v3 part orientation / out-of-bounds world pin / out-of-bounds local pin.
        let doc = Doc::from_items(
            [(p, vec![Pt::ZERO], Rect::new(Pt::ZERO, Pt::ZERO).unwrap())],
            [],
            [],
        )
        .unwrap();
        for (orient, at, pin) in [
            (8, (0, 0), (0, 0)),
            (0, (crate::SHEET_LIMIT_NM, 0), (1, 0)),
            (0, (0, 0), (i32::MIN, 0)),
        ] {
            let mut sheet = doc.sheet_v3();
            sheet.part_defs[0].as_mut().unwrap().local_pins = vec![pin];
            let part = sheet.parts[0].as_mut().unwrap();
            part.orient = orient;
            part.at = at;
            let text = ron::ser::to_string(&sheet).unwrap();
            assert_eq!(
                Doc::load(text.as_bytes()).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    /// `PTC-v2-compat` (`PD8`, `P2.3`): existing RON v2 goldens and a 1k-part RON v2 stress sheet
    /// load through `Doc::load`, synthesising unmodelled definitions while preserving every part,
    /// wire, label, net and `SymbolId`; `Doc::save` writes v3 and round-trips cleanly (`PINV4`).
    #[test]
    fn ptc_v2_compat_goldens_and_1k_v2_sheet() {
        for golden in [
            include_str!("../../../tests/golden/inverting-amp.ron"),
            include_str!("../../../tests/golden/wien-oscillator.ron"),
        ] {
            let doc = Doc::load(golden.as_bytes()).unwrap();
            assert!(doc.part_count() > 0);
            assert!(doc.net_count() > 0);
            assert_pinv12_all_live_parts(&doc);
            for (_, def) in doc.part_defs() {
                assert!(def.is_unmodelled());
                assert!(def.content_hash.is_none());
                assert!(def.pins.is_empty());
                assert!(def.params.is_empty());
                assert_eq!(def.sim, EmbeddedSimBinding::None);
            }
            for (pid, _) in doc.parts() {
                assert!(doc.part_params(pid).unwrap().is_empty());
            }

            let mut v3_bytes = Vec::new();
            doc.save(&mut v3_bytes).unwrap();
            let v3_text = std::str::from_utf8(&v3_bytes).unwrap();
            assert!(v3_text.contains("version: 3"));
            let reloaded = Doc::load(v3_bytes.as_slice()).unwrap();
            assert_eq!(reloaded, doc);
            assert_pinv12_all_live_parts(&reloaded);
            let mut v3_again = Vec::new();
            reloaded.save(&mut v3_again).unwrap();
            assert_eq!(v3_again, v3_bytes);
        }

        // 1k-part, 2k-wire RON v2 stress sheet (6 distinct symbols, all 8 orientations).
        let mut parts_v2 = Vec::with_capacity(1_000);
        let mut wires_v2 = Vec::with_capacity(2_000);
        let mut direct_parts = Vec::with_capacity(1_000);
        let mut direct_wires = Vec::with_capacity(2_000);
        let pitch = 12 * PIN_LATTICE_NM;
        for i in 0..1_000usize {
            let sym = (i % 6) as u16;
            let orient = (i % 8) as u8;
            let x = (i % 32) as i32 * pitch;
            let y = (i / 32) as i32 * pitch;
            let local_pins = vec![(-PIN_LATTICE_NM, 0), (PIN_LATTICE_NM, 0)];
            let local_bounds = (
                (-PIN_LATTICE_NM, -PIN_LATTICE_NM),
                (PIN_LATTICE_NM, PIN_LATTICE_NM),
            );
            let p0 = Pt { x, y }
                + Orient::from_raw(orient).unwrap().apply(Pt {
                    x: -PIN_LATTICE_NM,
                    y: 0,
                });
            let w0 = Wire {
                a: p0,
                b: Pt {
                    x: p0.x + PIN_LATTICE_NM,
                    y: p0.y,
                },
            };
            let w1 = Wire {
                a: p0,
                b: Pt {
                    x: p0.x,
                    y: p0.y + PIN_LATTICE_NM,
                },
            };
            wires_v2.push(Some((coords(w0.a), coords(w0.b))));
            wires_v2.push(Some((coords(w1.a), coords(w1.b))));
            direct_wires.push(w0);
            direct_wires.push(w1);
            direct_parts.push((
                Part {
                    symbol: SymbolId(sym),
                    at: Pt { x, y },
                    orient: Orient::from_raw(orient).unwrap(),
                    designator: format!("U{i}").into(),
                    value: format!("{i}k").into(),
                },
                local_pins.iter().copied().map(point).collect(),
                Rect::new(point(local_bounds.0), point(local_bounds.1)).unwrap(),
            ));
            parts_v2.push(Some(PartRecordV2 {
                symbol: sym,
                at: (x, y),
                orient,
                designator: format!("U{i}"),
                value: format!("{i}k"),
                local_pins,
                local_bounds,
            }));
        }
        let direct = Doc::from_items(
            direct_parts,
            direct_wires,
            [Label {
                at: Pt::ZERO,
                text: "GND".into(),
            }],
        )
        .unwrap();
        let v2_1k = SheetV2Ser {
            version: 2,
            revision: direct.revision(),
            parts: parts_v2,
            wires: wires_v2,
            labels: vec![Some(((0, 0), "GND".into()))],
        };
        let v2_text = ron::ser::to_string(&v2_1k).unwrap();
        let doc = Doc::load(v2_text.as_bytes()).unwrap();
        assert_eq!(doc, direct);
        assert_eq!(doc.part_count(), 1_000);
        assert_eq!(doc.wires().count(), 2_000);
        assert_eq!(doc.labels().count(), 1);
        assert_eq!(doc.part_defs().count(), 6);
        assert_eq!(doc.net_count(), direct.net_count());
        assert_eq!(doc.revision(), direct.revision());
        for i in 0..1_000u32 {
            assert_eq!(
                doc.net_of(WireId(i * 2)),
                doc.net_of(WireId(i * 2 + 1)),
                "pair {i} shares a net"
            );
        }
        assert_pinv12_all_live_parts(&doc);

        let mut v3_bytes = Vec::new();
        doc.save(&mut v3_bytes).unwrap();
        let reloaded = Doc::load(v3_bytes.as_slice()).unwrap();
        assert_eq!(reloaded, doc);
        assert_eq!(reloaded.net_count(), doc.net_count());
        let mut again = Vec::new();
        reloaded.save(&mut again).unwrap();
        assert_eq!(again, v3_bytes);
    }

    /// `PD8` (`P2.1`/`P2.3`): strict v2 migration interns one unmodelled definition per unique
    /// `(symbol, local_pins, local_bounds)` tuple in part-slot order (skipping holes), with
    /// empty `params` on every loaded part.
    #[test]
    fn p2_1_v2_load_interns_unmodelled_defs_in_part_slot_order() {
        let bounds_a = ((-10, -5), (10, 5));
        let bounds_b = ((-4, -4), (4, 4));
        let part =
            |symbol: u16, x: i32, pins: Vec<Coords>, bounds: (Coords, Coords)| PartRecordV2 {
                symbol,
                at: (x, 0),
                orient: 0,
                designator: format!("U{x}"),
                value: "1k".into(),
                local_pins: pins,
                local_bounds: bounds,
            };
        let sheet = SheetV2Ser {
            version: 2,
            revision: 7,
            parts: vec![
                Some(part(0, 0, vec![(-10, 0), (10, 0)], bounds_a)),
                None,
                Some(part(1, 20, vec![(0, 0)], bounds_b)),
                Some(part(0, 40, vec![(-10, 0), (10, 0)], bounds_a)),
                Some(part(0, 60, vec![(10, 0), (-10, 0)], bounds_a)),
            ],
            wires: vec![],
            labels: vec![],
        };
        let text = ron::ser::to_string(&sheet).unwrap();
        let doc = Doc::load(text.as_bytes()).unwrap();

        assert_eq!(doc.revision(), 7);
        assert_eq!(doc.part_def_id(PartId(0)), Some(PartDefId(0)));
        assert_eq!(doc.part_def_id(PartId(1)), None);
        assert_eq!(doc.part_def_id(PartId(2)), Some(PartDefId(1)));
        assert_eq!(doc.part_def_id(PartId(3)), Some(PartDefId(0)));
        assert_eq!(doc.part_def_id(PartId(4)), Some(PartDefId(2)));

        let defs: Vec<_> = doc.part_defs().collect();
        assert_eq!(defs.len(), 3);
        assert_eq!(defs[0].0, PartDefId(0));
        assert_eq!(&*defs[0].1.source_id, "legacy:0");
        assert_eq!(defs[1].0, PartDefId(1));
        assert_eq!(&*defs[1].1.source_id, "legacy:1");
        assert_eq!(defs[2].0, PartDefId(2));
        assert_eq!(&*defs[2].1.source_id, "legacy:0");
        assert_ne!(defs[0].1.local_pins, defs[2].1.local_pins);
        assert_pinv12_all_live_parts(&doc);
    }

    /// `PTC-offline-omnia` (`PINV4`): a document with hand-built embedded definitions (primitive,
    /// `.model` and `.subckt` with `SupplyDecl`), metadata, pin roles and parameter overrides
    /// saves and reloads cleanly with no library mounted; every field and id survives byte-for-byte.
    #[test]
    fn ptc_offline_omnia_embedded_defs_survive_save_load() {
        let mut doc = Doc::new();
        let opamp = Arc::new(opamp_def());
        let resistor = Arc::new(resistor_def());
        let diode = Arc::new(diode_def());

        let mut op_params = Params::new();
        op_params.insert("enabled".into(), ParamValue::Bool(false));
        op_params.insert("grade".into(), ParamValue::Enum("low-noise".into()));
        op_params.insert("note".into(), ParamValue::Text("offline test".into()));
        op_params.insert("stages".into(), ParamValue::Int(4));
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: opamp.symbol,
                at: Pt { x: 100, y: 200 },
                orient: Orient::ROT_90,
                designator: "U1".into(),
                value: "OPAMP".into(),
            },
            local_pins: opamp.local_pins.clone(),
            local_bounds: opamp.local_bounds,
            def: PlaceDef::Embed(opamp.clone()),
            params: op_params.clone(),
        })
        .unwrap();

        let mut r_params = Params::new();
        r_params.insert("resistance".into(), real("4.7k", Some("ohm")));
        r_params.insert("tc1".into(), real("1e-3", None));
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: resistor.symbol,
                at: Pt { x: -40, y: 0 },
                orient: Orient::IDENTITY,
                designator: "R1".into(),
                value: "4.7k".into(),
            },
            local_pins: resistor.local_pins.clone(),
            local_bounds: resistor.local_bounds,
            def: PlaceDef::Embed(resistor.clone()),
            params: r_params.clone(),
        })
        .unwrap();

        doc.apply(Command::PlacePart {
            part: Part {
                symbol: diode.symbol,
                at: Pt { x: 40, y: -40 },
                orient: Orient::FLIP_X,
                designator: "D1".into(),
                value: "D".into(),
            },
            local_pins: diode.local_pins.clone(),
            local_bounds: diode.local_bounds,
            def: PlaceDef::Embed(diode.clone()),
            params: Params::new(),
        })
        .unwrap();

        let mut bytes = Vec::new();
        doc.save(&mut bytes).unwrap();
        let loaded = Doc::load(bytes.as_slice()).unwrap();
        assert_eq!(loaded, doc);
        assert!(loaded.content_eq(&doc));
        assert_pinv12_all_live_parts(&loaded);

        assert_eq!(loaded.part_def_id(PartId(0)), Some(PartDefId(0)));
        assert_eq!(loaded.part_def_id(PartId(1)), Some(PartDefId(1)));
        assert_eq!(loaded.part_def_id(PartId(2)), Some(PartDefId(2)));
        assert_eq!(loaded.part_def(PartDefId(0)), Some(opamp.as_ref()));
        assert_eq!(loaded.part_def(PartDefId(1)), Some(resistor.as_ref()));
        assert_eq!(loaded.part_def(PartDefId(2)), Some(diode.as_ref()));
        assert_eq!(loaded.part_params(PartId(0)), Some(&op_params));
        assert_eq!(loaded.part_params(PartId(1)), Some(&r_params));
        assert_eq!(loaded.part_params(PartId(2)), Some(&Params::new()));

        let mut again = Vec::new();
        loaded.save(&mut again).unwrap();
        assert_eq!(again, bytes);
    }

    /// `PTC-def-lifecycle` (both branches, `PD8`, `PINV4`, `PINV7`).
    #[test]
    fn ptc_def_lifecycle_both_branches() {
        let resistor = Arc::new(resistor_def());
        let opamp = Arc::new(opamp_def());

        let build_d = || {
            let mut d = Doc::new();
            // Def 0: resistor (stays live).
            d.apply(Command::PlacePart {
                part: Part {
                    symbol: resistor.symbol,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                local_pins: resistor.local_pins.clone(),
                local_bounds: resistor.local_bounds,
                def: PlaceDef::Embed(resistor.clone()),
                params: Params::new(),
            })
            .unwrap();
            // Def 1: opamp, placed then deleted -> state D.
            let change = d
                .apply(Command::PlacePart {
                    part: Part {
                        symbol: opamp.symbol,
                        at: Pt { x: 100, y: 0 },
                        orient: Orient::IDENTITY,
                        designator: "U1".into(),
                        value: "".into(),
                    },
                    local_pins: opamp.local_pins.clone(),
                    local_bounds: opamp.local_bounds,
                    def: PlaceDef::Embed(opamp.clone()),
                    params: Params::new(),
                })
                .unwrap();
            let op_id = change.added[0];
            assert_eq!(d.part_def_id(PartId(1)), Some(PartDefId(1)));
            d.apply(Command::Delete {
                items: vec![op_id],
                with_wires: false,
            })
            .unwrap();
            d
        };

        let place_opamp = |doc: &mut Doc, x: i32| {
            let change = doc
                .apply(Command::PlacePart {
                    part: Part {
                        symbol: opamp.symbol,
                        at: Pt { x, y: 0 },
                        orient: Orient::IDENTITY,
                        designator: "U2".into(),
                        value: "".into(),
                    },
                    local_pins: opamp.local_pins.clone(),
                    local_bounds: opamp.local_bounds,
                    def: PlaceDef::Embed(opamp.clone()),
                    params: Params::new(),
                })
                .unwrap();
            let ItemId::Part(pid) = change.added[0] else {
                panic!("expected Part");
            };
            pid
        };

        // Branch A: save D -> check `None` at id 1 & arena len 2 -> load as L -> L == D ->
        // placing the same definition in both D and L allocates id 2.
        let mut d = build_d();
        let mut saved = Vec::new();
        d.save(&mut saved).unwrap();
        let parsed_sheet: SheetV3 = ron::de::from_bytes(&saved).unwrap();
        assert_eq!(parsed_sheet.version, 3);
        assert_eq!(parsed_sheet.part_defs.len(), 2);
        assert!(parsed_sheet.part_defs[0].is_some());
        assert!(parsed_sheet.part_defs[1].is_none());

        let mut l = Doc::load(saved.as_slice()).unwrap();
        assert_eq!(l, d);
        assert_eq!(l.part_def(PartDefId(1)), None);

        let pid_d = place_opamp(&mut d, 200);
        let pid_l = place_opamp(&mut l, 200);
        assert_eq!(d.part_def_id(pid_d), Some(PartDefId(2)));
        assert_eq!(l.part_def_id(pid_l), Some(PartDefId(2)));
        assert_eq!(l, d);

        // Branch B: rebuild D on a fresh doc, undo the delete -> restores part with def == 1
        // and equal record; new placement reuses id 1 because it is referenced again.
        let mut b = build_d();
        b.undo().unwrap();
        assert_eq!(b.part_def_id(PartId(1)), Some(PartDefId(1)));
        assert_eq!(b.part_def(PartDefId(1)), Some(opamp.as_ref()));
        let pid_b = place_opamp(&mut b, 200);
        assert_eq!(b.part_def_id(pid_b), Some(PartDefId(1)));
    }

    /// Load half of `PTC-instance-refuse` (`PD8`, `PINV12`): every invalid instance record is
    /// refused at load with an error naming the part and parameter.
    #[test]
    fn ptc_instance_refuse_load_half() {
        let mut doc = Doc::new();
        let resistor = Arc::new(resistor_def());
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: resistor.symbol,
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: "R1".into(),
                value: "10k".into(),
            },
            local_pins: resistor.local_pins.clone(),
            local_bounds: resistor.local_bounds,
            def: PlaceDef::Embed(resistor),
            params: Params::new(),
        })
        .unwrap();
        let base_sheet = doc.sheet_v3();

        let expect_refused = |sheet: &SheetV3, expected_part: &str, expected_param: &str| {
            let text = ron::ser::to_string(sheet).unwrap();
            let err = Doc::load(text.as_bytes()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            let msg = err.to_string();
            assert!(
                msg.contains(expected_part) && msg.contains(expected_param),
                "expected error naming {expected_part:?} and {expected_param:?}, got: {msg}"
            );
        };

        // (a) Override below its min (`min = 1e-6`).
        let mut s = doc.sheet_v3();
        s.parts[0].as_mut().unwrap().value = "-5".into();
        s.parts[0].as_mut().unwrap().params.insert(
            "resistance".into(),
            ParamValueRecord::Real {
                raw: "-5".into(),
                value: -5.0,
            },
        );
        expect_refused(&s, "part 0", "resistance");

        // (b) Undeclared override name.
        let mut s = doc.sheet_v3();
        s.parts[0]
            .as_mut()
            .unwrap()
            .params
            .insert("bogus".into(), ParamValueRecord::Int(1));
        expect_refused(&s, "part 0", "bogus");

        // (c) Override of the wrong kind.
        let mut s = doc.sheet_v3();
        s.parts[0]
            .as_mut()
            .unwrap()
            .params
            .insert("tc1".into(), ParamValueRecord::Bool(true));
        expect_refused(&s, "part 0", "tc1");

        // (d) Override equal to its default.
        let mut s = doc.sheet_v3();
        s.parts[0].as_mut().unwrap().params.insert(
            "resistance".into(),
            ParamValueRecord::Real {
                raw: "10k".into(),
                value: 10_000.0,
            },
        );
        expect_refused(&s, "part 0", "resistance");

        // (e) Real override with `raw = "10M"` and `value = 0.01`.
        let mut s = doc.sheet_v3();
        s.parts[0].as_mut().unwrap().value = "10M".into();
        s.parts[0].as_mut().unwrap().params.insert(
            "resistance".into(),
            ParamValueRecord::Real {
                raw: "10M".into(),
                value: 0.01,
            },
        );
        expect_refused(&s, "part 0", "resistance");

        // (f) Resistor whose `Part::value` differs from its resolved `resistance` text.
        let mut s = doc.sheet_v3();
        s.parts[0].as_mut().unwrap().value = "22k".into();
        expect_refused(&s, "part 0", "resistance");

        // Also with an override present whose raw text disagrees with `Part::value`.
        let mut s = doc.sheet_v3();
        s.parts[0].as_mut().unwrap().value = "10k".into();
        s.parts[0].as_mut().unwrap().params.insert(
            "resistance".into(),
            ParamValueRecord::Real {
                raw: "4.7k".into(),
                value: 4_700.0,
            },
        );
        expect_refused(&s, "part 0", "resistance");

        // Non-finite real override (`NaN` / `inf`).
        let mut s = doc.sheet_v3();
        s.parts[0].as_mut().unwrap().params.insert(
            "tc1".into(),
            ParamValueRecord::Real {
                raw: "0".into(),
                value: f64::NAN,
            },
        );
        expect_refused(&s, "part 0", "tc1");

        // Part naming a missing def id, a `None` def slot, or a wrong symbol.
        let mut s = doc.sheet_v3();
        s.parts[0].as_mut().unwrap().def = 99;
        let err = Doc::load(ron::ser::to_string(&s).unwrap().as_bytes()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("part 0"));

        let mut s = doc.sheet_v3();
        s.part_defs[0] = None;
        let err = Doc::load(ron::ser::to_string(&s).unwrap().as_bytes()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("part 0"));

        let mut s = base_sheet;
        s.parts[0].as_mut().unwrap().symbol = 99;
        let err = Doc::load(ron::ser::to_string(&s).unwrap().as_bytes()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("part 0"));
    }

    /// Load half of `PTC-hostile-embedded` (`PD10`, `PINV9`): hostile embedded SPICE decks
    /// (`.control`, `.include`, `shell`, CR/NUL) are refused on v3 load, whether referenced or not.
    #[test]
    fn ptc_hostile_embedded_load_half() {
        let mut doc = Doc::new();
        let opamp = Arc::new(opamp_def());
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: opamp.symbol,
                at: Pt::ZERO,
                orient: Orient::IDENTITY,
                designator: "U1".into(),
                value: "".into(),
            },
            local_pins: opamp.local_pins.clone(),
            local_bounds: opamp.local_bounds,
            def: PlaceDef::Embed(opamp),
            params: Params::new(),
        })
        .unwrap();

        for hostile_spice in [
            ".subckt OPAMP_GENERIC inp inn vcc vee out\n.control\nshell rm -rf /\n.endc\n.ends OPAMP_GENERIC\n",
            ".subckt OPAMP_GENERIC inp inn vcc vee out\n.include x.lib\n.ends OPAMP_GENERIC\n",
            ".subckt OPAMP_GENERIC inp inn vcc vee out\r\n.ends OPAMP_GENERIC\r\n",
        ] {
            let mut s = doc.sheet_v3();
            let EmbeddedSimBindingRecord::Subckt { spice, .. } =
                &mut s.part_defs[0].as_mut().unwrap().sim
            else {
                panic!("expected Subckt");
            };
            *spice = hostile_spice.into();
            let text = ron::ser::to_string(&s).unwrap();
            let err = Doc::load(text.as_bytes()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);

            // Also refused even if no part references the hostile definition slot (`PD8`/`PD10`).
            s.parts.clear();
            let text = ron::ser::to_string(&s).unwrap();
            let err = Doc::load(text.as_bytes()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }

        // Malformed content hash is also refused on load.
        for bad_hash in ["too-short", &"A".repeat(64), &"z".repeat(64)] {
            let mut s = doc.sheet_v3();
            s.part_defs[0].as_mut().unwrap().content_hash = Some(bad_hash.into());
            let text = ron::ser::to_string(&s).unwrap();
            assert_eq!(
                Doc::load(text.as_bytes()).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    /// v3 half of `PTC-no-lossy-save` (`PD8`, `PINV4`): embedded, parameter-overridden and
    /// unmodelled documents all save as RON v3 and satisfy `PINV4`.
    #[test]
    fn ptc_no_lossy_save_v3_half() {
        let resistor = Arc::new(resistor_def());

        let mut unmodelled = Doc::new();
        unmodelled
            .apply(Command::PlacePart {
                part: Part {
                    symbol: SymbolId(5),
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                local_pins: resistor.local_pins.clone(),
                local_bounds: resistor.local_bounds,
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap();

        let mut embedded = Doc::new();
        let ItemId::Part(r1) = embedded
            .apply(Command::PlacePart {
                part: Part {
                    symbol: resistor.symbol,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                local_pins: resistor.local_pins.clone(),
                local_bounds: resistor.local_bounds,
                def: PlaceDef::Embed(resistor),
                params: Params::new(),
            })
            .unwrap()
            .added[0]
        else {
            unreachable!();
        };

        let mut with_override = embedded.fork();
        with_override
            .apply(Command::SetParam {
                part: r1,
                name: "resistance".into(),
                value: Some(real("4.7k", Some("ohm"))),
            })
            .unwrap();

        for doc in [&unmodelled, &embedded, &with_override] {
            let mut b1 = Vec::new();
            doc.save(&mut b1).unwrap();
            assert!(std::str::from_utf8(&b1).unwrap().contains("version: 3"));
            let loaded = Doc::load(b1.as_slice()).unwrap();
            assert_eq!(loaded, *doc);
            assert_pinv12_all_live_parts(&loaded);
            let mut b2 = Vec::new();
            loaded.save(&mut b2).unwrap();
            assert_eq!(b2, b1);
        }
    }

    #[derive(Debug, Clone)]
    enum Step {
        PlaceUnmodelled(u8, i32, i32),
        PlaceResistor(u8, i32, i32, bool),
        PlaceOpamp(u8, i32, i32, bool, i64),
        PlaceDiode(u8, i32, i32),
        SetResistor(usize, bool),
        DeletePart(usize),
        AddWire(i32, i32, bool, i32),
        AddLabel(i32, i32, String),
        Undo,
    }

    fn step_strategy() -> impl Strategy<Value = Step> {
        prop_oneof![
            (0u8..8, -100i32..100, -100i32..100).prop_map(|(o, x, y)| Step::PlaceUnmodelled(
                o,
                x * 10,
                y * 10
            )),
            (0u8..8, -100i32..100, -100i32..100, any::<bool>())
                .prop_map(|(o, x, y, ov)| Step::PlaceResistor(o, x * 10, y * 10, ov)),
            (0u8..8, -100i32..100, -100i32..100, any::<bool>(), 1i64..=4)
                .prop_map(|(o, x, y, en, st)| Step::PlaceOpamp(o, x * 10, y * 10, en, st)),
            (0u8..8, -100i32..100, -100i32..100).prop_map(|(o, x, y)| Step::PlaceDiode(
                o,
                x * 10,
                y * 10
            )),
            (0usize..8, any::<bool>()).prop_map(|(i, ov)| Step::SetResistor(i, ov)),
            (0usize..8).prop_map(Step::DeletePart),
            (-50i32..50, -50i32..50, any::<bool>(), 1i32..20)
                .prop_map(|(x, y, horiz, len)| Step::AddWire(x * 10, y * 10, horiz, len * 10)),
            (-50i32..50, -50i32..50, "[A-Z0-9_]{1,6}").prop_map(|(x, y, text)| Step::AddLabel(
                x * 10,
                y * 10,
                text
            )),
            Just(Step::Undo),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(96))]
        /// `PINV4`: for any `doc`, `load(save(doc)) == doc` under `PD8` persistent equality,
        /// `save(load(save(doc)))` is byte-identical to `save(doc)`, and every loaded live part
        /// passes `validate` and `validate_instance` (`PINV12`).
        #[test]
        fn pinv4_save_load_persistent_eq_and_byte_identity(
            steps in prop::collection::vec(step_strategy(), 0..24)
        ) {
            let resistor = Arc::new(resistor_def());
            let opamp = Arc::new(opamp_def());
            let diode = Arc::new(diode_def());
            let mut doc = Doc::new();

            for (i, step) in steps.into_iter().enumerate() {
                match step {
                    Step::PlaceUnmodelled(o, x, y) => {
                        let _ = doc.apply(Command::PlacePart {
                            part: Part {
                                symbol: SymbolId((i % 6) as u16),
                                at: Pt { x, y },
                                orient: Orient::from_raw(o).unwrap(),
                                designator: format!("X{i}").into(),
                                value: format!("v{i}").into(),
                            },
                            local_pins: vec![Pt { x: -5, y: 0 }, Pt { x: 5, y: 0 }],
                            local_bounds: rect(-5, -5, 5, 5),
                            def: PlaceDef::Unmodelled,
                            params: Params::new(),
                        });
                    }
                    Step::PlaceResistor(o, x, y, ov) => {
                        let mut params = Params::new();
                        let value = if ov {
                            params.insert("resistance".into(), real("4.7k", Some("ohm")));
                            "4.7k"
                        } else {
                            "10k"
                        };
                        let _ = doc.apply(Command::PlacePart {
                            part: Part {
                                symbol: resistor.symbol,
                                at: Pt { x, y },
                                orient: Orient::from_raw(o).unwrap(),
                                designator: format!("R{i}").into(),
                                value: value.into(),
                            },
                            local_pins: resistor.local_pins.clone(),
                            local_bounds: resistor.local_bounds,
                            def: PlaceDef::Embed(resistor.clone()),
                            params,
                        });
                    }
                    Step::PlaceOpamp(o, x, y, en, st) => {
                        let mut params = Params::new();
                        if !en {
                            params.insert("enabled".into(), ParamValue::Bool(false));
                        }
                        if st != 2 {
                            params.insert("stages".into(), ParamValue::Int(st));
                        }
                        let _ = doc.apply(Command::PlacePart {
                            part: Part {
                                symbol: opamp.symbol,
                                at: Pt { x, y },
                                orient: Orient::from_raw(o).unwrap(),
                                designator: format!("U{i}").into(),
                                value: "".into(),
                            },
                            local_pins: opamp.local_pins.clone(),
                            local_bounds: opamp.local_bounds,
                            def: PlaceDef::Embed(opamp.clone()),
                            params,
                        });
                    }
                    Step::PlaceDiode(o, x, y) => {
                        let _ = doc.apply(Command::PlacePart {
                            part: Part {
                                symbol: diode.symbol,
                                at: Pt { x, y },
                                orient: Orient::from_raw(o).unwrap(),
                                designator: format!("D{i}").into(),
                                value: "D".into(),
                            },
                            local_pins: diode.local_pins.clone(),
                            local_bounds: diode.local_bounds,
                            def: PlaceDef::Embed(diode.clone()),
                            params: Params::new(),
                        });
                    }
                    Step::SetResistor(idx, ov) => {
                        let live: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
                        if let Some(&pid) = live.get(idx % live.len().max(1)) {
                            let val = if ov {
                                Some(real("2.2k", Some("ohm")))
                            } else {
                                None
                            };
                            let _ = doc.apply(Command::SetParam {
                                part: pid,
                                name: "resistance".into(),
                                value: val,
                            });
                        }
                    }
                    Step::DeletePart(idx) => {
                        let live: Vec<PartId> = doc.parts().map(|(id, _)| id).collect();
                        if let Some(&pid) = live.get(idx % live.len().max(1)) {
                            let _ = doc.apply(Command::Delete {
                                items: vec![ItemId::Part(pid)],
                                with_wires: false,
                            });
                        }
                    }
                    Step::AddWire(x, y, horiz, len) => {
                        let a = Pt { x, y };
                        let b = if horiz {
                            Pt { x: x + len, y }
                        } else {
                            Pt { x, y: y + len }
                        };
                        let _ = doc.apply(Command::AddWires(vec![Wire { a, b }]));
                    }
                    Step::AddLabel(x, y, text) => {
                        let _ = doc.apply(Command::AddLabel(Label {
                            at: Pt { x, y },
                            text: text.into(),
                        }));
                    }
                    Step::Undo => {
                        let _ = doc.undo();
                    }
                }
            }

            let mut bytes = Vec::new();
            doc.save(&mut bytes).unwrap();
            let owned =
                ron::ser::to_string_pretty(&doc.sheet_v3(), ron::ser::PrettyConfig::default())
                    .unwrap();
            prop_assert_eq!(bytes.as_slice(), owned.as_bytes());
            let loaded = Doc::load(bytes.as_slice()).unwrap();
            prop_assert_eq!(&loaded, &doc);
            prop_assert!(loaded.content_eq(&doc));
            assert_pinv12_all_live_parts(&loaded);

            let mut again = Vec::new();
            loaded.save(&mut again).unwrap();
            prop_assert_eq!(again, bytes);
        }
    }

    #[test]
    fn pb4_zero_copy_save_matches_owned_sheet_v3_byte_for_byte() {
        let mut doc = Doc::new();
        let res = resistor_def();
        let diode = diode_def();
        let opamp = opamp_def();

        let mut params = Params::new();
        params.insert("resistance".into(), real("4.7k", Some("ohm")));
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: res.symbol,
                at: Pt { x: 0, y: 0 },
                orient: Orient::IDENTITY,
                designator: "R1".into(),
                value: "4.7k".into(),
            },
            local_pins: res.local_pins.clone(),
            local_bounds: res.local_bounds,
            def: PlaceDef::Embed(Arc::new(res)),
            params,
        })
        .unwrap();

        doc.apply(Command::PlacePart {
            part: Part {
                symbol: diode.symbol,
                at: Pt { x: 20, y: 0 },
                orient: Orient::ROT_90,
                designator: "D1".into(),
                value: "1N4148".into(),
            },
            local_pins: diode.local_pins.clone(),
            local_bounds: diode.local_bounds,
            def: PlaceDef::Embed(Arc::new(diode)),
            params: Params::new(),
        })
        .unwrap();

        let mut op_params = Params::new();
        op_params.insert("grade".into(), ParamValue::Enum("low-noise".into()));
        op_params.insert("enabled".into(), ParamValue::Bool(false));
        op_params.insert("stages".into(), ParamValue::Int(4));
        op_params.insert("note".into(), ParamValue::Text("quoted \"text\"".into()));
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: opamp.symbol,
                at: Pt { x: 40, y: 0 },
                orient: Orient::IDENTITY,
                designator: "U1".into(),
                value: "OPAMP".into(),
            },
            local_pins: opamp.local_pins.clone(),
            local_bounds: opamp.local_bounds,
            def: PlaceDef::Embed(Arc::new(opamp)),
            params: op_params,
        })
        .unwrap();

        // Add wire + label, then delete one part so reserved `None` slots exist.
        doc.apply(Command::AddWires(vec![Wire {
            a: Pt { x: 0, y: 10 },
            b: Pt { x: 30, y: 10 },
        }]))
        .unwrap();
        doc.apply(Command::AddLabel(Label {
            at: Pt { x: 10, y: 10 },
            text: "VIN".into(),
        }))
        .unwrap();
        let second = doc.parts().nth(1).unwrap().0;
        doc.apply(Command::Delete {
            items: vec![ItemId::Part(second)],
            with_wires: false,
        })
        .unwrap();

        let streamed = doc.save_to_bytes().unwrap();
        let expected =
            ron::ser::to_string_pretty(&doc.sheet_v3(), ron::ser::PrettyConfig::default()).unwrap();
        assert_eq!(streamed, expected.as_bytes());
    }

    #[test]
    fn empty_round_trip_and_writer_failure() {
        let doc = Doc::new();
        let mut bytes = Vec::new();
        doc.save(&mut bytes).unwrap();
        assert_eq!(Doc::load(bytes.as_slice()).unwrap(), doc);
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        assert_eq!(
            doc.save(Broken).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn part_label_offsets_apply_undo_redo_and_round_trip() {
        let mut doc = Doc::new();
        let def = Arc::new(resistor_def());
        let part_id = PartId(0);
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: def.symbol,
                at: Pt {
                    x: 10_000_000,
                    y: 20_000_000,
                },
                orient: Orient::IDENTITY,
                designator: "R1".into(),
                value: "10k".into(),
            },
            local_pins: def.local_pins.clone(),
            local_bounds: def.local_bounds,
            def: PlaceDef::Embed(def),
            params: Params::new(),
        })
        .unwrap();

        assert_eq!(doc.part_label_offset(part_id, TextField::Designator), None);
        assert_eq!(doc.part_label_offset(part_id, TextField::Value), None);

        // Non-part text field is refused without mutating the document.
        let rev_before = doc.revision();
        assert!(
            doc.apply(Command::SetPartLabelOffset {
                part: part_id,
                field: TextField::Label,
                offset: Some(Pt { x: 100, y: 200 }),
            })
            .is_err()
        );
        assert_eq!(doc.revision(), rev_before);

        let des_offset = Pt {
            x: 7_500_000,
            y: -3_000_000,
        };
        let val_offset = Pt {
            x: -6_000_000,
            y: 4_000_000,
        };
        doc.apply(Command::SetPartLabelOffset {
            part: part_id,
            field: TextField::Designator,
            offset: Some(des_offset),
        })
        .unwrap();
        doc.apply(Command::SetPartLabelOffset {
            part: part_id,
            field: TextField::Value,
            offset: Some(val_offset),
        })
        .unwrap();
        assert_eq!(
            doc.part_label_offset(part_id, TextField::Designator),
            Some(des_offset)
        );
        assert_eq!(
            doc.part_label_offset(part_id, TextField::Value),
            Some(val_offset)
        );

        // Save/load preserves manual label offsets.
        let mut bytes = Vec::new();
        doc.save(&mut bytes).unwrap();
        let loaded = Doc::load(bytes.as_slice()).unwrap();
        assert_eq!(
            loaded.part_label_offset(part_id, TextField::Designator),
            Some(des_offset)
        );
        assert_eq!(
            loaded.part_label_offset(part_id, TextField::Value),
            Some(val_offset)
        );

        // Undo and redo restore each field independently.
        assert!(doc.undo().unwrap().dirty.is_some());
        assert_eq!(
            doc.part_label_offset(part_id, TextField::Designator),
            Some(des_offset)
        );
        assert_eq!(doc.part_label_offset(part_id, TextField::Value), None);
        assert!(doc.redo().unwrap().dirty.is_some());
        assert_eq!(
            doc.part_label_offset(part_id, TextField::Value),
            Some(val_offset)
        );
    }

    /// Places one resistor with manual designator/value offsets and returns the doc and part id.
    fn doc_with_offset_part(des: Pt, val: Pt) -> (Doc, PartId) {
        let mut doc = Doc::new();
        let def = Arc::new(resistor_def());
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: def.symbol,
                at: Pt {
                    x: 10_160_000,
                    y: 20_320_000,
                },
                orient: Orient::IDENTITY,
                designator: "R1".into(),
                value: "10k".into(),
            },
            local_pins: def.local_pins.clone(),
            local_bounds: def.local_bounds,
            def: PlaceDef::Embed(def),
            params: Params::new(),
        })
        .unwrap();
        let part = PartId(0);
        for (field, off) in [(TextField::Designator, des), (TextField::Value, val)] {
            doc.apply(Command::SetPartLabelOffset {
                part,
                field,
                offset: Some(off),
            })
            .unwrap();
        }
        (doc, part)
    }

    /// Saved bytes without the revision counter, so undo/redo round trips compare content only.
    fn saved_content(doc: &Doc) -> String {
        let text = String::from_utf8(doc.save_to_bytes().unwrap()).unwrap();
        text.lines()
            .filter(|line| !line.trim_start().starts_with("revision:"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// K15: offsets beyond `MAX_PART_LABEL_OFFSET_NM` on either axis are refused and leave the
    /// document (revision, offsets, history) unchanged; the bound itself is accepted.
    #[test]
    fn k15_oversized_part_label_offset_is_refused_and_changes_nothing() {
        let max = crate::MAX_PART_LABEL_OFFSET_NM;
        let (mut doc, part) = doc_with_offset_part(Pt { x: 100, y: 200 }, Pt { x: -300, y: 400 });
        let before = doc.save_to_bytes().unwrap();
        let rev = doc.revision();
        for bad in [
            Pt { x: max + 1, y: 0 },
            Pt { x: 0, y: -max - 1 },
            Pt {
                x: i32::MAX,
                y: i32::MIN + 1,
            },
        ] {
            let err = doc
                .apply(Command::SetPartLabelOffset {
                    part,
                    field: TextField::Designator,
                    offset: Some(bad),
                })
                .unwrap_err();
            assert_eq!(err, CommandError::OutOfBounds);
            assert_eq!(doc.revision(), rev);
            assert_eq!(doc.save_to_bytes().unwrap(), before);
        }
        doc.apply(Command::SetPartLabelOffset {
            part,
            field: TextField::Designator,
            offset: Some(Pt { x: max, y: -max }),
        })
        .unwrap();
        assert_eq!(
            doc.part_label_offset(part, TextField::Designator),
            Some(Pt { x: max, y: -max })
        );
    }

    /// K15: a file whose stored offset exceeds the bound is refused at load, and a file at the
    /// bound round-trips.
    #[test]
    fn k15_load_refuses_oversized_part_label_offset() {
        let max = crate::MAX_PART_LABEL_OFFSET_NM;
        let (doc, part) = doc_with_offset_part(Pt { x: max, y: 0 }, Pt { x: 0, y: -max });
        let bytes = doc.save_to_bytes().unwrap();
        let loaded = Doc::load(bytes.as_slice()).unwrap();
        assert_eq!(
            loaded.part_label_offset(part, TextField::Designator),
            Some(Pt { x: max, y: 0 })
        );
        let text = String::from_utf8(bytes).unwrap();
        let needle = max.to_string();
        assert!(text.contains(&needle), "{text}");
        let bad = text.replacen(&needle, &(max + 1).to_string(), 1);
        let err = Doc::load(bad.as_bytes()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    /// K15, INV4: `Reorient` and `Transform` turn a manual offset with the part; undo restores
    /// it exactly and redo reapplies it, for every orientation, with and without a translation.
    #[test]
    fn k15_reorient_and_transform_turn_part_label_offsets_and_undo_restores_them() {
        let des = Pt {
            x: 7_620_000,
            y: -3_810_000,
        };
        let val = Pt {
            x: -5_080_000,
            y: 2_540_000,
        };
        let follow = crate::prefs::FollowPolicy::new(true, 10, false).unwrap();
        for by in Orient::ALL {
            for delta in [
                Pt::ZERO,
                Pt {
                    x: 2_540_000,
                    y: -5_080_000,
                },
            ] {
                if by == Orient::IDENTITY && delta == Pt::ZERO {
                    continue;
                }
                let (mut doc, part) = doc_with_offset_part(des, val);
                let original = saved_content(&doc);
                let command = if delta == Pt::ZERO {
                    Command::Reorient {
                        items: vec![ItemId::Part(part)],
                        pivot: Pt::ZERO,
                        by,
                        follow,
                    }
                } else {
                    Command::Transform {
                        items: vec![ItemId::Part(part)],
                        delta,
                        pivot: Pt::ZERO,
                        by,
                        follow,
                    }
                };
                doc.apply(command).unwrap();
                assert_eq!(
                    doc.part_label_offset(part, TextField::Designator),
                    Some(by.apply(des)),
                    "{by:?} {delta:?}"
                );
                assert_eq!(
                    doc.part_label_offset(part, TextField::Value),
                    Some(by.apply(val))
                );
                let redone = saved_content(&doc);
                doc.undo().unwrap();
                assert_eq!(
                    doc.part_label_offset(part, TextField::Designator),
                    Some(des)
                );
                assert_eq!(doc.part_label_offset(part, TextField::Value), Some(val));
                assert_eq!(saved_content(&doc), original, "{by:?} {delta:?}");
                doc.redo().unwrap();
                assert_eq!(saved_content(&doc), redone, "{by:?} {delta:?}");
            }
        }
    }

    /// K15: the dirty rect of `SetPartLabelOffset`, its undo and its redo covers the label's
    /// extent at the old and new positions, not just its top-left point.
    #[test]
    fn k15_set_part_label_offset_dirty_rect_covers_label_extent() {
        let (mut doc, part) = doc_with_offset_part(Pt { x: 0, y: 0 }, Pt { x: 0, y: 0 });
        let at = doc.part(part).unwrap().at;
        let far = Pt {
            x: 20_320_000,
            y: -10_160_000,
        };
        let text = doc.part(part).unwrap().designator.clone();
        let change = doc
            .apply(Command::SetPartLabelOffset {
                part,
                field: TextField::Designator,
                offset: Some(far),
            })
            .unwrap();
        let dirty = change.dirty.unwrap();
        let origin = at + far;
        let extent = crate::command::part_label_extent(origin, &text);
        assert!(extent.width() > 0 && extent.height() > 0);
        assert!(dirty.contains_rect(extent), "{dirty:?} vs {extent:?}");
        let old_extent = crate::command::part_label_extent(at, &text);
        assert!(
            dirty.contains_rect(old_extent),
            "{dirty:?} vs {old_extent:?}"
        );
        for change in [doc.undo().unwrap(), doc.redo().unwrap()] {
            let dirty = change.dirty.unwrap();
            assert!(dirty.contains_rect(extent) && dirty.contains_rect(old_extent));
        }
    }

    /// K15, INV4: copy/paste carries manual offsets (turned by `Clip::reoriented`), and undo then
    /// redo of the paste keeps them.
    #[test]
    fn k15_copy_paste_carries_part_label_offsets_through_reorient_undo_and_redo() {
        let des = Pt {
            x: 7_620_000,
            y: -3_810_000,
        };
        let val = Pt {
            x: -5_080_000,
            y: 2_540_000,
        };
        let (source, part) = doc_with_offset_part(des, val);
        let clip = source.copy(&[ItemId::Part(part)]);
        assert_eq!(clip.parts()[0].designator_offset, Some(des));
        assert_eq!(clip.parts()[0].value_offset, Some(val));
        for by in Orient::ALL {
            let turned = clip.reoriented(by);
            assert_eq!(turned.parts()[0].designator_offset, Some(by.apply(des)));
            assert_eq!(turned.parts()[0].value_offset, Some(by.apply(val)));
            let mut target = Doc::new();
            target
                .apply(Command::Paste {
                    clip: turned,
                    at: Pt {
                        x: 25_400_000,
                        y: 0,
                    },
                })
                .unwrap();
            let pasted = PartId(0);
            assert_eq!(
                target.part_label_offset(pasted, TextField::Designator),
                Some(by.apply(des))
            );
            assert_eq!(
                target.part_label_offset(pasted, TextField::Value),
                Some(by.apply(val))
            );
            let with_part = saved_content(&target);
            target.undo().unwrap();
            assert!(target.part(pasted).is_none());
            target.redo().unwrap();
            assert_eq!(saved_content(&target), with_part);
            assert_eq!(
                target.part_label_offset(pasted, TextField::Designator),
                Some(by.apply(des))
            );
        }
    }

    /// K15: pasting a clip whose offset is out of range is refused without changing the doc.
    #[test]
    fn k15_paste_refuses_oversized_part_label_offset() {
        let (source, part) = doc_with_offset_part(Pt { x: 1, y: 1 }, Pt { x: 2, y: 2 });
        let mut clip = source.copy(&[ItemId::Part(part)]);
        let mut bad = clip.parts()[0].clone();
        bad.value_offset = Some(Pt {
            x: crate::MAX_PART_LABEL_OFFSET_NM + 1,
            y: 0,
        });
        clip = crate::Clip::from_parts_for_test(vec![bad]);
        let mut target = Doc::new();
        let before = target.save_to_bytes().unwrap();
        assert_eq!(
            target
                .apply(Command::Paste { clip, at: Pt::ZERO })
                .unwrap_err(),
            CommandError::OutOfBounds
        );
        assert_eq!(target.save_to_bytes().unwrap(), before);
    }

    proptest! {
        #![proptest_config(crate::proptest_config(64))]
        /// Verifies that `DocExt::serialized_bytes` matches actual compact RON serialization
        /// byte-for-byte across arbitrary `Text`/`Bytes`, namespaces and item targets (`EK6`).
        #[test]
        fn ek6_compact_ron_bytes_matches_actual_serializer_len(
            ns_specs in prop::collection::vec(
                (
                    "[a-z]{2,8}\\.[a-z0-9-]{2,8}",
                    prop::option::of((any::<u32>(), any::<bool>(), prop::collection::vec(any::<u8>(), 0..96))),
                    prop::collection::vec((0u8..3, 0u32..500, any::<u32>(), any::<bool>(), prop::collection::vec(any::<u8>(), 0..96)), 0..5),
                ),
                1..6
            )
        ) {
            let mut ext = DocExt::default();
            let make_entry = |ver: u32, is_bytes: bool, raw: Vec<u8>| -> ExtEntry {
                let payload = if is_bytes {
                    ExtPayload::Bytes(raw.into())
                } else {
                    let s: String = raw.into_iter().map(|b| match b % 6 {
                        0 => '"',
                        1 => '\\',
                        2 => '\n',
                        3 => '\t',
                        4 => char::from(b'a' + (b % 26)),
                        _ => 'Ω',
                    }).collect();
                    ExtPayload::Text(s.into())
                };
                ExtEntry { schema_version: ver, payload }
            };
            for (ns_raw, doc_spec, item_specs) in ns_specs {
                let Ok(ns) = PluginNamespace::parse(&ns_raw) else {
                    continue;
                };
                if let Some((ver, is_bytes, raw)) = doc_spec {
                    ext.set_or_remove_doc(&ns, Some(make_entry(ver, is_bytes, raw)));
                }
                for (kind, id, ver, is_bytes, raw) in item_specs {
                    let item = match kind {
                        0 => ItemId::Part(PartId(id)),
                        1 => ItemId::Wire(WireId(id)),
                        _ => ItemId::Label(LabelId(id)),
                    };
                    ext.set_or_remove_item(&ns, item, Some(make_entry(ver, is_bytes, raw)));
                }
            }
            if !ext.is_empty() {
                let actual = ron::ser::to_string(&ExtMapRef(&ext)).unwrap();
                prop_assert_eq!(ext.serialized_bytes(), actual.len());
            } else {
                prop_assert_eq!(ext.serialized_bytes(), 0);
            }
        }
    }

    #[test]
    fn v5_global_labels_roundtrip_and_commands() {
        let mut doc = Doc::new();
        // Standalone global labels of all 5 shapes across orientations, plus one local label.
        let mut ids = Vec::new();
        for (i, &shape) in GlobalLabelShape::ALL.iter().enumerate() {
            let orient = Orient::ALL[i % Orient::ALL.len()];
            let change = doc
                .apply(Command::AddGlobalLabel {
                    at: Pt {
                        x: (i as i32) * GRID_NM,
                        y: 0,
                    },
                    text: format!("SIG_{i}").into(),
                    shape,
                    orient,
                })
                .unwrap();
            let ItemId::Label(id) = change.added[0] else {
                panic!("expected added label");
            };
            ids.push((id, shape, orient));
        }
        let local_change = doc
            .apply(Command::AddLabel(Label {
                at: Pt { x: 0, y: GRID_NM },
                text: "LOCAL_NET".into(),
            }))
            .unwrap();
        let ItemId::Label(local_id) = local_change.added[0] else {
            panic!("expected added local label");
        };

        assert!(doc.has_global_labels());
        for &(id, shape, orient) in &ids {
            assert_eq!(doc.label_kind(id), Some(LabelKind::global(shape, orient)));
        }
        assert_eq!(doc.label_kind(local_id), Some(LabelKind::Local));

        // Save emits v5 and round-trips identically (including out-of-order version field).
        let bytes = doc.save_to_bytes().unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(
            text.contains("version: 5"),
            "expected v5 header, got:\n{text}"
        );
        assert!(
            !text.contains("scale:"),
            "default 100% scale must be omitted in v5 RON:\n{text}"
        );
        let loaded = Doc::load(bytes.as_slice()).unwrap();
        assert_eq!(loaded, doc);

        // SetLabelKind, Reorient, Copy/Paste, and Undo/Redo preserve kind/shape/orient/scale.
        let (first_id, _, first_orient) = ids[0];
        let c = doc
            .apply(Command::Reorient {
                items: vec![ItemId::Label(first_id)],
                pivot: Pt::ZERO,
                by: Orient::ROT_90,
                follow: crate::prefs::WiringPrefs::default().follow_policy(false),
            })
            .unwrap();
        assert_eq!(c.modified_labels, vec![first_id]);
        assert_eq!(
            doc.label_kind(first_id),
            Some(LabelKind::global(
                GlobalLabelShape::Input,
                first_orient.then(Orient::ROT_90),
            ))
        );
        doc.undo().unwrap();
        assert_eq!(
            doc.label_kind(first_id),
            Some(LabelKind::global(GlobalLabelShape::Input, first_orient))
        );
        doc.redo().unwrap();

        // SetLabelKind toggles shape, scale, and local <-> global.
        let scaled = GlobalLabelScale::from_percent(150).unwrap();
        let set_c = doc
            .apply(Command::SetLabelKind {
                label: local_id,
                kind: LabelKind::Global {
                    shape: GlobalLabelShape::TriState,
                    orient: Orient::ROT_180,
                    scale: scaled,
                },
            })
            .unwrap();
        assert_eq!(set_c.modified_labels, vec![local_id]);
        assert_eq!(
            doc.label_kind(local_id),
            Some(LabelKind::Global {
                shape: GlobalLabelShape::TriState,
                orient: Orient::ROT_180,
                scale: scaled,
            })
        );

        // Non-default scale persists in v5 RON and round-trips losslessly.
        let scaled_bytes = doc.save_to_bytes().unwrap();
        let scaled_text = String::from_utf8(scaled_bytes.clone()).unwrap();
        assert!(
            scaled_text.contains("scale: 150"),
            "expected non-default scale in v5 RON:\n{scaled_text}"
        );
        let reloaded_scaled = Doc::load(scaled_bytes.as_slice()).unwrap();
        assert_eq!(reloaded_scaled, doc);

        // Copy & Paste preserves global label scale and rotates orientation on Clip::reoriented.
        let clip = doc.copy(&[ItemId::Label(local_id)]);
        let rotated_clip = clip.reoriented(Orient::ROT_90);
        let paste_c = doc
            .apply(Command::Paste {
                clip: rotated_clip,
                at: Pt {
                    x: 10 * GRID_NM,
                    y: 10 * GRID_NM,
                },
            })
            .unwrap();
        let ItemId::Label(pasted_id) = paste_c.added[0] else {
            panic!("expected pasted label");
        };
        assert_eq!(
            doc.label_kind(pasted_id),
            Some(LabelKind::Global {
                shape: GlobalLabelShape::TriState,
                orient: Orient::ROT_180.then(Orient::ROT_90),
                scale: scaled,
            })
        );

        // Legacy v5 without `scale` loads as 100% default scale.
        let legacy_v5 = r#"(version:5,revision:0,part_defs:[],parts:[],wires:[],labels:[Some((at:(0,0),text:"X",kind:Global(shape:input,orient:0)))])"#;
        let legacy_doc = Doc::load(legacy_v5.as_bytes()).unwrap();
        assert_eq!(
            legacy_doc.label_kind(LabelId(0)),
            Some(LabelKind::global(GlobalLabelShape::Input, Orient::IDENTITY))
        );

        // Invalid orient >= 8 or out-of-range scale in v5 is refused.
        let bad_v5 = r#"(version:5,revision:0,part_defs:[],parts:[],wires:[],labels:[Some((at:(0,0),text:"X",kind:Global(shape:input,orient:8)))])"#;
        assert_eq!(
            Doc::load(bad_v5.as_bytes()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        for bad_scale in [0, 49, 201, 1000] {
            let bad = format!(
                r#"(version:5,revision:0,part_defs:[],parts:[],wires:[],labels:[Some((at:(0,0),text:"X",kind:Global(shape:input,orient:0,scale:{bad_scale})))])"#
            );
            assert_eq!(
                Doc::load(bad.as_bytes()).unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "expected invalid scale {bad_scale} to be refused"
            );
        }

        // Combined v5 + plugin ext data round-trips losslessly, and deleting global labels while
        // ext data remains drops the save version to v4 (EQ3).
        let v5_bytes_now = doc.save_to_bytes().unwrap();
        let mut ext_doc = Doc::load(v5_bytes_now.as_slice()).unwrap();
        let ext_ns = crate::ext::PluginNamespace::parse("test.ns").unwrap();
        let ext_entry = crate::ext::ExtEntry {
            schema_version: 1,
            payload: crate::ext::ExtPayload::Text(Arc::from("kept")),
        };
        ext_doc
            .apply(Command::PluginPatch {
                namespace: ext_ns.clone(),
                label: Arc::from("test ext"),
                schematic_ops: Vec::new(),
                ext_ops: vec![crate::ext::ExtOp::SetDoc(ext_entry.clone())],
            })
            .unwrap();
        let v5_ext_bytes = ext_doc.save_to_bytes().unwrap();
        let v5_ext_text = String::from_utf8(v5_ext_bytes.clone()).unwrap();
        assert!(v5_ext_text.contains("version: 5"));
        let ext_reloaded = Doc::load(v5_ext_bytes.as_slice()).unwrap();
        assert_eq!(ext_reloaded.doc_ext(ext_ns.as_str()), Some(&ext_entry));
        assert!(ext_reloaded.has_global_labels());
        let all_ext_global: Vec<ItemId> = ext_doc
            .labels_with_kind()
            .filter_map(|(id, _, k)| k.is_global().then_some(ItemId::Label(id)))
            .collect();
        ext_doc
            .apply(Command::Delete {
                items: all_ext_global,
                with_wires: false,
            })
            .unwrap();
        let v4_text = String::from_utf8(ext_doc.save_to_bytes().unwrap()).unwrap();
        assert!(v4_text.contains("version: 4"));

        // Deleting all global labels (with empty ext) drops save version back to v3.
        let all_global: Vec<ItemId> = doc
            .labels_with_kind()
            .filter_map(|(id, _, k)| k.is_global().then_some(ItemId::Label(id)))
            .collect();
        doc.apply(Command::Delete {
            items: all_global,
            with_wires: false,
        })
        .unwrap();
        assert!(!doc.has_global_labels());
        let v3_text = String::from_utf8(doc.save_to_bytes().unwrap()).unwrap();
        assert!(v3_text.contains("version: 3"));
    }
}
