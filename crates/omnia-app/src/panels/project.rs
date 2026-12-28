//! The Toolbox's Project tree (UD22, UD24, UK17): the open designs grouped by folder, in order of
//! first appearance in the tab list, with untitled designs sharing one `Unsaved` group (chosen),
//! above the Sheet summary card. Under a folder's open designs come its closed ones (UQ30). The Hierarchy tree (`panels::hierarchy`) draws its rows with
//! this module's sizes and helpers.
//!
//! The tree is derived UI, not a project file (UQ3). [`ProjectView`] is the cached input, built
//! by the workspace from the open documents on tab-list changes and the relevant
//! `DocumentEvent`s, and from the folder listings of [`super::project_files`] (the pane itself
//! reads neither a `Doc` nor a directory).
//! [`ProjectView::rows`] turns it, the search text and the collapsed rows into the rows drawn. A
//! count the document does not supply is hidden, never shown as a placeholder.
//!
//! Pointer activation uses the chrome button path (no GPUI focus move, no mouse-down refresh;
//! UG15, UG16, UQ14). A design row asks the workspace to activate that design, which is the tab
//! strip's `Workspace::activate` path, and a closed design's row asks it to open the file;
//! chevrons only expand or collapse. Only the rows near the ones in view are built.
//!
//! A tree is one UINV12 stop after its search field (UD24). Up and Down move a cursor row, which
//! carries the focus ring and stays in view; Enter or Space activates it, Left and Right
//! collapse and expand it. The cursor starts on the selected row, and a click moves it. Only the
//! mounted pane exists (UINV15).
//!
//! While a search is typed, rows that match, and the rows above them, are drawn expanded whatever
//! the chevrons say (chosen: a collapsed group must not hide a match); the chevrons' own state is
//! kept and returns when the search is cleared.

use super::{project_files::ClosedDesigns, reveal::Reveal, toolbox::focus_ring};
use crate::{
    fonts,
    theme::{self, ThemeObserver},
    widgets::{
        button::{ClickHandler, activation, no_pointer_focus},
        icon::Icon,
        text_field::{TextField, TextFieldEvent},
    },
};
use gpui::{
    AnyElement, App, ClickEvent, Context, ElementId, Entity, EventEmitter, FocusHandle,
    Focusable as _, FontWeight, IntoElement, KeyDownEvent, Render, Role, SharedString,
    Subscription, Window, canvas, div, prelude::*, px,
};
use omnia_theme::Theme;
use std::{
    cell::Cell,
    collections::BTreeSet,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

/// Tree row height, all of it clickable (UK17).
pub const ROW_HEIGHT: f32 = 24.0;
/// Height of a row's hover, selection and focus fill, so two rows' fills stay 2 px apart (UK17,
/// UINV20).
pub const ROW_FILL_HEIGHT: f32 = 22.0;
/// Corner radius of a row's fill (chosen: the mockup's).
const ROW_RADIUS: f32 = 7.0;
/// Indent per tree level, with a guide line at its middle (UK17).
pub const ROW_INDENT: f32 = 16.0;
/// Opacity of a guide line's `text/muted` (chosen: the mockup's; decoration, not text).
const GUIDE_OPACITY: f32 = 0.4;
/// Search field height (UK17).
pub const SEARCH_HEIGHT: f32 = 28.0;
/// Inset of the search field and the summary card from the panel's edges (UK17).
pub const PANE_INSET: f32 = 10.0;
/// Inset of the rows from the panel's edges (chosen: the mockup's).
pub(super) const TREE_INSET: f32 = 6.0;
/// Below this pane height the search field scrolls with the rows, so that a row still fits
/// (chosen: the search field and two rows).
pub(super) const SHORT_PANE: f32 = 96.0;
/// Rows built above the first in view: what the search field, the tree's padding and a partly
/// shown row can take.
const ROWS_BEFORE: usize = 3;
/// Search field corner radius (UK15).
pub const SEARCH_RADIUS: f32 = 7.0;
/// Summary card corner radius (UK15).
pub const CARD_RADIUS: f32 = 10.0;
/// The active design's dot diameter (UK15).
pub const ACTIVE_DOT: f32 = 6.0;
/// Chevron icon size (chosen: the mockup's).
pub(super) const CHEVRON_SIZE: f32 = 12.0;
/// Row and search icon size (chosen: the mockup's search icon).
pub(super) const ROW_ICON_SIZE: f32 = 14.0;

/// The UI label of the one sheet every design has until sheets have names (UQ3, UD22).
pub const SHEET_LABEL: &str = "Sheet 1";
/// The UI label of the active sheet's kind (UD22).
pub const SHEET_KIND: &str = "schematic";
/// The synthetic group holding every untitled design (UD22, chosen).
pub const UNSAVED_GROUP: &str = "Unsaved";

/// One open design as the tree sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesignEntry {
    /// The document's stable id (its entity id), so a tab reorder or close never mis-targets.
    pub id: u64,
    /// The tab's name.
    pub name: SharedString,
    /// The file's folder; `None` for an untitled design.
    pub folder: Option<PathBuf>,
    /// The file's name with its extension; `None` for an untitled design.
    pub file: Option<SharedString>,
    /// Placed parts; `None` while the document cannot supply it (loading, failed).
    pub parts: Option<usize>,
    /// Logical nets; `None` while the document cannot supply it.
    pub nets: Option<usize>,
}

/// The cached project view the workspace feeds (UD22): the open designs in tab order, the active
/// index and the active design's Instrument-class part count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectView {
    pub designs: Vec<DesignEntry>,
    pub active: Option<usize>,
    /// Instrument-class placed parts of the active design (UQ27); `None` when unavailable.
    pub instruments: Option<usize>,
    /// The closed designs in the open designs' folders (UQ30).
    pub closed: Arc<ClosedDesigns>,
}

/// What a group is keyed by.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GroupKey {
    Folder(PathBuf),
    Unsaved,
}

/// A folder group: its name and the indices (into [`ProjectView::designs`]) of its designs, in
/// tab order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub key: GroupKey,
    pub name: SharedString,
    pub designs: Vec<usize>,
}

/// What a row is identified by; the collapsed state and the cursor key on it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RowKey {
    Group(GroupKey),
    /// A design, by its document id.
    Design(u64),
    /// A design that is not open, by its file.
    Closed(Arc<Path>),
}

/// One drawn row, in display order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: RowKey,
    pub label: SharedString,
    pub depth: usize,
    /// Its 1-based place among its siblings and their number.
    pub place: (usize, usize),
    /// A folder row's design count, open and closed; `None` hides it.
    pub count: Option<usize>,
    /// `Some(expanded)` when the row has a chevron.
    pub expanded: Option<bool>,
    /// The active design's row (marked with the mint dot).
    pub active: bool,
    /// The selected row: the active design.
    pub selected: bool,
}

impl ProjectView {
    /// The folder groups in order of first appearance in the tab list; untitled designs share
    /// one `Unsaved` group (UD22). Two folders that share a name stay two groups.
    pub fn groups(&self) -> Vec<Group> {
        let mut groups: Vec<Group> = Vec::new();
        for (index, design) in self.designs.iter().enumerate() {
            let key = design
                .folder
                .clone()
                .map_or(GroupKey::Unsaved, GroupKey::Folder);
            match groups.iter_mut().find(|group| group.key == key) {
                Some(group) => group.designs.push(index),
                None => groups.push(Group {
                    name: group_name(&key),
                    key,
                    designs: vec![index],
                }),
            }
        }
        groups
    }

    /// The folder groups and their designs: the open ones in tab order, then the closed ones by
    /// name. The search filters folder and design names; a folder whose own name matches keeps
    /// all its designs.
    pub fn rows(&self, query: &str, collapsed: &BTreeSet<RowKey>) -> Vec<Row> {
        let searching = !query.is_empty();
        let mut rows = Vec::new();
        let mut groups = 0;
        for group in self.groups() {
            let group_match = matches(query, &group.name);
            let designs: Vec<usize> = group
                .designs
                .iter()
                .copied()
                .filter(|&index| group_match || matches(query, &self.designs[index].name))
                .collect();
            let listed = match &group.key {
                GroupKey::Folder(folder) => self.closed.get(folder).map_or(&[][..], Vec::as_slice),
                GroupKey::Unsaved => &[],
            };
            let closed: Vec<_> = listed
                .iter()
                .filter(|design| group_match || matches(query, &design.name))
                .collect();
            let siblings = designs.len() + closed.len();
            if siblings == 0 {
                continue;
            }
            let key = RowKey::Group(group.key.clone());
            groups += 1;
            let expanded = searching || !collapsed.contains(&key);
            rows.push(Row {
                key,
                label: group.name.clone(),
                depth: 0,
                place: (groups, 0),
                count: Some(group.designs.len() + listed.len()),
                expanded: Some(expanded),
                active: false,
                selected: false,
            });
            if !expanded {
                continue;
            }
            for (n, index) in designs.iter().copied().enumerate() {
                let design = &self.designs[index];
                let active = self.active == Some(index);
                rows.push(Row {
                    key: RowKey::Design(design.id),
                    label: design.name.clone(),
                    depth: 1,
                    place: (n + 1, siblings),
                    count: None,
                    expanded: None,
                    active,
                    selected: active,
                });
            }
            for (n, design) in closed.into_iter().enumerate() {
                rows.push(Row {
                    key: RowKey::Closed(design.path.clone()),
                    label: design.name.clone(),
                    depth: 1,
                    place: (designs.len() + n + 1, siblings),
                    count: None,
                    expanded: None,
                    active: false,
                    selected: false,
                });
            }
        }
        for row in rows.iter_mut().filter(|row| row.depth == 0) {
            row.place.1 = groups;
        }
        rows
    }

    /// The active design, if any.
    pub fn active_design(&self) -> Option<&DesignEntry> {
        self.active.and_then(|index| self.designs.get(index))
    }
}

/// The rows to build of `len`: those in view with the pane scrolled by `offset`, for a pane as
/// high as the window at most, and the `cursor`'s, which the keyboard may bring into view. What
/// lies between is a gap of the same height, so a folder of thousands costs what a small one does.
fn built_rows(len: usize, cursor: Option<usize>, offset: f32, height: f32) -> Vec<Range<usize>> {
    let shown = (height / ROW_HEIGHT).ceil() as usize + 1;
    // A list that just got shorter is scrolled back only after this frame is built. The search
    // field may scroll above the rows, so they can start later than `offset` says, never earlier.
    let start = ((offset / ROW_HEIGHT) as usize)
        .saturating_sub(ROWS_BEFORE)
        .min(len.saturating_sub(shown + ROWS_BEFORE));
    let view = start..(start + shown + ROWS_BEFORE).min(len);
    match cursor {
        Some(at) if at < view.start => vec![at..at + 1, view],
        Some(at) if at >= view.end && at < len => vec![view, at..at + 1],
        _ => vec![view],
    }
}

/// The space rows that are not built would take.
fn gap(rows: Range<usize>) -> Option<AnyElement> {
    (!rows.is_empty()).then(|| {
        div()
            .flex_none()
            .h(px(ROW_HEIGHT * rows.len() as f32))
            .into_any_element()
    })
}

