//! Searchable, categorised Component Library Browser (`PD7`, `UD5`, `UINV1`, `UINV12`, `UINV13`).
//!
//! Three columns, the usual arrangement of a schematic editor's component picker: family, then
//! component (with the search field on top of the list it filters), then the selected part's
//! symbol, function and simulation model. Only what every catalog entry really carries is shown;
//! there is no footprint, manufacturer or link column because the catalog has no such data.
//!
//! The card keeps the ERC issues popover's look (`sim/erc_bar.rs`, `design/omnia-5-erc.figcraft`):
//! 11 px radius, edge-to-edge 1 px `rule` hairlines, 42 px header and 43 px action footer.
//!
//! Tab and Shift+Tab cycle the browser's own controls ([`Stop`]) and never leave it (`UINV12`,
//! `UINV13`). The fidelity filter and the family list are one stop each: Left and Right, or Up
//! and Down, choose within them. Everywhere else Up and Down move through the components, so a
//! search can be typed and its result picked without leaving the field. Enter places the selected
//! component and Esc closes the browser from every stop.

use crate::{
    keymap::{NavCancel, NavConfirm, NavDown, NavLeft, NavNext, NavPrev, NavRight, NavUp},
    theme::{self, ThemeObserver},
    widgets::{
        Icon,
        button::{activation, no_pointer_focus},
        text_field::{TextField, TextFieldEvent},
    },
};
use gpui::{
    AnyElement, BoxShadow, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, IntoElement, MouseButton, ParentElement as _, Render, Role, ScrollHandle,
    ScrollStrategy, SharedString, Stateful, Subscription, UniformListScrollHandle, Window, div,
    point, prelude::*, px, uniform_list,
};
use omnia_doc::part_def::EmbeddedSimBinding;
use omnia_parts::{Catalog, PartQuery, PartSummary, SimClassification};
use omnia_theme::Theme;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;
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

/// The fidelity filter's choices: element id, label and classification (`None` shows all).
const FIDELITIES: [(&str, &str, Option<SimClassification>); 5] = [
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
];

