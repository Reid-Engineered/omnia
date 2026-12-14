//! RON scenario fixture runner for every `TC` row in `wiring-plan.md` section 8 (`W4.1`).
//!
//! Every fixture lives in `tests/wiring/fixtures/<id>.ron` and specifies an initial schematic
//! document, an action (executed through real `omnia_doc::Doc::apply` commands and/or public
//! `omnia_doc` / `omnia_canvas` APIs), and the expected outcome/document.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use gpui::{
    Bounds, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    point, px, size,
};
use omnia_canvas::{
    Camera, SelectionState,
    tool::{
        DocStamp, DragGesture, FollowPreview, SegmentDragGesture, SegmentPreview, WireGesture,
        snap_radius_nm,
    },
};
use omnia_doc::{
    Change, Command, CommandError, Doc, FollowError, FollowPlan, GRID_NM, Isometry, ItemId, Label,
    LabelId, Orient, PIN_LATTICE_NM, Part, PartId, Pt, Rect, Run, RunFate, Snap, SymbolId, Wire,
    WireId, plan_follow,
    prefs::{FollowPolicy, SelectMode, WiringPrefs},
    route::{Axis, Blocker, SegmentDragPlan, plan_segment_drag},
    snap,
};
use serde::{Deserialize, Serialize};

/// Logical pixels per `GRID_NM` at 100% zoom (`K3`: 20 logical px per 2,540,000 nm).
pub const PX_NM_100: i32 = GRID_NM / 20;

/// Complete list of all 52 `TC` scenario IDs in `wiring-plan.md` section 8, in table order.
pub const EXPECTED_TC_IDS: &[&str] = &[
    "TC-move-01",
    "TC-move-02",
    "TC-move-03",
    "TC-move-04",
    "TC-move-05",
    "TC-move-06",
    "TC-move-07",
    "TC-move-08",
    "TC-move-09",
    "TC-move-10",
    "TC-move-11",
    "TC-move-12",
    "TC-move-13",
    "TC-move-14",
    "TC-move-15",
    "TC-move-16",
    "TC-move-17",
    "TC-count-01",
    "TC-count-02",
    "TC-snap-01",
    "TC-snap-02",
    "TC-snap-03",
    "TC-snap-04",
    "TC-snap-05",
    "TC-snap-06",
    "TC-snap-07",
    "TC-snap-08",
    "TC-snap-09",
    "TC-corner-01",
    "TC-corner-02",
    "TC-corner-03",
    "TC-corner-04",
    "TC-seg-01",
    "TC-seg-02",
    "TC-seg-03",
    "TC-seg-04",
    "TC-band-01",
    "TC-band-02",
    "TC-band-03",
    "TC-band-04",
    "TC-band-05",
    "TC-band-06",
    "TC-band-07",
    "TC-band-08",
    "TC-band-09",
    "TC-label-01",
    "TC-label-02",
    "TC-label-03",
    "TC-label-04",
    "TC-del-01",
    "TC-del-02",
    "TC-del-03",
];

fn default_true() -> bool {
    true
}

fn default_threshold() -> u16 {
    10
}

fn default_snap_grid() -> LengthSpec {
    LengthSpec::Grid(1)
}