/// A folder group's name: the folder's own name, or its whole path when it has none (a root).
fn group_name(key: &GroupKey) -> SharedString {
    match key {
        GroupKey::Unsaved => UNSAVED_GROUP.into(),
        GroupKey::Folder(folder) => folder
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| folder.display().to_string())
            .into(),
    }
}

/// Whether `text` contains `query`, which is lower-cased, in any case. ASCII text is searched in
/// place: the Hierarchy asks for every part of a sheet on each key press.
pub(super) fn matches(query: &str, text: &str) -> bool {
    if text.is_ascii() {
        query.is_empty()
            || text
                .as_bytes()
                .windows(query.len())
                .any(|window| window.eq_ignore_ascii_case(query.as_bytes()))
    } else {
        text.to_lowercase().contains(query)
    }
}

/// What the tree tells the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectEvent {
    /// The design with this document id was activated by its row (UD22): the workspace calls
    /// `Workspace::activate`, the tab strip's path.
    Activate(u64),
    /// A closed design's row was activated: the workspace opens the file as `Open…` does.
    Open(Arc<Path>),
}

/// The Project pane view (UD22, UD24).
pub struct ProjectPane {
    view: ProjectView,
    search: Entity<TextField>,
    /// The search text, trimmed and lower-cased.
    query: String,
    collapsed: BTreeSet<RowKey>,
    /// The rows drawn now, in display order; rebuilt when the view, the search or a chevron
    /// changes.
    rows: Rc<Vec<Row>>,
    /// The rows as they were when the last single click or first click of a double click ended.
    clicked_rows: Rc<Vec<Row>>,
    row_rebuilds: u64,
    rows_built: usize,
    tree_focus: FocusHandle,
    /// The row the arrow keys last reached or a click last hit; see [`Self::cursor_index`].
    cursor: Option<RowKey>,
    /// Keeps the focused tree's cursor row in view (`None`: the search field, when it scrolls).
    reveal: Reveal<Option<RowKey>>,
    /// Whether the pane is too short to keep the search field fixed; from its last layout.
    short: Rc<Cell<bool>>,
    last_active: Option<u64>,
    renders: u64,
    theme_observer: ThemeObserver,
    _search_subscription: Subscription,
}

impl EventEmitter<ProjectEvent> for ProjectPane {}

impl ProjectPane {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextField::new("Find a design", "Find a design", cx).chromeless());
        let subscription =
            cx.subscribe(
                &search,
                |this, field, event: &TextFieldEvent, cx| match event {
                    TextFieldEvent::Changed => {
                        let next = normalize(field.read(cx).text());
                        if this.query != next {
                            this.query = next;
                            this.rebuild_rows();
                            cx.notify();
                        }
                    }
                    TextFieldEvent::Cancel => {
                        if !field.read(cx).text().is_empty() {
                            field.update(cx, |field, cx| field.set_text_in("", None, cx));
                            if !this.query.is_empty() {
                                this.query.clear();
                                this.rebuild_rows();
                                cx.notify();
                            }
                        }
                    }
                    TextFieldEvent::Submit => {}
                },
            );
        Self {
            view: ProjectView::default(),
            search,
            query: String::new(),
            collapsed: BTreeSet::new(),
            rows: Rc::default(),
            clicked_rows: Rc::default(),
            row_rebuilds: 0,
            rows_built: 0,
            // The search field has index 0, so the tree follows it.
            tree_focus: cx.focus_handle().tab_index(1),
            cursor: None,
            reveal: Reveal::new(),
            short: Rc::default(),
            last_active: None,
            renders: 0,
            theme_observer: ThemeObserver::default(),
            _search_subscription: subscription,
        }
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// The cached project view.
    pub fn view(&self) -> &ProjectView {
        &self.view
    }

    /// The search field (a UINV12 stop).
    pub fn search_field(&self) -> &Entity<TextField> {
        &self.search
    }

    /// Whether GPUI focus is on the search field or the tree.
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.search.read(cx).focus_handle(cx).is_focused(window)
            || self.tree_focus.is_focused(window)
    }

    /// The search text, trimmed and lower-cased.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The rows drawn now, in display order.
    pub fn visible_rows(&self) -> &[Row] {
        &self.rows
    }

    /// How many times the list of rows was rebuilt.
    pub fn row_rebuilds(&self) -> u64 {
        self.row_rebuilds
    }

    /// How many rows the last render built.
    pub fn rows_built(&self) -> usize {
        self.rows_built
    }

    fn rebuild_rows(&mut self) {
        self.row_rebuilds += 1;
        self.rows = Rc::new(self.view.rows(&self.query, &self.collapsed));
    }

    /// The tree's one focus handle (a UINV12 stop while it has rows, UD24).
    pub fn tree_focus(&self) -> &FocusHandle {
        &self.tree_focus
    }

    /// The display index of the row the keyboard acts on: the cursor's row while it is drawn,
    /// else the selected row, else the first.
    pub fn cursor_index(&self) -> Option<usize> {
        let rows = &self.rows;
        self.cursor
            .as_ref()
            .and_then(|key| rows.iter().position(|row| row.key == *key))
            .or_else(|| rows.iter().position(|row| row.selected))
            .or(if rows.is_empty() { None } else { Some(0) })
    }

    fn set_cursor(&mut self, key: RowKey, cx: &mut Context<Self>) {
        if self.cursor.as_ref() != Some(&key) {
            self.cursor = Some(key);
            cx.notify();
        }
    }

    /// Moves the cursor one row up or down, stopping at the ends.
    fn move_cursor(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(at) = self.cursor_index() else {
            return;
        };
        let next = if down {
            (at + 1).min(self.rows.len() - 1)
        } else {
            at.saturating_sub(1)
        };
        self.set_cursor(self.rows[next].key.clone(), cx);
    }

    /// Replaces the cached view; notifies only when it changed. The design that just became
    /// active expands by itself, and so does its folder (UD22).
    pub fn set_view(&mut self, view: ProjectView, cx: &mut Context<Self>) {
        if self.view == view {
            return;
        }
        // Counts change with every placed part, and the rows of a large folder do not.
        let same_rows = self.view.active == view.active
            && self.view.closed == view.closed
            && self.view.designs.len() == view.designs.len()
            && std::iter::zip(&self.view.designs, &view.designs)
                .all(|(a, b)| (a.id, &a.name, &a.folder) == (b.id, &b.name, &b.folder));
        self.view = view;
        if same_rows {
            cx.notify();
            return;
        }
        let active = self.view.active_design().map(|design| design.id);
        if active != self.last_active {
            self.last_active = active;
            // The cursor follows the newly active design, unless it is already on its row.
            if self.cursor != active.map(RowKey::Design) {
                self.cursor = None;
            }
            if let Some(index) = self.view.active
                && let Some(group) = self
                    .view
                    .groups()
                    .into_iter()
                    .find(|group| group.designs.contains(&index))
            {
                self.collapsed.remove(&RowKey::Group(group.key));
            }
        }
        // Vanished folders leave with their designs.
        let live: BTreeSet<RowKey> = self
            .view
            .groups()
            .into_iter()
            .map(|group| RowKey::Group(group.key))
            .collect();
        self.collapsed.retain(|key| live.contains(key));
        self.rebuild_rows();
        cx.notify();
    }

    /// Expands or collapses a row; only rows with a chevron change. A cursor on a row that a
    /// collapse hides moves to the collapsed row.
    pub fn set_expanded(&mut self, key: &RowKey, expanded: bool, cx: &mut Context<Self>) {
        if !self
            .rows
            .iter()
            .any(|row| row.key == *key && row.expanded.is_some())
        {
            return;
        }
        let cursor = self.cursor_index().map(|at| self.rows[at].key.clone());
        let changed = if expanded {
            self.collapsed.remove(key)
        } else {
            self.collapsed.insert(key.clone())
        };
        if changed {
            self.rebuild_rows();
            if let Some(cursor) = cursor
                && !self.rows.iter().any(|row| row.key == cursor)
            {
                self.cursor = Some(key.clone());
            }
            cx.notify();
        }
    }

    /// Activates a row (Enter, Space or a pointer press and release on its label): a design asks
    /// the workspace to activate it; a folder expands or collapses.
    pub fn activate_row(&mut self, key: &RowKey, cx: &mut Context<Self>) {
        match key {
            RowKey::Design(id) => cx.emit(ProjectEvent::Activate(*id)),
            RowKey::Closed(path) => cx.emit(ProjectEvent::Open(path.clone())),
            RowKey::Group(_) => self.toggle(key, cx),
        }
    }

    /// Whether a click on `key`'s row, drawn at `n`, was meant for it. The first click of a double
    /// click may have moved another row under the pointer, which the second must leave alone.
    fn accepts_click(&mut self, event: &ClickEvent, n: usize, key: &RowKey) -> bool {
        if event.click_count() <= 1 {
            self.clicked_rows = self.rows.clone();
            return true;
        }
        self.clicked_rows.get(n).is_some_and(|row| row.key == *key)
    }

    fn toggle(&mut self, key: &RowKey, cx: &mut Context<Self>) {
        let expanded = !self.collapsed.contains(key);
        self.set_expanded(key, !expanded, cx);
    }

    fn on_tree_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if event.keystroke.modifiers.modified() {
            return false;
        }
        match event.keystroke.key.as_str() {
            "up" => self.move_cursor(false, cx),
            "down" => self.move_cursor(true, cx),
            key @ ("enter" | "space" | "left" | "right") if !event.is_held => {
                let Some(at) = self.cursor_index() else {
                    return false;
                };
                let row = &self.rows[at].key.clone();
                match key {
                    "left" => self.set_expanded(row, false, cx),
                    "right" => self.set_expanded(row, true, cx),
                    _ => {
                        self.set_cursor(row.clone(), cx);
                        self.activate_row(row, cx);
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn render_row(
        &self,
        n: usize,
        row: &Row,
        (cursor, ring): (bool, bool),
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = cx.entity().downgrade();
        let prefix = "project";
        let (selector, icon) = match row.key {
            RowKey::Group(_) => (format!("{prefix}-group-{n}"), "folder-open"),
            RowKey::Design(_) => (format!("{prefix}-design-{n}"), "file"),
            RowKey::Closed(_) => (format!("{prefix}-closed-{n}"), "file"),
        };
        let closed = matches!(row.key, RowKey::Closed(_));
        let group = SharedString::from(format!("{prefix}-row-{n}"));
        // Keyed by what the row is, not where: a press must not carry over to another file when
        // a folder read moves the rows.
        let row_id = match &row.key {
            RowKey::Group(key) => format!("{prefix}-group-{key:?}"),
            RowKey::Design(id) => format!("{prefix}-design-{id}"),
            RowKey::Closed(path) => format!("{prefix}-closed-{path:?}"),
        };

        // The chevron is its own button beside the label, so a press on it never reaches the
        // row's activation.
        let chevron = row.expanded.map(|expanded| {
            let handler: ClickHandler = {
                let (pane, key) = (pane.clone(), row.key.clone());
                Rc::new(move |event, _, cx| {
                    let _ = pane.update(cx, |pane, cx| {
                        if pane.accepts_click(event, n, &key) {
                            pane.toggle(&key, cx);
                        }
                    });
                })
            };
            let chevron_id: ElementId = format!("{row_id}-chevron").into();
            let element = div()
                .id(chevron_id.clone())
                .debug_selector(move || format!("{prefix}-chevron-{n}"))
                .role(Role::Button)
                .aria_label(SharedString::from(format!(
                    "{} {}",
                    if expanded { "Collapse" } else { "Expand" },
                    row.label
                )))
                .aria_expanded(expanded)
                .flex_none()
                .w(px(ROW_INDENT))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(
                    Icon::new(if expanded {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    })
                    .size(px(CHEVRON_SIZE)),
                );
            activation(element, &chevron_id, Some(handler), window, cx).into_any_element()
        });
        let spacer = || {
            div()
                .flex_none()
                .w(px(ROW_INDENT))
                .h_full()
                .into_any_element()
        };
        let label_id: ElementId = format!("{row_id}-label").into();
        let label_handler: ClickHandler = {
            let (pane, key) = (pane, row.key.clone());
            Rc::new(move |event, _, cx| {
                let _ = pane.update(cx, |pane, cx| {
                    if !pane.accepts_click(event, n, &key) {
                        return;
                    }
                    pane.set_cursor(key.clone(), cx);
                    pane.activate_row(&key, cx);
                });
            })
        };
        let label = div()
            .id(label_id.clone())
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
            .child(Icon::new(icon).size(px(ROW_ICON_SIZE)))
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
                    .text_color(theme::color(if closed {
                        active.text_secondary
                    } else {
                        active.text_primary
                    }))
                    .child(row.label.clone()),
            )
            .when_some(row.count, |label, count| {
                label.child(
                    div()
                        .flex_none()
                        .font_family(fonts::MONO)
                        .text_size(px(10.5))
                        // UQ1/UD20: the study's `text/muted` takes `text/secondary`.
                        .text_color(theme::color(active.text_secondary))
                        .child(count.to_string()),
                )
            })
            .when(row.active, |label| {
                label.child(
                    div()
                        .debug_selector(move || format!("{prefix}-active-dot"))
                        .flex_none()
                        .size(px(ACTIVE_DOT))
                        .rounded_full()
                        .bg(theme::color(active.accent_mint)),
                )
            });
        let label = activation(label, &label_id, Some(label_handler), window, cx);

        let fill_selector = format!("{selector}-fill");
        let fill = row_fill(row.selected, ring, group.clone(), active)
            .debug_selector(move || fill_selector.clone());

        let mut element = div()
            .id(ElementId::Name(row_id.into()))
            .debug_selector(move || selector.clone())
            .group(group)
            .role(Role::TreeItem)
            .aria_label(row.label.clone())
            .aria_level(row.depth + 1)
            .aria_position_in_set(row.place.0)
            .aria_size_of_set(row.place.1)
            .when(closed, |row| row.aria_description("not open"))
            .aria_selected(row.selected)
            .relative()
            .flex_none()
            .h(px(ROW_HEIGHT))
            .flex()
            .flex_row()
            .items_center();
        if let Some(expanded) = row.expanded {
            element = element.aria_expanded(expanded);
        }
        if cursor {
            element = element.aria_active_descendant();
        }
        no_pointer_focus(element)
            .child(fill)
            .children(guides(row.depth, active))
            .child(chevron.unwrap_or_else(spacer))
            .child(label)
            .into_any_element()
    }

    fn render_card(&self, active: &'static Theme) -> Option<AnyElement> {
        let design = self.view.active_design()?;
        let stat = |label: &'static str, value: usize| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(card_label(label, active))
                .child(
                    div()
                        .font_family(fonts::MONO)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(11.5))
                        .text_color(theme::color(active.text_primary))
                        .child(value.to_string()),
                )
        };
        let stats = [
            ("PARTS", design.parts),
            ("NETS", design.nets),
            ("INSTRUMENTS", self.view.instruments),
        ];
        let has_stats = stats.iter().any(|(_, value)| value.is_some());
        let rule = || div().flex_none().h(px(1.0)).bg(theme::color(active.rule));
        Some(
            div()
                .id("project-summary")
                .debug_selector(|| "project-summary".to_owned())
                .flex_none()
                .p(px(14.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .rounded(px(CARD_RADIUS))
                .bg(theme::color(active.bg_inset))
                .border_1()
                .border_color(theme::color(active.rule))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family(fonts::UI)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(13.0))
                                .text_color(theme::color(active.text_primary))
                                .child(SHEET_LABEL),
                        )
                        .child(
                            div()
                                .font_family(fonts::UI)
                                .text_size(px(11.0))
                                // UQ1/UD20: Gray `text/secondary` on `bg/inset` is 4.43:1.
                                .text_color(theme::color(active.text_primary))
                                .child(SHEET_KIND),
                        ),
                )
                .when(has_stats || design.file.is_some(), |card| {
                    card.child(rule())
                })
                .when(has_stats, |card| {
                    card.child(
                        div().flex().flex_row().gap(px(20.0)).children(
                            stats
                                .into_iter()
                                .filter_map(|(label, value)| value.map(|value| stat(label, value))),
                        ),
                    )
                })
                .when_some(design.file.clone(), |card, file| {
                    card.when(has_stats, |card| card.child(rule())).child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(card_label("FILE", active))
                            .child(
                                div()
                                    .truncate()
                                    .font_family(fonts::MONO)
                                    .text_size(px(10.5))
                                    .text_color(theme::color(active.text_primary))
                                    .child(file),
                            ),
                    )
                })
                .into_any_element(),
        )
    }
}