/// The browser's keyboard stops, in Tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Fidelity,
    Families,
    Search,
    /// Listed only while the search field holds text.
    ClearSearch,
    /// Listed only while a component is selected.
    Place,
}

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
    fidelity_focus: FocusHandle,
    families_focus: FocusHandle,
    clear_focus: FocusHandle,
    place_focus: FocusHandle,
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
        // A stop can go while it holds focus: Place leaves when a pointer press on a filter
        // empties the results. The browser is modal, so its keys must keep working (`UINV12`).
        let lost_sub = cx.on_focus_lost(window, |this, window, cx| {
            let search = this.default_focus(cx);
            window.focus(&search, cx);
        });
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
            fidelity_focus: cx.focus_handle(),
            families_focus: cx.focus_handle(),
            clear_focus: cx.focus_handle(),
            place_focus: cx.focus_handle(),
            theme_observer: ThemeObserver::default(),
            _subscriptions: vec![search_sub, lost_sub],
        };
        dialog.refresh_filter(cx);
        dialog
    }

    /// Focus handle given initial focus when the popup opens (the search input).
    pub fn default_focus(&self, cx: &gpui::App) -> FocusHandle {
        self.search.read(cx).focus_handle(cx)
    }

    /// The stops Tab visits now, in order, with their focus handles.
    pub fn stops(&self, cx: &gpui::App) -> Vec<(Stop, FocusHandle)> {
        let mut stops = vec![
            (Stop::Fidelity, self.fidelity_focus.clone()),
            (Stop::Families, self.families_focus.clone()),
            (Stop::Search, self.default_focus(cx)),
        ];
        if !self.search.read(cx).text().is_empty() {
            stops.push((Stop::ClearSearch, self.clear_focus.clone()));
        }
        if self.selected_part().is_some() {
            stops.push((Stop::Place, self.place_focus.clone()));
        }
        stops
    }

    /// Moves focus to the next or previous stop, wrapping round. Focus that is on none of them
    /// (a stop that has just gone) returns to the search field.
    fn cycle_focus(&self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stops = self.stops(cx);
        let next = match stops
            .iter()
            .position(|(_, handle)| handle.is_focused(window))
        {
            Some(at) if forward => (at + 1) % stops.len(),
            Some(at) => (at + stops.len() - 1) % stops.len(),
            None => stops
                .iter()
                .position(|(stop, _)| *stop == Stop::Search)
                .unwrap_or(0),
        };
        window.focus(&stops[next].1, cx);
    }

    /// Up or Down: through the families while they hold focus, else through the components.
    fn move_vertically(&mut self, delta: isize, window: &Window, cx: &mut Context<Self>) {
        if !self.families_focus.is_focused(window) {
            self.move_selection(delta, cx);
            return;
        }
        // Row 0 is "All families".
        let current = self
            .selected_category
            .as_deref()
            .and_then(|chosen| self.categories.iter().position(|(cat, _)| cat == chosen))
            .map_or(0, |at| at + 1);
        let row = current
            .saturating_add_signed(delta)
            .min(self.categories.len());
        let category = row
            .checked_sub(1)
            .map(|at| self.categories[at].0.to_string());
        self.set_category(category, cx);
        self.scroll_to_category();
    }

    /// Left or Right: through the fidelity filter while it holds focus.
    fn move_horizontally(&mut self, delta: isize, window: &Window, cx: &mut Context<Self>) {
        if !self.fidelity_focus.is_focused(window) {
            return;
        }
        let current = FIDELITIES
            .iter()
            .position(|(_, _, fidelity)| *fidelity == self.selected_fidelity)
            .unwrap_or(0);
        let next = current
            .saturating_add_signed(delta)
            .min(FIDELITIES.len() - 1);
        self.set_fidelity(FIDELITIES[next].2, cx);
        self.scroll_to_category();
    }

    fn scroll_to_category(&self) {
        let row = self
            .selected_category
            .as_deref()
            .and_then(|chosen| self.categories.iter().position(|(cat, _)| cat == chosen))
            .map_or(0, |at| at + 1);
        self.cat_scroll.scroll_to_item(row);
    }

    /// Empties the search field and, from the keyboard, returns to it as its button goes away.
    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_search_text("", Some(window), cx);
        if self.clear_focus.is_focused(window) {
            let search = self.default_focus(cx);
            window.focus(&search, cx);
        }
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
        focused: bool,
        active: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected_fidelity == fid;
        no_pointer_focus(div().id(id))
            .debug_selector(move || id.to_owned())
            .role(Role::Tab)
            .aria_label(label)
            .aria_selected(selected)
            .border_1()
            .border_color(focus_border(selected && focused, active))
            .h(px(24.0))
            .px(px(7.0))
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

    /// The row of `self.categories[at]`, or of "All families".
    fn render_family_row(
        &self,
        at: Option<usize>,
        focused: bool,
        active: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (id, label, count, category) = match at {
            Some(at) => {
                let (name, count) = &self.categories[at];
                let id = SharedString::from(format!("browser-cat-{at}"));
                (id, name.clone(), *count, Some(name.to_string()))
            }
            None => (
                "browser-cat-all".into(),
                "All families".into(),
                self.categories.iter().map(|(_, count)| count).sum(),
                None,
            ),
        };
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
        .px(px(9.0))
        .border_1()
        .border_color(focus_border(selected && focused, active))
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
        highlighted: bool,
        active: &Theme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        range
            .filter_map(|row| {
                let part = self.all_parts.get(*self.filtered.get(row)?)?;
                Some(self.render_part_row(row, part, highlighted, active, cx))
            })
            .collect()
    }

    fn render_part_row(
        &self,
        row: usize,
        part: &PartSummary,
        highlighted: bool,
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
        // Ringed while Up and Down move through the components, not the families.
        .border_1()
        .border_color(focus_border(selected && highlighted, active))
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

    fn render_footer(
        &self,
        active: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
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
        let place = cx.listener(|this, _: &ClickEvent, _, cx| this.place_selected(cx));
        let button = bar("browser-place")
            .role(Role::Button)
            .aria_label(label.clone())
            .track_focus(&self.place_focus.clone().tab_stop(true))
            .cursor_pointer()
            .hover(|style| style.bg(theme::color(active.bg_raised)))
            .child(label_text(label, 12.5, true, active).min_w_0().truncate())
            .child(
                Icon::new("arrow-up-right")
                    .size(px(14.0))
                    .color(active.text_secondary),
            )
            // Drawn over the bar, whose own border is its top rule.
            .when(self.place_focus.is_focused(window), |button| {
                button.relative().child(
                    div()
                        .debug_selector(|| "browser-place-focus".to_owned())
                        .absolute()
                        .inset(px(2.0))
                        .border_1()
                        .border_color(theme::color(active.focus_ring))
                        .rounded(px(BROWSER_POPOVER_RADIUS - 3.0)),
                )
            });
        activation(
            button,
            &"browser-place".into(),
            Some(Rc::new(place)),
            window,
            cx,
        )
    }
}

