//! Searchable, categorised Component Library Browser (`PD7`, `UD5`, `UINV1`, `UINV12`, `UINV13`).
//!
//! Three columns, the usual arrangement of a schematic editor's component picker: family, then
//! component (with the search field on top of the list it filters), then the selected part's
//! symbol, function and simulation model. Only what every catalog entry really carries is shown;
//! there is no footprint, manufacturer or link column because the catalog has no such data.
//!
//! The card keeps the ERC issues popover's look (`sim/erc_bar.rs`, `design/omnia-5-erc.figcraft`):
//! 11 px radius, edge-to-edge 1 px `rule` hairlines, 42 px header and 43 px action footer.

use crate::{
    keymap::{NavCancel, NavConfirm, NavDown, NavUp},
    theme::{self, ThemeObserver},
    widgets::{
        Icon,
        button::no_pointer_focus,
        text_field::{TextField, TextFieldEvent},
    },
};
use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    IntoElement, MouseButton, ParentElement as _, Render, Role, ScrollHandle, ScrollStrategy,
    SharedString, Stateful, Subscription, UniformListScrollHandle, Window, div, point, prelude::*,
    px, uniform_list,
};
use omnia_doc::part_def::EmbeddedSimBinding;
use omnia_parts::{Catalog, PartQuery, PartSummary, SimClassification};
use omnia_theme::Theme;
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

/// Floating popover width (184 px families + 244 px components + 292 px details).
pub const BROWSER_DIALOG_WIDTH: f32 = 720.0;
/// Total popover height (42 header + 34 filter + 321 columns + 43 footer); it fits under the
/// toolbar at the minimum window size.
pub const BROWSER_DIALOG_HEIGHT: f32 = 440.0;
/// Corner radius matching `ERC_POPOVER_RADIUS` (`design/omnia-5-erc.figcraft`).
const BROWSER_POPOVER_RADIUS: f32 = 11.0;
/// Header and footer bar height matching `ERC_POPOVER_BAR_HEIGHT`.
const BROWSER_BAR_HEIGHT: f32 = 42.0;
/// Flush simulation-fidelity filter strip height.
const FILTER_BAR_HEIGHT: f32 = 34.0;
/// Family column width.
const FAMILY_WIDTH: f32 = 184.0;
/// Component column width.
const COMPONENT_WIDTH: f32 = 244.0;
/// Search row at the top of the component column.
const SEARCH_BAR_HEIGHT: f32 = 40.0;
/// Row height in the family and component lists.
const ROW_HEIGHT: f32 = 28.0;
/// Height of the box the selected part's symbol is drawn in.
const SYMBOL_BOX_HEIGHT: f32 = 100.0;
/// Side of the symbol drawing inside that box.
const SYMBOL_SIZE: f32 = crate::assets::SYMBOL_PREVIEW_SIZE;

/// Event emitted by [`ComponentBrowserDialog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComponentBrowserEvent {
    /// Place the chosen catalog part by canonical `source_id` (e.g. `"omnia:ne555"`).
    Place(Arc<str>),
    /// Dismiss the browser without placing a part.
    Cancel,
}