/// The search field at the top of a tree; `prefix` starts its `debug_selector`.
pub(super) fn render_search(
    prefix: &'static str,
    field: &Entity<TextField>,
    active: &'static Theme,
) -> gpui::Div {
    div()
        .debug_selector(move || format!("{prefix}-search"))
        .flex_none()
        .mt(px(8.0))
        .mx(px(PANE_INSET))
        .h(px(SEARCH_HEIGHT))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .pl(px(8.0))
        .pr(px(2.0))
        .rounded(px(SEARCH_RADIUS))
        .bg(theme::color(active.bg_inset))
        .border_1()
        .border_color(theme::color(active.rule))
        .font_family(fonts::UI)
        .text_size(px(12.0))
        // The field with its own padding and ring then just fills the box.
        .line_height(px(14.0))
        .child(Icon::new("search").size(px(ROW_ICON_SIZE)))
        .child(div().flex_1().min_w_0().child(field.clone()))
}

/// Moves focus from a tree that has just lost its last row to its `search` field, since an empty
/// tree is no focus stop (UINV12). Deferred, and only if the tree still has focus by then.
pub(super) fn leave_empty_tree(
    tree: FocusHandle,
    search: FocusHandle,
    window: &mut Window,
    cx: &mut App,
) {
    window.defer(cx, move |window, cx| {
        if tree.is_focused(window) {
            window.focus(&search, cx);
        }
    });
}

/// The line shown in place of a tree's rows.
pub(super) fn render_empty(
    prefix: &'static str,
    hint: &'static str,
    active: &'static Theme,
) -> impl IntoElement {
    div()
        .id(ElementId::Name(format!("{prefix}-empty").into()))
        .debug_selector(move || format!("{prefix}-empty"))
        .flex_none()
        .py(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .font_family(fonts::UI)
        .text_size(px(11.0))
        // UQ1/UD20: `text/secondary` on `bg/panel` keeps 4.5:1 in both themes.
        .text_color(theme::color(active.text_secondary))
        .child(hint)
}

/// The guide lines of a row at `depth`, one per level (UK17).
pub(super) fn guides(depth: usize, active: &'static Theme) -> impl Iterator<Item = gpui::Div> {
    let mut line = theme::color(active.text_muted);
    line.a *= GUIDE_OPACITY;
    (0..depth).map(move |_| {
        div()
            .flex_none()
            .w(px(ROW_INDENT))
            .h_full()
            .pl(px(ROW_INDENT / 2.0))
            .child(div().w(px(1.0)).h_full().bg(line))
    })
}

/// A row's hover, selection and focus fill. The row, which names itself `group`, is clickable
/// over its whole height; the fill is 1 px shorter at each end, so a hovered row never touches
/// the selected one (UINV20).
pub(super) fn row_fill(
    selected: bool,
    ring: bool,
    group: SharedString,
    active: &'static Theme,
) -> gpui::Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .top(px((ROW_HEIGHT - ROW_FILL_HEIGHT) / 2.0))
        .h(px(ROW_FILL_HEIGHT))
        .rounded(px(ROW_RADIUS))
        .map(|fill| {
            if selected {
                fill.bg(theme::color(active.bg_raised))
            } else {
                fill.group_hover(group, |style| style.bg(theme::color(active.bg_card)))
            }
        })
        .when(ring, |fill| fill.child(focus_ring(ROW_RADIUS, active)))
}

/// A summary-card label: Source Code Pro at UK7's 9.5 px floor. The card is `bg/inset`, where
/// Gray `text/secondary` is 4.43:1, so it takes `text/primary` (UQ1, UD20) and the small
/// SemiBold mono caps mark it as a label.
fn card_label(label: &'static str, active: &'static Theme) -> impl IntoElement {
    div()
        .font_family(fonts::MONO)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(9.5))
        .text_color(theme::color(active.text_primary))
        .child(label)
}

pub(super) fn normalize(text: &str) -> String {
    text.trim().to_lowercase()
}

