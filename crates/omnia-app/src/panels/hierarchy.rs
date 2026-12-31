//! The Toolbox's Hierarchy tree (UD24, UK17): the open designs in tab order, the active one
//! expanding to "Sheet 1" (UQ3), then part categories, then parts with their values.
//!
//! Categories are the place strip's, in its order, so a part is listed where it is placed from;
//! a part whose symbol no category places goes under "Other", last. Categories start collapsed
//! (chosen). Parts read in natural designator order (R2 before R10), then by the value shown, then
//! by symbol name, then by lowest id, so the order never depends on how the document was built
//! (UINV18).
//!
//! The workspace feeds the pane only while it is on screen. [`PartTree`] is the sorted part
//! list; it is rebuilt when the document's parts changed and reused otherwise, and no paint reads
//! a `Doc`. The drawn rows are a second cached list of small keys, rebuilt when the parts, the
//! search or a chevron changes. Only the rows in view become elements (GPUI's `uniform_list`), and
//! what they show is read from the caches without allocating (UB5).
//!
//! Keyboard, pointer and accessibility behaviour is the Project tree's (`panels::project`): one
//! focus stop, a cursor row that stays in view, chevrons that only expand and collapse, and no
//! focus move on a press. Activating a part selects it on the sheet, which does not move.
//!
//! The search matches design names, designators and values. While it matches parts, only those
//! are listed, whatever the chevrons say; the chevrons' own state returns when it is cleared.

use super::{
    project::{
        ACTIVE_DOT, CHEVRON_SIZE, ROW_HEIGHT, ROW_ICON_SIZE, ROW_INDENT, SHEET_LABEL, SHORT_PANE,
        TREE_INSET, guides, leave_empty_tree, matches, normalize, render_empty, render_search,
        row_fill,
    },
    reveal::Reveal,
};
use crate::{
    chrome::toolbar::PLACE_CATEGORIES,
    fonts,
    parts::picker::{place_category, symbol_category},
    theme::{self, ThemeObserver},
    widgets::{
        button::no_pointer_focus,
        icon::Icon,
        text_field::{TextField, TextFieldEvent},
    },
};
use gpui::{
    AnyElement, App, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, IntoElement, KeyDownEvent, MouseButton, Pixels, Render, Role, ScrollStrategy,
    SharedString, Subscription, UniformListScrollHandle, Window, canvas, div, prelude::*, px,
    uniform_list,
};
use omnia_doc::{Doc, DocLineage, Part, PartDefId, PartId, SymbolId};
use omnia_symbols::SymbolLibrary;
use omnia_theme::Theme;
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

/// The category of parts no place-strip category places (UD24).
pub const OTHER_CATEGORY: &str = "Other";
const OTHER: usize = PLACE_CATEGORIES.len();

/// Compares designators the way people read them: runs of digits by value, the rest without
/// ASCII case. Texts that read the same (`R1`, `r01`) fall back to their bytes, so only equal
/// texts are equal.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let digits = |s: &[u8]| s.iter().take_while(|c| c.is_ascii_digit()).count();
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    loop {
        let (Some(&p), Some(&q)) = (x.first(), y.first()) else {
            return x.len().cmp(&y.len()).then_with(|| a.cmp(b));
        };
        if p.is_ascii_digit() && q.is_ascii_digit() {
            let (m, rest_x) = x.split_at(digits(x));
            let (n, rest_y) = y.split_at(digits(y));
            let (m, n) = (m.trim_zeros(), n.trim_zeros());
            // Without leading zeros the longer number is the larger one.
            let order = m.len().cmp(&n.len()).then_with(|| m.cmp(n));
            if order.is_ne() {
                return order;
            }
            (x, y) = (rest_x, rest_y);
        } else {
            let order = p.to_ascii_lowercase().cmp(&q.to_ascii_lowercase());
            if order.is_ne() {
                return order;
            }
            (x, y) = (&x[1..], &y[1..]);
        }
    }
}

trait TrimZeros {
    fn trim_zeros(&self) -> &Self;
}

impl TrimZeros for [u8] {
    fn trim_zeros(&self) -> &Self {
        &self[self.iter().take_while(|&&c| c == b'0').count()..]
    }
}

/// What the tree shows of one part, in id order: enough to tell whether a document change
/// touched the tree at all (a move or a wire does not).
#[derive(Clone, Debug, PartialEq, Eq)]
struct PartSource {
    id: PartId,
    symbol: SymbolId,
    def: Option<PartDefId>,
    designator: Arc<str>,
    value: Arc<str>,
}

impl PartSource {
    fn new(doc: &Doc, id: PartId, part: &Part) -> Self {
        Self {
            id,
            symbol: part.symbol,
            def: doc.part_def_id(id),
            designator: part.designator.clone(),
            value: part.value.clone(),
        }
    }

    fn shows(&self, doc: &Doc, id: PartId, part: &Part) -> bool {
        self.id == id
            && self.symbol == part.symbol
            && self.def == doc.part_def_id(id)
            && self.designator == part.designator
            && self.value == part.value
    }
}

/// One listed part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartEntry {
    pub id: PartId,
    /// The designator; for a part without one its value, else its symbol's name.
    pub label: SharedString,
    /// The value as the sheet shows it; `None` when empty or already the label.
    pub value: Option<SharedString>,
}

/// A category with parts in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CategoryEntry {
    /// Its place in [`PLACE_CATEGORIES`], or one past the end for "Other".
    pub index: usize,
    pub label: SharedString,
    pub count: SharedString,
    /// Its parts in [`PartTree::parts`].
    pub range: Range<usize>,
}

/// The parts of one document, grouped and sorted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartTree {
    source: Vec<PartSource>,
    parts: Vec<PartEntry>,
    categories: Vec<CategoryEntry>,
}

impl PartTree {
    /// Lists every part of `doc` once (UINV18).
    pub fn build(doc: &Doc, library: &SymbolLibrary) -> Self {
        let source: Vec<PartSource> = doc
            .parts()
            .map(|(id, part)| PartSource::new(doc, id, part))
            .collect();
        let mut symbols: BTreeMap<SymbolId, (usize, &'static str)> = BTreeMap::new();
        struct Sorted<'a> {
            category: usize,
            designator: &'a Arc<str>,
            /// The value as drawn: two parts with the same stored text can show different units.
            value: Cow<'a, str>,
            symbol: &'static str,
            id: PartId,
        }
        let mut order: Vec<Sorted> = source
            .iter()
            .map(|part| {
                let (category, symbol) = *symbols.entry(part.symbol).or_insert_with(|| {
                    library.try_get(part.symbol).map_or((OTHER, "Part"), |def| {
                        (place_category(def).unwrap_or(OTHER), symbol_category(def).1)
                    })
                });
                Sorted {
                    category,
                    designator: &part.designator,
                    value: doc.part_value_display(part.id).unwrap_or_default(),
                    symbol,
                    id: part.id,
                }
            })
            .collect();
        // Everything a row shows comes before the id, so parts that tie read the same.
        order.sort_by(|a, b| {
            a.category
                .cmp(&b.category)
                .then_with(|| natural_cmp(a.designator, b.designator))
                .then_with(|| natural_cmp(&a.value, &b.value))
                .then_with(|| a.symbol.cmp(b.symbol))
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut categories: Vec<CategoryEntry> = Vec::new();
        for (
            at,
            &Sorted {
                category: index, ..
            },
        ) in order.iter().enumerate()
        {
            match categories.last_mut() {
                Some(category) if category.index == index => category.range.end = at + 1,
                _ => categories.push(CategoryEntry {
                    index,
                    label: PLACE_CATEGORIES
                        .get(index)
                        .map_or(OTHER_CATEGORY, |category| category.label)
                        .into(),
                    count: SharedString::default(),
                    range: at..at + 1,
                }),
            }
        }
        for category in &mut categories {
            category.count = category.range.len().to_string().into();
        }
        let parts = order
            .into_iter()
            .map(|part| {
                let value = (!part.value.is_empty()).then(|| SharedString::from(part.value));
                if part.designator.is_empty() {
                    PartEntry {
                        id: part.id,
                        label: value.unwrap_or_else(|| part.symbol.into()),
                        value: None,
                    }
                } else {
                    PartEntry {
                        id: part.id,
                        label: part.designator.into(),
                        value,
                    }
                }
            })
            .collect();
        Self {
            source,
            parts,
            categories,
        }
    }

    /// Whether `doc` still has exactly the parts, names, values and symbols listed here.
    fn is_current(&self, doc: &Doc) -> bool {
        doc.part_count() == self.source.len()
            && self
                .source
                .iter()
                .zip(doc.parts())
                .all(|(seen, (id, part))| seen.shows(doc, id, part))
    }

    pub fn parts(&self) -> &[PartEntry] {
        &self.parts
    }

    /// The categories that have parts, in place-strip order.
    pub fn categories(&self) -> &[CategoryEntry] {
        &self.categories
    }
}

/// One open design as the tree lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignLine {
    /// The document's stable id (its entity id).
    pub id: u64,
    pub name: SharedString,
    /// Its part count; `None` while the document cannot supply it (loading, failed).
    pub count: Option<SharedString>,
}

/// The active document state a [`PartTree`] was read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SourceKey {
    lineage: DocLineage,
    revision: u64,
}