/// Floating three-column component browser backed by [`Catalog::builtin`].
pub struct ComponentBrowserDialog {
    all_parts: Vec<PartSummary>,
    filtered: Vec<usize>,
    categories: Vec<(SharedString, usize)>,
    selected_category: Option<String>,
    selected_fidelity: Option<SimClassification>,
    selected_index: Option<usize>,
    /// The selected part's model, resolved when the selection changes and not while painting.
    selected_model: Option<SharedString>,
    search: Entity<TextField>,
    list_scroll: UniformListScrollHandle,
    cat_scroll: ScrollHandle,
    theme_observer: ThemeObserver,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComponentBrowserEvent> for ComponentBrowserDialog {}

impl ComponentBrowserDialog {
    /// Creates a new Component Browser preloaded with the built-in catalog.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let all_parts = Catalog::builtin().search(&PartQuery::default());
        let search = cx.new(|cx| {
            TextField::new(
                "Search components".to_owned(),
                format!("Search {} parts", all_parts.len()),
                cx,
            )
            .chromeless()
        });
        let search_sub = cx.subscribe_in(
            &search,
            window,
            |this, _, event: &TextFieldEvent, _, cx| match event {
                TextFieldEvent::Changed => {
                    this.refresh_filter(cx);
                    cx.notify();
                }
                TextFieldEvent::Submit => {
                    this.place_selected(cx);
                }
                TextFieldEvent::Cancel => {
                    cx.emit(ComponentBrowserEvent::Cancel);
                }
            },
        );
        let mut dialog = Self {
            all_parts,
            filtered: Vec::new(),
            categories: Vec::new(),
            selected_category: None,
            selected_fidelity: None,
            selected_index: None,
            selected_model: None,
            search,
            list_scroll: UniformListScrollHandle::new(),
            cat_scroll: ScrollHandle::new(),
            theme_observer: ThemeObserver::default(),
            _subscriptions: vec![search_sub],
        };
        dialog.refresh_filter(cx);
        dialog
    }

    /// Focus handle given initial focus when the popup opens (the search input).
    pub fn default_focus(&self, cx: &gpui::App) -> FocusHandle {
        self.search.read(cx).focus_handle(cx)
    }

    /// Current number of matching parts shown in the results list.
    pub fn match_count(&self) -> usize {
        self.filtered.len()
    }

    /// Total number of parts available in the catalog.
    pub fn total_count(&self) -> usize {
        self.all_parts.len()
    }

    /// Returns the currently highlighted [`PartSummary`], if any.
    pub fn selected_part(&self) -> Option<&PartSummary> {
        let idx = self.selected_index?;
        let part_idx = *self.filtered.get(idx)?;
        self.all_parts.get(part_idx)
    }

    /// Programmatically sets the search text (useful for tests).
    pub fn set_search_text(
        &mut self,
        text: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.search.update(cx, |field, cx| {
            field.set_text_in(text, window.as_deref(), cx)
        });
        self.refresh_filter(cx);
        cx.notify();
    }

    /// Sets the active category filter (`None` shows all categories).
    pub fn set_category(&mut self, category: Option<String>, cx: &mut Context<Self>) {
        if self.selected_category != category {
            self.selected_category = category;
            self.refresh_filter(cx);
            cx.notify();
        }
    }

    /// Sets the active simulation classification filter (`None` shows all).
    pub fn set_fidelity(&mut self, fidelity: Option<SimClassification>, cx: &mut Context<Self>) {
        if self.selected_fidelity != fidelity {
            self.selected_fidelity = fidelity;
            self.refresh_filter(cx);
            cx.notify();
        }
    }