impl Render for ProjectPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let empty = self.rows.is_empty();
        let cursor = self.cursor_index();
        let tree_focused = self.tree_focus.is_focused(window);
        let ring = tree_focused && window.last_input_was_keyboard();
        if empty && tree_focused {
            let search = self.search.read(cx).focus_handle(cx);
            leave_empty_tree(self.tree_focus.clone(), search, window, cx);
        }
        let short = self.short.get();
        if !tree_focused && !(short && self.holds_focus(window, cx)) {
            self.reveal.reset();
        }
        let view = cx.entity_id();
        let built = built_rows(
            self.rows.len(),
            cursor,
            -f32::from(self.reveal.offset()),
            f32::from(window.viewport_size().height),
        );
        self.rows_built = built.iter().map(Range::len).sum();
        let mut next = 0;
        let mut rows: Vec<AnyElement> = Vec::with_capacity(self.rows_built + built.len() + 1);
        for range in built {
            rows.extend(gap(next..range.start));
            next = range.end;
            rows.extend(range.map(|n| {
                let row = &self.rows[n];
                if cursor != Some(n) {
                    return self.render_row(n, row, (false, false), active, window, cx);
                }
                let element = self.render_row(n, row, (true, ring), active, window, cx);
                let (focus, key) = (self.tree_focus.clone(), row.key.clone());
                self.reveal
                    .row(element, view, move |window| {
                        focus.is_focused(window).then(|| Some(key.clone()))
                    })
                    .into_any_element()
            }));
        }
        rows.extend(gap(next..self.rows.len()));
        let card = self.render_card(active);
        let prefix = "project";
        let tree = div()
            .id(ElementId::Name(format!("{prefix}-tree").into()))
            .debug_selector(move || format!("{prefix}-tree"))
            .role(Role::Tree)
            .aria_label("Designs")
            // An empty tree is not a stop.
            .track_focus(&self.tree_focus.clone().tab_stop(!empty))
            .on_key_down(cx.listener(|pane, event: &KeyDownEvent, _, cx| {
                if pane.on_tree_key(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .flex_none()
            .mt(px(4.0))
            .px(px(TREE_INSET))
            .pt(px(2.0))
            .pb(px(8.0))
            .flex()
            .flex_col()
            .children(rows)
            .when(empty, |tree| {
                tree.child(render_empty(
                    prefix,
                    if self.view.designs.is_empty() {
                        "No designs are open."
                    } else {
                        "No designs match."
                    },
                    active,
                ))
            });
        let search = render_search(prefix, &self.search, active);
        let (fixed, scrolled) = if short {
            let focus = self.search.read(cx).focus_handle(cx);
            let search = self.reveal.row(search, view, move |window| {
                focus.is_focused(window).then_some(None)
            });
            (None, Some(search))
        } else {
            (Some(search), None)
        };
        let measured = self.short.clone();
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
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
            )
            .children(fixed)
            .child(
                // The rows and the card scroll together, so a short pane still reaches both;
                // with room to spare the card sits at the bottom.
                self.reveal
                    .area(ElementId::Name(format!("{prefix}-scroll").into()))
                    .debug_selector(move || format!("{prefix}-scroll"))
                    .children(scrolled)
                    .child(no_pointer_focus(tree))
                    .when_some(card, |area, card| {
                        area.child(
                            div()
                                .flex_none()
                                .mt_auto()
                                .px(px(PANE_INSET))
                                .pb(px(PANE_INSET))
                                .child(card),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn design(id: u64, name: &str, path: Option<&str>) -> DesignEntry {
        DesignEntry {
            id,
            name: name.to_owned().into(),
            folder: path.and_then(|path| Path::new(path).parent().map(Path::to_path_buf)),
            file: path.and_then(|path| {
                Path::new(path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned().into())
            }),
            parts: Some(3),
            nets: Some(2),
        }
    }

    fn view(designs: Vec<DesignEntry>, active: Option<usize>) -> ProjectView {
        ProjectView {
            designs,
            active,
            instruments: Some(1),
            closed: Arc::default(),
        }
    }

    fn labels(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|row| row.label.to_string()).collect()
    }

    fn project(v: &ProjectView, query: &str, collapsed: &BTreeSet<RowKey>) -> Vec<Row> {
        v.rows(query, collapsed)
    }

    /// UTC-project-tree, UD22: groups follow first appearance across folders, untitled designs
    /// share `Unsaved`, and the order never depends on anything but the tab list.
    #[test]
    fn ud22_groups_in_first_appearance_order_with_unsaved() {
        let v = view(
            vec![
                design(1, "x", Some("/w/a/x.omnia")),
                design(2, "y", Some("/w/b/y.omnia")),
                design(3, "z", Some("/w/a/z.omnia")),
                design(4, "Untitled 1", None),
                design(5, "Untitled 2", None),
            ],
            Some(1),
        );
        let groups = v.groups();
        let names: Vec<_> = groups.iter().map(|g| g.name.to_string()).collect();
        assert_eq!(names, ["a", "b", "Unsaved"]);
        assert_eq!(groups[0].designs, [0, 2]);
        assert_eq!(groups[2].designs, [3, 4]);
        let rows = project(&v, "", &BTreeSet::new());
        assert_eq!(
            labels(&rows),
            [
                "a",
                "x",
                "z",
                "b",
                "y",
                "Unsaved",
                "Untitled 1",
                "Untitled 2"
            ]
        );
        // Folder counts are the open designs; only the active design is marked and selected, and
        // no design expands (UD24: Hierarchy covers the sheet).
        assert_eq!(rows[0].count, Some(2));
        assert_eq!(rows[3].count, Some(1));
        assert_eq!(rows[5].count, Some(2));
        assert_eq!(rows.iter().filter(|row| row.active).count(), 1);
        assert_eq!(rows.iter().filter(|row| row.selected).count(), 1);
        assert!(rows[4].active && rows[4].selected);
        assert!(
            rows.iter()
                .filter(|row| matches!(row.key, RowKey::Design(_)))
                .all(|row| row.expanded.is_none())
        );
    }

    /// UD22: a count the document does not supply is hidden, never a placeholder.
    #[test]
    fn ud22_unavailable_counts_are_hidden() {
        let mut loading = design(1, "x", Some("/w/a/x.omnia"));
        loading.parts = None;
        loading.nets = None;
        let v = ProjectView {
            designs: vec![loading],
            active: Some(0),
            instruments: None,
            closed: Arc::default(),
        };
        assert_eq!(
            project(&v, "", &BTreeSet::new())[0].count,
            Some(1),
            "the folder count is the open designs"
        );
    }

    /// UD22: the search filters folder and design names, keeps a matching folder's designs, and
    /// never changes the active design.
    #[test]
    fn ud22_search_filters_and_keeps_the_active_design() {
        let v = view(
            vec![
                design(1, "x", Some("/w/a/x.omnia")),
                design(2, "y", Some("/w/b/y.omnia")),
                design(3, "z", Some("/w/a/z.omnia")),
            ],
            Some(1),
        );
        let none = BTreeSet::new();
        assert_eq!(labels(&project(&v, "z", &none)), ["a", "z"]);
        // A folder match keeps all of its designs.
        assert_eq!(labels(&project(&v, "a", &none)), ["a", "x", "z"]);
        // Sheets are not listed here (UD24), so they match nothing.
        assert!(project(&v, "sheet", &none).is_empty());
        assert!(project(&v, "nothing", &none).is_empty());
        assert_eq!(v.active, Some(1));
        // The search is case-insensitive.
        assert_eq!(
            labels(&project(&v, "Z".to_lowercase().as_str(), &none)),
            ["a", "z"]
        );
    }

    /// Collapsed rows contribute no rows; a search shows matches whatever the chevrons say.
    #[test]
    fn ud22_collapsed_rows_hide_children_but_a_search_still_finds_matches() {
        let v = view(
            vec![
                design(1, "x", Some("/w/a/x.omnia")),
                design(2, "y", Some("/w/b/y.omnia")),
            ],
            Some(1),
        );
        let collapsed = BTreeSet::from([RowKey::Group(GroupKey::Folder("/w/a".into()))]);
        let rows = project(&v, "", &collapsed);
        assert_eq!(labels(&rows), ["a", "b", "y"]);
        assert_eq!(rows[0].expanded, Some(false));
        assert_eq!(labels(&project(&v, "x", &collapsed)), ["a", "x"]);
    }

    /// UQ30: closed designs follow the open ones of their folder, in the search and the folder's
    /// count too, and every row knows its place.
    #[test]
    fn uq30_closed_designs_follow_the_open_ones() {
        use crate::panels::project_files::ClosedDesign;
        let closed = |folder: &str, names: &[&str]| {
            let design = |name: &&str| ClosedDesign {
                path: Path::new(folder).join(format!("{name}.omnia")).into(),
                name: name.to_string().into(),
            };
            (folder.into(), names.iter().map(design).collect())
        };
        let v = ProjectView {
            closed: Arc::new(ClosedDesigns::from([
                closed("/w/a", &["amp", "bias"]),
                closed("/w/b", &[]),
            ])),
            ..view(
                vec![
                    design(1, "x", Some("/w/a/x.omnia")),
                    design(2, "y", Some("/w/b/y.omnia")),
                    design(3, "Untitled 1", None),
                ],
                Some(0),
            )
        };
        let none = BTreeSet::new();
        let rows = project(&v, "", &none);
        let all = ["a", "x", "amp", "bias", "b", "y", "Unsaved", "Untitled 1"];
        assert_eq!(labels(&rows), all);
        let places: Vec<_> = rows.iter().map(|row| row.place).collect();
        let (one, only) = ((1, 3), (1, 1));
        assert_eq!(
            places,
            [one, one, (2, 3), (3, 3), (2, 3), only, (3, 3), only]
        );
        assert_eq!(rows[0].count, Some(3), "open and closed");
        assert_eq!(
            rows[2].key,
            RowKey::Closed(Path::new("/w/a/amp.omnia").into())
        );
        assert!(!rows[2].active && !rows[2].selected);
        assert_eq!(labels(&project(&v, "bia", &none)), ["a", "bias"]);
        let collapsed = BTreeSet::from([RowKey::Group(GroupKey::Folder("/w/a".into()))]);
        assert_eq!(labels(&project(&v, "", &collapsed))[..2], ["a", "b"]);
    }

    /// Every row that can be in view is built, at any scroll offset, and so is the cursor's.
    #[test]
    fn ud24_built_rows_cover_the_view_and_the_cursor() {
        let height = 300.0;
        for len in [0usize, 1, 5, 40, 5_000] {
            // The rows start up to 50 below the top of what scrolls.
            for top in [6.0, 50.0] {
                let end = (len as f32 * ROW_HEIGHT + top - height).max(0.0);
                for offset in [0.0, 10.0, 77.0, end / 2.0, end] {
                    let offset = offset.min(end);
                    for cursor in [None, Some(0), Some(len / 2), Some(len.saturating_sub(1))] {
                        let cursor = cursor.filter(|&at| at < len);
                        let built = built_rows(len, cursor, offset, height);
                        let has = |n: usize| built.iter().any(|range| range.contains(&n));
                        for n in 0..len {
                            let y = top + n as f32 * ROW_HEIGHT - offset;
                            if y + ROW_HEIGHT > 0.0 && y < height {
                                assert!(has(n), "row {n} of {len} at {offset}");
                            }
                        }
                        assert!(cursor.is_none_or(has));
                        assert!(built.iter().map(Range::len).sum::<usize>() <= 20);
                        assert!(built.windows(2).all(|pair| pair[0].end <= pair[1].start));
                    }
                }
            }
            // Scrolled past a list that has just got shorter: its last rows are built.
            assert!(len == 0 || built_rows(len, None, 1.0e6, height)[0].contains(&(len - 1)));
        }
    }

    /// Two folders that share a name stay two groups, in tab order.
    #[test]
    fn ud22_same_named_folders_are_distinct_groups() {
        let v = view(
            vec![
                design(1, "x", Some("/one/a/x.omnia")),
                design(2, "y", Some("/two/a/y.omnia")),
            ],
            None,
        );
        let rows = project(&v, "", &BTreeSet::new());
        assert_eq!(labels(&rows), ["a", "x", "a", "y"]);
        assert!(rows.iter().all(|row| !row.active));
    }

    /// UINV1/UD20 with UQ1's substitutions: every text pair the pane draws keeps 4.5:1 in both
    /// themes.
    #[test]
    fn uk15_project_text_pairs_meet_contrast_in_both_themes() {
        use crate::theme::contrast_ratio;
        for (name, t) in [
            ("Graphite", &omnia_theme::GRAPHITE),
            ("Gray", &omnia_theme::GRAY),
        ] {
            for (pair, fg, bg) in [
                ("name on panel", t.text_primary, t.bg_panel),
                ("name on hover", t.text_primary, t.bg_card),
                (
                    "count and closed name on hover",
                    t.text_secondary,
                    t.bg_card,
                ),
                ("name on selected", t.text_primary, t.bg_raised),
                (
                    "count and closed name on panel",
                    t.text_secondary,
                    t.bg_panel,
                ),
                ("count on selected", t.text_secondary, t.bg_raised),
                ("card label and kind on inset", t.text_primary, t.bg_inset),
                ("card value on inset", t.text_primary, t.bg_inset),
                ("search text on inset", t.text_primary, t.bg_inset),
                ("empty state on panel", t.text_secondary, t.bg_panel),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(ratio >= 4.5, "{name} {pair}: {ratio:.2}");
            }
        }
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;
    use crate::{
        document::Document,
        panels::{project_files::tests::TestDir, toolbox::ToolboxTab},
        shell::test_support::*,
        theme::{ThemeChoice, set_choice},
        workspace::Workspace,
    };
    use gpui::{TestAppContext, VisualTestContext};
    use omnia_doc::{Doc, Orient, Pt};
    use omnia_parts::Catalog;

    const ROOT: &str = "/omnia-u73";

    struct Fx {
        workspace: Entity<Workspace>,
        pane: Entity<ProjectPane>,
    }

    fn fixture(h: &H, cx: &mut VisualTestContext) -> Fx {
        cx.update(|_, cx| {
            let toolbox = h.workspace.read(cx).toolbox().unwrap().read(cx);
            Fx {
                workspace: h.workspace.clone(),
                pane: toolbox.project_pane().clone(),
            }
        })
    }

    fn open_file(fx: &Fx, rel: &str, cx: &mut VisualTestContext) {
        let path = PathBuf::from(format!("{ROOT}/{rel}"));
        let name = Document::name_for_path(&path);
        cx.update(|window, cx| {
            fx.workspace.update(cx, |ws, cx| {
                let doc = cx.new(|_| Doc::new());
                ws.open_doc(doc, Some(path), name, window, cx);
            })
        });
        cx.run_until_parked();
    }

    fn new_untitled(fx: &Fx, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            fx.workspace.update(cx, |ws, cx| {
                ws.new_document(window, cx);
            })
        });
        cx.run_until_parked();
    }

    fn close_tab(fx: &Fx, index: usize, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            fx.workspace
                .update(cx, |ws, cx| ws.close_tab(index, window, cx))
        });
        cx.run_until_parked();
    }

    /// The window as UTC-project-tree starts it: `a/x`, `b/y`, `a/z` and an untitled design, with
    /// the initial untitled tab closed so the order is the spec's. Active: the untitled design.
    fn utc_docs(fx: &Fx, cx: &mut VisualTestContext) {
        open_file(fx, "a/x.omnia", cx);
        open_file(fx, "b/y.omnia", cx);
        open_file(fx, "a/z.omnia", cx);
        close_tab(fx, 0, cx);
        new_untitled(fx, cx);
    }

    /// Opens the Toolbox on Project through the keyboard and the pointer, ending in mouse
    /// modality with focus on the sheet.
    fn open_project(h: &H, cx: &mut VisualTestContext) {
        to_keyboard(h, cx);
        keys(cx, "ctrl-1");
        to_mouse(h, cx);
        click_on(cx, "toolbox-tab-project");
        assert!(
            cx.debug_bounds("project-tree").is_some(),
            "Project is drawn"
        );
    }

    fn rows(fx: &Fx, cx: &mut VisualTestContext) -> Vec<Row> {
        cx.update(|_, cx| fx.pane.read(cx).visible_rows().to_vec())
    }

    fn labels(fx: &Fx, cx: &mut VisualTestContext) -> Vec<String> {
        rows(fx, cx)
            .iter()
            .map(|row| row.label.to_string())
            .collect()
    }

    fn row_index(fx: &Fx, label: &str, cx: &mut VisualTestContext) -> usize {
        rows(fx, cx)
            .iter()
            .position(|row| row.label == label)
            .unwrap_or_else(|| panic!("no row {label}"))
    }

    /// The `debug_selector` of the row at display index `n` (UD22 Selectors).
    fn selector(fx: &Fx, n: usize, cx: &mut VisualTestContext) -> String {
        match rows(fx, cx)[n].key {
            RowKey::Group(_) => format!("project-group-{n}"),
            RowKey::Design(_) => format!("project-design-{n}"),
            RowKey::Closed(_) => format!("project-closed-{n}"),
        }
    }

    fn click_row(fx: &Fx, label: &str, cx: &mut VisualTestContext) {
        let n = row_index(fx, label, cx);
        let selector = selector(fx, n, cx);
        click_on(cx, &selector);
    }

    fn click_chevron(fx: &Fx, label: &str, cx: &mut VisualTestContext) {
        let n = row_index(fx, label, cx);
        click_on(cx, &format!("project-chevron-{n}"));
    }

    fn active_name(fx: &Fx, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| {
            let ws = fx.workspace.read(cx);
            ws.active_document().unwrap().read(cx).name().to_string()
        })
    }

    fn active_index(fx: &Fx, cx: &mut VisualTestContext) -> Option<usize> {
        cx.update(|_, cx| fx.workspace.read(cx).active_index())
    }

    /// Places `id` in the active document and syncs its counts the way a canvas edit does.
    fn place(fx: &Fx, id: &str, designator: &str, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            let document = fx.workspace.read(cx).active_document().unwrap().clone();
            let doc = document.read(cx).doc().clone();
            doc.update(cx, |doc, cx| {
                let command = Catalog::builtin()
                    .place_command_with_value(
                        id,
                        Pt::ZERO,
                        Orient::IDENTITY,
                        designator.into(),
                        None,
                    )
                    .expect("part places");
                doc.apply(command).expect("part applies");
                cx.notify();
            });
            document.update(cx, |document, cx| document.sync(cx));
        });
        cx.run_until_parked();
    }

    fn focus(handle: &FocusHandle, cx: &mut VisualTestContext) {
        let handle = handle.clone();
        cx.update(|window, cx| window.focus(&handle, cx));
        cx.run_until_parked();
    }

    fn is_focused(handle: &FocusHandle, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, _| handle.is_focused(window))
    }

    fn tree_focused(fx: &Fx, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| fx.pane.read(cx).tree_focus().is_focused(window))
    }

    /// The label of the row the keyboard acts on.
    fn cursor(fx: &Fx, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| {
            let pane = fx.pane.read(cx);
            pane.visible_rows()[pane.cursor_index().expect("a cursor")]
                .label
                .to_string()
        })
    }

    /// Moves the cursor to `label` with the arrow keys.
    fn arrow_to(fx: &Fx, label: &str, cx: &mut VisualTestContext) {
        let from = cx
            .update(|_, cx| fx.pane.read(cx).cursor_index())
            .expect("a cursor");
        let to = row_index(fx, label, cx);
        for _ in 0..from.abs_diff(to) {
            keys(cx, if to > from { "down" } else { "up" });
        }
        assert_eq!(cursor(fx, cx), label);
    }

    fn search_focus(fx: &Fx, cx: &mut VisualTestContext) -> FocusHandle {
        cx.update(|_, cx| fx.pane.read(cx).search_field().read(cx).focus_handle(cx))
    }

    /// How many times any open document's `SheetView` has painted. (The harness's `H` holds the
    /// first document's canvas, which these tests close.)
    fn sheet_paints(fx: &Fx, cx: &mut VisualTestContext) -> u64 {
        cx.update(|_, cx| {
            let ws = fx.workspace.read(cx);
            ws.documents()
                .iter()
                .map(|document| document.read(cx).canvas().read(cx).render_count())
                .sum()
        })
    }

    fn sheet_focused(fx: &Fx, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            let ws = fx.workspace.read(cx);
            ws.canvas()
                .unwrap()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        })
    }

    /// `(revision, history cursor, modified)` of every open document (UINV16).
    fn document_state(fx: &Fx, cx: &mut VisualTestContext) -> Vec<(u64, u64, bool)> {
        cx.update(|_, cx| {
            fx.workspace
                .read(cx)
                .documents()
                .iter()
                .map(|document| {
                    let document = document.read(cx);
                    let doc = document.doc().read(cx);
                    (
                        doc.revision(),
                        doc.history_cursor(),
                        document.is_modified(cx),
                    )
                })
                .collect()
        })
    }

    /// UTC-project-tree (UD22, UQ22): grouping and order, activation matching a tab-strip click,
    /// search, the empty state, a closed tab, and the UD22 Project selectors.
    #[gpui::test]
    fn utc_project_tree(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        utc_docs(&fx, cx);
        open_project(&h, cx);

        // Groups a (x, z), b (y), Unsaved (the untitled design), in first-appearance order. The
        // untitled design is active; Sheet 1 and Instruments are not listed (UD24).
        let all = ["a", "x", "z", "b", "y", "Unsaved", "Untitled 2"];
        assert_eq!(labels(&fx, cx), all);
        for selector in [
            "toolbox-pane",
            "project-search",
            "project-tree",
            "project-group-0",
            "project-design-1",
            "project-chevron-0",
            "project-summary",
            "project-active-dot",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector} is drawn");
        }
        assert!(cx.debug_bounds("project-empty").is_none());

        // Activating `y` by its row gives the same active tab, focus and design as a click on
        // its tab (tabs: x, y, z, Untitled 2).
        click_row(&fx, "y", cx);
        let via_row = (
            active_index(&fx, cx),
            active_name(&fx, cx),
            sheet_focused(&fx, cx),
        );
        assert_eq!(via_row.1, "y");
        click_on(cx, "tab-0");
        assert_eq!(active_name(&fx, cx), "x");
        click_on(cx, "tab-1");
        let via_tab = (
            active_index(&fx, cx),
            active_name(&fx, cx),
            sheet_focused(&fx, cx),
        );
        assert_eq!(via_row, via_tab, "a row and its tab activate the same way");

        // The dot and the selection moved to `y`; the rows did not change.
        assert_eq!(labels(&fx, cx), all);
        let marked: Vec<_> = rows(&fx, cx)
            .into_iter()
            .filter(|row| row.active && row.selected)
            .map(|row| row.label.to_string())
            .collect();
        assert_eq!(marked, ["y"]);

        // Search "z": only `a` and `z` remain and the active design is unchanged.
        click_on(cx, "project-search");
        cx.simulate_input("z");
        cx.run_until_parked();
        assert_eq!(labels(&fx, cx), ["a", "z"]);
        assert_eq!(
            active_name(&fx, cx),
            "y",
            "search never changes the active design"
        );
        assert!(
            cx.debug_bounds("project-summary").is_some(),
            "the card stays"
        );

        // An unmatched search shows the quiet empty state and no rows; Esc clears it.
        cx.simulate_input("-nothing");
        cx.run_until_parked();
        assert!(labels(&fx, cx).is_empty());
        assert!(cx.debug_bounds("project-empty").is_some());
        assert!(cx.debug_bounds("project-group-0").is_none());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(labels(&fx, cx), all);
        assert!(cx.debug_bounds("project-empty").is_none());
        assert_eq!(active_name(&fx, cx), "y");

        // Closing `x` (tab 0) removes its row; its folder keeps `z` and the count follows.
        close_tab(&fx, 0, cx);
        assert_eq!(
            labels(&fx, cx),
            ["b", "y", "a", "z", "Unsaved", "Untitled 2"]
        );
        assert_eq!(rows(&fx, cx)[2].count, Some(1));

        // Closing the last design shows the empty state with no rows and no card.
        while cx.update(|_, cx| !fx.workspace.read(cx).documents().is_empty()) {
            close_tab(&fx, 0, cx);
        }
        // (The last close returns to Home, so the pane itself is not drawn; its view is empty.)
        assert!(labels(&fx, cx).is_empty());
        assert!(cx.update(|_, cx| fx.pane.read(cx).view().active_design().is_none()));
    }

    /// UD22: a rename, a Save As into another folder (with and without a new name) and count
    /// changes reach the pane; the Instruments count is Instrument-class parts (UQ27); an
    /// untitled design has no file line and no count is invented.
    #[gpui::test]
    fn ud22_project_follows_rename_save_as_and_counts(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        open_project(&h, cx);
        assert_eq!(labels(&fx, cx), ["Unsaved", "Untitled 1"]);
        let view = cx.update(|_, cx| fx.pane.read(cx).view().clone());
        assert_eq!(view.designs[0].file, None, "untitled: no file line");
        assert_eq!(view.designs[0].folder, None);
        let counts = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let view = fx.pane.read(cx).view();
                (view.designs[0].parts, view.instruments)
            })
        };
        assert_eq!(counts(cx), (Some(0), Some(0)));

        // Counts follow placed parts; Instruments counts the Instrument symbol class.
        place(&fx, "omnia:resistor", "R1", cx);
        assert_eq!(counts(cx), (Some(1), Some(0)));
        place(&fx, "omnia:multimeter", "XMM1", cx);
        assert_eq!(counts(cx), (Some(2), Some(1)));

        // Save As: the untitled design leaves `Unsaved` for its folder.
        let document = cx.update(|_, cx| fx.workspace.read(cx).active_document().unwrap().clone());
        let save_as = |rel: &str, cx: &mut VisualTestContext| {
            let path = PathBuf::from(format!("{ROOT}/{rel}"));
            cx.update(|_, cx| {
                document.update(cx, |document, cx| {
                    document.set_path(path, cx);
                    document.mark_saved(cx);
                })
            });
            cx.run_until_parked();
        };
        save_as("a/osc.omnia", cx);
        assert_eq!(labels(&fx, cx), ["a", "osc"]);

        // The same file name in another folder: no rename event, but a new group.
        save_as("b/osc.omnia", cx);
        assert_eq!(labels(&fx, cx), ["b", "osc"]);

        // A rename: the design row takes the new name.
        save_as("b/filter.omnia", cx);
        assert_eq!(labels(&fx, cx), ["b", "filter"]);
        let view = cx.update(|_, cx| fx.pane.read(cx).view().clone());
        assert_eq!(
            view.designs[0].file.as_ref().map(|file| file.to_string()),
            Some("filter.omnia".to_owned())
        );
        assert!(cx.debug_bounds("project-summary").is_some());
    }

    /// UTC-project-tree, UG15, UQ14, UINV15, UINV16: row hover, chevron expand and search typing
    /// paint `SheetView` 0 times; a hidden pane renders 0 times; view state is not document data.
    #[gpui::test]
    fn ud22_project_pointer_costs_and_view_state_is_not_document_data(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        utc_docs(&fx, cx);
        click_on(cx, "tab-0");
        let documents_before = document_state(&fx, cx);
        open_project(&h, cx);
        assert!(sheet_focused(&fx, cx));

        // Hover across every row, the search box and the card: 0 sheet paints.
        let before = sheet_paints(&fx, cx);
        for n in 0..labels(&fx, cx).len() {
            let selector = selector(&fx, n, cx);
            move_to(cx, &selector);
        }
        move_to(cx, "project-search");
        move_to(cx, "project-summary");
        assert_eq!(sheet_paints(&fx, cx) - before, 0, "row hover");

        // Collapse and expand with the chevrons: 0 paints, no focus move, no activation.
        click_chevron(&fx, "b", cx);
        assert_eq!(
            labels(&fx, cx),
            ["a", "x", "z", "b", "Unsaved", "Untitled 2"],
            "the folder `b` is collapsed"
        );
        click_chevron(&fx, "a", cx);
        assert_eq!(
            labels(&fx, cx),
            ["a", "b", "Unsaved", "Untitled 2"],
            "collapsing a folder hides its designs and their rows"
        );
        click_chevron(&fx, "a", cx);
        click_chevron(&fx, "b", cx);
        assert_eq!(labels(&fx, cx).len(), 7);
        assert_eq!(active_name(&fx, cx), "x", "chevrons never activate");
        assert_eq!(sheet_paints(&fx, cx) - before, 0, "expand and collapse");
        assert!(sheet_focused(&fx, cx), "a pointer expand moves no focus");

        // Typing after the field has focus paints the sheet 0 times; taking focus by pointer
        // is the one counted UG15 refresh.
        let before_focus = sheet_paints(&fx, cx);
        click_on(cx, "project-search");
        let focus_paints = sheet_paints(&fx, cx) - before_focus;
        // UG15: `Window::focus` refreshes the window once, and the sheet repaints once more as
        // it loses focus; typing and the other steps below paint nothing.
        assert!(
            focus_paints <= 2,
            "{focus_paints} paints taking search focus"
        );
        // The first key switches to keyboard modality, which repaints the sheet once (UQ15);
        // count that apart from the typing.
        let before_modality = sheet_paints(&fx, cx);
        to_keyboard(&h, cx);
        assert!(
            sheet_paints(&fx, cx) - before_modality <= 1,
            "UQ15 modality paint"
        );
        let before_typing = sheet_paints(&fx, cx);
        cx.simulate_input("U");
        cx.simulate_keystrokes("backspace");
        cx.simulate_input("un");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| fx.pane.read(cx).query().to_owned()), "un");
        assert_eq!(labels(&fx, cx), ["Unsaved", "Untitled 2"]);
        assert_eq!(sheet_paints(&fx, cx) - before_typing, 0, "search typing");

        // UINV16: none of that changed a document.
        assert_eq!(document_state(&fx, cx), documents_before);

        // UINV15: with the pane hidden, document changes render it 0 times.
        click_on(cx, "toolbox-tab-hierarchy");
        let renders = cx.update(|_, cx| fx.pane.read(cx).render_count());
        place(&fx, "omnia:resistor", "R9", cx);
        new_untitled(&fx, cx);
        assert_eq!(
            cx.update(|_, cx| fx.pane.read(cx).render_count()),
            renders,
            "a hidden Project pane renders 0 times"
        );
        click_on(cx, "toolbox-tab-project");
        assert!(
            labels(&fx, cx).iter().any(|label| label == "Untitled 3"),
            "switching back shows the current designs"
        );
    }

    /// UINV12, UD24: the search field and the tree are one stop each before the tabs; Up and Down
    /// move the cursor and stop at the ends, Enter, Space, Left and Right act on its row, and a
    /// hidden pane has no stop. Arrow keys paint the sheet 0 times; each focus move costs at most
    /// one sheet refresh (UG15, UQ14).
    #[gpui::test]
    fn ud24_project_tree_is_one_stop_with_arrow_keys(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        utc_docs(&fx, cx);
        open_project(&h, cx);
        to_keyboard(&h, cx);
        let toolbox = cx.update(|_, cx| fx.workspace.read(cx).toolbox().unwrap().clone());
        let (close, first_tab) = cx.update(|_, cx| {
            let toolbox = toolbox.read(cx);
            (
                toolbox.close_focus().clone(),
                toolbox.tab_focus(ToolboxTab::Hierarchy).clone(),
            )
        });
        focus(&close, cx);

        let before = sheet_paints(&fx, cx);
        keys(cx, "tab");
        assert!(
            is_focused(&search_focus(&fx, cx), cx),
            "the search field is first"
        );
        keys(cx, "tab");
        assert!(tree_focused(&fx, cx), "the tree is one stop");
        keys(cx, "tab");
        assert!(is_focused(&first_tab, cx), "the tabs follow the tree");
        keys(cx, "shift-tab");
        assert!(tree_focused(&fx, cx));
        let paints = sheet_paints(&fx, cx) - before;
        assert!(paints <= 4, "{paints} sheet paints for 4 focus moves");

        // The cursor starts on the active design and stops at both ends.
        let before = sheet_paints(&fx, cx);
        assert_eq!(cursor(&fx, cx), "Untitled 2");
        keys(cx, "down");
        assert_eq!(cursor(&fx, cx), "Untitled 2", "the last row");
        for label in ["Unsaved", "y", "b", "z", "x", "a", "a"] {
            keys(cx, "up");
            assert_eq!(cursor(&fx, cx), label);
        }
        assert_eq!(active_name(&fx, cx), "Untitled 2", "arrows never activate");

        // Left on a folder collapses it, so Down skips its designs; Right restores them.
        keys(cx, "left");
        assert_eq!(labels(&fx, cx), ["a", "b", "y", "Unsaved", "Untitled 2"]);
        assert_eq!(cursor(&fx, cx), "a");
        keys(cx, "down");
        assert_eq!(cursor(&fx, cx), "b");
        keys(cx, "up right down");
        assert_eq!(cursor(&fx, cx), "x");

        // A chevron that hides the cursor's row moves the cursor to the folder.
        let a = RowKey::Group(GroupKey::Folder(format!("{ROOT}/a").into()));
        cx.update(|_, cx| {
            fx.pane
                .update(cx, |pane, cx| pane.set_expanded(&a, false, cx))
        });
        cx.run_until_parked();
        assert_eq!(cursor(&fx, cx), "a");
        keys(cx, "right");
        assert_eq!(sheet_paints(&fx, cx) - before, 0, "arrow keys");

        // Enter and Space on a design activate it through `Workspace::activate`; focus and the
        // cursor stay.
        for (label, key) in [("y", "enter"), ("z", "space")] {
            arrow_to(&fx, label, cx);
            let before = sheet_paints(&fx, cx);
            keys(cx, key);
            assert_eq!(active_name(&fx, cx), label);
            assert!(tree_focused(&fx, cx), "activation keeps focus");
            assert_eq!(cursor(&fx, cx), label);
            assert!(sheet_paints(&fx, cx) - before <= 2);
        }

        // Enter on a folder toggles it.
        arrow_to(&fx, "b", cx);
        keys(cx, "enter");
        assert!(!labels(&fx, cx).contains(&"y".to_owned()));
        keys(cx, "enter");
        assert!(labels(&fx, cx).contains(&"y".to_owned()));

        // An unmatched search leaves no rows and no tree stop.
        focus(&search_focus(&fx, cx), cx);
        cx.simulate_input("nothing");
        cx.run_until_parked();
        keys(cx, "tab");
        assert!(is_focused(&first_tab, cx), "an empty tree is not a stop");

        // Hidden: no stop of the pane is reached and it renders 0 times (UINV15).
        focus(&first_tab, cx);
        keys(cx, "enter");
        let renders = cx.update(|_, cx| fx.pane.read(cx).render_count());
        for _ in 0..4 {
            keys(cx, "shift-tab");
            assert!(!is_focused(&search_focus(&fx, cx), cx) && !tree_focused(&fx, cx));
        }
        assert_eq!(
            cx.update(|_, cx| fx.pane.read(cx).render_count()),
            renders,
            "a hidden Project pane renders 0 times"
        );
    }

    /// UINV20, UK17: a hovered row's fill stays 2 px from the selected row's, and the rows' click
    /// areas touch.
    #[gpui::test]
    fn uinv20_hovered_row_stays_clear_of_the_selected_one(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        utc_docs(&fx, cx);
        click_on(cx, "tab-0");
        open_project(&h, cx);
        for (n, above) in [(0, true), (2, false)] {
            let hovered = selector(&fx, n, cx);
            move_to(cx, &hovered);
            let area = rect(bounds(cx, &hovered));
            let selected = rect(bounds(cx, "project-design-1"));
            let fill = rect(bounds(cx, &format!("{hovered}-fill")));
            let selected_fill = rect(bounds(cx, "project-design-1-fill"));
            assert_eq!(fill.3, ROW_FILL_HEIGHT);
            if above {
                assert_eq!(area.1 + area.3, selected.1);
                assert_eq!(selected_fill.1 - (fill.1 + fill.3), 2.0);
            } else {
                assert_eq!(selected.1 + selected.3, area.1);
                assert_eq!(fill.1 - (selected_fill.1 + selected_fill.3), 2.0);
            }
        }
    }

    /// UD22 Hidden focus: switching tabs while the Project tree has focus moves focus to the
    /// selected tab.
    #[gpui::test]
    fn ud22_project_hidden_focus_moves_to_the_tab(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        utc_docs(&fx, cx);
        open_project(&h, cx);
        to_keyboard(&h, cx);
        let tree = cx.update(|_, cx| fx.pane.read(cx).tree_focus().clone());
        focus(&tree, cx);
        let toolbox = cx.update(|_, cx| fx.workspace.read(cx).toolbox().unwrap().clone());
        cx.update(|window, cx| {
            toolbox.update(cx, |toolbox, cx| {
                toolbox.set_tab(ToolboxTab::Visibility, Some(window), cx)
            })
        });
        cx.run_until_parked();
        let tab = cx.update(|_, cx| toolbox.read(cx).tab_focus(ToolboxTab::Visibility).clone());
        assert!(
            is_focused(&tab, cx),
            "focus moved to the newly selected tab"
        );
    }

    /// UTC-project-tree in both themes: the same rows, selectors and dot are drawn under Gray
    /// and Graphite, and the pane repaints on a theme change with the rows unchanged. (The side
    /// by side against the study boards is a visual check, U7.4.)
    #[gpui::test]
    fn ud22_project_draws_in_both_themes(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        utc_docs(&fx, cx);
        open_project(&h, cx);
        let expected = labels(&fx, cx);
        for choice in [ThemeChoice::Gray, ThemeChoice::Graphite] {
            cx.update(|_, cx| set_choice(choice, cx));
            cx.run_until_parked();
            assert_eq!(labels(&fx, cx), expected, "{choice:?}");
            for selector in [
                "project-search",
                "project-tree",
                "project-group-0",
                "project-design-1",
                "project-summary",
                "project-active-dot",
            ] {
                assert!(
                    cx.debug_bounds(selector).is_some(),
                    "{selector} is drawn in {choice:?}"
                );
            }
            // UK17: rows are 24 high with 22 high fills and a 16 px indent per level.
            let group = rect(bounds(cx, "project-group-0"));
            let design = rect(bounds(cx, "project-design-1"));
            assert_eq!((group.3, design.3), (ROW_HEIGHT, ROW_HEIGHT));
            assert_eq!(rect(bounds(cx, "project-design-1-fill")).3, ROW_FILL_HEIGHT);
            assert_eq!(rect(bounds(cx, "project-search")).3, SEARCH_HEIGHT);
        }
    }

    /// Opens `path` as `Open…` does, reading the file.
    fn open_path(fx: &Fx, path: PathBuf, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            fx.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![path], window, cx))
        });
        cx.run_until_parked();
    }

    fn reads(fx: &Fx, cx: &mut VisualTestContext) -> u64 {
        cx.update(|_, cx| fx.workspace.read(cx).project_folder_reads())
    }

    /// UQ30, UD24: the folder of an open design lists its closed designs; activating one opens
    /// it, by pointer or key, and closing it brings it back. One deleted since the folder was
    /// read gives the missing-file dialog (UTC-open-bad) and leaves the list.
    #[gpui::test]
    fn uq30_closed_designs_open_and_return(cx: &mut TestAppContext) {
        let dir = TestDir::new("open");
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        for name in ["x", "amp10", "amp2", "sub/deep"] {
            dir.design(&format!("{name}.omnia"));
        }
        open_path(&fx, dir.0.join("x.omnia"), cx);
        close_tab(&fx, 0, cx);
        assert_eq!(
            reads(&fx, cx),
            0,
            "no folder is read before Project is shown"
        );
        open_project(&h, cx);
        assert_eq!(reads(&fx, cx), 1);
        let folder = labels(&fx, cx)[0].clone();
        let folder = folder.as_str();
        assert_eq!(labels(&fx, cx), [folder, "x", "amp2", "amp10"]);
        assert_eq!(rows(&fx, cx)[0].count, Some(3));

        click_row(&fx, "amp10", cx);
        assert_eq!(active_name(&fx, cx), "amp10");
        assert_eq!(labels(&fx, cx), [folder, "x", "amp10", "amp2"]);
        let documents =
            |cx: &mut VisualTestContext| cx.update(|_, cx| fx.workspace.read(cx).documents().len());
        assert_eq!(documents(cx), 2);

        to_keyboard(&h, cx);
        let tree = cx.update(|_, cx| fx.pane.read(cx).tree_focus().clone());
        focus(&tree, cx);
        arrow_to(&fx, "amp2", cx);
        keys(cx, "enter");
        assert_eq!((active_name(&fx, cx).as_str(), documents(cx)), ("amp2", 3));
        assert_eq!(cursor(&fx, cx), "amp2");
        close_tab(&fx, 1, cx);
        assert_eq!(labels(&fx, cx), [folder, "x", "amp2", "amp10"]);

        // Deleted since: the dialog names the file, no tab stays and the row goes.
        std::fs::remove_file(dir.0.join("amp10.omnia")).unwrap();
        click_row(&fx, "amp10", cx);
        cx.update(|_, cx| {
            let (_, report) = fx.workspace.read(cx).front_file_error().expect("an error");
            assert!(report.error.is_missing());
            assert_eq!(report.path.as_deref(), Some(&*dir.0.join("amp10.omnia")));
        });
        assert_eq!(documents(cx), 2);
        assert_eq!(labels(&fx, cx), [folder, "x", "amp2"]);
    }

    /// UQ30, UB4: folders are read when the tab is shown and when a design is opened, saved or
    /// closed while it is, and at no other time.
    #[gpui::test]
    fn uq30_a_hidden_tab_reads_no_folder(cx: &mut TestAppContext) {
        let dir = TestDir::new("hidden");
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        for name in ["x", "y"] {
            dir.design(&format!("{name}.omnia"));
        }
        open_path(&fx, dir.0.join("x.omnia"), cx);
        open_project(&h, cx);
        let shown = reads(&fx, cx);
        assert_eq!(shown, 1);

        // An edit, a tab switch and an untitled design read nothing.
        place(&fx, "omnia:resistor", "R1", cx);
        click_on(cx, "tab-0");
        new_untitled(&fx, cx);
        assert_eq!(reads(&fx, cx), shown);

        // A save does, and finds what another program added.
        dir.design("z.omnia");
        let document = cx.update(|_, cx| fx.workspace.read(cx).documents()[1].clone());
        cx.update(|_, cx| document.update(cx, |document, cx| document.mark_saved(cx)));
        cx.run_until_parked();
        assert_eq!(reads(&fx, cx), shown + 1);
        assert!(labels(&fx, cx).contains(&"z".to_owned()));

        // Shown again without any other change: another program may have added a file.
        click_on(cx, "toolbox-tab-visibility");
        click_on(cx, "toolbox-tab-project");
        assert_eq!(reads(&fx, cx), shown + 2);

        for hide in ["toolbox-tab-visibility", "toolbox-tab-hierarchy"] {
            click_on(cx, hide);
            let before = reads(&fx, cx);
            open_path(&fx, dir.0.join("y.omnia"), cx);
            cx.update(|_, cx| document.update(cx, |document, cx| document.mark_saved(cx)));
            let last = cx.update(|_, cx| fx.workspace.read(cx).documents().len() - 1);
            close_tab(&fx, last, cx);
            assert_eq!(reads(&fx, cx), before, "{hide}");
            click_on(cx, "toolbox-tab-project");
            assert_eq!(reads(&fx, cx), before + 1, "{hide}: shown again");
        }
    }

    /// An unreadable folder keeps its open design and lists nothing else.
    #[cfg(unix)]
    #[gpui::test]
    fn uq30_an_unreadable_folder_lists_only_its_open_design(cx: &mut TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TestDir::new("locked");
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        for name in ["x", "y"] {
            dir.design(&format!("{name}.omnia"));
        }
        open_path(&fx, dir.0.join("x.omnia"), cx);
        close_tab(&fx, 0, cx);
        let set =
            |mode| std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(mode)).unwrap();
        // Without the right to list it; root may list anything, so there is nothing to test.
        set(0o300);
        let locked = std::fs::read_dir(&dir.0).is_err();
        open_project(&h, cx);
        let listed = labels(&fx, cx);
        let error = cx.update(|_, cx| fx.workspace.read(cx).front_file_error().is_some());
        set(0o700);
        if locked {
            assert_eq!(listed[1..], ["x"]);
            assert!(!error, "no dialog");
        }
    }

    /// UB10, UD24: of a folder with 5,000 designs only the rows near those in view are built,
    /// and the last one is reached by scrolling and by key.
    #[gpui::test]
    fn uq30_five_thousand_files_build_only_the_rows_in_view(cx: &mut TestAppContext) {
        use gpui::{ScrollDelta, ScrollEvent, point};
        const FILES: usize = 5_000;
        let dir = TestDir::new("many");
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let first = dir.design("d0.omnia");
        for n in 1..FILES {
            std::fs::write(dir.0.join(format!("d{n}.omnia")), "").unwrap();
        }
        open_path(&fx, first, cx);
        close_tab(&fx, 0, cx);
        open_project(&h, cx);
        let all = rows(&fx, cx);
        assert_eq!(all.len(), FILES + 1);
        assert_eq!(all[0].count, Some(FILES));
        assert_eq!(all[FILES].label, format!("d{}", FILES - 1));
        let built = |cx: &mut VisualTestContext| cx.update(|_, cx| fx.pane.read(cx).rows_built());
        // A window of 900 has room for 38 rows.
        assert!(built(cx) <= 45, "{} rows built", built(cx));
        let last = format!("project-closed-{FILES}");
        let last: &'static str = last.leak();
        assert!(cx.debug_bounds(last).is_none());

        let area = bounds(cx, "project-scroll");
        let scroll = |by: f32, cx: &mut VisualTestContext| {
            cx.simulate_event(ScrollEvent {
                position: area.center(),
                delta: ScrollDelta::Pixels(point(px(0.0), px(by))),
                ..Default::default()
            });
            cx.run_until_parked();
        };
        scroll(-60_000.0, cx);
        assert!(built(cx) <= 45);
        // The rows across the middle of the pane are drawn where the scroll put them.
        let middle = (60_000.0 / ROW_HEIGHT) as usize + 5;
        let row = bounds(cx, format!("project-closed-{middle}").leak());
        assert!(area.contains(&row.center()), "row {middle} at {row:?}");
        scroll(-1.0e6, cx);
        assert!(built(cx) <= 45);
        assert!(area.contains(&bounds(cx, last).center()), "the last row");
        scroll(1.0e6, cx);

        // The search narrows a scrolled list, and the cursor is brought back into view.
        to_keyboard(&h, cx);
        let tree = cx.update(|_, cx| fx.pane.read(cx).tree_focus().clone());
        focus(&tree, cx);
        scroll(-1.0e6, cx);
        assert_eq!(cursor(&fx, cx), "d0");
        keys(cx, "down");
        let row = bounds(cx, "project-closed-2");
        assert!(area.contains(&row.center()), "the cursor's row at {row:?}");
        scroll(-1.0e6, cx);
        focus(&search_focus(&fx, cx), cx);
        cx.simulate_input("d4999");
        cx.run_until_parked();
        assert_eq!(labels(&fx, cx)[1..], ["d4999"]);
        assert!(area.contains(&bounds(cx, "project-closed-1").center()));
    }

    /// Rows move when a design opens or a folder is read again: the second click of a double
    /// click, and the release of a press, must not act on the file now under the pointer.
    #[gpui::test]
    fn uq30_a_click_acts_on_the_file_it_began_on(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
        let dir = TestDir::new("clicks");
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        for name in ["x", "b", "c"] {
            dir.design(&format!("{name}.omnia"));
        }
        open_path(&fx, dir.0.join("x.omnia"), cx);
        close_tab(&fx, 0, cx);
        open_project(&h, cx);
        assert_eq!(labels(&fx, cx)[1..], ["x", "b", "c"]);
        let press = |position, click_count, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(position, None, Modifiers::none());
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                click_count,
                ..Default::default()
            });
        };
        let release = |position, click_count, cx: &mut VisualTestContext| {
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position,
                click_count,
                ..Default::default()
            });
            cx.run_until_parked();
        };
        let documents =
            |cx: &mut VisualTestContext| cx.update(|_, cx| fx.workspace.read(cx).documents().len());

        // `c` moves above `b`, which is then under the second click.
        let at = bounds(cx, "project-closed-3").center();
        for click in [1, 2] {
            press(at, click, cx);
            release(at, click, cx);
        }
        assert_eq!(labels(&fx, cx)[1..], ["x", "c", "b"]);
        assert_eq!((active_name(&fx, cx).as_str(), documents(cx)), ("c", 2));

        // Two quick clicks either side of the line between two rows are one double click to some
        // platforms; the second row did not move, so it takes its click.
        let line = bounds(cx, "project-design-2").top();
        for (y, click, name) in [(line - px(2.0), 1, "x"), (line + px(2.0), 2, "c")] {
            let at = gpui::point(at.x, y);
            press(at, click, cx);
            release(at, click, cx);
            assert_eq!(active_name(&fx, cx), name);
        }

        // `a` appears at the pressed place, and `b` moves down.
        let at = bounds(cx, "project-closed-3").center();
        press(at, 1, cx);
        dir.design("a.omnia");
        let document = cx.update(|_, cx| fx.workspace.read(cx).active_document().unwrap().clone());
        cx.update(|_, cx| document.update(cx, |document, cx| document.mark_saved(cx)));
        cx.run_until_parked();
        assert_eq!(labels(&fx, cx)[1..], ["x", "c", "a", "b"]);
        release(at, 1, cx);
        assert_eq!((active_name(&fx, cx).as_str(), documents(cx)), ("c", 2));
        // The next whole click works.
        press(at, 1, cx);
        release(at, 1, cx);
        assert_eq!((active_name(&fx, cx).as_str(), documents(cx)), ("a", 3));
    }

    /// The same for a folder row that an opening design moves under the pointer.
    #[cfg(unix)]
    #[gpui::test]
    fn uq30_a_double_click_does_not_collapse_the_next_folder(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
        let dir = TestDir::new("double");
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        for path in ["a/x.omnia", "b/y.omnia"] {
            open_path(&fx, dir.design(path), cx);
        }
        close_tab(&fx, 0, cx);
        dir.design("a/z.omnia");
        std::os::unix::fs::symlink("z.omnia", dir.0.join("a/link.omnia")).unwrap();
        open_project(&h, cx);
        assert_eq!(labels(&fx, cx), ["a", "x", "link", "z", "b", "y"]);
        let position = bounds(cx, "project-closed-3").center();
        cx.simulate_mouse_move(position, None, Modifiers::none());
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                click_count,
                ..Default::default()
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position,
                click_count,
                ..Default::default()
            });
            cx.run_until_parked();
        }
        assert_eq!(labels(&fx, cx), ["a", "x", "z", "b", "y"], "b stays open");
        assert_eq!(active_name(&fx, cx), "z");
    }

    /// UD24, UB4: a workspace whose window was hidden before its first frame does no tree work
    /// until the window is shown, unless it is only ever rendered to an image.
    #[gpui::test]
    fn ud24_a_window_hidden_from_the_start_waits(cx: &mut TestAppContext) {
        use crate::{keymap, shell::Shell, theme::ActiveTheme};
        use gpui::WindowVisibility;
        cx.update(|cx| {
            ActiveTheme::install(cx);
            cx.bind_keys(keymap::default_bindings());
        });
        for unseen in [false, true] {
            let dir = TestDir::new("unseen");
            let path = dir.design("x.omnia");
            let mut created = None;
            let (shell, cx) = cx.add_window_view(|window, cx| {
                let workspace = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
                if unseen {
                    workspace.update(cx, |workspace, _| workspace.draw_unseen());
                }
                created = Some(workspace.clone());
                Shell::new_on_home(workspace, None, window, cx)
            });
            let window = cx.update(|window, _| window.window_handle());
            cx.simulate_resize(gpui::size(px(1440.0), px(900.0)));
            cx.simulate_window_visibility_change(window, WindowVisibility::Hidden);
            let workspace = created.expect("a workspace");
            cx.update(|window, cx| {
                shell.update(cx, |shell, cx| shell.show_workspace(window, cx));
                workspace.update(cx, |ws, cx| {
                    ws.open_paths(vec![path], window, cx);
                    ws.toggle_panel(crate::panels::Panel::Toolbox, cx);
                    let toolbox = ws.toolbox().unwrap().clone();
                    toolbox.update(cx, |toolbox, cx| {
                        toolbox.set_tab(ToolboxTab::Project, None, cx)
                    });
                });
            });
            cx.run_until_parked();
            let state = |cx: &mut VisualTestContext| {
                cx.update(|_, cx| {
                    let ws = workspace.read(cx);
                    let pane = ws.toolbox().unwrap().read(cx).project_pane().read(cx);
                    (ws.project_folder_reads(), pane.visible_rows().len())
                })
            };
            assert_eq!(state(cx), if unseen { (1, 2) } else { (0, 0) });
            dir.design("new.omnia");
            cx.simulate_window_visibility_change(window, WindowVisibility::Visible);
            cx.run_until_parked();
            if !unseen {
                assert_eq!(state(cx), (1, 3), "read when shown");
            }
        }
    }

    /// UQ30: the tab is shown again when Home, a hidden window or a small one gives it back, and
    /// its folders are read then. One Save As is one read, and a placed part none and no new rows.
    #[gpui::test]
    fn uq30_returning_to_the_screen_reads_again(cx: &mut TestAppContext) {
        use gpui::{WindowVisibility, size};
        let dir = TestDir::new("return");
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        open_path(&fx, dir.design("x.omnia"), cx);
        close_tab(&fx, 0, cx);
        open_project(&h, cx);
        let window = cx.update(|window, _| window.window_handle());
        for (n, case) in ["home", "hidden", "narrow"].into_iter().enumerate() {
            let before = reads(&fx, cx);
            for away in [true, false] {
                match case {
                    "home" => cx.update(|window, cx| {
                        h.shell.update(cx, |shell, cx| {
                            if away {
                                shell.show_home(window, cx)
                            } else {
                                shell.show_workspace(window, cx)
                            }
                        })
                    }),
                    "hidden" => cx.simulate_window_visibility_change(
                        window,
                        if away {
                            WindowVisibility::Hidden
                        } else {
                            WindowVisibility::Visible
                        },
                    ),
                    _ => cx.simulate_resize(size(px(if away { 500.0 } else { 1440.0 }), px(900.0))),
                }
                cx.run_until_parked();
                if away {
                    dir.design(&format!("new{n}.omnia"));
                    assert_eq!(reads(&fx, cx), before, "{case}: away");
                }
            }
            assert_eq!(reads(&fx, cx), before + 1, "{case}: back");
            assert_eq!(labels(&fx, cx).len(), n + 3, "{case}");
        }

        let before = reads(&fx, cx);
        let document = cx.update(|_, cx| fx.workspace.read(cx).active_document().unwrap().clone());
        let path = dir.design("z.omnia");
        cx.update(|_, cx| {
            document.update(cx, |document, cx| {
                document.set_path(path, cx);
                document.mark_saved(cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(reads(&fx, cx), before + 1, "Save As");
        assert_eq!(labels(&fx, cx)[1..], ["z", "new0", "new1", "new2", "x"]);

        let rebuilds = cx.update(|_, cx| fx.pane.read(cx).row_rebuilds());
        place(&fx, "omnia:resistor", "R1", cx);
        cx.update(|_, cx| {
            let pane = fx.pane.read(cx);
            assert_eq!(pane.view().active_design().unwrap().parts, Some(1));
            assert_eq!(pane.row_rebuilds(), rebuilds);
        });
        assert_eq!(reads(&fx, cx), before + 1);
    }
}
