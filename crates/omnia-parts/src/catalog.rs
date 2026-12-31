//! Static built-in part catalog, mounted user libraries, lazy `PK5` resolution and deterministic
//! metadata search (`P1.4`, `P1.5`; `PB1`–`PB3`, `PD2`, `PD7`, `PD9`, `PD10`, `PD11`, `PINV2`,
//! `PINV10`).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use omnia_doc::{
    Command, Doc, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, FiniteF64,
    Orient, ParamKind, ParamValue, PinRole, PrimitiveKind, Pt, Rect, SupplyDecl, SymbolId,
    parse_value, part_def::validate,
};
use omnia_symbols::{SymbolDef, SymbolLibrary};

use crate::embed::{DefUpdateAvailable, PlaceError};

use crate::schema::{
    ParamKind as TomlParamKind, ParamLiteral, PartToml, PinRole as TomlPinRole,
    PrimitiveKind as TomlPrimitiveKind, SimToml, SupplyToml,
};
use crate::{ContentHash, LibraryError, LibrarySource, PackSummary, PartIdSlug, ResolvedPart};

/// Licence metadata for a resolved library part (`PD4`, `PK11`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseInfo {
    pub spdx: Arc<str>,
    pub source: Option<Arc<str>>,
}

/// Resolved, verified library part definition (plan section 10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartDef {
    pub source_id: Arc<str>,
    pub content_hash: ContentHash,
    pub tags: Vec<Arc<str>>,
    pub datasheet: Option<Arc<str>>,
    pub license: Option<LicenseInfo>,
    pub embedded: Arc<EmbeddedPartDef>,
}

/// Filter for metadata-only [`Catalog::search`] queries (`PB3`, `PINV2`).
///
/// An empty [`PartQuery::default()`] matches every part in the catalog.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartQuery {
    /// Case-insensitive text filter matched against `source_id`, `id`, `name`, `category`,
    /// `description`, and `tags`. Whitespace separates terms that must all match.
    pub text: Option<String>,
    /// Case-insensitive exact category filter (e.g. `"Passives"`, `"Op-Amps"`).
    pub category: Option<String>,
    /// Case-insensitive tag filter: every listed tag must be present on the part.
    pub tags: Vec<String>,
    /// Restrict results to parts targeting this built-in [`SymbolId`].
    pub symbol: Option<SymbolId>,
}

/// Simulation fidelity classification for a catalog part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SimClassification {
    /// Ideal built-in primitive or model validated against documented electrical specifications.
    Verified,
    /// Original behavioural macromodel reproducing core device functionality.
    Behavioural,
    /// Generic electrical approximation with documented limitations.
    Approximate,
    /// Symbol and pinout only; skipped by simulation.
    SchematicOnly,
}

impl SimClassification {
    pub const ALL: [Self; 4] = [
        Self::Verified,
        Self::Behavioural,
        Self::Approximate,
        Self::SchematicOnly,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Verified => "Verified",
            Self::Behavioural => "Behavioural",
            Self::Approximate => "Approximate",
            Self::SchematicOnly => "Schematic only",
        }
    }

    pub const fn is_simulatable(self) -> bool {
        !matches!(self, Self::SchematicOnly)
    }

    pub(crate) fn from_builtin(sim: BuiltinSimBinding, tags: &[&str]) -> Self {
        match sim {
            BuiltinSimBinding::None => Self::SchematicOnly,
            BuiltinSimBinding::Primitive { .. } => Self::Verified,
            BuiltinSimBinding::Model { .. } | BuiltinSimBinding::Subckt { .. } => {
                classify_by_tags(tags.iter().copied())
            }
        }
    }

    pub(crate) fn from_toml(sim: &SimToml, tags: &[Arc<str>]) -> Self {
        match sim {
            SimToml::None => Self::SchematicOnly,
            SimToml::Primitive { .. } => Self::Verified,
            SimToml::Model { .. } | SimToml::Subckt { .. } => {
                classify_by_tags(tags.iter().map(Arc::as_ref))
            }
        }
    }
}

fn classify_by_tags<'a>(tags: impl IntoIterator<Item = &'a str>) -> SimClassification {
    let mut behavioural = false;
    let mut verified = false;
    for tag in tags {
        if tag.eq_ignore_ascii_case("verified-model") {
            verified = true;
        } else if tag.eq_ignore_ascii_case("behavioural-model")
            || tag.eq_ignore_ascii_case("behavioral-model")
        {
            behavioural = true;
        }
    }
    if verified {
        SimClassification::Verified
    } else if behavioural {
        SimClassification::Behavioural
    } else {
        SimClassification::Approximate
    }
}

/// Lightweight metadata summary returned by [`Catalog::search`] without reading model files or
/// computing `PK5` hashes (`PB3`, `PD9`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartSummary {
    pub source_id: Arc<str>,
    pub id: PartIdSlug,
    pub name: Arc<str>,
    pub category: Arc<str>,
    pub description: Arc<str>,
    pub tags: Vec<Arc<str>>,
    pub symbol: Option<SymbolId>,
    pub symbol_name: Arc<str>,
    /// Simulation fidelity classification for UI badges and filtering.
    pub sim_classification: SimClassification,
    /// `true` for compiled built-ins, mounted `.opart` archives, and mounted pack entries whose
    /// first [`Catalog::resolve`] has completed and verified `PK5` (`PD9`).
    pub verified: bool,
}

/// Result of comparing a `(source_id, content_hash)` pair against a [`Catalog`] (`PD9`,
/// `PTC-hash-provenance`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProvenanceStatus {
    /// The catalog has an entry with the same `source_id` and identical verified `PK5` hash.
    UpToDate,
    /// The catalog has an entry with the same `source_id` whose verified `PK5` hash differs.
    UpdateAvailable { to: Arc<PartDef> },
    /// No entry with `source_id` exists in the catalog, but another verified entry carries the
    /// exact same `PK5` content hash under a different `source_id` (`PD9`).
    SameContentDifferentSource { library_source_id: Arc<str> },
    /// Neither `source_id` nor any verified entry with `content_hash` exists in the catalog.
    NotFound,
}

/// Static pin record generated by `cargo xtask parts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinPin {
    pub number: &'static str,
    pub name: &'static str,
    pub role: PinRole,
}

/// Static parameter kind generated by `cargo xtask parts`. Real bounds are stored as raw IEEE-754
/// bit patterns of validated [`FiniteF64`] values so the table stays `const` with exact fidelity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinParamKind {
    Real {
        unit: Option<&'static str>,
        min_bits: Option<u64>,
        max_bits: Option<u64>,
    },
    Int {
        min: Option<i64>,
        max: Option<i64>,
    },
    Bool,
    Enum(&'static [&'static str]),
    Text,
}

/// Static parameter default value generated by `cargo xtask parts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinParamValue {
    Real { raw: &'static str, value_bits: u64 },
    Int(i64),
    Bool(bool),
    Enum(&'static str),
    Text(&'static str),
}

/// Static parameter specification generated by `cargo xtask parts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinParamSpec {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: BuiltinParamKind,
    pub default: BuiltinParamValue,
    pub optional: bool,
}

/// Static supply declaration generated by `cargo xtask parts` (`PD5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinSupplyDecl {
    pub pos: u16,
    pub neg: u16,
    pub implicit_bits: Option<(u64, u64)>,
}

/// Static simulation binding generated by `cargo xtask parts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinSimBinding {
    None,
    Primitive {
        kind: PrimitiveKind,
        terminals: &'static [u16],
    },
    Model {
        spice_prefix: char,
        entry: &'static str,
        terminals: &'static [u16],
        spice: &'static str,
        supply: Option<BuiltinSupplyDecl>,
    },
    Subckt {
        entry: &'static str,
        terminals: &'static [u16],
        spice: &'static str,
        supply: Option<BuiltinSupplyDecl>,
    },
}

/// Static licence record generated by `cargo xtask parts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinLicense {
    pub spdx: &'static str,
    pub source: Option<&'static str>,
}

/// Static compiled built-in part record emitted into `generated.rs` by `cargo xtask parts` (`PD7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinPart {
    pub id: &'static str,
    pub source_id: &'static str,
    pub content_hash: [u8; 32],
    pub name: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    pub tags: &'static [&'static str],
    pub datasheet: Option<&'static str>,
    pub designator_prefix: &'static str,
    pub symbol: SymbolId,
    pub symbol_default: bool,
    pub local_pins: &'static [Pt],
    pub local_bounds: Rect,
    pub pins: &'static [BuiltinPin],
    pub params: &'static [BuiltinParamSpec],
    pub primary_param: Option<&'static str>,
    pub sim: BuiltinSimBinding,
    pub license: Option<BuiltinLicense>,
}

fn finite_from_bits(bits: u64) -> FiniteF64 {
    FiniteF64::new(f64::from_bits(bits)).expect("compiled builtin FiniteF64 must be finite")
}

impl BuiltinSupplyDecl {
    fn to_supply_decl(self) -> SupplyDecl {
        SupplyDecl {
            pos: self.pos,
            neg: self.neg,
            implicit: self
                .implicit_bits
                .map(|(pos, neg)| (finite_from_bits(pos), finite_from_bits(neg))),
        }
    }
}

impl BuiltinParamSpec {
    fn to_embedded(self) -> EmbeddedParamSpec {
        let kind = match self.kind {
            BuiltinParamKind::Real {
                unit,
                min_bits,
                max_bits,
            } => ParamKind::Real {
                unit: unit.map(Arc::from),
                min: min_bits.map(finite_from_bits),
                max: max_bits.map(finite_from_bits),
            },
            BuiltinParamKind::Int { min, max } => ParamKind::Int { min, max },
            BuiltinParamKind::Bool => ParamKind::Bool,
            BuiltinParamKind::Enum(variants) => {
                ParamKind::Enum(variants.iter().copied().map(Arc::from).collect())
            }
            BuiltinParamKind::Text => ParamKind::Text,
        };
        let default = match self.default {
            BuiltinParamValue::Real { raw, value_bits } => ParamValue::Real {
                raw: Arc::from(raw),
                value: finite_from_bits(value_bits),
            },
            BuiltinParamValue::Int(v) => ParamValue::Int(v),
            BuiltinParamValue::Bool(v) => ParamValue::Bool(v),
            BuiltinParamValue::Enum(v) => ParamValue::Enum(Arc::from(v)),
            BuiltinParamValue::Text(v) => ParamValue::Text(Arc::from(v)),
        };
        EmbeddedParamSpec {
            name: Arc::from(self.name),
            label: Arc::from(self.label),
            kind,
            default,
            optional: self.optional,
        }
    }
}

impl BuiltinPart {
    /// Materialises the full [`PartDef`] and its [`EmbeddedPartDef`] from static data.
    pub fn to_part_def(&self) -> PartDef {
        let source_id: Arc<str> = Arc::from(self.source_id);
        let sim = match self.sim {
            BuiltinSimBinding::None => EmbeddedSimBinding::None,
            BuiltinSimBinding::Primitive { kind, terminals } => EmbeddedSimBinding::Primitive {
                kind,
                terminals: terminals.to_vec(),
            },
            BuiltinSimBinding::Model {
                spice_prefix,
                entry,
                terminals,
                spice,
                supply,
            } => EmbeddedSimBinding::Model {
                spice_prefix,
                entry: Arc::from(entry),
                terminals: terminals.to_vec(),
                spice: Arc::from(spice),
                supply: supply.map(BuiltinSupplyDecl::to_supply_decl),
            },
            BuiltinSimBinding::Subckt {
                entry,
                terminals,
                spice,
                supply,
            } => EmbeddedSimBinding::Subckt {
                entry: Arc::from(entry),
                terminals: terminals.to_vec(),
                spice: Arc::from(spice),
                supply: supply.map(BuiltinSupplyDecl::to_supply_decl),
            },
        };
        let embedded = EmbeddedPartDef {
            source_id: source_id.clone(),
            content_hash: Some(self.content_hash),
            name: Arc::from(self.name),
            category: Arc::from(self.category),
            description: Arc::from(self.description),
            designator_prefix: Arc::from(self.designator_prefix),
            symbol: self.symbol,
            local_pins: self.local_pins.to_vec(),
            local_bounds: self.local_bounds,
            pins: self
                .pins
                .iter()
                .map(|pin| EmbeddedPin {
                    number: Arc::from(pin.number),
                    name: Arc::from(pin.name),
                    role: pin.role,
                })
                .collect(),
            params: self
                .params
                .iter()
                .copied()
                .map(BuiltinParamSpec::to_embedded)
                .collect(),
            primary_param: self.primary_param.map(Arc::from),
            sim,
        };
        PartDef {
            source_id,
            content_hash: ContentHash(self.content_hash),
            tags: self.tags.iter().copied().map(Arc::from).collect(),
            datasheet: self.datasheet.map(Arc::from),
            license: self.license.map(|lic| LicenseInfo {
                spdx: Arc::from(lic.spdx),
                source: lic.source.map(Arc::from),
            }),
            embedded: Arc::new(embedded),
        }
    }
}

#[derive(Debug)]
enum ResolveState {
    Unverified,
    Verified(Arc<PartDef>),
    HashMismatch {
        declared: ContentHash,
        computed: ContentHash,
    },
}

#[cfg(test)]
struct TestResolveHook(Mutex<Option<Box<dyn FnMut() + Send>>>);

#[cfg(test)]
impl std::fmt::Debug for TestResolveHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TestResolveHook(..)")
    }
}

