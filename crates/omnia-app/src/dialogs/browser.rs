//! Modal searchable, categorised Component Library Browser (`PD7`, `UD5`, `UINV1`, `UINV12`,
//! `UINV13`).
//!
//! Lets users search across the entire built-in catalog by part number, keyword, category, or
//! tags (e.g. `"555"`, `"N-channel MOSFET"`, `"5V regulator"`), filter by category and
//! simulation classification (`Verified`, `Behavioural`, `Approximate`, `Schematic only`),
//! inspect symbol & model details, and arm direct placement of the chosen catalog part on the
//! active sheet.

use super::dialog_card;
use crate::{
    keymap::{NavCancel, NavConfirm, NavDown, NavUp},
    theme::{self, ThemeObserver},
    widgets::{
        ButtonVariant, Icon, TextButton,
        button::no_pointer_focus,
        text_field::{TextField, TextFieldEvent},
    },
};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, IntoElement, MouseButton,
    ParentElement as _, Render, Role, ScrollHandle, SharedString, Subscription, Window, div, point,
    prelude::*, px,
};
use omnia_parts::{Catalog, PartQuery, PartSummary, SimClassification};
use omnia_theme::Theme;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Modal width for the Component Library Browser (`UD5`, fits `UK1` 960x600 minimum window).
pub const BROWSER_DIALOG_WIDTH: f32 = 760.0;
/// Modal height for the Component Library Browser.
pub const BROWSER_DIALOG_HEIGHT: f32 = 540.0;
/// Width of the left category sidebar.
const SIDEBAR_WIDTH: f32 = 186.0;
/// Height of each result row in the scrollable parts list.
const RESULT_ROW_HEIGHT: f32 = 46.0;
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

/// Modal searchable component browser backed by [`Catalog::builtin`].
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
    place_focus: FocusHandle,
    cancel_focus: FocusHandle,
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
                    "Search {} parts (e.g. 555, N-channel MOSFET, 5V regulator)…",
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
            place_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            theme_observer: ThemeObserver::default(),
            _subscriptions: vec![search_sub],
        };
        dialog.refresh_filter(cx);
        dialog
    }

    /// Focus handle given initial focus when the dialog opens (the search input).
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

        // First collect all text+fidelity matches to compute live per-category counts.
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

        // Preserve ranking when searching, then alphabetical by name/source_id.
        text_and_fidelity_matches.sort_by(|&(ra, ia), &(rb, ib)| {
            let a = &self.all_parts[ia];
            let b = &self.all_parts[ib];
            ra.cmp(&rb)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.source_id.cmp(&b.source_id))
        });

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
        if self.filtered.is_empty() {
            self.selected_index = None;
            return;
        }
        let visible_len = self.filtered.len().min(MAX_RENDERED_ROWS);
        let next = match self.selected_index {
            None => 0,
            Some(curr) => {
                let target = (curr as isize + delta).clamp(0, (visible_len - 1) as isize);
                target as usize
            }
        };
        self.selected_index = Some(next);
        // Keep the highlighted row roughly scrolled into view.
        let row_top = next as f32 * RESULT_ROW_HEIGHT;
        let current_scroll_y = -f32::from(self.list_scroll.offset().y);
        let viewport_h = 260.0;
        if row_top < current_scroll_y {
            self.list_scroll.set_offset(point(px(0.0), px(-row_top)));
        } else if row_top + RESULT_ROW_HEIGHT > current_scroll_y + viewport_h {
            let new_top = (row_top + RESULT_ROW_HEIGHT - viewport_h).max(0.0);
            self.list_scroll.set_offset(point(px(0.0), px(-new_top)));
        }
        cx.notify();
    }

    fn place_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(part) = self.selected_part() {
            cx.emit(ComponentBrowserEvent::Place(Arc::clone(&part.source_id)));
        }
    }

    fn fidelity_dot_color(classification: SimClassification, active: &Theme) -> gpui::Hsla {
        match classification {
            SimClassification::Verified => theme::color(active.accent_mint),
            SimClassification::Behavioural => theme::color(active.text_primary),
            SimClassification::Approximate => theme::color(active.status_warning),
            SimClassification::SchematicOnly => theme::color(active.text_muted),
        }
    }

    fn fidelity_blurb(classification: SimClassification) -> &'static str {
        match classification {
            SimClassification::Verified => "Ideal primitive or verified electrical model",
            SimClassification::Behavioural => "Original CC0 behavioural SPICE macromodel",
            SimClassification::Approximate => "Generic CC0 SPICE approximation",
            SimClassification::SchematicOnly => "Schematic symbol and pinout only (no SPICE model)",
        }
    }

    fn render_fidelity_pill(
        &self,
        id: &'static str,
        label: &'static str,
        target: Option<SimClassification>,
        active: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.selected_fidelity == target;
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .role(Role::Button)
            .h(px(24.0))
            .px(px(9.0))
            .rounded(px(12.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .cursor_pointer()
            .border_1()
            .border_color(theme::color(if selected {
                active.text_primary
            } else {
                active.rule
            }))
            .bg(theme::color(if selected {
                active.bg_raised
            } else {
                active.bg_inset
            }))
            .hover(|s| s.bg(theme::color(active.bg_raised)))
            .when_some(target, |pill, fid| {
                pill.child(
                    div()
                        .size(px(6.0))
                        .rounded(px(3.0))
                        .bg(Self::fidelity_dot_color(fid, active)),
                )
            })
            .child(
                div()
                    .font_family(crate::fonts::UI)
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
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
                    this.set_fidelity(target, cx);
                }),
            )
    }
}

