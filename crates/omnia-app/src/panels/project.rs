//! The Toolbox's Project pane: the open designs as a tree, a search field and the Sheet summary
//! card (UD22, UK15, direction A).
//!
//! The tree is derived UI, not a project file (UQ3, UQ22). [`ProjectView`] is the cached input,
//! built by the workspace from the open documents on tab-list changes and the relevant
//! `DocumentEvent`s (the pane never reads a `Doc` itself, and nothing scans a directory).
//! [`ProjectView::rows`] turns it, the search text and the collapsed rows into the rows drawn:
//! one group per parent folder in order of first appearance in the tab list, untitled designs
//! sharing one `Unsaved` group (chosen), design rows with the active one marked, and under the
//! active design a "Sheet 1" row (UQ3, a UI label until sheets have names) and an Instruments
//! row counting placed parts of the Instrument symbol class (UQ27). A count the document does
//! not supply is hidden, never shown as a placeholder.
//!
//! Pointer activation uses the chrome button path (no GPUI focus move, no mouse-down refresh;
//! UG15, UG16, UQ14). A design row asks the workspace to activate that design, which is the tab
//! strip's `Workspace::activate` path; chevrons only expand or collapse. Folder and design rows
//! and the search field are UINV12 stops; Enter or Space activates, Left and Right collapse and
//! expand, and collapsed rows are not rendered so they contribute no stops. Only the mounted
//! pane exists (UINV15).
//!
//! While a search is typed, rows that match, and the rows above them, are drawn expanded whatever
//! the chevrons say (chosen: a collapsed group must not hide a match); the chevrons' own state is
//! kept and returns when the search is cleared.

use crate::{
    fonts,
    theme::{self, ThemeObserver},
    widgets::{
        button::{ClickHandler, activation},
        icon::Icon,
        text_field::{TextField, TextFieldEvent},
    },
};
use gpui::{
    AnyElement, App, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, IntoElement, KeyDownEvent, Render, Role, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use omnia_theme::Theme;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    rc::Rc,
};

/// Tree row height (UK15).
pub const ROW_HEIGHT: f32 = 30.0;
/// Indent per tree level (UK15).
pub const ROW_INDENT: f32 = 14.0;
/// Search field height (UK15).
pub const SEARCH_HEIGHT: f32 = 32.0;
/// Search field corner radius (UK15).
pub const SEARCH_RADIUS: f32 = 7.0;
/// Summary card corner radius (UK15).
pub const CARD_RADIUS: f32 = 10.0;
/// The active design's dot diameter (UK15).
pub const ACTIVE_DOT: f32 = 6.0;
/// Chevron icon size (UK15).
const CHEVRON_SIZE: f32 = 14.0;
/// Row icon size (UK15).
const ROW_ICON_SIZE: f32 = 16.0;

/// The UI label of the one sheet every design has until sheets have names (UQ3, UD22).
pub const SHEET_LABEL: &str = "Sheet 1";
/// The UI label of the active sheet's kind (UD22).
pub const SHEET_KIND: &str = "schematic";
/// The Instruments row's label.
pub const INSTRUMENTS_LABEL: &str = "Instruments";
/// The synthetic group holding every untitled design (UD22, chosen).
pub const UNSAVED_GROUP: &str = "Unsaved";

/// One open design as the Project tree sees it.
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

/// What an expandable row is identified by; collapsed state and focus handles key on it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RowKey {
    Group(GroupKey),
    Design(u64),
}

/// The kind of a drawn row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowKind {
    Group,
    /// A design row: its document id and its index in [`ProjectView::designs`].
    Design {
        id: u64,
        index: usize,
    },
    Sheet,
    Instruments,
}