#[derive(Debug)]
struct MountedEntry {
    source_id: Arc<str>,
    id: PartIdSlug,
    name: Arc<str>,
    category: Arc<str>,
    description: Arc<str>,
    tags: Vec<Arc<str>>,
    symbol: Option<SymbolId>,
    symbol_name: Arc<str>,
    source: Arc<LibrarySource>,
    part_path: String,
    part: PartToml,
    declared_hash: Option<ContentHash>,
    resolve_lock: Mutex<()>,
    state: RwLock<ResolveState>,
    #[cfg(test)]
    disk_resolves: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    before_lock_hook: TestResolveHook,
    #[cfg(test)]
    after_disk_resolve_hook: TestResolveHook,
}

impl MountedEntry {
    fn is_verified(&self) -> bool {
        matches!(
            *self.state.read().unwrap_or_else(|err| err.into_inner()),
            ResolveState::Verified(_)
        )
    }

    fn summary(&self) -> PartSummary {
        PartSummary {
            source_id: Arc::clone(&self.source_id),
            id: self.id.clone(),
            name: Arc::clone(&self.name),
            category: Arc::clone(&self.category),
            description: Arc::clone(&self.description),
            tags: self.tags.clone(),
            symbol: self.symbol,
            symbol_name: Arc::clone(&self.symbol_name),
            sim_classification: SimClassification::from_toml(&self.part.sim, &self.tags),
            verified: self.is_verified(),
        }
    }

    fn read_terminal(&self) -> Option<Result<Arc<PartDef>, LibraryError>> {
        let guard = self.state.read().unwrap_or_else(|err| err.into_inner());
        match &*guard {
            ResolveState::Verified(def) => Some(Ok(Arc::clone(def))),
            ResolveState::HashMismatch { declared, computed } => {
                Some(Err(LibraryError::HashMismatch {
                    source_id: self.source_id.to_string(),
                    declared: *declared,
                    computed: *computed,
                }))
            }
            ResolveState::Unverified => None,
        }
    }

    fn resolve(&self) -> Result<Arc<PartDef>, LibraryError> {
        if let Some(terminal) = self.read_terminal() {
            return terminal;
        }
        #[cfg(test)]
        if let Some(mut hook) = self
            .before_lock_hook
            .0
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take()
        {
            hook();
        }
        // Serialize first resolution per entry so concurrent callers cannot race on a mutable
        // directory model or overwrite a terminal Verified / HashMismatch state (PD9).
        let _flight = self
            .resolve_lock
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(terminal) = self.read_terminal() {
            return terminal;
        }

        let resolved = self
            .source
            .resolve_parsed_part(&self.part_path, self.part.clone())?;
        let def = Arc::new(build_part_def(&resolved, Arc::clone(&self.source_id))?);

        #[cfg(test)]
        {
            self.disk_resolves
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(mut hook) = self
                .after_disk_resolve_hook
                .0
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .take()
            {
                hook();
            }
        }

        let mut guard = self.state.write().unwrap_or_else(|err| err.into_inner());
        match &*guard {
            ResolveState::Verified(existing) => return Ok(Arc::clone(existing)),
            ResolveState::HashMismatch { declared, computed } => {
                return Err(LibraryError::HashMismatch {
                    source_id: self.source_id.to_string(),
                    declared: *declared,
                    computed: *computed,
                });
            }
            ResolveState::Unverified => {}
        }

        if let Some(declared) = self.declared_hash
            && declared != resolved.content_hash
        {
            *guard = ResolveState::HashMismatch {
                declared,
                computed: resolved.content_hash,
            };
            return Err(LibraryError::HashMismatch {
                source_id: self.source_id.to_string(),
                declared,
                computed: resolved.content_hash,
            });
        }

        *guard = ResolveState::Verified(Arc::clone(&def));
        Ok(def)
    }
}

/// Component library catalog holding static compiled built-ins plus mounted user `.opart`
/// archives, `.olib` packs and unpacked directories (`PB1`–`PB3`, `PD2`, `PD9`, `PINV2`,
/// `PINV10`).
#[derive(Debug, Clone)]
pub struct Catalog {
    builtins: &'static [BuiltinPart],
    mounted: BTreeMap<Arc<str>, Arc<MountedEntry>>,
}

impl Catalog {
    /// Returns the static built-in catalog compiled at build time (`PB1`, `PINV10`).
    ///
    /// Executes zero filesystem reads and parses zero TOML at runtime.
    #[inline]
    pub const fn builtin() -> Self {
        Self {
            builtins: crate::generated::BUILTINS,
            mounted: BTreeMap::new(),
        }
    }

    #[cfg(test)]
    pub(crate) const fn empty_for_test() -> Self {
        Self {
            builtins: &[],
            mounted: BTreeMap::new(),
        }
    }

    /// Static slice of all compiled built-in parts in deterministic `source_id` order.
    #[inline]
    pub const fn builtins(&self) -> &'static [BuiltinPart] {
        self.builtins
    }

    /// Total number of parts in the catalog (built-ins plus mounted user libraries).
    #[inline]
    pub fn len(&self) -> usize {
        self.builtins.len() + self.mounted.len()
    }

    /// Returns `true` if the catalog has no parts.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.builtins.is_empty() && self.mounted.is_empty()
    }

    /// Mounts a single-part `.opart` archive (`PD2`, `PB2`, `PTC-hostile-opart`).
    ///
    /// Enforces `PK3`, path and symlink rules, extracts and screens SPICE (`PK10`), computes
    /// `PK5`, and validates the resulting [`EmbeddedPartDef`] (`PD10`) before admitting the part
    /// under `source_id` `"custom:<id>"`. On error the catalog is left unchanged.
    pub fn mount_opart(&mut self, path: &Path) -> Result<PartIdSlug, LibraryError> {
        let source = Arc::new(LibrarySource::open_opart(path)?);
        let resolved = source.resolve_part("part.toml")?;
        let id = resolved.part.id.clone();
        let source_id: Arc<str> = Arc::from(format!("custom:{id}"));
        if self.mounted.contains_key(&source_id) {
            return Err(LibraryError::DuplicatePartId(source_id.to_string()));
        }
        let def = Arc::new(build_part_def(&resolved, Arc::clone(&source_id))?);
        let entry = build_mounted_entry(
            resolved.part,
            source_id.clone(),
            Some(def.embedded.symbol),
            source,
            "part.toml".to_owned(),
            None,
            ResolveState::Verified(def),
        );
        self.mounted.insert(source_id, Arc::new(entry));
        Ok(id)
    }

    /// Indexes and mounts a multi-part `.olib` ZIP archive (`PD2`, `PB3`, `PD9`).
    ///
    /// Indexing reads `manifest.toml` and `parts/<category>/<id>.toml` metadata only: model files
    /// are not opened and `PK5` hashes are not computed until first [`Self::resolve`]. Any
    /// manifest `[hashes]` entries are stored as unverified claims and checked lazily on resolve.
    /// On error the catalog is left unchanged.
    pub fn mount_olib(&mut self, path: &Path) -> Result<PackSummary, LibraryError> {
        let source = Arc::new(LibrarySource::open_olib(path)?);
        self.mount_pack(source)
    }

    /// Indexes and mounts an unpacked user library directory (`PD2`, `PB3`, `PD9`).
    ///
    /// Uses the same `manifest.toml` + `parts/<category>/<id>.toml` metadata-only index pipeline
    /// as [`Self::mount_olib`]. On error the catalog is left unchanged.
    pub fn mount_dir(&mut self, path: &Path) -> Result<PackSummary, LibraryError> {
        let source = Arc::new(LibrarySource::open_dir(path)?);
        self.mount_pack(source)
    }

    fn mount_pack(&mut self, source: Arc<LibrarySource>) -> Result<PackSummary, LibraryError> {
        let manifest = source.manifest()?;
        let symbols = SymbolLibrary::builtin();
        let mut staged: BTreeMap<Arc<str>, Arc<MountedEntry>> = BTreeMap::new();

        for path in source.paths().filter(|p| crate::container::part_path(p)) {
            let part = source.part(path)?;
            let source_id: Arc<str> = Arc::from(format!("{}/{}", manifest.id, part.id));
            if self.mounted.contains_key(&source_id) || staged.contains_key(&source_id) {
                return Err(LibraryError::DuplicatePartId(source_id.to_string()));
            }
            let declared_hash = manifest
                .hashes
                .get(&part.id)
                .and_then(|hex| ContentHash::from_hex(hex));
            let symbol = symbols.by_name(&part.symbol.builtin);
            let entry = build_mounted_entry(
                part,
                Arc::clone(&source_id),
                symbol,
                Arc::clone(&source),
                path.to_owned(),
                declared_hash,
                ResolveState::Unverified,
            );
            staged.insert(source_id, Arc::new(entry));
        }

        let part_count = staged.len();
        self.mounted.extend(staged);
        Ok(PackSummary {
            manifest,
            part_count,
        })
    }

    /// Searches built-in and mounted library metadata in deterministic order (`PINV2`, `PB3`).
    ///
    /// Reads indexed metadata only: never opens model files, never extracts SPICE and never
    /// computes `PK5` hashes. Order depends only on match tier, lowercase name, name and
    /// `source_id`, never on filesystem, ZIP entry or mount order.
    pub fn search(&self, query: &PartQuery) -> Vec<PartSummary> {
        let symbols = SymbolLibrary::builtin();
        let compiled = CompiledQuery::new(query);
        let mut matches: Vec<(u8, String, PartSummary)> = Vec::new();

        for builtin in self.builtins {
            let candidate = SearchCandidate {
                source_id: builtin.source_id,
                id: builtin.id,
                name: builtin.name,
                category: builtin.category,
                description: builtin.description,
                tags: builtin.tags,
                symbol: Some(builtin.symbol),
            };
            if let Some(rank) = match_metadata(&candidate, &compiled) {
                let symbol_name = symbols.get(builtin.symbol).name;
                let summary = PartSummary {
                    source_id: Arc::from(builtin.source_id),
                    id: builtin
                        .id
                        .parse()
                        .expect("compiled builtin id must be a valid PK2 slug"),
                    name: Arc::from(builtin.name),
                    category: Arc::from(builtin.category),
                    description: Arc::from(builtin.description),
                    tags: builtin.tags.iter().copied().map(Arc::from).collect(),
                    symbol: Some(builtin.symbol),
                    symbol_name: Arc::from(symbol_name),
                    sim_classification: SimClassification::from_builtin(builtin.sim, builtin.tags),
                    verified: true,
                };
                matches.push((rank, builtin.name.to_lowercase(), summary));
            }
        }

        for entry in self.mounted.values() {
            let tag_slices: Vec<&str> = entry.tags.iter().map(Arc::as_ref).collect();
            let candidate = SearchCandidate {
                source_id: &entry.source_id,
                id: entry.id.as_str(),
                name: &entry.name,
                category: &entry.category,
                description: &entry.description,
                tags: &tag_slices,
                symbol: entry.symbol,
            };
            if let Some(rank) = match_metadata(&candidate, &compiled) {
                let summary = entry.summary();
                matches.push((rank, entry.name.to_lowercase(), summary));
            }
        }

        matches.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.name.cmp(&b.2.name))
                .then_with(|| a.2.source_id.cmp(&b.2.source_id))
        });

        matches.into_iter().map(|(_, _, summary)| summary).collect()
    }

    /// Resolves a part by canonical `source_id` (`"omnia:<id>"`, `"custom:<id>"`, or
    /// `"<pack>/<id>"`), or by bare slug (matching a built-in first, then `"custom:<slug>"`).
    ///
    /// For mounted `.olib` and directory entries, the first call reads and extracts the SPICE
    /// model, validates the [`EmbeddedPartDef`] (`PD10`), computes `PK5` and checks any manifest
    /// hash claim (`PD9`). A mismatch returns [`LibraryError::HashMismatch`] and marks the entry
    /// unusable for subsequent calls.
    pub fn resolve(&self, source_id: &str) -> Result<Arc<PartDef>, LibraryError> {
        if let Some(entry) = self.builtins.iter().find(|e| e.source_id == source_id) {
            return Ok(Arc::new(entry.to_part_def()));
        }
        if let Some(entry) = self.mounted.get(source_id) {
            return entry.resolve();
        }
        if !source_id.contains([':', '/']) {
            if let Some(entry) = self.builtins.iter().find(|e| e.id == source_id) {
                return Ok(Arc::new(entry.to_part_def()));
            }
            let custom_key = format!("custom:{source_id}");
            if let Some(entry) = self.mounted.get(custom_key.as_str()) {
                return entry.resolve();
            }
        }
        Err(LibraryError::MissingEntry(source_id.to_owned()))
    }

    /// Compares a `(source_id, content_hash)` pair against this catalog using `PD9` rules.
    ///
    /// Pairs strictly by `source_id` first; only when `source_id` is absent does it look for an
    /// entry with identical verified `PK5` content under a different `source_id`, reporting
    /// [`ProvenanceStatus::SameContentDifferentSource`] (never an update) with the
    /// lexicographically lowest matching `source_id` (`PINV2`).
    pub fn check_provenance(
        &self,
        source_id: &str,
        content_hash: ContentHash,
    ) -> Result<ProvenanceStatus, LibraryError> {
        if let Some(entry) = self.builtins.iter().find(|e| e.source_id == source_id) {
            return Ok(if entry.content_hash == content_hash.0 {
                ProvenanceStatus::UpToDate
            } else {
                ProvenanceStatus::UpdateAvailable {
                    to: Arc::new(entry.to_part_def()),
                }
            });
        }
        if let Some(entry) = self.mounted.get(source_id) {
            let resolved = entry.resolve()?;
            return Ok(if resolved.content_hash == content_hash {
                ProvenanceStatus::UpToDate
            } else {
                ProvenanceStatus::UpdateAvailable { to: resolved }
            });
        }

        let mut best: Option<Arc<str>> = None;
        let mut consider = |candidate: Arc<str>| {
            if best.as_ref().is_none_or(|prev| candidate < *prev) {
                best = Some(candidate);
            }
        };

        for entry in self.builtins {
            if entry.content_hash == content_hash.0 {
                consider(Arc::from(entry.source_id));
            }
        }
        for entry in self.mounted.values() {
            if let Ok(resolved) = entry.resolve()
                && resolved.content_hash == content_hash
            {
                consider(Arc::clone(&resolved.source_id));
            }
        }

        Ok(match best {
            Some(library_source_id) => {
                ProvenanceStatus::SameContentDifferentSource { library_source_id }
            }
            None => ProvenanceStatus::NotFound,
        })
    }

    /// Returns the built-in default part definition for `symbol`, if one is declared (`PD11`).
    pub fn default_for_symbol(&self, symbol: SymbolId) -> Option<Arc<PartDef>> {
        self.builtins
            .iter()
            .find(|entry| entry.symbol == symbol && entry.symbol_default)
            .map(|entry| Arc::new(entry.to_part_def()))
    }

    /// Whether the built-in part `source_id` is the default of `symbol` (`PD11`); `None` when no
    /// built-in part of that id uses the symbol. Reads metadata only.
    pub fn is_symbol_default(&self, source_id: &str, symbol: SymbolId) -> Option<bool> {
        self.builtins
            .iter()
            .find(|entry| entry.source_id == source_id && entry.symbol == symbol)
            .map(|entry| entry.symbol_default)
    }

    /// Resolves `source_id` and returns its validated [`EmbeddedPartDef`] anchored to the built-in
    /// symbol's geometry via [`SymbolLibrary::try_get`] (`PD8`, `PD9`, `PD10`).
    pub fn to_embedded(&self, source_id: &str) -> Result<Arc<EmbeddedPartDef>, LibraryError> {
        let def = self.resolve(source_id)?;
        crate::embed::to_embedded(&def)
    }

    /// Builds a [`Command::PlacePart`] embedding the resolved definition for `source_id`
    /// (`PlaceDef::Embed`), setting `Part::value` from the definition's resolved primary parameter
    /// default (or empty when the definition declares no `primary_param`) (`PD8`, `PD10`).
    pub fn place_command(
        &self,
        source_id: &str,
        at: Pt,
        orient: Orient,
        designator: Arc<str>,
    ) -> Result<Command, LibraryError> {
        let embedded = self.to_embedded(source_id)?;
        match crate::embed::place_embedded(embedded, at, orient, designator, None) {
            Ok(cmd) => Ok(cmd),
            Err(PlaceError::Library(err)) => Err(err),
            Err(other) => unreachable!(
                "default placement of a validated EmbeddedPartDef cannot fail value parsing: {other}"
            ),
        }
    }

    /// Builds a [`Command::PlacePart`] embedding the resolved definition for `source_id` with an
    /// optional primary-parameter value override (`PD6`, `PD8`, `PK4`) or free-text rail name
    /// (`SD10`).
    ///
    /// `None` or `Some("")` uses the definition's default with empty `params` (for `rail`
    /// definitions, a preset display name derived from `dc`, such as `"+5V"` or `"-12V"`); a value
    /// equal to the default leaves `params` empty (`PD6`); an unparseable or out-of-range value
    /// returns [`PlaceError::InvalidValue`]; for `rail` definitions (`primary_param: None`), a
    /// non-empty printable value sets `Part::value` as the free-text rail node name while leaving
    /// `dc` as a separate typed parameter; a non-empty value for any other definition with no
    /// `primary_param` returns [`PlaceError::NoPrimaryParam`].
    pub fn place_command_with_value(
        &self,
        source_id: &str,
        at: Pt,
        orient: Orient,
        designator: Arc<str>,
        value: Option<&str>,
    ) -> Result<Command, PlaceError> {
        let embedded = self.to_embedded(source_id)?;
        crate::embed::place_embedded(embedded, at, orient, designator, value)
    }

    /// Builds a [`Command::PlacePart`] for `symbol`, embedding its built-in default definition if
    /// one exists (`PD11`) or falling back to `PlaceDef::Unmodelled` otherwise (`XD3`).
    ///
    /// When a default definition exists, `value` becomes the primary-parameter override in
    /// `PlacePart::params` (or, for `rail` definitions with no `primary_param`, the free-text rail
    /// name on `Part::value` per `SD10`, defaulting to the preset rail name such as `"+5V"` or
    /// `"-12V"` while keeping `dc` separate): `None` or `Some("")` uses the default with empty
    /// `params`; a value equal to the default produces empty `params` (`PD6`); an invalid value
    /// returns [`PlaceError::InvalidValue`]; a non-empty value when a non-rail default definition
    /// has no `primary_param` (such as `ground` or `opamp-generic`) returns
    /// [`PlaceError::NoPrimaryParam`]. When no default definition exists, `value` is kept as
    /// legacy display text on `Part::value`.
    pub fn place_symbol(
        &self,
        symbol: SymbolId,
        at: Pt,
        orient: Orient,
        designator: Arc<str>,
        value: Option<&str>,
    ) -> Result<Command, PlaceError> {
        let symbols = SymbolLibrary::builtin();
        let sym = symbols
            .try_get(symbol)
            .ok_or(PlaceError::UnknownSymbol(symbol))?;
        match self.default_for_symbol(symbol) {
            Some(part_def) => {
                let embedded = crate::embed::to_embedded(&part_def)?;
                crate::embed::place_embedded(embedded, at, orient, designator, value)
            }
            None => Ok(crate::embed::place_unmodelled(
                sym, at, orient, designator, value,
            )),
        }
    }

    /// Compares every referenced embedded definition in `doc` against this catalog and the
    /// built-in symbol library (`PD8`, `PD9`, `PINV2`).
    ///
    /// Uses [`SymbolLibrary::try_get`] so out-of-range symbol ids are reported as
    /// [`DefUpdateAvailable::UnknownSymbol`] and never panic. Results are emitted in deterministic
    /// ascending [`omnia_doc::PartDefId`] order.
    pub fn diff_embedded(&self, doc: &Doc) -> Vec<DefUpdateAvailable> {
        crate::embed::diff_embedded_doc(self, doc)
    }

    /// Looks up a catalog entry strictly by canonical `source_id` without bare-slug fallback.
    pub(crate) fn resolve_exact_source(
        &self,
        source_id: &str,
    ) -> Option<Result<Arc<PartDef>, LibraryError>> {
        if let Some(entry) = self.builtins.iter().find(|e| e.source_id == source_id) {
            return Some(Ok(Arc::new(entry.to_part_def())));
        }
        self.mounted.get(source_id).map(|entry| entry.resolve())
    }

    /// Finds the verified catalog entry with the lexicographically lowest `source_id` whose `PK5`
    /// hash equals `content_hash` (`PD9`, `PINV2`).
    pub(crate) fn find_by_content_hash(&self, content_hash: ContentHash) -> Option<Arc<PartDef>> {
        let mut best: Option<Arc<PartDef>> = None;
        let mut consider = |candidate: Arc<PartDef>| {
            if best
                .as_ref()
                .is_none_or(|prev| candidate.source_id < prev.source_id)
            {
                best = Some(candidate);
            }
        };

        for entry in self.builtins {
            if entry.content_hash == content_hash.0 {
                consider(Arc::new(entry.to_part_def()));
            }
        }
        for entry in self.mounted.values() {
            if let Ok(resolved) = entry.resolve()
                && resolved.content_hash == content_hash
            {
                consider(resolved);
            }
        }
        best
    }
}

