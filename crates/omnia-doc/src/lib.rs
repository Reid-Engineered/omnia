//! GPUI-independent schematic document model.

pub mod arena;
pub mod clip;
pub mod command;
pub mod connectivity;
mod cow;
pub mod doc;
pub mod ext;
pub mod geom;
pub mod index;
mod points;
pub mod prefs;
mod undo;

pub use clip::{Clip, ClipPart};
pub use command::{Change, Command, CommandError, PlaceDef, TextField};
pub use connectivity::{
    Connectivity, MovedMember, NetDelta, NetId, NetMapping, NetMember, NetRenumber,
};
pub use doc::{
    Doc, DocLineage, GlobalLabelScale, GlobalLabelShape, ItemId, Label, LabelId, LabelKind, Part,
    PartId, StoreError, SymbolId, UnsupportedVersionError, Wire, WireId,
};
pub use ext::{
    DocExt, ExtEntry, ExtOp, ExtPayload, ExtTarget, MAX_EXT_NAMESPACE_BYTES, MAX_EXT_NAMESPACES,
    MAX_EXT_TOTAL_BYTES, PluginNamespace,
};

pub use index::{INDEX_CELL_NM, SpatialIndex};

pub use geom::{
    GRID_NM, GeomError, MAX_PART_LABEL_OFFSET_NM, Orient, PIN_LATTICE_NM, Pt, Rect, SHEET_LIMIT_NM,
    snap_to,
};

pub mod route;
pub use route::l_route;

pub mod hit;
pub mod snap;
pub use hit::{Hit, hit_test};
pub use snap::{Snap, snap};
pub mod run;
pub use run::{Anchor, Boundary, Run};
pub mod follow;
pub use follow::{
    FollowError, FollowPlan, FollowScratch, Isometry, RunFate, plan_follow, plan_follow_in,
};
pub mod part_def;
pub use part_def::{
    DefError, EmbeddedParamSpec, EmbeddedPartDef, EmbeddedPin, EmbeddedSimBinding, InstanceError,
    ParamFault, ParamKind, ParamValue, Params, PartDefId, PinRole, PrimitiveKind, SupplyDecl,
};
pub mod spice_screen;
pub use spice_screen::{ScreenError, screen_embedded, subckt_ports};
pub mod units;
pub use units::{FiniteF64, ValueError, parse_value, value_display_text};

/// Test-only `proptest` config that keeps `default_cases` unless `PROPTEST_CASES` raises it,
/// so gate runs (T6.4: 10× default case count) can scale tests that declare a custom baseline
/// without ever lowering any test below its default.
#[cfg(test)]
pub(crate) fn proptest_config(default_cases: u32) -> proptest::test_runner::Config {
    let mut cfg = proptest::test_runner::Config::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        cfg.cases = default_cases;
    } else {
        cfg.cases = cfg.cases.max(default_cases);
    }
    cfg
}