/// One drawn row, in display order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    /// The key of a folder or design row (the rows that are UINV12 stops).
    pub key: Option<RowKey>,
    pub label: SharedString,
    pub depth: usize,
    /// A folder row's open-design count, or a sheet or Instruments row's count; `None` hides it.
    pub count: Option<usize>,
    /// `Some(expanded)` when the row has a chevron.
    pub expanded: Option<bool>,
    /// The active design's row (marked with the mint dot).
    pub active: bool,
    /// The selected row: the active design's Sheet 1.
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

    /// The rows to draw for `query` (already trimmed and lower-cased) with `collapsed` rows
    /// closed. The search filters folder, design and sheet names; a folder whose own name
    /// matches keeps all its designs, and the active design's rows follow a match on their own
    /// names. It never changes the active design.
    pub fn rows(&self, query: &str, collapsed: &BTreeSet<RowKey>) -> Vec<Row> {
        let searching = !query.is_empty();
        let mut rows = Vec::new();
        for group in self.groups() {
            let group_match = matches(query, &group.name);
            let designs: Vec<usize> = group
                .designs
                .iter()
                .copied()
                .filter(|&index| {
                    !searching
                        || group_match
                        || matches(query, &self.designs[index].name)
                        || (self.active == Some(index)
                            && (matches(query, SHEET_LABEL) || matches(query, INSTRUMENTS_LABEL)))
                })
                .collect();
            if designs.is_empty() {
                continue;
            }
            let group_key = RowKey::Group(group.key.clone());
            let group_expanded = searching || !collapsed.contains(&group_key);
            rows.push(Row {
                kind: RowKind::Group,
                key: Some(group_key),
                label: group.name.clone(),
                depth: 0,
                count: Some(group.designs.len()),
                expanded: Some(group_expanded),
                active: false,
                selected: false,
            });
            if !group_expanded {
                continue;
            }
            for index in designs {
                let design = &self.designs[index];
                let active = self.active == Some(index);
                let design_key = RowKey::Design(design.id);
                let design_expanded = active && (searching || !collapsed.contains(&design_key));
                rows.push(Row {
                    kind: RowKind::Design {
                        id: design.id,
                        index,
                    },
                    key: Some(design_key),
                    label: design.name.clone(),
                    depth: 1,
                    count: None,
                    expanded: active.then_some(design_expanded),
                    active,
                    selected: false,
                });
                if !design_expanded {
                    continue;
                }
                let own = !searching || group_match || matches(query, &design.name);
                if own || matches(query, SHEET_LABEL) {
                    rows.push(Row {
                        kind: RowKind::Sheet,
                        key: None,
                        label: SHEET_LABEL.into(),
                        depth: 2,
                        count: design.parts,
                        expanded: None,
                        active: false,
                        selected: true,
                    });
                }
                if own || matches(query, INSTRUMENTS_LABEL) {
                    rows.push(Row {
                        kind: RowKind::Instruments,
                        key: None,
                        label: INSTRUMENTS_LABEL.into(),
                        depth: 2,
                        count: self.instruments,
                        expanded: None,
                        active: false,
                        selected: false,
                    });
                }
            }
        }
        rows
    }

    /// The active design, if any.
    pub fn active_design(&self) -> Option<&DesignEntry> {
        self.active.and_then(|index| self.designs.get(index))
    }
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

fn matches(query: &str, text: &str) -> bool {
    query.is_empty() || text.to_lowercase().contains(query)
}

/// What the Project pane tells the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectEvent {
    /// The design with this document id was activated by its row (UD22): the workspace calls
    /// `Workspace::activate`, the tab strip's path.
    Activate(u64),
}

/// The Project pane view (UD22).
pub struct ProjectPane {
    view: ProjectView,
    search: Entity<TextField>,
    /// The search text, trimmed and lower-cased.
    query: String,
    collapsed: BTreeSet<RowKey>,
    focus: BTreeMap<RowKey, FocusHandle>,
    last_active: Option<u64>,
    renders: u64,
    theme_observer: ThemeObserver,
    _search_subscription: Subscription,
}

impl EventEmitter<ProjectEvent> for ProjectPane {}