fn default_snap_radius() -> LengthSpec {
    LengthSpec::Lattice(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum PtSpec {
    Grid(i32, i32),
    Lattice(i32, i32),
    Px100(i32, i32),
    Nm(i32, i32),
}

impl PtSpec {
    pub fn to_pt(self) -> Pt {
        match self {
            Self::Grid(x, y) => Pt {
                x: x * GRID_NM,
                y: y * GRID_NM,
            },
            Self::Lattice(x, y) => Pt {
                x: x * PIN_LATTICE_NM,
                y: y * PIN_LATTICE_NM,
            },
            Self::Px100(x, y) => Pt {
                x: x * PX_NM_100,
                y: y * PX_NM_100,
            },
            Self::Nm(x, y) => Pt { x, y },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum LengthSpec {
    Grid(i32),
    Lattice(i32),
    Px100(i32),
    Nm(i32),
}

impl LengthSpec {
    pub fn to_nm(self) -> i32 {
        match self {
            Self::Grid(v) => v * GRID_NM,
            Self::Lattice(v) => v * PIN_LATTICE_NM,
            Self::Px100(v) => v * PX_NM_100,
            Self::Nm(v) => v,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
pub enum OrientSpec {
    #[default]
    Identity,
    Rot90,
    Rot180,
    Rot270,
    FlipX,
    FlipXRot90,
    FlipY,
    FlipXRot270,
}

impl OrientSpec {
    pub fn to_orient(self) -> Orient {
        match self {
            Self::Identity => Orient::IDENTITY,
            Self::Rot90 => Orient::ROT_90,
            Self::Rot180 => Orient::ROT_180,
            Self::Rot270 => Orient::ROT_270,
            Self::FlipX => Orient::FLIP_X,
            Self::FlipXRot90 => Orient::FLIP_X_ROT_90,
            Self::FlipY => Orient::FLIP_Y,
            Self::FlipXRot270 => Orient::FLIP_X_ROT_270,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PartSpec {
    #[serde(default)]
    pub symbol: u16,
    pub at: PtSpec,
    #[serde(default)]
    pub orient: OrientSpec,
    pub designator: String,
    #[serde(default)]
    pub value: String,
    pub pins: Vec<PtSpec>,
    pub bounds: (PtSpec, PtSpec),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct LabelSpec {
    pub at: PtSpec,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
pub struct DocSpec {
    #[serde(default)]
    pub parts: Vec<PartSpec>,
    #[serde(default)]
    pub wires: Vec<(PtSpec, PtSpec)>,
    #[serde(default)]
    pub labels: Vec<LabelSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub enum ItemSpec {
    Part(u32),
    Wire(u32),
    Label(u32),
}

impl ItemSpec {
    pub fn to_item_id(self) -> ItemId {
        match self {
            Self::Part(id) => ItemId::Part(PartId(id)),
            Self::Wire(id) => ItemId::Wire(WireId(id)),
            Self::Label(id) => ItemId::Label(LabelId(id)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct PolicySpec {
    #[serde(default = "default_true")]
    pub follow_on_move: bool,
    #[serde(default = "default_threshold")]
    pub pin_threshold: u16,
    #[serde(default)]
    pub alt: bool,
}

impl Default for PolicySpec {
    fn default() -> Self {
        Self {
            follow_on_move: true,
            pin_threshold: 10,
            alt: false,
        }
    }
}

impl PolicySpec {
    pub fn to_policy(self) -> Result<FollowPolicy, String> {
        FollowPolicy::new(self.follow_on_move, self.pin_threshold, self.alt)
            .map_err(|e| format!("invalid FollowPolicy: {e:?}"))
    }

    pub fn to_prefs(self) -> Result<WiringPrefs, String> {
        WiringPrefs::new(
            self.follow_on_move,
            self.pin_threshold,
            SelectMode::Intersecting,
            false,
        )
        .map_err(|e| format!("invalid WiringPrefs: {e:?}"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum AxisSpec {
    Horizontal,
    Vertical,
}

impl AxisSpec {
    pub fn to_axis(self) -> Axis {
        match self {
            Self::Horizontal => Axis::Horizontal,
            Self::Vertical => Axis::Vertical,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum SelectModeSpec {
    Intersecting,
    Enclosed,
}

impl SelectModeSpec {
    pub fn to_mode(self) -> SelectMode {
        match self {
            Self::Intersecting => SelectMode::Intersecting,
            Self::Enclosed => SelectMode::Enclosed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum RunFateSpec {
    Translated,
    Rerouted,
    Detached,
}

impl RunFateSpec {
    pub fn to_fate(self) -> RunFate {
        match self {
            Self::Translated => RunFate::Translated,
            Self::Rerouted => RunFate::Rerouted,
            Self::Detached => RunFate::Detached,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum ExpectedSnap {
    Pin { part: u32, pin: usize, at: PtSpec },
    WireEnd { wire: u32, at: PtSpec },
    Junction { at: PtSpec },
    WireBody { wire: u32, at: PtSpec },
    Grid(PtSpec),
}

impl ExpectedSnap {
    pub fn to_snap(self) -> Snap {
        match self {
            Self::Pin { part, pin, at } => Snap::Pin {
                part: PartId(part),
                pin,
                at: at.to_pt(),
            },
            Self::WireEnd { wire, at } => Snap::WireEnd {
                wire: WireId(wire),
                at: at.to_pt(),
            },
            Self::Junction { at } => Snap::Junction { at: at.to_pt() },
            Self::WireBody { wire, at } => Snap::WireBody {
                wire: WireId(wire),
                at: at.to_pt(),
            },
            Self::Grid(at) => Snap::Grid(at.to_pt()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SnapProbeSpec {
    pub cursor: PtSpec,
    #[serde(default = "default_snap_grid")]
    pub grid: LengthSpec,
    #[serde(default = "default_snap_radius")]
    pub radius: LengthSpec,
    #[serde(default)]
    pub reverse_index_order: bool,
    pub expected: ExpectedSnap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum SnapClassSpec {
    Pin,
    WireEnd,
    Junction,
    WireBody,
    Grid,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct ZoomProbeSpec {
    pub world_target: PtSpec,
    pub offset_px: (f64, f64),
    pub expected_class: SnapClassSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum CornerStepSpec {
    MoveTo {
        at: PtSpec,
        expected_first_leg: AxisSpec,
    },
    FlipSpace {
        expected_first_leg: AxisSpec,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub enum ScenarioAction {
    Move {
        items: Vec<ItemSpec>,
        delta: PtSpec,
        #[serde(default)]
        policy: PolicySpec,
        #[serde(default)]
        check_reversed_items: bool,
        #[serde(default)]
        check_drag_preview: bool,
    },
    Reorient {
        items: Vec<ItemSpec>,
        pivot: PtSpec,
        by: OrientSpec,
        #[serde(default)]
        policy: PolicySpec,
    },
    DragSegment {
        wire: u32,
        offset: LengthSpec,
        #[serde(default)]
        check_gesture: bool,
    },
    Delete {
        items: Vec<ItemSpec>,
        with_wires: bool,
    },
    CountConnectedPins {
        part: u32,
    },
    Snap {
        probes: Vec<SnapProbeSpec>,
    },
    SnapAtZoom {
        zooms: Vec<f64>,
        probes: Vec<ZoomProbeSpec>,
    },
    WireCorner {
        start: PtSpec,
        steps: Vec<CornerStepSpec>,
        commit_at: PtSpec,
        #[serde(default = "default_snap_radius")]
        snap_radius: LengthSpec,
    },
    RubberBand {
        mode: SelectModeSpec,
        #[serde(default)]
        initial_selection: Vec<ItemSpec>,
        drag_start: PtSpec,
        drag_end: PtSpec,
        #[serde(default)]
        shift: bool,
        expected_selection: Vec<ItemSpec>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum ExpectedBlocker {
    Pin { part: u32, pin: usize },
    AnyPin,
    WireEnd(u32),
    WireBody(u32),
    Label(u32),
    Overlap(u32),
    Sheet,
}

impl ExpectedBlocker {
    fn matches(self, actual: Blocker) -> bool {
        match (self, actual) {
            (
                Self::Pin { part, pin },
                Blocker::Pin {
                    part: ap,
                    pin: apin,
                },
            ) => PartId(part) == ap && pin == apin,
            (Self::AnyPin, Blocker::Pin { .. }) => true,
            (Self::WireEnd(w), Blocker::WireEnd(aw)) => WireId(w) == aw,
            (Self::WireBody(w), Blocker::WireBody(aw)) => WireId(w) == aw,
            (Self::Label(l), Blocker::Label(al)) => LabelId(l) == al,
            (Self::Overlap(w), Blocker::Overlap(aw)) => WireId(w) == aw,
            (Self::Sheet, Blocker::Sheet) => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum ExpectedRefusal {
    FollowNoRoute(ExpectedBlocker),
    Segment(ExpectedBlocker),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct NetPairCheck {
    pub a: PtSpec,
    pub b: PtSpec,
    pub same_net: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum ExpectedOutcome {
    DocChanged {
        doc: DocSpec,
        #[serde(default)]
        fates: Option<Vec<(PtSpec, RunFateSpec)>>,
        #[serde(default)]
        net_checks: Vec<NetPairCheck>,
        #[serde(default)]
        kept_wire_ids: Vec<u32>,
        #[serde(default)]
        run_wire_count: Option<(u32, usize)>,
        #[serde(default = "default_true")]
        check_undo_redo: bool,
    },
    Refused {
        error: ExpectedRefusal,
    },
    Count {
        count: u16,
        #[serde(default)]
        net_checks: Vec<NetPairCheck>,
    },
    SnapMatch,
    SelectionMatch,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct ScenarioFixture {
    pub id: String,
    pub description: String,
    pub initial: DocSpec,
    pub action: ScenarioAction,
    pub expected: ExpectedOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioReport {
    pub id: String,
    pub passed: bool,
    pub detail: String,
}

pub fn workspace_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("tests/wiring lives two levels below workspace root")
        .to_path_buf()
}

pub fn fixtures_dir() -> PathBuf {
    workspace_root().join("tests/wiring/fixtures")
}

/// Loads every `.ron` fixture from `tests/wiring/fixtures/` in deterministic `EXPECTED_TC_IDS`
/// order, validating that every `TC` row in `wiring-plan.md` section 8 has a matching file and
/// that no unexpected or duplicate fixture files exist.
pub fn load_all_fixtures() -> Result<Vec<ScenarioFixture>, String> {
    let dir = fixtures_dir();
    let mut by_id: BTreeMap<String, ScenarioFixture> = BTreeMap::new();
    let entries = fs::read_dir(&dir)
        .map_err(|e| format!("failed to read fixtures dir {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read_dir entry failed: {e}"))?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("ron") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| format!("non-UTF8 fixture filename: {}", path.display()))?;
        let text = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let fixture: ScenarioFixture = ron::de::from_str(&text)
            .map_err(|e| format!("failed to parse RON {}: {e}", path.display()))?;
        if fixture.id != stem {
            return Err(format!(
                "fixture {} declares id {:?} instead of {:?}",
                path.display(),
                fixture.id,
                stem
            ));
        }
        if by_id.insert(fixture.id.clone(), fixture).is_some() {
            return Err(format!("duplicate fixture id {stem}"));
        }
    }

    let expected_set: BTreeSet<&str> = EXPECTED_TC_IDS.iter().copied().collect();
    for id in EXPECTED_TC_IDS {
        if !by_id.contains_key(*id) {
            return Err(format!("missing fixture for {id}"));
        }
    }
    for id in by_id.keys() {
        if !expected_set.contains(id.as_str()) {
            return Err(format!(
                "unexpected fixture id {id} not in wiring-plan.md section 8"
            ));
        }
    }

    let mut ordered = Vec::with_capacity(EXPECTED_TC_IDS.len());
    for id in EXPECTED_TC_IDS {
        ordered.push(
            by_id
                .remove(*id)
                .ok_or_else(|| format!("missing fixture {id}"))?,
        );
    }
    Ok(ordered)
}

pub fn build_doc(spec: &DocSpec) -> Result<Doc, String> {
    let mut parts = Vec::with_capacity(spec.parts.len());
    for part in &spec.parts {
        let p = Part {
            symbol: SymbolId(part.symbol),
            at: part.at.to_pt(),
            orient: part.orient.to_orient(),
            designator: part.designator.clone().into(),
            value: part.value.clone().into(),
        };
        let pins: Vec<Pt> = part.pins.iter().map(|pt| pt.to_pt()).collect();
        let bounds = Rect::from_points(part.bounds.0.to_pt(), part.bounds.1.to_pt())
            .map_err(|e| format!("invalid bounds for part {}: {e:?}", part.designator))?;
        parts.push((p, pins, bounds));
    }
    let wires: Vec<Wire> = spec
        .wires
        .iter()
        .map(|(a, b)| Wire {
            a: a.to_pt(),
            b: b.to_pt(),
        })
        .collect();
    let labels: Vec<Label> = spec
        .labels
        .iter()
        .map(|l| Label {
            at: l.at.to_pt(),
            text: l.text.clone().into(),
        })
        .collect();
    Doc::from_items(parts, wires, labels).map_err(|e| format!("Doc::from_items failed: {e:?}"))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CanonPart {
    symbol: u16,
    at: (i32, i32),
    orient: u8,
    designator: String,
    value: String,
    pins: Vec<(i32, i32)>,
    bounds: ((i32, i32), (i32, i32)),
}

fn pt_pair(p: Pt) -> (i32, i32) {
    (p.x, p.y)
}

fn canon_wire(w: Wire) -> ((i32, i32), (i32, i32)) {
    let a = pt_pair(w.a);
    let b = pt_pair(w.b);
    if a <= b { (a, b) } else { (b, a) }
}

fn verify_doc_matches(actual: &Doc, expected: &DocSpec) -> Result<(), String> {
    #[cfg(debug_assertions)]
    actual.assert_normal_form();

    let expected_doc = build_doc(expected)?;

    let mut actual_parts: Vec<CanonPart> = actual
        .parts()
        .map(|(id, p)| {
            let pins = actual
                .pins(id)
                .expect("live part has pins")
                .iter()
                .map(|&pt| pt_pair(pt))
                .collect();
            let b = actual.part_body(id).expect("live part has bounds");
            CanonPart {
                symbol: p.symbol.raw(),
                at: pt_pair(p.at),
                orient: p.orient.to_raw(),
                designator: p.designator.to_string(),
                value: p.value.to_string(),
                pins,
                bounds: (pt_pair(b.min), pt_pair(b.max)),
            }
        })
        .collect();
    actual_parts.sort();

    let mut expected_parts: Vec<CanonPart> = expected_doc
        .parts()
        .map(|(id, p)| {
            let pins = expected_doc
                .pins(id)
                .expect("expected part has pins")
                .iter()
                .map(|&pt| pt_pair(pt))
                .collect();
            let b = expected_doc
                .part_body(id)
                .expect("expected part has bounds");
            CanonPart {
                symbol: p.symbol.raw(),
                at: pt_pair(p.at),
                orient: p.orient.to_raw(),
                designator: p.designator.to_string(),
                value: p.value.to_string(),
                pins,
                bounds: (pt_pair(b.min), pt_pair(b.max)),
            }
        })
        .collect();
    expected_parts.sort();

    if actual_parts != expected_parts {
        return Err(format!(
            "parts mismatch:\n  actual:   {actual_parts:?}\n  expected: {expected_parts:?}"
        ));
    }

    let mut actual_wires: Vec<((i32, i32), (i32, i32))> =
        actual.wires().map(|(_, &w)| canon_wire(w)).collect();
    actual_wires.sort();
    let mut expected_wires: Vec<((i32, i32), (i32, i32))> =
        expected_doc.wires().map(|(_, &w)| canon_wire(w)).collect();
    expected_wires.sort();

    if actual_wires != expected_wires {
        return Err(format!(
            "wires mismatch:\n  actual:   {actual_wires:?}\n  expected: {expected_wires:?}"
        ));
    }

    let mut actual_labels: Vec<((i32, i32), String)> = actual
        .labels()
        .map(|(_, l)| (pt_pair(l.at), l.text.to_string()))
        .collect();
    actual_labels.sort();
    let mut expected_labels: Vec<((i32, i32), String)> = expected_doc
        .labels()
        .map(|(_, l)| (pt_pair(l.at), l.text.to_string()))
        .collect();
    expected_labels.sort();

    if actual_labels != expected_labels {
        return Err(format!(
            "labels mismatch:\n  actual:   {actual_labels:?}\n  expected: {expected_labels:?}"
        ));
    }

    Ok(())
}

fn verify_net_checks(doc: &Doc, checks: &[NetPairCheck]) -> Result<(), String> {
    for check in checks {
        let a = check.a.to_pt();
        let b = check.b.to_pt();
        let net_a = doc.net_at(a);
        let net_b = doc.net_at(b);
        if check.same_net {
            if net_a.is_none() || net_a != net_b {
                return Err(format!(
                    "expected same net at {a:?} ({net_a:?}) and {b:?} ({net_b:?})"
                ));
            }
        } else if net_a == net_b {
            return Err(format!(
                "expected different nets at {a:?} ({net_a:?}) and {b:?} ({net_b:?})"
            ));
        }
    }
    Ok(())
}

fn verify_undo_redo(initial: &Doc, doc: &mut Doc) -> Result<(), String> {
    let after = doc.fork();
    let Some(_) = doc.undo() else {
        return Err("expected one undo step, got None".into());
    };
    if !doc.content_eq(initial) {
        return Err("undo did not restore initial document content".into());
    }
    #[cfg(debug_assertions)]
    doc.assert_normal_form();
    if doc.undo().is_some() {
        return Err("expected exactly one undo step, found extra undo entry".into());
    }
    let Some(_) = doc.redo() else {
        return Err("redo after undo returned None".into());
    };
    if !doc.content_eq(&after) {
        return Err("redo did not restore post-command document content".into());
    }
    #[cfg(debug_assertions)]
    doc.assert_normal_form();
    Ok(())
}

fn verify_doc_changed_outcome(
    initial: &Doc,
    doc: &mut Doc,
    plan_fates: Option<&[(Pt, RunFate)]>,
    expected: &ExpectedOutcome,
) -> Result<String, String> {
    let ExpectedOutcome::DocChanged {
        doc: expected_spec,
        fates,
        net_checks,
        kept_wire_ids,
        run_wire_count,
        check_undo_redo,
    } = expected
    else {
        return Err(format!("expected {expected:?}, got successful edit"));
    };

    if let (Some(expected_fates), Some(actual_fates)) = (fates, plan_fates) {
        let converted: Vec<(Pt, RunFate)> = expected_fates
            .iter()
            .map(|(pt, f)| (pt.to_pt(), f.to_fate()))
            .collect();
        if actual_fates != converted.as_slice() {
            return Err(format!(
                "fates mismatch: actual {actual_fates:?}, expected {converted:?}"
            ));
        }
    }

    verify_doc_matches(doc, expected_spec)?;
    verify_net_checks(doc, net_checks)?;

    for &wid in kept_wire_ids {
        if doc.wire(WireId(wid)).is_none() {
            return Err(format!("expected WireId({wid}) to remain live"));
        }
    }
    if let Some((wid, expected_len)) = run_wire_count {
        let mut run = Run::default();
        doc.run_through(WireId(*wid), &mut run);
        if run.wires.len() != *expected_len {
            return Err(format!(
                "expected run through WireId({wid}) to have {expected_len} segments, got {}",
                run.wires.len()
            ));
        }
    }
    if *check_undo_redo {
        verify_undo_redo(initial, doc)?;
    }

    Ok(format!(
        "{} parts, {} wires, {} labels",
        doc.parts().count(),
        doc.wires().count(),
        doc.labels().count()
    ))
}

fn verify_refusal(
    initial: &Doc,
    doc: &Doc,
    actual: CommandError,
    expected: &ExpectedOutcome,
) -> Result<String, String> {
    if doc != initial {
        return Err("WINV4 violated: refused command mutated document".into());
    }
    let ExpectedOutcome::Refused { error } = expected else {
        return Err(format!("expected {expected:?}, got error {actual:?}"));
    };
    match (error, actual) {
        (
            ExpectedRefusal::FollowNoRoute(eb),
            CommandError::Follow(FollowError::NoRoute { blocker, .. }),
        ) if eb.matches(blocker) => Ok(format!("refused ({blocker:?}), doc unchanged")),
        (ExpectedRefusal::Segment(eb), CommandError::Segment(blocker)) if eb.matches(blocker) => {
            Ok(format!("refused ({blocker:?}), doc unchanged"))
        }
        (expected_err, actual_err) => Err(format!(
            "refusal mismatch: expected {expected_err:?}, got {actual_err:?}"
        )),
    }
}

fn check_snap_class(snap_res: Option<Snap>) -> SnapClassSpec {
    match snap_res.expect("WireGesture must record a snap") {
        Snap::Pin { .. } => SnapClassSpec::Pin,
        Snap::WireEnd { .. } => SnapClassSpec::WireEnd,
        Snap::Junction { .. } => SnapClassSpec::Junction,
        Snap::WireBody { .. } => SnapClassSpec::WireBody,
        Snap::Grid(_) => SnapClassSpec::Grid,
    }
}

fn default_viewport() -> Bounds<Pixels> {
    Bounds {
        origin: point(px(0.0), px(0.0)),
        size: size(px(800.0), px(600.0)),
    }
}

fn mouse_down(at: Point<Pixels>, shift: bool) -> MouseDownEvent {
    MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: if shift {
            Modifiers::shift()
        } else {
            Modifiers::none()
        },
        click_count: 1,
        ..Default::default()
    }
}

fn mouse_move(at: Point<Pixels>, shift: bool) -> MouseMoveEvent {
    MouseMoveEvent {
        position: at,
        pressed_button: Some(MouseButton::Left),
        modifiers: if shift {
            Modifiers::shift()
        } else {
            Modifiers::none()
        },
    }
}

fn mouse_up(at: Point<Pixels>, shift: bool) -> MouseUpEvent {
    MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: if shift {
            Modifiers::shift()
        } else {
            Modifiers::none()
        },
        click_count: 1,
    }
}

fn run_move_action(
    fixture: &ScenarioFixture,
    initial: &Doc,
    doc: &mut Doc,
) -> Result<String, String> {
    let ScenarioAction::Move {
        items,
        delta,
        policy: policy_spec,
        check_reversed_items,
        check_drag_preview,
    } = &fixture.action
    else {
        return Err("run_move_action called for non-Move action".into());
    };
    let policy_spec = *policy_spec;
    let check_reversed_items = *check_reversed_items;
    let check_drag_preview = *check_drag_preview;
    let policy = policy_spec.to_policy()?;
    let delta_pt = delta.to_pt();
    let item_ids: Vec<ItemId> = items.iter().map(|i| i.to_item_id()).collect();

    let mut plan = FollowPlan::default();
    let plan_res = plan_follow(
        doc,
        &item_ids,
        Isometry::Translate(delta_pt),
        policy,
        &mut plan,
    );

    if check_drag_preview {
        let prefs = policy_spec.to_prefs()?;
        let gesture = DragGesture::for_preview(
            doc,
            item_ids.clone(),
            delta_pt,
            Orient::IDENTITY,
            DocStamp {
                key: 1,
                revision: doc.revision(),
            },
            prefs,
            policy_spec.alt,
        )
        .ok_or("DragGesture::for_preview returned None")?;
        match &fixture.expected {
            ExpectedOutcome::Refused {
                error: ExpectedRefusal::FollowNoRoute(eb),
            } => {
                if !gesture.is_refused() {
                    return Err("expected DragGesture to be refused".into());
                }
                let Some(blocker) = gesture.blocker() else {
                    return Err("expected DragGesture to expose blocker".into());
                };
                if !eb.matches(blocker) {
                    return Err(format!(
                        "DragGesture blocker mismatch: expected {eb:?}, got {blocker:?}"
                    ));
                }
            }
            ExpectedOutcome::DocChanged { .. } => {
                if !matches!(
                    gesture.preview(),
                    FollowPreview::Accepted | FollowPreview::None
                ) {
                    return Err(format!(
                        "expected DragGesture accepted, got {:?}",
                        gesture.preview()
                    ));
                }
            }
            other => {
                return Err(format!(
                    "unexpected expected outcome {other:?} for Move with check_drag_preview"
                ));
            }
        }
    }

    let cmd_res = doc.apply(Command::Move {
        items: item_ids.clone(),
        delta: delta_pt,
        follow: policy,
    });

    match cmd_res {
        Ok(Change { .. }) => {
            if let Err(err) = plan_res {
                return Err(format!(
                    "Command::Move succeeded but plan_follow returned {err:?}"
                ));
            }
            let summary =
                verify_doc_changed_outcome(initial, doc, Some(&plan.fates), &fixture.expected)?;
            if check_reversed_items {
                let mut rev_doc = build_doc(&fixture.initial)?;
                let mut rev_items = item_ids;
                rev_items.reverse();
                let mut rev_plan = FollowPlan::default();
                plan_follow(
                    &rev_doc,
                    &rev_items,
                    Isometry::Translate(delta_pt),
                    policy,
                    &mut rev_plan,
                )
                .map_err(|e| format!("reversed plan_follow failed: {e:?}"))?;
                if rev_plan != plan {
                    return Err(format!(
                        "WINV6: reversed item order changed FollowPlan: {rev_plan:?} vs {plan:?}"
                    ));
                }
                rev_doc
                    .apply(Command::Move {
                        items: rev_items,
                        delta: delta_pt,
                        follow: policy,
                    })
                    .map_err(|e| format!("reversed Command::Move failed: {e:?}"))?;
                if !rev_doc.content_eq(doc) {
                    return Err("reversed item order produced different document content".into());
                }
            }
            Ok(summary)
        }
        Err(err) => verify_refusal(initial, doc, err, &fixture.expected),
    }
}

fn run_snap_action(
    fixture: &ScenarioFixture,
    initial: &Doc,
    doc: &Doc,
    probes: &[SnapProbeSpec],
) -> Result<String, String> {
    if !matches!(fixture.expected, ExpectedOutcome::SnapMatch) {
        return Err(format!(
            "Snap action requires ExpectedOutcome::SnapMatch, got {:?}",
            fixture.expected
        ));
    }
    let mut scratch = Vec::new();
    for (idx, probe) in probes.iter().enumerate() {
        let cursor = probe.cursor.to_pt();
        let grid = probe.grid.to_nm();
        let radius = probe.radius.to_nm();
        let expected = probe.expected.to_snap();
        let actual = snap(doc, cursor, grid, radius, &mut scratch);
        if actual != expected {
            return Err(format!(
                "probe #{idx}: snap returned {actual:?}, expected {expected:?}"
            ));
        }
        if probe.reverse_index_order {
            // Re-insert every part in reverse ID order using Delete + Undo so spatial index
            // incidence order reverses while PartIds stay identical.
            let mut reordered = doc.fork();
            let part_ids: Vec<PartId> = reordered.parts().map(|(id, _)| id).collect();
            for &pid in &part_ids {
                reordered
                    .apply(Command::Delete {
                        items: vec![ItemId::Part(pid)],
                        with_wires: false,
                    })
                    .map_err(|e| format!("reverse_index_order delete failed: {e:?}"))?;
            }
            for _ in &part_ids {
                reordered
                    .undo()
                    .ok_or("reverse_index_order undo returned None")?;
            }
            let rev_actual = snap(&reordered, cursor, grid, radius, &mut scratch);
            if rev_actual != expected {
                return Err(format!(
                    "probe #{idx} (reversed spatial index): got {rev_actual:?}, expected {expected:?}"
                ));
            }
            // Also rebuild with reversed part creation order and confirm PartId(0) still wins.
            let mut rev_spec = fixture.initial.clone();
            rev_spec.parts.reverse();
            let rev_built = build_doc(&rev_spec)?;
            let rev_built_snap = snap(&rev_built, cursor, grid, radius, &mut scratch);
            let expected_rev_id = match rev_built_snap {
                Snap::Pin { part, .. } => part == PartId(0),
                _ => false,
            };
            if !expected_rev_id {
                return Err(format!(
                    "probe #{idx} (reversed PartId creation): expected PartId(0) to win, got {rev_built_snap:?}"
                ));
            }
        }
    }
    if doc != initial {
        return Err("Snap action unexpectedly modified document".into());
    }
    Ok(format!("{} snap probe(s) matched", probes.len()))
}

fn run_snap_at_zoom_action(
    fixture: &ScenarioFixture,
    initial: &Doc,
    doc: &Doc,
    zooms: &[f64],
    probes: &[ZoomProbeSpec],
) -> Result<String, String> {
    if !matches!(fixture.expected, ExpectedOutcome::SnapMatch) {
        return Err(format!(
            "SnapAtZoom requires ExpectedOutcome::SnapMatch, got {:?}",
            fixture.expected
        ));
    }
    let viewport = default_viewport();
    let mut scratch = Vec::new();
    for &zoom in zooms {
        let cam = Camera::new(Pt::ZERO, zoom, viewport);
        let radius = snap_radius_nm(&cam);
        for (idx, probe) in probes.iter().enumerate() {
            let origin = cam.world_to_screen(probe.world_target.to_pt());
            let cursor = cam.screen_to_world(point(
                origin.x + probe.offset_px.0,
                origin.y + probe.offset_px.1,
            ));
            let mut g = WireGesture::default();
            g.update_cursor(Some(doc), cursor, radius, &mut scratch);
            let actual_class = check_snap_class(g.snap);
            if actual_class != probe.expected_class {
                return Err(format!(
                    "zoom {zoom} probe #{idx}: got {actual_class:?} ({:?}), expected {:?}",
                    g.snap, probe.expected_class
                ));
            }
            let direct = snap(doc, cursor, GRID_NM, radius, &mut scratch);
            if check_snap_class(Some(direct)) != probe.expected_class {
                return Err(format!(
                    "zoom {zoom} probe #{idx} direct snap mismatch: {direct:?}"
                ));
            }
        }
    }
    if doc != initial {
        return Err("SnapAtZoom unexpectedly modified document".into());
    }
    Ok(format!(
        "{} zoom(s) x {} probe(s) invariant",
        zooms.len(),
        probes.len()
    ))
}

fn run_wire_corner_action(
    fixture: &ScenarioFixture,
    initial: &Doc,
    doc: &mut Doc,
    start: PtSpec,
    steps: &[CornerStepSpec],
    commit_at: PtSpec,
    snap_radius: LengthSpec,
) -> Result<String, String> {
    let radius = snap_radius.to_nm();
    let mut scratch = Vec::new();
    let mut g = WireGesture::default();
    let (commit, _) = g.click(doc, 1, start.to_pt(), radius, &mut scratch);
    if commit.is_some() {
        return Err("first WireGesture click unexpectedly emitted a commit".into());
    }

    for (idx, step) in steps.iter().enumerate() {
        match step {
            CornerStepSpec::MoveTo {
                at,
                expected_first_leg,
            } => {
                g.update_cursor(Some(doc), at.to_pt(), radius, &mut scratch);
                let expected = Some(expected_first_leg.to_axis());
                if g.first_leg != expected {
                    return Err(format!(
                        "step #{idx} MoveTo: first_leg = {:?}, expected {expected:?}",
                        g.first_leg
                    ));
                }
            }
            CornerStepSpec::FlipSpace { expected_first_leg } => {
                if !g.flip_corner(Some(doc), &mut scratch) {
                    return Err(format!("step #{idx} FlipSpace: flip_corner returned false"));
                }
                let expected = Some(expected_first_leg.to_axis());
                if g.first_leg != expected {
                    return Err(format!(
                        "step #{idx} FlipSpace: first_leg = {:?}, expected {expected:?}",
                        g.first_leg
                    ));
                }
            }
        }
    }

    let (Some(commit), _) = g.click(doc, 1, commit_at.to_pt(), radius, &mut scratch) else {
        return Err("final WireGesture click did not emit Command::AddWires".into());
    };
    doc.apply(commit.command)
        .map_err(|e| format!("AddWires failed: {e:?}"))?;
    verify_doc_changed_outcome(initial, doc, None, &fixture.expected)
}

fn run_drag_segment_action(
    fixture: &ScenarioFixture,
    initial: &Doc,
    doc: &mut Doc,
    wire: u32,
    offset: LengthSpec,
    check_gesture: bool,
) -> Result<String, String> {
    let wire_id = WireId(wire);
    let offset_nm = offset.to_nm();

    let mut plan = SegmentDragPlan::default();
    let plan_res = plan_segment_drag(doc, wire_id, offset_nm, &mut plan);

    if check_gesture {
        let gesture = SegmentDragGesture::for_preview(
            doc,
            wire_id,
            offset_nm,
            DocStamp {
                key: 1,
                revision: doc.revision(),
            },
        )
        .ok_or("SegmentDragGesture::for_preview returned None")?;
        match &fixture.expected {
            ExpectedOutcome::Refused {
                error: ExpectedRefusal::Segment(eb),
            } => {
                if !gesture.is_refused() {
                    return Err("expected SegmentDragGesture to be refused".into());
                }
                let Some(blocker) = gesture.blocker() else {
                    return Err("expected SegmentDragGesture to expose blocker".into());
                };
                if !eb.matches(blocker) {
                    return Err(format!(
                        "SegmentDragGesture blocker mismatch: expected {eb:?}, got {blocker:?}"
                    ));
                }
                if gesture.command().is_some() {
                    return Err("refused SegmentDragGesture must return command() == None".into());
                }
            }
            ExpectedOutcome::DocChanged { .. } => {
                if gesture.preview() != SegmentPreview::Accepted {
                    return Err(format!(
                        "expected SegmentDragGesture accepted, got {:?}",
                        gesture.preview()
                    ));
                }
                if gesture.command().is_none() {
                    return Err("accepted non-zero SegmentDragGesture returned no command".into());
                }
            }
            other => {
                return Err(format!(
                    "unexpected expected outcome {other:?} for DragSegment"
                ));
            }
        }
    }

    match doc.apply(Command::DragSegment {
        wire: wire_id,
        offset: offset_nm,
    }) {
        Ok(_) => {
            plan_res
                .map_err(|e| format!("Command::DragSegment succeeded but plan failed: {e:?}"))?;
            verify_doc_changed_outcome(initial, doc, None, &fixture.expected)
        }
        Err(err) => verify_refusal(initial, doc, err, &fixture.expected),
    }
}

fn run_rubber_band_action(
    fixture: &ScenarioFixture,
    initial: &Doc,
    doc: &Doc,
) -> Result<String, String> {
    let ScenarioAction::RubberBand {
        mode,
        initial_selection,
        drag_start,
        drag_end,
        shift,
        expected_selection,
    } = &fixture.action
    else {
        return Err("run_rubber_band_action called for non-RubberBand action".into());
    };
    let mode = *mode;
    let drag_start = *drag_start;
    let drag_end = *drag_end;
    let shift = *shift;
    if !matches!(fixture.expected, ExpectedOutcome::SelectionMatch) {
        return Err(format!(
            "RubberBand requires ExpectedOutcome::SelectionMatch, got {:?}",
            fixture.expected
        ));
    }
    let cam = Camera::new(Pt::ZERO, 1.0, default_viewport());
    let mut state = SelectionState::new(mode.to_mode());
    if !initial_selection.is_empty() {
        state.set_selection(initial_selection.iter().map(|i| i.to_item_id()));
    }
    let s0 = cam.world_to_pixels(drag_start.to_pt());
    let s1 = cam.world_to_pixels(drag_end.to_pt());

    let u_down = state.mouse_down(doc, &cam, &mouse_down(s0, shift));
    if !u_down.started_drag {
        return Err(format!(
            "rubber-band mouse_down at {:?} hit an item instead of starting drag",
            drag_start.to_pt()
        ));
    }
    let u_move = state.mouse_move(doc, &cam, &mouse_move(s1, shift));
    if !u_move.visual_changed {
        return Err("rubber-band mouse_move did not mark visual_changed".into());
    }
    let u_up = state.mouse_up(doc, &cam, &mouse_up(s1, shift));
    if !u_up.ended_drag {
        return Err("rubber-band mouse_up did not end drag".into());
    }
    if state.rubber_band().is_some() {
        return Err("rubber-band still active after mouse_up".into());
    }

    let expected_ids: Vec<ItemId> = expected_selection.iter().map(|i| i.to_item_id()).collect();
    if state.selection() != expected_ids.as_slice() {
        return Err(format!(
            "selection mismatch: actual {:?}, expected {expected_ids:?}",
            state.selection()
        ));
    }
    if doc != initial {
        return Err("RubberBand unexpectedly modified document".into());
    }
    Ok(format!("selected {:?}", state.selection()))
}

/// Executes a single `ScenarioFixture` through real `Doc` / `omnia_canvas` APIs.
pub fn run_scenario(fixture: &ScenarioFixture) -> ScenarioReport {
    let result = (|| -> Result<String, String> {
        let initial = build_doc(&fixture.initial)?;
        let mut doc = initial.fork();

        match &fixture.action {
            ScenarioAction::Move { .. } => run_move_action(fixture, &initial, &mut doc),
            ScenarioAction::Reorient {
                items,
                pivot,
                by,
                policy,
            } => {
                let follow = policy.to_policy()?;
                let item_ids: Vec<ItemId> = items.iter().map(|i| i.to_item_id()).collect();
                let pivot_pt = pivot.to_pt();
                let orient = by.to_orient();
                let mut plan = FollowPlan::default();
                let plan_res = plan_follow(
                    &doc,
                    &item_ids,
                    Isometry::Reorient {
                        pivot: pivot_pt,
                        by: orient,
                    },
                    follow,
                    &mut plan,
                );
                match doc.apply(Command::Reorient {
                    items: item_ids,
                    pivot: pivot_pt,
                    by: orient,
                    follow,
                }) {
                    Ok(_) => {
                        plan_res.map_err(|e| {
                            format!("Command::Reorient succeeded but plan_follow failed: {e:?}")
                        })?;
                        verify_doc_changed_outcome(
                            &initial,
                            &mut doc,
                            Some(&plan.fates),
                            &fixture.expected,
                        )
                    }
                    Err(err) => verify_refusal(&initial, &doc, err, &fixture.expected),
                }
            }
            ScenarioAction::DragSegment {
                wire,
                offset,
                check_gesture,
            } => {
                run_drag_segment_action(fixture, &initial, &mut doc, *wire, *offset, *check_gesture)
            }
            ScenarioAction::Delete { items, with_wires } => {
                let item_ids: Vec<ItemId> = items.iter().map(|i| i.to_item_id()).collect();
                match doc.apply(Command::Delete {
                    items: item_ids,
                    with_wires: *with_wires,
                }) {
                    Ok(_) => {
                        verify_doc_changed_outcome(&initial, &mut doc, None, &fixture.expected)
                    }
                    Err(err) => verify_refusal(&initial, &doc, err, &fixture.expected),
                }
            }
            ScenarioAction::CountConnectedPins { part } => {
                let ExpectedOutcome::Count { count, net_checks } = &fixture.expected else {
                    return Err(format!(
                        "CountConnectedPins requires ExpectedOutcome::Count, got {:?}",
                        fixture.expected
                    ));
                };
                let actual = doc.connected_pins(PartId(*part));
                if actual != *count {
                    return Err(format!(
                        "connected_pins(PartId({part})) = {actual}, expected {count}"
                    ));
                }
                verify_net_checks(&doc, net_checks)?;
                if doc != initial {
                    return Err("CountConnectedPins unexpectedly modified document".into());
                }
                Ok(format!("connected_pins = {actual}"))
            }
            ScenarioAction::Snap { probes } => run_snap_action(fixture, &initial, &doc, probes),
            ScenarioAction::SnapAtZoom { zooms, probes } => {
                run_snap_at_zoom_action(fixture, &initial, &doc, zooms, probes)
            }
            ScenarioAction::WireCorner {
                start,
                steps,
                commit_at,
                snap_radius,
            } => run_wire_corner_action(
                fixture,
                &initial,
                &mut doc,
                *start,
                steps,
                *commit_at,
                *snap_radius,
            ),
            ScenarioAction::RubberBand { .. } => run_rubber_band_action(fixture, &initial, &doc),
        }
    })();

    match result {
        Ok(detail) => ScenarioReport {
            id: fixture.id.clone(),
            passed: true,
            detail,
        },
        Err(detail) => ScenarioReport {
            id: fixture.id.clone(),
            passed: false,
            detail,
        },
    }
}

/// Formats a clean `id` / `result` summary table for `W4.1` output.
pub fn format_summary_table(reports: &[ScenarioReport]) -> String {
    let id_w = reports.iter().map(|r| r.id.len()).max().unwrap_or(2).max(2);
    let detail_w = reports
        .iter()
        .map(|r| r.detail.len())
        .max()
        .unwrap_or(6)
        .clamp(6, 72);

    let mut out = String::new();
    let rule = format!(
        "+-{}-+--------+-{}-+\n",
        "-".repeat(id_w),
        "-".repeat(detail_w)
    );
    out.push_str(&rule);
    out.push_str(&format!(
        "| {:<id_w$} | result | {:<detail_w$} |\n",
        "id", "detail"
    ));
    out.push_str(&rule);
    let mut passed = 0usize;
    for report in reports {
        let status = if report.passed {
            passed += 1;
            "PASS"
        } else {
            "FAIL"
        };
        let detail = if report.detail.len() > detail_w {
            format!("{}...", &report.detail[..detail_w - 3])
        } else {
            report.detail.clone()
        };
        out.push_str(&format!(
            "| {:<id_w$} | {:<6} | {:<detail_w$} |\n",
            report.id, status, detail
        ));
    }
    out.push_str(&rule);
    out.push_str(&format!("Total: {passed}/{} passed\n", reports.len()));
    out
}