/// Scores how well `part` matches all whitespace-separated lowercase `terms`.
/// Returns `None` if any term does not match; lower rank sorts first.
fn match_terms(part: &PartSummary, terms: &[String]) -> Option<u8> {
    if terms.is_empty() {
        return Some(3);
    }
    let name_l = part.name.to_lowercase();
    let id_l = part.id.as_str().to_lowercase();
    let cat_l = part.category.to_lowercase();
    let desc_l = part.description.to_lowercase();
    let tags_l: Vec<String> = part.tags.iter().map(|t| t.to_lowercase()).collect();

    let mut worst_rank: u8 = 0;
    for term in terms {
        let rank = if name_l == *term || id_l == *term {
            0
        } else if name_l.starts_with(term) || id_l.starts_with(term) {
            1
        } else if name_l.contains(term)
            || id_l.contains(term)
            || tags_l.iter().any(|t| t.contains(term))
        {
            2
        } else if cat_l.contains(term) || desc_l.contains(term) {
            3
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
        let all_cat_count: usize = self.categories.iter().map(|(_, c)| *c).sum();

        let count_text = if matched == total {
            format!("{total} parts")
        } else {
            format!("{matched} of {total} parts")
        };

        // Left sidebar: categories
        let mut cat_list = div()
            .id("browser-categories")
            .track_scroll(&self.cat_scroll)
            .overflow_y_scroll()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pr(px(4.0));

        let all_selected = self.selected_category.is_none();
        cat_list = cat_list.child(
            div()
                .id("browser-cat-all")
                .debug_selector(|| "browser-cat-all".to_owned())
                .h(px(28.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .bg(theme::color(if all_selected {
                    active.bg_raised
                } else {
                    active.bg_card
                }))
                .hover(|s| s.bg(theme::color(active.bg_raised)))
                .child(
                    div()
                        .font_family(crate::fonts::UI)
                        .font_weight(if all_selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_size(px(12.0))
                        .text_color(theme::color(active.text_primary))
                        .child("All categories"),
                )
                .child(
                    div()
                        .font_family(crate::fonts::MONO)
                        .text_size(px(10.5))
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
                div()
                    .id(row_id)
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .bg(theme::color(if is_sel {
                        active.bg_raised
                    } else {
                        active.bg_card
                    }))
                    .hover(|s| s.bg(theme::color(active.bg_raised)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(crate::fonts::UI)
                            .font_weight(if is_sel {
                                FontWeight::SEMIBOLD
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
                            .font_family(crate::fonts::MONO)
                            .text_size(px(10.5))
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

        // Right results list
        let mut results_list = div()
            .id("browser-results")
            .debug_selector(|| "browser-results".to_owned())
            .track_scroll(&self.list_scroll)
            .overflow_y_scroll()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pr(px(4.0));

        if visible == 0 {
            results_list = results_list.child(
                div()
                    .py(px(32.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .font_family(crate::fonts::UI)
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(13.0))
                            .text_color(theme::color(active.text_primary))
                            .child("No matching components"),
                    )
                    .child(
                        div()
                            .font_family(crate::fonts::UI)
                            .text_size(px(12.0))
                            .text_color(theme::color(active.text_secondary))
                            .child("Try a different part number, keyword, or filter."),
                    ),
            );
        } else {
            for row_idx in 0..visible {
                let part = &self.all_parts[self.filtered[row_idx]];
                let is_sel = self.selected_index == Some(row_idx);
                let sym_name = part.symbol_name.clone();
                let source_for_dbl = Arc::clone(&part.source_id);
                let dot_color = Self::fidelity_dot_color(part.sim_classification, active);
                let badge_label = part.sim_classification.label();
                let row_id = SharedString::from(format!("browser-row-{row_idx}"));

                results_list = results_list.child(
                    div()
                        .id(row_id)
                        .h(px(RESULT_ROW_HEIGHT))
                        .px(px(10.0))
                        .rounded(px(7.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .cursor_pointer()
                        .border_1()
                        .border_color(theme::color(if is_sel {
                            active.focus_ring
                        } else {
                            active.bg_card
                        }))
                        .bg(theme::color(if is_sel {
                            active.bg_raised
                        } else {
                            active.bg_card
                        }))
                        .hover(|s| s.bg(theme::color(active.bg_raised)))
                        .child(
                            div()
                                .size(px(22.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    gpui::svg()
                                        .path(crate::assets::symbol_thumb_path(&sym_name))
                                        .size(px(20.0))
                                        .text_color(theme::color(active.text_primary)),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .font_family(crate::fonts::UI)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_size(px(12.5))
                                                .text_color(theme::color(active.text_primary))
                                                .child(part.name.to_string()),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .font_family(crate::fonts::UI)
                                                .text_size(px(11.0))
                                                .text_color(theme::color(active.text_secondary))
                                                .child(part.category.to_string()),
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
                            div()
                                .flex_none()
                                .h(px(20.0))
                                .px(px(7.0))
                                .rounded(px(10.0))
                                .bg(theme::color(active.bg_inset))
                                .border_1()
                                .border_color(theme::color(active.rule))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .child(div().size(px(6.0)).rounded(px(3.0)).bg(dot_color))
                                .child(
                                    div()
                                        .font_family(crate::fonts::MONO)
                                        .text_size(px(10.0))
                                        .text_color(theme::color(active.text_secondary))
                                        .child(badge_label),
                                ),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.selected_index = Some(row_idx);
                                if event.click_count >= 2 {
                                    cx.emit(ComponentBrowserEvent::Place(Arc::clone(
                                        &source_for_dbl,
                                    )));
                                } else {
                                    cx.notify();
                                }
                            }),
                        ),
                );
            }
            if matched > MAX_RENDERED_ROWS {
                results_list = results_list.child(
                    div()
                        .py(px(8.0))
                        .px(px(10.0))
                        .font_family(crate::fonts::UI)
                        .text_size(px(11.5))
                        .text_color(theme::color(active.text_secondary))
                        .child(format!(
                            "Showing first {MAX_RENDERED_ROWS} of {matched} matches — narrow search to see more."
                        )),
                );
            }
        }

        // Selected part detail footer card
        let detail = if let Some(part) = self.selected_part() {
            let dot_color = Self::fidelity_dot_color(part.sim_classification, active);
            let blurb = Self::fidelity_blurb(part.sim_classification);
            div()
                .p(px(10.0))
                .rounded(px(8.0))
                .bg(theme::color(active.bg_inset))
                .border_1()
                .border_color(theme::color(active.rule))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .size(px(40.0))
                        .flex_none()
                        .rounded(px(7.0))
                        .bg(theme::color(active.bg_panel))
                        .border_1()
                        .border_color(theme::color(active.rule))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            gpui::svg()
                                .path(crate::assets::symbol_thumb_path(&part.symbol_name))
                                .size(px(28.0))
                                .text_color(theme::color(active.text_primary)),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .font_family(crate::fonts::UI)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(13.0))
                                        .text_color(theme::color(active.text_primary))
                                        .child(part.name.to_string()),
                                )
                                .child(
                                    div()
                                        .font_family(crate::fonts::MONO)
                                        .text_size(px(10.5))
                                        .text_color(theme::color(active.text_secondary))
                                        .child(part.source_id.to_string()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(div().size(px(6.0)).rounded(px(3.0)).bg(dot_color))
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(crate::fonts::UI)
                                        .text_size(px(11.5))
                                        .text_color(theme::color(active.text_secondary))
                                        .child(format!(
                                            "{} — {}",
                                            part.sim_classification.label(),
                                            blurb
                                        )),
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
        } else {
            div()
                .p(px(10.0))
                .rounded(px(8.0))
                .bg(theme::color(active.bg_inset))
                .border_1()
                .border_color(theme::color(active.rule))
                .font_family(crate::fonts::UI)
                .text_size(px(12.0))
                .text_color(theme::color(active.text_secondary))
                .child("Select a component to inspect its simulation model and place it.")
        };

        let can_place = self.selected_part().is_some();

        dialog_card("dialog-component-browser", "Component library", active)
            .w(px(BROWSER_DIALOG_WIDTH))
            .max_w(px(BROWSER_DIALOG_WIDTH))
            .h(px(BROWSER_DIALOG_HEIGHT))
            .gap(px(10.0))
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
            // Header
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .font_family(crate::fonts::HEADER)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(16.0))
                                    .text_color(theme::color(active.text_primary))
                                    .child("Component library"),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(6.0))
                                    .bg(theme::color(active.bg_inset))
                                    .font_family(crate::fonts::MONO)
                                    .text_size(px(11.0))
                                    .text_color(theme::color(active.text_secondary))
                                    .child(count_text),
                            ),
                    )
                    .child(
                        no_pointer_focus(
                            div()
                                .id("browser-close")
                                .debug_selector(|| "browser-close".to_owned())
                                .role(Role::Button)
                                .aria_label("Close")
                                .size(px(26.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme::color(active.bg_raised)))
                                .child(Icon::new("x").size(px(15.0)).color(active.text_secondary)),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|_, _, _, cx| cx.emit(ComponentBrowserEvent::Cancel)),
                        ),
                    ),
            )
            // Search input (UK15 search-field styling)
            .child(
                div()
                    .h(px(34.0))
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .bg(theme::color(active.bg_inset))
                    .border_1()
                    .border_color(theme::color(active.rule))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Icon::new("search")
                            .size(px(15.0))
                            .color(active.text_secondary),
                    )
                    .child(div().flex_1().min_w_0().child(self.search.clone())),
            )
            // Simulation fidelity filter pills
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(self.render_fidelity_pill("browser-fid-all", "All", None, active, cx))
                    .child(self.render_fidelity_pill(
                        "browser-fid-verified",
                        "Verified",
                        Some(SimClassification::Verified),
                        active,
                        cx,
                    ))
                    .child(self.render_fidelity_pill(
                        "browser-fid-behavioural",
                        "Behavioural",
                        Some(SimClassification::Behavioural),
                        active,
                        cx,
                    ))
                    .child(self.render_fidelity_pill(
                        "browser-fid-approximate",
                        "Approximate",
                        Some(SimClassification::Approximate),
                        active,
                        cx,
                    ))
                    .child(self.render_fidelity_pill(
                        "browser-fid-schematic",
                        "Schematic only",
                        Some(SimClassification::SchematicOnly),
                        active,
                        cx,
                    )),
            )
            // 2-column body: categories + results
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .gap(px(12.0))
                    .child(
                        div()
                            .w(px(SIDEBAR_WIDTH))
                            .flex_none()
                            .min_h_0()
                            .border_r_1()
                            .border_color(theme::color(active.rule))
                            .pr(px(8.0))
                            .flex()
                            .flex_col()
                            .child(cat_list),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(results_list),
                    ),
            )
            // Selected detail preview
            .child(detail)
            // Footer actions
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(crate::fonts::UI)
                            .text_size(px(11.5))
                            .text_color(theme::color(active.text_secondary))
                            .child("Enter or double-click to place · Esc to close"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                TextButton::new("browser-cancel", "Cancel")
                                    .focus_handle(&self.cancel_focus)
                                    .variant(ButtonVariant::Plain)
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(ComponentBrowserEvent::Cancel);
                                    })),
                            )
                            .child(
                                TextButton::new("browser-place", "Place component")
                                    .focus_handle(&self.place_focus)
                                    .variant(ButtonVariant::Primary)
                                    .disabled(!can_place)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.place_selected(cx);
                                    })),
                            ),
                    ),
            )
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

        // Searching "555" finds NE555 and ranks it first.
        window
            .update(cx, |dialog, window, cx| {
                dialog.set_search_text("555", Some(window), cx);
                assert!(dialog.match_count() >= 5);
                let top = dialog.selected_part().expect("555 match");
                assert!(top.name.contains("555"), "got {}", top.name);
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
