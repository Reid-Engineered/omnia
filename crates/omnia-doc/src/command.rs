//! Document commands, transactional validation, and change reporting (D2, INV1, INV4).

use std::{collections::BTreeMap, fmt, sync::Arc};

use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use crate::{
    DefError, Doc, DocLineage, EmbeddedPartDef, ExtEntry, ExtOp, ExtTarget, FollowError,
    FollowPlan, GRID_NM, GeomError, GlobalLabelShape, InstanceError, Isometry, ItemId, Label,
    LabelId, LabelKind, MAX_EXT_NAMESPACE_BYTES, MAX_EXT_NAMESPACES, MAX_EXT_TOTAL_BYTES, NetDelta,
    Orient, ParamKind, ParamValue, Params, Part, PartDefId, PartId, PluginNamespace, Pt, Rect,
    SHEET_LIMIT_NM, StoreError, Wire, WireId,
    doc::StoredLabel,
    ext::{StoredExtEntry, item_entry_compact_ron_bytes, namespace_compact_ron_bytes},
    part_def::{MAX_PINS, validate, validate_instance},
    points::End,
    prefs::FollowPolicy,
    route::Blocker,
    undo::{self, UndoOp},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextField {
    Designator,
    Value,
    Label,
}

/// Which definition a [`Command::PlacePart`] binds its new part to (`PD8`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceDef {
    /// Synthesise the `PD8` unmodelled definition from the part's symbol and geometry.
    Unmodelled,
    /// Bind to an already-referenced definition id in this document. A retained or missing id
    /// is refused with [`CommandError::MissingDef`].
    Existing(PartDefId),
    /// Validate (`PD10`) and intern against referenced definitions (`PD8`).
    Embed(Arc<EmbeddedPartDef>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    PlacePart {
        part: Part,
        local_pins: Vec<Pt>,
        local_bounds: Rect,
        def: PlaceDef,
        params: Params,
    },
    PlaceChecked {
        part: Part,
        local_pins: Vec<Pt>,
        local_bounds: Rect,
        def: PlaceDef,
        params: Params,
    },
    /// W5.1: one interactive straight or elbow, checked before normalisation.
    DrawWires(Vec<Wire>),
    AddWires(Vec<Wire>),
    AddLabel(Label),
    /// Places a KiCad-style global label with shape and orientation, standalone or on a wire/pin.
    AddGlobalLabel {
        at: Pt,
        text: Arc<str>,
        shape: GlobalLabelShape,
        orient: Orient,
    },
    /// Updates a live label's kind (`Local` vs `Global { shape, orient }`).
    SetLabelKind {
        label: LabelId,
        kind: LabelKind,
    },
    Move {
        items: Vec<ItemId>,
        delta: Pt,
        follow: FollowPolicy,
    },
    Reorient {
        items: Vec<ItemId>,
        pivot: Pt,
        by: Orient,
        follow: FollowPolicy,
    },
    /// T5.5: composed reorientation about `pivot` by `by`, then translation by `delta`
    /// (`pivot + by(p - pivot) + delta`, equivalently translate by `delta` then reorient
    /// about `pivot + delta` by `by`), planned and normalised once against the original sheet.
    Transform {
        items: Vec<ItemId>,
        delta: Pt,
        pivot: Pt,
        by: Orient,
        follow: FollowPolicy,
    },
    /// WD7: drag one wire segment perpendicular to its axis by `offset` nm.
    DragSegment {
        wire: WireId,
        offset: i32,
    },
    /// WD10: optionally remove runs from selected parts' pins to their far anchors.
    Delete {
        items: Vec<ItemId>,
        with_wires: bool,
    },
    SetText {
        item: ItemId,
        field: TextField,
        text: Arc<str>,
    },
    /// Moves a part's designator or value label independently of the part (`offset` is in world
    /// nanometres relative to `part.at`, or `None` to return to automatic placement).
    SetPartLabelOffset {
        part: PartId,
        field: TextField,
        offset: Option<Pt>,
    },
    /// PD8/PD6: set or reset (`None`) one parameter override on a live part, syncing
    /// `Part::value` when `name` is the definition's `primary_param`.
    SetParam {
        part: PartId,
        name: Arc<str>,
        value: Option<ParamValue>,
    },
    /// PD8/PD9: validate and intern `to`, move every live part referencing `from` onto it,
    /// and refresh each moved part's `Part::value` from `to`'s resolved primary parameter.
    UpdatePartDef {
        from: PartDefId,
        to: Arc<EmbeddedPartDef>,
    },
    /// PD8/PD10: validate and intern `to` and move only `part` onto it (a single-instance model
    /// or variant switch; every other part sharing the old definition keeps it). Overrides that
    /// stay valid under `to` and differ from its default are kept; overrides whose parameter
    /// disappeared, changed kind or no longer validate are dropped (reset to `to`'s default).
    /// `Part::value` is refreshed from `to`'s resolved primary parameter, or kept when `to`
    /// declares none. A `to` equal to the part's current definition is a validated no-op.
    SetPartDef {
        part: PartId,
        to: Arc<EmbeddedPartDef>,
    },
    PasteChecked {
        clip: crate::Clip,
        at: Pt,
    },
    Paste {
        clip: crate::Clip,
        at: Pt,
    },
    /// ED6/E2.1: atomic plugin mutation combining standard schematic ops and namespaced `DocExt` ops.
    PluginPatch {
        namespace: PluginNamespace,
        label: Arc<str>,
        schematic_ops: Vec<Command>,
        ext_ops: Vec<ExtOp>,
    },
    Batch(Vec<Command>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandError {
    OutOfBounds,
    InvalidWire,
    MissingItem(ItemId),
    DuplicateItem(ItemId),
    InvalidTextField {
        item: ItemId,
        field: TextField,
    },
    Segment(Blocker),
    Follow(FollowError),
    /// WD3/WINV1: a selected wire, after `Move`, `Reorient`, or `Transform`, would hold a
    /// foreign pin or end in its interior or share a stretch with a foreign
    /// wire. Applies under every follow policy; checked after `plan_follow`,
    /// so a `Follow` refusal takes precedence.
    Capture {
        wire: WireId,
        blocker: Blocker,
    },
    /// WK1/WINV3: `Move`, `Reorient`, or `Transform` would take a wire end off the pin
    /// lattice, or land an off-lattice pin or label on a wire body.
    OffLattice(Pt),
    /// PD6/PD8: a parameter override or primary-value edit failed validation.
    InvalidParam {
        part: PartId,
        name: Arc<str>,
    },
    /// PD10: an embedded definition failed validation.
    InvalidDef(DefError),
    /// PD8/PINV12: a part's geometry, overrides or value disagreed with its definition.
    InvalidInstance(InstanceError),
    /// PD8: `PlaceDef::Existing` or `UpdatePartDef` named a missing or retained definition id.
    MissingDef(PartDefId),
    /// EK2/E2.1: plugin namespace string violates the canonical reverse-DNS grammar.
    InvalidPluginNamespace,
    /// ED6/E2.1: `PluginPatch` cannot be nested inside `PluginPatch` or `Batch`.
    NestedPluginPatch,
    /// ED6/E2.1: an `ExtTarget` named a missing item or an invalid `Created { op_index }`.
    InvalidExtTarget,
    /// EK6/E2.1: `ext` exceeded 32 namespaces, 256 KiB per namespace, or 1 MiB document total.
    ExtLimitExceeded,
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfBounds => f.write_str("item or pin lies outside K1 sheet limits"),
            Self::InvalidWire => f.write_str("wire must be axis-aligned with distinct ends"),
            Self::MissingItem(item) => write!(f, "item {item:?} does not exist"),
            Self::DuplicateItem(item) => write!(f, "duplicate item {item:?} in command"),
            Self::InvalidTextField { item, field } => {
                write!(f, "text field {field:?} is invalid for item {item:?}")
            }
            Self::Segment(blocker) => write!(f, "segment drag blocked by {blocker:?}"),
            Self::Follow(error) => error.fmt(f),
            Self::Capture { wire, blocker } => {
                write!(f, "moved wire {wire:?} would capture {blocker:?}")
            }
            Self::OffLattice(at) => {
                write!(f, "move would put a wire point off the lattice at {at:?}")
            }
            Self::InvalidParam { part, name } => {
                write!(f, "invalid parameter {name:?} for part {part:?}")
            }
            Self::InvalidDef(error) => write!(f, "invalid part definition: {error}"),
            Self::InvalidInstance(error) => write!(f, "invalid part instance: {error}"),
            Self::MissingDef(id) => write!(f, "definition {id:?} is missing or not referenced"),
            Self::InvalidPluginNamespace => {
                f.write_str("plugin namespace violates EK2 reverse-DNS grammar")
            }
            Self::NestedPluginPatch => f.write_str("nested Command::PluginPatch is not allowed"),
            Self::InvalidExtTarget => {
                f.write_str("extension target names a missing or ambiguous item")
            }
            Self::ExtLimitExceeded => {
                f.write_str("extension metadata exceeds EK6 namespace or byte limits")
            }
        }
    }
}

impl std::error::Error for CommandError {}

impl From<StoreError> for CommandError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::OutOfBounds => Self::OutOfBounds,
            StoreError::InvalidWire => Self::InvalidWire,
            StoreError::InvalidId => unreachable!("commands never supply raw arena ids"),
        }
    }
}

impl From<GeomError> for CommandError {
    fn from(_: GeomError) -> Self {
        Self::OutOfBounds
    }
}

/// What one `apply`, `undo` or `redo` changed.
///
/// `added` and `removed` are membership deltas only. An item that keeps its id while its
/// geometry or text changes is in neither list: a moved or reoriented item, the surviving wire
/// of a merge (lowest id) and the first piece of a split wire (D2). Among items that retain
/// their ids, `modified` lists parts whose `def` or `params` changed (PD8), `edited_parts`
/// lists parts whose designator, value, position or orientation changed, `modified_wires` lists
/// wires whose endpoints changed, and `modified_labels` lists labels whose position or text
/// changed (CD2, CINV12). `dirty` always covers the old and new bounds of every changed schematic
/// item, `ext_changed` reports whether any document- or item-level `DocExt` block changed (`ED6`),
/// and `revision` always advances on a real change. An empty set of lists does not mean
/// "nothing changed"; `dirty.is_none() && !ext_changed` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// Identity of the document that emitted this change (CD18).
    pub lineage: DocLineage,
    pub revision: u64,
    /// No region for a validated no-op or an `ext`-only patch; callers must not repaint the sheet
    /// when `None` (`UB3`, `ED6`).
    pub dirty: Option<Rect>,
    /// Added and removed IDs are unordered sets, independent of command input order.
    pub added: Vec<ItemId>,
    pub removed: Vec<ItemId>,
    /// XD7/PD8: surviving parts whose `params` or `def` changed (`SetParam`, primary-synced
    /// `SetText`, every instance of an `UpdatePartDef`), even when geometry and text did not.
    /// Deterministic ascending `PartId` order, deduplicated; reported on apply, undo and redo.
    pub modified: Vec<PartId>,
    /// CD2/C1.1: surviving parts whose designator, value, position or orientation changed.
    /// Deterministic ascending `PartId` order, deduplicated; reported on apply, undo and redo.
    pub edited_parts: Vec<PartId>,
    /// CD2/C1.1: surviving wires whose endpoints changed.
    /// Deterministic ascending `WireId` order, deduplicated; reported on apply, undo and redo.
    pub modified_wires: Vec<WireId>,
    /// CD2/C1.1: surviving labels whose position or text changed.
    /// Deterministic ascending `LabelId` order, deduplicated; reported on apply, undo and redo.
    pub modified_labels: Vec<LabelId>,
    /// D2/CD2: `true` whenever connectivity was touched. Satisfies `!net_delta.is_empty() => nets_changed`.
    pub nets_changed: bool,
    /// CD2/CINV12/C1.1: transaction-level logical connectivity delta.
    pub net_delta: NetDelta,
    /// ED6/E2.1: `true` whenever any document-level or item-level `DocExt` block changed.
    pub ext_changed: bool,
}

impl Change {
    /// Compares the full change payload across a preview fork and a live document (AINV2).
    #[must_use]
    pub fn same_effect(&self, other: &Self) -> bool {
        let Self {
            lineage: _,
            revision,
            dirty,
            added,
            removed,
            modified,
            edited_parts,
            modified_wires,
            modified_labels,
            nets_changed,
            net_delta,
            ext_changed,
        } = self;
        *revision == other.revision
            && *dirty == other.dirty
            && *added == other.added
            && *removed == other.removed
            && *modified == other.modified
            && *edited_parts == other.edited_parts
            && *modified_wires == other.modified_wires
            && *modified_labels == other.modified_labels
            && *nets_changed == other.nets_changed
            && *net_delta == other.net_delta
            && *ext_changed == other.ext_changed
    }
}

struct PartBefore {
    id: PartId,
    at: Pt,
    orient: Orient,
    designator: Arc<str>,
    value: Arc<str>,
    def: PartDefId,
    /// Captured lazily only when a part's `params` may change or the part is removed.
    params: Option<Params>,
}

struct LabelBefore {
    id: LabelId,
    at: Pt,
    text: Arc<str>,
    kind: LabelKind,
}

#[derive(Default)]
pub(crate) struct ChangeAcc {
    pub(crate) dirty: Option<Rect>,
    pub(crate) added: Vec<ItemId>,
    pub(crate) removed: Vec<ItemId>,
    added_set: Option<FxHashSet<ItemId>>,
    part_before: SmallVec<[PartBefore; 4]>,
    part_before_idx: Option<FxHashMap<PartId, usize>>,
    wire_before: SmallVec<[(WireId, Wire); 8]>,
    wire_before_idx: Option<FxHashMap<WireId, usize>>,
    label_before: SmallVec<[LabelBefore; 4]>,
    label_before_idx: Option<FxHashMap<LabelId, usize>>,
    pub(crate) nets_changed: bool,
    pub(crate) ext_changed: bool,
}

impl ChangeAcc {
    pub(crate) fn record_dirty(&mut self, rect: Rect) {
        self.dirty = Some(match self.dirty {
            Some(existing) => existing.union(rect),
            None => rect,
        });
    }

    #[inline]
    fn is_added(&self, item: ItemId) -> bool {
        if self.added.is_empty() {
            return false;
        }
        if let Some(set) = &self.added_set {
            set.contains(&item)
        } else {
            self.added.contains(&item)
        }
    }

    pub(crate) fn record_added(&mut self, id: ItemId) {
        if let Some(pos) = self.removed.iter().position(|&existing| existing == id) {
            self.removed.swap_remove(pos);
        } else {
            self.added.push(id);
            if let Some(set) = &mut self.added_set {
                set.insert(id);
            } else if self.added.len() >= 16 {
                let set: FxHashSet<ItemId> = self.added.iter().copied().collect();
                self.added_set = Some(set);
            }
        }
    }

    pub(crate) fn record_removed(&mut self, id: ItemId) {
        if self.is_added(id) {
            if let Some(pos) = self.added.iter().position(|&existing| existing == id) {
                self.added.swap_remove(pos);
            }
            if let Some(set) = &mut self.added_set {
                set.remove(&id);
            }
        } else {
            self.removed.push(id);
        }
    }

    /// Captures a pre-existing part's state before its first mutation or removal in this
    /// transaction. Skips parts newly added in the same transaction.
    pub(crate) fn snapshot_part_before(&mut self, doc: &Doc, id: PartId, capture_params: bool) {
        if self.is_added(ItemId::Part(id)) {
            return;
        }
        let Some(stored) = doc.parts.get(id.0) else {
            return;
        };
        let existing_idx = if let Some(map) = &self.part_before_idx {
            map.get(&id).copied()
        } else {
            self.part_before.iter().position(|entry| entry.id == id)
        };
        if let Some(idx) = existing_idx {
            if capture_params && self.part_before[idx].params.is_none() {
                self.part_before[idx].params = Some(stored.params.clone());
            }
            return;
        }
        let idx = self.part_before.len();
        self.part_before.push(PartBefore {
            id,
            at: stored.part.at,
            orient: stored.part.orient,
            designator: Arc::clone(&stored.part.designator),
            value: Arc::clone(&stored.part.value),
            def: stored.def,
            params: capture_params.then(|| stored.params.clone()),
        });
        if let Some(map) = &mut self.part_before_idx {
            map.insert(id, idx);
        } else if self.part_before.len() >= 16 {
            let mut map = FxHashMap::default();
            map.reserve(self.part_before.len() * 2);
            for (i, entry) in self.part_before.iter().enumerate() {
                map.insert(entry.id, i);
            }
            self.part_before_idx = Some(map);
        }
    }

    /// Captures a pre-existing wire's endpoints before its first mutation or removal in this
    /// transaction. Skips wires newly added in the same transaction.
    pub(crate) fn snapshot_wire_before(&mut self, id: WireId, wire: Wire) {
        if self.is_added(ItemId::Wire(id)) {
            return;
        }
        let already = if let Some(map) = &self.wire_before_idx {
            map.contains_key(&id)
        } else {
            self.wire_before.iter().any(|&(wid, _)| wid == id)
        };
        if already {
            return;
        }
        let idx = self.wire_before.len();
        self.wire_before.push((id, wire));
        if let Some(map) = &mut self.wire_before_idx {
            map.insert(id, idx);
        } else if self.wire_before.len() >= 16 {
            let mut map = FxHashMap::default();
            map.reserve(self.wire_before.len() * 2);
            for (i, &(wid, _)) in self.wire_before.iter().enumerate() {
                map.insert(wid, i);
            }
            self.wire_before_idx = Some(map);
        }
    }

    /// Captures a pre-existing label's position, text and kind before its first mutation or
    /// removal in this transaction. Skips labels newly added in the same transaction.
    pub(crate) fn snapshot_label_before(&mut self, id: LabelId, stored: &StoredLabel) {
        if self.is_added(ItemId::Label(id)) {
            return;
        }
        let already = if let Some(map) = &self.label_before_idx {
            map.contains_key(&id)
        } else {
            self.label_before.iter().any(|entry| entry.id == id)
        };
        if already {
            return;
        }
        let idx = self.label_before.len();
        self.label_before.push(LabelBefore {
            id,
            at: stored.label.at,
            text: Arc::clone(&stored.label.text),
            kind: stored.kind,
        });
        if let Some(map) = &mut self.label_before_idx {
            map.insert(id, idx);
        } else if self.label_before.len() >= 16 {
            let mut map = FxHashMap::default();
            map.reserve(self.label_before.len() * 2);
            for (i, entry) in self.label_before.iter().enumerate() {
                map.insert(entry.id, i);
            }
            self.label_before_idx = Some(map);
        }
    }

    pub(crate) fn into_change(self, doc: &mut Doc, revision: u64) -> Change {
        let mut modified = Vec::new();
        let mut edited_parts = Vec::new();
        for before in &self.part_before {
            let Some(after) = doc.parts.get(before.id.0) else {
                continue;
            };
            let def_or_params_changed = before.def != after.def
                || before
                    .params
                    .as_ref()
                    .is_some_and(|prev| *prev != after.params);
            if def_or_params_changed {
                modified.push(before.id);
            }
            let edited = before.at != after.part.at
                || before.orient != after.part.orient
                || before.designator != after.part.designator
                || before.value != after.part.value;
            if edited {
                edited_parts.push(before.id);
            }
        }
        modified.sort_unstable_by_key(|id| id.0);
        edited_parts.sort_unstable_by_key(|id| id.0);

        let mut modified_wires = Vec::new();
        for &(id, before) in &self.wire_before {
            if doc.wires.get(id.0).is_some_and(|&after| after != before) {
                modified_wires.push(id);
            }
        }
        modified_wires.sort_unstable_by_key(|id| id.0);

        let mut modified_labels = Vec::new();
        let mut changed_label_texts = Vec::new();
        for before in &self.label_before {
            let Some(after) = doc.labels.get(before.id.0) else {
                continue;
            };
            let text_changed = before.text != after.label.text;
            let kind_changed = before.kind != after.kind;
            if text_changed || before.at != after.label.at || kind_changed {
                modified_labels.push(before.id);
            }
            if text_changed {
                changed_label_texts.push(before.id);
            }
        }
        modified_labels.sort_unstable_by_key(|id| id.0);
        changed_label_texts.sort_unstable_by_key(|id| id.0);

        let net_delta = doc.connectivity.finish_tx(changed_label_texts);
        debug_assert!(
            net_delta.is_empty() || self.nets_changed,
            "CD2/CINV12: !net_delta.is_empty() => nets_changed"
        );
        debug_assert!(
            self.dirty.is_some()
                || (net_delta.is_empty()
                    && modified.is_empty()
                    && edited_parts.is_empty()
                    && modified_wires.is_empty()
                    && modified_labels.is_empty()),
            "validated no-op must produce empty delta and edit lists"
        );

        Change {
            lineage: doc.lineage(),
            revision,
            dirty: self.dirty,
            added: self.added,
            removed: self.removed,
            modified,
            edited_parts,
            modified_wires,
            modified_labels,
            nets_changed: self.nets_changed,
            net_delta,
            ext_changed: self.ext_changed,
        }
    }
}

pub(crate) fn apply_command(doc: &mut Doc, cmd: Command) -> Result<Change, CommandError> {
    let mut acc = ChangeAcc::default();
    let undo_label = match &cmd {
        Command::PluginPatch { label, .. } => Some(Arc::clone(label)),
        _ => None,
    };
    // PD8/PINV7: a refused command leaves the definition arena at its prior length.
    let defs_len = doc.part_defs.len();
    doc.connectivity.begin_tx();
    let undo_op = apply_inner(doc, cmd, &mut acc).inspect_err(|_| {
        doc.connectivity.rollback_tx();
        doc.part_defs.truncate(defs_len);
    })?;
    if acc.dirty.is_some() || acc.ext_changed {
        doc.history.push_undo_with_label(undo_op, undo_label);
        doc.bump_revision();
    }
    Ok(acc.into_change(doc, doc.revision()))
}

impl Command {
    /// W5.1: enable stationary-wire checks for placement from either canvas provider.
    pub fn checked_placement(self) -> Self {
        match self {
            Self::PlacePart {
                part,
                local_pins,
                local_bounds,
                def,
                params,
            } => Self::PlaceChecked {
                part,
                local_pins,
                local_bounds,
                def,
                params,
            },
            other => other,
        }
    }
}

fn apply_inner(doc: &mut Doc, cmd: Command, acc: &mut ChangeAcc) -> Result<UndoOp, CommandError> {
    match cmd {
        Command::PlacePart {
            part,
            local_pins,
            local_bounds,
            def,
            params,
        } => apply_place_part(
            doc,
            part,
            (local_pins, local_bounds),
            def,
            params,
            acc,
            |_, _, _| Ok(()),
        ),
        // W5.1: the body check runs after definition, instance and bounds
        // validation, so a malformed command reports its own error first.
        Command::PlaceChecked {
            part,
            local_pins,
            local_bounds,
            def,
            params,
        } => apply_place_part(
            doc,
            part,
            (local_pins, local_bounds),
            def,
            params,
            acc,
            |doc, pins, body| match body_collision(doc, body, |p| pins.contains(&p), |_| false) {
                Some(id) => Err(CommandError::Segment(Blocker::WireBody(id))),
                None => Ok(()),
            },
        ),
        Command::DrawWires(wires) => {
            if wires.iter().any(|w| w.a.x != w.b.x && w.a.y != w.b.y) {
                return Err(CommandError::InvalidWire);
            }
            let (a, b) = match wires.as_slice() {
                [w] => (w.a, w.b),
                [u, v] if u.b == v.a && (u.a.x == u.b.x) != (v.a.x == v.b.x) => (u.a, v.b),
                _ => return Err(CommandError::InvalidWire),
            };
            crate::route::check_new_wires(doc, &wires, [a, b]).map_err(CommandError::Segment)?;
            apply_inner(doc, Command::AddWires(wires), acc)
        }
        Command::AddWires(wires) => {
            for &wire in &wires {
                Doc::validate_wire(wire)?;
            }
            if wires.is_empty() {
                return Ok(UndoOp::Batch(Vec::new()));
            }
            // T6.1 (INV2): split and merge into normal form inside apply, with
            // index and connectivity updated by the raw wire edits below.
            let plan = crate::route::plan_add_wires(doc, &wires);
            Ok(apply_wire_plan(doc, plan, acc))
        }
        Command::AddLabel(label) => apply_add_label_with_kind(doc, label, LabelKind::Local, acc),
        Command::AddGlobalLabel {
            at,
            text,
            shape,
            orient,
        } => apply_add_label_with_kind(
            doc,
            Label { at, text },
            LabelKind::Global { shape, orient },
            acc,
        ),
        Command::SetLabelKind { label, kind } => apply_set_label_kind(doc, label, kind, acc),
        Command::Move {
            items,
            delta,
            follow,
        } => {
            validate_move(doc, &items, delta)?;
            apply_isometry(doc, items, Isometry::Translate(delta), follow, acc)
        }
        Command::Reorient {
            items,
            pivot,
            by,
            follow,
        } => {
            validate_reorient(doc, &items, pivot, by)?;
            apply_isometry(doc, items, Isometry::Reorient { pivot, by }, follow, acc)
        }
        Command::Transform {
            items,
            delta,
            pivot,
            by,
            follow,
        } => {
            let transform = Isometry::Transform { delta, pivot, by };
            validate_transform(doc, &items, transform)?;
            apply_isometry(doc, items, transform, follow, acc)
        }
        Command::DragSegment { wire, offset } => {
            ensure_exists(doc, ItemId::Wire(wire))?;
            let mut plan = crate::route::AddWiresPlan::default();
            let mut scratch = crate::route::WirePlanScratch::default();
            if !crate::route::plan_segment_drag_inner(
                doc,
                wire,
                offset,
                &mut plan.remove,
                &mut plan.insert,
                &mut scratch,
            )
            .map_err(CommandError::Segment)?
            {
                return Ok(UndoOp::Batch(Vec::new()));
            }
            Ok(apply_wire_plan(doc, plan, acc))
        }
        Command::Delete {
            mut items,
            with_wires,
        } => {
            for &item in &items {
                ensure_exists(doc, item)?;
            }
            check_unique(&items)?;

            // WD10: discover all runs against the original sheet, before removing any
            // anchors. A shared run (or explicitly selected wire) is removed only once.
            if with_wires {
                let mut attached = Vec::new();
                let mut runs = Vec::new();
                for &item in &items {
                    if let ItemId::Part(id) = item {
                        for &pin in doc.pins(id).expect("validated part exists") {
                            doc.runs_at(pin, &mut runs);
                            attached.extend(runs.iter().flat_map(|run| run.wires.iter().copied()));
                        }
                    }
                }
                attached.sort_unstable_by_key(|id| id.0);
                attached.dedup();
                for id in attached {
                    let item = ItemId::Wire(id);
                    if !items.contains(&item) {
                        items.push(item);
                    }
                }
            }

            let mut parts = Vec::new();
            let mut wires = Vec::new();
            let mut labels = Vec::new();
            let mut item_ext = Vec::new();
            for item in items {
                let pruned = doc.ext.take_item(item);
                if !pruned.is_empty() {
                    acc.ext_changed = true;
                    item_ext.push((item, pruned));
                }
                match item {
                    ItemId::Part(id) => {
                        acc.snapshot_part_before(doc, id, true);
                        let (stored, bounds) = doc
                            .remove_stored_part_raw(id)
                            .expect("validated part exists");
                        acc.record_dirty(bounds);
                        acc.record_removed(item);
                        if !stored.pins.is_empty() {
                            acc.nets_changed = true;
                        }
                        parts.push((id, stored));
                    }
                    ItemId::Wire(id) => {
                        let (wire, bounds) =
                            doc.remove_wire_raw(id).expect("validated wire exists");
                        acc.snapshot_wire_before(id, wire);
                        acc.record_dirty(bounds);
                        acc.record_removed(item);
                        acc.nets_changed = true;
                        wires.push((id, wire));
                    }
                    ItemId::Label(id) => {
                        let (stored, bounds) = doc
                            .remove_stored_label_raw(id)
                            .expect("validated label exists");
                        acc.snapshot_label_before(id, &stored);
                        acc.record_dirty(bounds);
                        acc.record_removed(item);
                        acc.nets_changed = true;
                        labels.push((id, stored));
                    }
                }
            }
            // WINV3 / WD3 / WD9: vacated wire endpoints, deleted part pins, and deleted
            // label positions may now hold two collinear wires with nothing else there;
            // merge them back to normal form (matching `apply_isometry`).
            let mut points: Vec<_> = wires
                .iter()
                .flat_map(|(_, w)| [w.a, w.b])
                .chain(parts.iter().flat_map(|(_, p)| p.pins.iter().copied()))
                .chain(labels.iter().map(|(_, s)| s.label.at))
                .collect();
            let plan = crate::route::plan_delete_merges(doc, &mut points);
            let merge_inverse = apply_wire_plan(doc, plan, acc);
            // Undo batches execute in reverse: undo merges before restoring items.
            Ok(UndoOp::Batch(vec![
                UndoOp::DeleteRestore {
                    parts,
                    wires,
                    labels,
                    item_ext,
                },
                merge_inverse,
            ]))
        }
        Command::SetText { item, field, text } => apply_set_text(doc, item, field, text, acc),
        Command::SetPartLabelOffset {
            part,
            field,
            offset,
        } => apply_set_part_label_offset(doc, part, field, offset, acc),
        Command::SetParam { part, name, value } => apply_set_param(doc, part, name, value, acc),
        Command::UpdatePartDef { from, to } => apply_update_part_def(doc, from, to, acc),
        Command::SetPartDef { part, to } => apply_set_part_def(doc, part, to, acc),
        Command::Paste { clip, at } => crate::clip::apply_paste(doc, clip, at, acc, false),
        Command::PasteChecked { clip, at } => crate::clip::apply_paste(doc, clip, at, acc, true),
        Command::PluginPatch {
            namespace,
            label: _,
            schematic_ops,
            ext_ops,
        } => apply_plugin_patch(doc, namespace, schematic_ops, ext_ops, acc),
        Command::Batch(cmds) => apply_batch(doc, cmds, acc),
    }
}

pub(crate) fn insert_part_with_def_raw(
    doc: &mut Doc,
    part: Part,
    pins: Vec<Pt>,
    local_bounds: Rect,
    area: Rect,
    def: PartDefId,
    params: Params,
) -> PartId {
    doc.part_defs.acquire(def);
    let pins = if pins.len() <= 4 {
        SmallVec::from_slice(&pins)
    } else {
        SmallVec::from_vec(pins)
    };
    let id = PartId(doc.parts.insert(crate::doc::StoredPart {
        part,
        pins,
        local_bounds,
        def,
        params,
        designator_offset: None,
        value_offset: None,
    }));
    doc.index.insert(ItemId::Part(id), area).unwrap();
    let pins_slice = &doc.parts.get(id.0).unwrap().pins;
    doc.connectivity.add_part(id, pins_slice);
    for (pin, &at) in pins_slice.iter().enumerate() {
        doc.points.insert(at, End::Pin { part: id, pin });
    }
    id
}

fn param_display_arc(value: &ParamValue) -> Arc<str> {
    match value {
        ParamValue::Real { raw, .. } => Arc::clone(raw),
        ParamValue::Enum(text) | ParamValue::Text(text) => Arc::clone(text),
        ParamValue::Int(n) => Arc::from(n.to_string()),
        ParamValue::Bool(b) => Arc::from(if *b { "true" } else { "false" }),
    }
}