impl ProjectPane {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search =
            cx.new(|cx| TextField::new("Search project", "Search project", cx).chromeless());
        let subscription =
            cx.subscribe(
                &search,
                |this, field, event: &TextFieldEvent, cx| match event {
                    TextFieldEvent::Changed => {
                        let next = normalize(field.read(cx).text());
                        if this.query != next {
                            this.query = next;
                            cx.notify();
                        }
                    }
                    TextFieldEvent::Cancel => {
                        if !field.read(cx).text().is_empty() {
                            field.update(cx, |field, cx| field.set_text_in("", None, cx));
                            if !this.query.is_empty() {
                                this.query.clear();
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
            focus: BTreeMap::new(),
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

    /// Whether GPUI focus is on the search field or a row.
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.search.read(cx).focus_handle(cx).is_focused(window)
            || self.focus.values().any(|focus| focus.is_focused(window))
    }

    /// The search text, trimmed and lower-cased.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The rows drawn now, in display order.
    pub fn visible_rows(&self) -> Vec<Row> {
        self.view.rows(&self.query, &self.collapsed)
    }

    /// The focus handle of the folder or design row at display index `n` (a UINV12 stop), once
    /// the pane has rendered it.
    pub fn row_focus(&self, n: usize) -> Option<FocusHandle> {
        let key = self.visible_rows().get(n)?.key.clone()?;
        self.focus.get(&key).cloned()
    }

    /// Replaces the cached view; notifies only when it changed. The design that just became
    /// active expands by itself, and so does its folder (UD22).
    pub fn set_view(&mut self, view: ProjectView, cx: &mut Context<Self>) {
        if self.view == view {
            return;
        }
        self.view = view;
        let active = self.view.active_design().map(|design| design.id);
        if active != self.last_active {
            self.last_active = active;
            if let Some(index) = self.view.active
                && let Some(design) = self.view.designs.get(index)
            {
                self.collapsed.remove(&RowKey::Design(design.id));
                if let Some(group) = self
                    .view
                    .groups()
                    .into_iter()
                    .find(|group| group.designs.contains(&index))
                {
                    self.collapsed.remove(&RowKey::Group(group.key));
                }
            }
        }
        // Rows of closed designs and vanished folders leave with them.
        let live: BTreeSet<RowKey> = self
            .view
            .groups()
            .into_iter()
            .map(|group| RowKey::Group(group.key))
            .chain(
                self.view
                    .designs
                    .iter()
                    .map(|design| RowKey::Design(design.id)),
            )
            .collect();
        self.collapsed.retain(|key| live.contains(key));
        self.focus.retain(|key, _| live.contains(key));
        cx.notify();
    }

    /// Expands or collapses a row; only rows with a chevron change.
    pub fn set_expanded(&mut self, key: &RowKey, expanded: bool, cx: &mut Context<Self>) {
        let has_chevron = self
            .visible_rows()
            .iter()
            .any(|row| row.key.as_ref() == Some(key) && row.expanded.is_some());
        if !has_chevron {
            return;
        }
        let changed = if expanded {
            self.collapsed.remove(key)
        } else {
            self.collapsed.insert(key.clone())
        };
        if changed {
            cx.notify();
        }
    }

    /// Activates a folder or design row (Enter, Space or a pointer press and release on its
    /// label): a design asks the workspace to activate it, a folder expands or collapses.
    pub fn activate_row(&mut self, key: &RowKey, cx: &mut Context<Self>) {
        match key {
            RowKey::Design(id) => cx.emit(ProjectEvent::Activate(*id)),
            RowKey::Group(_) => {
                let expanded = !self.collapsed.contains(key);
                self.set_expanded(key, !expanded, cx);
            }
        }
    }

    fn toggle(&mut self, key: &RowKey, cx: &mut Context<Self>) {
        let expanded = !self.collapsed.contains(key);
        self.set_expanded(key, !expanded, cx);
    }

    fn on_row_key(&mut self, key: &RowKey, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if event.is_held || event.keystroke.modifiers.modified() {
            return false;
        }
        match event.keystroke.key.as_str() {
            "enter" | "space" => self.activate_row(key, cx),
            "left" => self.set_expanded(key, false, cx),
            "right" => self.set_expanded(key, true, cx),
            _ => return false,
        }
        true
    }

    fn render_search(&self, active: &'static Theme) -> impl IntoElement {
        div()
            .debug_selector(|| "project-search".to_owned())
            .flex_none()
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
            .child(Icon::new("search").size(px(ROW_ICON_SIZE)))
            .child(div().flex_1().min_w_0().child(self.search.clone()))
    }

    fn render_row(
        &mut self,
        n: usize,
        row: &Row,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = cx.entity().downgrade();
        let selector = match row.kind {
            RowKind::Group => format!("project-group-{n}"),
            RowKind::Design { .. } => format!("project-design-{n}"),
            RowKind::Sheet => "project-sheet".to_owned(),
            RowKind::Instruments => "project-instruments".to_owned(),
        };
        let id = ElementId::Name(format!("project-row-{n}").into());
        let key = row.key.clone();
        let icon = match row.kind {
            RowKind::Group => "folder-open",
            RowKind::Design { .. } => "file",
            RowKind::Sheet => "components",
            RowKind::Instruments => "gauge",
        };

        // The chevron is its own button beside the label, so a press on it never reaches the
        // row's activation.
        let chevron = row.expanded.map(|expanded| {
            let key = key.clone().expect("a row with a chevron has a key");
            let handler: ClickHandler = {
                let pane = pane.clone();
                Rc::new(move |_, _, cx| {
                    let _ = pane.update(cx, |pane, cx| pane.toggle(&key, cx));
                })
            };
            let chevron_id: ElementId = format!("project-chevron-{n}").into();
            let element = div()
                .id(chevron_id.clone())
                .debug_selector(move || format!("project-chevron-{n}"))
                .role(Role::Button)
                .aria_label(if expanded {
                    SharedString::from(format!("Collapse {}", row.label))
                } else {
                    SharedString::from(format!("Expand {}", row.label))
                })
                .aria_expanded(expanded)
                .flex_none()
                .size(px(ROW_HEIGHT - 6.0))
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
                .size(px(ROW_HEIGHT - 6.0))
                .into_any_element()
        };

        let label_id: ElementId = format!("project-label-{n}").into();
        let label_handler: Option<ClickHandler> = key.clone().map(|key| {
            let pane = pane.clone();
            Rc::new(move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = pane.update(cx, |pane, cx| pane.activate_row(&key, cx));
            }) as ClickHandler
        });
        let weight = match row.kind {
            RowKind::Group => FontWeight::MEDIUM,
            _ if row.selected => FontWeight::MEDIUM,
            _ => FontWeight::NORMAL,
        };
        let label = div()
            .id(label_id.clone())
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .when(label_handler.is_some(), |label| label.cursor_pointer())
            .child(Icon::new(icon).size(px(ROW_ICON_SIZE)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(fonts::UI)
                    .font_weight(weight)
                    .text_size(px(12.5))
                    .text_color(theme::color(active.text_primary))
                    .child(row.label.clone()),
            )
            .when(row.active, |label| {
                label.child(
                    div()
                        .debug_selector(|| "project-active-dot".to_owned())
                        .flex_none()
                        .ml_auto()
                        .size(px(ACTIVE_DOT))
                        .rounded_full()
                        .bg(theme::color(active.accent_mint)),
                )
            });
        let label = activation(label, &label_id, label_handler, window, cx);

        let mut element = div()
            .id(id)
            .debug_selector(move || selector.clone())
            .role(Role::TreeItem)
            .aria_label(row.label.clone())
            .aria_level(row.depth + 1)
            .aria_selected(row.selected)
            .flex_none()
            .h(px(ROW_HEIGHT))
            .pl(px(row.depth as f32 * ROW_INDENT))
            .pr(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .rounded(px(6.0))
            // The focus ring replaces this transparent border when the row has keyboard focus
            // (UD20).
            .border_2()
            .border_color(gpui::transparent_black())
            .when(row.selected, |element| {
                element.bg(theme::color(active.bg_raised))
            })
            .when(!row.selected, |element| {
                element.hover(|style| style.bg(theme::color(active.bg_inset)))
            });
        if let Some(expanded) = row.expanded {
            element = element.aria_expanded(expanded);
        }
        if let Some(key) = key {
            let handle = self
                .focus
                .entry(key.clone())
                .or_insert_with(|| cx.focus_handle())
                .clone()
                .tab_index(n as isize + 1)
                .tab_stop(true);
            let pane = pane.clone();
            element = element
                .track_focus(&handle)
                .focus_visible(|style| style.border_color(theme::color(active.focus_ring)))
                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                    let handled = pane
                        .update(cx, |pane, cx| pane.on_row_key(&key, event, cx))
                        .unwrap_or(false);
                    if handled {
                        cx.stop_propagation();
                    }
                });
        }
        let element = crate::widgets::button::no_pointer_focus(element);
        element
            .child(chevron.unwrap_or_else(spacer))
            .child(label)
            .when_some(row.count, |element, count| {
                element.child(
                    div()
                        .flex_none()
                        .ml(px(6.0))
                        .font_family(fonts::MONO)
                        .text_size(px(10.5))
                        // UQ1/UD20: the study's `text/muted` takes `text/secondary`.
                        .text_color(theme::color(active.text_secondary))
                        .child(count.to_string()),
                )
            })
            .into_any_element()
    }

    fn render_empty(&self, active: &'static Theme) -> impl IntoElement {
        let hint = if self.view.designs.is_empty() {
            "No designs are open."
        } else {
            "No project items match."
        };
        div()
            .id("project-empty")
            .debug_selector(|| "project-empty".to_owned())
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

fn normalize(text: &str) -> String {
    text.trim().to_lowercase()
}

impl Render for ProjectPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let rows = self.visible_rows();
        let empty = rows.is_empty();
        let rows: Vec<AnyElement> = rows
            .iter()
            .enumerate()
            .map(|(n, row)| self.render_row(n, row, active, window, cx))
            .collect();
        let card = self.render_card(active);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_search(active))
            .child(
                div()
                    .id("project-tree")
                    .debug_selector(|| "project-tree".to_owned())
                    .role(Role::Tree)
                    .aria_label("Open designs")
                    .flex_1()
                    .min_h_0()
                    .mt(px(14.0))
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .children(rows)
                    .when(empty, |tree| tree.child(self.render_empty(active))),
            )
            .when_some(card, |pane, card| {
                pane.child(
                    div()
                        .flex_none()
                        .mt(px(12.0))
                        .h(px(1.0))
                        .bg(theme::color(active.rule)),
                )
                .child(
                    div()
                        .flex_none()
                        .mt(px(14.0))
                        .mb(px(10.0))
                        .font_family(fonts::HEADER)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(14.0))
                        .text_color(theme::color(active.text_primary))
                        .child("Sheet"),
                )
                .child(card)
            })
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
        }
    }

    fn labels(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|row| row.label.to_string()).collect()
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
        let rows = v.rows("", &BTreeSet::new());
        assert_eq!(
            labels(&rows),
            [
                "a",
                "x",
                "z",
                "b",
                "y",
                "Sheet 1",
                "Instruments",
                "Unsaved",
                "Untitled 1",
                "Untitled 2"
            ]
        );
        // Folder counts are the open designs; only the active design is marked and expanded.
        assert_eq!(rows[0].count, Some(2));
        assert_eq!(rows[3].count, Some(1));
        assert_eq!(rows[7].count, Some(2));
        assert_eq!(rows.iter().filter(|row| row.active).count(), 1);
        assert!(rows[4].active && rows[4].expanded == Some(true));
        assert_eq!(rows[1].expanded, None, "inactive designs have no chevron");
        assert_eq!(rows[5].count, Some(3));
        assert_eq!(rows[6].count, Some(1));
        assert!(rows[5].selected && !rows[6].selected);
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
        };
        let rows = v.rows("", &BTreeSet::new());
        assert_eq!(rows[2].label, SHEET_LABEL);
        assert_eq!(rows[2].count, None);
        assert_eq!(rows[3].count, None);
        assert_eq!(
            rows[0].count,
            Some(1),
            "the folder count is the open designs"
        );
    }

    /// UD22: the search filters folder, design and sheet names, keeps a matching folder's
    /// designs, and never changes the active design.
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
        assert_eq!(labels(&v.rows("z", &none)), ["a", "z"]);
        // A folder match keeps all of its designs.
        assert_eq!(labels(&v.rows("a", &none)), ["a", "x", "z"]);
        // A sheet match shows the active design and its Sheet row only.
        assert_eq!(labels(&v.rows("sheet", &none)), ["b", "y", "Sheet 1"]);
        assert_eq!(labels(&v.rows("instr", &none)), ["b", "y", "Instruments"]);
        assert!(v.rows("nothing", &none).is_empty());
        assert_eq!(v.active, Some(1));
        // The search is case-insensitive.
        assert_eq!(
            labels(&v.rows("Z".to_lowercase().as_str(), &none)),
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
        let mut collapsed = BTreeSet::new();
        collapsed.insert(RowKey::Group(GroupKey::Folder("/w/a".into())));
        collapsed.insert(RowKey::Design(2));
        assert_eq!(labels(&v.rows("", &collapsed)), ["a", "b", "y"]);
        let rows = v.rows("", &collapsed);
        assert_eq!(rows[0].expanded, Some(false));
        assert_eq!(rows[2].expanded, Some(false));
        assert_eq!(labels(&v.rows("x", &collapsed)), ["a", "x"]);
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
        let rows = v.rows("", &BTreeSet::new());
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
                ("name on hover", t.text_primary, t.bg_inset),
                ("name on selected", t.text_primary, t.bg_raised),
                ("count on panel", t.text_secondary, t.bg_panel),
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
        panels::toolbox::ToolboxTab,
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
        cx.update(|_, cx| Fx {
            workspace: h.workspace.clone(),
            pane: h
                .workspace
                .read(cx)
                .toolbox()
                .unwrap()
                .read(cx)
                .project_pane()
                .clone(),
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
        cx.update(|_, cx| fx.pane.read(cx).visible_rows())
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
        match rows(fx, cx)[n].kind {
            RowKind::Group => format!("project-group-{n}"),
            RowKind::Design { .. } => format!("project-design-{n}"),
            RowKind::Sheet => "project-sheet".to_owned(),
            RowKind::Instruments => "project-instruments".to_owned(),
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

    fn row_focus(fx: &Fx, label: &str, cx: &mut VisualTestContext) -> FocusHandle {
        let n = row_index(fx, label, cx);
        cx.update(|_, cx| fx.pane.read(cx).row_focus(n))
            .unwrap_or_else(|| panic!("row {label} has no focus handle"))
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
        // untitled design is active, so its rows follow it.
        assert_eq!(
            labels(&fx, cx),
            [
                "a",
                "x",
                "z",
                "b",
                "y",
                "Unsaved",
                "Untitled 2",
                "Sheet 1",
                "Instruments"
            ]
        );
        for selector in [
            "toolbox-pane",
            "project-search",
            "project-tree",
            "project-group-0",
            "project-design-1",
            "project-chevron-0",
            "project-chevron-6",
            "project-sheet",
            "project-instruments",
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

        // The dot and the sheet rows moved to `y`; the card follows.
        assert_eq!(
            labels(&fx, cx),
            [
                "a",
                "x",
                "z",
                "b",
                "y",
                "Sheet 1",
                "Instruments",
                "Unsaved",
                "Untitled 2"
            ]
        );
        assert_eq!(rows(&fx, &mut *cx).iter().filter(|r| r.active).count(), 1);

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
        assert!(cx.debug_bounds("project-sheet").is_none());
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
        assert_eq!(labels(&fx, cx).len(), 9);
        assert!(cx.debug_bounds("project-empty").is_none());
        assert_eq!(active_name(&fx, cx), "y");

        // Closing `x` (tab 0) removes its row; its folder keeps `z` and the count follows.
        close_tab(&fx, 0, cx);
        assert_eq!(
            labels(&fx, cx),
            [
                "b",
                "y",
                "Sheet 1",
                "Instruments",
                "a",
                "z",
                "Unsaved",
                "Untitled 2"
            ]
        );
        assert_eq!(rows(&fx, cx)[4].count, Some(1));

        // Closing the last design shows the empty state with no rows and no card.
        while cx.update(|_, cx| !fx.workspace.read(cx).documents().is_empty()) {
            close_tab(&fx, 0, cx);
        }
        // (The last close returns to Home, so the pane itself is not drawn; its view is empty.)
        assert!(labels(&fx, cx).is_empty());
        assert!(cx.update(|_, cx| fx.pane.read(cx).view().active_design().is_none()));
    }

    /// UD22: a rename, a Save As into another folder (with and without a new name) and count
    /// changes reach the tree; the Instruments count is Instrument-class parts (UQ27); an
    /// untitled design has no file line and no count is invented.
    #[gpui::test]
    fn ud22_project_follows_rename_save_as_and_counts(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        open_project(&h, cx);
        assert_eq!(
            labels(&fx, cx),
            ["Unsaved", "Untitled 1", "Sheet 1", "Instruments"]
        );
        let view = cx.update(|_, cx| fx.pane.read(cx).view().clone());
        assert_eq!(view.designs[0].file, None, "untitled: no file line");
        assert_eq!(view.designs[0].folder, None);
        let tree = rows(&fx, cx);
        assert_eq!((tree[2].count, tree[3].count), (Some(0), Some(0)));

        // Counts follow placed parts; Instruments counts the Instrument symbol class.
        place(&fx, "omnia:resistor", "R1", cx);
        let tree = rows(&fx, cx);
        assert_eq!((tree[2].count, tree[3].count), (Some(1), Some(0)));
        place(&fx, "omnia:multimeter", "XMM1", cx);
        let tree = rows(&fx, cx);
        assert_eq!((tree[2].count, tree[3].count), (Some(2), Some(1)));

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
        assert_eq!(labels(&fx, cx), ["a", "osc", "Sheet 1", "Instruments"]);

        // The same file name in another folder: no rename event, but a new group.
        save_as("b/osc.omnia", cx);
        assert_eq!(labels(&fx, cx), ["b", "osc", "Sheet 1", "Instruments"]);

        // A rename: the design row takes the new name.
        save_as("b/filter.omnia", cx);
        assert_eq!(labels(&fx, cx), ["b", "filter", "Sheet 1", "Instruments"]);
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
        click_chevron(&fx, "x", cx);
        assert_eq!(
            labels(&fx, cx),
            ["a", "x", "z", "b", "Unsaved", "Untitled 2"],
            "the folder `b` and the active design `x` are collapsed"
        );
        click_chevron(&fx, "a", cx);
        assert_eq!(
            labels(&fx, cx),
            ["a", "b", "Unsaved", "Untitled 2"],
            "collapsing a folder hides its designs and their rows"
        );
        click_chevron(&fx, "a", cx);
        click_chevron(&fx, "b", cx);
        click_chevron(&fx, "x", cx);
        assert_eq!(labels(&fx, cx).len(), 9);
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
        click_on(cx, "toolbox-tab-inspector");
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

    /// UINV12, UD22: the search field and every folder and design row are stops in display order
    /// after the tabs; Sheet 1 and Instruments rows, collapsed rows and a hidden pane are not;
    /// Enter, Space, Left and Right work; each keyboard focus move costs at most one sheet
    /// refresh (UG15, UQ14).
    #[gpui::test]
    fn ud22_project_stops_focus_collapsed_and_hidden_rows(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        utc_docs(&fx, cx);
        open_project(&h, cx);
        to_keyboard(&h, cx);
        let toolbox = cx.update(|_, cx| fx.workspace.read(cx).toolbox().unwrap().clone());
        let last_tab =
            cx.update(|_, cx| toolbox.read(cx).tab_focus(ToolboxTab::Visibility).clone());
        focus(&last_tab, cx);

        // Tab: the search field, then the folder and design rows in display order, then the
        // sheet.
        let before = sheet_paints(&fx, cx);
        keys(cx, "tab");
        assert!(
            is_focused(&search_focus(&fx, cx), cx),
            "the search field is first"
        );
        let mut moves = 1;
        for label in ["a", "x", "z", "b", "y", "Unsaved", "Untitled 2"] {
            keys(cx, "tab");
            moves += 1;
            assert!(
                is_focused(&row_focus(&fx, label, cx), cx),
                "Tab lands on {label}"
            );
        }
        keys(cx, "tab");
        moves += 1;
        assert!(sheet_focused(&fx, cx), "the sheet follows the last row");
        let paints = sheet_paints(&fx, cx) - before;
        assert!(
            paints <= moves,
            "{paints} sheet paints for {moves} focus moves"
        );

        // Left on a folder collapses it and drops its designs from the stops; Right restores.
        focus(&row_focus(&fx, "a", cx), cx);
        keys(cx, "left");
        assert_eq!(
            labels(&fx, cx),
            [
                "a",
                "b",
                "y",
                "Unsaved",
                "Untitled 2",
                "Sheet 1",
                "Instruments"
            ]
        );
        assert!(
            is_focused(&row_focus(&fx, "a", cx), cx),
            "focus stays on the row"
        );
        keys(cx, "tab");
        assert!(
            is_focused(&row_focus(&fx, "b", cx), cx),
            "a collapsed folder's designs are not stops"
        );
        keys(cx, "shift-tab");
        keys(cx, "right");
        assert_eq!(labels(&fx, cx).len(), 9);
        keys(cx, "tab");
        assert!(is_focused(&row_focus(&fx, "x", cx), cx));

        // Enter on a design activates it through `Workspace::activate`; focus stays on the row.
        let before = sheet_paints(&fx, cx);
        focus(&row_focus(&fx, "y", cx), cx);
        keys(cx, "enter");
        assert_eq!(active_name(&fx, cx), "y");
        assert!(
            is_focused(&row_focus(&fx, "y", cx), cx),
            "activation keeps focus"
        );
        assert!(sheet_paints(&fx, cx) - before <= 2);
        // Space does the same.
        focus(&row_focus(&fx, "z", cx), cx);
        keys(cx, "space");
        assert_eq!(active_name(&fx, cx), "z");

        // Enter on a folder toggles it; Left on the active design collapses its sheet rows.
        focus(&row_focus(&fx, "b", cx), cx);
        keys(cx, "enter");
        assert!(!labels(&fx, cx).contains(&"y".to_owned()));
        keys(cx, "enter");
        assert!(labels(&fx, cx).contains(&"y".to_owned()));
        focus(&row_focus(&fx, "z", cx), cx);
        keys(cx, "left");
        assert!(!labels(&fx, cx).contains(&"Sheet 1".to_owned()));
        keys(cx, "right");
        assert!(labels(&fx, cx).contains(&"Sheet 1".to_owned()));

        // Hidden: switching to Inspector by keyboard unmounts the pane. Tab then walks the
        // tabs and leaves the Toolbox; no row or search stop is ever focused (UINV15).
        let inspector_tab =
            cx.update(|_, cx| toolbox.read(cx).tab_focus(ToolboxTab::Inspector).clone());
        focus(&inspector_tab, cx);
        keys(cx, "enter");
        let renders = cx.update(|_, cx| fx.pane.read(cx).render_count());
        for _ in 0..3 {
            keys(cx, "tab");
            assert!(
                !is_focused(&search_focus(&fx, cx), cx),
                "UINV15: the hidden pane has no stop"
            );
        }
        assert!(sheet_focused(&fx, cx), "the sheet follows the last tab");
        assert_eq!(
            cx.update(|_, cx| fx.pane.read(cx).render_count()),
            renders,
            "a hidden Project pane renders 0 times"
        );
    }

    /// UD22 Hidden focus: switching tabs while a Project row has focus moves focus to the
    /// selected tab.
    #[gpui::test]
    fn ud22_project_hidden_focus_moves_to_the_tab(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        utc_docs(&fx, cx);
        open_project(&h, cx);
        to_keyboard(&h, cx);
        focus(&row_focus(&fx, "x", cx), cx);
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
                "project-sheet",
                "project-instruments",
                "project-summary",
                "project-active-dot",
            ] {
                assert!(
                    cx.debug_bounds(selector).is_some(),
                    "{selector} is drawn in {choice:?}"
                );
            }
            // UK15: rows are 30 high with a 14 px indent per level (the chevrons of the
            // `Unsaved` folder and its active design show it).
            let group = rect(bounds(cx, "project-group-0"));
            let design = rect(bounds(cx, "project-design-1"));
            assert_eq!(group.3, ROW_HEIGHT);
            assert_eq!(design.3, ROW_HEIGHT);
            let folder_chevron = rect(bounds(cx, "project-chevron-5"));
            let design_chevron = rect(bounds(cx, "project-chevron-6"));
            assert_eq!(design_chevron.0 - folder_chevron.0, ROW_INDENT);
            assert_eq!(rect(bounds(cx, "project-search")).3, SEARCH_HEIGHT);
        }
    }
}