fn build_mounted_entry(
    part: PartToml,
    source_id: Arc<str>,
    symbol: Option<SymbolId>,
    source: Arc<LibrarySource>,
    part_path: String,
    declared_hash: Option<ContentHash>,
    state: ResolveState,
) -> MountedEntry {
    MountedEntry {
        source_id,
        id: part.id.clone(),
        name: Arc::from(part.name.as_str()),
        category: Arc::from(part.category.as_str()),
        description: Arc::from(part.description.as_str()),
        tags: part.tags.iter().map(|t| Arc::from(t.as_str())).collect(),
        symbol,
        symbol_name: Arc::from(part.symbol.builtin.as_str()),
        source,
        part_path,
        part,
        declared_hash,
        resolve_lock: Mutex::new(()),
        state: RwLock::new(state),
        #[cfg(test)]
        disk_resolves: std::sync::atomic::AtomicUsize::new(0),
        #[cfg(test)]
        before_lock_hook: TestResolveHook(Mutex::new(None)),
        #[cfg(test)]
        after_disk_resolve_hook: TestResolveHook(Mutex::new(None)),
    }
}

struct SearchCandidate<'a> {
    source_id: &'a str,
    id: &'a str,
    name: &'a str,
    category: &'a str,
    description: &'a str,
    tags: &'a [&'a str],
    symbol: Option<SymbolId>,
}

struct CompiledQuery {
    symbol: Option<SymbolId>,
    category: Option<String>,
    tags: Vec<String>,
    full_text: Option<String>,
    terms: Vec<String>,
}

impl CompiledQuery {
    fn new(query: &PartQuery) -> Self {
        let full_text = query
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let terms = full_text
            .as_deref()
            .map(|t| t.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default();
        Self {
            symbol: query.symbol,
            category: query
                .category
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_lowercase),
            tags: query
                .tags
                .iter()
                .map(String::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_lowercase)
                .collect(),
            full_text,
            terms,
        }
    }
}

fn match_metadata(candidate: &SearchCandidate<'_>, query: &CompiledQuery) -> Option<u8> {
    if let Some(wanted_sym) = query.symbol
        && candidate.symbol != Some(wanted_sym)
    {
        return None;
    }
    let cat_l = if query.category.is_some() || query.full_text.is_some() {
        Some(candidate.category.to_lowercase())
    } else {
        None
    };
    if let Some(wanted_cat) = query.category.as_deref()
        && cat_l.as_deref() != Some(wanted_cat)
    {
        return None;
    }
    let tags_l: Option<Vec<String>> = if !query.tags.is_empty() || query.full_text.is_some() {
        Some(candidate.tags.iter().map(|t| t.to_lowercase()).collect())
    } else {
        None
    };
    if let Some(ref tags_l) = tags_l {
        for wanted_tag in &query.tags {
            if !tags_l.iter().any(|tag| tag == wanted_tag) {
                return None;
            }
        }
    }

    let Some(full) = query.full_text.as_deref() else {
        return Some(0);
    };

    let source_l = candidate.source_id.to_lowercase();
    let id_l = candidate.id.to_lowercase();
    let name_l = candidate.name.to_lowercase();
    let cat_l = cat_l.as_deref().unwrap_or("");
    let desc_l = candidate.description.to_lowercase();
    let tags_l = tags_l.as_deref().unwrap_or(&[]);

    for term in &query.terms {
        let matched = source_l.contains(term.as_str())
            || id_l.contains(term.as_str())
            || name_l.contains(term.as_str())
            || cat_l.contains(term.as_str())
            || desc_l.contains(term.as_str())
            || tags_l.iter().any(|t| t.contains(term.as_str()));
        if !matched {
            return None;
        }
    }

    let rank = if id_l == full || source_l == full || name_l == full {
        0
    } else if id_l.starts_with(full) || name_l.starts_with(full) {
        1
    } else if query.terms.iter().all(|t| {
        id_l.contains(t.as_str())
            || name_l.contains(t.as_str())
            || tags_l.iter().any(|tag| tag.contains(t.as_str()))
    }) {
        2
    } else {
        3
    };
    Some(rank)
}

fn build_part_def(resolved: &ResolvedPart, source_id: Arc<str>) -> Result<PartDef, LibraryError> {
    let part = &resolved.part;
    let symbols = SymbolLibrary::builtin();
    let symbol_id = symbols
        .by_name(&part.symbol.builtin)
        .ok_or_else(|| LibraryError::UnknownSymbol(part.symbol.builtin.clone()))?;
    let sym_def: &SymbolDef = symbols.get(symbol_id);

    if sym_def.pins.len() != part.pins.len() {
        return Err(LibraryError::PinMismatch(part.symbol.builtin.clone()));
    }
    let mut pins = Vec::with_capacity(sym_def.pins.len());
    let mut index_by_number: BTreeMap<&str, u16> = BTreeMap::new();
    for (idx, sym_pin) in sym_def.pins.iter().enumerate() {
        let decl = part
            .pins
            .iter()
            .find(|decl| decl.number == sym_pin.number)
            .ok_or_else(|| LibraryError::PinMismatch(part.symbol.builtin.clone()))?;
        let idx_u16 = u16::try_from(idx)
            .map_err(|_| LibraryError::PinMismatch(part.symbol.builtin.clone()))?;
        index_by_number.insert(sym_pin.number, idx_u16);
        pins.push(EmbeddedPin {
            number: Arc::from(sym_pin.number),
            name: Arc::from(decl.name.as_str()),
            role: convert_pin_role(decl.role),
        });
    }

    let params = convert_params(part)?;
    let sim = convert_sim(resolved, &index_by_number)?;
    let embedded = EmbeddedPartDef {
        source_id: Arc::clone(&source_id),
        content_hash: Some(resolved.content_hash.0),
        name: Arc::from(part.name.as_str()),
        category: Arc::from(part.category.as_str()),
        description: Arc::from(part.description.as_str()),
        designator_prefix: Arc::from(part.designator_prefix.as_deref().unwrap_or("")),
        symbol: symbol_id,
        local_pins: sym_def.pins.iter().map(|p| p.at).collect(),
        local_bounds: sym_def.bounds,
        pins,
        params,
        primary_param: part.primary_param.as_deref().map(Arc::from),
        sim,
    };
    validate(&embedded).map_err(LibraryError::InvalidDef)?;

    Ok(PartDef {
        source_id,
        content_hash: resolved.content_hash,
        tags: part.tags.iter().map(|t| Arc::from(t.as_str())).collect(),
        datasheet: part.datasheet.as_deref().map(Arc::from),
        license: part.license.as_ref().map(|lic| LicenseInfo {
            spdx: Arc::from(lic.spdx.as_str()),
            source: lic.source.as_deref().map(Arc::from),
        }),
        embedded: Arc::new(embedded),
    })
}

