//! On-disk component and library pack definitions.

pub mod catalog;
pub mod container;
pub mod embed;
mod generated;
mod hash;
pub mod schema;
pub mod spice;

pub use catalog::{
    Catalog, LicenseInfo, PartDef, PartQuery, PartSummary, ProvenanceStatus, SimClassification,
};
pub use container::{
    LibraryError, LibrarySource, PackSummary, ResolvedPart, pack_olib, pack_opart,
};
pub use embed::{DefUpdateAvailable, PlaceError, rail_default_name};
pub use hash::ContentHash;
pub use schema::PartIdSlug;
pub use spice::{Deck, DeckSource, DefKind, EntryKind, Extraction, MemSource, SpiceError, extract};
