//! Searchable, categorised Component Library Browser styled after the ERC issues popover
//! (`sim/erc_bar.rs`, `design/omnia-5-erc.figcraft`; `PD7`, `UD5`, `UINV1`, `UINV12`, `UINV13`).
//!
//! Uses the same 11 px floating popover card, edge-to-edge 1 px `rule` hairlines, 42 px header
//! bar, quiet section labels, 52 px two-line rows with right chevrons, and 43 px action footer
//! as the ERC popup window.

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
    AnyElement, BoxShadow, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    IntoElement, MouseButton, ParentElement as _, Render, Role, ScrollHandle, SharedString,
    Subscription, Window, div, point, prelude::*, px,
};
use omnia_parts::{Catalog, PartQuery, PartSummary, SimClassification};
use omnia_theme::Theme;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Floating popover width (176 px category rail + 376 px ERC-proportioned list).
pub const BROWSER_DIALOG_WIDTH: f32 = 552.0;
/// Total popover height (42 header + 44 search + 34 filter + 300 list + 43 footer).
pub const BROWSER_DIALOG_HEIGHT: f32 = 463.0;
/// Corner radius matching `ERC_POPOVER_RADIUS` (`design/omnia-5-erc.figcraft`).
const BROWSER_POPOVER_RADIUS: f32 = 11.0;
/// Header and footer bar height matching `ERC_POPOVER_BAR_HEIGHT`.
const BROWSER_BAR_HEIGHT: f32 = 42.0;
/// Flush search row height (leaves crisp breathing room around the focused `TextField`).
const SEARCH_BAR_HEIGHT: f32 = 44.0;
/// Flush simulation-fidelity filter strip height.
const FILTER_BAR_HEIGHT: f32 = 34.0;
/// Scrollable body height (cleanly frames 5 full ERC rows and 10 category rows without clipping).
const BODY_LIST_HEIGHT: f32 = 300.0;
/// Left category rail width.
const SIDEBAR_WIDTH: f32 = 176.0;
/// Result row height matching `ERC_ROW_HEIGHT`.
const RESULT_ROW_HEIGHT: f32 = 52.0;
/// Maximum rows rendered in one slice to keep UI painting snappy even with 600+ matches.
const MAX_RENDERED_ROWS: usize = 200;

/// Event emitted by [`ComponentBrowserDialog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComponentBrowserEvent {
    /// Place the chosen catalog part by canonical `source_id` (e.g. `"omnia:ne555"`).
    Place(Arc<str>),
    /// Dismiss the browser without placing a part.
    Cancel,
}

/// Floating ERC-style searchable component browser backed by [`Catalog::builtin`].
pub struct ComponentBrowserDialog {
    all_parts: Vec<PartSummary>,
    filtered: Vec<usize>,
    categories: Vec<(SharedString, usize)>,
    selected_category: Option<String>,
    selected_fidelity: Option<SimClassification>,
    selected_index: Option<usize>,
    search: Entity<TextField>,
    list_scroll: ScrollHandle,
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
                format!(
                    "Search {} parts (555, MOSFET, 5V regulator)…",
                    all_parts.len()
                ),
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
            search,
            list_scroll: ScrollHandle::new(),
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
        let query_text = self.search.read(cx).text().trim().to_owned();
        let terms: Vec<String> = query_text
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();

        let mut cat_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut text_and_fidelity_matches: Vec<(u8, usize)> = Vec::new();

        for (idx, part) in self.all_parts.iter().enumerate() {
            if let Some(fid) = self.selected_fidelity
                && part.sim_classification != fid
            {
                continue;
            }
            let Some(rank) = match_terms(part, &terms) else {
                continue;
            };
            *cat_counts.entry(part.category.to_string()).or_insert(0) += 1;
            text_and_fidelity_matches.push((rank, idx));
        }

        if terms.is_empty() {
            // Browse mode: group by category then alphabetical so ERC section headers stay
            // contiguous without repeating a category heading.
            text_and_fidelity_matches.sort_by(|&(_, ia), &(_, ib)| {
                let a = &self.all_parts[ia];
                let b = &self.all_parts[ib];
                a.category
                    .cmp(&b.category)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    .then_with(|| a.source_id.cmp(&b.source_id))
            });
        } else {
            // Search mode: highest-relevance matches first, then alphabetical.
            text_and_fidelity_matches.sort_by(|&(ra, ia), &(rb, ib)| {
                let a = &self.all_parts[ia];
                let b = &self.all_parts[ib];
                ra.cmp(&rb)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    .then_with(|| a.source_id.cmp(&b.source_id))
            });
        }