fn convert_pin_role(role: TomlPinRole) -> PinRole {
    match role {
        TomlPinRole::Passive => PinRole::Passive,
        TomlPinRole::Input => PinRole::Input,
        TomlPinRole::Output => PinRole::Output,
        TomlPinRole::Bidir => PinRole::Bidir,
        TomlPinRole::Power => PinRole::Power,
        TomlPinRole::Ground => PinRole::Ground,
        TomlPinRole::NoConnect => PinRole::NoConnect,
    }
}

fn convert_primitive(kind: TomlPrimitiveKind) -> PrimitiveKind {
    match kind {
        TomlPrimitiveKind::Resistor => PrimitiveKind::Resistor,
        TomlPrimitiveKind::Capacitor => PrimitiveKind::Capacitor,
        TomlPrimitiveKind::Inductor => PrimitiveKind::Inductor,
        TomlPrimitiveKind::Potentiometer => PrimitiveKind::Potentiometer,
        TomlPrimitiveKind::VSource => PrimitiveKind::VSource,
        TomlPrimitiveKind::ISource => PrimitiveKind::ISource,
        TomlPrimitiveKind::Vcvs => PrimitiveKind::Vcvs,
        TomlPrimitiveKind::Cccs => PrimitiveKind::Cccs,
        TomlPrimitiveKind::Vccs => PrimitiveKind::Vccs,
        TomlPrimitiveKind::Ccvs => PrimitiveKind::Ccvs,
        TomlPrimitiveKind::Ground => PrimitiveKind::Ground,
        TomlPrimitiveKind::Switch => PrimitiveKind::Switch,
        TomlPrimitiveKind::Rail => PrimitiveKind::Rail,
    }
}

fn convert_params(part: &PartToml) -> Result<Vec<EmbeddedParamSpec>, LibraryError> {
    let mut out = Vec::with_capacity(part.params.len());
    for (name, param) in &part.params {
        let label = param.label.as_deref().unwrap_or(name.as_str());
        let invalid = |reason: String| LibraryError::Schema {
            path: part.id.to_string(),
            error: crate::schema::SchemaError::InvalidField {
                field: format!("params.{name}"),
                reason,
            },
        };
        let (kind, default) = match param.kind {
            TomlParamKind::Real => {
                let unit = param.unit.as_deref();
                let parse_lit = |lit: &ParamLiteral| -> Result<(String, FiniteF64), LibraryError> {
                    let ParamLiteral::String(raw) = lit else {
                        return Err(invalid("expected string literal for real".to_owned()));
                    };
                    let val = parse_value(raw, unit).map_err(|e| invalid(e.to_string()))?;
                    Ok((raw.clone(), val))
                };
                let (default_raw, default_val) = parse_lit(&param.default)?;
                let min = param
                    .min
                    .as_ref()
                    .map(|lit| parse_lit(lit).map(|(_, v)| v))
                    .transpose()?;
                let max = param
                    .max
                    .as_ref()
                    .map(|lit| parse_lit(lit).map(|(_, v)| v))
                    .transpose()?;
                (
                    ParamKind::Real {
                        unit: unit.map(Arc::from),
                        min,
                        max,
                    },
                    ParamValue::Real {
                        raw: Arc::from(default_raw),
                        value: default_val,
                    },
                )
            }
            TomlParamKind::Int => {
                let as_int = |lit: &ParamLiteral| -> Result<i64, LibraryError> {
                    match lit {
                        ParamLiteral::Int(v) => Ok(*v),
                        _ => Err(invalid("expected integer literal".to_owned())),
                    }
                };
                let default = ParamValue::Int(as_int(&param.default)?);
                let min = param.min.as_ref().map(as_int).transpose()?;
                let max = param.max.as_ref().map(as_int).transpose()?;
                (ParamKind::Int { min, max }, default)
            }
            TomlParamKind::Bool => {
                let ParamLiteral::Bool(v) = param.default else {
                    return Err(invalid("expected boolean literal".to_owned()));
                };
                (ParamKind::Bool, ParamValue::Bool(v))
            }
            TomlParamKind::Enum => {
                let ParamLiteral::String(default_raw) = &param.default else {
                    return Err(invalid("expected string literal for enum".to_owned()));
                };
                let variants = param
                    .variants
                    .as_ref()
                    .ok_or_else(|| invalid("missing enum variants".to_owned()))?
                    .iter()
                    .map(|v| Arc::from(v.as_str()))
                    .collect();
                (
                    ParamKind::Enum(variants),
                    ParamValue::Enum(Arc::from(default_raw.as_str())),
                )
            }
            TomlParamKind::Text => {
                let ParamLiteral::String(default_raw) = &param.default else {
                    return Err(invalid("expected string literal for text".to_owned()));
                };
                (
                    ParamKind::Text,
                    ParamValue::Text(Arc::from(default_raw.as_str())),
                )
            }
        };
        out.push(EmbeddedParamSpec {
            name: Arc::from(name.as_str()),
            label: Arc::from(label),
            kind,
            default,
            optional: param.optional,
        });
    }
    Ok(out)
}