/// The 1 px border every row and tab carries: the focus ring, or clear so that nothing shifts
/// when the ring appears.
fn focus_border(ringed: bool, active: &Theme) -> gpui::Hsla {
    if ringed {
        theme::color(active.focus_ring)
    } else {
        gpui::transparent_black()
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

        let fidelity_focused = self.fidelity_focus.is_focused(window);
        let families_focused = self.families_focus.is_focused(window);
        let filter_bar = no_pointer_focus(div().id("browser-fidelity"))
            .role(Role::TabList)
            .aria_label("Simulation model")
            .track_focus(&self.fidelity_focus.clone().tab_stop(true))
            .flex_none()
            .h(px(FILTER_BAR_HEIGHT))
            .px(px(8.0))
            .border_b_1()
            .border_color(theme::color(active.rule))
            .flex()
            .items_center()
            .gap(px(2.0))
            .children(FIDELITIES.map(|(id, label, fid)| {
                self.render_fidelity_tab(id, label, fid, fidelity_focused, active, cx)
            }));

        let mut families = no_pointer_focus(div().id("browser-categories"))
            .debug_selector(|| "browser-categories".to_owned())
            .role(Role::List)
            .aria_label("Families")
            .track_focus(&self.families_focus.clone().tab_stop(true))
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
            .child(self.render_family_row(None, families_focused, active, cx));
        for at in 0..self.categories.len() {
            families =
                families.child(self.render_family_row(Some(at), families_focused, active, cx));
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
                let clear =
                    cx.listener(|this, _: &ClickEvent, window, cx| this.clear_search(window, cx));
                let button = div()
                    .id("browser-clear-search")
                    .debug_selector(|| "browser-clear-search".to_owned())
                    .role(Role::Button)
                    .aria_label("Clear search")
                    .track_focus(&self.clear_focus.clone().tab_stop(true))
                    .flex_none()
                    .size(px(22.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(focus_border(self.clear_focus.is_focused(window), active))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::color(active.bg_raised)))
                    .child(Icon::new("x").size(px(13.0)).color(active.text_secondary));
                row.child(activation(
                    button,
                    &"browser-clear-search".into(),
                    Some(Rc::new(clear)),
                    window,
                    cx,
                ))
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
                                this.render_part_rows(range, !families_focused, active, cx)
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
            .on_action(cx.listener(|this, _: &NavNext, window, cx| {
                this.cycle_focus(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NavPrev, window, cx| {
                this.cycle_focus(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NavDown, window, cx| {
                this.move_vertically(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NavUp, window, cx| {
                this.move_vertically(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NavRight, window, cx| {
                this.move_horizontally(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NavLeft, window, cx| {
                this.move_horizontally(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NavConfirm, window, cx| {
                if this.clear_focus.is_focused(window) {
                    this.clear_search(window, cx);
                } else {
                    this.place_selected(cx);
                }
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
            .child(self.render_footer(active, window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::H;
    use crate::theme::ActiveTheme;
    use gpui::{TestAppContext, VisualTestContext};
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

        // Default view lists every built-in part.
        window
            .update(cx, |dialog, _, _| {
                assert_eq!(dialog.total_count(), Catalog::builtin().len());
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

        // Filtering by SchematicOnly returns connectors, switching regulators, etc.
        window
            .update(cx, |dialog, window, cx| {
                dialog.set_search_text("", Some(window), cx);
                dialog.set_fidelity(Some(SimClassification::SchematicOnly), cx);
                let schematic_only = dialog
                    .all_parts
                    .iter()
                    .filter(|part| part.sim_classification == SimClassification::SchematicOnly)
                    .count();
                assert_eq!(dialog.match_count(), schematic_only);
                assert!(schematic_only > 0);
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
                    ("lm2596-5.0", "LM2596", None),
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

    fn open_in_shell(cx: &mut TestAppContext) -> (H, &mut VisualTestContext) {
        let (h, cx) = crate::shell::test_support::open(cx);
        reopen(&h, cx);
        (h, cx)
    }

    /// Opens the browser over the sheet, with the search field focused.
    fn reopen(h: &H, cx: &mut VisualTestContext) -> Entity<ComponentBrowserDialog> {
        cx.update(|window, cx| {
            let sheet = h.canvas.read(cx).focus_handle().clone();
            window.focus(&sheet, cx);
            h.shell
                .update(cx, |shell, cx| shell.open_component_browser(window, cx));
        });
        cx.run_until_parked();
        let dialog = dialog(h, cx).expect("browser opens");
        assert_eq!(focused_stop(&dialog, cx), Some(Stop::Search));
        dialog
    }

    fn dialog(h: &H, cx: &mut VisualTestContext) -> Option<Entity<ComponentBrowserDialog>> {
        cx.update(|_, cx| {
            let modal = h.shell.read(cx).modal_layer().read(cx);
            modal.active_dialog()?.clone().downcast().ok()
        })
    }

    fn focused_stop(
        dialog: &Entity<ComponentBrowserDialog>,
        cx: &mut VisualTestContext,
    ) -> Option<Stop> {
        cx.update(|window, cx| {
            let stops = dialog.read(cx).stops(cx);
            let at = stops.iter().find(|(_, handle)| handle.is_focused(window));
            at.map(|(stop, _)| *stop)
        })
    }

    fn keys(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    /// `UINV12`, `UINV13`: Tab and Shift+Tab visit every control of the browser, in order, and
    /// never reach the workspace behind it.
    #[gpui::test]
    fn uinv12_tab_cycles_the_browser_and_never_leaves_it(cx: &mut TestAppContext) {
        let (h, cx) = open_in_shell(cx);
        let dialog = dialog(&h, cx).unwrap();
        for typed in [false, true] {
            let mut order = vec![Stop::Search];
            if typed {
                cx.simulate_input("555");
                cx.run_until_parked();
                order.push(Stop::ClearSearch);
            }
            order.extend([Stop::Place, Stop::Fidelity, Stop::Families]);
            for step in 1..=2 * order.len() {
                keys(cx, "tab");
                assert_eq!(
                    focused_stop(&dialog, cx),
                    Some(order[step % order.len()]),
                    "Tab {step}, typed {typed}"
                );
            }
            for step in 1..=2 * order.len() {
                keys(cx, "shift-tab");
                assert_eq!(
                    focused_stop(&dialog, cx),
                    Some(order[(order.len() - step % order.len()) % order.len()]),
                    "Shift+Tab {step}, typed {typed}"
                );
            }
        }
    }

    /// `UINV12`: from every stop Esc closes the browser and returns to the sheet.
    #[gpui::test]
    fn uinv12_esc_closes_the_browser_from_every_stop(cx: &mut TestAppContext) {
        let (h, cx) = open_in_shell(cx);
        for tabs in 0..5 {
            let browser = dialog(&h, cx).unwrap();
            cx.simulate_input("555");
            for _ in 0..tabs {
                keys(cx, "tab");
            }
            let stop = focused_stop(&browser, cx);
            assert!(stop.is_some());
            keys(cx, "escape");
            assert!(dialog(&h, cx).is_none(), "Esc from {stop:?}");
            cx.update(|window, cx| {
                assert!(h.canvas.read(cx).focus_handle().is_focused(window));
            });
            reopen(&h, cx);
        }
    }

    /// `UINV12`: a pointer press on a filter can take away the button that holds focus. The
    /// browser keeps its keys.
    #[gpui::test]
    fn uinv12_the_browser_keeps_its_keys_when_the_focused_button_goes(cx: &mut TestAppContext) {
        let (h, cx) = open_in_shell(cx);
        for selector in ["browser-fid-schematic", "browser-fid-verified"] {
            let browser = dialog(&h, cx).unwrap();
            cx.simulate_input("ne555");
            keys(cx, "tab tab");
            assert_eq!(focused_stop(&browser, cx), Some(Stop::Place));
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
            assert!(cx.update(|_, cx| browser.read(cx).selected_part().is_none()));
            assert_eq!(focused_stop(&browser, cx), Some(Stop::Search), "{selector}");
            keys(cx, "escape");
            assert!(dialog(&h, cx).is_none(), "Esc closes the browser");
            reopen(&h, cx);
        }
    }

    /// `PINV3`: a part placed from the browser is placed again, not its symbol's default part,
    /// from the "In use" list.
    #[gpui::test]
    fn in_use_places_the_browsed_part_again(cx: &mut TestAppContext) {
        let (h, cx) = open_in_shell(cx);
        cx.simulate_input("ir2104");
        keys(cx, "enter");
        let sheet = crate::shell::test_support::SHEET_POINT;
        cx.simulate_click(sheet, gpui::Modifiers::none());
        keys(cx, "escape");
        for selector in ["toolbar-in-use", "picker-in-use-omnia:ir2104"] {
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
        }
        cx.simulate_click(
            gpui::point(sheet.x + px(200.0), sheet.y),
            gpui::Modifiers::none(),
        );
        keys(cx, "escape");
        cx.update(|_, cx| {
            let document = h.workspace.read(cx).active_document().unwrap().clone();
            let doc = document.read(cx).doc().read(cx);
            assert_eq!(doc.part_count(), 2);
            let ids: Vec<_> = doc.part_defs().map(|(_, d)| d.source_id.clone()).collect();
            assert_eq!(ids, ["omnia:ir2104".into()]);
        });
    }

    /// `UINV12`: Enter places the selected component from every stop but the Clear button, which
    /// it presses. Space presses the focused button.
    #[gpui::test]
    fn uinv12_enter_and_space_act_on_the_focused_stop(cx: &mut TestAppContext) {
        let (h, cx) = open_in_shell(cx);
        for (tabs, key) in [
            (0, "enter"),
            (2, "enter"),
            (2, "space"),
            (3, "enter"),
            (4, "enter"),
        ] {
            cx.simulate_input("ne555");
            for _ in 0..tabs {
                keys(cx, "tab");
            }
            keys(cx, key);
            assert!(dialog(&h, cx).is_none(), "{key} after {tabs} tabs places");
            cx.simulate_click(
                crate::shell::test_support::SHEET_POINT,
                gpui::Modifiers::none(),
            );
            keys(cx, "escape");
            cx.update(|_, cx| {
                let document = h.workspace.read(cx).active_document().unwrap().clone();
                let doc = document.read(cx).doc().clone();
                doc.update(cx, |doc, _| {
                    let (_, def) = doc.part_defs().next().expect("a placed part");
                    assert_eq!(&*def.source_id, "omnia:ne555");
                    assert_eq!(doc.part_count(), 1);
                    doc.undo().expect("undo placement");
                });
            });
            reopen(&h, cx);
        }
        for key in ["enter", "space"] {
            let browser = dialog(&h, cx).unwrap();
            cx.simulate_input("ne555");
            keys(cx, "tab");
            assert_eq!(focused_stop(&browser, cx), Some(Stop::ClearSearch));
            keys(cx, key);
            assert_eq!(focused_stop(&browser, cx), Some(Stop::Search), "{key}");
            cx.update(|_, cx| {
                let browser = browser.read(cx);
                assert_eq!(browser.match_count(), browser.total_count());
            });
        }
    }

    /// `UINV12`: the fidelity filter and the families are operable without a pointer, and the
    /// arrows still move through the components from the other stops.
    #[gpui::test]
    fn uinv12_arrows_choose_fidelity_family_and_component(cx: &mut TestAppContext) {
        let (h, cx) = open_in_shell(cx);
        let browser = dialog(&h, cx).unwrap();
        let state = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let b = browser.read(cx);
                (
                    b.selected_fidelity,
                    b.selected_category.clone(),
                    b.selected_index,
                )
            })
        };
        keys(cx, "down down up");
        assert_eq!(state(cx), (None, None, Some(1)));

        keys(cx, "shift-tab");
        assert_eq!(focused_stop(&browser, cx), Some(Stop::Families));
        let families: Vec<String> = cx.update(|_, cx| {
            let categories = &browser.read(cx).categories;
            categories
                .iter()
                .map(|(name, _)| name.to_string())
                .collect()
        });
        for family in &families {
            keys(cx, "down");
            assert_eq!(state(cx), (None, Some(family.clone()), Some(0)));
            // The chosen row is scrolled into view.
            let at = families.iter().position(|name| name == family).unwrap();
            let row = cx.debug_bounds(row_selector(at)).expect("family row");
            let list = cx.debug_bounds("browser-categories").unwrap();
            assert!(
                row.top() >= list.top() && row.bottom() <= list.bottom(),
                "{family}: {row:?} in {list:?}"
            );
        }
        keys(cx, "down");
        assert_eq!(state(cx).1.as_ref(), families.last(), "stops at the end");
        for _ in 0..families.len() + 1 {
            keys(cx, "up");
        }
        assert_eq!(state(cx).1, None, "back to All families");

        keys(cx, "shift-tab");
        assert_eq!(focused_stop(&browser, cx), Some(Stop::Fidelity));
        for (_, _, fidelity) in &FIDELITIES[1..] {
            keys(cx, "right");
            assert_eq!(state(cx).0, *fidelity);
        }
        keys(cx, "right");
        assert_eq!(state(cx).0, Some(SimClassification::SchematicOnly));
        keys(cx, "left left left left left");
        assert_eq!(state(cx).0, None);
        keys(cx, "down");
        assert_eq!(state(cx), (None, None, Some(1)));
    }

    /// A press inside the browser never takes focus from the search field (`UINV12`).
    #[gpui::test]
    fn pointer_presses_keep_the_search_field_focused(cx: &mut TestAppContext) {
        let (h, cx) = open_in_shell(cx);
        let browser = dialog(&h, cx).unwrap();
        for selector in [
            "browser-fid-behavioural",
            "browser-cat-1",
            "browser-row-1",
            "browser-details",
            "browser-popover-header",
        ] {
            let at = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
            assert_eq!(focused_stop(&browser, cx), Some(Stop::Search), "{selector}");
        }
    }

    /// `debug_bounds` takes a static name; the few family rows are leaked once per test run.
    fn row_selector(at: usize) -> &'static str {
        Box::leak(format!("browser-cat-{at}").into_boxed_str())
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
