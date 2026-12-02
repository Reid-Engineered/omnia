//! Spatial index (D3): a hand-written uniform grid of K12 cells over the K1 sheet.
//!
//! Every item is registered under its bounding rectangle in each cell that rectangle meets, so
//! a long wire sits in every cell it crosses. A query walks the cells under the area in order
//! and deduplicates with a per-item generation stamp: no set, no sort, no allocation beyond
//! growing `out`.
//!
//! The stamps live in [`Cell`]s so that [`SpatialIndex::query`] takes `&self`, as
//! `Doc::query` does in plan section 9. The index is therefore `Send` but not `Sync`: the UI
//! thread owns it with the document (D8); background jobs read a snapshot instead.

use std::{cell::Cell, sync::Arc};

use crate::{GRID_NM, GeomError, ItemId, Pt, Rect, SHEET_LIMIT_NM, WireId};

/// K12: the side of one index cell, 8 grid steps.
pub const INDEX_CELL_NM: i32 = 8 * GRID_NM;

/// Cells per axis: enough to cover `-SHEET_LIMIT_NM..=SHEET_LIMIT_NM`.
pub(crate) const CELLS_PER_AXIS: usize =
    (2 * SHEET_LIMIT_NM as i64 / INDEX_CELL_NM as i64) as usize + 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CellItem {
    item: ItemId,
    bounds: Rect,
}

#[derive(Debug, Default, Clone)]
struct Entry {
    bounds: Option<Rect>,
    stamp: Cell<u32>,
}

/// One table per item kind, indexed by the arena id (ids are dense and never reused, D2).
#[derive(Debug, Default, Clone)]
struct Entries(Vec<Entry>);

impl Entries {
    fn slot(&self, index: u32) -> Option<&Entry> {
        self.0.get(index as usize)
    }

    fn existing_mut(&mut self, index: u32) -> Option<&mut Entry> {
        self.0.get_mut(index as usize)
    }

    fn slot_mut(&mut self, index: u32) -> &mut Entry {
        let index = index as usize;
        if index >= self.0.len() {
            self.0.resize_with(index + 1, Entry::default);
        }
        &mut self.0[index]
    }
}

/// Uniform-grid spatial index of [`ItemId`]s by bounding rectangle (D3, K12).
#[derive(Debug, Clone)]
pub struct SpatialIndex {
    /// Row-major, `CELLS_PER_AXIS` squared; each occupied cell holds an `Arc`-shared list of
    /// items whose bounds meet it so `Doc::fork` clones cells copy-on-write without touching
    /// unedited cells, while single-owner edits mutate in place with zero allocations.
    cells: Vec<Option<Arc<Vec<CellItem>>>>,
    parts: Entries,
    wires: Entries,
    labels: Entries,
    len: usize,
    /// Stamp of the latest query. Item stamps never exceed it; 0 means "never visited".
    generation: Cell<u32>,
}

impl Default for SpatialIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl SpatialIndex {
    pub fn new() -> Self {
        Self {
            cells: vec![None; CELLS_PER_AXIS * CELLS_PER_AXIS],
            parts: Entries::default(),
            wires: Entries::default(),
            labels: Entries::default(),
            len: 0,
            generation: Cell::new(0),
        }
    }

    /// Number of items in the index.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The bounds `item` is registered under, if it is in the index.
    pub fn bounds(&self, item: ItemId) -> Option<Rect> {
        self.entry(item)?.bounds
    }