fn convert_sim(
    resolved: &ResolvedPart,
    index_by_number: &BTreeMap<&str, u16>,
) -> Result<EmbeddedSimBinding, LibraryError> {
    let part = &resolved.part;
    let map_terminals = |pins: &[String]| -> Result<Vec<u16>, LibraryError> {
        pins.iter()
            .map(|num| {
                index_by_number
                    .get(num.as_str())
                    .copied()
                    .ok_or_else(|| LibraryError::PinMismatch(part.symbol.builtin.clone()))
            })
            .collect()
    };
    let map_supply = |supply: &Option<SupplyToml>| -> Result<Option<SupplyDecl>, LibraryError> {
        let Some(supply) = supply else {
            return Ok(None);
        };
        let pos = index_by_number
            .get(supply.pins[0].as_str())
            .copied()
            .ok_or_else(|| LibraryError::PinMismatch(part.symbol.builtin.clone()))?;
        let neg = index_by_number
            .get(supply.pins[1].as_str())
            .copied()
            .ok_or_else(|| LibraryError::PinMismatch(part.symbol.builtin.clone()))?;
        let implicit = supply
            .implicit_volts()
            .map_err(|error| LibraryError::Schema {
                path: part.id.to_string(),
                error,
            })?
            .map(|[p, n]| (p, n));
        Ok(Some(SupplyDecl { pos, neg, implicit }))
    };

    match &part.sim {
        SimToml::None => Ok(EmbeddedSimBinding::None),
        SimToml::Primitive { primitive, pins } => Ok(EmbeddedSimBinding::Primitive {
            kind: convert_primitive(*primitive),
            terminals: map_terminals(pins)?,
        }),
        SimToml::Model {
            spice_prefix,
            entry,
            pins,
            supply,
            ..
        } => {
            let spice = resolved
                .spice
                .as_ref()
                .ok_or_else(|| LibraryError::MissingEntry(entry.clone()))?;
            Ok(EmbeddedSimBinding::Model {
                spice_prefix: *spice_prefix,
                entry: Arc::from(entry.as_str()),
                terminals: map_terminals(pins)?,
                spice: Arc::from(spice.text.as_str()),
                supply: map_supply(supply)?,
            })
        }
        SimToml::Subckt {
            entry,
            pins,
            supply,
            ..
        } => {
            let spice = resolved
                .spice
                .as_ref()
                .ok_or_else(|| LibraryError::MissingEntry(entry.clone()))?;
            Ok(EmbeddedSimBinding::Subckt {
                entry: Arc::from(entry.as_str()),
                terminals: map_terminals(pins)?,
                spice: Arc::from(spice.text.as_str()),
                supply: map_supply(supply)?,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use omnia_doc::{EmbeddedSimBinding, FiniteF64, PlaceDef, SupplyDecl, part_def::validate};
    use omnia_symbols::SymbolLibrary;

    use super::*;
    use crate::LibrarySource;

    /// `PINV10` / `PB1`: `Catalog::builtin()` is `const` and uses only static tables, doing zero
    /// filesystem I/O and zero TOML parsing at runtime.
    const STATIC_BUILTIN: Catalog = Catalog::builtin();

    #[test]
    fn ptc_builtin_load_pinv3_pinv10_pinv11() {
        let catalog = STATIC_BUILTIN;
        assert_eq!(
            catalog.len(),
            550,
            "30 originals, 26 LibrePCB variants and 494 CC0 parts from the generator"
        );
        let symbols = SymbolLibrary::builtin();

        // Every compiled built-in validates against omnia-doc PD10, matches omnia-symbols pins
        // (PINV3), and maps terminals bijectively (PINV11).
        let mut defaults_by_symbol: BTreeMap<SymbolId, Vec<&'static str>> = BTreeMap::new();
        for entry in catalog.builtins() {
            let def = catalog
                .resolve(entry.source_id)
                .expect("resolve by source_id");
            let by_slug = catalog.resolve(entry.id).expect("resolve by slug");
            assert_eq!(def, by_slug);
            assert_eq!(def.embedded.content_hash, Some(def.content_hash.0));

            let sym = symbols
                .try_get(def.embedded.symbol)
                .expect("valid built-in SymbolId");
            assert_eq!(def.embedded.local_bounds, sym.bounds);
            assert_eq!(def.embedded.pins.len(), sym.pins.len(), "PINV3 pin count");
            for (idx, (emb_pin, sym_pin)) in
                def.embedded.pins.iter().zip(sym.pins.iter()).enumerate()
            {
                assert_eq!(
                    &*emb_pin.number, sym_pin.number,
                    "PINV3 stored-pin-index order for {} pin {idx}",
                    entry.id
                );
                assert_eq!(def.embedded.local_pins[idx], sym_pin.at);
            }

            validate(&def.embedded).unwrap_or_else(|err| {
                panic!("built-in {} failed PD10 validate: {err}", entry.id);
            });

            if entry.symbol_default {
                defaults_by_symbol
                    .entry(entry.symbol)
                    .or_default()
                    .push(entry.id);
            }
        }

        // PTC-builtin-load: query resistor, diode-signal, opamp-generic.
        let resistor = catalog.resolve("resistor").expect("resistor present");
        assert_eq!(&*resistor.source_id, "omnia:resistor");
        assert!(
            resistor.embedded.sim.spice().is_none(),
            "PINV6: resistor primitive embeds no SPICE text"
        );
        assert_eq!(
            resistor.embedded.primary_param.as_deref(),
            Some("resistance")
        );

        let diode = catalog
            .resolve("diode-signal")
            .expect("diode-signal present");
        assert_eq!(&*diode.source_id, "omnia:diode-signal");
        assert!(matches!(
            diode.embedded.sim,
            EmbeddedSimBinding::Model {
                spice_prefix: 'D',
                ..
            }
        ));
        assert!(diode.embedded.sim.spice().is_some());

        let opamp = catalog
            .resolve("opamp-generic")
            .expect("opamp-generic present");
        assert_eq!(&*opamp.source_id, "omnia:opamp-generic");
        let opamp_sym = symbols.get(opamp.embedded.symbol);
        let idx_8 = opamp_sym
            .pins
            .iter()
            .position(|p| p.number == "8")
            .expect("opamp pin 8") as u16;
        let idx_4 = opamp_sym
            .pins
            .iter()
            .position(|p| p.number == "4")
            .expect("opamp pin 4") as u16;
        assert_eq!(
            opamp.embedded.sim.supply(),
            Some(&SupplyDecl {
                pos: idx_8,
                neg: idx_4,
                implicit: Some((
                    FiniteF64::new(15.0).unwrap(),
                    FiniteF64::new(-15.0).unwrap()
                )),
            }),
            "opamp-generic carries SupplyDecl with pins 8/4 and +/-15 V implicit fallback"
        );

        // PD11 / PTC-builtin-load / S1.1 / S3.6: each symbol default is the only default for its symbol.
        let expected_defaults = [
            ("Capacitor-IEEE-NonPolarized", "capacitor"),
            ("Diode-COM-Standard", "diode-signal"),
            ("Ground-COM-General", "ground"),
            ("IC-COM-OpAmp", "opamp-generic"),
            ("Resistor-IEEE-Potentiometer", "potentiometer"),
            ("Resistor-IEEE-Standard", "resistor"),
            ("Source-COM-AC", "vsource-ac"),
            ("Source-COM-DC", "vsource-dc"),
            ("Inductor-COM-Air", "inductor"),
            ("Source-COM-Square", "vsource-pulse"),
            ("Source-COM-Current", "isource-dc"),
            ("Source-Omnia-VCVS", "vcvs"),
            ("Source-Omnia-VCCS", "vccs"),
            ("Transistor-COM-BJT-NPN", "bjt-npn-gp"),
            ("Transistor-COM-BJT-PNP", "bjt-pnp-gp"),
            ("Transistor-COM-MOSFET-N-Enhancement", "mosfet-nmos-enh"),
            ("Transistor-COM-MOSFET-P-Enhancement", "mosfet-pmos-enh"),
            ("Power-Omnia-RailPos", "rail-pos-5v"),
            ("Power-Omnia-RailNeg", "rail-neg-12v"),
            ("Instrument-Omnia-XSC", "oscilloscope"),
            ("Instrument-Omnia-XMM", "multimeter"),
            ("Instrument-Omnia-XBP", "bode-plotter"),
            ("Optocoupler-Omnia-NPN", "optocoupler-npn"),
            ("Diode-COM-Shottky", "1n5819"),
            ("Diode-COM-Zener", "bzx55c5v1"),
            ("Diode-COM-LED", "led-red-5mm"),
            ("Diode-COM-Photodiode", "bpw34"),
            ("Diode-COM-Varicap", "bb910"),
            ("Capacitor-IEEE-Polarized", "cap-elec-10u"),
            ("Fuse-IEC", "fuse-1a"),
            ("Miscellaneous-COM-Crystal_Oscillator", "xtal-16mhz"),
            ("Resistor-IEEE-Thermistor", "ntc-10k-b3950"),
            ("Resistor-IEEE-Photoresistor", "ldr-gl5528"),
            ("Resistor-IEEE-Varistor", "mov-14d471k"),
            ("Inductor-COM-Ferrite-Bead", "ferrite-120r"),
            ("Transistor-Omnia-JFET-N", "j201"),
            ("Transistor-Omnia-JFET-P", "j174"),
            ("Transistor-COM-Darlington-NPN", "tip120"),
            ("Transistor-COM-Darlington-PNP", "tip125"),
            ("Transistor-COM-Phototransitor", "bpw77nb"),
            ("IC-Omnia-Comparator", "lm393"),
            ("IC-COM-Logic-AND", "74hc08"),
            ("IC-COM-Logic-OR", "74hc32"),
            ("IC-COM-Logic-NAND", "74hc00"),
            ("IC-COM-Logic-NOR", "74hc02"),
            ("IC-COM-Logic-XOR", "74hc86"),
            ("IC-COM-Logic-XNOR", "74hc266"),
            ("IC-COM-Logic-Inverter", "74hc04"),
            ("IC-COM-Logic-Buffer", "74hc34"),
            ("IC-COM-Schmitt-Inverted", "74hc14"),
            ("IC-COM-Schmitt", "sn74lvc1g17"),
            ("IC-COM-FlipFlop-ClockedD", "74hc74"),
            ("Switch-COM-SPST", "sw-spst-closed"),
            ("Switch-COM-SPDT", "sw-spdt-a"),
            ("Switch-COM-Pushbutton-NO", "sw-tact-no"),
            ("Switch-COM-Pushbutton-NC", "sw-tact-nc"),
            ("Relay-IEEE-SPST-NO", "relay-spst-5v"),
            ("Relay-IEEE-SPDT", "srd-05vdc-sl-c"),
            ("Transformer-COM-Standard", "xfmr-1-1"),
            ("Transformer-COM-Center", "xfmr-ct-10-1"),
            ("Source-COM-Battery-Single", "batt-aa-1v5"),
            ("Source-COM-Battery-Multiple", "batt-9v-pp3"),
            ("Source-COM-Photovoltaic", "solar-5v-100ma"),
            ("Audio-COM-Buzzer", "buzzer-piezo"),
            ("Audio-COM-Loudspeaker", "speaker-8r"),
            ("Audio-IEEE-Microphone", "mic-electret"),
            ("Miscellaneous-COM-Lamp-Indicator", "lamp-5v"),
            ("Regulator-Omnia-3Pin", "lm7805"),
            ("IC-Omnia-Switcher", "lm2596-5.0"),
            ("IC-Omnia-Timer555", "ne555"),
            ("Thyristor-Omnia-SCR", "2n5060"),
            ("Thyristor-Omnia-TRIAC", "bt136-600"),
            ("Sensor-Omnia-3Pin", "lm35"),
            ("IC-Omnia-Driver", "tc4427"),
            ("Connector-Omnia-2Pin", "hdr-1x2"),
            ("Connector-Omnia-4Pin", "hdr-1x4"),
            ("Capacitor-IEC-NonPolarized", "cap-mlcc-100n"),
            ("Reference-Omnia-Shunt", "tl431"),
            ("Regulator-Omnia-Enable", "ap2112k-3.3"),
            ("Buffer-Omnia-EnableLow", "74hc125"),
            ("Buffer-Omnia-EnableHigh", "74hc126"),
            ("Optocoupler-Omnia-NPN-Base", "4n25"),
            ("Diode-Omnia-SeriesPair", "bav99"),
            ("IC-Omnia-DIP8", "lm311"),
            ("IC-Omnia-DIP16", "l293d"),
            ("Transistor-COM-BJT-NPN-Pkg-EBC", "2n3904"),
            ("Transistor-COM-BJT-NPN-Pkg-ECB", "2sc1815"),
            ("Transistor-COM-BJT-NPN-Pkg-BCE", "tip31c"),
            ("Transistor-COM-BJT-NPN-Pkg-BEC", "mmbt3904"),
            ("Transistor-COM-BJT-PNP-Pkg-EBC", "2n3906"),
            ("Transistor-COM-BJT-PNP-Pkg-ECB", "2sa1015"),
            ("Transistor-COM-BJT-PNP-Pkg-BCE", "tip32c"),
            ("Transistor-COM-BJT-PNP-Pkg-BEC", "mmbt3906"),
            ("Transistor-COM-MOSFET-N-Enhancement-Pkg-SGD", "2n7000"),
            ("Transistor-COM-MOSFET-N-Enhancement-Pkg-GSD", "2n7002"),
            ("Transistor-COM-MOSFET-N-Enhancement-Pkg-GDS", "irlz44n"),
            ("Transistor-COM-MOSFET-P-Enhancement-Pkg-GSD", "bss84"),
            ("Transistor-COM-MOSFET-P-Enhancement-Pkg-GDS", "irf9540n"),
            ("Transistor-Omnia-JFET-N-Pkg-DGS", "2n3819"),
            ("Transistor-COM-Darlington-NPN-Pkg-EBC", "mpsa13"),
            ("Transistor-COM-Darlington-NPN-Pkg-CBE", "bc517"),
            ("Thyristor-Omnia-SCR-Pkg-KAG", "c106d"),
            ("Thyristor-Omnia-TRIAC-Pkg-M1GM2", "mac97a6"),
            ("Diode-COM-Standard-Pkg-SOT23", "bas16"),
            ("Diode-COM-Shottky-Pkg-SOT23", "bat54"),
            ("IC-COM-OpAmp-Pkg-Quad14", "lm324"),
            ("IC-COM-OpAmp-Pkg-Single8", "lm741"),
            ("IC-COM-OpAmp-Pkg-SOT23-5", "mcp6001"),
            ("IC-Omnia-Comparator-Pkg-Quad14", "lm339"),
            ("IC-Omnia-Comparator-Pkg-Single8", "tlv3701"),
            ("IC-COM-Logic-AND-Pkg-SOT23-5", "sn74lvc1g08"),
            ("IC-COM-Logic-OR-Pkg-SOT23-5", "sn74lvc1g32"),
            ("IC-COM-Logic-NAND-Pkg-SOT23-5", "sn74lvc1g00"),
            ("IC-COM-Logic-XOR-Pkg-SOT23-5", "sn74lvc1g86"),
            ("IC-COM-Logic-NOR-Pkg-CD4001", "cd4001"),
            ("IC-COM-Logic-Inverter-Pkg-SOT23-5", "sn74lvc1g04"),
            ("IC-COM-FlipFlop-ClockedD-Pkg-CD4013", "cd4013"),
            ("Buffer-Omnia-EnableLow-Pkg-SOT23-5", "sn74lvc1g125"),
            ("IC-Omnia-Timer555-Pkg-Dual14", "ne556"),
            ("Regulator-Omnia-3Pin-Pkg-OGI", "78l05"),
            ("Regulator-Omnia-3Pin-Pkg-GIO", "lm7905"),
            ("Regulator-Omnia-3Pin-Pkg-GOI", "lm317"),
            ("Sensor-Omnia-3Pin-Pkg-VGO", "ss49e"),
            ("Relay-IEEE-SPDT-Pkg-G5LE", "g5le-1-5v"),
            ("Relay-IEEE-SPDT-Pkg-G2R", "g2r-1-24v"),
            ("Diode-COM-Standard-Pkg-KA", "1n4001g"),
            ("Diode-COM-Varicap-Pkg-AK", "mv209"),
            ("Diode-COM-Photodiode-Pkg-AK", "sfh203"),
        ];
        assert_eq!(defaults_by_symbol.len(), expected_defaults.len());
        for (sym_name, expected_part_id) in expected_defaults {
            let sym_id = symbols.by_name(sym_name).expect(sym_name);
            assert_eq!(
                defaults_by_symbol.get(&sym_id).map(Vec::as_slice),
                Some(&[expected_part_id][..]),
                "symbol {sym_name} must have {expected_part_id} as its sole default"
            );
            let default_def = catalog
                .default_for_symbol(sym_id)
                .expect("default_for_symbol");
            assert_eq!(&*default_def.source_id, format!("omnia:{expected_part_id}"));
        }

        // Every SymbolId referenced by any built-in part resolves to a symbol default.
        for entry in catalog.builtins() {
            assert!(
                catalog.default_for_symbol(entry.symbol).is_some(),
                "built-in {} references {:?} which has no default_for_symbol",
                entry.id,
                entry.symbol
            );
        }

        // PD11 / S3.6: place_symbol embeds modelled definitions with expected default params for
        // instruments and AC/DC voltage sources (never PlaceDef::Unmodelled).
        for (sym_name, designator, expected_source_id) in [
            ("Instrument-Omnia-XSC", "XSC1", "omnia:oscilloscope"),
            ("Instrument-Omnia-XMM", "XMM1", "omnia:multimeter"),
            ("Instrument-Omnia-XBP", "XBP1", "omnia:bode-plotter"),
        ] {
            let sym_id = symbols.by_name(sym_name).expect(sym_name);
            let cmd = catalog
                .place_symbol(sym_id, Pt::ZERO, Orient::IDENTITY, designator.into(), None)
                .expect("place_symbol instrument");
            let Command::PlacePart { def, params, .. } = cmd else {
                panic!("expected Command::PlacePart for {sym_name}");
            };
            assert!(params.is_empty(), "{sym_name} default placement params");
            let PlaceDef::Embed(embedded) = def else {
                panic!("expected PlaceDef::Embed for {sym_name}, got {def:?}");
            };
            assert_eq!(&*embedded.source_id, expected_source_id);
            assert_eq!(embedded.sim, EmbeddedSimBinding::None);
            assert!(matches!(
                embedded.param("input_resistance").map(|p| &p.default),
                Some(ParamValue::Real { value, .. }) if *value == FiniteF64::new(10e6).unwrap()
            ));
            assert_eq!(
                embedded.param("ideal_open").map(|p| &p.default),
                Some(&ParamValue::Bool(false))
            );
        }

        let ac_sym = symbols.by_name("Source-COM-AC").expect("Source-COM-AC");
        let Command::PlacePart {
            def: ac_def,
            params: ac_params,
            ..
        } = catalog
            .place_symbol(ac_sym, Pt::ZERO, Orient::IDENTITY, "V1".into(), None)
            .expect("place_symbol Source-COM-AC")
        else {
            panic!("expected Command::PlacePart for Source-COM-AC");
        };
        assert!(ac_params.is_empty());
        let PlaceDef::Embed(ac_embedded) = ac_def else {
            panic!("expected PlaceDef::Embed for Source-COM-AC, got {ac_def:?}");
        };
        assert_eq!(&*ac_embedded.source_id, "omnia:vsource-ac");
        assert_eq!(
            ac_embedded.sim,
            EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::VSource,
                terminals: vec![0, 1],
            }
        );
        assert_eq!(
            ac_embedded.param("waveform").map(|p| &p.default),
            Some(&ParamValue::Enum(Arc::from("sin")))
        );
        assert!(matches!(
            ac_embedded.param("ac_mag").map(|p| &p.default),
            Some(ParamValue::Real { value, .. }) if *value == FiniteF64::new(1.0).unwrap()
        ));
        assert!(matches!(
            ac_embedded.param("ampl").map(|p| &p.default),
            Some(ParamValue::Real { value, .. }) if *value == FiniteF64::new(1.0).unwrap()
        ));
        assert!(matches!(
            ac_embedded.param("freq").map(|p| &p.default),
            Some(ParamValue::Real { value, .. }) if *value == FiniteF64::new(1_000.0).unwrap()
        ));

        let dc_sym = symbols.by_name("Source-COM-DC").expect("Source-COM-DC");
        let Command::PlacePart {
            def: dc_def,
            params: dc_params,
            ..
        } = catalog
            .place_symbol(dc_sym, Pt::ZERO, Orient::IDENTITY, "V2".into(), None)
            .expect("place_symbol Source-COM-DC")
        else {
            panic!("expected Command::PlacePart for Source-COM-DC");
        };
        assert!(dc_params.is_empty());
        let PlaceDef::Embed(dc_embedded) = dc_def else {
            panic!("expected PlaceDef::Embed for Source-COM-DC, got {dc_def:?}");
        };
        assert_eq!(&*dc_embedded.source_id, "omnia:vsource-dc");
        assert_eq!(
            dc_embedded.sim,
            EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::VSource,
                terminals: vec![0, 1],
            }
        );
        assert_eq!(
            dc_embedded.param("waveform").map(|p| &p.default),
            Some(&ParamValue::Enum(Arc::from("dc")))
        );
        assert!(matches!(
            dc_embedded.param("dc").map(|p| &p.default),
            Some(ParamValue::Real { value, .. }) if *value == FiniteF64::new(5.0).unwrap()
        ));

        // S1.1 (`SD3`, `SD10`, `XD3`): verify rail definitions (dc param, no primary_param,
        // PowerRail symbol class) and explicit-supply op-amp macromodels (R/C/E/G/D only).
        for (rail_id, expected_dc) in [
            ("rail-pos-3v3", 3.3),
            ("rail-pos-5v", 5.0),
            ("rail-pos-12v", 12.0),
            ("rail-pos-15v", 15.0),
            ("rail-neg-5v", -5.0),
            ("rail-neg-12v", -12.0),
            ("rail-neg-15v", -15.0),
        ] {
            let rail = catalog.resolve(rail_id).expect(rail_id);
            assert_eq!(
                symbols.get(rail.embedded.symbol).class,
                omnia_symbols::SymbolClass::PowerRail,
                "{rail_id} must bind to a PowerRail symbol"
            );
            assert_eq!(
                rail.embedded.primary_param, None,
                "{rail_id} must declare no primary_param (SD10)"
            );
            assert_eq!(
                rail.embedded.sim,
                EmbeddedSimBinding::Primitive {
                    kind: PrimitiveKind::Rail,
                    terminals: vec![0],
                }
            );
            let dc = rail.embedded.param("dc").expect("rail dc param");
            assert!(matches!(
                dc.default,
                ParamValue::Real { value, .. } if value == FiniteF64::new(expected_dc).unwrap()
            ));
        }

        for opamp_id in ["opamp-jfet", "opamp-gp"] {
            let def = catalog.resolve(opamp_id).expect(opamp_id);
            assert_eq!(
                def.embedded.sim.supply(),
                Some(&SupplyDecl {
                    pos: idx_8,
                    neg: idx_4,
                    implicit: None,
                }),
                "{opamp_id} must declare explicit supply pins 8/4 with no implicit fallback"
            );
            let spice = def.embedded.sim.spice().expect("op-amp SPICE block");
            for line in spice.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty()
                    || trimmed.starts_with('*')
                    || trimmed.starts_with('.')
                    || trimmed.starts_with('+')
                {
                    continue;
                }
                let prefix = trimmed.chars().next().unwrap().to_ascii_uppercase();
                assert!(
                    matches!(prefix, 'R' | 'C' | 'E' | 'G' | 'D'),
                    "{opamp_id} macromodel must use only R/C/E/G/D elements (SD3), found: {trimmed}"
                );
            }
        }

        // Hashes match PK5 computed directly from the unpacked library/.
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let source = LibrarySource::open(&workspace_root.join("library")).expect("open library/");
        for path in source
            .paths()
            .filter(|p| p.starts_with("parts/") && p.ends_with(".toml"))
        {
            let resolved = source.resolve_part(path).expect("resolve library part");
            let compiled = catalog
                .resolve(resolved.part.id.as_str())
                .expect("compiled entry exists");
            assert_eq!(
                compiled.content_hash, resolved.content_hash,
                "PK5 hash mismatch for {}",
                resolved.part.id
            );
        }
    }

    use std::fs;
    use std::io::{self, Cursor, Write};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use proptest::prelude::*;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, DateTime, ZipWriter};

    use crate::{SpiceError, pack_olib, pack_opart};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let path = std::env::temp_dir().join(format!(
                    "omnia-p15-{}-{}",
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

    fn write_zip<'a>(
        path: &Path,
        files: impl IntoIterator<Item = (&'a str, &'a [u8])>,
        method: CompressionMethod,
        date: DateTime,
    ) {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(method)
            .last_modified_time(date);
        for (entry, bytes) in files {
            zip.start_file(entry, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        fs::write(path, zip.finish().unwrap().into_inner()).unwrap();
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
entry = "CUSTOM_AMP"
pins = ["3", "2", "8", "4", "1"]

[sim.supply]
pins = ["8", "4"]
implicit = ["12", "-12"]

[license]
spdx = "CC0-1.0"
"#
        )
    }

    const CUSTOM_AMP_MODEL: &str = "* SPDX-License-Identifier: CC0-1.0\n.subckt CUSTOM_AMP inp inn vcc vee out\nE1 out vee inp inn 100000\nR1 inp inn 1e6\n.ends CUSTOM_AMP\n";

    fn resistor_toml(id: &str, name: &str, tags: &str) -> String {
        format!(
            r#"
schema = 1
id = "{id}"
name = "{name}"
category = "Passives"
description = "Custom precision resistor"
tags = [{tags}]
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
default = "4.7k"
min = "1e-6"
label = "Resistance"

[sim]
kind = "primitive"
primitive = "resistor"
pins = ["1", "2"]
"#
        )
    }

    #[test]
    fn ptc_opart_roundtrip_via_catalog_mount() {
        let scratch = Scratch::new();
        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let part_toml =
            fs::read_to_string(workspace_root.join("library/parts/opamps/opamp-generic.toml"))
                .unwrap()
                .replace(
                    "file = \"models/opamps/opamp-generic.lib\"",
                    "file = \"model.lib\"",
                );
        let model_lib =
            fs::read_to_string(workspace_root.join("library/models/opamps/opamp-generic.lib"))
                .unwrap();

        let part_dir = scratch.populate(
            "opamp-part",
            [
                ("part.toml", part_toml.as_bytes()),
                ("model.lib", model_lib.as_bytes()),
            ],
        );
        let opart_path = scratch.0.join("opamp-generic.opart");
        let packed_hash = pack_opart(&part_dir, &opart_path).unwrap();

        let pack_dir = scratch.populate(
            "opamp-pack",
            [
                (
                    "manifest.toml",
                    b"schema = 1\nid = \"unpacked\"\nname = \"Unpacked\"\nversion = \"1.0.0\"\n"
                        as &[u8],
                ),
                ("parts/opamps/opamp-generic.toml", part_toml.as_bytes()),
                ("model.lib", model_lib.as_bytes()),
            ],
        );

        let mut catalog = Catalog::builtin();
        let slug = catalog.mount_opart(&opart_path).unwrap();
        assert_eq!(slug.as_str(), "opamp-generic");
        let summary = catalog.mount_dir(&pack_dir).unwrap();
        assert_eq!(summary.part_count, 1);

        let builtin = catalog.resolve("opamp-generic").unwrap();
        let from_opart = catalog.resolve("custom:opamp-generic").unwrap();
        let from_dir = catalog.resolve("unpacked/opamp-generic").unwrap();

        assert_eq!(&*builtin.source_id, "omnia:opamp-generic");
        assert_eq!(&*from_opart.source_id, "custom:opamp-generic");
        assert_eq!(&*from_dir.source_id, "unpacked/opamp-generic");
        assert_eq!(from_opart.content_hash, packed_hash);
        assert_eq!(from_opart.content_hash, from_dir.content_hash);
        assert_eq!(from_opart.content_hash, builtin.content_hash);
        assert_eq!(from_opart.embedded.sim, from_dir.embedded.sim);
        assert_eq!(from_opart.embedded.pins, from_dir.embedded.pins);
        assert_eq!(from_opart.embedded.params, from_dir.embedded.params);

        // A non-builtin custom .opart also resolves by its bare slug.
        let unique_toml = custom_opamp_toml("custom-amp", "Custom Amp", "model.lib");
        let unique_dir = scratch.populate(
            "custom-amp",
            [
                ("part.toml", unique_toml.as_bytes()),
                ("model.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
        );
        let unique_opart = scratch.0.join("custom-amp.opart");
        pack_opart(&unique_dir, &unique_opart).unwrap();
        let unique_slug = catalog.mount_opart(&unique_opart).unwrap();
        let by_source = catalog.resolve("custom:custom-amp").unwrap();
        let by_slug = catalog.resolve(unique_slug.as_str()).unwrap();
        assert!(Arc::ptr_eq(&by_source, &by_slug));
    }

    #[test]
    fn ptc_hostile_opart_through_mount_opart() {
        let scratch = Scratch::new();
        let valid_toml = custom_opamp_toml("hostile-amp", "Hostile Amp", "model.lib");
        let mut catalog = Catalog::builtin();
        let initial_len = catalog.len();

        // 1) Path traversal
        let escape_path = scratch.0.join("escape.opart");
        write_zip(
            &escape_path,
            [
                ("part.toml", valid_toml.as_bytes()),
                ("../escape.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
            CompressionMethod::Stored,
            DateTime::default(),
        );
        assert!(matches!(
            catalog.mount_opart(&escape_path),
            Err(LibraryError::UnsafePath(_))
        ));

        // 2) 150:1 zero-filled bomb
        let bomb_path = scratch.0.join("bomb.opart");
        let zeros = vec![0u8; 200_000];
        write_zip(
            &bomb_path,
            [
                ("part.toml", valid_toml.as_bytes()),
                ("model.lib", zeros.as_slice()),
            ],
            CompressionMethod::Deflated,
            DateTime::default(),
        );
        assert!(matches!(
            catalog.mount_opart(&bomb_path),
            Err(LibraryError::ExpansionRatio(_))
        ));

        // 3) Hostile SPICE directive (.control / shell rm -rf)
        let spice_path = scratch.0.join("hostile-spice.opart");
        let hostile_model = format!("{CUSTOM_AMP_MODEL}\n.control\nshell rm -rf /\n.endc\n");
        write_zip(
            &spice_path,
            [
                ("part.toml", valid_toml.as_bytes()),
                ("model.lib", hostile_model.as_bytes()),
            ],
            CompressionMethod::Stored,
            DateTime::default(),
        );
        assert!(matches!(
            catalog.mount_opart(&spice_path),
            Err(LibraryError::Spice(SpiceError::Screen { .. }))
        ));

        // 4) Reserved custom symbol file (PD2)
        let sym_path = scratch.0.join("custom-sym.opart");
        write_zip(
            &sym_path,
            [
                ("part.toml", valid_toml.as_bytes()),
                ("model.lib", CUSTOM_AMP_MODEL.as_bytes()),
                ("symbol.svg", b"<svg/>" as &[u8]),
            ],
            CompressionMethod::Stored,
            DateTime::default(),
        );
        assert!(matches!(
            catalog.mount_opart(&sym_path),
            Err(LibraryError::CustomSymbolUnsupported(_))
        ));

        // Container-type mismatches are also refused cleanly.
        let dir = scratch.populate("not-opart.opart", [("part.toml", valid_toml.as_bytes())]);
        assert!(matches!(
            catalog.mount_opart(&dir),
            Err(LibraryError::InvalidContainer(_))
        ));
        assert!(matches!(
            catalog.mount_olib(&sym_path),
            Err(LibraryError::InvalidContainer(_))
        ));
        assert!(matches!(
            catalog.mount_dir(&sym_path),
            Err(LibraryError::InvalidContainer(_))
        ));

        assert_eq!(catalog.len(), initial_len);
    }

    #[test]
    fn pb3_pd9_metadata_only_index_defers_model_reads_until_resolve() {
        let scratch = Scratch::new();
        let good_toml = custom_opamp_toml("good-amp", "Good Amp", "models/good.lib");
        let bad_toml = custom_opamp_toml("bad-amp", "Bad Amp", "models/bad.lib");
        let hostile_model = ".control\nshell echo bad\n.endc\n";
        let manifest = b"schema = 1\nid = \"lazy\"\nname = \"Lazy Pack\"\nversion = \"1.0.0\"\n";

        let dir = scratch.populate(
            "lazy-pack",
            [
                ("manifest.toml", &manifest[..]),
                ("parts/opamps/good-amp.toml", good_toml.as_bytes()),
                ("parts/opamps/bad-amp.toml", bad_toml.as_bytes()),
                ("models/good.lib", CUSTOM_AMP_MODEL.as_bytes()),
                ("models/bad.lib", hostile_model.as_bytes()),
            ],
        );
        let olib_path = scratch.0.join("lazy.olib");
        write_zip(
            &olib_path,
            [
                ("manifest.toml", &manifest[..]),
                ("parts/opamps/good-amp.toml", good_toml.as_bytes()),
                ("parts/opamps/bad-amp.toml", bad_toml.as_bytes()),
                ("models/good.lib", CUSTOM_AMP_MODEL.as_bytes()),
                ("models/bad.lib", hostile_model.as_bytes()),
            ],
            CompressionMethod::Deflated,
            DateTime::default(),
        );

        for use_zip in [false, true] {
            let mut catalog = Catalog::builtin();
            let summary = if use_zip {
                catalog.mount_olib(&olib_path).unwrap()
            } else {
                catalog.mount_dir(&dir).unwrap()
            };
            assert_eq!(summary.part_count, 2);

            // Search reads metadata only: both entries appear and start unverified (PD9).
            let results = catalog.search(&PartQuery {
                text: Some("Amp".to_owned()),
                ..PartQuery::default()
            });
            let good_summary = results
                .iter()
                .find(|s| &*s.source_id == "lazy/good-amp")
                .expect("good-amp indexed");
            let bad_summary = results
                .iter()
                .find(|s| &*s.source_id == "lazy/bad-amp")
                .expect("bad-amp indexed");
            assert!(!good_summary.verified);
            assert!(!bad_summary.verified);

            // First resolve verifies good-amp and caches its Arc<PartDef>.
            let first = catalog.resolve("lazy/good-amp").unwrap();
            let second = catalog.resolve("lazy/good-amp").unwrap();
            assert!(Arc::ptr_eq(&first, &second));

            let after = catalog.search(&PartQuery {
                text: Some("lazy/good-amp".to_owned()),
                ..PartQuery::default()
            });
            assert_eq!(after.len(), 1);
            assert!(after[0].verified);

            // Resolving bad-amp reads models/bad.lib and refuses the hostile SPICE (PINV9).
            assert!(matches!(
                catalog.resolve("lazy/bad-amp"),
                Err(LibraryError::Spice(SpiceError::Screen { .. }))
            ));
            let bad_after = catalog.search(&PartQuery {
                text: Some("lazy/bad-amp".to_owned()),
                ..PartQuery::default()
            });
            assert!(!bad_after[0].verified);
        }
    }

    #[test]
    fn ptc_hash_provenance() {
        let scratch = Scratch::new();
        let amp_toml = custom_opamp_toml("amp-one", "Amp One", "models/amp.lib");
        let amp_toml_v2 =
            amp_toml.replace("Custom behavioural op-amp fixture", "Updated v2 fixture");

        // Compute the true PK5 hash from an unpacked directory.
        let probe_dir = scratch.populate(
            "probe",
            [
                ("part.toml", amp_toml.as_bytes()),
                ("models/amp.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
        );
        let true_hash = LibrarySource::open(&probe_dir)
            .unwrap()
            .resolve_part("part.toml")
            .unwrap()
            .content_hash;
        let wrong_hash = ContentHash([0xaa; 32]);
        assert_ne!(true_hash, wrong_hash);

        let manifest_a = format!(
            "schema = 1\nid = \"pack-a\"\nname = \"Pack A\"\nversion = \"1.0.0\"\n\n[hashes]\namp-one = \"{true_hash}\"\n"
        );
        let manifest_b =
            "schema = 1\nid = \"pack-b\"\nname = \"Pack B\"\nversion = \"1.0.0\"\n".to_owned();
        let manifest_bad = format!(
            "schema = 1\nid = \"pack-bad\"\nname = \"Pack Bad\"\nversion = \"1.0.0\"\n\n[hashes]\namp-one = \"{wrong_hash}\"\n"
        );

        let dir_a = scratch.populate(
            "pack-a",
            [
                ("manifest.toml", manifest_a.as_bytes()),
                ("parts/opamps/amp-one.toml", amp_toml.as_bytes()),
                ("models/amp.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
        );
        let dir_b = scratch.populate(
            "pack-b",
            [
                ("manifest.toml", manifest_b.as_bytes()),
                ("parts/opamps/amp-one.toml", amp_toml.as_bytes()),
                ("models/amp.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
        );
        let dir_bad = scratch.populate(
            "pack-bad",
            [
                ("manifest.toml", manifest_bad.as_bytes()),
                ("parts/opamps/amp-one.toml", amp_toml.as_bytes()),
                ("models/amp.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
        );
        let olib_a = scratch.0.join("pack-a.olib");
        let olib_bad = scratch.0.join("pack-bad.olib");
        pack_olib(&dir_a, &olib_a).unwrap();
        pack_olib(&dir_bad, &olib_bad).unwrap();

        // Mount all three packs: pack-a (.olib, valid declared hash), pack-b (dir, identical
        // content under different source_id), and pack-bad (.olib, wrong declared hash).
        let mut catalog = Catalog::builtin();
        catalog.mount_olib(&olib_a).unwrap();
        catalog.mount_dir(&dir_b).unwrap();
        catalog.mount_olib(&olib_bad).unwrap();

        let def_a = catalog.resolve("pack-a/amp-one").unwrap();
        let def_b = catalog.resolve("pack-b/amp-one").unwrap();
        assert_eq!(def_a.content_hash, true_hash);
        assert_eq!(def_a.content_hash, def_b.content_hash);
        assert_ne!(def_a.source_id, def_b.source_id);

        // Wrong declared hash is refused on first resolve and remains unusable on retry (PD9).
        for _ in 0..2 {
            assert!(matches!(
                catalog.resolve("pack-bad/amp-one"),
                Err(LibraryError::HashMismatch {
                    ref source_id,
                    declared,
                    computed,
                }) if source_id == "pack-bad/amp-one"
                    && declared == wrong_hash
                    && computed == true_hash
            ));
        }

        // Equal content under a different source_id is reported as SameContentDifferentSource,
        // never as UpdateAvailable (PD9, PTC-hash-provenance).
        let mut catalog_b_only = Catalog::builtin();
        catalog_b_only.mount_dir(&dir_b).unwrap();
        catalog_b_only.mount_olib(&olib_bad).unwrap();
        assert_eq!(
            catalog_b_only
                .check_provenance(&def_a.source_id, def_a.content_hash)
                .unwrap(),
            ProvenanceStatus::SameContentDifferentSource {
                library_source_id: Arc::from("pack-b/amp-one"),
            }
        );

        // Same source_id + same hash -> UpToDate; same source_id + newer content -> UpdateAvailable.
        assert_eq!(
            catalog
                .check_provenance("pack-a/amp-one", true_hash)
                .unwrap(),
            ProvenanceStatus::UpToDate
        );
        let dir_a_v2 = scratch.populate(
            "pack-a-v2",
            [
                (
                    "manifest.toml",
                    "schema = 1\nid = \"pack-a\"\nname = \"Pack A\"\nversion = \"2.0.0\"\n"
                        .as_bytes(),
                ),
                ("parts/opamps/amp-one.toml", amp_toml_v2.as_bytes()),
                ("models/amp.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
        );
        let mut catalog_v2 = Catalog::builtin();
        catalog_v2.mount_dir(&dir_a_v2).unwrap();
        let status = catalog_v2
            .check_provenance("pack-a/amp-one", true_hash)
            .unwrap();
        assert!(matches!(
            status,
            ProvenanceStatus::UpdateAvailable { to }
                if &*to.source_id == "pack-a/amp-one" && to.content_hash != true_hash
        ));

        // Direct provenance check against the broken pack surfaces HashMismatch.
        assert!(matches!(
            catalog.check_provenance("pack-bad/amp-one", true_hash),
            Err(LibraryError::HashMismatch { .. })
        ));
    }

    #[test]
    fn atomic_mount_refuses_duplicate_ids_and_bad_manifest_hashes() {
        let scratch = Scratch::new();
        let r1 = resistor_toml("res-one", "Precision 4.7k", "\"passive\", \"precision\"");
        let r2 = resistor_toml("res-two", "Precision 10k", "\"passive\", \"precision\"");

        let pack_a = scratch.populate(
            "dup-a",
            [
                (
                    "manifest.toml",
                    b"schema = 1\nid = \"shared\"\nname = \"Shared\"\nversion = \"1.0.0\"\n"
                        as &[u8],
                ),
                ("parts/passives/res-one.toml", r1.as_bytes()),
            ],
        );
        let pack_b = scratch.populate(
            "dup-b",
            [
                (
                    "manifest.toml",
                    b"schema = 1\nid = \"shared\"\nname = \"Shared\"\nversion = \"1.0.1\"\n"
                        as &[u8],
                ),
                ("parts/passives/res-two.toml", r2.as_bytes()),
                ("parts/passives/res-one.toml", r1.as_bytes()),
            ],
        );

        let mut catalog = Catalog::builtin();
        catalog.mount_dir(&pack_a).unwrap();
        let before = catalog.len();
        assert!(matches!(
            catalog.mount_dir(&pack_b),
            Err(LibraryError::DuplicatePartId(id)) if id == "shared/res-one"
        ));
        // Transactional: res-two was not partially added.
        assert_eq!(catalog.len(), before);
        assert!(catalog.resolve("shared/res-two").is_err());

        // Malformed hex in manifest [hashes] is rejected by schema validation.
        let bad_hex = scratch.populate(
            "bad-hex",
            [
                (
                    "manifest.toml",
                    b"schema = 1\nid = \"bad\"\nname = \"Bad\"\nversion = \"1.0.0\"\n\n[hashes]\nres-one = \"NOT-VALID-HEX\"\n"
                        as &[u8],
                ),
                ("parts/passives/res-one.toml", r1.as_bytes()),
            ],
        );
        assert!(matches!(
            catalog.mount_dir(&bad_hex),
            Err(LibraryError::Schema { .. })
        ));
        assert_eq!(catalog.len(), before);
    }

    proptest! {
        #[test]
        fn pinv2_deterministic_search_order_across_shuffled_inputs(
            file_order in Just(vec![0usize, 1, 2, 3, 4]).prop_shuffle(),
            zip_order in Just(vec![0usize, 1, 2, 3, 4]).prop_shuffle(),
            mount_order in Just(vec![0usize, 1, 2]).prop_shuffle(),
            year in 1981u16..=2107,
        ) {
            let scratch = Scratch::new();
            let r_alpha = resistor_toml("res-alpha", "Precision Resistor", "\"passive\", \"precision\"");
            let r_beta = resistor_toml("res-beta", "Precision Resistor", "\"passive\", \"precision\"");
            let amp = custom_opamp_toml("amp-shared", "Shared OpAmp", "models/amp.lib");
            let manifest_a = "schema = 1\nid = \"pack-a\"\nname = \"Pack A\"\nversion = \"1.0.0\"\n";
            let manifest_b = "schema = 1\nid = \"pack-b\"\nname = \"Pack B\"\nversion = \"1.0.0\"\n";

            let pack_a_files: [(&str, &[u8]); 5] = [
                ("manifest.toml", manifest_a.as_bytes()),
                ("parts/passives/res-alpha.toml", r_alpha.as_bytes()),
                ("parts/passives/res-beta.toml", r_beta.as_bytes()),
                ("parts/opamps/amp-shared.toml", amp.as_bytes()),
                ("models/amp.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ];
            let pack_b_files: [(&str, &[u8]); 5] = [
                ("manifest.toml", manifest_b.as_bytes()),
                ("parts/passives/res-alpha.toml", r_alpha.as_bytes()),
                ("parts/passives/res-beta.toml", r_beta.as_bytes()),
                ("parts/opamps/amp-shared.toml", amp.as_bytes()),
                ("models/amp.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ];

            let opart_toml = custom_opamp_toml("amp-solo", "Shared OpAmp", "model.lib");
            let opart_dir = scratch.populate(
                "opart-src",
                [
                    ("part.toml", opart_toml.as_bytes()),
                    ("model.lib", CUSTOM_AMP_MODEL.as_bytes()),
                ],
            );
            let opart_path = scratch.0.join("amp-solo.opart");
            pack_opart(&opart_dir, &opart_path).unwrap();

            // Canonical order catalog
            let dir_a_canon = scratch.populate("canon-a", pack_a_files);
            let olib_b_canon = scratch.0.join("canon-b.olib");
            write_zip(
                &olib_b_canon,
                pack_b_files,
                CompressionMethod::Stored,
                DateTime::default(),
            );
            let mut canon = Catalog::builtin();
            canon.mount_dir(&dir_a_canon).unwrap();
            canon.mount_olib(&olib_b_canon).unwrap();
            canon.mount_opart(&opart_path).unwrap();

            // Shuffled directory write order, shuffled ZIP entry order + timestamp, shuffled mount order.
            let dir_a_shuf = scratch.populate(
                "shuf-a",
                file_order.iter().map(|&idx| pack_a_files[idx]),
            );
            let olib_b_shuf = scratch.0.join("shuf-b.olib");
            write_zip(
                &olib_b_shuf,
                zip_order.iter().map(|&idx| pack_b_files[idx]),
                CompressionMethod::Deflated,
                DateTime::from_date_and_time(year, 6, 15, 12, 30, 0).unwrap(),
            );
            let mut shuf = Catalog::builtin();
            for step in mount_order {
                match step {
                    0 => {
                        shuf.mount_dir(&dir_a_shuf).unwrap();
                    }
                    1 => {
                        shuf.mount_olib(&olib_b_shuf).unwrap();
                    }
                    2 => {
                        shuf.mount_opart(&opart_path).unwrap();
                    }
                    _ => unreachable!(),
                }
            }

            let symbols = SymbolLibrary::builtin();
            let opamp_sym = symbols.by_name("IC-COM-OpAmp").unwrap();
            let queries = [
                PartQuery::default(),
                PartQuery {
                    text: Some("Precision".to_owned()),
                    ..PartQuery::default()
                },
                PartQuery {
                    text: Some("Shared OpAmp".to_owned()),
                    ..PartQuery::default()
                },
                PartQuery {
                    category: Some("passives".to_owned()),
                    tags: vec!["precision".to_owned()],
                    ..PartQuery::default()
                },
                PartQuery {
                    symbol: Some(opamp_sym),
                    ..PartQuery::default()
                },
            ];

            for query in &queries {
                prop_assert_eq!(canon.search(query), shuf.search(query));
            }
            prop_assert_eq!(
                canon.resolve("pack-a/amp-shared").unwrap().content_hash,
                shuf.resolve("pack-b/amp-shared").unwrap().content_hash
            );
        }
    }

    #[test]
    fn mounted_dir_same_size_toml_edit_does_not_stale_metadata_on_resolve() {
        let scratch = Scratch::new();
        let original_toml = custom_opamp_toml("amp-snap", "Snap Amp", "models/amp.lib");
        // Same byte length as `original_toml`: replaces `amp-snap` -> `amp-edit` and
        // `Snap Amp` -> `Edit Amp` and `Op-Amps` -> `Changed`.
        let edited_toml = original_toml
            .replace("id = \"amp-snap\"", "id = \"amp-edit\"")
            .replace("name = \"Snap Amp\"", "name = \"Edit Amp\"")
            .replace("category = \"Op-Amps\"", "category = \"Changed\"");
        assert_eq!(
            original_toml.len(),
            edited_toml.len(),
            "test fixture must perform an exact same-size edit"
        );

        let dir = scratch.populate(
            "snap-pack",
            [
                (
                    "manifest.toml",
                    b"schema = 1\nid = \"snap\"\nname = \"Snap Pack\"\nversion = \"1.0.0\"\n"
                        as &[u8],
                ),
                ("parts/opamps/amp-snap.toml", original_toml.as_bytes()),
                ("models/amp.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
        );

        let mut catalog = Catalog::builtin();
        catalog.mount_dir(&dir).unwrap();

        // Overwrite the indexed TOML on disk with an exact same-size edit before first resolve.
        fs::write(
            dir.join("parts/opamps/amp-snap.toml"),
            edited_toml.as_bytes(),
        )
        .unwrap();

        let summary = catalog
            .search(&PartQuery {
                text: Some("snap/amp-snap".to_owned()),
                ..PartQuery::default()
            })
            .into_iter()
            .next()
            .expect("indexed entry visible in search");
        assert_eq!(&*summary.name, "Snap Amp");
        assert_eq!(&*summary.category, "Op-Amps");

        let resolved = catalog.resolve("snap/amp-snap").unwrap();
        assert_eq!(&*resolved.source_id, "snap/amp-snap");
        assert_eq!(&*resolved.embedded.name, "Snap Amp");
        assert_eq!(&*resolved.embedded.category, "Op-Amps");

        // Confirm the resolved hash matches the mount-time snapshot, not the mutated disk file.
        let expected_dir = scratch.populate(
            "snap-expected",
            [
                ("part.toml", original_toml.as_bytes()),
                ("models/amp.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
        );
        let expected_hash = LibrarySource::open(&expected_dir)
            .unwrap()
            .resolve_part("part.toml")
            .unwrap()
            .content_hash;
        assert_eq!(resolved.content_hash, expected_hash);
    }

    #[test]
    fn concurrent_first_resolve_serializes_and_preserves_terminal_state() {
        use std::sync::atomic::Ordering;
        use std::sync::mpsc;

        let scratch = Scratch::new();
        let amp_ok = custom_opamp_toml("amp-ok", "Amp OK", "models/amp-ok.lib");
        let amp_bad = custom_opamp_toml("amp-bad", "Amp Bad", "models/amp-bad.lib");

        // Prepare a same-size tampered model so directory size caps still pass.
        let tampered_model = CUSTOM_AMP_MODEL.replace("100000", "200000");
        assert_eq!(CUSTOM_AMP_MODEL.len(), tampered_model.len());

        // Compute distinct clean hashes for `amp-ok` and `amp-bad` so repairing `amp-bad`'s
        // model makes it genuinely valid on a fresh mount.
        let ok_probe = scratch.populate(
            "conc-probe-ok",
            [
                ("part.toml", amp_ok.as_bytes()),
                ("models/amp-ok.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
        );
        let ok_clean_hash = LibrarySource::open(&ok_probe)
            .unwrap()
            .resolve_part("part.toml")
            .unwrap()
            .content_hash;

        let bad_probe = scratch.populate(
            "conc-probe-bad",
            [
                ("part.toml", amp_bad.as_bytes()),
                ("models/amp-bad.lib", CUSTOM_AMP_MODEL.as_bytes()),
            ],
        );
        let bad_clean_hash = LibrarySource::open(&bad_probe)
            .unwrap()
            .resolve_part("part.toml")
            .unwrap()
            .content_hash;
        assert_ne!(ok_clean_hash, bad_clean_hash);

        let manifest = format!(
            "schema = 1\nid = \"conc\"\nname = \"Concurrent\"\nversion = \"1.0.0\"\n\n[hashes]\namp-ok = \"{ok_clean_hash}\"\namp-bad = \"{bad_clean_hash}\"\n"
        );
        let dir = scratch.populate(
            "conc-pack",
            [
                ("manifest.toml", manifest.as_bytes()),
                ("parts/opamps/amp-ok.toml", amp_ok.as_bytes()),
                ("parts/opamps/amp-bad.toml", amp_bad.as_bytes()),
                ("models/amp-ok.lib", CUSTOM_AMP_MODEL.as_bytes()),
                ("models/amp-bad.lib", tampered_model.as_bytes()),
            ],
        );

        let mut catalog = Catalog::builtin();
        catalog.mount_dir(&dir).unwrap();
        let catalog = Arc::new(catalog);

        struct ReleaseOnDrop(Option<mpsc::Sender<()>>);
        impl ReleaseOnDrop {
            fn release(&mut self) {
                if let Some(tx) = self.0.take() {
                    let _ = tx.send(());
                }
            }
        }
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                self.release();
            }
        }

        // Case 1: Thread 1 reads clean bytes and pauses before committing Verified.
        // While Thread 1 holds `resolve_lock`, the disk model is tampered and Thread 2 enters
        // `resolve()` up to `before_lock_hook`. Without per-entry serialization, `try_lock()`
        // would succeed and Thread 2 would perform a second disk read on the tampered model and
        // race to overwrite Verified with HashMismatch.
        let ok_entry = Arc::clone(catalog.mounted.get("conc/amp-ok").unwrap());
        let (ok_entered_tx, ok_entered_rx) = mpsc::channel();
        let (ok_release_tx, ok_release_rx) = mpsc::channel();
        *ok_entry.after_disk_resolve_hook.0.lock().unwrap() = Some(Box::new(move || {
            let _ = ok_entered_tx.send(());
            let _ = ok_release_rx.recv();
        }));

        let handshake_timeout = std::time::Duration::from_secs(5);

        let (ok_lock_held, ok_reads_in_flight, ok_t1, ok_t2) = std::thread::scope(|scope| {
            let mut ok_release = ReleaseOnDrop(Some(ok_release_tx));
            let cat1 = Arc::clone(&catalog);
            let h1 = scope.spawn(move || cat1.resolve("conc/amp-ok"));
            ok_entered_rx
                .recv_timeout(handshake_timeout)
                .expect("thread 1 should reach after_disk_resolve_hook");

            // Mutate disk to tampered bytes while Thread 1 is paused before committing.
            fs::write(dir.join("models/amp-ok.lib"), tampered_model.as_bytes()).unwrap();

            // Register explicit handshake right before Thread 2 contends on `resolve_lock`.
            let (t2_at_lock_tx, t2_at_lock_rx) = mpsc::channel();
            *ok_entry.before_lock_hook.0.lock().unwrap() = Some(Box::new(move || {
                let _ = t2_at_lock_tx.send(());
            }));
            let cat2 = Arc::clone(&catalog);
            let h2 = scope.spawn(move || cat2.resolve("conc/amp-ok"));
            t2_at_lock_rx
                .recv_timeout(handshake_timeout)
                .expect("thread 2 should reach before_lock_hook");

            let lock_held = ok_entry.resolve_lock.try_lock().is_err();
            let reads_in_flight = ok_entry.disk_resolves.load(Ordering::SeqCst);
            ok_release.release();

            (
                lock_held,
                reads_in_flight,
                h1.join().unwrap(),
                h2.join().unwrap(),
            )
        });
        assert!(
            ok_lock_held,
            "resolve_lock must stay held across first resolve"
        );
        assert_eq!(ok_reads_in_flight, 1);
        let ok_t1 = ok_t1.expect("first caller must commit Verified");
        let ok_t2 = ok_t2.expect("second caller must observe terminal Verified");
        assert!(Arc::ptr_eq(&ok_t1, &ok_t2));
        assert_eq!(ok_entry.disk_resolves.load(Ordering::SeqCst), 1);
        assert!(Arc::ptr_eq(
            &ok_t1,
            &catalog.resolve("conc/amp-ok").unwrap()
        ));

        // Case 2: Thread 1 reads tampered bytes for `amp-bad` and pauses before committing
        // HashMismatch. While in flight, the disk model is repaired to clean bytes and Thread 2
        // contends on `resolve_lock`. Thread 2 must serialize behind Thread 1 and observe
        // terminal HashMismatch (never overwriting a refused PD9 entry with Verified).
        let bad_entry = Arc::clone(catalog.mounted.get("conc/amp-bad").unwrap());
        let (bad_entered_tx, bad_entered_rx) = mpsc::channel();
        let (bad_release_tx, bad_release_rx) = mpsc::channel();
        *bad_entry.after_disk_resolve_hook.0.lock().unwrap() = Some(Box::new(move || {
            let _ = bad_entered_tx.send(());
            let _ = bad_release_rx.recv();
        }));

        let (bad_lock_held, bad_reads_in_flight, bad_t1, bad_t2) = std::thread::scope(|scope| {
            let mut bad_release = ReleaseOnDrop(Some(bad_release_tx));
            let cat1 = Arc::clone(&catalog);
            let h1 = scope.spawn(move || cat1.resolve("conc/amp-bad"));
            bad_entered_rx
                .recv_timeout(handshake_timeout)
                .expect("thread 1 should reach after_disk_resolve_hook");

            // Repair disk to clean bytes while Thread 1 is paused before committing.
            fs::write(dir.join("models/amp-bad.lib"), CUSTOM_AMP_MODEL.as_bytes()).unwrap();

            let (t2_at_lock_tx, t2_at_lock_rx) = mpsc::channel();
            *bad_entry.before_lock_hook.0.lock().unwrap() = Some(Box::new(move || {
                let _ = t2_at_lock_tx.send(());
            }));
            let cat2 = Arc::clone(&catalog);
            let h2 = scope.spawn(move || cat2.resolve("conc/amp-bad"));
            t2_at_lock_rx
                .recv_timeout(handshake_timeout)
                .expect("thread 2 should reach before_lock_hook");

            let lock_held = bad_entry.resolve_lock.try_lock().is_err();
            let reads_in_flight = bad_entry.disk_resolves.load(Ordering::SeqCst);
            bad_release.release();

            (
                lock_held,
                reads_in_flight,
                h1.join().unwrap(),
                h2.join().unwrap(),
            )
        });
        assert!(
            bad_lock_held,
            "resolve_lock must stay held across first resolve"
        );
        assert_eq!(bad_reads_in_flight, 1);
        let (bad_decl_1, bad_comp_1) = match bad_t1 {
            Err(LibraryError::HashMismatch {
                declared, computed, ..
            }) => (declared, computed),
            other => panic!("expected HashMismatch for thread 1, got {other:?}"),
        };
        let (bad_decl_2, bad_comp_2) = match bad_t2 {
            Err(LibraryError::HashMismatch {
                declared, computed, ..
            }) => (declared, computed),
            other => panic!("expected HashMismatch for thread 2, got {other:?}"),
        };
        assert_eq!(bad_decl_1, bad_clean_hash);
        assert_ne!(bad_decl_1, bad_comp_1);
        assert_eq!((bad_decl_1, bad_comp_1), (bad_decl_2, bad_comp_2));
        assert_eq!(bad_entry.disk_resolves.load(Ordering::SeqCst), 1);

        // Subsequent resolves on the existing mount stay refused.
        assert!(matches!(
            catalog.resolve("conc/amp-bad"),
            Err(LibraryError::HashMismatch { declared, computed, .. })
                if declared == bad_decl_1 && computed == bad_comp_1
        ));

        // A fresh mount after the repair resolves cleanly against `bad_clean_hash`.
        let mut fresh = Catalog::builtin();
        fresh.mount_dir(&dir).unwrap();
        let repaired = fresh
            .resolve("conc/amp-bad")
            .expect("repaired amp-bad resolves cleanly in a fresh mount");
        assert_eq!(repaired.content_hash, bad_clean_hash);
    }

    #[test]
    fn search_category_and_tag_filters_fold_unicode_case() {
        let scratch = Scratch::new();
        let unicode_part = resistor_toml("res-uni", "Résistance Ω", "\"Ωmega\", \"Précision\"")
            .replace("category = \"Passives\"", "category = \"Électronique\"");
        let dir = scratch.populate(
            "uni-pack",
            [
                (
                    "manifest.toml",
                    b"schema = 1\nid = \"uni\"\nname = \"Unicode\"\nversion = \"1.0.0\"\n"
                        as &[u8],
                ),
                ("parts/passives/res-uni.toml", unicode_part.as_bytes()),
            ],
        );

        let mut catalog = Catalog::builtin();
        catalog.mount_dir(&dir).unwrap();

        for (category, tag) in [
            ("électronique", "ωmega"),
            ("ÉLECTRONIQUE", "ΩMEGA"),
            ("Électronique", "précision"),
        ] {
            let hits = catalog.search(&PartQuery {
                category: Some(category.to_owned()),
                tags: vec![tag.to_owned()],
                ..PartQuery::default()
            });
            assert_eq!(hits.len(), 1, "category={category:?} tag={tag:?}");
            assert_eq!(&*hits[0].source_id, "uni/res-uni");
        }
    }
}