fn compute_world_part_geometry(
    part: &Part,
    local_pins: &[Pt],
    local_bounds: Rect,
) -> Result<(Vec<Pt>, Rect), CommandError> {
    Rect::new(local_bounds.min, local_bounds.max).map_err(|_| CommandError::OutOfBounds)?;
    if !part.at.is_in_bounds() {
        return Err(CommandError::OutOfBounds);
    }
    let pins = local_pins
        .iter()
        .map(|&pin| {
            if !pin.is_in_bounds() {
                return Err(CommandError::OutOfBounds);
            }
            part.at
                .checked_add(part.orient.apply(pin))
                .map_err(|_| CommandError::OutOfBounds)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let area = Doc::part_envelope_raw(part.at, part.orient, local_bounds, &pins)?;
    Ok((pins, area))
}

/// W5.1: test the final symbol bounds, excluding wires that move or reroute.
pub(crate) fn body_collision(
    doc: &Doc,
    body: Rect,
    is_pin: impl Fn(Pt) -> bool,
    ignore: impl Fn(WireId) -> bool,
) -> Option<WireId> {
    let mut hit = None;
    doc.index.visit_wires_unstamped(body, |id, _| {
        if ignore(id) {
            return;
        }
        let wire = *doc.wire(id).unwrap();
        if crate::route::blocks_body_with(wire, body, &is_pin) {
            let area = Rect::from_points(wire.a, wire.b).unwrap();
            let key = (area.min.x, area.min.y, area.max.x, area.max.y, id.0);
            if hit.is_none_or(|(k, _)| key < k) {
                hit = Some((key, id));
            }
        }
    });
    hit.map(|(_, id)| id)
}

fn apply_place_part(
    doc: &mut Doc,
    part: Part,
    (local_pins, local_bounds): (Vec<Pt>, Rect),
    def: PlaceDef,
    params: Params,
    acc: &mut ChangeAcc,
    // Receives the world pins and the transformed symbol body (not the
    // pin-expanded envelope), as `PasteChecked` and follow test it (WD4).
    check: impl Fn(&Doc, &[Pt], Rect) -> Result<(), CommandError>,
) -> Result<UndoOp, CommandError> {
    // Every fallible check (definition validation, instance validation and world-space bounds)
    // precedes interning and insertion so a refused command mutates nothing (`PD8`, `PINV7`).
    let (pins, area, def_id) = match def {
        PlaceDef::Unmodelled => {
            if local_pins.len() > MAX_PINS {
                return Err(CommandError::InvalidDef(DefError::TooMany {
                    field: "local pins",
                    count: local_pins.len(),
                    max: MAX_PINS,
                }));
            }
            if let Some(name) = params.keys().next() {
                return Err(CommandError::InvalidInstance(
                    InstanceError::UndeclaredParam {
                        name: Arc::clone(name),
                    },
                ));
            }
            let (pins, area) = compute_world_part_geometry(&part, &local_pins, local_bounds)?;
            check(doc, &pins, crate::hit::part_bounds(&part, local_bounds)?)?;
            let def_id = doc
                .part_defs
                .intern_unmodelled(part.symbol, &local_pins, local_bounds);
            (pins, area, def_id)
        }
        PlaceDef::Existing(def_id) => {
            if !doc.part_defs.is_referenced(def_id) {
                return Err(CommandError::MissingDef(def_id));
            }
            let existing = doc.part_defs.get(def_id).expect("referenced def exists");
            validate_instance(
                existing,
                part.symbol,
                &local_pins,
                local_bounds,
                &part.value,
                &params,
            )
            .map_err(CommandError::InvalidInstance)?;
            let (pins, area) = compute_world_part_geometry(&part, &local_pins, local_bounds)?;
            check(doc, &pins, crate::hit::part_bounds(&part, local_bounds)?)?;
            (pins, area, def_id)
        }
        PlaceDef::Embed(embedded) => {
            validate(&embedded).map_err(CommandError::InvalidDef)?;
            validate_instance(
                &embedded,
                part.symbol,
                &local_pins,
                local_bounds,
                &part.value,
                &params,
            )
            .map_err(CommandError::InvalidInstance)?;
            let (pins, area) = compute_world_part_geometry(&part, &local_pins, local_bounds)?;
            check(doc, &pins, crate::hit::part_bounds(&part, local_bounds)?)?;
            let def_id = doc.part_defs.intern(embedded);
            (pins, area, def_id)
        }
    };
    let has_pins = !pins.is_empty();
    let id = insert_part_with_def_raw(doc, part, pins, local_bounds, area, def_id, params);
    acc.record_dirty(area);
    acc.record_added(ItemId::Part(id));
    if has_pins {
        acc.nets_changed = true;
    }
    Ok(UndoOp::RemovePart(id))
}

fn apply_set_text(
    doc: &mut Doc,
    item: ItemId,
    field: TextField,
    text: Arc<str>,
    acc: &mut ChangeAcc,
) -> Result<UndoOp, CommandError> {
    // PD6: editing `Part::value` on a part whose definition declares `primary_param` parses
    // and updates `primary_param` in the same transaction; unmodelled parts (and definitions
    // without a primary parameter) keep free display text.
    if let (ItemId::Part(part_id), TextField::Value) = (item, field) {
        let stored = doc
            .parts
            .get(part_id.0)
            .ok_or(CommandError::MissingItem(item))?;
        let def = doc
            .part_defs
            .get(stored.def)
            .expect("live part must reference a definition");
        if let Some(primary) = def.primary_param.clone() {
            let spec = def
                .param(&primary)
                .expect("validated definition has declared primary_param");
            let parsed = match &spec.kind {
                ParamKind::Real { unit, .. } => {
                    let value = crate::parse_value(&text, unit.as_deref()).map_err(|_| {
                        CommandError::InvalidParam {
                            part: part_id,
                            name: Arc::clone(&primary),
                        }
                    })?;
                    ParamValue::Real {
                        raw: Arc::clone(&text),
                        value,
                    }
                }
                ParamKind::Int { .. } => {
                    let value =
                        text.trim()
                            .parse::<i64>()
                            .map_err(|_| CommandError::InvalidParam {
                                part: part_id,
                                name: Arc::clone(&primary),
                            })?;
                    ParamValue::Int(value)
                }
                ParamKind::Bool => {
                    let value = match text.trim() {
                        "true" => true,
                        "false" => false,
                        _ => {
                            return Err(CommandError::InvalidParam {
                                part: part_id,
                                name: Arc::clone(&primary),
                            });
                        }
                    };
                    ParamValue::Bool(value)
                }
                ParamKind::Enum(_) => ParamValue::Enum(Arc::clone(&text)),
                ParamKind::Text => ParamValue::Text(Arc::clone(&text)),
            };
            return apply_set_param(doc, part_id, primary, Some(parsed), acc);
        }
    }
    match item {
        ItemId::Part(id) if field != TextField::Label => {
            acc.snapshot_part_before(doc, id, false);
        }
        ItemId::Label(id) if field == TextField::Label => {
            if let Some(label) = doc.labels.get(id.0) {
                acc.snapshot_label_before(id, label);
            }
        }
        _ => {}
    }
    let (old_text, bounds, nets_changed) = doc.set_text_raw(item, field, Arc::clone(&text))?;
    if old_text == text {
        return Ok(UndoOp::Batch(Vec::new()));
    }
    acc.record_dirty(bounds);
    if nets_changed {
        acc.nets_changed = true;
    }
    Ok(UndoOp::SetText {
        item,
        field,
        text: old_text,
    })
}

fn apply_add_label_with_kind(
    doc: &mut Doc,
    label: Label,
    kind: LabelKind,
    acc: &mut ChangeAcc,
) -> Result<UndoOp, CommandError> {
    let label_at = label.at;
    let (id, bounds) = doc.insert_stored_label_raw(StoredLabel { label, kind })?;
    acc.record_dirty(bounds);
    acc.record_added(ItemId::Label(id));
    acc.nets_changed = true;
    // WD9 / INV2: placing a label in the strict interior of an existing wire splits that
    // wire at `label_at`; normalisation via `plan_add_wires` preserves labelled vertices.
    let mut split_ids = Vec::new();
    doc.index.visit_wires_unstamped(
        Rect {
            min: label_at,
            max: label_at,
        },
        |wid, _| {
            if doc
                .wire(wid)
                .is_some_and(|w| crate::clip::point_in_wire_strict_interior(label_at, *w))
            {
                split_ids.push(wid);
            }
        },
    );
    if split_ids.is_empty() {
        return Ok(UndoOp::RemoveLabel(id));
    }
    split_ids.sort_unstable_by_key(|wid| wid.0);
    split_ids.dedup();
    let split_wires: Vec<Wire> = split_ids
        .into_iter()
        .map(|wid| *doc.wire(wid).expect("indexed wire exists"))
        .collect();
    let plan = crate::route::plan_add_wires(doc, &split_wires);
    let wire_undo = apply_wire_plan(doc, plan, acc);
    // Undo batches execute in reverse order: restore unsplit wires before removing the
    // label, and redo restores the label first so split geometry replays verbatim (INV4).
    Ok(UndoOp::Batch(vec![UndoOp::RemoveLabel(id), wire_undo]))
}

fn apply_set_label_kind(
    doc: &mut Doc,
    id: LabelId,
    kind: LabelKind,
    acc: &mut ChangeAcc,
) -> Result<UndoOp, CommandError> {
    let Some(existing) = doc.labels.get(id.0) else {
        return Err(CommandError::MissingItem(ItemId::Label(id)));
    };
    if existing.kind == kind {
        return Ok(UndoOp::Batch(Vec::new()));
    }
    acc.snapshot_label_before(id, existing);
    let (old_kind, bounds) = doc.set_label_kind_raw(id, kind)?;
    acc.record_dirty(bounds);
    Ok(UndoOp::SetLabelKind {
        label: id,
        kind: old_kind,
    })
}

/// `K15`: a manual label offset is valid when each axis magnitude is within
/// [`crate::MAX_PART_LABEL_OFFSET_NM`]. Per-axis, so every [`Orient`] keeps a valid offset valid.
#[inline]
pub(crate) fn part_label_offset_in_range(off: Pt) -> bool {
    let limit = i64::from(crate::MAX_PART_LABEL_OFFSET_NM);
    i64::from(off.x).abs() <= limit && i64::from(off.y).abs() <= limit
}

/// Conservative world rect of a part's designator/value text whose top-left sits at `origin`
/// (`B10`): the text cache's estimate (`10.5 px` per character, `18 px` line, both at
/// `GRID_NM / 20` nm per px) with every character counted as two (the cache counts an escaped
/// newline, carriage return or backslash as two) and a `4 px` pad on every side for
/// proportional-glyph slack.
pub(crate) fn part_label_extent(origin: Pt, text: &str) -> Rect {
    const PX_NM: i64 = GRID_NM as i64 / 20;
    let width = text.chars().count().max(1) as i64 * 21 * PX_NM + 8 * PX_NM;
    let height = 18 * PX_NM + 8 * PX_NM;
    clamped_rect(
        i64::from(origin.x) - 4 * PX_NM,
        i64::from(origin.y) - 4 * PX_NM,
        i64::from(origin.x) - 4 * PX_NM + width,
        i64::from(origin.y) - 4 * PX_NM + height,
    )
}

fn clamped_rect(x0: i64, y0: i64, x1: i64, y1: i64) -> Rect {
    let limit = i64::from(SHEET_LIMIT_NM);
    let c = |v: i64| v.clamp(-limit, limit) as i32;
    Rect {
        min: Pt { x: c(x0), y: c(y0) },
        max: Pt { x: c(x1), y: c(y1) },
    }
}

/// Records the dirty rect of one part label at manual `offset` from `at`, or, for `None`
/// (automatic placement, whose position `omnia-doc` does not know), `body` inflated by one label
/// extent, which covers the label because automatic placement stays adjacent to the body.
fn record_part_label_side(acc: &mut ChangeAcc, at: Pt, body: Rect, text: &str, offset: Option<Pt>) {
    if text.is_empty() {
        return;
    }
    match offset {
        Some(off) => {
            let origin = Pt {
                x: at.x.saturating_add(off.x),
                y: at.y.saturating_add(off.y),
            };
            acc.record_dirty(part_label_extent(origin, text));
        }
        None => {
            let ext = part_label_extent(body.min, text);
            let (w, h) = (ext.width(), ext.height());
            acc.record_dirty(clamped_rect(
                i64::from(body.min.x) - w,
                i64::from(body.min.y) - h,
                i64::from(body.max.x) + w,
                i64::from(body.max.y) + h,
            ));
        }
    }
}

pub(crate) fn record_part_label_dirty(
    acc: &mut ChangeAcc,
    at: Pt,
    body: Rect,
    text: &str,
    old: Option<Pt>,
    new: Option<Pt>,
) {
    record_part_label_side(acc, at, body, text, old);
    record_part_label_side(acc, at, body, text, new);
}

/// Records dirty rects for a reoriented or transformed part's manual labels: each old position
/// (relative to the pre-edit anchor) and each new one (`stored` already holds the new anchor and
/// turned offsets).
fn record_turned_label_dirty(
    acc: &mut ChangeAcc,
    stored: &crate::doc::StoredPart,
    old_at: Pt,
    new_body: Rect,
    old_des: Option<Pt>,
    old_val: Option<Pt>,
) {
    for (text, old, new) in [
        (&stored.part.designator, old_des, stored.designator_offset),
        (&stored.part.value, old_val, stored.value_offset),
    ] {
        if old.is_some() {
            record_part_label_side(acc, old_at, new_body, text, old);
        }
        if new.is_some() {
            record_part_label_side(acc, stored.part.at, new_body, text, new);
        }
    }
}

fn apply_set_part_label_offset(
    doc: &mut Doc,
    part: PartId,
    field: TextField,
    offset: Option<Pt>,
    acc: &mut ChangeAcc,
) -> Result<UndoOp, CommandError> {
    if !matches!(field, TextField::Designator | TextField::Value) {
        return Err(CommandError::InvalidTextField {
            item: ItemId::Part(part),
            field,
        });
    }
    let old_offset = {
        let stored = doc
            .parts
            .get(part.0)
            .ok_or(CommandError::MissingItem(ItemId::Part(part)))?;
        match field {
            TextField::Designator => stored.designator_offset,
            TextField::Value => stored.value_offset,
            TextField::Label => unreachable!(),
        }
    };
    // K15: refuse before any edit so a refused command changes nothing.
    if let Some(off) = offset
        && !part_label_offset_in_range(off)
    {
        return Err(CommandError::OutOfBounds);
    }
    if old_offset == offset {
        return Ok(UndoOp::Batch(Vec::new()));
    }
    let stored = doc.parts.get_mut(part.0).expect("checked live above");
    match field {
        TextField::Designator => stored.designator_offset = offset,
        TextField::Value => stored.value_offset = offset,
        TextField::Label => unreachable!(),
    }
    let at = stored.part.at;
    let text = match field {
        TextField::Designator => Arc::clone(&stored.part.designator),
        _ => Arc::clone(&stored.part.value),
    };
    let bounds = doc
        .index
        .bounds(ItemId::Part(part))
        .expect("live part must exist in index");
    record_part_label_dirty(acc, at, bounds, &text, old_offset, offset);
    acc.record_dirty(bounds);
    Ok(UndoOp::SetPartLabelOffset {
        part,
        field,
        offset: old_offset,
    })
}

fn apply_set_param(
    doc: &mut Doc,
    part: PartId,
    name: Arc<str>,
    value: Option<ParamValue>,
    acc: &mut ChangeAcc,
) -> Result<UndoOp, CommandError> {
    let stored = doc
        .parts
        .get(part.0)
        .ok_or(CommandError::MissingItem(ItemId::Part(part)))?;
    let def = doc
        .part_defs
        .get(stored.def)
        .expect("live part must reference a definition");
    let spec = def.param(&name).ok_or_else(|| CommandError::InvalidParam {
        part,
        name: Arc::clone(&name),
    })?;
    // PD6: setting a parameter to its default removes the override.
    let new_entry = match value {
        Some(val) if val == spec.default => None,
        other => other,
    };
    let mut candidate_params = stored.params.clone();
    match &new_entry {
        Some(val) => {
            candidate_params.insert(Arc::clone(&name), val.clone());
        }
        None => {
            candidate_params.remove(&name);
        }
    }
    let new_part_value = if def.primary_param.as_deref() == Some(&*name) {
        let resolved = new_entry.as_ref().unwrap_or(&spec.default);
        param_display_arc(resolved)
    } else {
        Arc::clone(&stored.part.value)
    };
    validate_instance(
        def,
        stored.part.symbol,
        &def.local_pins,
        stored.local_bounds,
        &new_part_value,
        &candidate_params,
    )
    .map_err(|err| match err {
        InstanceError::UndeclaredParam { name }
        | InstanceError::Param { name, .. }
        | InstanceError::DefaultOverride { name } => CommandError::InvalidParam { part, name },
        other => CommandError::InvalidInstance(other),
    })?;

    if stored.params.get(&name) == new_entry.as_ref() && stored.part.value == new_part_value {
        return Ok(UndoOp::Batch(Vec::new()));
    }

    acc.snapshot_part_before(doc, part, true);
    let stored = doc.parts.get_mut(part.0).expect("validated part exists");
    let old_entry = match new_entry {
        Some(val) => stored.params.insert(Arc::clone(&name), val),
        None => stored.params.remove(&name),
    };
    let old_part_value = std::mem::replace(&mut stored.part.value, new_part_value);
    let bounds = doc
        .index
        .bounds(ItemId::Part(part))
        .expect("live part must exist in index");
    acc.record_dirty(bounds);
    Ok(UndoOp::SetParam {
        part,
        name,
        value: old_entry,
        part_value: old_part_value,
    })
}

fn apply_update_part_def(
    doc: &mut Doc,
    from: PartDefId,
    to: Arc<EmbeddedPartDef>,
    acc: &mut ChangeAcc,
) -> Result<UndoOp, CommandError> {
    if !doc.part_defs.is_referenced(from) {
        return Err(CommandError::MissingDef(from));
    }
    validate(&to).map_err(CommandError::InvalidDef)?;
    let from_def = doc.part_defs.get(from).expect("referenced def exists");
    if *from_def == *to {
        return Ok(UndoOp::Batch(Vec::new()));
    }

    // Validate every instance referencing `from` before interning `to` or mutating anything.
    let mut planned = Vec::new();
    for (slot_idx, slot) in doc.parts.slots.iter().enumerate() {
        let Some(stored) = slot.as_ref() else {
            continue;
        };
        if stored.def != from {
            continue;
        }
        let part_id = PartId(slot_idx as u32);
        // Keep overrides, dropping any that now equal `to`'s new default so overrides remain
        // canonical (`PD6`, `PINV12`); undeclared, wrong-kind or out-of-bounds overrides stay
        // and are refused by `validate_instance` below.
        let mut new_params = stored.params.clone();
        new_params.retain(|name, value| to.param(name).is_none_or(|spec| *value != spec.default));
        // PD8: refresh `Part::value` from `to`'s resolved primary parameter in every case;
        // leave `Part::value` unchanged when `to` has no primary parameter.
        let new_value = if let Some(primary) = &to.primary_param {
            let resolved = new_params.get(primary).unwrap_or_else(|| {
                &to.param(primary)
                    .expect("validated definition has declared primary_param")
                    .default
            });
            param_display_arc(resolved)
        } else {
            Arc::clone(&stored.part.value)
        };
        validate_instance(
            &to,
            stored.part.symbol,
            &from_def.local_pins,
            stored.local_bounds,
            &new_value,
            &new_params,
        )
        .map_err(CommandError::InvalidInstance)?;
        planned.push((part_id, new_value, new_params));
    }

    let to_id = doc.part_defs.intern(to);
    debug_assert_ne!(to_id, from);
    let mut undo_parts = Vec::with_capacity(planned.len());
    for (part_id, new_value, new_params) in planned {
        acc.snapshot_part_before(doc, part_id, true);
        doc.part_defs.release(from);
        doc.part_defs.acquire(to_id);
        let stored = doc.parts.get_mut(part_id.0).expect("validated part exists");
        stored.def = to_id;
        let old_value = std::mem::replace(&mut stored.part.value, new_value);
        let old_params = std::mem::replace(&mut stored.params, new_params);
        let bounds = doc
            .index
            .bounds(ItemId::Part(part_id))
            .expect("live part must exist in index");
        acc.record_dirty(bounds);
        undo_parts.push((part_id, old_value, old_params));
    }
    Ok(UndoOp::UpdatePartDef {
        from: to_id,
        to: from,
        parts: undo_parts,
    })
}

fn apply_set_part_def(
    doc: &mut Doc,
    part: PartId,
    to: Arc<EmbeddedPartDef>,
    acc: &mut ChangeAcc,
) -> Result<UndoOp, CommandError> {
    let stored = doc
        .parts
        .get(part.0)
        .ok_or(CommandError::MissingItem(ItemId::Part(part)))?;
    validate(&to).map_err(CommandError::InvalidDef)?;
    let from = stored.def;
    let from_def = doc
        .part_defs
        .get(from)
        .expect("live part must reference a definition");
    if *from_def == *to {
        return Ok(UndoOp::Batch(Vec::new()));
    }
    // PD6/PINV12: keep only overrides `to` still declares with a value of the right kind that
    // passes its bounds and differs from its default; everything else resets to `to`'s default.
    let mut new_params = stored.params.clone();
    new_params.retain(|name, value| {
        to.param(name).is_some_and(|spec| {
            *value != spec.default && crate::part_def::check_value(&spec.kind, value).is_ok()
        })
    });
    // PD8: refresh `Part::value` from `to`'s resolved primary parameter; keep it when `to`
    // declares none (free display text, `SD10` rail names).
    let new_value = if let Some(primary) = &to.primary_param {
        let resolved = new_params.get(primary).unwrap_or_else(|| {
            &to.param(primary)
                .expect("validated definition has declared primary_param")
                .default
        });
        param_display_arc(resolved)
    } else {
        Arc::clone(&stored.part.value)
    };
    // Geometry must match the part as placed: a definition for another symbol or pin layout is
    // refused before anything is interned or mutated (`PD8`).
    validate_instance(
        &to,
        stored.part.symbol,
        &from_def.local_pins,
        stored.local_bounds,
        &new_value,
        &new_params,
    )
    .map_err(CommandError::InvalidInstance)?;

    let to_id = doc.part_defs.intern(to);
    debug_assert_ne!(to_id, from);
    acc.snapshot_part_before(doc, part, true);
    doc.part_defs.release(from);
    doc.part_defs.acquire(to_id);
    let stored = doc.parts.get_mut(part.0).expect("validated part exists");
    stored.def = to_id;
    let old_value = std::mem::replace(&mut stored.part.value, new_value);
    let old_params = std::mem::replace(&mut stored.params, new_params);
    let bounds = doc
        .index
        .bounds(ItemId::Part(part))
        .expect("live part must exist in index");
    acc.record_dirty(bounds);
    Ok(UndoOp::UpdatePartDef {
        from: to_id,
        to: from,
        parts: vec![(part, old_value, old_params)],
    })
}

/// W2.2: plan against the untouched sheet, then commit geometry and wires as one
/// history entry. Redo replays the stored geometry; it never plans again (INV4).
fn apply_isometry(
    doc: &mut Doc,
    items: Vec<ItemId>,
    transform: Isometry,
    policy: FollowPolicy,
    acc: &mut ChangeAcc,
) -> Result<UndoOp, CommandError> {
    if items.is_empty() || transform.is_identity() {
        return Ok(UndoOp::Batch(Vec::new()));
    }
    let mut plan = FollowPlan::default();
    crate::plan_follow(doc, &items, transform, policy, &mut plan).map_err(CommandError::Follow)?;
    validate_moved_wires(doc, &items, transform, &plan)?;
    validate_lattice(doc, &items, transform, &plan)?;
    // Every fallible operation precedes the first edit (WINV4).
    for &wire in &plan.add {
        Doc::validate_wire(wire)?;
    }
    let mut vacated = Vec::new();
    let remove = plan
        .remove
        .iter()
        .map(|&id| {
            let wire = *doc.wire(id).expect("planned wire exists");
            vacated.extend([wire.a, wire.b]);
            (id, wire)
        })
        .collect();
    let mut inverses = vec![apply_wire_plan(
        doc,
        crate::route::AddWiresPlan {
            remove,
            insert: Vec::new(),
        },
        acc,
    )];
    // Every point a moved item leaves may now hold only two collinear wires.
    // Normal form wins over leaving detached wires untouched (WINV3 over WINV2,
    // owner decision 2026-11-17): those wires merge after the move.
    for &item in &items {
        match item {
            ItemId::Wire(id) => {
                let wire = doc
                    .wire(id)
                    .expect("selected wires are outside affected runs");
                vacated.extend([wire.a, wire.b]);
            }
            ItemId::Part(id) => vacated.extend_from_slice(doc.pins(id).expect("validated part")),
            ItemId::Label(id) => vacated.push(doc.label(id).expect("validated label").at),
        }
    }
    for &(id, _) in &plan.labels {
        vacated.push(doc.label(id).expect("planned label exists").at);
    }
    let movement = match transform {
        Isometry::Translate(delta) => {
            apply_move_raw(doc, &items, delta, acc);
            UndoOp::Move {
                items: items.clone(),
                delta: -delta,
            }
        }
        Isometry::Reorient { pivot, by } => {
            apply_reorient_raw(doc, &items, pivot, by, acc);
            UndoOp::Reorient {
                items: items.clone(),
                pivot,
                by: by.inverse(),
            }
        }
        Isometry::Transform { delta, pivot, by } => {
            if by == Orient::IDENTITY {
                apply_move_raw(doc, &items, delta, acc);
                UndoOp::Move {
                    items: items.clone(),
                    delta: -delta,
                }
            } else if delta == Pt::ZERO {
                apply_reorient_raw(doc, &items, pivot, by, acc);
                UndoOp::Reorient {
                    items: items.clone(),
                    pivot,
                    by: by.inverse(),
                }
            } else {
                apply_transform_raw(doc, &items, transform, acc)
            }
        }
    };
    inverses.push(movement);
    let mut landed = Vec::new();
    for (id, at) in plan.labels {
        // WD9: a label riding the run is a labelled point wherever it lands.
        landed.push(at);
        inverses.push(undo::apply_undo_op(doc, UndoOp::SetLabelAt { id, at }, acc));
    }

    // TC-move-14: including existing segments in AddWires' local input splits
    // them at landed pins/ends while retaining their first piece's identity.
    let mut additions = plan.add;
    let mut has_selected_wire = false;
    for &item in &items {
        match item {
            ItemId::Part(id) => landed.extend_from_slice(doc.pins(id).unwrap()),
            ItemId::Wire(id) => {
                has_selected_wire = true;
                let wire = *doc.wire(id).unwrap();
                landed.extend([wire.a, wire.b]);
                additions.push(wire);
            }
            // WD9: a moved label splits the wire body it lands on.
            ItemId::Label(id) => landed.push(doc.label(id).unwrap().at),
        }
    }
    landed.sort_unstable_by_key(|p| (p.x, p.y));
    landed.dedup();
    let mut touched = Vec::new();
    for at in landed {
        doc.index
            .visit_wires_unstamped(Rect { min: at, max: at }, |id, _| {
                touched.push(id);
            });
    }
    touched.sort_unstable_by_key(|id| id.0);
    touched.dedup();
    let normal = if !has_selected_wire && touched.is_empty() && doc.labels().next().is_none() {
        crate::route::plan_follow_add_wires(doc, &additions)
    } else {
        additions.extend(touched.into_iter().map(|id| *doc.wire(id).unwrap()));
        crate::route::plan_add_wires(doc, &additions)
    };
    inverses.push(apply_wire_plan(doc, normal, acc));
    let merges = crate::route::plan_delete_merges(doc, &mut vacated);
    inverses.push(apply_wire_plan(doc, merges, acc));
    // Undo batches run backwards: undo normalisation, labels and the selected
    // geometry before restoring the old affected runs under their exact ids.
    Ok(UndoOp::Batch(inverses))
}

// WD3/WINV1: a foreign pin/end cannot be captured by a selected wire's
// interior. Its own ends may land on foreign bodies (TC-move-14). Selected
// geometry shares the same isometry, so its existing contacts are preserved.
fn validate_moved_wires(
    doc: &Doc,
    items: &[ItemId],
    t: Isometry,
    plan: &FollowPlan,
) -> Result<(), CommandError> {
    let mut wires: Vec<_> = items
        .iter()
        .filter_map(|item| match *item {
            ItemId::Wire(id) => {
                let w = *doc.wire(id).unwrap();
                Some((
                    id,
                    Wire {
                        a: t.apply(w.a).unwrap(),
                        b: t.apply(w.b).unwrap(),
                    },
                ))
            }
            _ => None,
        })
        .collect();
    wires.sort_unstable_by_key(|(id, w)| {
        (
            w.a.x.min(w.b.x),
            w.a.y.min(w.b.y),
            w.a.x.max(w.b.x),
            w.a.y.max(w.b.y),
            id.0,
        )
    });
    if wires.is_empty() {
        return Ok(());
    }
    // Sorted lookups keep large selections linear-logarithmic (no per-item scans).
    let item_key = |item: &ItemId| match *item {
        ItemId::Part(id) => (0u8, id.0),
        ItemId::Wire(id) => (1, id.0),
        ItemId::Label(id) => (2, id.0),
    };
    let mut selected: Vec<_> = items.iter().map(item_key).collect();
    selected.sort_unstable();
    let mut removed: Vec<_> = plan.remove.iter().map(|id| id.0).collect();
    removed.sort_unstable();
    // Replacement ends, sorted by (x, y) for vertical and (y, x) for horizontal
    // range queries along a moved wire.
    let mut ends_xy: Vec<_> = plan.add.iter().flat_map(|w| [w.a, w.b]).collect();
    ends_xy.sort_unstable_by_key(|p| (p.x, p.y));
    ends_xy.dedup();
    let mut ends_yx = ends_xy.clone();
    ends_yx.sort_unstable_by_key(|p| (p.y, p.x));
    let mut scratch = Vec::new();
    let mut best = None;
    for (order, &(wire_id, wire)) in wires.iter().enumerate() {
        let bounds = Rect::from_points(wire.a, wire.b).unwrap();
        // Rank from the canonical low end so stored a/b order never decides.
        let low = bounds.min;
        let interior = |p| p != wire.a && p != wire.b && bounds.contains(p);
        doc.query(bounds, &mut scratch);
        let mut consider = |rule, p: Pt, kind, geometry: [i32; 4], id, pin, blocker| {
            let key = (
                rule,
                order,
                low.manhattan_distance(p),
                p.x,
                p.y,
                kind,
                geometry,
                id,
                pin,
            );
            if best.as_ref().is_none_or(|&(old, _)| key < old) {
                best = Some((
                    key,
                    CommandError::Capture {
                        wire: wire_id,
                        blocker,
                    },
                ));
            }
        };
        // A replaced run's fixed far end still exists in the final geometry.
        // The router permits its own endpoint on a moved wire body; that does
        // not authorize the selected wire to capture it (WINV1).
        let along = if wire.a.y == wire.b.y {
            let lo = ends_yx.partition_point(|p| (p.y, p.x) < (bounds.min.y, bounds.min.x));
            let hi = ends_yx.partition_point(|p| (p.y, p.x) <= (bounds.max.y, bounds.max.x));
            &ends_yx[lo..hi]
        } else {
            let lo = ends_xy.partition_point(|p| (p.x, p.y) < (bounds.min.x, bounds.min.y));
            let hi = ends_xy.partition_point(|p| (p.x, p.y) <= (bounds.max.x, bounds.max.y));
            &ends_xy[lo..hi]
        };
        for &p in along {
            if interior(p) {
                let source = plan
                    .remove
                    .iter()
                    .copied()
                    .filter(|&id| {
                        let old = doc.wire(id).unwrap();
                        old.a == p || old.b == p
                    })
                    .min_by_key(|id| id.0)
                    .or_else(|| plan.remove.iter().copied().min_by_key(|id| id.0))
                    .expect("replacement wires have an original run");
                consider(0, p, 1, [0; 4], source.0, 0, Blocker::WireEnd(source));
            }
        }
        for &item in &scratch {
            if selected.binary_search(&item_key(&item)).is_ok() {
                continue;
            }
            match item {
                ItemId::Part(part) => {
                    let body = doc.part_body(part).unwrap();
                    if crate::route::blocks_body(wire, body, doc.pins(part).unwrap()) {
                        // WD4: rank by entry point, then body geometry, then id;
                        // a body outranks an overlap as in `check_new_wires`.
                        let entry = Pt {
                            x: low.x.clamp(body.min.x, body.max.x),
                            y: low.y.clamp(body.min.y, body.max.y),
                        };
                        let geometry = [body.min.x, body.min.y, body.max.x, body.max.y];
                        consider(1, entry, 0, geometry, part.0, 0, Blocker::Body(part));
                    }
                    for (pin, &p) in doc.pins(part).unwrap().iter().enumerate() {
                        if interior(p) {
                            consider(0, p, 0, [0; 4], part.0, pin, Blocker::Pin { part, pin });
                        }
                    }
                }
                ItemId::Wire(id) if removed.binary_search(&id.0).is_err() => {
                    let other = *doc.wire(id).unwrap();
                    for p in [other.a, other.b] {
                        if interior(p) {
                            consider(0, p, 1, [0; 4], id.0, 0, Blocker::WireEnd(id));
                        }
                    }
                    let other_bounds = Rect::from_points(other.a, other.b).unwrap();
                    if (wire.a.y == wire.b.y
                        && other.a.y == other.b.y
                        && wire.a.y == other.a.y
                        && bounds.min.x.max(other_bounds.min.x)
                            < bounds.max.x.min(other_bounds.max.x))
                        || (wire.a.x == wire.b.x
                            && other.a.x == other.b.x
                            && wire.a.x == other.a.x
                            && bounds.min.y.max(other_bounds.min.y)
                                < bounds.max.y.min(other_bounds.max.y))
                    {
                        let first = Pt {
                            x: low.x.clamp(other_bounds.min.x, other_bounds.max.x),
                            y: low.y.clamp(other_bounds.min.y, other_bounds.max.y),
                        };
                        consider(2, first, 1, [0; 4], id.0, 0, Blocker::Overlap(id));
                    }
                }
                _ => {}
            }
        }
    }
    if let Some((_, error)) = best {
        Err(error)
    } else {
        Ok(())
    }
}

fn on_lattice(p: Pt) -> bool {
    p.x % crate::PIN_LATTICE_NM == 0 && p.y % crate::PIN_LATTICE_NM == 0
}

// WINV3/WK1: a move never takes a wire end off the lattice, and never creates a
// split off the lattice: no off-lattice pin, label or end lands on a wire body
// (TC-move-14/WD9), and no moved or routed wire covers a stationary off-lattice
// label. Ends already off the lattice (legacy fixtures) are not judged on their
// own. The lowest violating point is reported, independent of item and end order.
fn validate_lattice(
    doc: &Doc,
    items: &[ItemId],
    t: Isometry,
    plan: &FollowPlan,
) -> Result<(), CommandError> {
    let mut worst: Option<Pt> = None;
    let mut report = |p: Pt| {
        if worst.is_none_or(|w| (p.x, p.y) < (w.x, w.y)) {
            worst = Some(p);
        }
    };
    let has_labels = doc.labels().next().is_some();
    let mut landed = Vec::new();
    let mut legacy_ends = Vec::new();
    let mut moved_wires = if has_labels {
        plan.add.clone()
    } else {
        Vec::new()
    };
    let mut selected_wires = Vec::new();
    let mut moved_labels: Vec<u32> = if has_labels {
        plan.labels.iter().map(|&(id, _)| id.0).collect()
    } else {
        Vec::new()
    };
    for &item in items {
        match item {
            ItemId::Wire(id) => {
                selected_wires.push(id.0);
                let w = *doc.wire(id).unwrap();
                let moved = Wire {
                    a: t.apply(w.a)?,
                    b: t.apply(w.b)?,
                };
                for (old, at) in [(w.a, moved.a), (w.b, moved.b)] {
                    if on_lattice(old) && !on_lattice(at) {
                        report(at);
                    } else if !on_lattice(at) {
                        // A legacy off-lattice end may still split legacy wires,
                        // as AddWires does, but never a lattice wire.
                        legacy_ends.push(at);
                    }
                }
                // Only a lattice wire can be split off the lattice by a label.
                if has_labels && on_lattice(moved.a) && on_lattice(moved.b) {
                    moved_wires.push(moved);
                }
            }
            ItemId::Part(id) => {
                for &p in doc.pins(id).unwrap() {
                    let at = t.apply(p)?;
                    if !on_lattice(at) {
                        landed.push(at);
                    }
                }
            }
            ItemId::Label(id) => {
                if has_labels {
                    moved_labels.push(id.0);
                }
                let at = t.apply(doc.label(id).unwrap().at)?;
                if !on_lattice(at) {
                    landed.push(at);
                }
            }
        }
    }
    for &(_, at) in &plan.labels {
        if !on_lattice(at) {
            landed.push(at);
        }
    }
    let interior = |w: Wire, p: Pt| {
        p != w.a && p != w.b && Rect::from_points(w.a, w.b).is_ok_and(|r| r.contains(p))
    };
    let mut query = Vec::new();
    if !landed.is_empty() || !legacy_ends.is_empty() {
        landed.sort_unstable_by_key(|p| (p.x, p.y));
        landed.dedup();
        let mut removed: Vec<_> = plan.remove.iter().map(|id| id.0).collect();
        removed.sort_unstable();
        selected_wires.sort_unstable();
        let tagged = landed
            .into_iter()
            .map(|p| (p, false))
            .chain(legacy_ends.into_iter().map(|p| (p, true)));
        for (at, legacy) in tagged {
            let judged = |w: Wire| !legacy || (on_lattice(w.a) && on_lattice(w.b));
            let mut hit = plan.add.iter().any(|&w| judged(w) && interior(w, at));
            doc.query(Rect { min: at, max: at }, &mut query);
            hit |= query.iter().any(|item| match *item {
                ItemId::Wire(id) => {
                    let w = *doc.wire(id).unwrap();
                    removed.binary_search(&id.0).is_err()
                        && selected_wires.binary_search(&id.0).is_err()
                        && judged(w)
                        && interior(w, at)
                }
                _ => false,
            });
            if hit {
                report(at);
            }
        }
    }
    if has_labels {
        moved_labels.sort_unstable();
        for wire in moved_wires {
            let Ok(bounds) = Rect::from_points(wire.a, wire.b) else {
                continue;
            };
            doc.query(bounds, &mut query);
            for item in &query {
                if let ItemId::Label(id) = *item
                    && moved_labels.binary_search(&id.0).is_err()
                {
                    let at = doc.label(id).unwrap().at;
                    if !on_lattice(at) && interior(wire, at) {
                        report(at);
                    }
                }
            }
        }
    }
    match worst {
        Some(at) => Err(CommandError::OffLattice(at)),
        None => Ok(()),
    }
}

fn contains_plugin_patch(cmds: &[Command]) -> bool {
    cmds.iter().any(|cmd| match cmd {
        Command::PluginPatch { .. } => true,
        Command::Batch(inner) => contains_plugin_patch(inner),
        _ => false,
    })
}

fn rollback_undo_ops(
    doc: &mut Doc,
    undo_ops: Vec<UndoOp>,
    parts_len: usize,
    wires_len: usize,
    labels_len: usize,
    defs_len: usize,
) {
    let mut scratch = ChangeAcc::default();
    for op in undo_ops.into_iter().rev() {
        undo::apply_undo_op(doc, op, &mut scratch);
    }
    // Rolled-back allocations were never issued by a committed command.
    // Preserve all previously issued IDs while restoring exact pre-batch state.
    doc.parts.slots.truncate(parts_len);
    doc.wires.slots.truncate(wires_len);
    doc.labels.slots.truncate(labels_len);
    // PD8: definitions interned by rolled-back steps were never issued either.
    doc.part_defs.truncate(defs_len);
}

#[derive(Clone, Copy)]
enum CreatedCmdKind {
    PlacePart,
    AddLabel,
    AddWires,
    Paste,
    Other,
}

impl CreatedCmdKind {
    fn from_cmd(cmd: &Command) -> Self {
        match cmd {
            Command::PlacePart { .. } | Command::PlaceChecked { .. } => Self::PlacePart,
            Command::AddLabel(_) => Self::AddLabel,
            Command::DrawWires(_) | Command::AddWires(_) => Self::AddWires,
            Command::PasteChecked { .. } | Command::Paste { .. } => Self::Paste,
            _ => Self::Other,
        }
    }
}

enum WireCount {
    Zero,
    One(WireId),
    Multiple,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct WireLine {
    horizontal: bool,
    coord: i32,
}

#[derive(Clone, Copy)]
struct WireSpan {
    lo: i32,
    hi: i32,
}

fn wire_line_and_span(w: Wire) -> Option<(WireLine, WireSpan)> {
    if w.a.y == w.b.y {
        Some((
            WireLine {
                horizontal: true,
                coord: w.a.y,
            },
            WireSpan {
                lo: w.a.x.min(w.b.x),
                hi: w.a.x.max(w.b.x),
            },
        ))
    } else if w.a.x == w.b.x {
        Some((
            WireLine {
                horizontal: false,
                coord: w.a.x,
            },
            WireSpan {
                lo: w.a.y.min(w.b.y),
                hi: w.a.y.max(w.b.y),
            },
        ))
    } else {
        None
    }
}

fn count_new_wires(doc: &Doc, removed: &[(WireId, Wire)], added: &[WireId]) -> WireCount {
    if removed.is_empty() {
        return match added {
            [] => WireCount::Zero,
            [wid] => WireCount::One(*wid),
            _ => WireCount::Multiple,
        };
    }

    let removed_ids: rustc_hash::FxHashSet<WireId> = removed.iter().map(|(rid, _)| *rid).collect();
    let mut old_by_line: Option<rustc_hash::FxHashMap<WireLine, Vec<WireSpan>>> = None;
    let mut found: Option<WireId> = None;

    for &wid in added {
        if removed_ids.contains(&wid) {
            continue;
        }
        let is_split_piece = doc
            .wire(wid)
            .and_then(|&w| wire_line_and_span(w))
            .is_some_and(|(line, span)| {
                let by_line = old_by_line.get_or_insert_with(|| {
                    let mut map: rustc_hash::FxHashMap<WireLine, Vec<WireSpan>> =
                        rustc_hash::FxHashMap::default();
                    for &(_, old_wire) in removed {
                        if let Some((old_line, old_span)) = wire_line_and_span(old_wire) {
                            map.entry(old_line).or_default().push(old_span);
                        }
                    }
                    map
                });
                by_line
                    .get(&line)
                    .is_some_and(|spans| spans.iter().any(|o| o.lo <= span.lo && span.hi <= o.hi))
            });
        if is_split_piece {
            continue;
        }
        if found.is_some() {
            return WireCount::Multiple;
        }
        found = Some(wid);
    }

    match found {
        Some(wid) => WireCount::One(wid),
        None => WireCount::Zero,
    }
}

fn single_created_target(doc: &Doc, kind: CreatedCmdKind, op: &UndoOp) -> Option<ItemId> {
    match (kind, op) {
        (CreatedCmdKind::PlacePart, UndoOp::RemovePart(id)) => Some(ItemId::Part(*id)),
        (CreatedCmdKind::AddLabel, UndoOp::RemoveLabel(id)) => Some(ItemId::Label(*id)),
        (CreatedCmdKind::AddLabel, UndoOp::Batch(ops)) => match ops.first() {
            Some(UndoOp::RemoveLabel(id)) => Some(ItemId::Label(*id)),
            _ => None,
        },
        (CreatedCmdKind::AddWires, UndoOp::ReplaceWires { removed, added, .. }) => {
            match count_new_wires(doc, removed, added) {
                WireCount::One(wid) => Some(ItemId::Wire(wid)),
                WireCount::Zero | WireCount::Multiple => None,
            }
        }
        (CreatedCmdKind::Paste, UndoOp::Batch(ops)) => {
            let mut created: Option<ItemId> = None;
            for sub in ops {
                match sub {
                    UndoOp::DeleteRemove(items) => {
                        if items.len() > 1 || (items.len() == 1 && created.is_some()) {
                            return None;
                        }
                        if let Some(&item) = items.first() {
                            created = Some(item);
                        }
                    }
                    UndoOp::ReplaceWires { removed, added, .. } => {
                        match count_new_wires(doc, removed, added) {
                            WireCount::Multiple => return None,
                            WireCount::One(wid) => {
                                if created.is_some() {
                                    return None;
                                }
                                created = Some(ItemId::Wire(wid));
                            }
                            WireCount::Zero => {}
                        }
                    }
                    _ => {}
                }
            }
            created
        }
        _ => None,
    }
}

fn apply_plugin_patch(
    doc: &mut Doc,
    namespace: PluginNamespace,
    schematic_ops: Vec<Command>,
    ext_ops: Vec<ExtOp>,
    acc: &mut ChangeAcc,
) -> Result<UndoOp, CommandError> {
    if !PluginNamespace::is_valid(namespace.as_str()) {
        return Err(CommandError::InvalidPluginNamespace);
    }
    if contains_plugin_patch(&schematic_ops) {
        return Err(CommandError::NestedPluginPatch);
    }
    let parts_len = doc.parts.slots.len();
    let wires_len = doc.wires.slots.len();
    let labels_len = doc.labels.slots.len();
    let defs_len = doc.part_defs.len();

    let mut undo_ops = Vec::with_capacity(schematic_ops.len() + 1);
    let mut created_targets = Vec::with_capacity(schematic_ops.len());
    for cmd in schematic_ops {
        let kind = CreatedCmdKind::from_cmd(&cmd);
        match apply_inner(doc, cmd, acc) {
            Ok(op) => {
                created_targets.push(single_created_target(doc, kind, &op));
                undo_ops.push(op);
            }
            Err(err) => {
                rollback_undo_ops(doc, undo_ops, parts_len, wires_len, labels_len, defs_len);
                return Err(err);
            }
        }
    }

    let mut staged_doc: Option<Option<StoredExtEntry>> = None;
    let mut staged_items: BTreeMap<ItemId, Option<StoredExtEntry>> = BTreeMap::new();

    for ext_op in ext_ops {
        match ext_op {
            ExtOp::SetDoc(entry) => {
                let stored = StoredExtEntry::new(entry);
                if stored.compact_ron_bytes > MAX_EXT_NAMESPACE_BYTES {
                    rollback_undo_ops(doc, undo_ops, parts_len, wires_len, labels_len, defs_len);
                    return Err(CommandError::ExtLimitExceeded);
                }
                staged_doc = Some(Some(stored));
            }
            ExtOp::RemoveDoc => {
                staged_doc = Some(None);
            }
            ExtOp::SetItem { target, entry } => {
                let Some(item) = resolve_ext_target(doc, &created_targets, target) else {
                    rollback_undo_ops(doc, undo_ops, parts_len, wires_len, labels_len, defs_len);
                    return Err(CommandError::InvalidExtTarget);
                };
                let stored = StoredExtEntry::new(entry);
                if stored.compact_ron_bytes > MAX_EXT_NAMESPACE_BYTES {
                    rollback_undo_ops(doc, undo_ops, parts_len, wires_len, labels_len, defs_len);
                    return Err(CommandError::ExtLimitExceeded);
                }
                staged_items.insert(item, Some(stored));
            }
            ExtOp::RemoveItem { target } => {
                let Some(item) = resolve_ext_target(doc, &created_targets, target) else {
                    rollback_undo_ops(doc, undo_ops, parts_len, wires_len, labels_len, defs_len);
                    return Err(CommandError::InvalidExtTarget);
                };
                staged_items.insert(item, None);
            }
        }
    }

    let existing = doc.ext.namespaces.get(&namespace);
    let old_doc = existing.and_then(|block| block.doc.as_ref());
    let old_items = existing.map(|block| &block.items);

    let doc_change: Option<(Option<ExtEntry>, Option<StoredExtEntry>)> = match staged_doc {
        Some(next) => {
            let same = match (&next, old_doc) {
                (None, None) => true,
                (Some(new_s), Some(old_s)) => new_s.entry == old_s.entry,
                _ => false,
            };
            if same {
                None
            } else {
                Some((old_doc.map(|s| s.entry.clone()), next))
            }
        }
        None => None,
    };

    let mut item_changes: Vec<(ItemId, Option<ExtEntry>, Option<StoredExtEntry>)> = Vec::new();
    for (item, next) in staged_items {
        let old_s = old_items.and_then(|m| m.get(&item));
        let same = match (&next, old_s) {
            (None, None) => true,
            (Some(new_s), Some(old_s)) => new_s.entry == old_s.entry,
            _ => false,
        };
        if !same {
            item_changes.push((item, old_s.map(|s| s.entry.clone()), next));
        }
    }

    if doc_change.is_some() || !item_changes.is_empty() {
        let old_ns_bytes = existing.map_or(0, |b| b.serialized_bytes(&namespace));
        let old_existed = existing.is_some();
        let cand_doc_bytes = match &doc_change {
            Some((_, next)) => next.as_ref().map(|s| s.compact_ron_bytes),
            None => old_doc.map(|s| s.compact_ron_bytes),
        };
        let mut cand_item_count = old_items.map_or(0, BTreeMap::len);
        let mut cand_items_bytes = existing.map_or(0, |b| b.items_bytes);
        for &(item, _, _) in &item_changes {
            if let Some(old_s) = old_items.and_then(|m| m.get(&item)) {
                cand_item_count -= 1;
                cand_items_bytes -= item_entry_compact_ron_bytes(item, old_s.compact_ron_bytes);
            }
        }
        for &(item, _, ref next) in &item_changes {
            if let Some(new_s) = next {
                cand_item_count += 1;
                cand_items_bytes = cand_items_bytes
                    .saturating_add(item_entry_compact_ron_bytes(item, new_s.compact_ron_bytes));
            }
        }
        let new_exists = cand_doc_bytes.is_some() || cand_item_count > 0;
        let cand_ns_bytes = if new_exists {
            namespace_compact_ron_bytes(
                &namespace,
                cand_doc_bytes,
                cand_item_count,
                cand_items_bytes,
            )
        } else {
            0
        };
        let old_ns_count = doc.ext.namespace_count();
        let cand_ns_count = match (old_existed, new_exists) {
            (false, true) => old_ns_count + 1,
            (true, false) => old_ns_count - 1,
            _ => old_ns_count,
        };
        let current_total = doc.ext.serialized_bytes();
        let cand_total_bytes = match (old_existed, new_exists) {
            (false, true) => {
                if old_ns_count == 0 {
                    2usize.saturating_add(cand_ns_bytes)
                } else {
                    current_total
                        .saturating_add(1)
                        .saturating_add(cand_ns_bytes)
                }
            }
            (true, false) => {
                if old_ns_count == 1 {
                    0
                } else {
                    current_total - 1 - old_ns_bytes
                }
            }
            (true, true) => (current_total - old_ns_bytes).saturating_add(cand_ns_bytes),
            (false, false) => current_total,
        };
        if cand_ns_count > MAX_EXT_NAMESPACES
            || cand_ns_bytes > MAX_EXT_NAMESPACE_BYTES
            || cand_total_bytes > MAX_EXT_TOTAL_BYTES
        {
            rollback_undo_ops(doc, undo_ops, parts_len, wires_len, labels_len, defs_len);
            return Err(CommandError::ExtLimitExceeded);
        }

        let prev_doc = doc_change.map(|(prev, next)| {
            doc.ext.set_or_remove_stored_doc(&namespace, next);
            prev
        });
        let mut prev_items = Vec::with_capacity(item_changes.len());
        for (item, prev, next) in item_changes {
            doc.ext.set_or_remove_stored_item(&namespace, item, next);
            prev_items.push((item, prev));
        }
        debug_assert_eq!(doc.ext.serialized_bytes(), cand_total_bytes);
        debug_assert_eq!(
            doc.ext.namespace_serialized_bytes(namespace.as_str()),
            cand_ns_bytes
        );
        debug_assert!(doc.ext.check_limits().is_ok());

        acc.ext_changed = true;
        undo_ops.push(UndoOp::ExtDelta {
            namespace,
            doc: prev_doc,
            items: prev_items,
        });
    }

    Ok(UndoOp::Batch(undo_ops))
}

fn resolve_ext_target(
    doc: &Doc,
    created_targets: &[Option<ItemId>],
    target: ExtTarget,
) -> Option<ItemId> {
    let item = match target {
        ExtTarget::Existing(item) => item,
        ExtTarget::Created { op_index } => created_targets.get(op_index).copied().flatten()?,
    };
    doc.item_exists(item).then_some(item)
}

fn apply_batch(
    doc: &mut Doc,
    cmds: Vec<Command>,
    acc: &mut ChangeAcc,
) -> Result<UndoOp, CommandError> {
    if contains_plugin_patch(&cmds) {
        return Err(CommandError::NestedPluginPatch);
    }
    let parts_len = doc.parts.slots.len();
    let wires_len = doc.wires.slots.len();
    let labels_len = doc.labels.slots.len();
    let defs_len = doc.part_defs.len();
    let mut undo_ops = Vec::with_capacity(cmds.len());
    for cmd in cmds {
        match apply_inner(doc, cmd, acc) {
            Ok(op) => undo_ops.push(op),
            Err(err) => {
                rollback_undo_ops(doc, undo_ops, parts_len, wires_len, labels_len, defs_len);
                return Err(err);
            }
        }
    }
    Ok(UndoOp::Batch(undo_ops))
}

fn ensure_exists(doc: &Doc, item: ItemId) -> Result<(), CommandError> {
    let exists = match item {
        ItemId::Part(id) => doc.parts.get(id.0).is_some(),
        ItemId::Wire(id) => doc.wires.get(id.0).is_some(),
        ItemId::Label(id) => doc.labels.get(id.0).is_some(),
    };
    if exists {
        Ok(())
    } else {
        Err(CommandError::MissingItem(item))
    }
}

fn check_unique(items: &[ItemId]) -> Result<(), CommandError> {
    if items.len() <= 1 {
        return Ok(());
    }
    if items.len() <= 16 {
        for i in 0..items.len() {
            for j in (i + 1)..items.len() {
                if items[i] == items[j] {
                    return Err(CommandError::DuplicateItem(items[i]));
                }
            }
        }
        return Ok(());
    }
    let mut keys: SmallVec<[u64; 128]> = items
        .iter()
        .map(|&id| {
            let (tag, raw) = match id {
                ItemId::Part(p) => (0u64, p.0),
                ItemId::Wire(w) => (1u64, w.0),
                ItemId::Label(l) => (2u64, l.0),
            };
            (tag << 32) | u64::from(raw)
        })
        .collect();
    keys.sort_unstable();
    for pair in keys.windows(2) {
        if pair[0] == pair[1] {
            let tag = (pair[0] >> 32) as u8;
            let raw = pair[0] as u32;
            let dup = match tag {
                0 => ItemId::Part(PartId(raw)),
                1 => ItemId::Wire(WireId(raw)),
                _ => ItemId::Label(LabelId(raw)),
            };
            return Err(CommandError::DuplicateItem(dup));
        }
    }
    Ok(())
}

fn validate_move(doc: &Doc, items: &[ItemId], delta: Pt) -> Result<(), CommandError> {
    for &item in items {
        match item {
            ItemId::Part(id) => {
                let stored = doc.parts.get(id.0).ok_or(CommandError::MissingItem(item))?;
                let new_at = stored.part.at.checked_add(delta)?;
                for &pin in &stored.pins {
                    pin.checked_add(delta)?;
                }
                Doc::part_bounds_at(new_at, stored.part.orient, stored.local_bounds)?;
            }
            ItemId::Wire(id) => {
                let wire = doc.wires.get(id.0).ok_or(CommandError::MissingItem(item))?;
                wire.a.checked_add(delta)?;
                wire.b.checked_add(delta)?;
            }
            ItemId::Label(id) => {
                let stored = doc
                    .labels
                    .get(id.0)
                    .ok_or(CommandError::MissingItem(item))?;
                stored.label.at.checked_add(delta)?;
            }
        }
    }
    check_unique(items)
}

fn validate_reorient(
    doc: &Doc,
    items: &[ItemId],
    pivot: Pt,
    by: Orient,
) -> Result<(), CommandError> {
    for &item in items {
        match item {
            ItemId::Part(id) => {
                let stored = doc.parts.get(id.0).ok_or(CommandError::MissingItem(item))?;
                let new_at = by.checked_apply_around(stored.part.at, pivot)?;
                let new_orient = stored.part.orient.then(by);
                for &pin in &stored.pins {
                    by.checked_apply_around(pin, pivot)?;
                }
                Doc::part_bounds_at(new_at, new_orient, stored.local_bounds)?;
            }
            ItemId::Wire(id) => {
                let wire = doc.wires.get(id.0).ok_or(CommandError::MissingItem(item))?;
                by.checked_apply_around(wire.a, pivot)?;
                by.checked_apply_around(wire.b, pivot)?;
            }
            ItemId::Label(id) => {
                let stored = doc
                    .labels
                    .get(id.0)
                    .ok_or(CommandError::MissingItem(item))?;
                by.checked_apply_around(stored.label.at, pivot)?;
            }
        }
    }
    check_unique(items)
}

fn validate_transform(
    doc: &Doc,
    items: &[ItemId],
    transform: Isometry,
) -> Result<(), CommandError> {
    let by = transform.orient();
    for &item in items {
        match item {
            ItemId::Part(id) => {
                let stored = doc.parts.get(id.0).ok_or(CommandError::MissingItem(item))?;
                let new_at = transform.apply(stored.part.at)?;
                let new_orient = stored.part.orient.then(by);
                for &pin in &stored.pins {
                    transform.apply(pin)?;
                }
                Doc::part_bounds_at(new_at, new_orient, stored.local_bounds)?;
            }
            ItemId::Wire(id) => {
                let wire = doc.wires.get(id.0).ok_or(CommandError::MissingItem(item))?;
                transform.apply(wire.a)?;
                transform.apply(wire.b)?;
            }
            ItemId::Label(id) => {
                let stored = doc
                    .labels
                    .get(id.0)
                    .ok_or(CommandError::MissingItem(item))?;
                transform.apply(stored.label.at)?;
            }
        }
    }
    check_unique(items)
}

pub(crate) fn apply_move_raw(doc: &mut Doc, items: &[ItemId], delta: Pt, acc: &mut ChangeAcc) {
    if delta == Pt::ZERO {
        return;
    }

    // Pass 1: detach old positions from spatial index, connectivity, and point incidence.
    for &item in items {
        match item {
            ItemId::Part(id) => {
                acc.snapshot_part_before(doc, id, false);
                let old_bounds = doc
                    .index
                    .remove(item)
                    .expect("validated part must exist in index");
                acc.record_dirty(old_bounds);
                doc.connectivity.remove_part_raw(id);
                let pins = &doc.parts.get(id.0).expect("validated part exists").pins;
                if !pins.is_empty() {
                    acc.nets_changed = true;
                }
                for (pin, &at) in pins.iter().enumerate() {
                    doc.points.remove(at, End::Pin { part: id, pin });
                }
            }
            ItemId::Wire(id) => {
                let wire = *doc.wires.get(id.0).expect("validated wire exists");
                acc.snapshot_wire_before(id, wire);
                let old_bounds = doc
                    .index
                    .remove(item)
                    .expect("validated wire must exist in index");
                acc.record_dirty(old_bounds);
                doc.connectivity.remove_wire(id);
                doc.points.remove(wire.a, End::Wire(id));
                doc.points.remove(wire.b, End::Wire(id));
                acc.nets_changed = true;
            }
            ItemId::Label(id) => {
                let label = doc.labels.get(id.0).expect("validated label exists");
                acc.snapshot_label_before(id, label);
                let old_bounds = doc
                    .index
                    .remove(item)
                    .expect("validated label must exist in index");
                acc.record_dirty(old_bounds);
                doc.connectivity.remove_label(id);
                acc.nets_changed = true;
            }
        }
    }

    // Pass 2: mutate coordinates in-place and re-register in spatial index, connectivity, points.
    for &item in items {
        match item {
            ItemId::Part(id) => {
                let stored = doc.parts.get_mut(id.0).expect("validated part exists");
                stored.part.at = stored.part.at + delta;
                for pin in &mut stored.pins {
                    *pin = *pin + delta;
                }
                let area = Doc::part_envelope_raw(
                    stored.part.at,
                    stored.part.orient,
                    stored.local_bounds,
                    &stored.pins,
                )
                .expect("validated moved part bounds");
                doc.index.insert(item, area).unwrap();
                doc.connectivity.add_part(id, &stored.pins);
                for (pin, &at) in stored.pins.iter().enumerate() {
                    doc.points.insert(at, End::Pin { part: id, pin });
                }
                acc.record_dirty(area);
            }
            ItemId::Wire(id) => {
                let wire = doc.wires.get_mut(id.0).expect("validated wire exists");
                wire.a = wire.a + delta;
                wire.b = wire.b + delta;
                let moved = *wire;
                let area = Rect::from_points(moved.a, moved.b).unwrap();
                doc.index.insert(item, area).unwrap();
                doc.connectivity.add_wire(id, moved);
                doc.points.insert(moved.a, End::Wire(id));
                doc.points.insert(moved.b, End::Wire(id));
                acc.record_dirty(area);
            }
            ItemId::Label(id) => {
                let stored = doc.labels.get_mut(id.0).expect("validated label exists");
                stored.label.at = stored.label.at + delta;
                let area = Rect {
                    min: stored.label.at,
                    max: stored.label.at,
                };
                doc.index.insert(item, area).unwrap();
                doc.connectivity.add_label(id, &stored.label);
                acc.record_dirty(area);
            }
        }
    }
}

pub(crate) fn apply_reorient_raw(
    doc: &mut Doc,
    items: &[ItemId],
    pivot: Pt,
    by: Orient,
    acc: &mut ChangeAcc,
) {
    if by == Orient::IDENTITY {
        return;
    }

    // Pass 1: detach old state.
    for &item in items {
        match item {
            ItemId::Part(id) => {
                acc.snapshot_part_before(doc, id, false);
                let old_bounds = doc
                    .index
                    .remove(item)
                    .expect("validated part must exist in index");
                acc.record_dirty(old_bounds);
                doc.connectivity.remove_part_raw(id);
                let pins = &doc.parts.get(id.0).expect("validated part exists").pins;
                if !pins.is_empty() {
                    acc.nets_changed = true;
                }
                for (pin, &at) in pins.iter().enumerate() {
                    doc.points.remove(at, End::Pin { part: id, pin });
                }
            }
            ItemId::Wire(id) => {
                let wire = *doc.wires.get(id.0).expect("validated wire exists");
                acc.snapshot_wire_before(id, wire);
                let old_bounds = doc
                    .index
                    .remove(item)
                    .expect("validated wire must exist in index");
                acc.record_dirty(old_bounds);
                doc.connectivity.remove_wire(id);
                doc.points.remove(wire.a, End::Wire(id));
                doc.points.remove(wire.b, End::Wire(id));
                acc.nets_changed = true;
            }
            ItemId::Label(id) => {
                let label = doc.labels.get(id.0).expect("validated label exists");
                acc.snapshot_label_before(id, label);
                let old_bounds = doc
                    .index
                    .remove(item)
                    .expect("validated label must exist in index");
                acc.record_dirty(old_bounds);
                doc.connectivity.remove_label(id);
                acc.nets_changed = true;
            }
        }
    }

    // Pass 2: reorient in-place and re-register.
    for &item in items {
        match item {
            ItemId::Part(id) => {
                let stored = doc.parts.get_mut(id.0).expect("validated part exists");
                let (old_at, old_des, old_val) = (
                    stored.part.at,
                    stored.designator_offset,
                    stored.value_offset,
                );
                stored.part.at = by
                    .checked_apply_around(stored.part.at, pivot)
                    .expect("validated part anchor");
                stored.part.orient = stored.part.orient.then(by);
                for pin in &mut stored.pins {
                    *pin = by.checked_apply_around(*pin, pivot).expect("validated pin");
                }
                // K15 / INV4: manual label offsets turn with the part; `by.inverse()` restores
                // them exactly because an `Orient` is a signed axis permutation.
                stored.designator_offset = old_des.map(|o| by.apply(o));
                stored.value_offset = old_val.map(|o| by.apply(o));
                let area = Doc::part_envelope_raw(
                    stored.part.at,
                    stored.part.orient,
                    stored.local_bounds,
                    &stored.pins,
                )
                .expect("validated reoriented part bounds");
                record_turned_label_dirty(acc, stored, old_at, area, old_des, old_val);
                doc.index.insert(item, area).unwrap();
                doc.connectivity.add_part(id, &stored.pins);
                for (pin, &at) in stored.pins.iter().enumerate() {
                    doc.points.insert(at, End::Pin { part: id, pin });
                }
                acc.record_dirty(area);
            }
            ItemId::Wire(id) => {
                let wire = doc.wires.get_mut(id.0).expect("validated wire exists");
                wire.a = by
                    .checked_apply_around(wire.a, pivot)
                    .expect("validated wire.a");
                wire.b = by
                    .checked_apply_around(wire.b, pivot)
                    .expect("validated wire.b");
                let moved = *wire;
                let area = Rect::from_points(moved.a, moved.b).unwrap();
                doc.index.insert(item, area).unwrap();
                doc.connectivity.add_wire(id, moved);
                doc.points.insert(moved.a, End::Wire(id));
                doc.points.insert(moved.b, End::Wire(id));
                acc.record_dirty(area);
            }
            ItemId::Label(id) => {
                let stored = doc.labels.get_mut(id.0).expect("validated label exists");
                stored.label.at = by
                    .checked_apply_around(stored.label.at, pivot)
                    .expect("validated label.at");
                if let LabelKind::Global { orient, .. } = &mut stored.kind {
                    *orient = orient.then(by);
                }
                let area = Rect {
                    min: stored.label.at,
                    max: stored.label.at,
                };
                doc.index.insert(item, area).unwrap();
                doc.connectivity.add_label(id, &stored.label);
                acc.record_dirty(area);
            }
        }
    }
}

fn apply_transform_raw(
    doc: &mut Doc,
    items: &[ItemId],
    transform: Isometry,
    acc: &mut ChangeAcc,
) -> UndoOp {
    if transform.is_identity() {
        return UndoOp::Batch(Vec::new());
    }
    let by = transform.orient();
    let mut old_parts = Vec::new();
    let mut old_wires = Vec::new();
    let mut old_labels = Vec::new();

    // Pass 1: snapshot originals and detach old positions from index, connectivity, and points.
    for &item in items {
        match item {
            ItemId::Part(id) => {
                acc.snapshot_part_before(doc, id, false);
                let old_bounds = doc
                    .index
                    .remove(item)
                    .expect("validated part must exist in index");
                acc.record_dirty(old_bounds);
                doc.connectivity.remove_part_raw(id);
                let stored = doc.parts.get(id.0).expect("validated part exists");
                if !stored.pins.is_empty() {
                    acc.nets_changed = true;
                }
                for (pin, &at) in stored.pins.iter().enumerate() {
                    doc.points.remove(at, End::Pin { part: id, pin });
                }
                old_parts.push((id, stored.clone()));
            }
            ItemId::Wire(id) => {
                let wire = *doc.wires.get(id.0).expect("validated wire exists");
                acc.snapshot_wire_before(id, wire);
                let old_bounds = doc
                    .index
                    .remove(item)
                    .expect("validated wire must exist in index");
                acc.record_dirty(old_bounds);
                doc.connectivity.remove_wire(id);
                doc.points.remove(wire.a, End::Wire(id));
                doc.points.remove(wire.b, End::Wire(id));
                acc.nets_changed = true;
                old_wires.push((id, wire));
            }
            ItemId::Label(id) => {
                let label = doc
                    .labels
                    .get(id.0)
                    .expect("validated label exists")
                    .clone();
                acc.snapshot_label_before(id, &label);
                let old_bounds = doc
                    .index
                    .remove(item)
                    .expect("validated label must exist in index");
                acc.record_dirty(old_bounds);
                doc.connectivity.remove_label(id);
                acc.nets_changed = true;
                old_labels.push((id, label));
            }
        }
    }

    // Pass 2: transform in-place in one step (no out-of-bounds intermediate) and re-register.
    for &item in items {
        match item {
            ItemId::Part(id) => {
                let stored = doc.parts.get_mut(id.0).expect("validated part exists");
                let (old_at, old_des, old_val) = (
                    stored.part.at,
                    stored.designator_offset,
                    stored.value_offset,
                );
                stored.part.at = transform
                    .apply(stored.part.at)
                    .expect("validated part anchor");
                stored.part.orient = stored.part.orient.then(by);
                for pin in &mut stored.pins {
                    *pin = transform.apply(*pin).expect("validated pin");
                }
                // K15 / INV4: offsets turn with the part; undo restores the stored snapshot.
                stored.designator_offset = old_des.map(|o| by.apply(o));
                stored.value_offset = old_val.map(|o| by.apply(o));
                let area = Doc::part_envelope_raw(
                    stored.part.at,
                    stored.part.orient,
                    stored.local_bounds,
                    &stored.pins,
                )
                .expect("validated transformed part bounds");
                record_turned_label_dirty(acc, stored, old_at, area, old_des, old_val);
                doc.index.insert(item, area).unwrap();
                doc.connectivity.add_part(id, &stored.pins);
                for (pin, &at) in stored.pins.iter().enumerate() {
                    doc.points.insert(at, End::Pin { part: id, pin });
                }
                acc.record_dirty(area);
            }
            ItemId::Wire(id) => {
                let wire = doc.wires.get_mut(id.0).expect("validated wire exists");
                wire.a = transform.apply(wire.a).expect("validated wire.a");
                wire.b = transform.apply(wire.b).expect("validated wire.b");
                let moved = *wire;
                let area = Rect::from_points(moved.a, moved.b).unwrap();
                doc.index.insert(item, area).unwrap();
                doc.connectivity.add_wire(id, moved);
                doc.points.insert(moved.a, End::Wire(id));
                doc.points.insert(moved.b, End::Wire(id));
                acc.record_dirty(area);
            }
            ItemId::Label(id) => {
                let stored = doc.labels.get_mut(id.0).expect("validated label exists");
                stored.label.at = transform
                    .apply(stored.label.at)
                    .expect("validated label.at");
                if let LabelKind::Global { orient, .. } = &mut stored.kind {
                    *orient = orient.then(by);
                }
                let area = Rect {
                    min: stored.label.at,
                    max: stored.label.at,
                };
                doc.index.insert(item, area).unwrap();
                doc.connectivity.add_label(id, &stored.label);
                acc.record_dirty(area);
            }
        }
    }

    // Undo replaces transformed items in place without touching `DocExt`.
    UndoOp::ReplaceTransformed {
        parts: old_parts,
        wires: old_wires,
        labels: old_labels,
    }
}

pub(crate) fn apply_wire_plan(
    doc: &mut Doc,
    plan: crate::route::AddWiresPlan,
    acc: &mut ChangeAcc,
) -> UndoOp {
    if plan.remove.is_empty() && plan.insert.is_empty() {
        return UndoOp::Batch(Vec::new());
    }
    let kept: rustc_hash::FxHashSet<WireId> =
        plan.insert.iter().filter_map(|(keep, _)| *keep).collect();
    let mut removed: Vec<(WireId, Wire)> = Vec::with_capacity(plan.remove.len());
    let mut removed_ext = Vec::new();
    for (id, _) in &plan.remove {
        if !doc.ext.is_empty() && !kept.contains(id) {
            let pruned = doc.ext.take_item(ItemId::Wire(*id));
            if !pruned.is_empty() {
                acc.ext_changed = true;
                removed_ext.push((*id, pruned));
            }
        }
        let (wire, bounds) = doc.remove_wire_raw(*id).expect("planned wire must exist");
        acc.snapshot_wire_before(*id, wire);
        acc.record_dirty(bounds);
        if !kept.contains(id) {
            acc.record_removed(ItemId::Wire(*id));
        }
        acc.nets_changed = true;
        removed.push((*id, wire));
    }
    let mut added: Vec<WireId> = Vec::with_capacity(plan.insert.len());
    for (keep, wire) in plan.insert {
        let (id, bounds) = match keep {
            Some(id) => {
                let bounds = doc
                    .restore_wire_raw(id, wire)
                    .expect("planned restore must target reserved empty slot");
                (id, bounds)
            }
            None => doc
                .insert_wire_raw(wire)
                .expect("pre-validated wire insert must succeed"),
        };
        acc.record_dirty(bounds);
        if keep.is_none() {
            acc.record_added(ItemId::Wire(id));
        }
        acc.nets_changed = true;
        added.push(id);
    }
    UndoOp::ReplaceWires {
        removed,
        added,
        removed_ext,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Connectivity, GRID_NM, SHEET_LIMIT_NM, SymbolId};
    use proptest::prelude::*;
    use std::collections::HashMap;

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::from_points(Pt { x: x0, y: y0 }, Pt { x: x1, y: y1 }).unwrap()
    }

    fn full_sheet() -> Rect {
        rect(
            -SHEET_LIMIT_NM,
            -SHEET_LIMIT_NM,
            SHEET_LIMIT_NM,
            SHEET_LIMIT_NM,
        )
    }

    fn make_part(at: Pt, orient: Orient, designator: &str, value: &str) -> Part {
        Part {
            symbol: SymbolId(0),
            at,
            orient,
            designator: designator.into(),
            value: value.into(),
        }
    }

    fn assert_doc_consistent(doc: &Doc) {
        let oracle = Connectivity::rebuild_with_parts(
            doc.wires().map(|(id, &w)| (id, w)),
            doc.labels(),
            doc.parts().map(|(id, _)| (id, doc.pins(id).unwrap())),
        );
        crate::connectivity::tests::assert_partitions(&doc.connectivity, &oracle);

        let sheet = full_sheet();
        let mut found = Vec::new();
        doc.query(sheet, &mut found);
        let mut expected: Vec<ItemId> = doc
            .parts()
            .filter_map(|(id, _)| {
                let mut b = doc.part_body(id).unwrap();
                for &p in doc.pins(id).unwrap() {
                    b = b.union(Rect { min: p, max: p });
                }
                b.intersects(sheet).then_some(ItemId::Part(id))
            })
            .chain(doc.wires().filter_map(|(id, w)| {
                Rect::from_points(w.a, w.b)
                    .unwrap()
                    .intersects(sheet)
                    .then_some(ItemId::Wire(id))
            }))
            .chain(
                doc.labels()
                    .filter_map(|(id, l)| sheet.contains(l.at).then_some(ItemId::Label(id))),
            )
            .collect();
        found.sort_by_key(|&id| crate::hit::item_key(id));
        expected.sort_by_key(|&id| crate::hit::item_key(id));
        assert_eq!(found, expected);

        let mut counts = HashMap::<Pt, usize>::new();
        for (_, w) in doc.wires() {
            *counts.entry(w.a).or_default() += 1;
            *counts.entry(w.b).or_default() += 1;
        }
        for (id, _) in doc.parts() {
            for &p in doc.pins(id).unwrap() {
                *counts.entry(p).or_default() += 1;
            }
        }
        let mut junctions = Vec::new();
        doc.junctions(sheet, &mut junctions);
        let mut expected_junctions: Vec<Pt> = counts
            .into_iter()
            .filter_map(|(p, n)| (n >= 3).then_some(p))
            .collect();
        junctions.sort_by_key(|p| (p.x, p.y));
        expected_junctions.sort_by_key(|p| (p.x, p.y));
        assert_eq!(junctions, expected_junctions);

        // PINV12 / PD10: every referenced definition passes `validate` and every live part
        // passes `validate_instance` against its referenced definition.
        for (def_id, def) in doc.part_defs() {
            assert!(doc.part_defs.is_referenced(def_id));
            validate(def).expect("referenced definition must pass PD10 validate");
        }
        for (part_id, part) in doc.parts() {
            let def_id = doc.part_def_id(part_id).expect("live part has def_id");
            assert!(doc.part_defs.is_referenced(def_id));
            let def = doc.part_def(def_id).expect("live part def exists");
            let stored = doc.parts.get(part_id.0).unwrap();
            let params = doc.part_params(part_id).expect("live part has params");
            let local_pins: Vec<Pt> = stored
                .pins
                .iter()
                .map(|&p| part.orient.inverse().apply(p - part.at))
                .collect();
            validate_instance(
                def,
                part.symbol,
                &local_pins,
                stored.local_bounds,
                &part.value,
                params,
            )
            .expect("PINV12: every live part must pass validate_instance");
        }

        // RON v3 save/load satisfies `PINV4` for every document (unmodelled or modelled).
        let mut bytes = Vec::new();
        doc.save(&mut bytes).unwrap();
        let loaded = Doc::load(bytes.as_slice()).unwrap();
        assert_eq!(loaded, *doc);
        let mut again = Vec::new();
        loaded.save(&mut again).unwrap();
        assert_eq!(again, bytes);
    }

    // W3.5 fixtures use the pin lattice so the normal-form oracle checks WINV3 too.
    fn del_point(x: i32, y: i32) -> Pt {
        Pt {
            x: x * 1_270_000,
            y: y * 1_270_000,
        }
    }

    fn del_part(doc: &mut Doc, at: Pt) -> ItemId {
        let change = doc
            .apply(Command::PlacePart {
                part: make_part(at, Orient::IDENTITY, "P", ""),
                local_pins: vec![Pt::ZERO],
                local_bounds: rect(0, 0, 0, 0),
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap();
        change.added[0]
    }

    fn del_wire(a: Pt, b: Pt) -> Wire {
        Wire { a, b }
    }

    /// In-memory copy without history (`P2.1`): every slot, the revision and the whole
    /// definition arena, which a v2 save/load round trip cannot carry (`PD8`).
    fn del_snapshot(doc: &Doc) -> Doc {
        doc.fork()
    }

    fn follow_policy(on: bool) -> FollowPolicy {
        FollowPolicy::new(on, 10, false).unwrap()
    }

    fn pin_partition(doc: &Doc) -> Vec<bool> {
        let pins: Vec<_> = doc
            .parts()
            .flat_map(|(id, _)| doc.pins(id).unwrap())
            .collect();
        pins.iter()
            .flat_map(|&&a| {
                pins.iter()
                    .map(move |&&b| doc.net_at(a).is_some() && doc.net_at(a) == doc.net_at(b))
            })
            .collect()
    }

    fn follow_roundtrip(doc: &mut Doc, command: Command) -> Result<Change, CommandError> {
        let before = del_snapshot(doc);
        let state = doc.snapshot();
        let result = doc.apply(command);
        match &result {
            Err(_) => {
                assert_eq!(doc.snapshot(), state); // WINV4 includes revision/reservations.
            }
            Ok(change) if change.dirty.is_some() => {
                assert_eq!(doc.revision(), before.revision() + 1);
                assert_doc_consistent(doc); // INV10 independent rebuild, point map and index.
                let after = del_snapshot(doc);
                doc.undo().unwrap();
                assert!(doc.content_eq(&before)); // INV4: every live id and stored geometry.
                assert_doc_consistent(doc);
                doc.redo().unwrap();
                assert!(doc.content_eq(&after));
            }
            Ok(_) => assert_eq!(doc.snapshot(), state),
        }
        assert_doc_consistent(doc);
        result
    }

    fn wire_covered_by_doc(doc: &Doc, wire: Wire) -> bool {
        let bounds = Rect::from_points(wire.a, wire.b).unwrap();
        let horizontal = wire.a.y == wire.b.y;
        let (target_lo, target_hi) = if horizontal {
            (bounds.min.x, bounds.max.x)
        } else {
            (bounds.min.y, bounds.max.y)
        };
        let mut intervals: Vec<(i32, i32)> = doc
            .wires()
            .filter_map(|(_, &w)| {
                let wb = Rect::from_points(w.a, w.b).unwrap();
                if horizontal && w.a.y == w.b.y && w.a.y == wire.a.y {
                    let lo = wb.min.x.max(target_lo);
                    let hi = wb.max.x.min(target_hi);
                    (lo < hi).then_some((lo, hi))
                } else if !horizontal && w.a.x == w.b.x && w.a.x == wire.a.x {
                    let lo = wb.min.y.max(target_lo);
                    let hi = wb.max.y.min(target_hi);
                    (lo < hi).then_some((lo, hi))
                } else {
                    None
                }
            })
            .collect();
        intervals.sort_unstable();
        let mut reached = target_lo;
        for (lo, hi) in intervals {
            if lo > reached {
                return false;
            }
            reached = reached.max(hi);
        }
        reached >= target_hi
    }

    /// T5.5 Done-when: PR #125 review case — stationary wire (0,0)-(2,0), selected wire
    /// (2,2)-(4,2) dragged down two grid steps and rotated commits and undoes exactly.
    #[test]
    fn t5_5_pr125_review_case_wire_drag_and_rotate_inv4_inv10() {
        let gp = |x: i32, y: i32| Pt {
            x: x * GRID_NM,
            y: y * GRID_NM,
        };
        for follow in [false, true] {
            for (pivot, by, expected_wires) in [
                // Pivot at center (3, 2), rotated 90 deg and shifted down 2 grid steps:
                // lands at (3,-1)-(3,1), disjoint from (0,0)-(2,0) with no intermediate merge.
                (
                    gp(3, 2),
                    Orient::ROT_90,
                    vec![
                        Wire {
                            a: gp(0, 0),
                            b: gp(2, 0),
                        },
                        Wire {
                            a: gp(3, -1),
                            b: gp(3, 1),
                        },
                    ],
                ),
                // Pivot at left end (2, 2), rotated 90 deg and shifted down 2 grid steps:
                // lands at (2,0)-(2,2), forming an L-corner at (2,0) with no collinear merge.
                (
                    gp(2, 2),
                    Orient::ROT_90,
                    vec![
                        Wire {
                            a: gp(0, 0),
                            b: gp(2, 0),
                        },
                        Wire {
                            a: gp(2, 0),
                            b: gp(2, 2),
                        },
                    ],
                ),
                // Pivot at center (3, 2), rotated 180 deg and shifted down 2 grid steps:
                // lands collinearly at (4,0)-(2,0) and merges once with (0,0)-(2,0) into (0,0)-(4,0).
                (
                    gp(3, 2),
                    Orient::ROT_180,
                    vec![Wire {
                        a: gp(0, 0),
                        b: gp(4, 0),
                    }],
                ),
                // Mirror cases around center (3, 2) with shift down 2 grid steps.
                (
                    gp(3, 2),
                    Orient::FLIP_X,
                    vec![Wire {
                        a: gp(0, 0),
                        b: gp(4, 0),
                    }],
                ),
                (
                    gp(3, 2),
                    Orient::FLIP_X_ROT_90,
                    vec![
                        Wire {
                            a: gp(0, 0),
                            b: gp(2, 0),
                        },
                        Wire {
                            a: gp(3, -1),
                            b: gp(3, 1),
                        },
                    ],
                ),
            ] {
                let mut doc = Doc::new();
                doc.apply(Command::AddWires(vec![
                    Wire {
                        a: gp(0, 0),
                        b: gp(2, 0),
                    },
                    Wire {
                        a: gp(2, 2),
                        b: gp(4, 2),
                    },
                ]))
                .unwrap();
                let selected = ItemId::Wire(WireId(1));
                follow_roundtrip(
                    &mut doc,
                    Command::Transform {
                        items: vec![selected],
                        delta: gp(0, -2),
                        pivot,
                        by,
                        follow: follow_policy(follow),
                    },
                )
                .unwrap();
                doc.assert_normal_form();
                let mut got: Vec<Wire> = doc
                    .wires()
                    .map(|(_, &w)| {
                        let b = Rect::from_points(w.a, w.b).unwrap();
                        Wire { a: b.min, b: b.max }
                    })
                    .collect();
                got.sort_by_key(|w| (w.a.x, w.a.y, w.b.x, w.b.y));
                let mut want = expected_wires;
                want.sort_by_key(|w| (w.a.x, w.a.y, w.b.x, w.b.y));
                assert_eq!(got, want, "pivot={pivot:?} by={by:?} follow={follow}");
            }
        }
    }

    /// T5.5: edge cases — out-of-K1 intermediate that lands in K1, identity no-op, validation
    /// refusals (MissingItem, DuplicateItem, OutOfBounds, Capture, OffLattice), and equivalence
    /// with Move / Reorient when one half is identity.
    #[test]
    fn t5_5_transform_intermediate_oob_and_validation_edges() {
        // 1. Intermediate pivot + by(p - pivot) = (1.5e9, 0) is out of K1, final is (9e8, 0) in K1.
        let mut doc = Doc::new();
        let part_id = doc
            .apply(Command::PlacePart {
                part: make_part(
                    Pt {
                        x: 500_000_000,
                        y: 0,
                    },
                    Orient::IDENTITY,
                    "U1",
                    "op",
                ),
                local_pins: vec![Pt::ZERO],
                local_bounds: rect(-1_270_000, -1_270_000, 1_270_000, 1_270_000),
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap()
            .added[0];
        let pivot = Pt {
            x: 1_000_000_000,
            y: 500_000_000,
        };
        let delta = Pt {
            x: -600_000_000,
            y: 0,
        };
        assert!(
            Orient::ROT_90
                .checked_apply_around(
                    Pt {
                        x: 500_000_000,
                        y: 0
                    },
                    pivot
                )
                .is_err()
        );
        let change = follow_roundtrip(
            &mut doc,
            Command::Transform {
                items: vec![part_id],
                delta,
                pivot,
                by: Orient::ROT_90,
                follow: follow_policy(true),
            },
        )
        .unwrap();
        assert!(change.dirty.is_some());
        let ItemId::Part(pid) = part_id else {
            unreachable!()
        };
        assert_eq!(
            doc.part(pid).unwrap().at,
            Pt {
                x: 900_000_000,
                y: 0
            }
        );
        assert_eq!(doc.part(pid).unwrap().orient, Orient::ROT_90);

        // 2. Identity Transform is a validated no-op, but still validates missing/duplicate items.
        let noop = follow_roundtrip(
            &mut doc,
            Command::Transform {
                items: vec![part_id],
                delta: Pt::ZERO,
                pivot: del_point(10, 10),
                by: Orient::IDENTITY,
                follow: follow_policy(true),
            },
        )
        .unwrap();
        assert_eq!(noop.dirty, None);
        assert_eq!(
            follow_roundtrip(
                &mut doc,
                Command::Transform {
                    items: vec![ItemId::Part(PartId(999))],
                    delta: Pt::ZERO,
                    pivot: Pt::ZERO,
                    by: Orient::IDENTITY,
                    follow: follow_policy(true),
                }
            ),
            Err(CommandError::MissingItem(ItemId::Part(PartId(999))))
        );
        assert_eq!(
            follow_roundtrip(
                &mut doc,
                Command::Transform {
                    items: vec![part_id, part_id],
                    delta: Pt::ZERO,
                    pivot: Pt::ZERO,
                    by: Orient::IDENTITY,
                    follow: follow_policy(true),
                }
            ),
            Err(CommandError::DuplicateItem(part_id))
        );
        // 3. Final out-of-bounds is refused without mutating doc.
        assert_eq!(
            follow_roundtrip(
                &mut doc,
                Command::Transform {
                    items: vec![part_id],
                    delta: Pt {
                        x: 200_000_000,
                        y: 0
                    },
                    pivot: Pt {
                        x: 900_000_000,
                        y: 0
                    },
                    by: Orient::ROT_90,
                    follow: follow_policy(true),
                }
            ),
            Err(CommandError::OutOfBounds)
        );

        // 4. Capture and OffLattice refusals on Transform.
        let mut sheet = Doc::new();
        let w = sheet
            .apply(Command::AddWires(vec![del_wire(
                del_point(0, 0),
                del_point(0, 4),
            )]))
            .unwrap()
            .added[0];
        del_part(&mut sheet, del_point(2, 2));
        // Rotate w 90 deg around (0, 2) -> (-2, 2)-(2, 2), then shift by (2, 0) -> (0, 2)-(4, 2),
        // whose interior captures the foreign pin at (2, 2).
        let cap = follow_roundtrip(
            &mut sheet,
            Command::Transform {
                items: vec![w],
                delta: del_point(2, 0),
                pivot: del_point(0, 2),
                by: Orient::ROT_90,
                follow: follow_policy(true),
            },
        );
        assert!(matches!(cap, Err(CommandError::Capture { .. })));
        let off = follow_roundtrip(
            &mut sheet,
            Command::Transform {
                items: vec![w],
                delta: Pt { x: 1, y: 1_270_000 },
                pivot: del_point(0, 2),
                by: Orient::ROT_90,
                follow: follow_policy(true),
            },
        );
        assert!(matches!(off, Err(CommandError::OffLattice(_))));

        // 5. Degenerate Transform matches Move and Reorient exactly.
        let mut a = Doc::new();
        let p_a = del_part(&mut a, del_point(0, 0));
        let f_a = del_part(&mut a, del_point(-4, 0));
        let _ = f_a;
        a.apply(Command::AddWires(vec![del_wire(
            del_point(0, 0),
            del_point(-4, 0),
        )]))
        .unwrap();
        let mut b = del_snapshot(&a);
        let ca = a
            .apply(Command::Move {
                items: vec![p_a],
                delta: del_point(2, 2),
                follow: follow_policy(true),
            })
            .unwrap();
        let cb = b
            .apply(Command::Transform {
                items: vec![p_a],
                delta: del_point(2, 2),
                pivot: del_point(10, -5),
                by: Orient::IDENTITY,
                follow: follow_policy(true),
            })
            .unwrap();
        assert_eq!(cb.lineage, b.lineage());
        assert_eq!(ca.lineage, a.lineage());
        assert_ne!(ca.lineage, cb.lineage);
        assert!(ca.same_effect(&cb));
        assert!(a.content_eq(&b));

        let mut c = del_snapshot(&a);
        let cc = a
            .apply(Command::Reorient {
                items: vec![p_a],
                pivot: del_point(0, 0),
                by: Orient::ROT_90,
                follow: follow_policy(true),
            })
            .unwrap();
        let cd = c
            .apply(Command::Transform {
                items: vec![p_a],
                delta: Pt::ZERO,
                pivot: del_point(0, 0),
                by: Orient::ROT_90,
                follow: follow_policy(true),
            })
            .unwrap();
        assert_eq!(cd.lineage, c.lineage());
        assert_eq!(cc.lineage, a.lineage());
        assert_ne!(cc.lineage, cd.lineage);
        assert!(cc.same_effect(&cd));
        assert!(a.content_eq(&c));
    }

    /// T5.5 review P2: guaranteed-success mixed selection (part + wire + label) with a
    /// one-ended attached run, asserting both follow and detach results explicitly.
    #[test]
    fn t5_5_mixed_selection_follow_and_detach_with_one_ended_run() {
        for follow in [true, false] {
            let mut doc = Doc::new();
            let part_item = del_part(&mut doc, del_point(0, 0));
            let anchor_item = del_part(&mut doc, del_point(-6, -4));
            let run_w0 = doc
                .apply(Command::AddWires(vec![del_wire(
                    del_point(0, 0),
                    del_point(0, -4),
                )]))
                .unwrap()
                .added[0];
            let run_w1 = doc
                .apply(Command::AddWires(vec![del_wire(
                    del_point(0, -4),
                    del_point(-6, -4),
                )]))
                .unwrap()
                .added[0];
            let wire_item = doc
                .apply(Command::AddWires(vec![del_wire(
                    del_point(4, 0),
                    del_point(4, 2),
                )]))
                .unwrap()
                .added[0];
            let label_item = doc
                .apply(Command::AddLabel(Label {
                    at: del_point(4, 0),
                    text: "SIG".into(),
                }))
                .unwrap()
                .added[0];

            let delta = del_point(2, 2);
            let pivot = del_point(0, 0);
            let by = Orient::ROT_90;
            let transform = Isometry::Transform { delta, pivot, by };
            let selection = vec![part_item, wire_item, label_item];
            let change = follow_roundtrip(
                &mut doc,
                Command::Transform {
                    items: selection,
                    delta,
                    pivot,
                    by,
                    follow: follow_policy(follow),
                },
            )
            .expect("unobstructed mixed selection transform must succeed");
            assert!(change.dirty.is_some());
            doc.assert_normal_form();

            let ItemId::Part(pid) = part_item else {
                unreachable!()
            };
            let ItemId::Part(aid) = anchor_item else {
                unreachable!()
            };
            let ItemId::Label(lid) = label_item else {
                unreachable!()
            };
            let new_pin = transform.apply(del_point(0, 0)).unwrap();
            assert_eq!(doc.part(pid).unwrap().at, new_pin);
            assert_eq!(doc.part(pid).unwrap().orient, Orient::ROT_90);
            assert_eq!(doc.pins(pid).unwrap(), &[new_pin]);
            assert_eq!(
                doc.label(lid).unwrap().at,
                transform.apply(del_point(4, 0)).unwrap()
            );
            assert!(wire_covered_by_doc(
                &doc,
                Wire {
                    a: transform.apply(del_point(4, 0)).unwrap(),
                    b: transform.apply(del_point(4, 2)).unwrap(),
                }
            ));

            let anchor_pin = doc.pins(aid).unwrap()[0];
            let (ItemId::Wire(rw0), ItemId::Wire(rw1)) = (run_w0, run_w1) else {
                unreachable!()
            };
            if follow {
                // WINV1: the one-ended run reroutes so the moved part stays connected to anchor.
                assert_eq!(doc.net_at(new_pin), doc.net_at(anchor_pin));
                assert!(doc.wire(rw0).is_none() || doc.wire(rw1).is_none());
            } else {
                // WINV2: detach leaves the original one-ended run untouched and disconnects part.
                assert_ne!(doc.net_at(new_pin), doc.net_at(anchor_pin));
                assert_eq!(
                    doc.wire(rw0),
                    Some(&del_wire(del_point(0, 0), del_point(0, -4)))
                );
                assert_eq!(
                    doc.wire(rw1),
                    Some(&del_wire(del_point(0, -4), del_point(-6, -4)))
                );
            }
        }
    }

    /// T5.5 review P2: non-degenerate Transform `Change` contract (`dirty`, `added`, `removed`,
    /// `nets_changed`) through apply, undo, redo, second undo/redo, and `Command::Batch` rollback.
    #[test]
    fn t5_5_transform_change_contract_and_batch_rollback() {
        // Case A: pinless-part-only non-degenerate Transform preserves empty added/removed and
        // `nets_changed == false` across apply, undo, and redo.
        let mut pinless = Doc::new();
        let pinless_item = pinless
            .apply(Command::PlacePart {
                part: make_part(del_point(0, 0), Orient::IDENTITY, "M1", ""),
                local_pins: Vec::new(),
                local_bounds: rect(-1_270_000, -1_270_000, 1_270_000, 1_270_000),
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap()
            .added[0];
        let old_bounds = pinless.part_body(PartId(0)).unwrap();
        let apply_c = pinless
            .apply(Command::Transform {
                items: vec![pinless_item],
                delta: del_point(2, 2),
                pivot: del_point(0, 0),
                by: Orient::ROT_90,
                follow: follow_policy(true),
            })
            .unwrap();
        let new_bounds = pinless.part_body(PartId(0)).unwrap();
        let expected_dirty = Some(old_bounds.union(new_bounds));
        for change in [
            apply_c,
            pinless.undo().unwrap(),
            pinless.redo().unwrap(),
            pinless.undo().unwrap(),
            pinless.redo().unwrap(),
        ] {
            assert_eq!(change.dirty, expected_dirty);
            assert!(change.added.is_empty());
            assert!(change.removed.is_empty());
            assert!(!change.nets_changed);
            assert_doc_consistent(&pinless);
        }

        // Case B: non-degenerate Transform on mixed selection causing BOTH a collinear wire merge
        // (removing WireId(2)) AND a landed-pin wire split (adding WireId(3)).
        let mut doc = Doc::new();
        let w_merge = doc
            .apply(Command::AddWires(vec![del_wire(
                del_point(0, 0),
                del_point(2, 0),
            )]))
            .unwrap()
            .added[0];
        let w_split = doc
            .apply(Command::AddWires(vec![del_wire(
                del_point(8, -2),
                del_point(8, 6),
            )]))
            .unwrap()
            .added[0];
        let w_sel = doc
            .apply(Command::AddWires(vec![del_wire(
                del_point(2, 2),
                del_point(4, 2),
            )]))
            .unwrap()
            .added[0];
        let p_sel = del_part(&mut doc, del_point(-2, 0));
        let l_sel = doc
            .apply(Command::AddLabel(Label {
                at: del_point(1, 4),
                text: "N1".into(),
            }))
            .unwrap()
            .added[0];
        assert_eq!(w_merge, ItemId::Wire(WireId(0)));
        assert_eq!(w_split, ItemId::Wire(WireId(1)));
        assert_eq!(w_sel, ItemId::Wire(WireId(2)));

        let transform_cmd = Command::Transform {
            items: vec![p_sel, w_sel, l_sel],
            delta: del_point(0, -2),
            pivot: del_point(3, 2),
            by: Orient::ROT_180,
            follow: follow_policy(true),
        };
        let before = del_snapshot(&doc);
        let before_snap = doc.snapshot();

        // Case C: same non-degenerate split+merge Transform inside a failing Batch rolls back
        // completely (WINV4), including arena slot counts, revision, and redo stack.
        let batch_err = doc.apply(Command::Batch(vec![
            transform_cmd.clone(),
            Command::AddWires(vec![Wire {
                a: Pt::ZERO,
                b: Pt::ZERO,
            }]),
        ]));
        assert_eq!(batch_err, Err(CommandError::InvalidWire));
        assert_eq!(doc.snapshot(), before_snap);
        assert!(doc.content_eq(&before));
        assert_doc_consistent(&doc);

        // Now apply the split+merge Transform itself and check Change through apply/undo/redo/undo/redo.
        let split_piece = ItemId::Wire(WireId(3));
        let c_apply = doc.apply(transform_cmd).unwrap();
        let after = del_snapshot(&doc);
        doc.assert_normal_form();
        assert_doc_consistent(&doc);
        let assert_dirty_covers_all = |dirty: Option<Rect>| {
            let dirty = dirty.expect("effective transform has dirty rect");
            for pt in [
                del_point(-2, 0),
                del_point(0, 0),
                del_point(4, 0),
                del_point(2, 2),
                del_point(4, 2),
                del_point(8, -2),
                del_point(8, 6),
                del_point(1, 4),
                del_point(5, -2),
            ] {
                assert!(dirty.contains(pt), "dirty {dirty:?} missing {pt:?}");
            }
        };
        assert_dirty_covers_all(c_apply.dirty);
        assert_eq!(c_apply.added, vec![split_piece]);
        assert_eq!(c_apply.removed, vec![w_sel]);
        assert!(c_apply.nets_changed);

        for _ in 0..2 {
            let c_undo = doc.undo().unwrap();
            assert_dirty_covers_all(c_undo.dirty);
            assert_eq!(c_undo.added, vec![w_sel]);
            assert_eq!(c_undo.removed, vec![split_piece]);
            assert!(c_undo.nets_changed);
            assert!(doc.content_eq(&before));
            assert_doc_consistent(&doc);

            let c_redo = doc.redo().unwrap();
            assert_dirty_covers_all(c_redo.dirty);
            assert_eq!(c_redo.added, vec![split_piece]);
            assert_eq!(c_redo.removed, vec![w_sel]);
            assert!(c_redo.nets_changed);
            assert!(doc.content_eq(&after));
            assert_doc_consistent(&doc);
        }
    }

    proptest! {
            #![proptest_config(crate::proptest_config(96))]
            /// T5.5 Done-when: combined Transform matches expected final geometry, keeps normal form
            /// (WINV3), round-trips under undo/redo with exact ids (INV4) and keeps connectivity
            /// consistent (INV10, WINV1/WINV2/WINV4).
            #[test]
            fn t5_5_transform_geometry_follow_inv4_inv10(
                counts in prop::collection::vec(1usize..5, 1..4),
                init_orients in prop::collection::vec(0usize..8, 1..4),
                extra_wires in prop::collection::vec((-8i32..9, -4i32..14, 1i32..5, any::<bool>()), 0..4),
                extra_labels in prop::collection::vec((-8i32..9, -4i32..14), 0..3),
                obstacles in prop::collection::vec((0u8..3, -14i32..8, -3i32..18), 0..6),
                pick_mask in prop::collection::vec(any::<usize>(), 1..4),
                dx in -4i32..5,
                dy in -4i32..5,
                px in -6i32..7,
                py in -6i32..7,
                orientation in 0usize..8,
            ) {
                let mut base = Doc::new();
                let mut candidates = Vec::new();
                for (i, &count) in counts.iter().enumerate() {
                    let x = i as i32 * 40;
                    let init_orient = Orient::ALL[init_orients[i % init_orients.len()]];
                    let change = base.apply(Command::PlacePart {
                        part: make_part(del_point(x, 0), init_orient, "P", "1k"),
                        local_pins: (0..count).map(|j| del_point(0, j as i32 * 4)).collect(),
                        local_bounds: rect(-1_270_000, -1_270_000, 1_270_000, 1_270_000),
                        def: PlaceDef::Unmodelled,
                        params: Params::new(),
                    }).unwrap();
                    let pid = change.added[0];
                    candidates.push(pid);
                    let ItemId::Part(part_id) = pid else { unreachable!() };
                    let world_pins: Vec<Pt> = base.pins(part_id).unwrap().to_vec();
                    for (j, pin) in world_pins.into_iter().enumerate() {
                        let far = Pt { x: pin.x - 12 * 1_270_000, y: pin.y };
                        let mut hits = Vec::new();
                        base.query(Rect { min: far, max: far }, &mut hits);
                        if !hits.is_empty() {
                            continue;
                        }
                        del_part(&mut base, far);
                        let mid_x = pin.x - 6 * 1_270_000;
                        let jog_y = pin.y + if j % 2 == 0 { 2 * 1_270_000 } else { -2 * 1_270_000 };
                        let _ = base.apply(Command::AddWires(vec![
                            del_wire(pin, Pt { x: mid_x, y: pin.y }),
                            del_wire(Pt { x: mid_x, y: pin.y }, Pt { x: mid_x, y: jog_y }),
                            del_wire(Pt { x: mid_x, y: jog_y }, Pt { x: far.x, y: jog_y }),
                            del_wire(Pt { x: far.x, y: jog_y }, far),
                        ]));
                    }
                }
                for (wx, wy, len, horiz) in extra_wires {
                    let a = del_point(wx, wy);
                    let b = if horiz { del_point(wx + len, wy) } else { del_point(wx, wy + len) };
                    if let Ok(c) = base.apply(Command::AddWires(vec![del_wire(a, b)])) {
                        candidates.extend(c.added);
                    }
                }
                for (lx, ly) in extra_labels {
                    let at = del_point(lx, ly);
                    let mut hits = Vec::new();
                    base.query(Rect { min: at, max: at }, &mut hits);
                    if hits.is_empty() {
                        let c = base.apply(Command::AddLabel(Label { at, text: "N".into() })).unwrap();
                        candidates.extend(c.added);
                    }
                }
                let mut hits = Vec::new();
                for &(kind, x, y) in &obstacles {
                    let at = del_point(x, y);
                    base.query(Rect { min: at, max: at }, &mut hits);
                    if kind == 0 && !hits.is_empty() {
                        continue;
                    }
                    let _ = match kind {
                        0 => base.apply(Command::PlacePart {
                            part: make_part(at, Orient::IDENTITY, "Q", ""),
                            local_pins: vec![Pt::ZERO],
                            local_bounds: rect(0, 0, 0, 0),
        def: PlaceDef::Unmodelled,
        params: Params::new(),
    }),
                        1 => base.apply(Command::AddWires(vec![del_wire(at, del_point(x + 2, y))])),
                        _ => base.apply(Command::AddWires(vec![del_wire(at, del_point(x, y + 2))])),
                    };
                }
                // Keep only still-live candidates and build a unique selection.
                let live_candidates: Vec<ItemId> = candidates
                    .into_iter()
                    .filter(|&item| match item {
                        ItemId::Part(id) => base.part(id).is_some(),
                        ItemId::Wire(id) => base.wire(id).is_some(),
                        ItemId::Label(id) => base.label(id).is_some(),
                    })
                    .collect();
                let mut selection = Vec::new();
                for pick in pick_mask {
                    let item = live_candidates[pick % live_candidates.len()];
                    if !selection.contains(&item) {
                        selection.push(item);
                    }
                }
                base.assert_normal_form();
                let delta = del_point(dx, dy);
                let pivot = del_point(px, py);
                let by = Orient::ALL[orientation];
                let transform = Isometry::Transform { delta, pivot, by };
                let parts_only = selection.iter().all(|item| matches!(item, ItemId::Part(_)));
                let all_pins: Vec<_> = base
                    .parts()
                    .flat_map(|(id, _)| {
                        base.pins(id)
                            .unwrap()
                            .iter()
                            .map(move |&p| (ItemId::Part(id), p))
                    })
                    .collect();
                let left_behind: Vec<bool> = all_pins
                    .iter()
                    .map(|&(a, p)| {
                        !selection.contains(&a)
                            && all_pins
                                .iter()
                                .any(|&(b, q)| selection.contains(&b) && q == p)
                    })
                    .collect();
                let before_partition = pin_partition(&base);

                for follow in [false, true] {
                    let mut doc = del_snapshot(&base);
                    let mut preview = FollowPlan::default();
                    let plan_ok = crate::plan_follow(
                        &base,
                        &selection,
                        transform,
                        follow_policy(follow),
                        &mut preview,
                    )
                    .is_ok();
                    let result = follow_roundtrip(
                        &mut doc,
                        Command::Transform {
                            items: selection.clone(),
                            delta,
                            pivot,
                            by,
                            follow: follow_policy(follow),
                        },
                    );
                    if transform.is_identity() {
                        prop_assert!(result.is_ok() && doc.content_eq(&base));
                        continue;
                    }
                    if parts_only {
                        prop_assert_eq!(result.is_ok(), plan_ok, "{:?}", result);
                    }
                    if result.is_ok() {
                        doc.assert_normal_form();
                        // Verify expected final geometry for every selected item.
                        for &item in &selection {
                            match item {
                                ItemId::Part(id) => {
                                    let old = base.part(id).unwrap();
                                    let new = doc.part(id).unwrap();
                                    prop_assert_eq!(new.at, transform.apply(old.at).unwrap());
                                    prop_assert_eq!(new.orient, old.orient.then(by));
                                    let expected_pins: Vec<Pt> = base
                                        .pins(id)
                                        .unwrap()
                                        .iter()
                                        .map(|&p| transform.apply(p).unwrap())
                                        .collect();
                                    prop_assert_eq!(doc.pins(id).unwrap(), expected_pins.as_slice());
                                }
                                ItemId::Label(id) => {
                                    let old = base.label(id).unwrap();
                                    let new = doc.label(id).unwrap();
                                    prop_assert_eq!(new.at, transform.apply(old.at).unwrap());
                                }
                                ItemId::Wire(id) => {
                                    let old = *base.wire(id).unwrap();
                                    let expected = Wire {
                                        a: transform.apply(old.a).unwrap(),
                                        b: transform.apply(old.b).unwrap(),
                                    };
                                    prop_assert!(
                                        wire_covered_by_doc(&doc, expected),
                                        "transformed wire {:?} not covered in final doc",
                                        expected
                                    );
                                }
                            }
                        }
                        // Unselected parts stay in place.
                        for (id, old) in base.parts() {
                            if !selection.contains(&ItemId::Part(id)) {
                                prop_assert_eq!(doc.part(id), Some(old));
                                prop_assert_eq!(doc.pins(id), base.pins(id));
                            }
                        }
                        if parts_only && follow {
                            let after = pin_partition(&doc);
                            let expected_part =
                                expected_follow_partition(&base, &selection, transform, true);
                            let n = all_pins.len();
                            let exempt = |k: usize| left_behind[k / n] || left_behind[k % n];
                            for k in 0..after.len() {
                                if !exempt(k) {
                                    prop_assert_eq!(after[k], expected_part[k], "pin pair {}", k);
                                    if before_partition[k] {
                                        prop_assert!(after[k], "WINV1: pin pair {} lost connection", k);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

    #[test]
    fn tc_move_14_landed_pin_and_wire_end_split_body_inv4_inv10() {
        for wire_end in [false, true] {
            let mut doc = Doc::new();
            let selected = if wire_end {
                doc.apply(Command::AddWires(vec![del_wire(
                    del_point(-2, 0),
                    del_point(0, 0),
                )]))
                .unwrap()
                .added[0]
            } else {
                del_part(&mut doc, del_point(0, 0))
            };
            let target = doc
                .apply(Command::AddWires(vec![del_wire(
                    del_point(2, -2),
                    del_point(2, 4),
                )]))
                .unwrap()
                .added[0];
            follow_roundtrip(
                &mut doc,
                Command::Move {
                    items: vec![selected],
                    delta: del_point(2, 0),
                    follow: follow_policy(true),
                },
            )
            .unwrap();
            doc.assert_normal_form();
            assert_eq!(doc.net_at(del_point(2, 0)), doc.net_at(del_point(2, -2)));
            if let ItemId::Wire(id) = target {
                assert!(doc.wire(id).is_some()); // D2 first piece retains the existing id.
            }
        }
    }

    #[test]
    fn w22_selected_wire_interior_contacts_refused_crossings_allowed() {
        // The capture rule is geometric and holds under follow and detach alike.
        for rotate in [false, true] {
            // 0 foreign pin, 1 foreign end, 2 foreign ends plus shared stretch
            // (the end rule ranks first), 3 shared stretch only, 4 crossing.
            for (kind, on) in (0..5).flat_map(|k| [(k, false), (k, true)]) {
                let mut doc = Doc::new();
                // Both reach (-2, 2)-(2, 2). The quarter turn's original touches
                // x = 2, so the overlap-only case uses a half turn to stay apart.
                let half = rotate && kind == 3;
                let original = if rotate && !half {
                    del_wire(del_point(2, 2), del_point(2, -2))
                } else {
                    del_wire(del_point(-2, -2), del_point(2, -2))
                };
                let selected = doc.apply(Command::AddWires(vec![original])).unwrap().added[0];
                let ItemId::Wire(wire_id) = selected else {
                    unreachable!()
                };
                let foreign = match kind {
                    0 => {
                        del_part(&mut doc, del_point(0, 2));
                        None
                    }
                    1 => Some(del_wire(del_point(0, 2), del_point(0, 3))),
                    2 => Some(del_wire(del_point(-1, 2), del_point(1, 2))),
                    3 => Some(del_wire(del_point(-3, 2), del_point(3, 2))),
                    _ => Some(del_wire(del_point(0, 1), del_point(0, 3))),
                };
                if let Some(wire) = foreign {
                    doc.apply(Command::AddWires(vec![wire])).unwrap();
                }
                let command = if rotate {
                    Command::Reorient {
                        items: vec![selected],
                        pivot: Pt::ZERO,
                        by: if half {
                            Orient::ROT_180
                        } else {
                            Orient::ROT_90
                        },
                        follow: follow_policy(on),
                    }
                } else {
                    Command::Move {
                        items: vec![selected],
                        delta: del_point(0, 4),
                        follow: follow_policy(on),
                    }
                };
                let result = follow_roundtrip(&mut doc, command);
                let blocker = match result {
                    Err(CommandError::Capture { wire, blocker }) => {
                        assert_eq!(wire, wire_id);
                        Some(blocker)
                    }
                    Err(other) => panic!("kind {kind} follow {on}: {other:?}"),
                    Ok(_) => None,
                };
                match kind {
                    0 => assert!(matches!(blocker, Some(Blocker::Pin { .. }))),
                    1 | 2 => assert!(matches!(blocker, Some(Blocker::WireEnd(_)))),
                    3 => assert!(matches!(blocker, Some(Blocker::Overlap(_)))),
                    _ => {
                        assert_eq!(blocker, None);
                        doc.assert_normal_form();
                        assert_eq!(doc.wires().count(), 2);
                    }
                }
            }
        }
    }

    #[test]
    fn w22_detach_merges_collinear_wires_at_vacated_pin_winv3() {
        // Owner decision 2026-11-17: normal form wins over WINV2 at points the
        // moved part leaves. Follow re-routes both runs instead.
        for on in [false, true] {
            let mut doc = Doc::new();
            let part = del_part(&mut doc, del_point(0, 0));
            let added = doc
                .apply(Command::AddWires(vec![
                    del_wire(del_point(-2, 0), del_point(0, 0)),
                    del_wire(del_point(0, 0), del_point(2, 0)),
                ]))
                .unwrap()
                .added;
            assert_eq!(added.len(), 2);
            follow_roundtrip(
                &mut doc,
                Command::Move {
                    items: vec![part],
                    delta: del_point(0, 2),
                    follow: follow_policy(on),
                },
            )
            .unwrap();
            doc.assert_normal_form();
            if !on {
                let wires: Vec<_> = doc.wires().map(|(_, &w)| w).collect();
                assert_eq!(wires.len(), 1);
                assert_eq!(
                    Rect::from_points(wires[0].a, wires[0].b).unwrap(),
                    Rect::from_points(del_point(-2, 0), del_point(2, 0)).unwrap()
                );
            }
        }
    }

    #[test]
    fn w22_moved_label_landing_on_wire_body_splits_it_wd9() {
        for on in [false, true] {
            let mut doc = Doc::new();
            doc.apply(Command::AddWires(vec![del_wire(
                del_point(0, 0),
                del_point(4, 0),
            )]))
            .unwrap();
            let label = doc
                .apply(Command::AddLabel(Label {
                    at: del_point(2, 3),
                    text: "N".into(),
                }))
                .unwrap()
                .added[0];
            follow_roundtrip(
                &mut doc,
                Command::Move {
                    items: vec![label],
                    delta: del_point(0, -3),
                    follow: follow_policy(on),
                },
            )
            .unwrap();
            doc.assert_normal_form();
            assert_eq!(doc.wires().count(), 2, "WD9: the labelled point splits");
            let (wire, _) = doc.wires().next().unwrap();
            assert_eq!(doc.net_at(del_point(2, 0)), doc.net_of(wire));
        }
    }

    #[test]
    fn w22_off_lattice_moves_refused_wk1_winv3() {
        let mut doc = Doc::new();
        let wire = doc
            .apply(Command::AddWires(vec![del_wire(
                del_point(0, 0),
                del_point(4, 0),
            )]))
            .unwrap()
            .added[0];
        let part = del_part(&mut doc, del_point(2, 3));
        let nudge = Pt { x: 1, y: 0 };
        for on in [false, true] {
            // An isolated wire may not leave the lattice.
            assert_eq!(
                follow_roundtrip(
                    &mut doc,
                    Command::Move {
                        items: vec![wire],
                        delta: nudge,
                        follow: follow_policy(on),
                    },
                ),
                Err(CommandError::OffLattice(Pt { x: 1, y: 0 }))
            );
            // An off-lattice pin may not land on a wire body (it would split there).
            let landing = Pt {
                x: del_point(2, 0).x + 1,
                y: 0,
            };
            assert_eq!(
                follow_roundtrip(
                    &mut doc,
                    Command::Move {
                        items: vec![part],
                        delta: Pt {
                            x: 1,
                            y: del_point(0, -3).y,
                        },
                        follow: follow_policy(on),
                    },
                ),
                Err(CommandError::OffLattice(landing))
            );
        }
        // An unconnected part may sit off the lattice where it touches nothing.
        follow_roundtrip(
            &mut doc,
            Command::Move {
                items: vec![part],
                delta: nudge,
                follow: follow_policy(true),
            },
        )
        .unwrap();
        doc.assert_normal_form();

        // The reported point is the lowest one, whatever the stored end order.
        for reversed in [false, true] {
            let mut doc = Doc::new();
            let (a, b) = (del_point(0, 0), del_point(4, 0));
            let wire = doc
                .apply(Command::AddWires(vec![if reversed {
                    del_wire(b, a)
                } else {
                    del_wire(a, b)
                }]))
                .unwrap()
                .added[0];
            assert_eq!(
                follow_roundtrip(
                    &mut doc,
                    Command::Move {
                        items: vec![wire],
                        delta: nudge,
                        follow: follow_policy(false),
                    },
                ),
                Err(CommandError::OffLattice(nudge))
            );
        }

        // A legacy off-lattice end may not split a lattice wire.
        let mut doc = Doc::new();
        doc.apply(Command::AddWires(vec![del_wire(
            del_point(0, 0),
            del_point(4, 0),
        )]))
        .unwrap();
        let legacy = doc
            .apply(Command::AddWires(vec![del_wire(
                Pt {
                    x: 1,
                    y: del_point(0, 2).y,
                },
                Pt {
                    x: 1,
                    y: del_point(0, 3).y,
                },
            )]))
            .unwrap()
            .added[0];
        assert_eq!(
            follow_roundtrip(
                &mut doc,
                Command::Move {
                    items: vec![legacy],
                    delta: del_point(0, -2),
                    follow: follow_policy(false),
                },
            ),
            Err(CommandError::OffLattice(Pt { x: 1, y: 0 }))
        );

        // A lattice wire may not come to cover a stationary off-lattice label:
        // normalisation would split it there (WD9).
        let mut doc = Doc::new();
        let wire = doc
            .apply(Command::AddWires(vec![del_wire(
                del_point(0, 0),
                del_point(4, 0),
            )]))
            .unwrap()
            .added[0];
        let label_at = Pt {
            x: del_point(2, 0).x + 1,
            y: del_point(0, 3).y,
        };
        doc.apply(Command::AddLabel(Label {
            at: label_at,
            text: "N".into(),
        }))
        .unwrap();
        assert_eq!(
            follow_roundtrip(
                &mut doc,
                Command::Move {
                    items: vec![wire],
                    delta: del_point(0, 3),
                    follow: follow_policy(false),
                },
            ),
            Err(CommandError::OffLattice(label_at))
        );
    }

    #[test]
    fn w22_capture_blocker_ignores_stored_end_order() {
        // Determinism: the reported blocker depends on geometry, not on a/b order.
        let errors: Vec<_> = [false, true]
            .into_iter()
            .map(|reversed| {
                let mut doc = Doc::new();
                del_part(&mut doc, del_point(1, 5));
                del_part(&mut doc, del_point(3, 5));
                let (a, b) = (del_point(0, 0), del_point(4, 0));
                let wire = doc
                    .apply(Command::AddWires(vec![if reversed {
                        del_wire(b, a)
                    } else {
                        del_wire(a, b)
                    }]))
                    .unwrap()
                    .added[0];
                follow_roundtrip(
                    &mut doc,
                    Command::Move {
                        items: vec![wire],
                        delta: del_point(0, 5),
                        follow: follow_policy(false),
                    },
                )
                .unwrap_err()
            })
            .collect();
        assert_eq!(errors[0], errors[1]);
        assert!(matches!(
            errors[0],
            CommandError::Capture {
                blocker: Blocker::Pin {
                    part: PartId(0),
                    pin: 0
                },
                ..
            }
        ));
    }

    #[test]
    fn w22_selected_wire_merge_and_mixed_rigid_label_restore_exact_ids() {
        let mut doc = Doc::new();
        // Insert the fixed wire first: merging consumes the selected wire's id.
        doc.apply(Command::AddWires(vec![del_wire(
            del_point(0, 0),
            del_point(2, 0),
        )]))
        .unwrap();
        let selected = doc
            .apply(Command::AddWires(vec![del_wire(
                del_point(-2, -2),
                del_point(0, -2),
            )]))
            .unwrap()
            .added[0];
        follow_roundtrip(
            &mut doc,
            Command::Move {
                items: vec![selected],
                delta: del_point(0, 2),
                follow: follow_policy(true),
            },
        )
        .unwrap();
        let ItemId::Wire(id) = selected else {
            unreachable!()
        };
        assert!(doc.wire(id).is_none());
        assert_eq!(doc.wires().count(), 1);
        doc.assert_normal_form();

        let mut doc = Doc::new();
        let a = del_part(&mut doc, del_point(0, 0));
        let b = del_part(&mut doc, del_point(4, 0));
        let wire = doc
            .apply(Command::AddWires(vec![del_wire(
                del_point(0, 0),
                del_point(4, 0),
            )]))
            .unwrap()
            .added[0];
        let label = doc
            .apply(Command::AddLabel(Label {
                at: del_point(0, 0),
                text: "selected".into(),
            }))
            .unwrap()
            .added[0];
        follow_roundtrip(
            &mut doc,
            Command::Reorient {
                items: vec![label, b, wire, a],
                pivot: Pt::ZERO,
                by: Orient::ROT_90,
                follow: follow_policy(true),
            },
        )
        .unwrap();
        assert_eq!(doc.labels().next().unwrap().1.at, Pt::ZERO);
        doc.assert_normal_form();
    }

    #[test]
    fn w22_selected_wire_cannot_capture_replaced_runs_fixed_far_end() {
        let mut doc = Doc::new();
        let selected = doc
            .apply(Command::AddWires(vec![del_wire(
                del_point(0, 0),
                del_point(4, 0),
            )]))
            .unwrap()
            .added[0];
        let part = del_part(&mut doc, del_point(2, 6));
        doc.apply(Command::AddWires(vec![del_wire(
            del_point(2, 2),
            del_point(2, 6),
        )]))
        .unwrap();
        let error = follow_roundtrip(
            &mut doc,
            Command::Move {
                items: vec![selected, part],
                delta: del_point(0, 2),
                follow: follow_policy(true),
            },
        )
        .unwrap_err();
        assert!(matches!(
            error,
            CommandError::Capture {
                blocker: Blocker::WireEnd(_),
                ..
            }
        ));
    }

    #[test]
    fn tc_move_13_follow_refusal_preserves_redo_and_batch_allocations() {
        let mut doc = Doc::new();
        let moved = del_part(&mut doc, del_point(0, 0));
        del_part(&mut doc, del_point(-6, 0));
        doc.apply(Command::AddWires(vec![del_wire(
            del_point(0, 0),
            del_point(-6, 0),
        )]))
        .unwrap();
        // No valid first leg from the final point (WD4).
        for at in [
            del_point(2, 0),
            del_point(0, 0),
            del_point(1, 1),
            del_point(1, -1),
        ] {
            del_part(&mut doc, at);
        }
        doc.apply(Command::AddLabel(Label {
            at: del_point(20, 20),
            text: "redo".into(),
        }))
        .unwrap();
        doc.undo().unwrap();
        let command = Command::Move {
            items: vec![moved],
            delta: del_point(1, 0),
            follow: follow_policy(true),
        };
        assert!(matches!(
            follow_roundtrip(&mut doc, command.clone()),
            Err(CommandError::Follow(_))
        ));
        let batch = Command::Batch(vec![
            Command::AddWires(vec![del_wire(del_point(20, 0), del_point(21, 0))]),
            command,
        ]);
        assert!(matches!(
            follow_roundtrip(&mut doc, batch),
            Err(CommandError::Follow(_))
        ));
        doc.redo().unwrap();
        assert_eq!(doc.labels().next().unwrap().1.text.as_ref(), "redo");
    }

    #[test]
    fn tc_move_06_07_rigid_labels_once_and_16_direct_pin_contact() {
        for invert in [false, true] {
            let mut doc = Doc::new();
            let a = del_part(&mut doc, del_point(0, 0));
            let b = del_part(&mut doc, del_point(4, 0));
            doc.apply(Command::AddWires(vec![
                del_wire(del_point(0, 0), del_point(0, 2)),
                del_wire(del_point(0, 2), del_point(4, 2)),
                del_wire(del_point(4, 2), del_point(4, 0)),
            ]))
            .unwrap();
            doc.apply(Command::AddLabel(Label {
                at: del_point(0, 2),
                text: "rigid".into(),
            }))
            .unwrap();
            follow_roundtrip(
                &mut doc,
                Command::Move {
                    items: vec![b, a],
                    delta: del_point(1, 0),
                    follow: FollowPolicy::new(true, 10, invert).unwrap(),
                },
            )
            .unwrap();
            assert_eq!(doc.labels().next().unwrap().1.at, del_point(1, 2));
            assert_eq!(doc.wires().count(), 3);
            doc.assert_normal_form();
        }
        let mut doc = Doc::new();
        let a = del_part(&mut doc, Pt::ZERO);
        del_part(&mut doc, Pt::ZERO);
        follow_roundtrip(
            &mut doc,
            Command::Move {
                items: vec![a],
                delta: del_point(1, 0),
                follow: follow_policy(true),
            },
        )
        .unwrap();
        assert_eq!(doc.wires().count(), 0);
    }

    proptest! {
            #![proptest_config(crate::proptest_config(128))]
            #[test]
            fn w22_winv1_winv2_winv4_inv10_random_sheets_moves_and_reorientations(
                counts in prop::collection::vec(1usize..6, 1..6),
                pick in any::<usize>(), dx in -2i32..3, dy in -2i32..3,
                orientation in 0usize..8, rotate in any::<bool>(),
                obstacles in prop::collection::vec((0u8..4, -14i32..5, -3i32..22), 0..8),
                second in any::<Option<usize>>(),
            ) {
                let mut base = Doc::new();
                let mut movable = Vec::new();
                for (i, &count) in counts.iter().enumerate() {
                    let x = i as i32 * 40;
                    let change = base.apply(Command::PlacePart {
                        part: make_part(del_point(x, 0), Orient::IDENTITY, "P", ""),
                        local_pins: (0..count).map(|j| del_point(0, j as i32 * 4)).collect(),
                        local_bounds: rect(0, 0, 0, 0),
                        def: PlaceDef::Unmodelled,
                        params: Params::new(),
                    }).unwrap();
                    movable.push(change.added[0]);
                    for j in 0..count {
                        let y = j as i32 * 4;
                        del_part(&mut base, del_point(x - 12, y));
                        base.apply(Command::AddWires(vec![
                            del_wire(del_point(x, y), del_point(x - 6, y)),
                            del_wire(del_point(x - 6, y), del_point(x - 6, y + 2)),
                            del_wire(del_point(x - 6, y + 2), del_point(x - 12, y + 2)),
                            del_wire(del_point(x - 12, y + 2), del_point(x - 12, y)),
                        ])).unwrap();
                    }
                }
                let index = pick % movable.len();
                // Foreign pins and short wires around the selected part, so moved pins
                // land on, route around and get blocked by unrelated geometry.
                let ox = index as i32 * 40;
                let mut hits = Vec::new();
                for &(kind, x, y) in &obstacles {
                    let at = del_point(ox + x, y);
                    // PlacePart does not split wires: keep the base sheet in normal
                    // form by placing foreign pins only on empty points.
                    base.query(Rect { min: at, max: at }, &mut hits);
                    if kind == 0 && !hits.is_empty() {
                        continue;
                    }
                    // Kind 3: a foreign pin directly on one of the selected part's pins (WQ6).
                    let at = if kind == 3 { del_point(ox, y.rem_euclid(counts[index] as i32) * 4) } else { at };
                    let _ = match kind {
                        0 | 3 => base.apply(Command::PlacePart {
                            part: make_part(at, Orient::IDENTITY, "Q", ""),
                            local_pins: vec![Pt::ZERO],
                            local_bounds: rect(0, 0, 0, 0),
        def: PlaceDef::Unmodelled,
        params: Params::new(),
    }),
                        1 => base.apply(Command::AddWires(vec![del_wire(at, del_point(ox + x + 1, y))])),
                        _ => base.apply(Command::AddWires(vec![del_wire(at, del_point(ox + x, y + 1))])),
                    };
                }
                // Selections of one or two parts; both keep their relative geometry.
                let mut selection = vec![movable[index]];
                if let Some(other) = second.map(|s| s % movable.len()).filter(|&s| s != index) {
                    selection.push(movable[other]);
                }
                // A selected pin on an unselected pin connects directly; WQ6 lets that
                // contact separate. Which side keeps a wire at such a junction is open
                // (logged for the owner, 2026-11-17), so under follow only pairs that
                // include such a left-behind foreign pin are exempt.
                let all_pins: Vec<_> = base.parts().flat_map(|(id, _)| base.pins(id).unwrap().iter().map(move |&p| (ItemId::Part(id), p))).collect();
                let left_behind: Vec<bool> = all_pins.iter()
                    .map(|&(a, p)| !selection.contains(&a) && all_pins.iter().any(|&(b, q)| selection.contains(&b) && q == p))
                    .collect();
                base.assert_normal_form();
                let before = pin_partition(&base);
                for follow in [false, true] {
                    let mut doc = del_snapshot(&base);
                    let command = if rotate {
                        Command::Reorient { items: selection.clone(), pivot: del_point(index as i32 * 40, 0), by: Orient::ALL[orientation], follow: follow_policy(follow) }
                    } else {
                        Command::Move { items: selection.clone(), delta: del_point(dx, dy), follow: follow_policy(follow) }
                    };
                    let transform = if rotate {
                        Isometry::Reorient { pivot: del_point(index as i32 * 40, 0), by: Orient::ALL[orientation] }
                    } else { Isometry::Translate(del_point(dx, dy)) };
                    let mut preview = FollowPlan::default();
                    let expected = crate::plan_follow(&base, &selection, transform, follow_policy(follow), &mut preview)
                        .ok().map(|()| expected_follow_partition(&base, &selection, transform, follow));
                    let result = follow_roundtrip(&mut doc, command);
                    // An identity transform is an inert command (T5.1) even where the
                    // planner, asked to re-route in place, would refuse; logged for W2.1.
                    let identity = transform == Isometry::Translate(Pt::ZERO)
                        || matches!(transform, Isometry::Reorient { by: Orient::IDENTITY, .. });
                    if identity {
                        prop_assert!(result.is_ok() && doc.content_eq(&base));
                        continue;
                    }
                    // Only parts move here, so the command refuses exactly when planning does.
                    prop_assert_eq!(result.is_ok(), expected.is_some(), "{:?}", result);
                    if result.is_ok() {
                        let after = pin_partition(&doc);
                        let n = all_pins.len();
                        let exempt = |k: usize| follow && (left_behind[k / n] || left_behind[k % n]);
                        let expected = expected.as_ref().unwrap();
                        for k in 0..after.len() {
                            if !exempt(k) {
                                prop_assert_eq!(after[k], expected[k], "pin pair {}", k);
                            } else {
                                // A left-behind pin may lose connections, never gain one.
                                prop_assert!(!after[k] || expected[k], "pin pair {} gained a connection", k);
                            }
                        }
                        if follow {
                            for (k, &connected) in before.iter().enumerate() {
                                if connected && !exempt(k) {
                                    prop_assert!(after[k], "WINV1: pin pair {} lost its connection", k);
                                }
                            }
                            doc.assert_normal_form();
                        } else {
                            // WINV3 holds in detach mode too (owner decision 2026-11-17).
                            doc.assert_normal_form();
                            let parts: Vec<_> = selection.iter().map(|&item| match item {
                                ItemId::Part(part) => part,
                                _ => unreachable!(),
                            }).collect();
                            let old_pins: Vec<Pt> = parts.iter().flat_map(|&p| base.pins(p).unwrap().iter().copied()).collect();
                            let new_pins: Vec<Pt> = parts.iter().flat_map(|&p| doc.pins(p).unwrap().iter().copied()).collect();
                            for (id, &wire) in base.wires() {
                                let landed = new_pins.iter().any(|&at| contains(wire, at));
                                let vacated = old_pins.contains(&wire.a) || old_pins.contains(&wire.b);
                                if !landed && !vacated {
                                    // WINV2 outside TC-move-14 splits and vacated-point merges.
                                    prop_assert_eq!(doc.wire(id), Some(&wire));
                                }
                            }
                            // The only moving pins belong to the selected boundary parts.
                            for (id, _) in base.parts() {
                                if !selection.contains(&ItemId::Part(id)) {
                                    prop_assert_eq!(doc.pins(id), base.pins(id));
                                }
                            }
                        }
                    }
                }
            }
        }

    fn contains(wire: Wire, at: Pt) -> bool {
        Rect::from_points(wire.a, wire.b).unwrap().contains(at)
    }

    // WINV1/WINV2: original nets plus the explicitly permitted WD3 landing contacts.
    // Which wires are replaced comes from the planner's `remove` list: the oracle
    // checks how the command applies a plan, not which runs the planner chose.
    fn expected_follow_partition(
        base: &Doc,
        selected: &[ItemId],
        t: Isometry,
        follow: bool,
    ) -> Vec<bool> {
        let pins: Vec<_> = base
            .parts()
            .flat_map(|(id, _)| {
                base.pins(id)
                    .unwrap()
                    .iter()
                    .map(move |&p| (ItemId::Part(id), p))
            })
            .collect();
        let mut plan = FollowPlan::default();
        crate::plan_follow(base, selected, t, follow_policy(follow), &mut plan).unwrap();
        let n = pins.len();
        let mut expected = pin_partition(base);
        if !follow {
            for i in 0..n {
                for j in 0..n {
                    if i != j && (selected.contains(&pins[i].0) || selected.contains(&pins[j].0)) {
                        expected[i * n + j] = false;
                    }
                }
            }
        }
        let kept_label_net = |pt: Pt| -> Option<crate::NetId> {
            base.connectivity
                .labels_at(pt)
                .iter()
                .any(|lid| {
                    !selected.contains(&ItemId::Label(*lid))
                        && !plan.labels.iter().any(|(pl, _)| pl == lid)
                })
                .then(|| base.net_at(pt))
                .flatten()
        };
        for (i, &(part, old)) in pins.iter().enumerate() {
            if !selected.contains(&part) {
                continue;
            }
            let at = t.apply(old).unwrap();
            let landed_label_net = kept_label_net(at);
            for (j, &(other, p)) in pins.iter().enumerate() {
                let p = if selected.contains(&other) {
                    t.apply(p).unwrap()
                } else {
                    p
                };
                let label_contact = landed_label_net.is_some_and(|net| {
                    (base.net_at(pins[j].1) == Some(net) && (follow || !selected.contains(&other)))
                        || (selected.contains(&other) && kept_label_net(p) == Some(net))
                });
                let contact = at == p
                    || label_contact
                    || base.wires().any(|(id, &w)| {
                        !plan.remove.contains(&id)
                            && contains(w, at)
                            && base.net_of(id) == base.net_at(pins[j].1)
                            && (follow || !selected.contains(&other))
                    });
                if contact {
                    expected[i * n + j] = true;
                    expected[j * n + i] = true;
                }
            }
        }
        for k in 0..n {
            for i in 0..n {
                for j in 0..n {
                    expected[i * n + j] |= expected[i * n + k] && expected[k * n + j];
                }
            }
        }
        expected
    }

    fn assert_delete_roundtrip(doc: &mut Doc, items: Vec<ItemId>, with_wires: bool) {
        let before = del_snapshot(doc);
        let change = doc.apply(Command::Delete { items, with_wires }).unwrap();
        doc.assert_normal_form();
        assert_doc_consistent(doc); // INV10: independent connectivity rebuild.
        let after = del_snapshot(doc);
        if change.dirty.is_some() {
            doc.undo().unwrap();
            assert!(doc.content_eq(&before)); // INV4 includes exact live ids.
            doc.assert_normal_form();
            assert_doc_consistent(doc);
            doc.redo().unwrap();
            assert!(doc.content_eq(&after));
            doc.assert_normal_form();
            assert_doc_consistent(doc);
        }
    }

    #[test]
    fn tc_del_01_02_runs_to_far_pin_flag_on_and_off_inv4_inv10() {
        for with_wires in [false, true] {
            let mut doc = Doc::new();
            let part = del_part(&mut doc, del_point(0, 0));
            del_part(&mut doc, del_point(2, 2));
            doc.apply(Command::AddWires(vec![
                del_wire(del_point(0, 0), del_point(2, 0)),
                del_wire(del_point(2, 0), del_point(2, 2)),
                del_wire(del_point(2, 2), del_point(4, 2)),
            ]))
            .unwrap();
            let wires: Vec<_> = doc.wires().map(|(id, w)| (id, *w)).collect();
            assert_delete_roundtrip(&mut doc, vec![part], with_wires);
            assert_eq!(doc.wires().count(), if with_wires { 1 } else { 3 });
            for (id, wire) in wires {
                let beyond_pin = wire.a == del_point(2, 2);
                assert_eq!(doc.wire(id).is_some(), !with_wires || beyond_pin);
            }
        }
    }

    #[test]
    fn tc_del_03_junction_other_wires_merge_locally_inv4_inv10() {
        let mut doc = Doc::new();
        let part = del_part(&mut doc, del_point(0, 0));
        doc.apply(Command::AddWires(vec![
            del_wire(del_point(0, 0), del_point(2, 0)),
            del_wire(del_point(2, 0), del_point(2, 2)),
            del_wire(del_point(0, 2), del_point(2, 2)),
            del_wire(del_point(2, 2), del_point(4, 2)),
        ]))
        .unwrap();
        assert_delete_roundtrip(&mut doc, vec![part], true);
        assert_eq!(doc.wires().count(), 1);
        let (_, wire) = doc.wires().next().unwrap();
        assert_eq!(*wire, del_wire(del_point(0, 2), del_point(4, 2)));
    }

    #[test]
    fn wd10_shared_run_explicit_selection_and_refusal_are_atomic() {
        let mut doc = Doc::new();
        let a = del_part(&mut doc, del_point(0, 0));
        let b = del_part(&mut doc, del_point(2, 0));
        doc.apply(Command::AddWires(vec![del_wire(
            del_point(0, 0),
            del_point(2, 0),
        )]))
        .unwrap();
        let wire = ItemId::Wire(doc.wires().next().unwrap().0);
        let before = doc.snapshot();
        for items in [vec![a, a], vec![a, ItemId::Wire(WireId(999))]] {
            assert!(
                doc.apply(Command::Delete {
                    items,
                    with_wires: true
                })
                .is_err()
            );
            assert_eq!(doc.snapshot(), before);
        }
        assert_delete_roundtrip(&mut doc, vec![b, wire, a], true);
        assert_eq!(doc.parts().count(), 0);
        assert_eq!(doc.wires().count(), 0);
    }

    proptest! {
        #![proptest_config(crate::proptest_config(128))]
        #[test]
        fn wd10_random_sheets_selections_inv4_inv10_and_order(
            shapes in prop::collection::vec((any::<bool>(), any::<bool>(), any::<bool>()), 1..12),
            mask in prop::collection::vec(any::<bool>(), 0..80),
        ) {
            let mut base = Doc::new();
            for (i, &(junction, far_pin, labelled)) in shapes.iter().enumerate() {
                let x = i as i32 * 6;
                del_part(&mut base, del_point(x, 0));
                if far_pin { del_part(&mut base, del_point(x + 4, 2)); }
                if labelled {
                    base.apply(Command::AddLabel(Label { at: del_point(x + 2, 0), text: "N".into() })).unwrap();
                }
                let mut wires = vec![
                    del_wire(del_point(x, 0), del_point(x + 2, 0)),
                    del_wire(del_point(x + 2, 0), del_point(x + 2, 2)),
                    del_wire(del_point(x + 2, 2), del_point(x + 4, 2)),
                ];
                if junction { wires.push(del_wire(del_point(x, 2), del_point(x + 2, 2))); }
                base.apply(Command::AddWires(wires)).unwrap();
            }
            let live: Vec<_> = base.parts().map(|(id, _)| ItemId::Part(id))
                .chain(base.wires().map(|(id, _)| ItemId::Wire(id))).collect();
            let items: Vec<_> = live.into_iter().enumerate()
                .filter_map(|(i, item)| mask.get(i).copied().unwrap_or(false).then_some(item)).collect();
            for with_wires in [false, true] {
                let mut doc = del_snapshot(&base);
                let mut reversed = del_snapshot(&base);
                assert_delete_roundtrip(&mut doc, items.clone(), with_wires);
                assert_delete_roundtrip(&mut reversed, items.iter().copied().rev().collect(), with_wires);
                prop_assert!(doc.content_eq(&reversed));
            }
        }
    }

    #[test]
    fn no_op_commands_preserve_history_revision_and_redo() {
        let label = Label {
            at: Pt { x: 100, y: 0 },
            text: "GND".into(),
        };
        let mut doc = Doc::new();
        doc.apply(Command::AddWires(vec![Wire {
            a: Pt::ZERO,
            b: Pt { x: 100, y: 0 },
        }]))
        .unwrap();
        doc.apply(Command::AddLabel(label.clone())).unwrap();
        doc.apply(Command::AddLabel(Label {
            at: Pt::ZERO,
            text: "VCC".into(),
        }))
        .unwrap();
        doc.undo().unwrap(); // Keep a live label and an available redo operation.
        let before = doc.snapshot();
        let revision = doc.revision();
        let item = ItemId::Label(crate::LabelId(0));
        for cmd in [
            Command::Batch(vec![]),
            Command::AddWires(vec![]),
            Command::Delete {
                items: vec![],
                with_wires: false,
            },
            Command::Move {
                follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                items: vec![],
                delta: Pt { x: 1, y: 0 },
            },
            Command::Reorient {
                follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                items: vec![],
                pivot: Pt::ZERO,
                by: Orient::ROT_90,
            },
            Command::Move {
                follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                items: vec![item],
                delta: Pt::ZERO,
            },
            Command::Reorient {
                follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                items: vec![item],
                pivot: Pt::ZERO,
                by: Orient::IDENTITY,
            },
            Command::DragSegment {
                wire: WireId(0),
                offset: 0,
            },
            Command::SetText {
                item,
                field: TextField::Label,
                text: label.text,
            },
            Command::Batch(vec![
                Command::Batch(vec![]),
                Command::Delete {
                    items: vec![],
                    with_wires: false,
                },
            ]),
        ] {
            let change = doc.apply(cmd).unwrap();
            assert_eq!(change.revision, revision);
            assert_eq!(change.dirty, None);
            assert!(change.added.is_empty() && change.removed.is_empty());
            assert!(!change.nets_changed);
            assert_eq!(doc.snapshot(), before);
            assert_doc_consistent(&doc);
        }
        assert!(doc.redo().is_some(), "no-op must not consume redo history");
        assert_eq!(doc.labels().count(), 2);
        doc.undo().unwrap();
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert!(doc.undo().is_none(), "no-op must not add undo entries");
        // A semantically inert command still validates its target and field.
        assert!(matches!(
            doc.apply(Command::Move {
                follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                items: vec![item],
                delta: Pt::ZERO
            }),
            Err(CommandError::MissingItem(_))
        ));
        assert_eq!(
            doc.apply(Command::DragSegment {
                wire: WireId(0),
                offset: 0,
            }),
            Err(CommandError::MissingItem(ItemId::Wire(WireId(0))))
        );
    }

    #[test]
    fn move_100_items_success_and_failure_rollback() {
        let mut doc = Doc::new();
        let local_bounds = rect(-10, -20, 10, 20);
        let local_pins = vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }];
        let mut items = Vec::with_capacity(100);
        for i in 0..40 {
            let at = Pt { x: i * 100, y: 0 };
            let ch = doc
                .apply(Command::PlacePart {
                    part: make_part(at, Orient::IDENTITY, "R", "1k"),
                    local_pins: local_pins.clone(),
                    local_bounds,
                    def: PlaceDef::Unmodelled,
                    params: Params::new(),
                })
                .unwrap();
            items.extend(ch.added);
        }
        let ch_wires = doc
            .apply(Command::AddWires(
                (0..40)
                    .map(|i| Wire {
                        a: Pt { x: i * 100, y: 50 },
                        b: Pt {
                            x: i * 100 + 20,
                            y: 50,
                        },
                    })
                    .collect(),
            ))
            .unwrap();
        items.extend(ch_wires.added);
        for i in 0..20 {
            let ch = doc
                .apply(Command::AddLabel(Label {
                    at: Pt { x: i * 100, y: 100 },
                    text: "NET".into(),
                }))
                .unwrap();
            items.extend(ch.added);
        }
        assert_eq!(items.len(), 100);

        // Undo one step then redo to verify non-empty redo stack survives invalid commands.
        doc.undo().unwrap();
        let before_invalid = doc.snapshot();
        let rev_before = doc.revision();

        // Failure case 1: 100th item is out-of-bounds after delta.
        let mut oob_items = items.clone();
        oob_items.pop(); // 99 valid items (LabelId(19) was undone so replace with LabelId(18), etc.)
        let last_label = doc
            .apply(Command::AddLabel(Label {
                at: Pt {
                    x: SHEET_LIMIT_NM - 5,
                    y: 0,
                },
                text: "EDGE".into(),
            }))
            .unwrap()
            .added[0];
        let mut items_with_edge = items[..99].to_vec();
        items_with_edge.push(last_label);
        assert_eq!(items_with_edge.len(), 100);
        // Undo once so redo stack has something, then re-establish state with edge label.
        doc.apply(Command::AddLabel(Label {
            at: Pt { x: 0, y: 200 },
            text: "R".into(),
        }))
        .unwrap();
        doc.undo().unwrap();
        let snap_state = doc.snapshot();
        let snap_doc = doc.fork();
        let rev_snap = doc.revision();

        let err = doc.apply(Command::Move {
            follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
            items: items_with_edge.clone(),
            delta: Pt { x: 10, y: 0 },
        });
        assert_eq!(err, Err(CommandError::OutOfBounds));
        assert_eq!(doc.revision(), rev_snap);
        assert_eq!(doc.snapshot(), snap_state);
        assert_doc_consistent(&doc);

        // Failure case 2: duplicate ID at the end of a 100-item move.
        let mut dup_items = items[..99].to_vec();
        dup_items.push(items[0]);
        assert_eq!(
            doc.apply(Command::Move {
                follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                items: dup_items,
                delta: Pt { x: 10, y: 0 },
            }),
            Err(CommandError::DuplicateItem(items[0]))
        );
        assert_eq!(doc.revision(), rev_snap);
        assert_eq!(doc.snapshot(), snap_state);

        // Failure case 3: missing ID at the end of a 100-item move.
        let mut missing_items = items[..99].to_vec();
        let missing = ItemId::Part(PartId(999));
        missing_items.push(missing);
        assert_eq!(
            doc.apply(Command::Move {
                follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                items: missing_items,
                delta: Pt { x: 10, y: 0 },
            }),
            Err(CommandError::MissingItem(missing))
        );
        assert_eq!(doc.revision(), rev_snap);
        assert_eq!(doc.snapshot(), snap_state);

        // Redo stack was NOT cleared by the failed commands.
        assert!(doc.redo().is_some());
        doc.undo().unwrap();
        let _ = (before_invalid, rev_before);

        // Valid 100-item move + undo + redo.
        let pre_move_rev = doc.revision();
        let ch = doc
            .apply(Command::Move {
                follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                items: items_with_edge.clone(),
                delta: Pt { x: -50, y: 25 },
            })
            .unwrap();
        assert_eq!(ch.revision, pre_move_rev + 1);
        assert!(ch.nets_changed);
        // Dirty rect covers old & new extents of all moved items including edge label at SHEET_LIMIT_NM - 5.
        assert!(ch.dirty.unwrap().contains(Pt {
            x: SHEET_LIMIT_NM - 5,
            y: 0
        }));
        assert!(ch.dirty.unwrap().contains(Pt {
            x: SHEET_LIMIT_NM - 55,
            y: 25
        }));
        assert!(ch.dirty.unwrap().contains(Pt { x: -10, y: -20 }));
        assert_doc_consistent(&doc);

        let moved_snap = doc.fork();
        let undo_ch = doc.undo().unwrap();
        assert_eq!(undo_ch.dirty, ch.dirty);
        assert_eq!(doc.revision(), pre_move_rev + 2);
        assert_doc_consistent(&doc);
        let loaded_snap = snap_doc;
        assert!(doc.content_eq(&loaded_snap));

        let redo_ch = doc.redo().unwrap();
        assert_eq!(redo_ch.dirty, ch.dirty);
        assert!(doc.content_eq(&moved_snap));
        assert_doc_consistent(&doc);
    }

    #[test]
    fn delete_restore_reorient_pivots_set_text_and_batch_rollback() {
        let mut doc = Doc::new();
        let bounds = rect(-20, -10, 20, 10);
        let pins = vec![Pt { x: -20, y: 0 }, Pt { x: 20, y: 0 }];
        let p0 = match doc
            .apply(Command::PlacePart {
                part: make_part(Pt { x: 100, y: 0 }, Orient::IDENTITY, "R1", "10k"),
                local_pins: pins.clone(),
                local_bounds: bounds,
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap()
            .added[0]
        {
            ItemId::Part(id) => id,
            _ => unreachable!(),
        };
        let w0 = match doc
            .apply(Command::AddWires(vec![Wire {
                a: Pt { x: 120, y: 0 },
                b: Pt { x: 200, y: 0 },
            }]))
            .unwrap()
            .added[0]
        {
            ItemId::Wire(id) => id,
            _ => unreachable!(),
        };
        let l0 = match doc
            .apply(Command::AddLabel(Label {
                at: Pt { x: 200, y: 0 },
                text: "SIG".into(),
            }))
            .unwrap()
            .added[0]
        {
            ItemId::Label(id) => id,
            _ => unreachable!(),
        };
        let l1 = match doc
            .apply(Command::AddLabel(Label {
                at: Pt { x: 500, y: 0 },
                text: "OTHER".into(),
            }))
            .unwrap()
            .added[0]
        {
            ItemId::Label(id) => id,
            _ => unreachable!(),
        };
        assert_ne!(
            doc.net_at(Pt { x: 200, y: 0 }),
            doc.net_at(Pt { x: 500, y: 0 })
        );

        // SetText joins nets when label becomes "SIG", and separates on undo.
        let c = doc
            .apply(Command::SetText {
                item: ItemId::Label(l1),
                field: TextField::Label,
                text: "SIG".into(),
            })
            .unwrap();
        assert!(c.nets_changed);
        assert_eq!(c.dirty, Some(rect(500, 0, 500, 0)));
        assert_eq!(
            doc.net_at(Pt { x: 200, y: 0 }),
            doc.net_at(Pt { x: 500, y: 0 })
        );
        assert_doc_consistent(&doc);

        let c_part = doc
            .apply(Command::SetText {
                item: ItemId::Part(p0),
                field: TextField::Value,
                text: "22k".into(),
            })
            .unwrap();
        assert!(!c_part.nets_changed);
        assert_eq!(doc.part(p0).unwrap().value.as_ref(), "22k");

        // Invalid SetText field errors cleanly.
        assert_eq!(
            doc.apply(Command::SetText {
                item: ItemId::Part(p0),
                field: TextField::Label,
                text: "bad".into(),
            }),
            Err(CommandError::InvalidTextField {
                item: ItemId::Part(p0),
                field: TextField::Label
            })
        );
        assert_eq!(
            doc.apply(Command::SetText {
                item: ItemId::Wire(w0),
                field: TextField::Designator,
                text: "bad".into(),
            }),
            Err(CommandError::InvalidTextField {
                item: ItemId::Wire(w0),
                field: TextField::Designator
            })
        );
        assert_eq!(
            doc.apply(Command::SetText {
                item: ItemId::Label(l0),
                field: TextField::Designator,
                text: "bad".into(),
            }),
            Err(CommandError::InvalidTextField {
                item: ItemId::Label(l0),
                field: TextField::Designator
            })
        );

        // Reorient group around an off-origin pivot through all 8 Orient variants.
        let pivot = Pt { x: 150, y: 50 };
        let group = vec![ItemId::Part(p0), ItemId::Wire(w0), ItemId::Label(l0)];
        for &by in &Orient::ALL {
            let pre_pins = doc.pins(p0).unwrap().to_vec();
            let pre_wire = *doc.wire(w0).unwrap();
            let pre_label = doc.label(l0).unwrap().at;
            let pre_bounds = rect(80, -10, 200, 10);
            let before_orient = doc.snapshot();
            let ch = doc
                .apply(Command::Reorient {
                    follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                    items: group.clone(),
                    pivot,
                    by,
                })
                .unwrap();
            if by == Orient::IDENTITY {
                assert_eq!(ch.dirty, None);
                assert_eq!(doc.snapshot(), before_orient);
                assert_doc_consistent(&doc);
                continue; // Identity adds no undo step.
            }
            let expected_pins: Vec<Pt> = pre_pins
                .iter()
                .map(|&p| by.checked_apply_around(p, pivot).unwrap())
                .collect();
            assert_eq!(doc.pins(p0).unwrap(), expected_pins.as_slice());
            let new_wire = *doc.wire(w0).unwrap();
            assert_eq!(
                new_wire.a,
                by.checked_apply_around(pre_wire.a, pivot).unwrap()
            );
            assert_eq!(
                new_wire.b,
                by.checked_apply_around(pre_wire.b, pivot).unwrap()
            );
            assert_eq!(
                doc.label(l0).unwrap().at,
                by.checked_apply_around(pre_label, pivot).unwrap()
            );
            assert!(ch.dirty.unwrap().contains_rect(pre_bounds));
            assert!(ch.dirty.unwrap().contains(new_wire.a));
            assert!(ch.dirty.unwrap().contains(new_wire.b));
            assert_doc_consistent(&doc);

            doc.undo().unwrap();
            assert_eq!(doc.pins(p0).unwrap(), pre_pins.as_slice());
            assert_eq!(*doc.wire(w0).unwrap(), pre_wire);
            assert_eq!(doc.label(l0).unwrap().at, pre_label);
            assert_doc_consistent(&doc);

            doc.redo().unwrap();
            assert_doc_consistent(&doc);
            doc.undo().unwrap();
        }

        // Delete parts, wires, labels; undo restores exact IDs; new edit clears redo.
        let del_ch = doc
            .apply(Command::Delete {
                items: group.clone(),
                with_wires: false,
            })
            .unwrap();
        assert_eq!(del_ch.removed, group);
        assert!(del_ch.added.is_empty());
        assert!(doc.part(p0).is_none());
        assert!(doc.wire(w0).is_none());
        assert!(doc.label(l0).is_none());
        assert_doc_consistent(&doc);

        let undo_del = doc.undo().unwrap();
        assert_eq!(undo_del.added, group);
        assert!(doc.part(p0).is_some());
        assert!(doc.wire(w0).is_some());
        assert!(doc.label(l0).is_some());
        assert_doc_consistent(&doc);

        // New edit clears redo stack.
        doc.undo().unwrap(); // undoes SetText(p0) -> redo has SetText(p0)
        assert!(doc.redo().is_some());
        doc.undo().unwrap();
        doc.apply(Command::AddLabel(Label {
            at: Pt { x: -10, y: -10 },
            text: "CLR".into(),
        }))
        .unwrap();
        assert!(doc.redo().is_none());

        // Batch failure rollback (nested Batch with PlacePart + AddWires + AddLabel + Move + Invalid).
        doc.undo().unwrap(); // put something on redo? no, this adds to redo!
        let before_batch_snap = doc.snapshot();
        let before_batch_rev = doc.revision();
        let bad_batch = Command::Batch(vec![
            Command::PlacePart {
                part: make_part(Pt { x: -500, y: -500 }, Orient::IDENTITY, "C1", "100n"),
                local_pins: vec![Pt::ZERO],
                local_bounds: rect(-5, -5, 5, 5),
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            },
            Command::AddWires(vec![Wire {
                a: Pt::ZERO,
                b: Pt { x: 10, y: 0 },
            }]),
            Command::Batch(vec![
                Command::AddLabel(Label {
                    at: Pt { x: 10, y: 0 },
                    text: "TEMP".into(),
                }),
                Command::Move {
                    follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                    items: vec![ItemId::Part(p0)],
                    delta: Pt { x: 50, y: 50 },
                },
                Command::AddWires(vec![Wire {
                    a: Pt::ZERO,
                    b: Pt { x: 10, y: 10 },
                }]), // diagonal -> invalid!
            ]),
        ]);
        assert_eq!(doc.apply(bad_batch), Err(CommandError::InvalidWire));
        assert_eq!(doc.revision(), before_batch_rev);
        assert_eq!(doc.snapshot(), before_batch_snap);
        assert_doc_consistent(&doc);
        // Redo stack survived the failed batch.
        assert!(doc.redo().is_some());
    }

    #[test]
    fn dirty_rect_includes_old_and_new_bounds_on_partial_change() {
        let mut doc = Doc::new();
        let bounds = rect(-100, -50, 100, 50);
        let p0 = doc
            .apply(Command::PlacePart {
                part: make_part(Pt::ZERO, Orient::IDENTITY, "U1", "OPA"),
                local_pins: vec![Pt { x: -120, y: 0 }, Pt { x: 120, y: 0 }],
                local_bounds: bounds,
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap();
        assert_eq!(p0.dirty, Some(rect(-120, -50, 120, 50)));
        let mv = doc
            .apply(Command::Move {
                follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                items: p0.added.clone(),
                delta: Pt { x: GRID_NM, y: 0 },
            })
            .unwrap();
        assert_eq!(mv.dirty, Some(rect(-120, -50, GRID_NM + 120, 50)));
    }

    #[test]
    fn add_wires_validates_all_before_inserting_any() {
        let mut doc = Doc::new();
        let err = doc.apply(Command::AddWires(vec![
            Wire {
                a: Pt::ZERO,
                b: Pt { x: 10, y: 0 },
            },
            Wire {
                a: Pt { x: 10, y: 0 },
                b: Pt { x: 10, y: 10 },
            },
            Wire {
                a: Pt { x: 10, y: 10 },
                b: Pt { x: 10, y: 10 }, // zero-length
            },
        ]));
        assert_eq!(err, Err(CommandError::InvalidWire));
        assert_eq!(doc.revision(), 0);
        assert_eq!(doc.wires().count(), 0);
    }

    #[test]
    fn fresh_ids_after_undo_and_edge_straddling_part_reorient() {
        let mut doc = Doc::new();
        let bounds = rect(-100, -50, 100, 50);
        let p0 = doc
            .apply(Command::PlacePart {
                part: make_part(
                    Pt {
                        x: SHEET_LIMIT_NM - 10,
                        y: 0,
                    },
                    Orient::IDENTITY,
                    "U1",
                    "OP",
                ),
                local_pins: vec![Pt { x: -20, y: 0 }, Pt::ZERO],
                local_bounds: bounds,
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap()
            .added[0];
        assert_eq!(p0, ItemId::Part(PartId(0)));
        assert_eq!(
            doc.part_body(PartId(0)).unwrap(),
            rect(SHEET_LIMIT_NM - 110, -50, SHEET_LIMIT_NM, 50)
        );
        doc.apply(Command::Reorient {
            follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
            items: vec![p0],
            pivot: Pt {
                x: SHEET_LIMIT_NM - 10,
                y: 0,
            },
            by: Orient::ROT_90,
        })
        .unwrap();
        assert_eq!(
            doc.part_body(PartId(0)).unwrap(),
            rect(SHEET_LIMIT_NM - 60, -100, SHEET_LIMIT_NM, 100)
        );
        assert_doc_consistent(&doc);
        doc.undo().unwrap();
        doc.undo().unwrap(); // undoes PlacePart(PartId(0))

        // New PlacePart after undo allocates fresh ID PartId(1), not reusing PartId(0), and clears redo.
        let p1 = doc
            .apply(Command::PlacePart {
                part: make_part(Pt::ZERO, Orient::IDENTITY, "U2", "OP"),
                local_pins: vec![Pt::ZERO],
                local_bounds: bounds,
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap()
            .added[0];
        assert_eq!(p1, ItemId::Part(PartId(1)));
        assert!(doc.redo().is_none());
        assert_doc_consistent(&doc);
    }

    #[derive(Debug, Clone)]
    enum GenStep {
        PlacePart {
            x: i32,
            y: i32,
            orient: u8,
            invalid_oob: bool,
        },
        AddWires {
            x: i32,
            y: i32,
            horiz: bool,
            bad_diag: bool,
        },
        AddLabel {
            x: i32,
            y: i32,
            net: u8,
            invalid_oob: bool,
        },
        Move {
            pick: usize,
            dx: i32,
            dy: i32,
            dup: bool,
            missing: bool,
        },
        Reorient {
            pick: usize,
            px: i32,
            py: i32,
            orient: u8,
            dup: bool,
        },
        Transform {
            pick: usize,
            dx: i32,
            dy: i32,
            px: i32,
            py: i32,
            orient: u8,
            dup: bool,
        },
        Delete {
            pick: usize,
            count: usize,
            dup: bool,
            missing: bool,
        },
        SetText {
            pick: usize,
            field: u8,
            net: u8,
            missing: bool,
        },
        BatchMoveAndAdd {
            pick: usize,
            dx: i32,
            fail_second: bool,
        },
        PlaceModelled {
            x: i32,
            y: i32,
            orient: u8,
            kind: u8,
            override_val: u8,
            bad_mode: u8,
        },
        SetParam {
            pick: usize,
            param_kind: u8,
            val_kind: u8,
        },
        UpdatePartDef {
            pick: usize,
            variant: u8,
        },
        BatchEmbedAndFail {
            x: i32,
            y: i32,
            fail: bool,
        },
        PasteLive {
            pick: usize,
            tx: i32,
            ty: i32,
        },
        Undo,
        Redo,
    }

    fn gen_step() -> impl Strategy<Value = GenStep> {
        prop_oneof![
            3 => (-10i32..=10, -10i32..=10, 0u8..8, prop::bool::weighted(0.15)).prop_map(
                |(x, y, orient, invalid_oob)| GenStep::PlacePart { x, y, orient, invalid_oob }
            ),
            3 => (-10i32..=10, -10i32..=10, 0u8..8, 0u8..4, 0u8..4, 0u8..6).prop_map(
                |(x, y, orient, kind, override_val, bad_mode)| GenStep::PlaceModelled {
                    x,
                    y,
                    orient,
                    kind,
                    override_val,
                    bad_mode,
                }
            ),
            4 => (-10i32..=10, -10i32..=10, any::<bool>(), prop::bool::weighted(0.15)).prop_map(
                |(x, y, horiz, bad_diag)| GenStep::AddWires { x, y, horiz, bad_diag }
            ),
            3 => (-10i32..=10, -10i32..=10, 0u8..4, prop::bool::weighted(0.1)).prop_map(
                |(x, y, net, invalid_oob)| GenStep::AddLabel { x, y, net, invalid_oob }
            ),
            3 => (0usize..32, -5i32..=5, -5i32..=5, prop::bool::weighted(0.1), prop::bool::weighted(0.1)).prop_map(
                |(pick, dx, dy, dup, missing)| GenStep::Move { pick, dx, dy, dup, missing }
            ),
            2 => (0usize..32, -4i32..=4, -4i32..=4, 0u8..8, prop::bool::weighted(0.1)).prop_map(
                |(pick, px, py, orient, dup)| GenStep::Reorient { pick, px, py, orient, dup }
            ),
            2 => (
                0usize..32,
                -5i32..=5,
                -5i32..=5,
                -4i32..=4,
                -4i32..=4,
                0u8..8,
                prop::bool::weighted(0.1),
            )
                .prop_map(|(pick, dx, dy, px, py, orient, dup)| GenStep::Transform {
                    pick,
                    dx,
                    dy,
                    px,
                    py,
                    orient,
                    dup,
                }),
            3 => (0usize..32, 1usize..4, prop::bool::weighted(0.1), prop::bool::weighted(0.1)).prop_map(
                |(pick, count, dup, missing)| GenStep::Delete { pick, count, dup, missing }
            ),
            3 => (0usize..32, 0u8..3, 0u8..6, prop::bool::weighted(0.1)).prop_map(
                |(pick, field, net, missing)| GenStep::SetText { pick, field, net, missing }
            ),
            4 => (0usize..32, 0u8..4, 0u8..6).prop_map(
                |(pick, param_kind, val_kind)| GenStep::SetParam { pick, param_kind, val_kind }
            ),
            3 => (0usize..32, 0u8..6).prop_map(
                |(pick, variant)| GenStep::UpdatePartDef { pick, variant }
            ),
            2 => (0usize..32, -4i32..=4, prop::bool::weighted(0.35)).prop_map(
                |(pick, dx, fail_second)| GenStep::BatchMoveAndAdd { pick, dx, fail_second }
            ),
            2 => (-10i32..=10, -10i32..=10, prop::bool::weighted(0.5)).prop_map(
                |(x, y, fail)| GenStep::BatchEmbedAndFail { x, y, fail }
            ),
            2 => (0usize..32, -5i32..=5, -5i32..=5).prop_map(
                |(pick, tx, ty)| GenStep::PasteLive { pick, tx, ty }
            ),
            3 => Just(GenStep::Undo),
            2 => Just(GenStep::Redo),
        ]
    }

    fn all_live_ids(doc: &Doc) -> Vec<ItemId> {
        doc.parts()
            .map(|(id, _)| ItemId::Part(id))
            .chain(doc.wires().map(|(id, _)| ItemId::Wire(id)))
            .chain(doc.labels().map(|(id, _)| ItemId::Label(id)))
            .collect()
    }

    proptest! {
            #![proptest_config(crate::proptest_config(128))]
            #[test]
            fn inv4_and_inv10_over_random_legal_and_invalid_sequences(
                steps in prop::collection::vec(gen_step(), 1..80),
            ) {
                let mut doc = Doc::new();
                let local_bounds = rect(-2, -1, 2, 1);
                let local_pins = vec![Pt::ZERO, Pt { x: 1, y: 0 }];
                let names = ["GND", "VCC", "SIG", "CLK", "4.7k", "10k"];
                let r_def_10k = Arc::new(p2_2_resistor_def(
                    "omnia:resistor",
                    "10k",
                    local_pins.clone(),
                    local_bounds,
                ));
                let r_def_22k = Arc::new(p2_2_resistor_def(
                    "omnia:resistor",
                    "22k",
                    local_pins.clone(),
                    local_bounds,
                ));
                let r_def_hostile = Arc::new(p2_2_hostile_def(local_pins.clone(), local_bounds));

                for step in steps {
                    match step {
                        GenStep::Undo => {
                            let pre_rev = doc.revision();
                            let snap_before = doc.fork();
                            if doc.undo().is_some() {
                                prop_assert_eq!(doc.revision(), pre_rev + 1);
                                assert_doc_consistent(&doc);
                                let snap_after_undo = doc.fork();
                                // INV4: undo then redo recovers document equal to pre-undo (IDs included).
                                prop_assert!(doc.redo().is_some());
                                prop_assert_eq!(doc.revision(), pre_rev + 2);
                                prop_assert!(doc.content_eq(&snap_before));
                                assert_doc_consistent(&doc);
                                // Undo back so history state stays at the undone point.
                                prop_assert!(doc.undo().is_some());
                                prop_assert!(doc.content_eq(&snap_after_undo));
                            } else {
                                prop_assert_eq!(doc.revision(), pre_rev);
                            }
                        }
                        GenStep::Redo => {
                            let pre_rev = doc.revision();
                            if doc.redo().is_some() {
                                prop_assert_eq!(doc.revision(), pre_rev + 1);
                                assert_doc_consistent(&doc);
                            } else {
                                prop_assert_eq!(doc.revision(), pre_rev);
                            }
                        }
                        other => {
                            let live = all_live_ids(&doc);
                            let cmd = match other {
                                GenStep::PlacePart { x, y, orient, invalid_oob } => Command::PlacePart {
                                    part: make_part(
                                        Pt {
                                            x: if invalid_oob { SHEET_LIMIT_NM + 1 } else { x },
                                            y,
                                        },
                                        Orient::ALL[orient as usize],
                                        "U1",
                                        "1k",
                                    ),
                                    local_pins: local_pins.clone(),
                                    local_bounds,
        def: PlaceDef::Unmodelled,
        params: Params::new(),
    },
                                GenStep::AddWires { x, y, horiz, bad_diag } => {
                                    let a = Pt { x, y };
                                    let b = if bad_diag {
                                        Pt { x: x + 1, y: y + 1 }
                                    } else if horiz {
                                        Pt { x: x + 1, y }
                                    } else {
                                        Pt { x, y: y + 1 }
                                    };
                                    Command::AddWires(vec![Wire { a, b }])
                                }
                                GenStep::AddLabel { x, y, net, invalid_oob } => Command::AddLabel(Label {
                                    at: Pt {
                                        x: if invalid_oob { SHEET_LIMIT_NM + 1 } else { x },
                                        y,
                                    },
                                    text: names[net as usize].into(),
                                }),
                                GenStep::Move { pick, dx, dy, dup, missing } => {
                                    let mut items = if live.is_empty() {
                                        Vec::new()
                                    } else {
                                        vec![live[pick % live.len()]]
                                    };
                                    if dup && !items.is_empty() {
                                        items.push(items[0]);
                                    }
                                    if missing {
                                        items.push(ItemId::Part(PartId(99_999)));
                                    }
                                    Command::Move { follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                                        items,
                                        delta: Pt { x: dx, y: dy },
                                    }
                                }
                                GenStep::Reorient { pick, px, py, orient, dup } => {
                                    let mut items = if live.is_empty() {
                                        Vec::new()
                                    } else {
                                        vec![live[pick % live.len()]]
                                    };
                                    if dup && !items.is_empty() {
                                        items.push(items[0]);
                                    }
                                    Command::Reorient { follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                                        items,
                                        pivot: Pt { x: px, y: py },
                                        by: Orient::ALL[orient as usize],
                                    }
                                }
                                GenStep::Transform { pick, dx, dy, px, py, orient, dup } => {
                                    let mut items = if live.is_empty() {
                                        Vec::new()
                                    } else {
                                        vec![live[pick % live.len()]]
                                    };
                                    if dup && !items.is_empty() {
                                        items.push(items[0]);
                                    }
                                    Command::Transform {
                                        follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                                        items,
                                        delta: Pt { x: dx, y: dy },
                                        pivot: Pt { x: px, y: py },
                                        by: Orient::ALL[orient as usize],
                                    }
                                }
                                GenStep::Delete { pick, count, dup, missing } => {
                                    let mut items = Vec::new();
                                    for i in 0..count {
                                        if !live.is_empty() {
                                            let id = live[(pick + i) % live.len()];
                                            if !items.contains(&id) {
                                                items.push(id);
                                            }
                                        }
                                    }
                                    if dup && !items.is_empty() {
                                        items.push(items[0]);
                                    }
                                    if missing {
                                        items.push(ItemId::Label(LabelId(99_999)));
                                    }
                                    Command::Delete { items, with_wires: false }
                                }
                                GenStep::SetText { pick, field, net, missing } => {
                                    let item = if missing || live.is_empty() {
                                        ItemId::Wire(WireId(99_999))
                                    } else {
                                        live[pick % live.len()]
                                    };
                                    let field = match field {
                                        0 => TextField::Designator,
                                        1 => TextField::Value,
                                        _ => TextField::Label,
                                    };
                                    Command::SetText {
                                        item,
                                        field,
                                        text: names[net as usize].into(),
                                    }
                                }
                                GenStep::BatchMoveAndAdd { pick, dx, fail_second } => {
                                    let mut cmds = vec![Command::PlacePart {
                                        part: make_part(Pt::ZERO, Orient::IDENTITY, "B", "10"),
                                        local_pins: local_pins.clone(),
                                        local_bounds,
                                        def: PlaceDef::Unmodelled,
                                        params: Params::new(),
                                    }];
                                    if !live.is_empty() {
                                        cmds.push(Command::Move {
                                            follow: crate::prefs::FollowPolicy::new(false, 10, false).unwrap(),
                                            items: vec![live[pick % live.len()]],
                                            delta: Pt { x: dx, y: 0 },
                                        });
                                    }
                                    if fail_second {
                                        cmds.push(Command::AddWires(vec![Wire {
                                            a: Pt::ZERO,
                                            b: Pt::ZERO,
                                        }]));
                                    }
                                    Command::Batch(cmds)
                                }
                                GenStep::PlaceModelled { x, y, orient, kind, override_val, bad_mode } => {
                                    let (def_opt, base_val) = match kind {
                                        0 => (PlaceDef::Embed(Arc::clone(&r_def_10k)), "10k"),
                                        1 => (PlaceDef::Embed(Arc::clone(&r_def_22k)), "22k"),
                                        2 => {
                                            let defs: Vec<PartDefId> =
                                                doc.part_defs().map(|(id, _)| id).collect();
                                            if let Some(&id) =
                                                defs.get(x.unsigned_abs() as usize % defs.len().max(1))
                                            {
                                                let primary_default = doc
                                                    .part_def(id)
                                                    .and_then(|d| {
                                                        d.primary_param
                                                            .as_deref()
                                                            .and_then(|p| d.param(p))
                                                    })
                                                    .map(|s| s.default.display_text().into_owned())
                                                    .unwrap_or_else(|| "10k".into());
                                                (
                                                    PlaceDef::Existing(id),
                                                    if primary_default == "22k" { "22k" } else { "10k" },
                                                )
                                            } else {
                                                (PlaceDef::Existing(PartDefId(99)), "10k")
                                            }
                                        }
                                        _ => (PlaceDef::Embed(Arc::clone(&r_def_hostile)), "10k"),
                                    };
                                    let mut params = Params::new();
                                    let mut value = base_val.to_owned();
                                    match override_val {
                                        0 => {}
                                        1 => {
                                            params.insert(
                                                "resistance".into(),
                                                p2_2_real("4.7k", Some("ohm")),
                                            );
                                            value = "4.7k".into();
                                        }
                                        2 => {
                                            params.insert(
                                                "tc1".into(),
                                                p2_2_real("1e-3", Some("1/K")),
                                            );
                                        }
                                        _ => {
                                            params.insert(
                                                "resistance".into(),
                                                p2_2_real("-5", Some("ohm")),
                                            );
                                            value = "-5".into();
                                        }
                                    }
                                    let mut pins = local_pins.clone();
                                    if bad_mode == 1 {
                                        pins.reverse();
                                    } else if bad_mode == 2 {
                                        value = "wrong".into();
                                    }
                                    Command::PlacePart {
                                        part: make_part(
                                            Pt { x, y },
                                            Orient::ALL[orient as usize],
                                            "R",
                                            &value,
                                        ),
                                        local_pins: pins,
                                        local_bounds,
                                        def: def_opt,
                                        params,
                                    }
                                }
                                GenStep::SetParam { pick, param_kind, val_kind } => {
                                    let part_ids: Vec<PartId> =
                                        doc.parts().map(|(id, _)| id).collect();
                                    let part = if part_ids.is_empty() {
                                        PartId(99_999)
                                    } else {
                                        part_ids[pick % part_ids.len()]
                                    };
                                    let name: Arc<str> = match param_kind {
                                        0 | 1 => "resistance".into(),
                                        2 => "tc1".into(),
                                        _ => "bogus".into(),
                                    };
                                    let value = match (param_kind, val_kind) {
                                        (_, 0) => None,
                                        (0 | 1, 1) => Some(p2_2_real("4.7k", Some("ohm"))),
                                        (0 | 1, 2) => Some(p2_2_real("10k", Some("ohm"))),
                                        (0 | 1, 3) => Some(p2_2_real("22k", Some("ohm"))),
                                        (0 | 1, 4) => Some(p2_2_real("-5", Some("ohm"))),
                                        (2, 1 | 2) => Some(p2_2_real("1e-3", Some("1/K"))),
                                        (2, 3) => Some(p2_2_real("0", Some("1/K"))),
                                        _ => Some(ParamValue::Int(7)),
                                    };
                                    Command::SetParam { part, name, value }
                                }
                                GenStep::UpdatePartDef { pick, variant } => {
                                    let defs: Vec<PartDefId> =
                                        doc.part_defs().map(|(id, _)| id).collect();
                                    let from = if defs.is_empty() || variant == 5 {
                                        PartDefId(99)
                                    } else {
                                        defs[pick % defs.len()]
                                    };
                                    let to = match variant {
                                        0 => Arc::clone(&r_def_10k),
                                        1 => Arc::clone(&r_def_22k),
                                        2 => Arc::new(p2_2_resistor_def(
                                            "omnia:resistor-v3",
                                            "33k",
                                            local_pins.clone(),
                                            local_bounds,
                                        )),
                                        3 => Arc::clone(&r_def_hostile),
                                        _ => {
                                            let mut bad_pins = p2_2_resistor_def(
                                                "omnia:resistor-swapped",
                                                "10k",
                                                local_pins.clone(),
                                                local_bounds,
                                            );
                                            bad_pins.local_pins.reverse();
                                            Arc::new(bad_pins)
                                        }
                                    };
                                    Command::UpdatePartDef { from, to }
                                }
                                GenStep::BatchEmbedAndFail { x, y, fail } => {
                                    let fresh = Arc::new(p2_2_resistor_def(
                                        &format!("omnia:batch-{x}-{y}"),
                                        "10k",
                                        local_pins.clone(),
                                        local_bounds,
                                    ));
                                    let mut cmds = vec![Command::PlacePart {
                                        part: make_part(Pt { x, y }, Orient::IDENTITY, "RB", "10k"),
                                        local_pins: local_pins.clone(),
                                        local_bounds,
                                        def: PlaceDef::Embed(fresh),
                                        params: Params::new(),
                                    }];
                                    if fail {
                                        cmds.push(Command::SetParam {
                                            part: PartId(0),
                                            name: "bogus".into(),
                                            value: Some(ParamValue::Int(1)),
                                        });
                                    }
                                    Command::Batch(cmds)
                                }
                                GenStep::PasteLive { pick, tx, ty } => {
                                    let selected = if live.is_empty() {
                                        Vec::new()
                                    } else {
                                        vec![live[pick % live.len()]]
                                    };
                                    let clip = doc.copy(&selected);
                                    Command::Paste {
                                        clip,
                                        at: Pt { x: tx, y: ty },
                                    }
                                }
                                GenStep::Undo | GenStep::Redo => unreachable!(),
                            };

                            let before_snap = doc.snapshot();
                            let before_doc = doc.fork();
                            let pre_rev = doc.revision();
                            let pre_cursor = doc.history_cursor();
                            let pre_can_undo = doc.can_undo();
                            let pre_can_redo = doc.can_redo();
                            let pre_defs_len = doc.part_defs.len();
                            match doc.apply(cmd) {
                                Ok(change) if change.dirty.is_none() => {
                                    prop_assert_eq!(change.revision, pre_rev);
                                    prop_assert_eq!(doc.revision(), pre_rev);
                                    prop_assert_eq!(doc.history_cursor(), pre_cursor);
                                    prop_assert_eq!(doc.can_undo(), pre_can_undo);
                                    prop_assert_eq!(doc.can_redo(), pre_can_redo);
                                    prop_assert_eq!(doc.part_defs.len(), pre_defs_len);
                                    prop_assert_eq!(doc.snapshot(), before_snap);
                                    prop_assert_eq!(&doc, &before_doc);
                                    prop_assert!(
                                        change.added.is_empty()
                                            && change.removed.is_empty()
                                            && change.modified.is_empty()
                                    );
                                    prop_assert!(!change.nets_changed);
                                    assert_doc_consistent(&doc);
                                }
                                Ok(change) => {
                                    prop_assert_eq!(change.revision, pre_rev + 1);
                                    prop_assert_eq!(doc.revision(), pre_rev + 1);
                                    assert_doc_consistent(&doc);
                                    let after_doc = doc.fork();

                                    // INV4 / PINV7: apply(c) then undo() gives a document equal to original, IDs included.
                                    let undo_change = doc.undo();
                                    prop_assert!(undo_change.is_some());
                                    prop_assert_eq!(doc.revision(), pre_rev + 2);
                                    prop_assert!(doc.content_eq(&before_doc));
                                    prop_assert_eq!(
                                        &undo_change.as_ref().unwrap().modified,
                                        &change.modified
                                    );
                                    assert_doc_consistent(&doc);

                                    // INV4 / PINV7: undo() then redo() gives a document equal to after apply(c), IDs included.
                                    let redo_change = doc.redo();
                                    prop_assert!(redo_change.is_some());
                                    prop_assert_eq!(doc.revision(), pre_rev + 3);
                                    prop_assert!(doc.content_eq(&after_doc));
                                    prop_assert_eq!(
                                        &redo_change.as_ref().unwrap().modified,
                                        &change.modified
                                    );
                                    assert_doc_consistent(&doc);
                                }
                                Err(_) => {
                                    // PINV7: refused commands preserve revision, arena length, retained records and history.
                                    prop_assert_eq!(doc.revision(), pre_rev);
                                    prop_assert_eq!(doc.history_cursor(), pre_cursor);
                                    prop_assert_eq!(doc.can_undo(), pre_can_undo);
                                    prop_assert_eq!(doc.can_redo(), pre_can_redo);
                                    prop_assert_eq!(doc.part_defs.len(), pre_defs_len);
                                    prop_assert_eq!(doc.snapshot(), before_snap);
                                    prop_assert_eq!(&doc, &before_doc);
                                    assert_doc_consistent(&doc);
                                }
                            }
                        }
                    }
                }
            }
        }

    #[test]
    fn t7_2_add_label_on_wire_interior_splits_and_undoes_inv4_inv10_wd9() {
        let mut doc = Doc::new();
        let a = del_point(0, 0);
        let mid = del_point(2, 0);
        let b = del_point(4, 0);
        let add_wire = doc.apply(Command::AddWires(vec![del_wire(a, b)])).unwrap();
        let ItemId::Wire(orig_wire) = add_wire.added[0] else {
            panic!("expected WireId");
        };
        let pre_label = doc.fork();

        let change = doc
            .apply(Command::AddLabel(Label {
                at: mid,
                text: "CLK".into(),
            }))
            .unwrap();
        assert_doc_consistent(&doc);
        doc.assert_normal_form();
        assert!(change.nets_changed);
        let ItemId::Label(lbl_id) = change.added[0] else {
            panic!("first added item must remain the LabelId");
        };
        assert_eq!(doc.wires().count(), 2);
        let mut segs: Vec<Wire> = doc.wires().map(|(_, &w)| w).collect();
        segs.sort_by_key(|w| (w.a.x.min(w.b.x), w.a.x.max(w.b.x)));
        assert_eq!(segs, vec![del_wire(a, mid), del_wire(mid, b)]);
        assert!(doc.net_at(a).is_some());
        assert_eq!(doc.net_at(a), doc.net_at(mid));
        assert_eq!(doc.net_at(a), doc.net_at(b));

        // Undo restores the single pre-split wire with its exact ID (INV4).
        let after_label = doc.fork();
        doc.undo().unwrap();
        assert!(doc.content_eq(&pre_label));
        assert_doc_consistent(&doc);
        doc.assert_normal_form();
        assert_eq!(doc.wire(orig_wire), Some(&del_wire(a, b)));
        assert_eq!(doc.label(lbl_id), None);

        // Redo restores the label and exact split wire IDs (INV4).
        doc.redo().unwrap();
        assert!(doc.content_eq(&after_label));
        assert_doc_consistent(&doc);
        doc.assert_normal_form();
    }

    #[test]
    fn t7_2_add_label_crossing_splits_both_and_endpoints_do_not_split() {
        let mut doc = Doc::new();
        let h = del_wire(del_point(-2, 0), del_point(2, 0));
        let v = del_wire(del_point(0, -2), del_point(0, 2));
        doc.apply(Command::AddWires(vec![h, v])).unwrap();
        let before = doc.fork();

        doc.apply(Command::AddLabel(Label {
            at: del_point(0, 0),
            text: "X".into(),
        }))
        .unwrap();
        assert_doc_consistent(&doc);
        doc.assert_normal_form();
        assert_eq!(doc.wires().count(), 4);
        let net = doc.net_at(del_point(0, 0)).unwrap();
        for p in [
            del_point(-2, 0),
            del_point(2, 0),
            del_point(0, -2),
            del_point(0, 2),
        ] {
            assert_eq!(doc.net_at(p), Some(net));
        }

        let after_cross = doc.fork();
        doc.undo().unwrap();
        assert!(doc.content_eq(&before));
        doc.redo().unwrap();
        assert!(doc.content_eq(&after_cross));

        // Deleting the crossing label keeps the 4-way junction intact in normal form (`WINV3`).
        let cross_lbl = doc
            .labels()
            .find(|(_, l)| l.at == del_point(0, 0))
            .map(|(id, _)| ItemId::Label(id))
            .unwrap();
        follow_roundtrip(
            &mut doc,
            Command::Delete {
                items: vec![cross_lbl],
                with_wires: false,
            },
        )
        .unwrap();
        doc.assert_normal_form();
        assert_eq!(doc.wires().count(), 4);

        // Placing a label on an existing endpoint or empty space splits nothing.
        let before_end = doc.fork();
        let end_change = follow_roundtrip(
            &mut doc,
            Command::AddLabel(Label {
                at: del_point(2, 0),
                text: "Y".into(),
            }),
        )
        .unwrap();
        assert_eq!(end_change.removed, Vec::<ItemId>::new());
        assert_eq!(doc.wires().count(), 4);
        assert_ne!(before_end.revision(), doc.revision());

        // Out-of-bounds AddLabel fails atomically with zero mutation (INV4).
        let snap = doc.snapshot();
        let err = doc
            .apply(Command::AddLabel(Label {
                at: Pt {
                    x: SHEET_LIMIT_NM + 1,
                    y: 0,
                },
                text: "OOB".into(),
            }))
            .unwrap_err();
        assert_eq!(err, CommandError::OutOfBounds);
        assert_eq!(doc.snapshot(), snap);
    }

    #[test]
    fn t7_2_same_label_joins_unconnected_wires_and_delete_separates_inv10() {
        let mut doc = Doc::new();
        let w1_a = del_point(-4, 0);
        let w1_b = del_point(0, 0);
        let w2_a = del_point(4, 2);
        let w2_b = del_point(8, 2);
        doc.apply(Command::AddWires(vec![
            del_wire(w1_a, w1_b),
            del_wire(w2_a, w2_b),
        ]))
        .unwrap();
        assert_ne!(doc.net_at(w1_a), doc.net_at(w2_a));

        let l1 = doc
            .apply(Command::AddLabel(Label {
                at: del_point(-2, 0),
                text: "BUS".into(),
            }))
            .unwrap()
            .added[0];
        let l2 = doc
            .apply(Command::AddLabel(Label {
                at: del_point(6, 2),
                text: "BUS".into(),
            }))
            .unwrap()
            .added[0];
        assert_doc_consistent(&doc);
        doc.assert_normal_form();
        assert_eq!(doc.net_at(w1_a), doc.net_at(w2_a));
        assert_eq!(doc.wires().count(), 4);

        // SetText to another name separates them, and unchanged SetText is a no-op (INV4/INV5/INV10).
        let pre_noop_rev = doc.revision();
        let noop = doc
            .apply(Command::SetText {
                item: l2,
                field: TextField::Label,
                text: "BUS".into(),
            })
            .unwrap();
        assert!(noop.dirty.is_none());
        assert_eq!(doc.revision(), pre_noop_rev);

        follow_roundtrip(
            &mut doc,
            Command::SetText {
                item: l2,
                field: TextField::Label,
                text: "AUX".into(),
            },
        )
        .unwrap();
        assert_ne!(doc.net_at(w1_a), doc.net_at(w2_a));

        // Rename back to BUS joins them again, then deleting l1 separates them again (T7.2 Done-when).
        follow_roundtrip(
            &mut doc,
            Command::SetText {
                item: l2,
                field: TextField::Label,
                text: "BUS".into(),
            },
        )
        .unwrap();
        assert_eq!(doc.net_at(w1_a), doc.net_at(w2_a));

        follow_roundtrip(
            &mut doc,
            Command::Delete {
                items: vec![l1],
                with_wires: false,
            },
        )
        .unwrap();
        assert_ne!(doc.net_at(w1_a), doc.net_at(w2_a));
        assert_doc_consistent(&doc);
        doc.assert_normal_form();
        assert_eq!(doc.wires().count(), 3);

        // Two stacked labels on a wire body: deleting one preserves the split; deleting the second
        // merges the wire back into normal form (`WINV3`, `WD9`, `INV4`).
        let l3 = doc
            .apply(Command::AddLabel(Label {
                at: del_point(-2, 0),
                text: "S1".into(),
            }))
            .unwrap()
            .added[0];
        let l4 = doc
            .apply(Command::AddLabel(Label {
                at: del_point(-2, 0),
                text: "S2".into(),
            }))
            .unwrap()
            .added[0];
        assert_eq!(doc.wires().count(), 4);
        follow_roundtrip(
            &mut doc,
            Command::Delete {
                items: vec![l3],
                with_wires: false,
            },
        )
        .unwrap();
        doc.assert_normal_form();
        assert_eq!(doc.wires().count(), 4);
        follow_roundtrip(
            &mut doc,
            Command::Delete {
                items: vec![l4],
                with_wires: false,
            },
        )
        .unwrap();
        doc.assert_normal_form();
        assert_eq!(doc.wires().count(), 3);
    }

    proptest! {
        #![proptest_config(crate::proptest_config(64))]
        #[test]
        fn t7_2_add_label_wire_split_and_set_text_inv2_inv4_inv10(
            split_x in 1i32..=7,
            split2_x in 1i32..=7,
            use_same in any::<bool>(),
        ) {
            let mut doc = Doc::new();
            let a1 = del_point(0, 0);
            let b1 = del_point(8, 0);
            let a2 = del_point(0, 4);
            let b2 = del_point(8, 4);
            doc.apply(Command::AddWires(vec![del_wire(a1, b1), del_wire(a2, b2)]))
                .unwrap();

            let p1 = del_point(split_x, 0);
            let c1 = follow_roundtrip(
                &mut doc,
                Command::AddLabel(Label {
                    at: p1,
                    text: "N1".into(),
                }),
            )
            .unwrap();
            doc.assert_normal_form();
            let l1 = c1.added[0];

            let p2 = del_point(split2_x, 4);
            let c2 = follow_roundtrip(
                &mut doc,
                Command::AddLabel(Label {
                    at: p2,
                    text: if use_same { "N1" } else { "N2" }.into(),
                }),
            )
            .unwrap();
            doc.assert_normal_form();
            let l2 = c2.added[0];

            if use_same {
                prop_assert_eq!(doc.net_at(a1), doc.net_at(a2));
            } else {
                prop_assert_ne!(doc.net_at(a1), doc.net_at(a2));
            }

            follow_roundtrip(
                &mut doc,
                Command::SetText {
                    item: l2,
                    field: TextField::Label,
                    text: "N1".into(),
                },
            )
            .unwrap();
            prop_assert_eq!(doc.net_at(a1), doc.net_at(a2));

            follow_roundtrip(
                &mut doc,
                Command::Delete {
                    items: vec![l1],
                    with_wires: false,
                },
            )
            .unwrap();
            doc.assert_normal_form();
            prop_assert_ne!(doc.net_at(a1), doc.net_at(a2));
        }
    }

    // ---- P2.2 helpers and scenario tests -------------------------------------------------------

    fn p2_2_real(raw: &str, unit: Option<&str>) -> ParamValue {
        ParamValue::Real {
            raw: raw.into(),
            value: crate::parse_value(raw, unit).unwrap(),
        }
    }

    fn p2_2_f(v: f64) -> crate::FiniteF64 {
        crate::FiniteF64::new(v).unwrap()
    }

    fn p2_2_pin(number: &str, name: &str, role: crate::PinRole) -> crate::EmbeddedPin {
        crate::EmbeddedPin {
            number: number.into(),
            name: name.into(),
            role,
        }
    }

    fn p2_2_resistor_def(
        source_id: &str,
        default_raw: &str,
        local_pins: Vec<Pt>,
        local_bounds: Rect,
    ) -> EmbeddedPartDef {
        EmbeddedPartDef {
            source_id: source_id.into(),
            content_hash: None,
            name: "Resistor".into(),
            category: "Passives".into(),
            description: "Ideal linear two-terminal resistor".into(),
            designator_prefix: "R".into(),
            symbol: SymbolId(0),
            local_pins,
            local_bounds,
            pins: vec![
                p2_2_pin("1", "a", crate::PinRole::Passive),
                p2_2_pin("2", "b", crate::PinRole::Passive),
            ],
            params: vec![
                crate::EmbeddedParamSpec {
                    name: "resistance".into(),
                    label: "Resistance".into(),
                    kind: ParamKind::Real {
                        unit: Some("ohm".into()),
                        min: Some(p2_2_f(1e-6)),
                        max: Some(p2_2_f(1e12)),
                    },
                    default: p2_2_real(default_raw, Some("ohm")),
                    optional: false,
                },
                crate::EmbeddedParamSpec {
                    name: "tc1".into(),
                    label: "Linear tempco".into(),
                    kind: ParamKind::Real {
                        unit: Some("1/K".into()),
                        min: None,
                        max: None,
                    },
                    default: p2_2_real("0", Some("1/K")),
                    optional: true,
                },
            ],
            primary_param: Some("resistance".into()),
            sim: crate::EmbeddedSimBinding::Primitive {
                kind: crate::PrimitiveKind::Resistor,
                terminals: vec![0, 1],
            },
        }
    }

    fn p2_2_opamp_def() -> EmbeddedPartDef {
        EmbeddedPartDef {
            source_id: "omnia:opamp-generic".into(),
            content_hash: Some([0x22; 32]),
            name: "Op-amp (generic)".into(),
            category: "Op-Amps".into(),
            description: "Behavioural voltage-feedback operational amplifier".into(),
            designator_prefix: "U".into(),
            symbol: SymbolId(4),
            local_pins: vec![
                Pt { x: -20, y: -10 },
                Pt { x: -20, y: 10 },
                Pt { x: 0, y: -20 },
                Pt { x: 0, y: 20 },
                Pt { x: 20, y: 0 },
            ],
            local_bounds: rect(-20, -20, 20, 20),
            pins: vec![
                p2_2_pin("3", "in+", crate::PinRole::Input),
                p2_2_pin("2", "in-", crate::PinRole::Input),
                p2_2_pin("8", "v+", crate::PinRole::Power),
                p2_2_pin("4", "v-", crate::PinRole::Power),
                p2_2_pin("1", "out", crate::PinRole::Output),
            ],
            params: vec![],
            primary_param: None,
            sim: crate::EmbeddedSimBinding::Subckt {
                entry: "OPAMP_GENERIC".into(),
                terminals: vec![0, 1, 2, 3, 4],
                spice: ".subckt OPAMP_GENERIC inp inn vcc vee out\nR1 inp inn 1e6\n.ends OPAMP_GENERIC\n"
                    .into(),
                supply: Some(crate::SupplyDecl {
                    pos: 2,
                    neg: 3,
                    implicit: Some((p2_2_f(15.0), p2_2_f(-15.0))),
                }),
            },
        }
    }

    fn p2_2_hostile_def(local_pins: Vec<Pt>, local_bounds: Rect) -> EmbeddedPartDef {
        EmbeddedPartDef {
            source_id: "hostile:bad".into(),
            content_hash: None,
            name: "Bad".into(),
            category: "Test".into(),
            description: "".into(),
            designator_prefix: "D".into(),
            symbol: SymbolId(0),
            local_pins,
            local_bounds,
            pins: vec![
                p2_2_pin("1", "a", crate::PinRole::Passive),
                p2_2_pin("2", "b", crate::PinRole::Passive),
            ],
            params: vec![],
            primary_param: None,
            sim: crate::EmbeddedSimBinding::Model {
                spice_prefix: 'D',
                entry: "DBAD".into(),
                terminals: vec![0, 1],
                spice: ".include x.lib\n.model DBAD D(IS=1e-14)\n".into(),
                supply: None,
            },
        }
    }

    fn p2_2_place_resistor(
        doc: &mut Doc,
        at: Pt,
        des: &str,
        value: &str,
        def: PlaceDef,
        params: Params,
    ) -> Result<Change, CommandError> {
        doc.apply(Command::PlacePart {
            part: Part {
                symbol: SymbolId(0),
                at,
                orient: Orient::IDENTITY,
                designator: des.into(),
                value: value.into(),
            },
            local_pins: vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            local_bounds: rect(-10, -5, 10, 5),
            def,
            params,
        })
    }

    /// P2.2 Done-when: `PlacePart` with a valid initial override stores it and shows its text;
    /// invalid override or disagreeing `Part::value` is refused with the document unchanged.
    #[test]
    fn p2_2_place_part_initial_override_accept_and_refuse() {
        let mut doc = Doc::new();
        let def = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "10k",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));

        let mut valid_params = Params::new();
        valid_params.insert("resistance".into(), p2_2_real("4.7k", Some("ohm")));
        let c = p2_2_place_resistor(
            &mut doc,
            Pt::ZERO,
            "R1",
            "4.7k",
            PlaceDef::Embed(Arc::clone(&def)),
            valid_params.clone(),
        )
        .unwrap();
        let [ItemId::Part(r1)] = c.added[..] else {
            panic!("expected placed part");
        };
        assert!(c.modified.is_empty());
        assert_eq!(&*doc.part(r1).unwrap().value, "4.7k");
        assert_eq!(doc.part_params(r1), Some(&valid_params));
        assert_eq!(
            doc.resolved_param(r1, "resistance"),
            Some(&p2_2_real("4.7k", Some("ohm")))
        );

        let before_snap = doc.snapshot();
        let before_rev = doc.revision();
        let before_cursor = doc.history_cursor();

        // Value disagrees with initial override -> refused, doc unchanged.
        let err = p2_2_place_resistor(
            &mut doc,
            Pt { x: 40, y: 0 },
            "R2",
            "10k",
            PlaceDef::Embed(Arc::clone(&def)),
            valid_params,
        )
        .unwrap_err();
        assert_eq!(
            err,
            CommandError::InvalidInstance(InstanceError::Value {
                primary: "resistance".into()
            })
        );
        assert_eq!(doc.snapshot(), before_snap);
        assert_eq!(doc.revision(), before_rev);
        assert_eq!(doc.history_cursor(), before_cursor);

        // Out-of-bounds initial override -> refused, doc unchanged.
        let mut bad_params = Params::new();
        bad_params.insert("resistance".into(), p2_2_real("-5", Some("ohm")));
        let err = p2_2_place_resistor(
            &mut doc,
            Pt { x: 40, y: 0 },
            "R3",
            "-5",
            PlaceDef::Embed(Arc::clone(&def)),
            bad_params,
        )
        .unwrap_err();
        assert_eq!(
            err,
            CommandError::InvalidInstance(InstanceError::Param {
                name: "resistance".into(),
                fault: crate::ParamFault::BelowMin,
            })
        );
        assert_eq!(doc.snapshot(), before_snap);
        assert_eq!(doc.revision(), before_rev);
        assert_eq!(doc.history_cursor(), before_cursor);

        // Non-empty params on Unmodelled -> refused, doc unchanged.
        let mut unmodelled_params = Params::new();
        unmodelled_params.insert("resistance".into(), p2_2_real("4.7k", Some("ohm")));
        let err = p2_2_place_resistor(
            &mut doc,
            Pt { x: 40, y: 0 },
            "R4",
            "4.7k",
            PlaceDef::Unmodelled,
            unmodelled_params,
        )
        .unwrap_err();
        assert_eq!(
            err,
            CommandError::InvalidInstance(InstanceError::UndeclaredParam {
                name: "resistance".into()
            })
        );
        assert_eq!(doc.snapshot(), before_snap);
    }

    /// `PTC-place-dedup`, `PINV5`, `PINV6`: placing 50 resistors and 10 op-amps creates 2
    /// referenced definitions; primitive stores zero SPICE text; subckt embeds once.
    #[test]
    fn ptc_place_dedup_pinv5_pinv6() {
        let mut doc = Doc::new();
        let resistor = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "10k",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));
        let opamp = Arc::new(p2_2_opamp_def());

        for i in 0..50 {
            p2_2_place_resistor(
                &mut doc,
                Pt { x: i * 50, y: 0 },
                &format!("R{}", i + 1),
                "10k",
                PlaceDef::Embed(Arc::clone(&resistor)),
                Params::new(),
            )
            .unwrap();
        }
        for i in 0..10 {
            doc.apply(Command::PlacePart {
                part: Part {
                    symbol: SymbolId(4),
                    at: Pt { x: i * 100, y: 200 },
                    orient: Orient::IDENTITY,
                    designator: format!("U{}", i + 1).into(),
                    value: "".into(),
                },
                local_pins: opamp.local_pins.clone(),
                local_bounds: opamp.local_bounds,
                def: PlaceDef::Embed(Arc::clone(&opamp)),
                params: Params::new(),
            })
            .unwrap();
        }
        let defs: Vec<_> = doc.part_defs().collect();
        assert_eq!(defs.len(), 2, "PINV5: 50 resistors + 10 op-amps -> 2 defs");
        assert!(
            defs[0].1.sim.spice().is_none(),
            "PINV6: primitive stores no SPICE"
        );
        assert!(
            defs[1]
                .1
                .sim
                .spice()
                .is_some_and(|s| s.contains(".subckt OPAMP_GENERIC"))
        );
        assert_doc_consistent(&doc);
    }

    /// `PTC-param-sync` (`PD6`, `PINV7`, `XD7`): `SetParam` and `SetText(Value)` stay synced
    /// through apply, undo and redo, listing the part in `Change::modified` on every step.
    #[test]
    fn ptc_param_sync_and_noop() {
        let mut doc = Doc::new();
        let resistor = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "10k",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));
        let ItemId::Part(r1) = p2_2_place_resistor(
            &mut doc,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Embed(resistor),
            Params::new(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };

        // Validated no-op: resetting already-default param changes nothing.
        let pre_rev = doc.revision();
        let noop = doc
            .apply(Command::SetParam {
                part: r1,
                name: "resistance".into(),
                value: None,
            })
            .unwrap();
        assert_eq!(noop.dirty, None);
        assert!(noop.modified.is_empty());
        assert_eq!(doc.revision(), pre_rev);

        let c1 = doc
            .apply(Command::SetParam {
                part: r1,
                name: "resistance".into(),
                value: Some(p2_2_real("4.7k", Some("ohm"))),
            })
            .unwrap();
        assert_eq!(&*doc.part(r1).unwrap().value, "4.7k");
        assert_eq!(c1.modified, vec![r1]);
        assert!(c1.dirty.is_some());

        let c2 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: "2.2k".into(),
            })
            .unwrap();
        assert_eq!(&*doc.part(r1).unwrap().value, "2.2k");
        assert_eq!(
            doc.resolved_param(r1, "resistance"),
            Some(&p2_2_real("2.2k", Some("ohm")))
        );
        assert_eq!(c2.modified, vec![r1]);

        let u1 = doc.undo().unwrap();
        assert_eq!(&*doc.part(r1).unwrap().value, "4.7k");
        assert_eq!(u1.modified, vec![r1]);

        let u2 = doc.undo().unwrap();
        assert_eq!(&*doc.part(r1).unwrap().value, "10k");
        assert!(doc.part_params(r1).unwrap().is_empty());
        assert_eq!(u2.modified, vec![r1]);

        let rd1 = doc.redo().unwrap();
        assert_eq!(&*doc.part(r1).unwrap().value, "4.7k");
        assert_eq!(rd1.modified, vec![r1]);

        let rd2 = doc.redo().unwrap();
        assert_eq!(&*doc.part(r1).unwrap().value, "2.2k");
        assert_eq!(rd2.modified, vec![r1]);

        // Setting back to default via SetText removes override canonically (`PD6`).
        let c3 = doc
            .apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: "10k".into(),
            })
            .unwrap();
        assert_eq!(&*doc.part(r1).unwrap().value, "10k");
        assert!(doc.part_params(r1).unwrap().is_empty());
        assert_eq!(c3.modified, vec![r1]);
        assert_doc_consistent(&doc);
    }

    /// `PTC-param-refuse` (`PD6`, `PINV7`): below min, undeclared name and non-finite `1e999`
    /// are all refused with `CommandError::InvalidParam`, leaving the document unchanged.
    #[test]
    fn ptc_param_refuse() {
        let mut doc = Doc::new();
        let resistor = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "10k",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));
        let ItemId::Part(r1) = p2_2_place_resistor(
            &mut doc,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Embed(resistor),
            Params::new(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };

        let before = doc.fork();
        let before_snap = doc.snapshot();
        let before_cursor = doc.history_cursor();

        // Below min = 1e-6
        assert_eq!(
            doc.apply(Command::SetParam {
                part: r1,
                name: "resistance".into(),
                value: Some(p2_2_real("-5", Some("ohm"))),
            }),
            Err(CommandError::InvalidParam {
                part: r1,
                name: "resistance".into(),
            })
        );
        // Undeclared parameter name
        assert_eq!(
            doc.apply(Command::SetParam {
                part: r1,
                name: "bogus".into(),
                value: Some(p2_2_real("1", None)),
            }),
            Err(CommandError::InvalidParam {
                part: r1,
                name: "bogus".into(),
            })
        );
        // Non-finite parse `1e999` via SetParam (mismatched raw) and SetText(Value)
        assert_eq!(
            doc.apply(Command::SetParam {
                part: r1,
                name: "resistance".into(),
                value: Some(ParamValue::Real {
                    raw: "1e999".into(),
                    value: p2_2_f(1.0),
                }),
            }),
            Err(CommandError::InvalidParam {
                part: r1,
                name: "resistance".into(),
            })
        );
        assert_eq!(
            doc.apply(Command::SetText {
                item: ItemId::Part(r1),
                field: TextField::Value,
                text: "1e999".into(),
            }),
            Err(CommandError::InvalidParam {
                part: r1,
                name: "resistance".into(),
            })
        );
        assert_eq!(doc, before);
        assert_eq!(doc.snapshot(), before_snap);
        assert_eq!(doc.history_cursor(), before_cursor);
    }

    /// `PTC-param-silent` (`XD7`): editing a non-primary parameter leaves `Part::value`
    /// unchanged, advances revision, and reports the part in `Change::modified` on apply/undo/redo.
    #[test]
    fn ptc_param_silent() {
        let mut doc = Doc::new();
        let resistor = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "10k",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));
        let ItemId::Part(r1) = p2_2_place_resistor(
            &mut doc,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Embed(resistor),
            Params::new(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };

        let pre_rev = doc.revision();
        let c = doc
            .apply(Command::SetParam {
                part: r1,
                name: "tc1".into(),
                value: Some(p2_2_real("1e-3", Some("1/K"))),
            })
            .unwrap();
        assert_eq!(&*doc.part(r1).unwrap().value, "10k");
        assert_eq!(doc.revision(), pre_rev + 1);
        assert_eq!(c.modified, vec![r1]);
        assert!(c.dirty.is_some());
        assert!(!c.nets_changed);

        let u = doc.undo().unwrap();
        assert_eq!(u.modified, vec![r1]);
        assert!(doc.part_params(r1).unwrap().is_empty());

        let r = doc.redo().unwrap();
        assert_eq!(r.modified, vec![r1]);
        assert_eq!(
            doc.resolved_param(r1, "tc1"),
            Some(&p2_2_real("1e-3", Some("1/K")))
        );
    }

    /// `PTC-batch-intern-refused` (`PINV7`): a batch of `PlacePart { def: Embed(new) }` followed
    /// by an invalid `SetParam` rolls back arena length, records, parts, revision and history.
    #[test]
    fn ptc_batch_intern_refused() {
        let mut doc = Doc::new();
        let base_def = Arc::new(p2_2_resistor_def(
            "omnia:resistor-base",
            "10k",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));
        let ItemId::Part(r0) = p2_2_place_resistor(
            &mut doc,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Embed(base_def),
            Params::new(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };
        // Seed a non-empty redo stack to verify it survives a refused batch.
        doc.apply(Command::SetParam {
            part: r0,
            name: "tc1".into(),
            value: Some(p2_2_real("2e-3", Some("1/K"))),
        })
        .unwrap();
        doc.undo().unwrap();
        assert!(doc.can_redo());

        let before = doc.fork();
        let before_snap = doc.snapshot();
        let before_cursor = doc.history_cursor();
        let before_defs_len = doc.part_defs.len();

        let new_def = Arc::new(p2_2_resistor_def(
            "omnia:resistor-brand-new",
            "22k",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));
        let err = doc
            .apply(Command::Batch(vec![
                Command::PlacePart {
                    part: Part {
                        symbol: SymbolId(0),
                        at: Pt { x: 100, y: 0 },
                        orient: Orient::IDENTITY,
                        designator: "R2".into(),
                        value: "22k".into(),
                    },
                    local_pins: vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
                    local_bounds: rect(-10, -5, 10, 5),
                    def: PlaceDef::Embed(new_def),
                    params: Params::new(),
                },
                Command::SetParam {
                    part: r0,
                    name: "resistance".into(),
                    value: Some(p2_2_real("-5", Some("ohm"))),
                },
            ]))
            .unwrap_err();
        assert_eq!(
            err,
            CommandError::InvalidParam {
                part: r0,
                name: "resistance".into(),
            }
        );
        assert_eq!(doc, before);
        assert_eq!(doc.snapshot(), before_snap);
        assert_eq!(doc.part_defs.len(), before_defs_len);
        assert_eq!(doc.history_cursor(), before_cursor);
        assert!(doc.can_undo());
        assert!(doc.can_redo());
        assert_doc_consistent(&doc);
    }

    /// `PTC-pin-order` (`PD5`, `PINV11`): two definitions for the same 3-pin symbol differing
    /// only in source pin declaration order normalize to identical embedded pin tables and
    /// terminals; swapping terminals maps to swapped pin indices; a repeated pin is refused.
    #[test]
    fn ptc_pin_order_pinv11() {
        let local_pins = vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }, Pt { x: 0, y: -10 }];
        let local_bounds = rect(-10, -10, 10, 10);
        // Simulate normalizing two TOML declaration orders onto stored pin indices 0, 1, 2.
        let symbol_numbers = ["1", "2", "3"];
        let build_from_order = |decls: &[(&str, &str)], sim_pins: &[&str]| -> EmbeddedPartDef {
            let pins: Vec<_> = symbol_numbers
                .iter()
                .map(|&num| {
                    let (_, name) = decls.iter().find(|&&(n, _)| n == num).unwrap();
                    p2_2_pin(num, name, crate::PinRole::Passive)
                })
                .collect();
            let terminals: Vec<u16> = sim_pins
                .iter()
                .map(|&num| {
                    pins.iter()
                        .position(|p| &*p.number == num)
                        .expect("pin number exists") as u16
                })
                .collect();
            EmbeddedPartDef {
                source_id: "omnia:potentiometer".into(),
                content_hash: None,
                name: "Potentiometer".into(),
                category: "Passives".into(),
                description: "Three-terminal potentiometer".into(),
                designator_prefix: "RV".into(),
                symbol: SymbolId(1),
                local_pins: local_pins.clone(),
                local_bounds,
                pins,
                params: vec![],
                primary_param: None,
                sim: crate::EmbeddedSimBinding::Primitive {
                    kind: crate::PrimitiveKind::Potentiometer,
                    terminals,
                },
            }
        };

        let def_a = Arc::new(build_from_order(
            &[("1", "a"), ("2", "b"), ("3", "wiper")],
            &["1", "2", "3"],
        ));
        let def_b = Arc::new(build_from_order(
            &[("3", "wiper"), ("1", "a"), ("2", "b")],
            &["1", "2", "3"],
        ));
        let def_swapped = Arc::new(build_from_order(
            &[("1", "a"), ("2", "b"), ("3", "wiper")],
            &["2", "1", "3"],
        ));
        let def_repeated = Arc::new(build_from_order(
            &[("1", "a"), ("2", "b"), ("3", "wiper")],
            &["1", "1", "3"],
        ));

        let mut doc = Doc::new();
        let place_pot = |doc: &mut Doc, x: i32, des: &str, def: Arc<EmbeddedPartDef>| {
            doc.apply(Command::PlacePart {
                part: Part {
                    symbol: SymbolId(1),
                    at: Pt { x, y: 0 },
                    orient: Orient::IDENTITY,
                    designator: des.into(),
                    value: "".into(),
                },
                local_pins: local_pins.clone(),
                local_bounds,
                def: PlaceDef::Embed(def),
                params: Params::new(),
            })
        };

        let ItemId::Part(p_a) = place_pot(&mut doc, 0, "RV1", def_a).unwrap().added[0] else {
            unreachable!();
        };
        let ItemId::Part(p_b) = place_pot(&mut doc, 50, "RV2", def_b).unwrap().added[0] else {
            unreachable!();
        };
        let ItemId::Part(p_s) = place_pot(&mut doc, 100, "RV3", def_swapped).unwrap().added[0]
        else {
            unreachable!();
        };

        // First two deduplicate onto the exact same definition id with identical pins & terminals.
        let id_a = doc.part_def_id(p_a).unwrap();
        let id_b = doc.part_def_id(p_b).unwrap();
        let id_s = doc.part_def_id(p_s).unwrap();
        assert_eq!(id_a, id_b);
        assert_ne!(id_a, id_s);
        assert_eq!(doc.part_def(id_a).unwrap().sim.terminals(), &[0, 1, 2]);
        assert_eq!(doc.part_def(id_s).unwrap().sim.terminals(), &[1, 0, 2]);

        // Repeated pin in terminal list is refused (`PINV11`).
        let before = doc.snapshot();
        let err = place_pot(&mut doc, 150, "RV4", def_repeated).unwrap_err();
        assert_eq!(
            err,
            CommandError::InvalidDef(DefError::Terminal {
                terminal: 1,
                pin: 0,
            })
        );
        assert_eq!(doc.snapshot(), before);
    }

    /// Command half of `PTC-instance-refuse` (`PD8`, `PINV12`): `PlacePart { def: Existing(id) }`
    /// with two local pins swapped at equal count is refused with `InvalidInstance`; retained id
    /// is refused with `MissingDef`.
    #[test]
    fn ptc_instance_refuse_command_half() {
        let mut doc = Doc::new();
        let resistor = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "10k",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));
        let ItemId::Part(r1) = p2_2_place_resistor(
            &mut doc,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Embed(resistor),
            Params::new(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };
        let def_id = doc.part_def_id(r1).unwrap();
        let before = doc.fork();
        let before_snap = doc.snapshot();

        // Same pin count (2), swapped order -> refused with InvalidInstance(LocalPins).
        let err = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: SymbolId(0),
                    at: Pt { x: 40, y: 0 },
                    orient: Orient::IDENTITY,
                    designator: "R2".into(),
                    value: "10k".into(),
                },
                local_pins: vec![Pt { x: 10, y: 0 }, Pt { x: -10, y: 0 }],
                local_bounds: rect(-10, -5, 10, 5),
                def: PlaceDef::Existing(def_id),
                params: Params::new(),
            })
            .unwrap_err();
        assert_eq!(err, CommandError::InvalidInstance(InstanceError::LocalPins));
        assert_eq!(doc, before);
        assert_eq!(doc.snapshot(), before_snap);

        // Delete r1 so def_id becomes retained; Existing(def_id) must now be refused (`PD8`).
        doc.apply(Command::Delete {
            items: vec![ItemId::Part(r1)],
            with_wires: false,
        })
        .unwrap();
        let retained_snap = doc.snapshot();
        let err = p2_2_place_resistor(
            &mut doc,
            Pt { x: 40, y: 0 },
            "R3",
            "10k",
            PlaceDef::Existing(def_id),
            Params::new(),
        )
        .unwrap_err();
        assert_eq!(err, CommandError::MissingDef(def_id));
        assert_eq!(doc.snapshot(), retained_snap);
    }

    /// Command half of `PTC-hostile-embedded` (`PD10`, `PINV9`): `PlacePart { def: Embed(..) }`
    /// and `UpdatePartDef` with a deck containing `.include x.lib` are refused, doc unchanged.
    #[test]
    fn ptc_hostile_embedded_command_half() {
        let pins = vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }];
        let bounds = rect(-10, -5, 10, 5);
        let mut doc = Doc::new();
        let resistor = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "10k",
            pins.clone(),
            bounds,
        ));
        let ItemId::Part(r1) = p2_2_place_resistor(
            &mut doc,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Embed(resistor),
            Params::new(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };
        let def_id = doc.part_def_id(r1).unwrap();
        let hostile = Arc::new(p2_2_hostile_def(pins, bounds));

        let before = doc.fork();
        let before_snap = doc.snapshot();

        let err1 = p2_2_place_resistor(
            &mut doc,
            Pt { x: 50, y: 0 },
            "D1",
            "",
            PlaceDef::Embed(Arc::clone(&hostile)),
            Params::new(),
        )
        .unwrap_err();
        assert!(matches!(
            err1,
            CommandError::InvalidDef(DefError::Screen(crate::ScreenError::Include { .. }))
        ));
        assert_eq!(doc, before);
        assert_eq!(doc.snapshot(), before_snap);

        let err2 = doc
            .apply(Command::UpdatePartDef {
                from: def_id,
                to: hostile,
            })
            .unwrap_err();
        assert!(matches!(
            err2,
            CommandError::InvalidDef(DefError::Screen(crate::ScreenError::Include { .. }))
        ));
        assert_eq!(doc, before);
        assert_eq!(doc.snapshot(), before_snap);
    }

    /// `PTC-update-value` (`PD8`, `XD7`): `UpdatePartDef` refreshes `Part::value` from `to`'s
    /// resolved primary parameter in every case (new default, existing override, moved primary,
    /// override matching new default, and `primary_param: None`), and undo restores old text/def.
    #[test]
    fn ptc_update_value() {
        let pins = vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }];
        let bounds = rect(-10, -5, 10, 5);
        let mut doc = Doc::new();
        let def_10k = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "10k",
            pins.clone(),
            bounds,
        ));
        let def_22k = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "22k",
            pins.clone(),
            bounds,
        ));

        let ItemId::Part(r1) = p2_2_place_resistor(
            &mut doc,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Embed(Arc::clone(&def_10k)),
            Params::new(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };
        let mut r2_params = Params::new();
        r2_params.insert("resistance".into(), p2_2_real("4.7k", Some("ohm")));
        let ItemId::Part(r2) = p2_2_place_resistor(
            &mut doc,
            Pt { x: 50, y: 0 },
            "R2",
            "4.7k",
            PlaceDef::Embed(Arc::clone(&def_10k)),
            r2_params,
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };
        // A third resistor whose override matches `def_22k`'s new default (`22k`):
        // its override is pruned canonically (`PINV12`) and restored on undo.
        let mut r3_params = Params::new();
        r3_params.insert("resistance".into(), p2_2_real("22k", Some("ohm")));
        let ItemId::Part(r3) = p2_2_place_resistor(
            &mut doc,
            Pt { x: 100, y: 0 },
            "R3",
            "22k",
            PlaceDef::Embed(Arc::clone(&def_10k)),
            r3_params.clone(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };

        let def_id = doc.part_def_id(r1).unwrap();
        let before_update = doc.fork();
        let c = doc
            .apply(Command::UpdatePartDef {
                from: def_id,
                to: def_22k,
            })
            .unwrap();
        assert_eq!(c.modified, vec![r1, r2, r3]);
        assert_eq!(&*doc.part(r1).unwrap().value, "22k");
        assert_eq!(&*doc.part(r2).unwrap().value, "4.7k");
        assert_eq!(&*doc.part(r3).unwrap().value, "22k");
        assert!(doc.part_params(r3).unwrap().is_empty());
        assert_doc_consistent(&doc);

        let u = doc.undo().unwrap();
        assert_eq!(u.modified, vec![r1, r2, r3]);
        assert!(doc.content_eq(&before_update));
        assert_eq!(&*doc.part(r1).unwrap().value, "10k");
        assert_eq!(&*doc.part(r2).unwrap().value, "4.7k");
        assert_eq!(&*doc.part(r3).unwrap().value, "22k");
        assert_eq!(doc.part_params(r3), Some(&r3_params));

        // Second half: primary moves from parameter `a` to parameter `b` on a part that
        // already overrides `b`.
        let make_ab_def = |primary: &str| {
            Arc::new(EmbeddedPartDef {
                source_id: "omnia:ab".into(),
                content_hash: None,
                name: "AB".into(),
                category: "Test".into(),
                description: "".into(),
                designator_prefix: "X".into(),
                symbol: SymbolId(2),
                local_pins: pins.clone(),
                local_bounds: bounds,
                pins: vec![
                    p2_2_pin("1", "a", crate::PinRole::Passive),
                    p2_2_pin("2", "b", crate::PinRole::Passive),
                ],
                params: vec![
                    crate::EmbeddedParamSpec {
                        name: "a".into(),
                        label: "A".into(),
                        kind: ParamKind::Real {
                            unit: Some("ohm".into()),
                            min: None,
                            max: None,
                        },
                        default: p2_2_real("1k", Some("ohm")),
                        optional: false,
                    },
                    crate::EmbeddedParamSpec {
                        name: "b".into(),
                        label: "B".into(),
                        kind: ParamKind::Real {
                            unit: Some("ohm".into()),
                            min: None,
                            max: None,
                        },
                        default: p2_2_real("2k", Some("ohm")),
                        optional: false,
                    },
                ],
                primary_param: Some(primary.into()),
                sim: crate::EmbeddedSimBinding::None,
            })
        };

        let def_a = make_ab_def("a");
        let def_b = make_ab_def("b");
        let mut ab_params = Params::new();
        ab_params.insert("b".into(), p2_2_real("5.6k", Some("ohm")));
        let ItemId::Part(p_ab) = doc
            .apply(Command::PlacePart {
                part: Part {
                    symbol: SymbolId(2),
                    at: Pt { x: 200, y: 0 },
                    orient: Orient::IDENTITY,
                    designator: "X1".into(),
                    value: "1k".into(),
                },
                local_pins: pins,
                local_bounds: bounds,
                def: PlaceDef::Embed(def_a),
                params: ab_params,
            })
            .unwrap()
            .added[0]
        else {
            unreachable!();
        };
        let ab_def_id = doc.part_def_id(p_ab).unwrap();
        let before_ab = doc.fork();

        let c_ab = doc
            .apply(Command::UpdatePartDef {
                from: ab_def_id,
                to: def_b,
            })
            .unwrap();
        assert_eq!(c_ab.modified, vec![p_ab]);
        assert_eq!(&*doc.part(p_ab).unwrap().value, "5.6k");
        assert_doc_consistent(&doc);

        let u_ab = doc.undo().unwrap();
        assert_eq!(u_ab.modified, vec![p_ab]);
        assert_eq!(&*doc.part(p_ab).unwrap().value, "1k");
        assert!(doc.content_eq(&before_ab));
    }

    /// `UpdatePartDef` merging onto another already-referenced definition moves only `from`'s
    /// parts, and `undo` moves only those parts back without touching parts already on `to`.
    #[test]
    fn p2_2_update_part_def_interns_onto_existing_and_undoes_only_moved_parts() {
        let pins = vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }];
        let bounds = rect(-10, -5, 10, 5);
        let mut doc = Doc::new();
        let def_a = Arc::new(p2_2_resistor_def(
            "omnia:res-a",
            "10k",
            pins.clone(),
            bounds,
        ));
        let def_b = Arc::new(p2_2_resistor_def("omnia:res-b", "22k", pins, bounds));

        let ItemId::Part(ra) = p2_2_place_resistor(
            &mut doc,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Embed(def_a),
            Params::new(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };
        let ItemId::Part(rb) = p2_2_place_resistor(
            &mut doc,
            Pt { x: 50, y: 0 },
            "R2",
            "22k",
            PlaceDef::Embed(Arc::clone(&def_b)),
            Params::new(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };
        let id_a = doc.part_def_id(ra).unwrap();
        let id_b = doc.part_def_id(rb).unwrap();
        assert_ne!(id_a, id_b);
        let defs_len_before = doc.part_defs.len();

        let c = doc
            .apply(Command::UpdatePartDef {
                from: id_a,
                to: def_b,
            })
            .unwrap();
        assert_eq!(doc.part_defs.len(), defs_len_before, "must reuse id_b");
        assert_eq!(c.modified, vec![ra]);
        assert_eq!(doc.part_def_id(ra), Some(id_b));
        assert_eq!(doc.part_def_id(rb), Some(id_b));
        assert_eq!(&*doc.part(ra).unwrap().value, "22k");
        assert_doc_consistent(&doc);

        let u = doc.undo().unwrap();
        assert_eq!(u.modified, vec![ra]);
        assert_eq!(doc.part_def_id(ra), Some(id_a));
        assert_eq!(doc.part_def_id(rb), Some(id_b));
        assert_eq!(&*doc.part(ra).unwrap().value, "10k");
        assert_doc_consistent(&doc);
    }

    /// v3 half of `PTC-no-lossy-save` (`PD8`, `PINV4`): unmodelled documents, documents with
    /// `PlaceDef::Embed`, and documents with `SetParam` overrides all save as RON v3 and
    /// round-trip equal under `PartialEq` and byte-identically.
    #[test]
    fn ptc_no_lossy_save_v3_round_trip() {
        let assert_v3_pinv4 = |doc: &Doc| {
            let mut bytes = Vec::new();
            doc.save(&mut bytes).unwrap();
            assert!(std::str::from_utf8(&bytes).unwrap().contains("version: 3"));
            let reloaded = Doc::load(bytes.as_slice()).unwrap();
            assert_eq!(reloaded, *doc);
            let mut again = Vec::new();
            reloaded.save(&mut again).unwrap();
            assert_eq!(again, bytes);
        };

        // 1. Unmodelled doc saves as v3 and satisfies PINV4.
        let mut unmodelled = Doc::new();
        p2_2_place_resistor(
            &mut unmodelled,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Unmodelled,
            Params::new(),
        )
        .unwrap();
        assert_v3_pinv4(&unmodelled);

        // 2. Document with PlaceDef::Embed saves as v3 and satisfies PINV4.
        let mut embedded = Doc::new();
        let resistor = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "10k",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));
        let ItemId::Part(r1) = p2_2_place_resistor(
            &mut embedded,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Embed(resistor),
            Params::new(),
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };
        assert_v3_pinv4(&embedded);

        // 3. After SetParam, save writes v3 with the override intact and satisfies PINV4.
        embedded
            .apply(Command::SetParam {
                part: r1,
                name: "resistance".into(),
                value: Some(p2_2_real("4.7k", Some("ohm"))),
            })
            .unwrap();
        assert_v3_pinv4(&embedded);
    }

    #[test]
    fn winv1_follow_avoids_floating_labels_and_never_shorts_nets() {
        let mut doc = Doc::new();
        // Two separate nets wired to a two-pin part, plus two floating labels with the
        // same name sitting directly on the straight/L reroute paths.
        let moved = doc
            .apply(Command::PlacePart {
                part: make_part(del_point(0, 0), Orient::IDENTITY, "U1", ""),
                local_pins: vec![del_point(0, 0), del_point(0, 4)],
                local_bounds: rect(-1_270_000, -1_270_000, 1_270_000, 1_270_000),
                def: PlaceDef::Unmodelled,
                params: Params::new(),
            })
            .unwrap()
            .added[0];
        let far_a = del_part(&mut doc, del_point(8, 0));
        let far_b = del_part(&mut doc, del_point(8, 4));
        doc.apply(Command::AddWires(vec![
            del_wire(del_point(0, 0), del_point(8, 0)),
            del_wire(del_point(0, 4), del_point(8, 4)),
        ]))
        .unwrap();
        // Floating labels `"N"` placed on the straight horizontal paths between the moved
        // pins and their far anchors (after moving `U1` left by 4 grid units).
        doc.apply(Command::AddLabel(Label {
            at: del_point(-2, 0),
            text: "N".into(),
        }))
        .unwrap();
        doc.apply(Command::AddLabel(Label {
            at: del_point(-2, 4),
            text: "N".into(),
        }))
        .unwrap();
        let ItemId::Part(far_a_id) = far_a else {
            unreachable!();
        };
        let ItemId::Part(far_b_id) = far_b else {
            unreachable!();
        };
        assert_ne!(
            doc.net_at(doc.pins(far_a_id).unwrap()[0]),
            doc.net_at(doc.pins(far_b_id).unwrap()[0]),
        );

        follow_roundtrip(
            &mut doc,
            Command::Move {
                items: vec![moved],
                delta: del_point(-4, 0),
                follow: follow_policy(true),
            },
        )
        .unwrap();
        doc.assert_normal_form();
        assert_ne!(
            doc.net_at(doc.pins(far_a_id).unwrap()[0]),
            doc.net_at(doc.pins(far_b_id).unwrap()[0]),
            "WINV1: follow-routed runs must not capture floating labels and short unrelated nets"
        );
    }

    /// Covers `SetText(Value)` sync for `Int`, `Bool`, `Enum` and `Text` primary parameters,
    /// `UpdatePartDef` with `primary_param: None`, validated no-op `UpdatePartDef`, and
    /// `UpdatePartDef` refusals (missing/retained `from`, incompatible override/geometry).
    #[test]
    fn p2_2_set_text_all_kinds_and_update_part_def_edges() {
        let pins = vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }];
        let bounds = rect(-10, -5, 10, 5);
        let mk_def = |source_id: &str, kind: ParamKind, default: ParamValue| {
            Arc::new(EmbeddedPartDef {
                source_id: source_id.into(),
                content_hash: None,
                name: source_id.into(),
                category: "Test".into(),
                description: "".into(),
                designator_prefix: "X".into(),
                symbol: SymbolId(0),
                local_pins: pins.clone(),
                local_bounds: bounds,
                pins: vec![
                    p2_2_pin("1", "a", crate::PinRole::Passive),
                    p2_2_pin("2", "b", crate::PinRole::Passive),
                ],
                params: vec![crate::EmbeddedParamSpec {
                    name: "p".into(),
                    label: "P".into(),
                    kind,
                    default,
                    optional: false,
                }],
                primary_param: Some("p".into()),
                sim: crate::EmbeddedSimBinding::None,
            })
        };

        let mut doc = Doc::new();
        for (idx, (def, init, good_text, expected_val, bad_text)) in [
            (
                mk_def(
                    "test:int",
                    ParamKind::Int {
                        min: Some(1),
                        max: Some(10),
                    },
                    ParamValue::Int(5),
                ),
                "5",
                "8",
                ParamValue::Int(8),
                "99",
            ),
            (
                mk_def("test:bool", ParamKind::Bool, ParamValue::Bool(false)),
                "false",
                "true",
                ParamValue::Bool(true),
                "maybe",
            ),
            (
                mk_def(
                    "test:enum",
                    ParamKind::Enum(vec!["dc".into(), "sin".into()]),
                    ParamValue::Enum("dc".into()),
                ),
                "dc",
                "sin",
                ParamValue::Enum("sin".into()),
                "triangle",
            ),
            (
                mk_def("test:text", ParamKind::Text, ParamValue::Text("a".into())),
                "a",
                "hello",
                ParamValue::Text("hello".into()),
                &"x".repeat(crate::part_def::MAX_PARAM_STRING_BYTES + 1),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let ItemId::Part(pid) = p2_2_place_resistor(
                &mut doc,
                Pt {
                    x: (idx as i32) * 50,
                    y: 0,
                },
                &format!("X{}", idx + 1),
                init,
                PlaceDef::Embed(def),
                Params::new(),
            )
            .unwrap()
            .added[0] else {
                unreachable!();
            };
            assert_eq!(
                doc.apply(Command::SetText {
                    item: ItemId::Part(pid),
                    field: TextField::Value,
                    text: bad_text.into(),
                }),
                Err(CommandError::InvalidParam {
                    part: pid,
                    name: "p".into(),
                })
            );
            let c = doc
                .apply(Command::SetText {
                    item: ItemId::Part(pid),
                    field: TextField::Value,
                    text: good_text.into(),
                })
                .unwrap();
            assert_eq!(c.modified, vec![pid]);
            assert_eq!(doc.resolved_param(pid, "p"), Some(&expected_val));
            assert_eq!(&*doc.part(pid).unwrap().value, good_text);
        }

        // Validated no-op UpdatePartDef (`*from_def == *to`).
        let p0 = PartId(0);
        let d0 = doc.part_def_id(p0).unwrap();
        let d0_clone = Arc::new(doc.part_def(d0).unwrap().clone());
        let rev = doc.revision();
        let noop = doc
            .apply(Command::UpdatePartDef {
                from: d0,
                to: d0_clone,
            })
            .unwrap();
        assert_eq!(noop.dirty, None);
        assert!(noop.modified.is_empty());
        assert_eq!(doc.revision(), rev);

        // UpdatePartDef refused when `from` is missing.
        assert_eq!(
            doc.apply(Command::UpdatePartDef {
                from: PartDefId(999),
                to: Arc::new(p2_2_resistor_def("omnia:r", "10k", pins.clone(), bounds)),
            }),
            Err(CommandError::MissingDef(PartDefId(999)))
        );

        // UpdatePartDef refused when an existing override becomes undeclared (`InvalidInstance`).
        let mut without_p = doc.part_def(d0).unwrap().clone();
        without_p.params.clear();
        without_p.primary_param = None;
        let snap = doc.snapshot();
        assert_eq!(
            doc.apply(Command::UpdatePartDef {
                from: d0,
                to: Arc::new(without_p),
            }),
            Err(CommandError::InvalidInstance(
                InstanceError::UndeclaredParam { name: "p".into() }
            ))
        );
        assert_eq!(doc.snapshot(), snap);

        // UpdatePartDef onto a definition with `primary_param: None` preserves `Part::value`.
        let mut keep_p_no_primary = doc.part_def(d0).unwrap().clone();
        keep_p_no_primary.primary_param = None;
        let c = doc
            .apply(Command::UpdatePartDef {
                from: d0,
                to: Arc::new(keep_p_no_primary),
            })
            .unwrap();
        assert_eq!(c.modified, vec![p0]);
        assert_eq!(&*doc.part(p0).unwrap().value, "8");
        assert_doc_consistent(&doc);
    }

    // ---- SetPartDef (single-instance model/variant switch; PD8, PD10, INV1) ----

    /// Every live part satisfies `PINV12` against its own definition.
    fn set_part_def_assert_instances_valid(doc: &Doc) {
        for (id, part) in doc.parts() {
            let stored = doc.parts.get(id.0).unwrap();
            let def = doc.part_def(stored.def).unwrap();
            crate::part_def::validate_instance(
                def,
                part.symbol,
                &def.local_pins,
                stored.local_bounds,
                &part.value,
                &stored.params,
            )
            .unwrap_or_else(|err| panic!("PINV12 for {id:?}: {err}"));
        }
    }

    fn set_part_def_variant(
        source_id: &str,
        default_raw: &str,
        min_raw: Option<&str>,
        keep_tc1: bool,
    ) -> Arc<EmbeddedPartDef> {
        let mut def = p2_2_resistor_def(
            source_id,
            default_raw,
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        );
        if let Some(min_raw) = min_raw
            && let ParamKind::Real { min, .. } = &mut def.params[0].kind
        {
            *min = Some(crate::parse_value(min_raw, Some("ohm")).unwrap());
        }
        if !keep_tc1 {
            def.params.retain(|spec| &*spec.name != "tc1");
        }
        Arc::new(def)
    }

    fn set_part_def_place(
        doc: &mut Doc,
        x: i32,
        des: &str,
        value: &str,
        def: &Arc<EmbeddedPartDef>,
        params: Params,
    ) -> PartId {
        let ItemId::Part(id) = p2_2_place_resistor(
            doc,
            Pt { x, y: 0 },
            des,
            value,
            PlaceDef::Embed(Arc::clone(def)),
            params,
        )
        .unwrap()
        .added[0] else {
            unreachable!();
        };
        id
    }

    /// `SetPartDef` moves only the targeted part even when another part shares its
    /// definition (unlike `UpdatePartDef`), keeps compatible overrides, drops overrides whose
    /// spec disappeared, reports only the target in `modified`, and round-trips (INV1, PD8).
    #[test]
    fn set_part_def_changes_only_the_target_and_round_trips() {
        let mut doc = Doc::new();
        let def_a = set_part_def_variant("omnia:res-a", "10k", None, true);
        let def_b = set_part_def_variant("omnia:res-b", "22k", None, false);
        let mut r1_params = Params::new();
        r1_params.insert("resistance".into(), p2_2_real("4.7k", Some("ohm")));
        r1_params.insert("tc1".into(), p2_2_real("0.01", Some("1/K")));
        let r1 = set_part_def_place(&mut doc, 0, "R1", "4.7k", &def_a, r1_params);
        let r2 = set_part_def_place(&mut doc, 50, "R2", "10k", &def_a, Params::new());
        let id_a = doc.part_def_id(r1).unwrap();
        assert_eq!(
            doc.part_def_id(r2),
            Some(id_a),
            "both parts share one definition"
        );
        let before = doc.fork();
        let revision = doc.revision();

        let c = doc
            .apply(Command::SetPartDef {
                part: r1,
                to: Arc::clone(&def_b),
            })
            .unwrap();
        assert_eq!(c.modified, vec![r1]);
        assert!(c.edited_parts.is_empty(), "value 4.7k is unchanged");
        assert!(c.dirty.is_some());
        assert!(c.added.is_empty() && c.removed.is_empty());
        assert_eq!(doc.revision(), revision + 1);
        let id_b = doc.part_def_id(r1).unwrap();
        assert_ne!(id_b, id_a);
        assert_eq!(
            doc.part_def(id_b).unwrap().source_id.as_ref(),
            "omnia:res-b"
        );
        assert_eq!(doc.part_def_id(r2), Some(id_a), "R2 keeps its definition");
        let params = doc.part_params(r1).unwrap();
        assert_eq!(
            params.get("resistance"),
            Some(&p2_2_real("4.7k", Some("ohm")))
        );
        assert!(params.get("tc1").is_none(), "tc1 disappeared from `to`");
        assert_eq!(&*doc.part(r1).unwrap().value, "4.7k");
        assert_eq!(&*doc.part(r2).unwrap().value, "10k");
        set_part_def_assert_instances_valid(&doc);
        assert_doc_consistent(&doc);
        let after = doc.fork();

        let u = doc.undo().unwrap();
        assert_eq!(u.modified, vec![r1]);
        assert!(doc.content_eq(&before));
        assert_eq!(doc.part_def_id(r1), Some(id_a));
        let r = doc.redo().unwrap();
        assert_eq!(r.modified, vec![r1]);
        assert!(doc.content_eq(&after));

        // A part without overrides picks up `to`'s default as its value (PD8), reported in
        // `edited_parts` as well as `modified`.
        let c2 = doc
            .apply(Command::SetPartDef {
                part: r2,
                to: Arc::clone(&def_b),
            })
            .unwrap();
        assert_eq!(c2.modified, vec![r2]);
        assert_eq!(c2.edited_parts, vec![r2]);
        assert_eq!(&*doc.part(r2).unwrap().value, "22k");
        assert_eq!(
            doc.part_def_id(r2),
            doc.part_def_id(r1),
            "interned onto R1's def"
        );
        doc.undo().unwrap();
        assert_eq!(&*doc.part(r2).unwrap().value, "10k");
        assert!(doc.content_eq(&after));
        set_part_def_assert_instances_valid(&doc);
    }

    /// Overrides that fail `to`'s bounds or kind, or that equal `to`'s default, are dropped;
    /// the value follows `to`'s resolved primary parameter (PD6, PD8, PINV12).
    #[test]
    fn set_part_def_drops_incompatible_and_default_overrides() {
        let mut doc = Doc::new();
        let def_a = set_part_def_variant("omnia:res-a", "10k", None, true);
        let mut r1_params = Params::new();
        r1_params.insert("resistance".into(), p2_2_real("4.7k", Some("ohm")));
        r1_params.insert("tc1".into(), p2_2_real("0.01", Some("1/K")));
        let r1 = set_part_def_place(&mut doc, 0, "R1", "4.7k", &def_a, r1_params);

        // `resistance` now has a 10k minimum and `tc1` became an integer.
        let mut strict =
            (*set_part_def_variant("omnia:res-strict", "22k", Some("10k"), true)).clone();
        strict.params[1].kind = ParamKind::Int {
            min: None,
            max: None,
        };
        strict.params[1].default = ParamValue::Int(0);
        let c = doc
            .apply(Command::SetPartDef {
                part: r1,
                to: Arc::new(strict),
            })
            .unwrap();
        assert_eq!(c.modified, vec![r1]);
        assert_eq!(c.edited_parts, vec![r1]);
        assert!(doc.part_params(r1).unwrap().is_empty());
        assert_eq!(&*doc.part(r1).unwrap().value, "22k");
        set_part_def_assert_instances_valid(&doc);

        // An override equal to `to`'s default is dropped to stay canonical.
        let mut doc = Doc::new();
        let mut p = Params::new();
        p.insert("resistance".into(), p2_2_real("22k", Some("ohm")));
        let r = set_part_def_place(&mut doc, 0, "R1", "22k", &def_a, p);
        doc.apply(Command::SetPartDef {
            part: r,
            to: set_part_def_variant("omnia:res-b", "22k", None, true),
        })
        .unwrap();
        assert!(doc.part_params(r).unwrap().is_empty());
        assert_eq!(&*doc.part(r).unwrap().value, "22k");
        set_part_def_assert_instances_valid(&doc);
    }

    /// Refusals leave the document unchanged (INV1, PD10): an invalid definition, a definition
    /// for other geometry, and a missing part. Re-applying the current definition is a
    /// validated no-op with no dirty region and no revision bump.
    #[test]
    fn set_part_def_refusals_and_no_op_leave_doc_unchanged() {
        let mut doc = Doc::new();
        let def_a = set_part_def_variant("omnia:res-a", "10k", None, true);
        let r1 = set_part_def_place(&mut doc, 0, "R1", "10k", &def_a, Params::new());
        let before = doc.fork();
        let revision = doc.revision();
        let defs_len = doc.part_defs.len();
        let assert_unchanged = |doc: &Doc| {
            assert!(doc.content_eq(&before));
            assert_eq!(doc.revision(), revision);
            assert_eq!(doc.part_defs.len(), defs_len);
            assert!(!doc.can_redo());
        };

        let mut invalid = (*def_a).clone();
        invalid.source_id = "  ".into();
        assert!(matches!(
            doc.apply(Command::SetPartDef {
                part: r1,
                to: Arc::new(invalid),
            }),
            Err(CommandError::InvalidDef(_))
        ));
        assert_unchanged(&doc);

        let other_geometry = Arc::new(p2_2_resistor_def(
            "omnia:res-wide",
            "10k",
            vec![Pt { x: -20, y: 0 }, Pt { x: 20, y: 0 }],
            rect(-20, -5, 20, 5),
        ));
        assert!(matches!(
            doc.apply(Command::SetPartDef {
                part: r1,
                to: other_geometry,
            }),
            Err(CommandError::InvalidInstance(_))
        ));
        assert_unchanged(&doc);

        assert_eq!(
            doc.apply(Command::SetPartDef {
                part: PartId(99),
                to: Arc::clone(&def_a),
            }),
            Err(CommandError::MissingItem(ItemId::Part(PartId(99))))
        );
        assert_unchanged(&doc);

        let c = doc
            .apply(Command::SetPartDef {
                part: r1,
                to: Arc::new((*def_a).clone()),
            })
            .unwrap();
        assert!(c.dirty.is_none() && c.modified.is_empty() && c.edited_parts.is_empty());
        assert_unchanged(&doc);
    }

    proptest! {
        #![proptest_config(crate::proptest_config(64))]

        /// INV1/PD8/PINV12 property: any sequence of single-part definition switches and
        /// parameter edits keeps every instance valid, touches only the targeted part, and
        /// undoes back to the start and redoes back to the end exactly.
        #[test]
        fn set_part_def_sequences_keep_instances_valid_and_round_trip(
            steps in proptest::collection::vec((0usize..3, 0usize..4, 0usize..4), 1..24),
        ) {
            let variants = [
                set_part_def_variant("omnia:res-a", "10k", None, true),
                set_part_def_variant("omnia:res-b", "22k", None, false),
                set_part_def_variant("omnia:res-c", "47k", Some("10k"), true),
                set_part_def_variant("omnia:res-d", "1k", Some("1k"), false),
            ];
            let raws = ["4.7k", "15k", "100k", "1k"];
            let mut doc = Doc::new();
            let parts: Vec<PartId> = (0..3)
                .map(|i| set_part_def_place(&mut doc, i * 50, &format!("R{}", i + 1), "10k", &variants[0], Params::new()))
                .collect();
            let start = doc.fork();
            let mut applied = 0usize;
            for (pick, variant, raw) in steps {
                let part = parts[pick];
                let others: Vec<_> = parts
                    .iter()
                    .filter(|&&p| p != part)
                    .map(|&p| (p, doc.part_def_id(p), doc.part_params(p).cloned(), doc.part(p).cloned()))
                    .collect();
                let change = if raw == 3 {
                    doc.apply(Command::SetPartDef { part, to: Arc::clone(&variants[variant]) })
                } else {
                    doc.apply(Command::SetParam {
                        part,
                        name: "resistance".into(),
                        value: Some(p2_2_real(raws[raw], Some("ohm"))),
                    })
                };
                if let Ok(change) = change {
                    prop_assert!(change.modified.iter().all(|&p| p == part));
                    prop_assert!(change.edited_parts.iter().all(|&p| p == part));
                    if change.dirty.is_some() {
                        applied += 1;
                    }
                }
                for (p, def, params, value) in others {
                    prop_assert_eq!(doc.part_def_id(p), def);
                    prop_assert_eq!(doc.part_params(p).cloned(), params);
                    prop_assert_eq!(doc.part(p).cloned(), value);
                }
                set_part_def_assert_instances_valid(&doc);
            }
            let end = doc.fork();
            for _ in 0..applied {
                doc.undo().unwrap();
            }
            prop_assert!(doc.content_eq(&start));
            for _ in 0..applied {
                doc.redo().unwrap();
            }
            prop_assert!(doc.content_eq(&end));
            assert_doc_consistent(&doc);
        }
    }

    /// `PD6`: the stored value text stays the user's raw text; the display helper adds only a
    /// missing declared unit and never changes the document.
    #[test]
    fn p2_2_display_value_appends_the_declared_primary_unit() {
        let mut doc = Doc::new();
        let def = Arc::new(p2_2_resistor_def(
            "omnia:resistor",
            "10k",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));
        let change = p2_2_place_resistor(
            &mut doc,
            Pt::ZERO,
            "R1",
            "10k",
            PlaceDef::Embed(def),
            Params::new(),
        )
        .unwrap();
        let [ItemId::Part(r1)] = change.added[..] else {
            panic!("expected placed part");
        };
        assert_eq!(&*doc.part(r1).unwrap().value, "10k");
        assert_eq!(doc.part_value_unit(r1), Some("Ω"));
        assert_eq!(doc.part_value_display(r1).unwrap(), "10kΩ");

        let def = Arc::new(p2_2_resistor_def(
            "omnia:resistor-explicit",
            "10kΩ",
            vec![Pt { x: -10, y: 0 }, Pt { x: 10, y: 0 }],
            rect(-10, -5, 10, 5),
        ));
        let change = p2_2_place_resistor(
            &mut doc,
            Pt { x: 40, y: 0 },
            "R2",
            "10kΩ",
            PlaceDef::Embed(def),
            Params::new(),
        )
        .unwrap();
        let [ItemId::Part(r2)] = change.added[..] else {
            panic!("expected placed part");
        };
        assert_eq!(doc.part_value_unit(r2), None);
        assert_eq!(doc.part_value_display(r2).unwrap(), "10kΩ");
        assert_eq!(doc.part_value_display(PartId(999)), None);
    }
}
