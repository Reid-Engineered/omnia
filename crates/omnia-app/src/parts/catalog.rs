//! Session part catalog: built-ins plus an optional user library folder (`PQ4`, `PD2`).
//!
//! First boot and startup mount [`Prefs::parts_dir`] through [`Catalog::mount_dir`]. Placement
//! and the inspector read [`catalog`] so a remembered folder is actually used. A missing or
//! unreadable folder leaves the built-in catalog in place.

use crate::persist::Prefs;
use gpui::{App, Global};
use omnia_parts::{Catalog, LibraryError, PackSummary};
use std::path::Path;
use std::sync::RwLock;

static SESSION_CATALOG: RwLock<Option<Catalog>> = RwLock::new(None);

/// App-global catalog used by placement and the inspector.
#[derive(Clone, Debug)]
pub struct ActiveCatalog(pub Catalog);

impl Global for ActiveCatalog {}

/// Returns the session catalog, or the built-in catalog when none is installed.
pub fn catalog(cx: &App) -> Catalog {
    cx.try_global::<ActiveCatalog>()
        .map(|active| active.0.clone())
        .unwrap_or_else(catalog_now)
}

/// Catalog for call sites that have no [`App`], such as place-provider closures.
pub fn catalog_now() -> Catalog {
    SESSION_CATALOG
        .read()
        .ok()
        .and_then(|guard| guard.clone())
        .unwrap_or_else(Catalog::builtin)
}

/// Builds a catalog from `prefs`, mounting [`Prefs::parts_dir`] when it is set.
///
/// A missing or unreadable folder leaves the built-in catalog and returns the error text.
pub fn catalog_from_prefs(prefs: &Prefs) -> (Catalog, Option<String>) {
    let mut catalog = Catalog::builtin();
    if let Some(dir) = prefs.parts_dir.as_deref()
        && let Err(err) = catalog.mount_dir(dir)
    {
        return (
            Catalog::builtin(),
            Some(format!(
                "Parts folder could not be mounted; using built-in parts: {err}"
            )),
        );
    }
    (catalog, None)
}

/// Installs [`ActiveCatalog`] from the current [`Prefs`] global, or built-ins alone.
///
/// Returns a message when [`Prefs::parts_dir`] is set but cannot be mounted.
pub fn install_catalog(cx: &mut App) -> Option<String> {
    let (catalog, error) = cx
        .try_global::<Prefs>()
        .map(catalog_from_prefs)
        .unwrap_or_else(|| (Catalog::builtin(), None));
    if let Ok(mut slot) = SESSION_CATALOG.write() {
        *slot = Some(catalog.clone());
    }
    cx.set_global(ActiveCatalog(catalog));
    error
}

/// Mounts `dir` as an unpacked Omnia library (`manifest.toml` + `parts/`).
pub fn mount_parts_dir(dir: &Path) -> Result<PackSummary, LibraryError> {
    let mut catalog = Catalog::builtin();
    catalog.mount_dir(dir)
}