/// What the workspace feeds the tree.
#[derive(Clone, Debug, Default)]
pub struct HierarchyView {
    pub designs: Vec<DesignLine>,
    pub active: Option<usize>,
    /// The part selected on the active sheet, when it is the only selected item.
    pub selected: Option<PartId>,
    key: Option<SourceKey>,
    parts: Rc<PartTree>,
}

impl HierarchyView {
    /// The next view. `doc` is the active design's document once it is ready. This view's part
    /// list is kept when `doc` still has the same parts.
    pub fn next(
        &self,
        designs: Vec<DesignLine>,
        active: Option<usize>,
        doc: Option<&Doc>,
        selected: Option<PartId>,
        library: &SymbolLibrary,
    ) -> Self {
        let key = doc.map(|doc| SourceKey {
            lineage: doc.lineage(),
            revision: doc.revision(),
        });
        let parts = match doc {
            // Definition ids are local to a document, so only the same lineage can be compared.
            Some(doc)
                if self.key == key
                    || (self.key.is_some_and(|key| key.lineage == doc.lineage())
                        && self.parts.is_current(doc)) =>
            {
                self.parts.clone()
            }
            Some(doc) => Rc::new(PartTree::build(doc, library)),
            None => Rc::default(),
        };
        Self {
            designs,
            active,
            selected,
            key,
            parts,
        }
    }

    /// The active design's parts.
    pub fn parts(&self) -> &PartTree {
        &self.parts
    }

    fn active_id(&self) -> Option<u64> {
        self.active
            .and_then(|index| self.designs.get(index))
            .map(|design| design.id)
    }

    /// Fills `out` with the rows for `query` (trimmed and lower-cased) and the given chevrons.
    fn rows(&self, query: &str, chevrons: &Chevrons, out: &mut Vec<RowRef>) {
        out.clear();
        let hit = |part: &PartEntry| {
            matches(query, &part.label)
                || part
                    .value
                    .as_ref()
                    .is_some_and(|value| matches(query, value))
        };
        for (at, design) in self.designs.iter().enumerate() {
            let active = self.active == Some(at);
            let searched = active && !query.is_empty() && self.parts.parts.iter().any(hit);
            if !searched && !matches(query, &design.name) {
                continue;
            }
            let key = RowKey::Design(design.id);
            out.push(RowRef {
                key,
                at,
                expanded: active.then(|| searched || chevrons.expanded(key)),
                place: (0, 0),
            });
            if out.last().and_then(|row| row.expanded) != Some(true) {
                continue;
            }
            let key = RowKey::Sheet(design.id);
            let expanded = searched || chevrons.expanded(key);
            out.push(RowRef {
                key,
                at,
                expanded: (!self.parts.categories.is_empty()).then_some(expanded),
                place: (0, 0),
            });
            if !expanded {
                continue;
            }
            for (at, category) in self.parts.categories.iter().enumerate() {
                let key = RowKey::Category(design.id, category.index);
                let expanded = searched || chevrons.expanded(key);
                let parts = &self.parts.parts[category.range.clone()];
                if searched && !parts.iter().any(hit) {
                    continue;
                }
                out.push(RowRef {
                    key,
                    at,
                    expanded: Some(expanded),
                    place: (0, 0),
                });
                if expanded {
                    out.extend(
                        category
                            .range
                            .clone()
                            .zip(parts)
                            .filter(|(_, part)| !searched || hit(part))
                            .map(|(at, part)| RowRef {
                                key: RowKey::Part(design.id, part.id),
                                at,
                                expanded: None,
                                place: (0, 0),
                            }),
                    );
                }
            }
        }
        number_siblings(out);
    }
}

/// What a row is identified by; the chevrons and the cursor key on it. The number is the
/// design's document id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RowKey {
    Design(u64),
    Sheet(u64),
    /// A category, by its place in [`PLACE_CATEGORIES`].
    Category(u64, usize),
    Part(u64, PartId),
}

impl RowKey {
    const MAX_DEPTH: usize = 3;

    const fn depth(self) -> usize {
        match self {
            Self::Design(_) => 0,
            Self::Sheet(_) => 1,
            Self::Category(..) => 2,
            Self::Part(..) => 3,
        }
    }

    const fn design(self) -> u64 {
        match self {
            Self::Design(id) | Self::Sheet(id) | Self::Category(id, _) | Self::Part(id, _) => id,
        }
    }

    /// Whether the row is open until its chevron is used. A sheet can have thousands of parts,
    /// so its categories start closed.
    const fn starts_expanded(self) -> bool {
        !matches!(self, Self::Category(..))
    }

    fn element_id(self) -> ElementId {
        let (name, id) = match self {
            Self::Design(id) => ("hierarchy-design", id),
            Self::Sheet(id) => ("hierarchy-sheet", id),
            Self::Category(_, index) => ("hierarchy-category", index as u64),
            Self::Part(_, part) => ("hierarchy-part", u64::from(part.0)),
        };
        ElementId::NamedInteger(SharedString::new_static(name), id)
    }
}

/// The rows whose chevron is not where it starts.
#[derive(Default)]
struct Chevrons(BTreeSet<RowKey>);

impl Chevrons {
    fn expanded(&self, key: RowKey) -> bool {
        key.starts_expanded() != self.0.contains(&key)
    }

    /// Returns whether anything changed.
    fn set(&mut self, key: RowKey, expanded: bool) -> bool {
        if expanded == key.starts_expanded() {
            self.0.remove(&key)
        } else {
            self.0.insert(key)
        }
    }
}

/// A drawn row: its key and where its data is in the view.
#[derive(Clone, Copy, Debug)]
struct RowRef {
    key: RowKey,
    /// Index of the design, category or part.
    at: usize,
    expanded: Option<bool>,
    /// Its 1-based place among its siblings and their number: assistive technology sees only
    /// the rows in view.
    place: (usize, usize),
}

/// Numbers every row among its siblings.
fn number_siblings(rows: &mut [RowRef]) {
    for depth in 0..=RowKey::MAX_DEPTH {
        for siblings in rows.split_mut(|row| row.key.depth() < depth) {
            let size = siblings
                .iter()
                .filter(|row| row.key.depth() == depth)
                .count();
            let level = siblings.iter_mut().filter(|row| row.key.depth() == depth);
            for (n, row) in level.enumerate() {
                row.place = (n + 1, size);
            }
        }
    }
}

/// What one row shows. Made from the cached view without allocating.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: RowKey,
    pub label: SharedString,
    /// A sheet's or category's part count, or a part's value, drawn at the right.
    pub detail: Option<SharedString>,
    pub depth: usize,
    /// Its 1-based place among its siblings and their number.
    pub place: (usize, usize),
    /// `Some(expanded)` when the row has a chevron.
    pub expanded: Option<bool>,
    /// The active design's row (marked with the mint dot).
    pub active: bool,
    /// The selected part's row; "Sheet 1" while no single part is selected.
    pub selected: bool,
}

/// What the tree tells the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HierarchyEvent {
    /// Activate the design with this document id.
    Activate(u64),
    /// Select a part of the design with this document id (`Workspace::jump_to_part`).
    SelectPart { design: u64, part: PartId },
}

/// Marks our own work on the scrolling path for the allocation test (Q5's scope).
fn ours<T>(body: impl FnOnce() -> T) -> T {
    #[cfg(test)]
    return tests::counted(body);
    #[cfg(not(test))]
    body()
}

/// Excludes building GPUI elements from [`ours`].
fn gpui_elements<T>(body: impl FnOnce() -> T) -> T {
    #[cfg(test)]
    return crate::widgets::text_field::tests::without_paint_scope(body);
    #[cfg(not(test))]
    body()
}

/// A press waiting for its release: the row, and whether it was on the chevron.
type Press = Rc<Cell<Option<(RowKey, bool)>>>;

/// The Hierarchy pane view.
pub struct HierarchyPane {
    view: HierarchyView,
    search: Entity<TextField>,
    query: String,
    chevrons: Chevrons,
    rows: Vec<RowRef>,
    tree_focus: FocusHandle,
    /// The row the arrow keys last reached or a click last hit; see [`Self::cursor_index`].
    cursor: Option<RowKey>,
    scroll: UniformListScrollHandle,
    /// The focused cursor row last brought into view: its key, index and the list's height.
    shown: Rc<RefCell<Option<(RowKey, usize, Pixels)>>>,
    /// Scrolls a pane too short for a fixed search field to the search (`None`) or to the rows,
    /// when their cursor moves, whichever has focus.
    reveal: Reveal<Option<(RowKey, usize)>>,
    short: Rc<Cell<bool>>,
    pressed: Press,
    renders: u64,
    rows_built: usize,
    part_rebuilds: u64,
    theme_observer: ThemeObserver,
    _search_subscription: Subscription,
}

impl EventEmitter<HierarchyEvent> for HierarchyPane {}