        self.categories = cat_counts
            .into_iter()
            .map(|(cat, count)| (SharedString::from(cat), count))
            .collect();

        self.filtered = text_and_fidelity_matches
            .into_iter()
            .filter_map(|(_, idx)| {
                if let Some(cat) = &self.selected_category
                    && !self.all_parts[idx].category.eq_ignore_ascii_case(cat)
                {
                    return None;
                }
                Some(idx)
            })
            .collect();

        self.selected_index = if self.filtered.is_empty() {
            None
        } else {
            Some(0)
        };
        self.list_scroll.set_offset(point(px(0.0), px(0.0)));
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.filtered.len().min(MAX_RENDERED_ROWS);
        if len == 0 {
            return;
        }
        let next = match self.selected_index {
            Some(cur) => (cur as isize + delta).clamp(0, (len - 1) as isize) as usize,
            None => 0,
        };
        if self.selected_index != Some(next) {
            self.selected_index = Some(next);
            let target_y = (next as f32 * RESULT_ROW_HEIGHT - 80.0).max(0.0);
            self.list_scroll.set_offset(point(px(0.0), px(-target_y)));
            cx.notify();
        }
    }

    fn place_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(part) = self.selected_part() {
            cx.emit(ComponentBrowserEvent::Place(Arc::clone(&part.source_id)));
        }
    }

    fn fidelity_dot_color(fid: SimClassification, active: &Theme) -> gpui::Hsla {
        match fid {
            SimClassification::Verified => theme::color(active.accent_mint),
            SimClassification::Behavioural => theme::color(active.probe_a),
            SimClassification::Approximate => theme::color(active.status_warning),
            SimClassification::SchematicOnly => theme::color(active.text_muted),
        }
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
        let mut tab = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .cursor_pointer()
            .when(selected, |el| el.bg(theme::color(active.bg_raised)))
            .hover(|s| s.bg(theme::color(active.bg_raised)));

        if let Some(f) = fid {
            tab = tab.child(
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded_full()
                    .bg(Self::fidelity_dot_color(f, active)),
            );
        }

        tab.child(
            div()
                .font_family(crate::fonts::UI)
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_size(px(11.5))
                .text_color(theme::color(if selected {
                    active.text_primary
                } else {
                    active.text_secondary
                }))
                .child(label),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.set_fidelity(fid, cx);
            }),
        )
        .into_any_element()
    }

    fn render_part_row(
        &self,
        row_idx: usize,
        part: &PartSummary,
        is_sel: bool,
        active: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sym_name = part.symbol_name.clone();
        let source_for_dbl = Arc::clone(&part.source_id);
        let dot_color = Self::fidelity_dot_color(part.sim_classification, active);
        let fid_label = match part.sim_classification {
            SimClassification::SchematicOnly => "Schematic",
            other => other.label(),
        };
        let row_id = SharedString::from(format!("browser-row-{row_idx}"));
        let selector = row_id.to_string();

        no_pointer_focus(
            div()
                .id(row_id)
                .debug_selector(move || selector)
                .role(Role::MenuItem)
                .aria_label(part.name.to_string())
                .aria_description(part.description.to_string()),
        )
        .flex_none()
        .mx(px(6.0))
        .h(px(RESULT_ROW_HEIGHT))
        .pl(px(10.0))
        .pr(px(12.0))
        .rounded(px(7.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(13.0))
        .cursor_pointer()
        // Always draw the 1 px border so keyboard highlight never shifts layout (as ERC rows).
        .border_1()
        .border_color(theme::color(if is_sel {
            active.focus_ring
        } else {
            active.bg_card
        }))
        .when(is_sel, |row| row.bg(theme::color(active.bg_raised)))
        .hover(|s| s.bg(theme::color(active.bg_raised)))
        .child(
            div()
                .size(px(18.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    gpui::svg()
                        .path(crate::assets::symbol_thumb_path(&sym_name))
                        .size(px(18.0))
                        .text_color(theme::color(active.text_primary)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(7.0))
                        .child(
                            div()
                                .truncate()
                                .font_family(crate::fonts::UI)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(13.0))
                                .text_color(theme::color(active.text_primary))
                                .child(part.name.to_string()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(dot_color))
                                .child(
                                    div()
                                        .font_family(crate::fonts::UI)
                                        .text_size(px(11.0))
                                        .text_color(theme::color(active.text_secondary))
                                        .child(fid_label),
                                ),
                        ),
                )
                .child(
                    div()
                        .truncate()
                        .font_family(crate::fonts::UI)
                        .text_size(px(11.5))
                        .text_color(theme::color(active.text_secondary))
                        .child(part.description.to_string()),
                ),
        )
        .child(
            Icon::new("chevron-right")
                .size(px(14.0))
                .color(active.text_secondary),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.selected_index = Some(row_idx);
                if event.click_count >= 2 {
                    cx.emit(ComponentBrowserEvent::Place(Arc::clone(&source_for_dbl)));
                } else {
                    cx.notify();
                }
            }),
        )
        .into_any_element()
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
        let visible = matched.min(MAX_RENDERED_ROWS);
        let is_searching = !self.search.read(cx).text().trim().is_empty();

        let status_text = if matched == total {
            format!("{total} parts")
        } else if matched == 1 {
            format!("1 of {total} parts")
        } else {
            format!("{matched} of {total} parts")
        };

        // 1. ERC-style flush header bar (42 px, 16 px padding, 1 px bottom rule).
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
                div()
                    .font_family(crate::fonts::UI)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.0))
                    .text_color(theme::color(active.text_primary))
                    .child("Component library"),
            )
            .child(
                div()
                    .id("browser-popover-status")
                    .debug_selector(|| "browser-popover-status".to_owned())
                    .role(Role::Status)
                    .aria_label(status_text.clone())
                    .font_family(crate::fonts::UI)
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_secondary))
                    .child(status_text),
            );

        // 2. Flush inline search row (40 px, 16 px padding, 1 px bottom rule — no inset box).
        let search_bar = div()
            .flex_none()
            .h(px(SEARCH_BAR_HEIGHT))
            .px(px(16.0))
            .border_b_1()
            .border_color(theme::color(active.rule))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(
                Icon::new("search")
                    .size(px(15.0))
                    .color(active.text_secondary),
            )
            .child(div().flex_1().min_w_0().child(self.search.clone()))
            .when(is_searching, |row| {
                row.child(
                    no_pointer_focus(
                        div()
                            .id("browser-clear-search")
                            .debug_selector(|| "browser-clear-search".to_owned())
                            .role(Role::Button)
                            .aria_label("Clear search")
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

        // 3. Quiet flat fidelity filter bar (34 px, 1 px bottom rule — no pill borders).
        let filter_bar = div()
            .flex_none()
            .h(px(FILTER_BAR_HEIGHT))
            .px(px(10.0))
            .border_b_1()
            .border_color(theme::color(active.rule))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .child(self.render_fidelity_tab("browser-fid-all", "All", None, active, cx))
            .child(self.render_fidelity_tab(
                "browser-fid-verified",
                "Verified",
                Some(SimClassification::Verified),
                active,
                cx,
            ))
            .child(self.render_fidelity_tab(
                "browser-fid-behavioural",
                "Behavioural",
                Some(SimClassification::Behavioural),
                active,
                cx,
            ))
            .child(self.render_fidelity_tab(
                "browser-fid-approximate",
                "Approximate",
                Some(SimClassification::Approximate),
                active,
                cx,
            ))
            .child(self.render_fidelity_tab(
                "browser-fid-schematic",
                "Schematic",
                Some(SimClassification::SchematicOnly),
                active,
                cx,
            ));

        // 4a. Left category sidebar (ERC-style compact rows).
        let all_cat_count: usize = self.categories.iter().map(|(_, c)| *c).sum();
        let all_selected = self.selected_category.is_none();

        let mut cat_list = div()
            .id("browser-categories")
            .debug_selector(|| "browser-categories".to_owned())
            .track_scroll(&self.cat_scroll)
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .py(px(6.0))
            .gap(px(1.0));

        cat_list = cat_list.child(
            no_pointer_focus(div().id("browser-cat-all"))
                .flex_none()
                .mx(px(6.0))
                .h(px(28.0))
                .px(px(10.0))
                .rounded(px(7.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .cursor_pointer()
                .when(all_selected, |el| el.bg(theme::color(active.bg_raised)))
                .hover(|s| s.bg(theme::color(active.bg_raised)))
                .child(
                    div()
                        .font_family(crate::fonts::UI)
                        .font_weight(if all_selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_size(px(12.0))
                        .text_color(theme::color(if all_selected {
                            active.text_primary
                        } else {
                            active.text_secondary
                        }))
                        .child("All categories"),
                )
                .child(
                    div()
                        .font_family(crate::fonts::UI)
                        .text_size(px(11.0))
                        .text_color(theme::color(active.text_secondary))
                        .child(all_cat_count.to_string()),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.set_category(None, cx)),
                ),
        );

        for (idx, (cat_label, count)) in self.categories.iter().enumerate() {
            let is_sel = self
                .selected_category
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case(cat_label.as_ref()));
            let cat_owned = cat_label.to_string();
            let row_id = SharedString::from(format!("browser-cat-{idx}"));
            cat_list = cat_list.child(
                no_pointer_focus(div().id(row_id))
                    .flex_none()
                    .mx(px(6.0))
                    .h(px(28.0))
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .when(is_sel, |el| el.bg(theme::color(active.bg_raised)))
                    .hover(|s| s.bg(theme::color(active.bg_raised)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(crate::fonts::UI)
                            .font_weight(if is_sel {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_size(px(12.0))
                            .text_color(theme::color(if is_sel {
                                active.text_primary
                            } else {
                                active.text_secondary
                            }))
                            .child(cat_label.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(crate::fonts::UI)
                            .text_size(px(11.0))
                            .text_color(theme::color(active.text_secondary))
                            .child(count.to_string()),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.set_category(Some(cat_owned.clone()), cx);
                        }),
                    ),
            );
        }

        // 4b. Right ERC-style scrollable results list with quiet section headers.
        let mut results_list = div()
            .id("browser-results")
            .debug_selector(|| "browser-results".to_owned())
            .role(Role::List)
            .aria_label("Matching components")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .flex()
            .flex_col()
            .pb(px(6.0));

        if visible == 0 {
            // Exact ERC empty state geometry.
            results_list = results_list.child(
                div()
                    .id("browser-empty-state")
                    .debug_selector(|| "browser-empty-state".to_owned())
                    .role(Role::Status)
                    .flex_none()
                    .mt(px(6.0))
                    .mx(px(6.0))
                    .h(px(RESULT_ROW_HEIGHT + 12.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(13.0))
                    .child(
                        Icon::new("info-circle")
                            .size(px(18.0))
                            .color(active.text_secondary),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .truncate()
                                    .font_family(crate::fonts::UI)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(13.0))
                                    .text_color(theme::color(active.text_primary))
                                    .child("No matching components"),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family(crate::fonts::UI)
                                    .text_size(px(11.5))
                                    .text_color(theme::color(active.text_secondary))
                                    .child("Try another part number, keyword, or filter."),
                            ),
                    ),
            );
        } else if is_searching {
            // Search mode: single quiet section header, relevance-ranked rows.
            let heading = match &self.selected_category {
                Some(cat) => format!("{cat} · {matched}"),
                None => format!("Matches · {matched}"),
            };
            results_list = results_list.child(
                div()
                    .flex_none()
                    .px(px(16.0))
                    .pt(px(12.0))
                    .pb(px(6.0))
                    .font_family(crate::fonts::UI)
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_secondary))
                    .child(heading),
            );
            for row_idx in 0..visible {
                let part = &self.all_parts[self.filtered[row_idx]];
                let is_sel = self.selected_index == Some(row_idx);
                results_list =
                    results_list.child(self.render_part_row(row_idx, part, is_sel, active, cx));
            }
        } else {
            // Browse mode: exact ERC-style category sections with 1 px hairline dividers.
            let mut prev_cat: Option<&str> = None;
            for row_idx in 0..visible {
                let part = &self.all_parts[self.filtered[row_idx]];
                let cat = part.category.as_ref();
                if prev_cat != Some(cat) {
                    if prev_cat.is_some() {
                        results_list = results_list.child(
                            div()
                                .mx(px(16.0))
                                .mt(px(4.0))
                                .h(px(1.0))
                                .flex_none()
                                .bg(theme::color(active.rule)),
                        );
                    }
                    let count = self
                        .categories
                        .iter()
                        .find(|(c, _)| c.as_ref() == cat)
                        .map_or(0, |(_, n)| *n);
                    results_list = results_list.child(
                        div()
                            .flex_none()
                            .px(px(16.0))
                            .pt(px(12.0))
                            .pb(px(6.0))
                            .font_family(crate::fonts::UI)
                            .text_size(px(11.5))
                            .text_color(theme::color(active.text_secondary))
                            .child(format!("{cat} · {count}")),
                    );
                    prev_cat = Some(cat);
                }
                let is_sel = self.selected_index == Some(row_idx);
                results_list =
                    results_list.child(self.render_part_row(row_idx, part, is_sel, active, cx));
            }
        }

        if matched > MAX_RENDERED_ROWS {
            results_list = results_list.child(
                div()
                    .flex_none()
                    .px(px(16.0))
                    .py(px(8.0))
                    .font_family(crate::fonts::UI)
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_secondary))
                    .child(format!(
                        "Showing first {MAX_RENDERED_ROWS} of {matched} · search or pick a category"
                    )),
            );
        }

        // 5. ERC-style flush action footer bar (43 px, 1 px top rule, full-bleed hover).
        let footer = if let Some(part) = self.selected_part() {
            let sym_name = part.symbol_name.clone();
            let part_name = part.name.to_string();
            let fid_label = part.sim_classification.label();
            let source_id = part.source_id.to_string();
            no_pointer_focus(
                div()
                    .id("browser-place")
                    .debug_selector(|| "browser-place".to_owned())
                    .role(Role::MenuItem)
                    .aria_label(format!("Place {part_name}")),
            )
            .flex_none()
            .h(px(BROWSER_BAR_HEIGHT + 1.0))
            .px(px(16.0))
            .flex()
            .items_center()
            .gap(px(13.0))
            .border_t_1()
            .border_color(theme::color(active.rule))
            .rounded_b(px(BROWSER_POPOVER_RADIUS - 1.0))
            .cursor_pointer()
            .hover(|style| style.bg(theme::color(active.bg_raised)))
            .child(
                div()
                    .size(px(16.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        gpui::svg()
                            .path(crate::assets::symbol_thumb_path(&sym_name))
                            .size(px(16.0))
                            .text_color(theme::color(active.text_secondary)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_none()
                            .font_family(crate::fonts::UI)
                            .text_size(px(12.5))
                            .text_color(theme::color(active.text_primary))
                            .child(format!("Place {part_name}")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(crate::fonts::UI)
                            .text_size(px(11.5))
                            .text_color(theme::color(active.text_secondary))
                            .child(format!("· {fid_label} · {source_id}")),
                    ),
            )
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
        } else {
            div()
                .id("browser-place-empty")
                .flex_none()
                .h(px(BROWSER_BAR_HEIGHT + 1.0))
                .px(px(16.0))
                .flex()
                .items_center()
                .gap(px(13.0))
                .border_t_1()
                .border_color(theme::color(active.rule))
                .rounded_b(px(BROWSER_POPOVER_RADIUS - 1.0))
                .child(
                    div()
                        .font_family(crate::fonts::UI)
                        .text_size(px(12.0))
                        .text_color(theme::color(active.text_secondary))
                        .child("Select a component to place"),
                )
        };

        // Outer floating popover card — exact ERC popover styling (`Popover` + `ERC_POPOVER_RADIUS`).
        div()
            .id("dialog-component-browser")
            .debug_selector(|| "dialog-component-browser".to_owned())
            .role(Role::Dialog)
            .aria_label("Component library")
            .occlude()
            .w(px(BROWSER_DIALOG_WIDTH))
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
            .child(search_bar)
            .child(filter_bar)
            .child(
                div()
                    .h(px(BODY_LIST_HEIGHT))
                    .flex()
                    .flex_row()
                    .min_h_0()
                    .child(
                        div()
                            .w(px(SIDEBAR_WIDTH))
                            .flex_none()
                            .min_h_0()
                            .border_r_1()
                            .border_color(theme::color(active.rule))
                            .flex()
                            .flex_col()
                            .child(cat_list),
                    )
                    .child(results_list),
            )
            .child(footer)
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