    fn refresh_filter(&mut self, cx: &gpui::App) {
        let terms: Vec<String> = self
            .search
            .read(cx)
            .text()
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();

        let mut cat_counts: BTreeMap<String, usize> = BTreeMap::new();
        // The chosen family stays listed when nothing in it matches, so it can be seen and left.
        if let Some(cat) = &self.selected_category {
            cat_counts.insert(cat.clone(), 0);
        }
        let mut matches: Vec<(u8, usize)> = Vec::new();
        for (idx, part) in self.all_parts.iter().enumerate() {
            if self
                .selected_fidelity
                .is_some_and(|fid| part.sim_classification != fid)
            {
                continue;
            }
            let Some(rank) = match_terms(part, &terms) else {
                continue;
            };
            *cat_counts.entry(part.category.to_string()).or_insert(0) += 1;
            matches.push((rank, idx));
        }

        // Highest-relevance matches first, then alphabetical; with no search every rank is equal.
        matches.sort_by_cached_key(|&(rank, idx)| {
            let part = &self.all_parts[idx];
            (rank, part.name.to_lowercase(), Arc::clone(&part.source_id))
        });

        self.categories = cat_counts
            .into_iter()
            .map(|(cat, count)| (SharedString::from(cat), count))
            .collect();
        self.filtered = matches
            .into_iter()
            .map(|(_, idx)| idx)
            .filter(|&idx| {
                self.selected_category
                    .as_deref()
                    .is_none_or(|cat| *self.all_parts[idx].category == *cat)
            })
            .collect();

        self.select((!self.filtered.is_empty()).then_some(0));
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn select(&mut self, index: Option<usize>) {
        self.selected_index = index;
        self.selected_model = self
            .selected_part()
            .and_then(|part| model_text(&part.source_id));
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(last) = self.filtered.len().checked_sub(1) else {
            return;
        };
        let next = self
            .selected_index
            .map_or(0, |cur| cur.saturating_add_signed(delta).min(last));
        if self.selected_index != Some(next) {
            self.select(Some(next));
            self.list_scroll
                .scroll_to_item(next, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn place_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(part) = self.selected_part() {
            cx.emit(ComponentBrowserEvent::Place(Arc::clone(&part.source_id)));
        }
    }

    fn fidelity_dot(fid: SimClassification, active: &Theme) -> Div {
        div()
            .flex_none()
            .size(px(6.0))
            .rounded_full()
            .bg(theme::color(match fid {
                SimClassification::Verified => active.accent_mint,
                SimClassification::Behavioural => active.probe_a,
                SimClassification::Approximate => active.status_warning,
                SimClassification::SchematicOnly => active.text_muted,
            }))
    }

    fn render_fidelity_tab(
        &self,
        id: &'static str,
        label: &'static str,
        fid: Option<SimClassification>,
        active: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected_fidelity == fid;
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .gap(px(5.0))
            .cursor_pointer()
            .when(selected, |el| el.bg(theme::color(active.bg_raised)))
            .hover(|s| s.bg(theme::color(active.bg_raised)))
            .children(fid.map(|fid| Self::fidelity_dot(fid, active)))
            .child(label_text(label, 11.5, selected, active))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| this.set_fidelity(fid, cx)),
            )
            .into_any_element()
    }

    fn render_family_row(
        &self,
        id: SharedString,
        label: SharedString,
        count: usize,
        category: Option<String>,
        active: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = self.selected_category == category;
        let selector = id.to_string();
        no_pointer_focus(
            div()
                .id(id)
                .debug_selector(move || selector)
                .role(Role::ListItem)
                .aria_label(label.clone())
                .aria_selected(selected),
        )
        .flex_none()
        .mx(px(6.0))
        .h(px(ROW_HEIGHT))
        .px(px(10.0))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .cursor_pointer()
        .when(selected, |el| el.bg(theme::color(active.bg_raised)))
        .hover(|s| s.bg(theme::color(active.bg_raised)))
        .child(
            label_text(label, 12.0, selected, active)
                .flex_1()
                .min_w_0()
                .truncate(),
        )
        .child(label_text(count.to_string(), 11.0, false, active).flex_none())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| this.set_category(category.clone(), cx)),
        )
    }

    fn render_part_rows(
        &self,
        range: Range<usize>,
        active: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        range
            .filter_map(|row| {
                let part = self.all_parts.get(*self.filtered.get(row)?)?;
                Some(self.render_part_row(row, part, active, cx))
            })
            .collect()
    }

    fn render_part_row(
        &self,
        row: usize,
        part: &PartSummary,
        active: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected_index == Some(row);
        let source_id = Arc::clone(&part.source_id);
        let item = no_pointer_focus(
            div()
                .id(("browser-row", row))
                .debug_selector(move || format!("browser-row-{row}"))
                .role(Role::ListItem)
                .aria_label(part.name.to_string())
                .aria_description(part.sim_classification.label())
                .aria_selected(selected),
        )
        .h_full()
        .px(px(9.0))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        // Always draw the 1 px border so keyboard highlight never shifts layout (as ERC rows).
        .border_1()
        .border_color(if selected {
            theme::color(active.focus_ring)
        } else {
            gpui::transparent_black()
        })
        .when(selected, |el| el.bg(theme::color(active.bg_raised)))
        .hover(|s| s.bg(theme::color(active.bg_raised)))
        .child(
            label_text(part.name.to_string(), 12.5, selected, active)
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::color(active.text_primary)),
        )
        .child(Self::fidelity_dot(part.sim_classification, active))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.select(Some(row));
                if event.click_count >= 2 {
                    cx.emit(ComponentBrowserEvent::Place(Arc::clone(&source_id)));
                } else {
                    cx.notify();
                }
            }),
        );
        // `uniform_list` places rows edge to edge, so the inset is a wrapper's.
        div()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(6.0))
            .child(item)
            .into_any_element()
    }

    /// The selected part's symbol, function and model.
    fn render_details(&self, active: &Theme) -> Stateful<Div> {
        let column = div()
            .id("browser-details")
            .debug_selector(|| "browser-details".to_owned())
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(16.0))
            .pt(px(10.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(6.0));
        let Some(part) = self.selected_part() else {
            return column;
        };
        let value = |text: String| {
            div()
                .flex_none()
                .font_family(crate::fonts::UI)
                .text_size(px(12.0))
                .line_height(px(17.0))
                .text_color(theme::color(active.text_primary))
                .child(text)
        };
        column
            .child(label_text("Symbol", 11.5, false, active).flex_none())
            .child(
                div()
                    .flex_none()
                    .h(px(SYMBOL_BOX_HEIGHT))
                    .rounded(px(7.0))
                    .bg(theme::color(active.bg_inset))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        gpui::svg()
                            .path(crate::assets::symbol_preview_path(&part.symbol_name))
                            .size(px(SYMBOL_SIZE))
                            .text_color(theme::color(active.text_primary)),
                    ),
            )
            .child(
                label_text("Function", 11.5, false, active)
                    .flex_none()
                    .pt(px(4.0)),
            )
            .child(value(part.description.to_string()))
            .child(
                label_text("Model", 11.5, false, active)
                    .flex_none()
                    .pt(px(4.0)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(Self::fidelity_dot(part.sim_classification, active))
                    .child(value(part.sim_classification.label().to_owned())),
            )
            .children(self.selected_model.clone().map(|model| {
                div()
                    .flex_none()
                    .truncate()
                    .font_family(crate::fonts::MONO)
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_secondary))
                    .child(model)
            }))
    }

    fn render_footer(&self, active: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let bar = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex_none()
                .h(px(BROWSER_BAR_HEIGHT + 1.0))
                .px(px(16.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(13.0))
                .border_t_1()
                .border_color(theme::color(active.rule))
                .rounded_b(px(BROWSER_POPOVER_RADIUS - 1.0))
        };
        let Some(part) = self.selected_part() else {
            return bar("browser-place-empty").child(label_text(
                "Select a component to place",
                12.5,
                false,
                active,
            ));
        };
        let label = SharedString::from(format!("Place {}", part.name));
        no_pointer_focus(
            bar("browser-place")
                .role(Role::Button)
                .aria_label(label.clone()),
        )
        .cursor_pointer()
        .hover(|style| style.bg(theme::color(active.bg_raised)))
        .child(label_text(label, 12.5, true, active).min_w_0().truncate())
        .child(
            Icon::new("arrow-up-right")
                .size(px(14.0))
                .color(active.text_secondary),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| this.place_selected(cx)),
        )
    }
}