impl HierarchyPane {
    pub fn new(cx: &mut Context<Self>) -> Self {
        const FIND: &str = "Find a part or design";
        let search = cx.new(|cx| TextField::new(FIND, FIND, cx).chromeless());
        let subscription =
            cx.subscribe(
                &search,
                |this, field, event: &TextFieldEvent, cx| match event {
                    TextFieldEvent::Changed => this.set_query(normalize(field.read(cx).text()), cx),
                    TextFieldEvent::Cancel => {
                        if !field.read(cx).text().is_empty() {
                            field.update(cx, |field, cx| field.set_text_in("", None, cx));
                            this.set_query(String::new(), cx);
                        }
                    }
                    TextFieldEvent::Submit => {}
                },
            );
        Self {
            view: HierarchyView::default(),
            search,
            query: String::new(),
            chevrons: Chevrons::default(),
            rows: Vec::new(),
            // The search field has index 0, so the tree follows it.
            tree_focus: cx.focus_handle().tab_index(1),
            cursor: None,
            scroll: UniformListScrollHandle::new(),
            shown: Rc::default(),
            reveal: Reveal::new(),
            short: Rc::default(),
            pressed: Rc::default(),
            renders: 0,
            rows_built: 0,
            part_rebuilds: 0,
            theme_observer: ThemeObserver::default(),
            _search_subscription: subscription,
        }
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// How many rows the last frame built, the one GPUI measures included.
    pub fn rows_built(&self) -> usize {
        self.rows_built
    }

    /// How many times the part list was rebuilt.
    pub fn part_rebuilds(&self) -> u64 {
        self.part_rebuilds
    }

    /// The cached view.
    pub fn view(&self) -> &HierarchyView {
        &self.view
    }

    /// The search field (a UINV12 stop).
    pub fn search_field(&self) -> &Entity<TextField> {
        &self.search
    }

    /// The search text, trimmed and lower-cased.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The tree's one focus handle (a UINV12 stop while it has rows, UD24).
    pub fn tree_focus(&self) -> &FocusHandle {
        &self.tree_focus
    }

    /// Whether GPUI focus is on the search field or the tree.
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.search.read(cx).focus_handle(cx).is_focused(window)
            || self.tree_focus.is_focused(window)
    }

    /// How many rows there are, in view or not.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// The row at display index `n`.
    pub fn row(&self, n: usize) -> Option<Row> {
        let RowRef {
            key,
            at,
            expanded,
            place,
        } = *self.rows.get(n)?;
        let mut row = Row {
            key,
            label: SharedString::default(),
            detail: None,
            depth: key.depth(),
            place,
            expanded,
            active: false,
            selected: false,
        };
        match key {
            RowKey::Design(_) => {
                row.label = self.view.designs[at].name.clone();
                row.active = self.view.active == Some(at);
            }
            RowKey::Sheet(_) => {
                row.label = SharedString::new_static(SHEET_LABEL);
                row.detail = self.view.designs[at].count.clone();
                row.selected = self.view.selected.is_none();
            }
            RowKey::Category(..) => {
                let category = &self.view.parts.categories[at];
                row.label = category.label.clone();
                row.detail = Some(category.count.clone());
            }
            RowKey::Part(_, id) => {
                let part = &self.view.parts.parts[at];
                row.label = part.label.clone();
                row.detail = part.value.clone();
                row.selected = self.view.selected == Some(id);
            }
        }
        Some(row)
    }

    /// Every row in display order, in view or not (tests; drawing takes one at a time).
    pub fn visible_rows(&self) -> Vec<Row> {
        (0..self.rows.len()).filter_map(|n| self.row(n)).collect()
    }

    /// The display index of the row the keyboard acts on: the cursor's row while it is listed,
    /// else the selected row or the nearest row above it that is, else the first.
    pub fn cursor_index(&self) -> Option<usize> {
        let find = |key: RowKey| self.rows.iter().position(|row| row.key == key);
        self.cursor
            .and_then(find)
            .or_else(|| {
                let design = self.view.active_id()?;
                self.view
                    .selected
                    .and_then(|part| {
                        find(RowKey::Part(design, part)).or_else(|| {
                            let parts = &self.view.parts;
                            let at = parts.parts.iter().position(|entry| entry.id == part)?;
                            let category = parts
                                .categories
                                .iter()
                                .find(|category| category.range.contains(&at))?;
                            find(RowKey::Category(design, category.index))
                        })
                    })
                    .or_else(|| find(RowKey::Sheet(design)))
                    .or_else(|| find(RowKey::Design(design)))
            })
            .or((!self.rows.is_empty()).then_some(0))
    }

    fn rebuild_rows(&mut self) {
        self.view.rows(&self.query, &self.chevrons, &mut self.rows);
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.query != query {
            self.query = query;
            self.rebuild_rows();
            cx.notify();
        }
    }

    /// Replaces the cached view; repaints only when something shown changed. The design that
    /// just became active expands by itself.
    pub fn set_view(&mut self, view: HierarchyView, cx: &mut Context<Self>) {
        let new_parts = !Rc::ptr_eq(&self.view.parts, &view.parts);
        self.part_rebuilds += u64::from(new_parts && view.key.is_some());
        let activated = self.view.active_id() != view.active_id();
        let new_rows =
            new_parts || self.view.active != view.active || self.view.designs != view.designs;
        let changed = new_rows || self.view.selected != view.selected;
        self.view = view;
        if activated && let Some(id) = self.view.active_id() {
            // The cursor follows the newly active design, unless it is already on its row.
            if self.cursor != Some(RowKey::Design(id)) {
                self.cursor = None;
            }
            self.chevrons.set(RowKey::Design(id), true);
        }
        if new_rows {
            let designs = &self.view.designs;
            self.chevrons
                .0
                .retain(|key| designs.iter().any(|design| design.id == key.design()));
            self.rebuild_rows();
        }
        if changed {
            cx.notify();
        }
    }

    fn set_cursor(&mut self, key: RowKey, cx: &mut Context<Self>) {
        if self.cursor != Some(key) {
            self.cursor = Some(key);
            cx.notify();
        }
    }

    /// Expands or collapses a row; only rows with a chevron change. A cursor on a row that a
    /// collapse hides moves to the collapsed row.
    pub fn set_expanded(&mut self, key: RowKey, expanded: bool, cx: &mut Context<Self>) {
        if !self
            .rows
            .iter()
            .any(|row| row.key == key && row.expanded.is_some())
        {
            return;
        }
        let cursor = self.cursor_index().map(|at| self.rows[at].key);
        if self.chevrons.set(key, expanded) {
            self.rebuild_rows();
            if let Some(cursor) = cursor
                && !self.rows.iter().any(|row| row.key == cursor)
            {
                self.cursor = Some(key);
            }
            cx.notify();
        }
    }

    fn toggle(&mut self, key: RowKey, cx: &mut Context<Self>) {
        let expanded = self.chevrons.expanded(key);
        self.set_expanded(key, !expanded, cx);
    }

    /// Activates a row (Enter, Space, or a press and release on it): a design or its sheet
    /// activates the design, a category expands or collapses, a part is selected on the sheet.
    pub fn activate_row(&mut self, key: RowKey, cx: &mut Context<Self>) {
        self.set_cursor(key, cx);
        match key {
            RowKey::Design(id) | RowKey::Sheet(id) => cx.emit(HierarchyEvent::Activate(id)),
            RowKey::Category(..) => self.toggle(key, cx),
            RowKey::Part(design, part) => cx.emit(HierarchyEvent::SelectPart { design, part }),
        }
    }