    /// Registers `item` under `bounds` in every cell they meet. If `item` is already present
    /// it is moved to the new bounds and the old ones are returned. Bounds outside K1 or
    /// inverted are rejected and leave the index unchanged.
    pub fn insert(&mut self, item: ItemId, bounds: Rect) -> Result<Option<Rect>, GeomError> {
        let bounds = Rect::new(bounds.min, bounds.max)?;
        let old = self.remove(item);
        let (x0, y0, x1, y1) = cell_span(bounds);
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                let cell = self.cells[cy * CELLS_PER_AXIS + cx]
                    .get_or_insert_with(|| Arc::new(Vec::new()));
                Arc::make_mut(cell).push(CellItem { item, bounds });
            }
        }
        let entry = self.entry_mut(item);
        entry.bounds = Some(bounds);
        self.len += 1;
        Ok(old)
    }

    /// Unregisters `item` from every cell it was in and returns its bounds.
    pub fn remove(&mut self, item: ItemId) -> Option<Rect> {
        let table = match item {
            ItemId::Part(_) => &mut self.parts,
            ItemId::Wire(_) => &mut self.wires,
            ItemId::Label(_) => &mut self.labels,
        };
        let bounds = table.existing_mut(item_index(item))?.bounds.take()?;
        let (x0, y0, x1, y1) = cell_span(bounds);
        for cy in y0..=y1 {
            for cx in x0..=x1 {
                let cell_arc = self.cells[cy * CELLS_PER_AXIS + cx]
                    .as_mut()
                    .expect("indexed item missing from a cell it spans");
                let cell = Arc::make_mut(cell_arc);
                let at = cell
                    .iter()
                    .position(|ci| ci.item == item)
                    .expect("indexed item missing from a cell it spans");
                cell.swap_remove(at);
            }
        }
        self.len -= 1;
        Some(bounds)
    }

    /// Replaces `out` with every item whose bounds meet `area`, edges and corners included
    /// (as [`Rect::intersects`]). Each item appears once; order is unspecified. Allocates
    /// nothing when `out` already has room for the result.
    pub fn query(&self, area: Rect, out: &mut Vec<ItemId>) {
        if area.min.x > area.max.x || area.min.y > area.max.y {
            out.clear();
            return;
        }
        self.query_with(area, out, |_, _| true);
    }

    /// Replaces `out` with every item whose indexed bounds intersect `area` (edges and corners
    /// included) and satisfy `predicate(item, bounds)`. `area` must be normalised (`min <= max`).
    /// Each item appears once; order is unspecified. Allocates nothing when `out` already has
    /// room for the result.
    pub(crate) fn query_filtered(
        &self,
        area: Rect,
        out: &mut Vec<ItemId>,
        predicate: impl FnMut(ItemId, Rect) -> bool,
    ) {
        self.query_with(area, out, predicate);
    }

    /// As [`SpatialIndex::query_filtered`], but leaves the visit stamps alone, so a reader
    /// that must not change the index at all (the follow planner, W2.1) can query it. An
    /// item registered in several cells is met once per cell; sorting `out` by kind, then
    /// id, removes the repeats. Allocates nothing when `out` has room for every visit.
    #[cfg(test)]
    pub(crate) fn query_filtered_unstamped(
        &self,
        area: Rect,
        out: &mut Vec<ItemId>,
        mut predicate: impl FnMut(ItemId, Rect) -> bool,
    ) {
        debug_assert!(area.min.x <= area.max.x && area.min.y <= area.max.y);
        out.clear();
        let (x0, y0, x1, y1) = cell_span(area);
        for cy in y0..=y1 {
            let row = &self.cells[cy * CELLS_PER_AXIS..][..CELLS_PER_AXIS];
            for cell in &row[x0..=x1] {
                let Some(cell) = cell else {
                    continue;
                };
                for &ci in cell.iter() {
                    if ci.bounds.intersects(area) && predicate(ci.item, ci.bounds) {
                        out.push(ci.item);
                    }
                }
            }
        }
        if x0 != x1 || y0 != y1 {
            out.sort_unstable_by_key(|&item| item_key(item));
            out.dedup();
        }
    }

    /// Streams every item (part, wire, or label) whose indexed bounds intersect `area`
    /// (normalised), without allocating or touching visit stamps (W2.1 purity).
    pub(crate) fn visit_all_unstamped(&self, area: Rect, mut on_item: impl FnMut(ItemId, Rect)) {
        debug_assert!(area.min.x <= area.max.x && area.min.y <= area.max.y);
        let (x0, y0, x1, y1) = cell_span(area);
        for cy in y0..=y1 {
            let row = &self.cells[cy * CELLS_PER_AXIS..][..CELLS_PER_AXIS];
            for cell in &row[x0..=x1] {
                let Some(cell) = cell else {
                    continue;
                };
                for &ci in cell.iter() {
                    if ci.bounds.intersects(area) {
                        on_item(ci.item, ci.bounds);
                    }
                }
            }
        }
    }

    /// Streams every part and wire whose indexed bounds intersect `area` (normalised),
    /// without allocating or touching visit stamps (W2.1 purity). An item spanning several
    /// cells under `area` is visited once per shared cell; for a 1D axis-aligned segment
    /// `area`, every perpendicular wire shares at most one cell with `area`.
    pub(crate) fn visit_parts_and_wires_unstamped(
        &self,
        area: Rect,
        mut on_item: impl FnMut(ItemId, Rect),
    ) {
        debug_assert!(area.min.x <= area.max.x && area.min.y <= area.max.y);
        let (x0, y0, x1, y1) = cell_span(area);
        for cy in y0..=y1 {
            let row = &self.cells[cy * CELLS_PER_AXIS..][..CELLS_PER_AXIS];
            for cell in &row[x0..=x1] {
                let Some(cell) = cell else {
                    continue;
                };
                for &ci in cell.iter() {
                    if ci.bounds.intersects(area) && !matches!(ci.item, ItemId::Label(_)) {
                        on_item(ci.item, ci.bounds);
                    }
                }
            }
        }
    }

    /// Streams every wire whose indexed bounds intersect `area` (normalised),
    /// without allocating or touching visit stamps (W2.1 purity).
    pub(crate) fn visit_wires_unstamped(&self, area: Rect, mut on_wire: impl FnMut(WireId, Rect)) {
        debug_assert!(area.min.x <= area.max.x && area.min.y <= area.max.y);
        let (x0, y0, x1, y1) = cell_span(area);
        for cy in y0..=y1 {
            let row = &self.cells[cy * CELLS_PER_AXIS..][..CELLS_PER_AXIS];
            for cell in &row[x0..=x1] {
                let Some(cell) = cell else {
                    continue;
                };
                for &ci in cell.iter() {
                    if let ItemId::Wire(id) = ci.item
                        && ci.bounds.intersects(area)
                    {
                        on_wire(id, ci.bounds);
                    }
                }
            }
        }
    }

    /// Number of K12 cells spanned by a normalised rectangle `area`.
    pub(crate) fn cell_count(area: Rect) -> usize {
        let (x0, y0, x1, y1) = cell_span(area);
        (x1 - x0 + 1).saturating_mul(y1 - y0 + 1)
    }

    fn query_with(
        &self,
        area: Rect,
        out: &mut Vec<ItemId>,
        mut matches: impl FnMut(ItemId, Rect) -> bool,
    ) {
        debug_assert!(area.min.x <= area.max.x && area.min.y <= area.max.y);
        out.clear();
        let generation = self.next_generation();
        let (x0, y0, x1, y1) = cell_span(area);
        for cy in y0..=y1 {
            let row = &self.cells[cy * CELLS_PER_AXIS..][..CELLS_PER_AXIS];
            for cell in &row[x0..=x1] {
                let Some(cell) = cell else {
                    continue;
                };
                for &ci in cell.iter() {
                    if !ci.bounds.intersects(area) {
                        continue;
                    }
                    let entry = self
                        .entry(ci.item)
                        .expect("cell lists an item with no entry");
                    if entry.stamp.get() == generation {
                        continue;
                    }
                    entry.stamp.set(generation);
                    if matches(ci.item, ci.bounds) {
                        out.push(ci.item);
                    }
                }
            }
        }
    }

    fn next_generation(&self) -> u32 {
        let next = self.generation.get().wrapping_add(1);
        let next = if next == 0 {
            // Wrapped after 2^32 queries: forget every stamp so none can equal a new one.
            for table in [&self.parts, &self.wires, &self.labels] {
                for entry in &table.0 {
                    entry.stamp.set(0);
                }
            }
            1
        } else {
            next
        };
        self.generation.set(next);
        next
    }

    fn entry(&self, item: ItemId) -> Option<&Entry> {
        match item {
            ItemId::Part(id) => self.parts.slot(id.0),
            ItemId::Wire(id) => self.wires.slot(id.0),
            ItemId::Label(id) => self.labels.slot(id.0),
        }
    }

    fn entry_mut(&mut self, item: ItemId) -> &mut Entry {
        match item {
            ItemId::Part(id) => self.parts.slot_mut(id.0),
            ItemId::Wire(id) => self.wires.slot_mut(id.0),
            ItemId::Label(id) => self.labels.slot_mut(id.0),
        }
    }

    #[cfg(test)]
    fn set_generation(&self, generation: u32) {
        self.generation.set(generation);
    }
}