/// One line of interface text: `emphasis` is medium and primary, the rest regular and secondary.
fn label_text(text: impl Into<SharedString>, size: f32, emphasis: bool, active: &Theme) -> Div {
    let (weight, color) = if emphasis {
        (FontWeight::MEDIUM, active.text_primary)
    } else {
        (FontWeight::NORMAL, active.text_secondary)
    };
    div()
        .font_family(crate::fonts::UI)
        .font_weight(weight)
        .text_size(px(size))
        .text_color(theme::color(color))
        .child(text.into())
}

/// What simulates `source_id`: its SPICE card and entry name, or that Omnia's own primitive does.
/// `None` when the part has no simulation model.
fn model_text(source_id: &str) -> Option<SharedString> {
    let def = Catalog::builtin().resolve(source_id).ok()?;
    match &def.embedded.sim {
        EmbeddedSimBinding::None => None,
        EmbeddedSimBinding::Primitive { .. } => Some("Built-in primitive".into()),
        EmbeddedSimBinding::Model { entry, .. } => Some(format!(".model {entry}").into()),
        EmbeddedSimBinding::Subckt { entry, .. } => Some(format!(".subckt {entry}").into()),
    }
}

/// Returns `Some(rank)` (lower is better) if `part` matches every whitespace-separated query term.
fn match_terms(part: &PartSummary, terms: &[String]) -> Option<u8> {
    if terms.is_empty() {
        return Some(5);
    }
    let name_l = part.name.to_lowercase();
    let cat_l = part.category.to_lowercase();
    let desc_l = part.description.to_lowercase();
    let src_l = part.source_id.to_lowercase();
    let sym_l = part.symbol_name.to_lowercase();
    let tags_l: Vec<String> = part.tags.iter().map(|t| t.to_lowercase()).collect();

    let mut worst_rank = 0u8;
    for term in terms {
        let rank = if name_l == *term || tags_l.iter().any(|t| t == term) {
            0
        } else if name_l.ends_with(term.as_str())
            && name_l
                .strip_suffix(term.as_str())
                .and_then(|prefix| prefix.chars().next_back())
                .is_some_and(|ch| !ch.is_ascii_digit())
        {
            // e.g. "555" matches NE555 / LM555 / TLC555 ahead of 2N5551.
            1
        } else if name_l.starts_with(term.as_str()) {
            2
        } else if name_l.contains(term.as_str()) {
            3
        } else if tags_l.iter().any(|t| t.contains(term.as_str())) {
            4
        } else if cat_l.contains(term.as_str())
            || desc_l.contains(term.as_str())
            || src_l.contains(term.as_str())
            || sym_l.contains(term.as_str())
        {
            5
        } else {
            return None;
        };
        worst_rank = worst_rank.max(rank);
    }
    Some(worst_rank)
}