    fn on_tree_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let Some(at) = self.cursor_index() else {
            return false;
        };
        let row = self.rows[at].key;
        match event.keystroke.key.as_str() {
            "up" => self.set_cursor(self.rows[at.saturating_sub(1)].key, cx),
            "down" => self.set_cursor(self.rows[(at + 1).min(self.rows.len() - 1)].key, cx),
            "left" if !event.is_held => self.set_expanded(row, false, cx),
            "right" if !event.is_held => self.set_expanded(row, true, cx),
            "enter" | "space" if !event.is_held => self.activate_row(row, cx),
            _ => return false,
        }
        // The cursor is brought back into view even when the key left it where it was.
        self.shown.replace(None);
        self.reveal.reset();
        cx.notify();
        true
    }

    /// Builds the rows of `range`; GPUI asks for the ones in view.
    fn render_rows(
        &mut self,
        range: Range<usize>,
        cursor: Option<usize>,
        ring: bool,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.rows_built += range.len();
        ours(|| {
            // One allocation of the exact size: `uniform_list` takes the rows as a `Vec`.
            range
                .map(|n| match self.row(n) {
                    Some(row) => {
                        let at_cursor = cursor == Some(n);
                        gpui_elements(|| {
                            self.render_row(n, row, (at_cursor, at_cursor && ring), active, cx)
                        })
                    }
                    // Not reached: the range ends at the row count this frame was built for.
                    None => gpui_elements(|| div().into_any_element()),
                })
                .collect()
        })
    }

    fn render_row(
        &self,
        n: usize,
        row: Row,
        (cursor, ring): (bool, bool),
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const GROUP: SharedString = SharedString::new_static("hierarchy-row");
        let key = row.key;
        let detail = row.detail.clone();
        let selector = move || match key {
            RowKey::Design(_) => format!("hierarchy-design-{n}"),
            RowKey::Sheet(_) => "hierarchy-sheet".to_owned(),
            RowKey::Category(..) => format!("hierarchy-category-{n}"),
            RowKey::Part(..) => format!("hierarchy-part-{n}"),
        };
        let icon = match key {
            RowKey::Design(_) => Some("file"),
            RowKey::Sheet(_) => Some("components"),
            RowKey::Category(..) | RowKey::Part(..) => None,
        };
        // A press and its release must be on the same target, as `widgets::button::activation`
        // has it; one shared cell serves every row.
        let press = |chevron: bool| {
            let pressed = self.pressed.clone();
            move |_: &gpui::MouseDownEvent, _: &mut Window, _: &mut App| {
                pressed.set(Some((key, chevron)));
            }
        };
        let release = |chevron: bool| {
            cx.listener(move |pane, _: &gpui::MouseUpEvent, _, cx| {
                if pane.pressed.take() != Some((key, chevron)) {
                    return;
                }
                if chevron {
                    pane.toggle(key, cx);
                } else {
                    pane.activate_row(key, cx);
                }
            })
        };

        let chevron = div().flex_none().w(px(ROW_INDENT)).h_full().when_some(
            row.expanded,
            |slot, expanded| {
                slot.child(
                    div()
                        .id("chevron")
                        .debug_selector(move || format!("hierarchy-chevron-{n}"))
                        .role(Role::Button)
                        .aria_label(row.label.clone())
                        .aria_expanded(expanded)
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, press(true))
                        .on_mouse_up(MouseButton::Left, release(true))
                        .child(
                            Icon::new(SharedString::new_static(if expanded {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            }))
                            .size(px(CHEVRON_SIZE)),
                        ),
                )
            },
        );
        let label = div()
            .id("label")
            .flex_1()
            .min_w_0()
            .h_full()
            .pl(px(2.0))
            .pr(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, press(false))
            .on_mouse_up(MouseButton::Left, release(false))
            .when_some(icon, |label, icon| {
                label.child(Icon::new(SharedString::new_static(icon)).size(px(ROW_ICON_SIZE)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(fonts::UI)
                    .font_weight(if row.active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_size(px(12.5))
                    .text_color(theme::color(active.text_primary))
                    .child(row.label.clone()),
            )
            .when_some(row.detail, |label, detail| {
                label.child(
                    div()
                        .flex_shrink_0()
                        // A long value gives way to the name.
                        .max_w(gpui::relative(0.6))
                        .truncate()
                        .font_family(fonts::MONO)
                        .text_size(px(10.5))
                        .text_color(theme::color(active.text_secondary))
                        .child(detail),
                )
            })
            .when(row.active, |label| {
                label.child(
                    div()
                        .debug_selector(|| "hierarchy-active-dot".to_owned())
                        .flex_none()
                        .size(px(ACTIVE_DOT))
                        .rounded_full()
                        .bg(theme::color(active.accent_mint)),
                )
            });

        let mut element = div()
            .id(key.element_id())
            .debug_selector(selector)
            // Every row uses one group name: a hover style looks up the nearest enclosing group.
            .group(GROUP)
            .role(Role::TreeItem)
            .aria_label(row.label)
            .aria_level(row.depth + 1)
            .aria_position_in_set(row.place.0)
            .aria_size_of_set(row.place.1)
            .aria_selected(row.selected)
            .relative()
            .w_full()
            .h(px(ROW_HEIGHT))
            .flex()
            .flex_row()
            .items_center();
        if let Some(expanded) = row.expanded {
            element = element.aria_expanded(expanded);
        }
        if let Some(detail) = detail {
            element = element.aria_description(detail);
        }
        if cursor {
            element = element.aria_active_descendant();
        }
        no_pointer_focus(element)
            .child(
                row_fill(row.selected, ring, GROUP, active)
                    .debug_selector(move || format!("{}-fill", selector())),
            )
            .children(guides(row.depth, active))
            .child(chevron)
            .child(label)
            .into_any_element()
    }
}

impl Render for HierarchyPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.rows_built = 0;
        let active = self.theme_observer.theme(cx);
        // Element state, so a press does not outlive the pane being on screen.
        self.pressed = window
            .use_keyed_state("press", cx, |_, _| Press::default())
            .read(cx)
            .clone();
        let empty = self.rows.is_empty();
        let tree_focused = self.tree_focus.is_focused(window);
        let ring = tree_focused && window.last_input_was_keyboard();
        let cursor = self.cursor_index();
        let short = self.short.get();
        if !(short && self.holds_focus(window, cx)) {
            self.reveal.reset();
        }
        let view = cx.entity_id();
        if empty && tree_focused {
            let search = self.search.read(cx).focus_handle(cx);
            leave_empty_tree(self.tree_focus.clone(), search, window, cx);
        }

        // Laid out before the rows, so the cursor is in view in the frame that moved it or that
        // changed the list's height.
        let follow_cursor = {
            let cursor = cursor.filter(|_| tree_focused);
            let cursor = cursor.map(|at| (self.rows[at].key, at));
            let (shown, scroll) = (self.shown.clone(), self.scroll.clone());
            canvas(
                move |bounds, _, _| {
                    let next = cursor.map(|(key, at)| (key, at, bounds.size.height));
                    if shown.replace(next) != next
                        && let Some((_, at, _)) = next
                    {
                        scroll.scroll_to_item(at, ScrollStrategy::Nearest);
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
        };
        let rows = uniform_list(
            "hierarchy-list",
            self.rows.len(),
            cx.processor(move |pane, range, _, cx| {
                pane.render_rows(range, cursor, ring, active, cx)
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let tree = no_pointer_focus(
            div()
                .id("hierarchy-tree")
                .debug_selector(|| "hierarchy-tree".to_owned())
                .role(Role::Tree)
                .aria_label("Open designs and parts")
                // An empty tree is not a stop.
                .track_focus(&self.tree_focus.clone().tab_stop(!empty))
                .on_key_down(cx.listener(|pane, event: &KeyDownEvent, _, cx| {
                    if pane.on_tree_key(event, cx) {
                        cx.stop_propagation();
                    }
                }))
                // A new press forgets one whose release never came, before its row records it.
                .capture_any_mouse_down({
                    let pressed = self.pressed.clone();
                    move |_, _, _| pressed.set(None)
                })
                .on_mouse_down_out({
                    let pressed = self.pressed.clone();
                    move |_, _, _| pressed.set(None)
                })
                // A release anywhere else ends the press; the rows' own handlers run first.
                .on_mouse_up(MouseButton::Left, {
                    let pressed = self.pressed.clone();
                    move |_, _, _| pressed.set(None)
                })
                .on_mouse_up_out(MouseButton::Left, {
                    let pressed = self.pressed.clone();
                    move |_, _, _| pressed.set(None)
                })
                .relative()
                .size_full()
                .px(px(TREE_INSET)),
        )
        .child(follow_cursor)
        .map(|tree| {
            if empty {
                tree.child(render_empty(
                    "hierarchy",
                    if self.view.designs.is_empty() {
                        "No designs are open."
                    } else {
                        "No parts or designs match."
                    },
                    active,
                ))
            } else {
                tree.child(rows)
            }
        });

        let search = render_search("hierarchy", &self.search, active);
        let measured = self.short.clone();
        let pane = div().relative().size_full().flex().flex_col().child(
            canvas(
                move |bounds, _, cx| {
                    let short = bounds.size.height < px(SHORT_PANE);
                    if measured.replace(short) != short {
                        cx.defer(move |cx| cx.notify(view));
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        if short {
            // The search field scrolls away above a list as high as the pane.
            let search_focus = self.search.read(cx).focus_handle(cx);
            let tree_focus = self.tree_focus.clone();
            let at_cursor = cursor.map(|at| (self.rows[at].key, at));
            pane.child(
                self.reveal
                    .area("hierarchy-scroll")
                    .debug_selector(|| "hierarchy-scroll".to_owned())
                    .child(self.reveal.row(search, view, move |window| {
                        search_focus.is_focused(window).then_some(None)
                    }))
                    .child(
                        self.reveal
                            .row(tree, view, move |window| {
                                tree_focus.is_focused(window).then_some(at_cursor)
                            })
                            .h_full(),
                    ),
            )
        } else {
            pane.child(search).child(
                div()
                    .debug_selector(|| "hierarchy-scroll".to_owned())
                    .flex_1()
                    .min_h_0()
                    .mt(px(6.0))
                    .child(tree),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::Document,
        panels::{
            Panel,
            project::ROW_FILL_HEIGHT,
            toolbox::{ToolboxPanel, ToolboxTab},
        },
        parts::picker::{browser_only, category_entries},
        shell::test_support::*,
        widgets::text_field::tests::{alloc_count, reset_alloc_count, with_paint_scope},
    };
    use gpui::{ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point};
    use omnia_doc::{Command, GRID_NM, ItemId, Orient, Pt};
    use proptest::prelude::*;

    thread_local! {
        static LIST_ALLOCS: Cell<usize> = const { Cell::new(0) };
    }

    /// Counts the allocations of [`ours`] apart from other widgets' paint scopes in the same
    /// frame, such as the search field's.
    pub(super) fn counted<T>(body: impl FnOnce() -> T) -> T {
        let before = alloc_count();
        let result = with_paint_scope(body);
        LIST_ALLOCS.set(LIST_ALLOCS.get() + alloc_count() - before);
        result
    }

    /// The `n`-th of 14,400 places on the sheet, 6 grid steps apart (K1's limits).
    fn at(n: usize) -> Pt {
        let place = |n: usize| (n as i32 - 60) * 6 * GRID_NM;
        Pt {
            x: place(n % 120),
            y: place(n / 120),
        }
    }

    fn command(symbol: &str, designator: &str, value: &str, n: usize) -> Command {
        let library = SymbolLibrary::builtin();
        library.place_command(
            library.by_name(symbol).expect(symbol),
            at(n),
            Orient::IDENTITY,
            designator.into(),
            value.into(),
        )
    }

    const RESISTOR: &str = "Resistor-IEEE-Standard";

    /// A generated part: its place, then symbol index, designator, value and whether it is
    /// modelled.
    type Placed = (usize, (usize, String, String, bool));

    /// A resistor with the built-in definition, which gives its value a unit.
    fn modelled(designator: &str, value: &str, n: usize) -> Command {
        omnia_parts::Catalog::builtin()
            .place_command_with_value(
                "omnia:resistor",
                at(n),
                Orient::IDENTITY,
                designator.into(),
                Some(value),
            )
            .expect("part places")
    }

    /// One symbol of each category, and one instrument, with a designator prefix each.
    fn symbols() -> Vec<&'static str> {
        let library = SymbolLibrary::builtin();
        let mut names: Vec<&'static str> = PLACE_CATEGORIES
            .iter()
            .filter_map(|category| Some(category_entries(&library, category.id).first()?.name))
            .collect();
        names.extend(
            library
                .iter()
                .find(|def| place_category(def).is_none())
                .map(|def| def.name),
        );
        names
    }

    fn texts(tree: &PartTree) -> Vec<(String, String, Option<String>)> {
        tree.categories()
            .iter()
            .flat_map(|category| {
                tree.parts()[category.range.clone()].iter().map(|part| {
                    (
                        category.label.to_string(),
                        part.label.to_string(),
                        part.value.as_ref().map(ToString::to_string),
                    )
                })
            })
            .collect()
    }

    /// UD24: numbers read as numbers, and only equal texts compare equal.
    #[test]
    fn ud24_designators_sort_naturally() {
        let mut names = vec![
            "R10",
            "R2",
            "r3",
            "R1",
            "R02",
            "C1",
            "",
            "R",
            "R2A",
            "R2B10",
            "R2B9",
            "U1.2",
            "U1.10",
            "Ω2",
            "R99999999999999999999999",
            "R100000000000000000000000",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            [
                "",
                "C1",
                "R",
                "R1",
                "R02",
                "R2",
                "R2A",
                "R2B9",
                "R2B10",
                "r3",
                "R10",
                "R99999999999999999999999",
                "R100000000000000000000000",
                "U1.2",
                "U1.10",
                "Ω2",
            ]
        );
    }

    /// UD24: a part is listed where the place strip offers it, for every library symbol. A symbol
    /// placed only from the component browser is on no strip; a package variant of a symbol is
    /// listed where that symbol is.
    #[test]
    fn ud24_categories_agree_with_the_place_strip() {
        let library = SymbolLibrary::builtin();
        for def in library.iter() {
            let offered: Vec<usize> = (0..PLACE_CATEGORIES.len())
                .filter(|&n| {
                    category_entries(&library, PLACE_CATEGORIES[n].id)
                        .iter()
                        .any(|entry| entry.symbol == def.id)
                })
                .collect();
            let listed: Vec<usize> = place_category(def).into_iter().collect();
            if browser_only(def) {
                assert!(offered.is_empty(), "{}", def.name);
                assert_eq!(listed.len(), 1, "{}", def.name);
                if let Some((base, _)) = def.name.split_once("-Pkg-") {
                    let base = library.get(library.by_name(base).expect("base symbol"));
                    assert_eq!(listed, Vec::from_iter(place_category(base)), "{}", def.name);
                }
            } else {
                assert_eq!(listed, offered, "{}", def.name);
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// UINV18: the same parts placed in another order give the same rows, each part once.
        #[test]
        fn uinv18_rows_do_not_depend_on_insertion_order(
            (parts, shuffled) in proptest::collection::vec(
                (0usize..64, "([A-Cr]{0,2}[0-9]{0,3}|R1)", "(|1k|10k|2n)", any::<bool>()),
                0..40,
            )
            .prop_map(|parts| parts.into_iter().enumerate().collect::<Vec<_>>())
            .prop_flat_map(|parts| (Just(parts.clone()), Just(parts).prop_shuffle())),
        ) {
            let library = SymbolLibrary::builtin();
            let symbols = symbols();
            let build = |parts: &[Placed]| {
                let mut doc = Doc::new();
                for (n, (symbol, designator, value, model)) in parts {
                    // The same stored text shows a unit on a modelled part and none otherwise.
                    let command = if *model && value.ends_with('k') {
                        modelled(designator, value, *n)
                    } else {
                        command(symbols[symbol % symbols.len()], designator, value, *n)
                    };
                    doc.apply(command).expect("part applies");
                }
                (PartTree::build(&doc, &library), doc)
            };
            let (tree, doc) = build(&parts);
            let (other, _) = build(&shuffled);
            prop_assert_eq!(texts(&tree), texts(&other));
            let mut listed: Vec<PartId> = tree.parts().iter().map(|part| part.id).collect();
            listed.sort_unstable();
            prop_assert_eq!(listed, doc.parts().map(|(id, _)| id).collect::<Vec<_>>());
            prop_assert!(tree.is_current(&doc));
        }
    }

    fn design(id: u64, name: &str) -> DesignLine {
        DesignLine {
            id,
            name: name.to_owned().into(),
            count: Some("3".into()),
        }
    }

    fn labels(view: &HierarchyView, query: &str, chevrons: &Chevrons) -> Vec<String> {
        let mut rows = Vec::new();
        view.rows(query, chevrons, &mut rows);
        rows.iter()
            .map(|row| match row.key {
                RowKey::Design(_) => view.designs[row.at].name.to_string(),
                RowKey::Sheet(_) => SHEET_LABEL.to_owned(),
                RowKey::Category(..) => view.parts.categories[row.at].label.to_string(),
                RowKey::Part(..) => view.parts.parts[row.at].label.to_string(),
            })
            .collect()
    }

    /// UD24: the search matches design names, designators and values. Matching parts are listed
    /// alone, whatever the chevrons say; a matching name leaves its design as it was.
    #[test]
    fn ud24_search_matches_designs_designators_and_values() {
        let library = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        for (n, (designator, value)) in [("R1", "10k"), ("R2", "4.7k"), ("R10", "10k")]
            .into_iter()
            .enumerate()
        {
            doc.apply(command(RESISTOR, designator, value, n)).unwrap();
        }
        let view = HierarchyView::default().next(
            vec![design(1, "amp"), design(2, "Filter"), design(3, "r2d2")],
            Some(1),
            Some(&doc),
            None,
            &library,
        );
        let mut chevrons = Chevrons::default();
        assert_eq!(
            labels(&view, "", &chevrons),
            ["amp", "Filter", "Sheet 1", "Basic", "r2d2"],
            "categories start collapsed"
        );
        assert_eq!(
            labels(&view, "r2", &chevrons),
            ["Filter", "Sheet 1", "Basic", "R2", "r2d2"]
        );
        assert_eq!(
            labels(&view, "10k", &chevrons),
            ["Filter", "Sheet 1", "Basic", "R1", "R10"]
        );
        assert_eq!(
            labels(&view, "filt", &chevrons),
            ["Filter", "Sheet 1", "Basic"]
        );
        assert!(labels(&view, "nothing", &chevrons).is_empty());
        chevrons.set(RowKey::Design(2), false);
        assert_eq!(labels(&view, "", &chevrons), ["amp", "Filter", "r2d2"]);
        assert_eq!(labels(&view, "filt", &chevrons), ["Filter"]);
        assert_eq!(
            labels(&view, "r10", &chevrons),
            ["Filter", "Sheet 1", "Basic", "R10"]
        );
    }

    /// UD24: two documents can hold the same part under the same local ids and show it
    /// differently, so one's list never stands in for the other's.
    #[test]
    fn ud24_another_document_is_always_read() {
        let library = SymbolLibrary::builtin();
        let (mut plain, mut model) = (Doc::new(), Doc::new());
        plain.apply(command(RESISTOR, "R1", "10k", 0)).unwrap();
        model.apply(modelled("R1", "10k", 0)).unwrap();
        let next = |view: &HierarchyView, doc: &Doc| {
            view.next(vec![design(1, "x")], Some(0), Some(doc), None, &library)
        };
        let first = next(&HierarchyView::default(), &plain);
        let second = next(&first, &model);
        assert_eq!(*second.parts(), PartTree::build(&model, &library));
        assert_ne!(texts(first.parts()), texts(second.parts()));
        assert_eq!(*next(&second, &plain).parts(), *first.parts());
    }

    /// UD24: assistive technology sees only the rows in view, so each says where it stands.
    #[test]
    fn ud24_rows_are_numbered_among_their_siblings() {
        let library = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        for (n, name) in ["R1", "R2"].into_iter().enumerate() {
            doc.apply(command(RESISTOR, name, "1k", n)).unwrap();
        }
        let ground = category_entries(&library, "sources")[0].name;
        doc.apply(command(ground, "", "", 2)).unwrap();
        let view = HierarchyView::default().next(
            vec![design(1, "x"), design(2, "y")],
            Some(0),
            Some(&doc),
            None,
            &library,
        );
        let mut chevrons = Chevrons::default();
        let basic = view.parts.categories[1].index;
        chevrons.set(RowKey::Category(1, basic), true);
        let mut rows = Vec::new();
        view.rows("", &chevrons, &mut rows);
        assert_eq!(
            rows.iter().map(|row| row.place).collect::<Vec<_>>(),
            // x, Sheet 1, Sources, Basic, R1, R2, y
            [(1, 2), (1, 1), (1, 2), (2, 2), (1, 2), (2, 2), (2, 2)]
        );
    }

    struct Fx {
        toolbox: Entity<ToolboxPanel>,
        pane: Entity<HierarchyPane>,
        document: Entity<Document>,
        doc: Entity<Doc>,
    }

    fn fixture(h: &H, cx: &mut VisualTestContext) -> Fx {
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let toolbox = ws.toolbox().unwrap().clone();
            let document = ws.active_document().unwrap().clone();
            Fx {
                pane: toolbox.read(cx).hierarchy_pane().clone(),
                toolbox,
                doc: document.read(cx).doc().clone(),
                document,
            }
        })
    }

    /// Applies `commands` to the document as one edit of the window.
    fn apply(fx: &Fx, commands: Vec<Command>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            fx.doc.update(cx, |doc, cx| {
                for command in commands {
                    doc.apply(command).expect("command applies");
                }
                cx.notify();
            })
        });
        cx.run_until_parked();
    }

    fn toggle_toolbox(h: &H, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.toggle_panel(Panel::Toolbox, cx))
        });
        cx.run_until_parked();
    }

    fn rows(fx: &Fx, cx: &mut VisualTestContext) -> Vec<Row> {
        cx.update(|_, cx| fx.pane.read(cx).visible_rows())
    }

    fn row_labels(fx: &Fx, cx: &mut VisualTestContext) -> Vec<String> {
        rows(fx, cx)
            .iter()
            .map(|row| row.label.to_string())
            .collect()
    }

    fn index(fx: &Fx, label: &str, cx: &mut VisualTestContext) -> usize {
        row_labels(fx, cx)
            .iter()
            .position(|row| row == label)
            .unwrap_or_else(|| panic!("no row {label}"))
    }

    fn part(fx: &Fx, designator: &str, cx: &mut VisualTestContext) -> PartId {
        cx.update(|_, cx| {
            fx.doc
                .read(cx)
                .parts()
                .find(|(_, part)| &*part.designator == designator)
                .expect(designator)
                .0
        })
    }

    fn selection(h: &H, cx: &mut VisualTestContext) -> Vec<ItemId> {
        cx.update(|_, cx| {
            let overlay = h.canvas.read(cx).overlay().unwrap();
            overlay.read(cx).selection().to_vec()
        })
    }

    fn select(h: &H, items: Vec<ItemId>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            let overlay = h.canvas.read(cx).overlay().unwrap();
            overlay.update(cx, |overlay, cx| overlay.set_selection(items, cx));
        });
        cx.run_until_parked();
    }

    fn selected(fx: &Fx, cx: &mut VisualTestContext) -> Vec<String> {
        rows(fx, cx)
            .iter()
            .filter(|row| row.selected)
            .map(|row| row.label.to_string())
            .collect()
    }

    fn detail(fx: &Fx, label: &str, cx: &mut VisualTestContext) -> Option<String> {
        let n = index(fx, label, cx);
        rows(fx, cx)[n].detail.as_ref().map(ToString::to_string)
    }

    fn many(count: usize) -> Vec<Command> {
        (0..count)
            .map(|n| command(RESISTOR, &format!("R{}", count - n), "1k", n))
            .collect()
    }

    /// UTC-hierarchy.
    #[gpui::test]
    fn utc_hierarchy(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let library = SymbolLibrary::builtin();
        let ground = category_entries(&library, "sources")[0].name;
        let capacitor = category_entries(&library, "basic")
            .into_iter()
            .find(|entry| entry.name.contains("Cap"))
            .expect("a capacitor")
            .name;
        apply(
            &fx,
            vec![
                command(RESISTOR, "R10", "10k", 5),
                command(RESISTOR, "R2", "2k", 6),
                command(capacitor, "C1", "22n", 7),
                command(ground, "", "", 8),
                command(RESISTOR, "R1", "1k", 9),
            ],
            cx,
        );
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        assert_eq!(
            row_labels(&fx, cx),
            ["Untitled 1", "Sheet 1", "Sources", "Basic"]
        );

        // Hover and expansion never reach the sheet (UB3).
        let paints = h.sheet_paints(cx);
        for category in ["Basic", "Sources"] {
            let n = index(&fx, category, cx);
            move_to(cx, &format!("hierarchy-category-{n}"));
            click_on(cx, &format!("hierarchy-chevron-{n}"));
        }
        assert_eq!(
            row_labels(&fx, cx),
            [
                "Untitled 1",
                "Sheet 1",
                "Sources",
                "Ground",
                "Basic",
                "C1",
                "R1",
                "R2",
                "R10"
            ]
        );
        assert_eq!(h.sheet_paints(cx) - paints, 0, "UB3");
        assert_eq!(detail(&fx, "Sheet 1", cx).as_deref(), Some("5"));
        assert_eq!(detail(&fx, "Basic", cx).as_deref(), Some("4"));
        assert!(detail(&fx, "R2", cx).unwrap().starts_with("2k"));
        assert_eq!(selected(&fx, cx), ["Sheet 1"]);

        // Activating R2 selects it; the sheet view does not move.
        let r2 = part(&fx, "R2", cx);
        let camera = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| format!("{:?}", h.canvas.read(cx).camera()))
        };
        let before = camera(cx);
        let n = index(&fx, "R2", cx);
        click_on(cx, &format!("hierarchy-part-{n}"));
        assert_eq!(selection(&h, cx), [ItemId::Part(r2)]);
        assert_eq!(camera(cx), before);
        assert_eq!(selected(&fx, cx), ["R2"]);

        // A selection made on the sheet highlights its row; two parts highlight none.
        let (r1, r10) = (part(&fx, "R1", cx), part(&fx, "R10", cx));
        select(&h, vec![ItemId::Part(r10)], cx);
        assert_eq!(selected(&fx, cx), ["R10"]);
        select(&h, vec![ItemId::Part(r1), ItemId::Part(r10)], cx);
        assert_eq!(selected(&fx, cx), ["Sheet 1"]);

        // R1 goes and returns with undo, and the counts follow.
        apply(
            &fx,
            vec![Command::Delete {
                items: vec![ItemId::Part(r1)],
                with_wires: false,
            }],
            cx,
        );
        assert!(!row_labels(&fx, cx).contains(&"R1".to_owned()));
        assert_eq!(detail(&fx, "Sheet 1", cx).as_deref(), Some("4"));
        assert_eq!(detail(&fx, "Basic", cx).as_deref(), Some("3"));
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();
        assert_eq!(index(&fx, "R1", cx), 6);
        assert_eq!(detail(&fx, "Basic", cx).as_deref(), Some("4"));
    }

    /// UD24, UINV12: one stop with arrow keys; Enter selects a part, Left and Right work the
    /// chevrons, and a collapse that hides the cursor moves it to the collapsed row.
    #[gpui::test]
    fn ud24_hierarchy_keyboard(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        apply(&fx, many(3), cx);
        toggle_toolbox(&h, cx);
        to_keyboard(&h, cx);
        let tree = cx.update(|_, cx| fx.pane.read(cx).tree_focus().clone());
        cx.update(|window, cx| window.focus(&tree, cx));
        cx.run_until_parked();
        let cursor = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let pane = fx.pane.read(cx);
                pane.row(pane.cursor_index().unwrap())
                    .unwrap()
                    .label
                    .to_string()
            })
        };
        assert_eq!(cursor(cx), "Sheet 1");
        keys(cx, "down");
        assert_eq!(cursor(cx), "Basic");
        keys(cx, "right");
        keys(cx, "down");
        keys(cx, "down");
        assert_eq!(cursor(cx), "R2");
        keys(cx, "enter");
        let r2 = part(&fx, "R2", cx);
        assert_eq!(selection(&h, cx), [ItemId::Part(r2)]);
        assert!(cx.update(|window, _| tree.is_focused(window)));
        keys(cx, "up");
        keys(cx, "up");
        keys(cx, "enter");
        assert_eq!(row_labels(&fx, cx), ["Untitled 1", "Sheet 1", "Basic"]);
        keys(cx, "right");
        keys(cx, "down");
        cx.update(|_, cx| {
            fx.pane.update(cx, |pane, cx| {
                let sheet = pane.row(1).unwrap().key;
                pane.set_expanded(sheet, false, cx)
            })
        });
        cx.run_until_parked();
        assert_eq!(row_labels(&fx, cx), ["Untitled 1", "Sheet 1"]);
        assert_eq!(cursor(cx), "Sheet 1");
    }

    /// UD24, UB5: a closed Toolbox, another tab, and an edit that leaves the parts alone all cost
    /// the tree nothing.
    #[gpui::test]
    fn ud24_only_a_shown_hierarchy_follows_edits(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let work = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let pane = fx.pane.read(cx);
                (pane.part_rebuilds(), pane.render_count())
            })
        };
        let closed = work(cx);
        apply(&fx, vec![command(RESISTOR, "R1", "1k", 0)], cx);
        assert_eq!(work(cx), closed, "closed");

        toggle_toolbox(&h, cx);
        assert_eq!(work(cx).0, closed.0 + 1);
        cx.update(|_, cx| {
            fx.toolbox.update(cx, |toolbox, cx| {
                toolbox.set_tab(ToolboxTab::Visibility, None, cx)
            })
        });
        cx.run_until_parked();
        let hidden = work(cx);
        apply(&fx, vec![command(RESISTOR, "R2", "1k", 1)], cx);
        let r2 = part(&fx, "R2", cx);
        select(&h, vec![ItemId::Part(r2)], cx);
        assert_eq!(work(cx), hidden, "hidden");

        cx.update(|_, cx| {
            fx.toolbox.update(cx, |toolbox, cx| {
                toolbox.set_tab(ToolboxTab::Hierarchy, None, cx)
            })
        });
        cx.run_until_parked();
        assert_eq!(work(cx).0, hidden.0 + 1, "shown again: caught up once");
        assert_eq!(detail(&fx, "Sheet 1", cx).as_deref(), Some("2"));

        let shown = work(cx);
        apply(
            &fx,
            vec![Command::Move {
                items: vec![ItemId::Part(r2)],
                delta: Pt { x: 0, y: GRID_NM },
                follow: omnia_doc::prefs::WiringPrefs::default().follow_policy(false),
            }],
            cx,
        );
        assert_eq!(work(cx).0, shown.0, "a move keeps the part list");
        cx.update(|_, cx| {
            fx.document
                .update(cx, |document, cx| document.mark_saved(cx))
        });
        cx.run_until_parked();
        assert_eq!(work(cx).0, shown.0, "a save keeps the part list");

        // The highlight needs no Inspector: it follows the selection with that one collapsed.
        cx.update(|window, cx| {
            fx.toolbox.update(cx, |toolbox, cx| {
                toolbox.set_inspector_expanded(false, Some(window), cx)
            })
        });
        select(&h, vec![], cx);
        assert_eq!(selected(&fx, cx), ["Sheet 1"]);
        select(&h, vec![ItemId::Part(r2)], cx);
        assert!(
            selected(&fx, cx).is_empty(),
            "R2's category stays collapsed"
        );
    }

    /// UD24, UB5: with 10,000 parts only the rows in view are built, scrolling rebuilds no list,
    /// and what the rows show is read without allocating. The cursor stays in view.
    #[gpui::test]
    fn ub5_ten_thousand_parts_build_only_the_rows_in_view(cx: &mut TestAppContext) {
        const PARTS: usize = 10_000;
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        apply(&fx, many(PARTS), cx);
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        click_on(cx, "hierarchy-chevron-2");
        assert_eq!(rows(&fx, cx).len(), PARTS + 3);
        let in_view = (rect(bounds(cx, "hierarchy-scroll")).3 / ROW_HEIGHT).ceil() as usize;
        // GPUI measures the first row twice and a scrolled list shows part of one more.
        let limit = in_view + 3;
        let built = |cx: &mut VisualTestContext| cx.update(|_, cx| fx.pane.read(cx).rows_built());
        assert!(built(cx) <= limit, "{} rows built", built(cx));

        let rebuilds = cx.update(|_, cx| fx.pane.read(cx).part_rebuilds());
        let renders = cx.update(|_, cx| fx.pane.read(cx).render_count());
        let paints = h.sheet_paints(cx);
        let position = bounds(cx, "hierarchy-scroll").center();
        for _ in 0..20 {
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.0), px(-1000.0))),
                ..Default::default()
            });
            cx.run_until_parked();
            assert!(built(cx) <= limit, "{} rows built", built(cx));
        }
        cx.update(|_, cx| {
            let pane = fx.pane.read(cx);
            assert!(pane.render_count() > renders, "the list scrolled");
            assert_eq!(pane.part_rebuilds(), rebuilds);
        });
        assert_eq!(h.sheet_paints(cx) - paints, 0, "UB3");

        // Q5's scope: our own code on the scrolling path, without GPUI's elements. What is left is
        // the `Vec` that `uniform_list` takes each time it asks for rows: twice to measure one and
        // once for those in view.
        LIST_ALLOCS.set(0);
        ours(|| std::hint::black_box(Box::new(1)));
        ours(|| gpui_elements(|| std::hint::black_box(Box::new(1))));
        assert_eq!(LIST_ALLOCS.get(), 1, "the counter works");
        for _ in 0..5 {
            LIST_ALLOCS.set(0);
            let renders = cx.update(|_, cx| fx.pane.read(cx).render_count());
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.0), px(-100.0))),
                ..Default::default()
            });
            let frames = cx.update(|_, cx| fx.pane.read(cx).render_count()) - renders;
            assert!(frames > 0, "the list scrolled");
            assert_eq!(LIST_ALLOCS.get() as u64, 3 * frames, "UB5");
        }
        cx.update(|_, cx| {
            let pane = fx.pane.read(cx);
            reset_alloc_count();
            with_paint_scope(|| {
                for n in 0..pane.row_count() {
                    let row = pane.row(n).expect("a row");
                    std::hint::black_box((row.key.element_id(), row));
                }
            });
            assert_eq!(alloc_count(), 0, "UB5: every row's content");
        });

        // From the keyboard the cursor's row is drawn, and in view.
        let (tree, last) = cx.update(|_, cx| {
            let pane = fx.pane.read(cx);
            (
                pane.tree_focus().clone(),
                pane.row(pane.row_count() - 1).unwrap().key,
            )
        });
        cx.update(|window, cx| {
            window.focus(&tree, cx);
            fx.pane.update(cx, |pane, cx| pane.set_cursor(last, cx));
        });
        cx.run_until_parked();
        let row = bounds(cx, &format!("hierarchy-part-{}", PARTS + 2));
        let area = bounds(cx, "hierarchy-scroll");
        assert!(row.top() >= area.top() && row.bottom() <= area.bottom());
    }

    /// UINV20, UK17: a hovered row's fill stays 2 px from the selected part's, and the rows'
    /// click areas touch.
    #[gpui::test]
    fn uinv20_hovered_part_stays_clear_of_the_selected_one(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        apply(&fx, many(3), cx);
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        click_on(cx, "hierarchy-chevron-2");
        click_on(cx, "hierarchy-part-4");
        assert_eq!(selected(&fx, cx), ["R2"]);
        let selected = rect(bounds(cx, "hierarchy-part-4"));
        let selected_fill = rect(bounds(cx, "hierarchy-part-4-fill"));
        for (n, above) in [(3, true), (5, false)] {
            let hovered = format!("hierarchy-part-{n}");
            move_to(cx, &hovered);
            let area = rect(bounds(cx, &hovered));
            let fill = rect(bounds(cx, &format!("{hovered}-fill")));
            assert_eq!((area.3, fill.3), (ROW_HEIGHT, ROW_FILL_HEIGHT));
            let theme = cx.update(|_, cx| crate::theme::theme(cx));
            for row in 3..=5 {
                let quad = format!("hierarchy-part-{row}-fill");
                let (hover, selected) = (
                    paints(&quad, theme.bg_card, cx),
                    paints(&quad, theme.bg_raised, cx),
                );
                assert_eq!(
                    (hover, selected),
                    (row == n, row == 4),
                    "row {row}, over {n}"
                );
            }
            if above {
                assert_eq!(area.1 + area.3, selected.1);
                assert_eq!(selected_fill.1 - (fill.1 + fill.3), 2.0);
            } else {
                assert_eq!(selected.1 + selected.3, area.1);
                assert_eq!(fill.1 - (selected_fill.1 + selected_fill.3), 2.0);
            }
        }
    }

    /// UD24: designs in tab order, activation by row, and a loading design without counts.
    #[gpui::test]
    fn ud24_hierarchy_shows_designs_and_the_active_sheet(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        for _ in 0..2 {
            cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.new_document(window, cx)));
        }
        cx.run_until_parked();
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        assert_eq!(
            row_labels(&fx, cx),
            ["Untitled 1", "Untitled 2", "Untitled 3", "Sheet 1"]
        );
        assert_eq!(
            rows(&fx, cx)[3].expanded,
            None,
            "an empty sheet has no chevron"
        );
        click_on(cx, "hierarchy-design-1");
        assert_eq!(
            row_labels(&fx, cx),
            ["Untitled 1", "Untitled 2", "Sheet 1", "Untitled 3"]
        );
        click_on(cx, "hierarchy-chevron-1");
        assert_eq!(
            row_labels(&fx, cx),
            ["Untitled 1", "Untitled 2", "Untitled 3"]
        );
        click_on(cx, "tab-0");
        assert_eq!(
            row_labels(&fx, cx),
            ["Untitled 1", "Sheet 1", "Untitled 2", "Untitled 3"]
        );
        let library = SymbolLibrary::builtin();
        let loading = DesignLine {
            count: None,
            ..design(1, "x")
        };
        let view = HierarchyView::default().next(vec![loading], Some(0), None, None, &library);
        cx.update(|_, cx| fx.pane.update(cx, |pane, cx| pane.set_view(view, cx)));
        assert_eq!(rows(&fx, cx)[1].detail, None);
    }

    /// Whether the last frame painted a quad of `colour` over exactly `selector`'s bounds.
    fn paints(selector: &str, colour: omnia_theme::Rgba, cx: &mut VisualTestContext) -> bool {
        let want = rect(bounds(cx, selector));
        cx.update(|window, _| {
            let scale = window.scale_factor();
            window.rendered_scene().quads.iter().any(|quad| {
                let near = |a: f32, b: f32| (a - b * scale).abs() <= 1.0;
                near(quad.bounds.origin.x.as_f32(), want.0)
                    && near(quad.bounds.origin.y.as_f32(), want.1)
                    && near(quad.bounds.size.width.as_f32(), want.2)
                    && near(quad.bounds.size.height.as_f32(), want.3)
                    && quad.background == theme::color(colour).into()
            })
        })
    }

    fn focus_tree(fx: &Fx, cx: &mut VisualTestContext) -> FocusHandle {
        let tree = cx.update(|_, cx| fx.pane.read(cx).tree_focus().clone());
        cx.update(|window, cx| window.focus(&tree, cx));
        cx.run_until_parked();
        tree
    }

    fn cursor(fx: &Fx, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| fx.pane.read(cx).cursor_index().expect("a cursor"))
    }

    fn wheel(cx: &mut VisualTestContext, by: f32) {
        let position = bounds(cx, "hierarchy-scroll").center();
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(by))),
            ..Default::default()
        });
        cx.run_until_parked();
    }

    /// UINV12: in the shortest pane, where the search field scrolls too, a key brings the cursor
    /// back after the wheel moved it out of view, even when the cursor is already at the end.
    #[gpui::test]
    fn uinv12_a_key_returns_to_the_cursor_after_the_wheel(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        apply(&fx, many(60), cx);
        toggle_toolbox(&h, cx);
        click_on(cx, "hierarchy-chevron-2");
        for short in [false, true] {
            if short {
                cx.update(|_, cx| {
                    h.workspace
                        .update(cx, |ws, cx| ws.toggle_panel(Panel::Spreadsheet, cx))
                });
                cx.simulate_resize(gpui::size(px(960.0), px(600.0)));
                cx.run_until_parked();
            }
            assert_eq!(
                rect(bounds(cx, "toolbox-pane")).3 < SHORT_PANE,
                short,
                "the pane's height"
            );
            focus_tree(&fx, cx);
            for _ in 0..20 {
                keys(cx, "down");
            }
            for (keystroke, steps) in [("down", 1), ("down", 60), ("up", 1)] {
                for _ in 1..steps {
                    keys(cx, keystroke);
                }
                wheel(cx, 5000.0);
                keys(cx, keystroke);
                let n = cursor(&fx, cx);
                let row = bounds(cx, &format!("hierarchy-part-{n}"));
                let pane = bounds(cx, "toolbox-pane");
                assert!(
                    row.top() >= pane.top() && row.bottom() <= pane.bottom(),
                    "short {short}, row {n}: {row:?} in {pane:?}"
                );
            }
            for _ in 0..70 {
                keys(cx, "up");
            }
        }
    }

    /// UD24: a selected part in a collapsed category puts the cursor on the category, never on
    /// another design.
    #[gpui::test]
    fn ud24_a_hidden_selection_leaves_the_cursor_in_its_design(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        apply(&fx, many(2), cx);
        let r1 = part(&fx, "R1", cx);
        select(&h, vec![ItemId::Part(r1)], cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.new_document(window, cx)));
        cx.run_until_parked();
        toggle_toolbox(&h, cx);
        focus_tree(&fx, cx);
        click_on(cx, "tab-0");
        assert_eq!(cursor(&fx, cx), index(&fx, "Basic", cx));
        cx.update(|_, cx| {
            fx.pane.update(cx, |pane, cx| {
                pane.cursor = None;
                let sheet = pane.row(1).unwrap().key;
                pane.set_expanded(sheet, false, cx);
                pane.cursor = None;
            })
        });
        assert_eq!(cursor(&fx, cx), index(&fx, "Sheet 1", cx));
    }

    /// UD24, UB5: an open Toolbox that is off screen (behind Home, in too small a window, or in a
    /// window that is itself not visible) does no work on an edit, and catches up when it returns.
    #[gpui::test]
    fn ud24_an_off_screen_hierarchy_waits(cx: &mut TestAppContext) {
        use crate::actions::ScreenKind;
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        toggle_toolbox(&h, cx);
        let rebuilds =
            |cx: &mut VisualTestContext| cx.update(|_, cx| fx.pane.read(cx).part_rebuilds());
        let screen = |kind: ScreenKind, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                h.shell.update(cx, |shell, cx| match kind {
                    ScreenKind::Home => shell.show_home(window, cx),
                    _ => shell.show_workspace(window, cx),
                })
            });
            cx.run_until_parked();
        };
        let window = cx.update(|window, _| window.window_handle());
        let visibility = |visibility, cx: &mut VisualTestContext| {
            cx.simulate_window_visibility_change(window, visibility);
            cx.run_until_parked();
        };
        let resize = |width: f32, height: f32, cx: &mut VisualTestContext| {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.run_until_parked();
        };
        let mut placed = 0;
        for case in ["home", "narrow", "no height", "hidden window"] {
            match case {
                "home" => screen(ScreenKind::Home, cx),
                "narrow" => resize(500.0, 600.0, cx),
                "no height" => resize(500.0, 180.0, cx),
                _ => visibility(gpui::WindowVisibility::Hidden, cx),
            }
            if case != "hidden window" {
                assert!(cx.debug_bounds("dock-toolbox").is_none(), "{case}");
            }
            let before = rebuilds(cx);
            for _ in 0..2 {
                placed += 1;
                apply(
                    &fx,
                    vec![command(RESISTOR, &format!("R{placed}"), "1k", placed)],
                    cx,
                );
            }
            assert_eq!(rebuilds(cx), before, "{case}: off screen");
            match case {
                "home" => screen(ScreenKind::Workspace, cx),
                "hidden window" => visibility(gpui::WindowVisibility::Visible, cx),
                _ => resize(1440.0, 900.0, cx),
            }
            assert!(cx.debug_bounds("dock-toolbox").is_some(), "{case}");
            assert_eq!(rebuilds(cx), before + 1, "{case}: caught up once");
            assert_eq!(
                detail(&fx, "Sheet 1", cx),
                Some(placed.to_string()),
                "{case}"
            );
        }
    }

    /// UINV12: a focused tree that loses its last row hands focus to the search field.
    #[gpui::test]
    fn uinv12_an_emptied_tree_hands_focus_to_the_search(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        apply(&fx, many(1), cx);
        toggle_toolbox(&h, cx);
        let search = cx.update(|_, cx| fx.pane.read(cx).search_field().read(cx).focus_handle(cx));
        cx.update(|window, cx| window.focus(&search, cx));
        cx.simulate_input("r1");
        cx.run_until_parked();
        let tree = focus_tree(&fx, cx);
        assert!(cx.update(|window, _| tree.is_focused(window)));
        let r1 = part(&fx, "R1", cx);
        apply(
            &fx,
            vec![Command::Delete {
                items: vec![ItemId::Part(r1)],
                with_wires: false,
            }],
            cx,
        );
        assert!(rows(&fx, cx).is_empty());
        assert!(cx.update(|window, _| search.is_focused(window)));
    }

    /// A press counts only when it is released on the same row, and one whose release was missed
    /// is forgotten at the next press.
    #[gpui::test]
    fn ud24_a_press_needs_its_own_release(cx: &mut TestAppContext) {
        use gpui::Modifiers;
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        apply(&fx, many(2), cx);
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        click_on(cx, "hierarchy-chevron-2");
        let (r1, r2) = (
            bounds(cx, "hierarchy-part-3").center(),
            bounds(cx, "hierarchy-part-4").center(),
        );
        let down = |at, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        };
        let up = |at, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        };
        down(r1, cx);
        up(r2, cx);
        assert!(selection(&h, cx).is_empty(), "released on another row");

        // The release happens while the Toolbox is closed, and so does a second press.
        down(r1, cx);
        toggle_toolbox(&h, cx);
        cx.simulate_mouse_up(r1, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_down(r1, MouseButton::Left, Modifiers::none());
        toggle_toolbox(&h, cx);
        up(r1, cx);
        assert!(
            selection(&h, cx).is_empty(),
            "a press from before it closed"
        );

        down(r1, cx);
        toggle_toolbox(&h, cx);
        cx.simulate_mouse_up(r1, MouseButton::Left, Modifiers::none());
        toggle_toolbox(&h, cx);
        // The guide lines beside R2 are no target of their own.
        let row = bounds(cx, "hierarchy-part-4");
        down(point(row.left() + px(4.0), row.center().y), cx);
        up(r1, cx);
        assert!(selection(&h, cx).is_empty(), "a stale press");
        down(r1, cx);
        up(r1, cx);
        assert_eq!(selection(&h, cx).len(), 1);
    }
}