#[cfg(test)]
fn item_key(item: ItemId) -> (u8, u32) {
    match item {
        ItemId::Part(id) => (0, id.0),
        ItemId::Wire(id) => (1, id.0),
        ItemId::Label(id) => (2, id.0),
    }
}

fn item_index(item: ItemId) -> u32 {
    match item {
        ItemId::Part(id) => id.0,
        ItemId::Wire(id) => id.0,
        ItemId::Label(id) => id.0,
    }
}

/// Column of `v`, clamped to the grid so an area reaching past K1 still walks valid cells.
pub(crate) fn cell_of(v: i32) -> usize {
    let offset = (i64::from(v) + i64::from(SHEET_LIMIT_NM)).clamp(0, 2 * i64::from(SHEET_LIMIT_NM));
    ((offset as u32) / (INDEX_CELL_NM as u32)) as usize
}

pub(crate) fn normalize_rect(r: Rect) -> Rect {
    Rect {
        min: Pt {
            x: r.min.x.min(r.max.x),
            y: r.min.y.min(r.max.y),
        },
        max: Pt {
            x: r.min.x.max(r.max.x),
            y: r.min.y.max(r.max.y),
        },
    }
}

/// Inclusive cell range `(x0, y0, x1, y1)` under `r` (`r.min <= r.max`).
fn cell_span(r: Rect) -> (usize, usize, usize, usize) {
    (
        cell_of(r.min.x),
        cell_of(r.min.y),
        cell_of(r.max.x),
        cell_of(r.max.y),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LabelId, PartId, WireId};
    use proptest::prelude::*;
    use std::collections::{BTreeMap, HashSet};

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::from_points(Pt { x: x0, y: y0 }, Pt { x: x1, y: y1 }).unwrap()
    }

    fn sorted(items: &[ItemId]) -> Vec<(u8, u32)> {
        let mut keys: Vec<_> = items.iter().map(|&i| key(i)).collect();
        keys.sort_unstable();
        keys
    }

    fn key(item: ItemId) -> (u8, u32) {
        match item {
            ItemId::Part(id) => (0, id.0),
            ItemId::Wire(id) => (1, id.0),
            ItemId::Label(id) => (2, id.0),
        }
    }

    fn brute(items: &BTreeMap<(u8, u32), (ItemId, Rect)>, area: Rect) -> Vec<(u8, u32)> {
        items
            .iter()
            .filter(|(_, (_, b))| b.intersects(area))
            .map(|(&k, _)| k)
            .collect()
    }

    #[test]
    fn grid_covers_the_sheet() {
        assert_eq!(INDEX_CELL_NM, 20_320_000);
        assert_eq!(cell_of(-SHEET_LIMIT_NM), 0);
        assert_eq!(cell_of(SHEET_LIMIT_NM), CELLS_PER_AXIS - 1);
        assert_eq!(cell_of(i32::MIN), 0);
        assert_eq!(cell_of(i32::MAX), CELLS_PER_AXIS - 1);
        assert_eq!(cell_of(-SHEET_LIMIT_NM + INDEX_CELL_NM - 1), 0);
        assert_eq!(cell_of(-SHEET_LIMIT_NM + INDEX_CELL_NM), 1);
    }

    #[test]
    fn long_wire_registered_in_every_cell_it_crosses() {
        let mut index = SpatialIndex::new();
        let wire = ItemId::Wire(WireId(7));
        let body = rect(-SHEET_LIMIT_NM, 0, SHEET_LIMIT_NM, 0);
        index.insert(wire, body).unwrap();
        let row = cell_of(0);
        for cx in 0..CELLS_PER_AXIS {
            assert_eq!(
                index.cells[row * CELLS_PER_AXIS + cx]
                    .as_deref()
                    .map(Vec::as_slice),
                Some(
                    [CellItem {
                        item: wire,
                        bounds: body
                    }]
                    .as_slice()
                ),
                "cell {cx}"
            );
        }
        let total: usize = index
            .cells
            .iter()
            .map(|c| c.as_ref().map_or(0, |v| v.len()))
            .sum();
        assert_eq!(total, CELLS_PER_AXIS);

        // Seen from many cells, reported once.
        let mut out = Vec::new();
        index.query(rect(-SHEET_LIMIT_NM, -5, SHEET_LIMIT_NM, 5), &mut out);
        assert_eq!(out, [wire]);
        // A small window far along the wire still finds it.
        index.query(rect(900_000_000, -1, 900_000_001, 1), &mut out);
        assert_eq!(out, [wire]);
        // Touching an edge counts; one nanometre off does not.
        index.query(rect(0, 1, 10, 10), &mut out);
        assert!(out.is_empty());
        index.query(rect(0, 0, 10, 10), &mut out);
        assert_eq!(out, [wire]);

        assert_eq!(index.remove(wire), Some(body));
        assert!(
            index
                .cells
                .iter()
                .all(|c| c.as_ref().is_none_or(|v| v.is_empty()))
        );
        assert!(index.is_empty());
        assert_eq!(index.remove(wire), None);
    }

    #[test]
    fn insert_moves_and_rejects_bad_bounds() {
        let mut index = SpatialIndex::new();
        let part = ItemId::Part(PartId(3));
        let a = rect(0, 0, 100, 100);
        let b = rect(500_000_000, 500_000_000, 500_000_100, 500_000_100);
        assert_eq!(index.insert(part, a), Ok(None));
        assert_eq!(index.insert(part, b), Ok(Some(a)));
        assert_eq!(index.len(), 1);
        assert_eq!(index.bounds(part), Some(b));
        let mut out = Vec::new();
        index.query(a, &mut out);
        assert!(out.is_empty());
        index.query(b, &mut out);
        assert_eq!(out, [part]);

        let inverted = Rect {
            min: Pt { x: 10, y: 0 },
            max: Pt { x: 0, y: 0 },
        };
        let outside = Rect {
            min: Pt::ZERO,
            max: Pt {
                x: SHEET_LIMIT_NM + 1,
                y: 0,
            },
        };
        let label = ItemId::Label(LabelId(0));
        assert!(index.insert(label, inverted).is_err());
        assert!(index.insert(part, outside).is_err());
        assert_eq!(index.bounds(part), Some(b));
        assert_eq!(index.bounds(label), None);
        assert_eq!(index.len(), 1);

        // An inverted query area finds nothing; one reaching past K1 is clamped.
        index.query(inverted, &mut out);
        assert!(out.is_empty());
        index.query(
            Rect {
                min: Pt {
                    x: i32::MIN,
                    y: i32::MIN,
                },
                max: Pt {
                    x: i32::MAX,
                    y: i32::MAX,
                },
            },
            &mut out,
        );
        assert_eq!(out, [part]);
    }

    #[test]
    fn generation_wrap_resets_stamps() {
        let mut index = SpatialIndex::new();
        let wire = ItemId::Wire(WireId(0));
        index.insert(wire, rect(0, 0, 50_000_000, 0)).unwrap();
        let mut out = Vec::new();
        index.set_generation(u32::MAX - 1);
        index.query(rect(0, 0, 1, 1), &mut out); // stamps u32::MAX
        assert_eq!(out, [wire]);
        index.query(rect(0, 0, 50_000_000, 1), &mut out); // wraps to 1
        assert_eq!(out, [wire]);
        assert_eq!(index.generation.get(), 1);
        index.query(rect(0, 0, 50_000_000, 1), &mut out);
        assert_eq!(out, [wire]);
    }

    #[derive(Debug, Clone)]
    enum Op {
        Insert(ItemId, Rect),
        Remove(ItemId),
        Query(Rect),
    }

    fn coord() -> impl Strategy<Value = i32> {
        -SHEET_LIMIT_NM..=SHEET_LIMIT_NM
    }

    /// A rectangle of any size anywhere on the sheet: points, cell-sized boxes and spans
    /// over the whole sheet all occur.
    fn any_rect() -> impl Strategy<Value = Rect> {
        let extent = prop_oneof![
            Just(0i64),
            0..=INDEX_CELL_NM as i64 * 2,
            0..=2 * SHEET_LIMIT_NM as i64,
        ];
        (coord(), coord(), extent.clone(), extent).prop_map(|(x, y, w, h)| {
            let x1 = (i64::from(x) + w).min(i64::from(SHEET_LIMIT_NM)) as i32;
            let y1 = (i64::from(y) + h).min(i64::from(SHEET_LIMIT_NM)) as i32;
            rect(x, y, x1, y1)
        })
    }

    /// An axis-aligned wire body of any length, from a point to the whole sheet.
    fn wire_rect() -> impl Strategy<Value = Rect> {
        (coord(), coord(), coord(), any::<bool>()).prop_map(|(x, y, end, horizontal)| {
            if horizontal {
                rect(x, y, end, y)
            } else {
                rect(x, y, x, end)
            }
        })
    }

    fn any_item() -> impl Strategy<Value = ItemId> {
        prop_oneof![
            (0u32..64).prop_map(|i| ItemId::Part(PartId(i))),
            (0u32..64).prop_map(|i| ItemId::Wire(WireId(i))),
            (0u32..64).prop_map(|i| ItemId::Label(LabelId(i))),
        ]
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            4 => (any_item(), prop_oneof![any_rect(), wire_rect()])
                .prop_map(|(i, r)| Op::Insert(i, r)),
            1 => any_item().prop_map(Op::Remove),
            3 => any_rect().prop_map(Op::Query),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        /// `query` equals a brute-force scan after any sequence of inserts, moves and removes.
        #[test]
        fn query_matches_brute_force(ops in prop::collection::vec(op(), 1..200)) {
            let mut index = SpatialIndex::new();
            let mut model: BTreeMap<(u8, u32), (ItemId, Rect)> = BTreeMap::new();
            let mut out = Vec::new();
            for op in ops {
                match op {
                    Op::Insert(item, bounds) => {
                        let old = index.insert(item, bounds).unwrap();
                        prop_assert_eq!(old, model.insert(key(item), (item, bounds)).map(|(_, b)| b));
                    }
                    Op::Remove(item) => {
                        prop_assert_eq!(index.remove(item), model.remove(&key(item)).map(|(_, b)| b));
                    }
                    Op::Query(area) => {
                        index.query(area, &mut out);
                        let unique: HashSet<_> = out.iter().map(|&i| key(i)).collect();
                        prop_assert_eq!(unique.len(), out.len(), "duplicate in query result");
                        prop_assert_eq!(sorted(&out), brute(&model, area));
                    }
                }
                prop_assert_eq!(index.len(), model.len());
            }
            // Every cell lists exactly the live items whose bounds meet it.
            let total: usize = index
                .cells
                .iter()
                .map(|c| c.as_ref().map_or(0, |v| v.len()))
                .sum();
            let expected: usize = model
                .values()
                .map(|(_, b)| {
                    let (x0, y0, x1, y1) = cell_span(*b);
                    (x1 - x0 + 1) * (y1 - y0 + 1)
                })
                .sum();
            prop_assert_eq!(total, expected);
        }

        /// `query_filtered` equals a brute-force scan over random inserts, moves, removes,
        /// degenerate/zero-area boxes, and item/bounds predicates.
        #[test]
        fn query_filtered_matches_brute_force(
            ops in prop::collection::vec(
                prop_oneof![
                    4 => (any_item(), prop_oneof![any_rect(), wire_rect()])
                        .prop_map(|(i, r)| (0u8, i, r)),
                    1 => any_item().prop_map(|i| (1u8, i, rect(0, 0, 0, 0))),
                    3 => raw_box().prop_map(|r| (2u8, ItemId::Part(PartId(0)), r)),
                ],
                1..200,
            )
        ) {
            let mut index = SpatialIndex::new();
            let mut model: BTreeMap<(u8, u32), (ItemId, Rect)> = BTreeMap::new();
            let mut out = Vec::new();
            let mut intersected = Vec::new();
            for (kind, item, bounds) in ops {
                match kind {
                    0 => {
                        let old = index.insert(item, bounds).unwrap();
                        prop_assert_eq!(old, model.insert(key(item), (item, bounds)).map(|(_, b)| b));
                    }
                    1 => {
                        prop_assert_eq!(index.remove(item), model.remove(&key(item)).map(|(_, b)| b));
                    }
                    _ => {
                        let norm = normalize_rect(bounds);
                        index.query_filtered(norm, &mut out, |item, b| {
                            assert!(b.intersects(norm), "predicate called for non-intersecting item");
                            norm.contains_rect(b) && !matches!(item, ItemId::Label(_))
                        });
                        let unique: HashSet<_> = out.iter().map(|&i| key(i)).collect();
                        prop_assert_eq!(unique.len(), out.len(), "duplicate in query_filtered result");
                        let expected = brute_filtered(&model, norm);
                        prop_assert_eq!(sorted(&out), expected.clone());

                        // Filtered items are always a subset of intersecting items.
                        index.query(norm, &mut intersected);
                        let inter_set: HashSet<_> = intersected.iter().map(|&i| key(i)).collect();
                        for k in &expected {
                            prop_assert!(inter_set.contains(k));
                        }
                    }
                }
            }
        }
    }

    proptest! {
        /// `query_filtered_unstamped` equals a brute-force scan, returns each item once, and
        /// leaves the index exactly as it was, stamps and generation included (W2.1, W2.2).
        #[test]
        fn query_filtered_unstamped_matches_brute_force_and_keeps_stamps(
            ops in prop::collection::vec(
                prop_oneof![
                    4 => (any_item(), prop_oneof![any_rect(), wire_rect()])
                        .prop_map(|(i, r)| (0u8, i, r)),
                    1 => any_item().prop_map(|i| (1u8, i, rect(0, 0, 0, 0))),
                    3 => raw_box().prop_map(|r| (2u8, ItemId::Part(PartId(0)), r)),
                ],
                1..200,
            )
        ) {
            let mut index = SpatialIndex::new();
            let mut model: BTreeMap<(u8, u32), (ItemId, Rect)> = BTreeMap::new();
            let mut out = Vec::new();
            for (kind, item, bounds) in ops {
                match kind {
                    0 => {
                        index.insert(item, bounds).unwrap();
                        model.insert(key(item), (item, bounds));
                    }
                    1 => {
                        index.remove(item);
                        model.remove(&key(item));
                    }
                    _ => {
                        let norm = normalize_rect(bounds);
                        let before = format!("{index:?}");
                        index.query_filtered_unstamped(norm, &mut out, |item, b| {
                            assert!(b.intersects(norm), "predicate called for non-intersecting item");
                            norm.contains_rect(b) && !matches!(item, ItemId::Label(_))
                        });
                        prop_assert_eq!(before, format!("{index:?}"), "the index changed");
                        let unique: HashSet<_> = out.iter().map(|&i| key(i)).collect();
                        prop_assert_eq!(unique.len(), out.len(), "duplicate in query result");
                        prop_assert_eq!(sorted(&out), brute_filtered(&model, norm));
                    }
                }
            }
        }
    }

    fn brute_filtered(items: &BTreeMap<(u8, u32), (ItemId, Rect)>, area: Rect) -> Vec<(u8, u32)> {
        items
            .iter()
            .filter(|(_, (item, b))| {
                b.intersects(area) && area.contains_rect(*b) && !matches!(item, ItemId::Label(_))
            })
            .map(|(&k, _)| k)
            .collect()
    }

    /// Raw query boxes including normalised, reverse-drawn, and degenerate zero-area boxes.
    fn raw_box() -> impl Strategy<Value = Rect> {
        prop_oneof![
            // Arbitrary two corners (any drag direction, including reverse).
            (coord(), coord(), coord(), coord()).prop_map(|(x0, y0, x1, y1)| Rect {
                min: Pt { x: x0, y: y0 },
                max: Pt { x: x1, y: y1 },
            }),
            // Zero-area point box.
            (coord(), coord()).prop_map(|(x, y)| Rect {
                min: Pt { x, y },
                max: Pt { x, y },
            }),
            // Zero-area 1D horizontal/vertical line box (possibly reversed).
            (coord(), coord(), coord(), any::<bool>()).prop_map(|(a, b, fixed, horiz)| {
                if horiz {
                    Rect {
                        min: Pt { x: a, y: fixed },
                        max: Pt { x: b, y: fixed },
                    }
                } else {
                    Rect {
                        min: Pt { x: fixed, y: a },
                        max: Pt { x: fixed, y: b },
                    }
                }
            }),
            // Local cell-sized box in any direction.
            (
                coord(),
                coord(),
                -INDEX_CELL_NM * 2..=INDEX_CELL_NM * 2,
                -INDEX_CELL_NM * 2..=INDEX_CELL_NM * 2,
            )
                .prop_map(|(x, y, dx, dy)| Rect {
                    min: Pt { x, y },
                    max: Pt {
                        x: (i64::from(x) + i64::from(dx))
                            .clamp(i64::from(-SHEET_LIMIT_NM), i64::from(SHEET_LIMIT_NM))
                            as i32,
                        y: (i64::from(y) + i64::from(dy))
                            .clamp(i64::from(-SHEET_LIMIT_NM), i64::from(SHEET_LIMIT_NM))
                            as i32,
                    },
                }),
        ]
    }

    #[test]
    fn query_filtered_edges_degenerate_and_pre_filter() {
        let mut index = SpatialIndex::new();
        let part_in = ItemId::Part(PartId(0));
        let part_edge = ItemId::Part(PartId(1));
        let wire_h = ItemId::Wire(WireId(0));
        let wire_v = ItemId::Wire(WireId(1));
        let wire_long = ItemId::Wire(WireId(2));
        let label_pt = ItemId::Label(LabelId(0));

        index.insert(part_in, rect(10, 10, 90, 90)).unwrap();
        index.insert(part_edge, rect(0, 0, 100, 100)).unwrap();
        index.insert(wire_h, rect(0, 0, 100, 0)).unwrap();
        index.insert(wire_v, rect(50, 0, 50, 50)).unwrap();
        index
            .insert(wire_long, rect(-SHEET_LIMIT_NM, 0, SHEET_LIMIT_NM, 0))
            .unwrap();
        index.insert(label_pt, rect(50, 0, 50, 0)).unwrap();

        let mut out = vec![part_in]; // pre-populated to ensure query_filtered clears `out`

        // Pre-filter ensures predicate only receives items whose bounds intersect `area`.
        let area = rect(0, 0, 100, 100);
        index.query_filtered(area, &mut out, |_, b| {
            assert!(b.intersects(area));
            area.contains_rect(b)
        });
        assert_eq!(
            sorted(&out),
            vec![
                key(part_in),
                key(part_edge),
                key(wire_h),
                key(wire_v),
                key(label_pt),
            ]
        );

        // Degenerate zero-area 1D horizontal box: includes collinear wire_h and label_pt.
        let line = rect(0, 0, 100, 0);
        index.query_filtered(line, &mut out, |_, b| line.contains_rect(b));
        assert_eq!(sorted(&out), vec![key(wire_h), key(label_pt)]);

        // Degenerate zero-area point box: includes only label_pt at (50, 0) when filtering by containment.
        let pt_box = rect(50, 0, 50, 0);
        index.query_filtered(pt_box, &mut out, |_, b| pt_box.contains_rect(b));
        assert_eq!(sorted(&out), vec![key(label_pt)]);

        // Strictly outside K1 returns nothing and never invokes predicate even though clamped
        // cell_span touches edge cells.
        index.query_filtered(
            Rect {
                min: Pt {
                    x: SHEET_LIMIT_NM + 1,
                    y: -10,
                },
                max: Pt {
                    x: SHEET_LIMIT_NM + 100,
                    y: 10,
                },
            },
            &mut out,
            |_, _| panic!("predicate must not run for non-intersecting items"),
        );
        assert!(out.is_empty());

        // Reaching past K1 still finds all items when predicate accepts all.
        index.query_filtered(
            Rect {
                min: Pt {
                    x: i32::MIN,
                    y: i32::MIN,
                },
                max: Pt {
                    x: i32::MAX,
                    y: i32::MAX,
                },
            },
            &mut out,
            |_, _| true,
        );
        assert_eq!(out.len(), 6);

        // Generation wrap resets stamps for query_filtered as well.
        index.set_generation(u32::MAX);
        index.query_filtered(pt_box, &mut out, |_, b| pt_box.contains_rect(b));
        assert_eq!(sorted(&out), vec![key(label_pt)]);
        assert_eq!(index.generation.get(), 1);
    }

    #[test]
    fn visit_parts_and_wires_unstamped_matches_and_keeps_stamps() {
        let mut index = SpatialIndex::new();
        let big = INDEX_CELL_NM;
        index
            .insert(ItemId::Part(PartId(0)), rect(0, 0, big * 2, big * 2))
            .unwrap();
        index
            .insert(ItemId::Wire(WireId(1)), rect(0, big / 2, big * 3, big / 2))
            .unwrap();
        index
            .insert(ItemId::Wire(WireId(2)), rect(big, -big, big, big * 2))
            .unwrap();
        index
            .insert(ItemId::Label(LabelId(3)), rect(big, big / 2, big, big / 2))
            .unwrap();

        let before = format!("{index:?}");
        let seg_h = rect(0, big / 2, big * 3, big / 2);
        let mut visited_parts = Vec::new();
        let mut visited_wires = Vec::new();
        index.visit_parts_and_wires_unstamped(seg_h, |item, _| match item {
            ItemId::Part(_) => visited_parts.push(item),
            ItemId::Wire(_) => visited_wires.push(item),
            ItemId::Label(_) => unreachable!(),
        });
        // Perpendicular WireId(2) spans multiple cells vertically, yet meets horizontal seg_h in one cell.
        assert_eq!(
            visited_wires
                .iter()
                .filter(|&&i| i == ItemId::Wire(WireId(2)))
                .count(),
            1
        );
        let mut got = visited_parts;
        got.extend(visited_wires);
        let mut got_keys = sorted(&got);
        got_keys.dedup();

        let mut want = Vec::new();
        index.query_filtered_unstamped(seg_h, &mut want, |item, _| {
            !matches!(item, ItemId::Label(_))
        });
        assert_eq!(got_keys, sorted(&want));
        assert_eq!(before, format!("{index:?}"));
    }
}