impl Render for ComponentBrowserDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.theme_observer.theme(cx);
        let total = self.all_parts.len();
        let matched = self.filtered.len();
        let is_searching = !self.search.read(cx).text().is_empty();

        let status_text = if matched == total {
            format!("{total} parts")
        } else {
            format!("{matched} of {total} parts")
        };

        let header = div()
            .id("browser-popover-header")
            .debug_selector(|| "browser-popover-header".to_owned())
            .flex_none()
            .h(px(BROWSER_BAR_HEIGHT))
            .px(px(16.0))
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(theme::color(active.rule))
            .child(
                label_text("Component library", 13.0, true, active)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                div()
                    .id("browser-popover-status")
                    .debug_selector(|| "browser-popover-status".to_owned())
                    .role(Role::Status)
                    .aria_label(status_text.clone())
                    .child(label_text(status_text, 11.5, false, active)),
            );

        let filter_bar = div()
            .flex_none()
            .h(px(FILTER_BAR_HEIGHT))
            .px(px(8.0))
            .border_b_1()
            .border_color(theme::color(active.rule))
            .flex()
            .items_center()
            .gap(px(2.0))
            .children(
                [
                    ("browser-fid-all", "All", None),
                    (
                        "browser-fid-verified",
                        "Verified",
                        Some(SimClassification::Verified),
                    ),
                    (
                        "browser-fid-behavioural",
                        "Behavioural",
                        Some(SimClassification::Behavioural),
                    ),
                    (
                        "browser-fid-approximate",
                        "Approximate",
                        Some(SimClassification::Approximate),
                    ),
                    (
                        "browser-fid-schematic",
                        "Schematic only",
                        Some(SimClassification::SchematicOnly),
                    ),
                ]
                .map(|(id, label, fid)| self.render_fidelity_tab(id, label, fid, active, cx)),
            );

        let all_count = self.categories.iter().map(|(_, count)| count).sum();
        let mut families = div()
            .id("browser-categories")
            .debug_selector(|| "browser-categories".to_owned())
            .role(Role::List)
            .aria_label("Families")
            .track_scroll(&self.cat_scroll)
            .overflow_y_scroll()
            .flex_none()
            .w(px(FAMILY_WIDTH))
            .h_full()
            .border_r_1()
            .border_color(theme::color(active.rule))
            .flex()
            .flex_col()
            .py(px(6.0))
            .child(self.render_family_row(
                "browser-cat-all".into(),
                "All families".into(),
                all_count,
                None,
                active,
                cx,
            ));
        for (idx, (label, count)) in self.categories.iter().enumerate() {
            families = families.child(self.render_family_row(
                format!("browser-cat-{idx}").into(),
                label.clone(),
                *count,
                Some(label.to_string()),
                active,
                cx,
            ));
        }

        let search_bar = div()
            .flex_none()
            .h(px(SEARCH_BAR_HEIGHT))
            .pl(px(14.0))
            .pr(px(8.0))
            .border_b_1()
            .border_color(theme::color(active.rule))
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(
                Icon::new("search")
                    .size(px(14.0))
                    .color(active.text_secondary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(crate::fonts::UI)
                    .text_size(px(12.5))
                    .child(self.search.clone()),
            )
            .when(is_searching, |row| {
                row.child(
                    no_pointer_focus(
                        div()
                            .id("browser-clear-search")
                            .debug_selector(|| "browser-clear-search".to_owned())
                            .role(Role::Button)
                            .aria_label("Clear search")
                            .flex_none()
                            .size(px(22.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::color(active.bg_raised)))
                            .child(Icon::new("x").size(px(13.0)).color(active.text_secondary)),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.set_search_text("", Some(window), cx);
                        }),
                    ),
                )
            });

        let results = div()
            .id("browser-results")
            .debug_selector(|| "browser-results".to_owned())
            .role(Role::List)
            .aria_label("Matching components")
            .flex_1()
            .min_h_0()
            .pt(px(6.0))
            .map(|list| {
                if matched == 0 {
                    list.child(
                        label_text("No matching components", 12.0, false, active)
                            .id("browser-empty-state")
                            .debug_selector(|| "browser-empty-state".to_owned())
                            .role(Role::Status)
                            .px(px(16.0))
                            .py(px(6.0)),
                    )
                } else {
                    list.child(
                        uniform_list(
                            "browser-result-rows",
                            matched,
                            cx.processor(move |this, range, _, cx| {
                                this.render_part_rows(range, active, cx)
                            }),
                        )
                        .track_scroll(&self.list_scroll)
                        .size_full(),
                    )
                }
            });

        let components = div()
            .flex_none()
            .w(px(COMPONENT_WIDTH))
            .h_full()
            .border_r_1()
            .border_color(theme::color(active.rule))
            .flex()
            .flex_col()
            .child(search_bar)
            .child(results);

        // Outer floating popover card — exact ERC popover styling (`Popover` + `ERC_POPOVER_RADIUS`).
        div()
            .id("dialog-component-browser")
            .debug_selector(|| "dialog-component-browser".to_owned())
            .role(Role::Dialog)
            .aria_label("Component library")
            .occlude()
            .w(px(BROWSER_DIALOG_WIDTH))
            .h(px(BROWSER_DIALOG_HEIGHT))
            .rounded(px(BROWSER_POPOVER_RADIUS))
            .bg(theme::color(active.bg_card))
            .border_1()
            .border_color(theme::color(active.rule))
            .shadow(vec![BoxShadow {
                color: theme::color(active.shadow),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(24.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .flex()
            .flex_col()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(|this, _: &NavDown, _, cx| {
                this.move_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &NavUp, _, cx| {
                this.move_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &NavConfirm, _, cx| {
                this.place_selected(cx);
            }))
            .on_action(cx.listener(|_, _: &NavCancel, _, cx| {
                cx.emit(ComponentBrowserEvent::Cancel);
            }))
            .child(header)
            .child(filter_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(families)
                    .child(components)
                    .child(self.render_details(active)),
            )
            .child(self.render_footer(active, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ActiveTheme;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[gpui::test]
    fn browser_searches_555_mosfet_regulator_and_filters_by_fidelity(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(ActiveTheme::default());
        });
        let emitted: Rc<RefCell<Vec<ComponentBrowserEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let emitted_sub = Rc::clone(&emitted);

        let window = cx.add_window(|window, cx| {
            let dialog = ComponentBrowserDialog::new(window, cx);
            cx.subscribe(
                &cx.entity(),
                move |_, _, event: &ComponentBrowserEvent, _| {
                    emitted_sub.borrow_mut().push(event.clone());
                },
            )
            .detach();
            dialog
        });

        // Default view lists all 631 built-in parts.
        window
            .update(cx, |dialog, _, _| {
                assert!(dialog.total_count() >= 600);
                assert_eq!(dialog.match_count(), dialog.total_count());
            })
            .unwrap();

        // Searching "555" finds 555 timer ICs and ranks them ahead of 2N5551.
        window
            .update(cx, |dialog, window, cx| {
                dialog.set_search_text("555", Some(window), cx);
                assert!(dialog.match_count() >= 5);
                let top = dialog.selected_part().expect("555 match");
                assert!(
                    top.name.ends_with("555"),
                    "expected 555 timer first, got {}",
                    top.name
                );
            })
            .unwrap();

        // Searching "N-channel MOSFET" finds N-channel MOSFETs.
        window
            .update(cx, |dialog, window, cx| {
                dialog.set_search_text("N-channel MOSFET", Some(window), cx);
                assert!(dialog.match_count() >= 15);
            })
            .unwrap();

        // Searching "5V regulator" finds LM7805 / 5V regulators.
        window
            .update(cx, |dialog, window, cx| {
                dialog.set_search_text("5V regulator", Some(window), cx);
                assert!(dialog.match_count() >= 4);
            })
            .unwrap();

        // Filtering by SchematicOnly returns microcontrollers, displays, connectors, etc.
        window
            .update(cx, |dialog, window, cx| {
                dialog.set_search_text("", Some(window), cx);
                dialog.set_fidelity(Some(SimClassification::SchematicOnly), cx);
                assert!(dialog.match_count() >= 60);
                assert!(
                    dialog
                        .selected_part()
                        .is_some_and(|p| p.sim_classification == SimClassification::SchematicOnly)
                );
            })
            .unwrap();

        // Searching "ne555" and confirming emits Place("omnia:ne555").
        window
            .update(cx, |dialog, window, cx| {
                dialog.set_fidelity(None, cx);
                dialog.set_search_text("ne555", Some(window), cx);
                dialog.place_selected(cx);
            })
            .unwrap();

        assert_eq!(
            *emitted.borrow(),
            vec![ComponentBrowserEvent::Place(Arc::from("omnia:ne555"))]
        );
    }

    #[gpui::test]
    fn details_and_families_follow_the_selection(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_global(ActiveTheme::default()));
        let window = cx.add_window(ComponentBrowserDialog::new);
        window
            .update(cx, |dialog, window, cx| {
                for (query, name, model) in [
                    ("ne555", "NE555", Some(".subckt OM_TIMER_555")),
                    ("bat54", "BAT54", Some(".model OM_SCHOTTKY_SIG")),
                    ("atmega328p", "ATmega328P", None),
                ] {
                    dialog.set_search_text(query, Some(window), cx);
                    let part = dialog.selected_part().expect("a match");
                    assert!(part.name.starts_with(name), "{query}: {}", part.name);
                    assert_eq!(dialog.selected_model.as_deref(), model, "{query}");
                }

                // Every part is reachable from the keyboard, with no cap on the list.
                dialog.set_search_text("", Some(window), cx);
                dialog.move_selection(isize::MAX, cx);
                assert_eq!(dialog.selected_index, Some(dialog.total_count() - 1));
                dialog.move_selection(isize::MIN, cx);
                assert_eq!(dialog.selected_index, Some(0));

                // A family with no matches stays listed, and the details empty with the list.
                dialog.set_category(Some("Relays".to_owned()), cx);
                assert_eq!(dialog.match_count(), 6);
                dialog.set_search_text("ne555", Some(window), cx);
                assert_eq!(dialog.match_count(), 0);
                assert!(dialog.categories.contains(&("Relays".into(), 0)));
                assert!(dialog.selected_part().is_none() && dialog.selected_model.is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn the_browser_fits_the_minimum_window(cx: &mut TestAppContext) {
        let (h, cx) = crate::shell::test_support::open(cx);
        let min = crate::chrome::title_bar::MIN_WINDOW_SIZE;
        cx.simulate_resize(min);
        cx.update(|window, cx| {
            h.shell
                .update(cx, |shell, cx| shell.open_component_browser(window, cx));
        });
        cx.run_until_parked();
        let card = cx.debug_bounds("dialog-component-browser").expect("card");
        assert!(
            card.left() >= px(0.0) && card.right() <= min.width,
            "{card:?}"
        );
        assert!(card.bottom() <= min.height, "{card:?}");
        let place = cx.debug_bounds("browser-place").expect("footer");
        assert!(place.bottom() <= card.bottom(), "{place:?} in {card:?}");
    }

    /// Every built-in part fills all three detail sections: a drawable symbol, a function, and a
    /// model exactly when it is not schematic only.
    #[test]
    fn every_part_has_the_details_the_browser_shows() {
        use gpui::AssetSource as _;
        for part in Catalog::builtin().search(&PartQuery::default()) {
            let id = &part.source_id;
            let preview = crate::assets::symbol_preview_path(&part.symbol_name);
            assert!(
                crate::assets::Assets.load(&preview).unwrap().is_some(),
                "{id}: no symbol"
            );
            assert!(!part.description.trim().is_empty(), "{id}: no function");
            assert_eq!(
                model_text(id).is_some(),
                part.sim_classification.is_simulatable(),
                "{id}: model"
            );
        }
    }

    #[gpui::test]
    fn place_catalog_part_embeds_specific_part_definition_on_sheet(cx: &mut TestAppContext) {
        let (h, cx) = crate::shell::test_support::open(cx);
        let sheet_center = cx.debug_bounds("sheet-area").unwrap().center();

        // Arm placement of a specific catalog part (`omnia:ne555`) and click on the sheet.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.place_catalog_part(Arc::from("omnia:ne555"), window, cx);
            });
        });
        cx.run_until_parked();
        cx.simulate_click(sheet_center, gpui::Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let doc_ent = h.workspace.read(cx).active_document().unwrap();
            let doc = doc_ent.read(cx).doc().read(cx);
            assert_eq!(doc.part_count(), 1, "expected 1 placed part");
            let (part_id, part) = doc.parts().next().unwrap();
            assert_eq!(&*part.designator, "U1");
            let def_id = doc.part_def_id(part_id).expect("embedded def");
            let def = doc.part_def(def_id).expect("def record");
            assert_eq!(&*def.source_id, "omnia:ne555");
            assert!(
                def.sim.spice().is_some_and(|s| s.contains("OM_TIMER_555")),
                "expected embedded 555 SPICE subcircuit"
            );
        });
    }
}
