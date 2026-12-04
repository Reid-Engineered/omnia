//! Home screen main panel: Grid/List switch, recovery cards, recent design cards, missing-file
//! entries, template row, and responsive column layout (`UD12`, `UD15`, `UK8`, `UK13`).

use super::{
    HOME_PANEL_RADIUS, HomeEvent, HomeScreen, HomeSection, HomeViewMode, RecentCardData,
    RecoveryCardData, TemplateItem, interactive_surface, preview::HomePreviewElement,
    stop_card_click_propagation, toast_overlay,
};
use crate::{
    theme,
    widgets::{ButtonVariant, Icon, TextButton},
};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement as _, Role, SharedString, Toggled,
    Window, div, prelude::*, px,
};
use omnia_theme::Theme;

/// Card height in Grid view (`UK8`).
pub const HOME_CARD_HEIGHT: f32 = 236.0;
/// Thumbnail height inside a Grid card (`UK8`).
pub const HOME_THUMB_HEIGHT: f32 = 152.0;
/// Card corner radius (`UK8`).
pub const HOME_CARD_RADIUS: f32 = 12.0;
/// Gap between cards (`UK8`).
pub const HOME_CARD_GAP: f32 = 16.0;
/// Main panel inner horizontal padding (`design/build-omnia.mjs`: 28 px).
pub const HOME_MAIN_PADDING: f32 = 28.0;
/// Template tile height (`UK8`).
pub const HOME_TEMPLATE_HEIGHT: f32 = 110.0;

/// Responsive card column count (`UD12`: 3, 2, 1 as the main panel narrows).
pub fn grid_columns(panel_width: f32) -> usize {
    if panel_width >= 960.0 {
        3
    } else if panel_width >= 680.0 {
        2
    } else {
        1
    }
}

/// Responsive template tile column count (`UK8`: 6 per row at full width, wrapping cleanly).
pub(crate) fn template_columns(panel_width: f32) -> usize {
    if panel_width >= 960.0 {
        6
    } else if panel_width >= 680.0 {
        3
    } else {
        2
    }
}

/// Renders the Home main panel (`UK8`, `UD15`, `UD12`).
pub(super) fn render_main_panel(
    home: &HomeScreen,
    panel_width: f32,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let (recovery, recent) = home.filtered_cards();
    let cols = grid_columns(panel_width);
    let has_filter = home.selected_project.is_some() || !home.search_query.trim().is_empty();

    let heading = if let Some(proj) = &home.selected_project {
        let name = proj
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| proj.display().to_string());
        format!("Projects \u{b7} {name}")
    } else {
        match home.section {
            HomeSection::Home => "Recent designs".to_owned(),
            HomeSection::Recent => "All recent designs".to_owned(),
        }
    };

    let subtitle = if has_filter {
        let total = recovery.len() + recent.len();
        if total == 1 {
            "1 matching design".to_owned()
        } else {
            format!("{total} matching designs")
        }
    } else {
        "Pick up where you left off, or start from a template.".to_owned()
    };

    let header = div()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap(px(16.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .min_w_0()
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(22.0))
                        .text_color(theme::color(active.text_primary))
                        .child(heading),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .font_family("Inter")
                                .text_size(px(13.5))
                                .text_color(theme::color(active.text_secondary))
                                .child(subtitle),
                        )
                        .when(has_filter, |this| {
                            this.child(
                                TextButton::new("home-clear-filters", "Clear filter")
                                    .variant(ButtonVariant::Plain)
                                    .height(px(24.0))
                                    .padding_x(px(8.0))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.clear_filters(window, cx);
                                    })),
                            )
                        }),
                ),
        )
        .child(view_switch(home.view_mode, active, window, cx));

    let body_content: AnyElement = if recovery.is_empty() && recent.is_empty() {
        empty_state(has_filter, active).into_any_element()
    } else {
        match home.view_mode {
            HomeViewMode::Grid => {
                let mut tiles: Vec<AnyElement> = Vec::with_capacity(recovery.len() + recent.len());
                for (idx, card) in recovery.iter().enumerate() {
                    tiles.push(recovery_grid_card(idx, card, active, window, cx));
                }
                for (idx, card) in recent.iter().enumerate() {
                    tiles.push(recent_grid_card(idx, card, active, window, cx));
                }
                chunk_into_rows(tiles, cols, HOME_CARD_GAP).into_any_element()
            }
            HomeViewMode::List => {
                let mut rows = div()
                    .id("home-list-view")
                    .debug_selector(|| "home-list-view".to_owned())
                    .flex()
                    .flex_col()
                    .gap(px(8.0));
                for (idx, card) in recovery.iter().enumerate() {
                    rows = rows.child(recovery_list_row(idx, card, active, window, cx));
                }
                for (idx, card) in recent.iter().enumerate() {
                    rows = rows.child(recent_list_row(idx, card, active, window, cx));
                }
                rows.into_any_element()
            }
        }
    };

    let show_templates = !home.templates.is_empty() && home.section == HomeSection::Home;
    let templates_section = show_templates.then(|| {
        render_templates_section(
            &home.templates,
            template_columns(panel_width),
            active,
            window,
            cx,
        )
    });

    div()
        .id("home-main-panel")
        .debug_selector(|| "home-main-panel".to_owned())
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .rounded(px(HOME_PANEL_RADIUS))
        .bg(theme::color(active.bg_panel))
        .overflow_hidden()
        .child(
            div()
                .id("home-main-scroll")
                .size_full()
                .overflow_y_scroll()
                .p(px(HOME_MAIN_PADDING))
                .gap(px(22.0))
                .flex()
                .flex_col()
                .child(header)
                .child(body_content)
                .children(templates_section),
        )
        .children(toast_overlay(home.toast_layer.as_ref()))
}

fn view_switch(
    mode: HomeViewMode,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let segment = |id: &'static str,
                   label: &'static str,
                   selected: bool,
                   target: HomeViewMode,
                   cx: &mut Context<HomeScreen>,
                   window: &mut Window| {
        // UQ1/UD20: Gray `text/secondary` on `bg/inset` is 4.43:1 (< 4.5:1), so use
        // `text/primary` for both segments and distinguish the active segment with
        // `bg/raised` and Semibold weight.
        let fg = active.text_primary;
        let border = if selected {
            active.bg_raised
        } else {
            active.bg_inset
        };
        let home_entity = cx.entity();
        interactive_surface(
            id,
            id,
            move |_, cx| {
                home_entity.update(cx, |this, cx| this.set_view_mode(target, cx));
            },
            window,
            cx,
        )
        .role(Role::Button)
        .aria_label(label)
        .aria_toggled(if selected {
            Toggled::True
        } else {
            Toggled::False
        })
        .w(px(71.0))
        .h(px(26.0))
        .rounded(px(7.0))
        .border_color(theme::color(border))
        .when(selected, |this| this.bg(theme::color(active.bg_raised)))
        .flex()
        .items_center()
        .justify_center()
        .font_family("Inter")
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_size(px(12.0))
        .text_color(theme::color(fg))
        .child(label)
    };

    let grid_btn = segment(
        "home-view-grid",
        "Grid",
        mode == HomeViewMode::Grid,
        HomeViewMode::Grid,
        cx,
        window,
    );
    let list_btn = segment(
        "home-view-list",
        "List",
        mode == HomeViewMode::List,
        HomeViewMode::List,
        cx,
        window,
    );

    div()
        .id("home-view-switch")
        .debug_selector(|| "home-view-switch".to_owned())
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .w(px(148.0))
        .h(px(32.0))
        .p(px(3.0))
        .rounded(px(9.0))
        .bg(theme::color(active.bg_inset))
        .child(grid_btn)
        .child(list_btn)
}

fn chunk_into_rows(mut items: Vec<AnyElement>, cols: usize, gap: f32) -> impl IntoElement {
    let cols = cols.max(1);
    let mut column = div().flex().flex_col().gap(px(gap)).w_full();
    while !items.is_empty() {
        let take = items.len().min(cols);
        let row_items: Vec<AnyElement> = items.drain(..take).collect();
        let spacers = cols - take;
        let mut row = div().flex().flex_row().gap(px(gap)).w_full();
        for item in row_items {
            row = row.child(div().flex_1().min_w_0().child(item));
        }
        for _ in 0..spacers {
            row = row.child(div().flex_1().min_w_0());
        }
        column = column.child(row);
    }
    column
}

fn recovery_grid_card(
    idx: usize,
    card: &RecoveryCardData,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    let entry_restore = card.entry.clone();
    let entry_discard = card.entry.clone();
    let entry_card = card.entry.clone();
    let selector = format!("home-recovery-card-{idx}");
    let restore_id: SharedString = format!("home-recovery-restore-{idx}").into();
    let discard_id: SharedString = format!("home-recovery-discard-{idx}").into();

    let thumb = div()
        .w_full()
        .h(px(HOME_THUMB_HEIGHT))
        .rounded(px(8.0))
        .bg(theme::color(active.stage_paper))
        .p(px(10.0))
        .flex()
        .flex_col()
        .justify_between()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(recovered_badge(active)),
        )
        .child(
            div()
                .font_family("Source Code Pro")
                .text_size(px(11.5))
                .text_color(theme::color(active.stage_ink_secondary))
                .child("Autosaved copy"),
        );

    let actions = stop_card_click_propagation(
        div()
            .id(("home-recovery-actions", idx))
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(6.0)),
    )
    .child(
        TextButton::new(discard_id, "Discard")
            .variant(ButtonVariant::Plain)
            .height(px(24.0))
            .padding_x(px(8.0))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(HomeEvent::DiscardRecovery(entry_discard.clone()));
            })),
    )
    .child(
        TextButton::new(restore_id, "Restore")
            .variant(ButtonVariant::Primary)
            .height(px(24.0))
            .padding_x(px(10.0))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(HomeEvent::RestoreRecovery(entry_restore.clone()));
            })),
    );

    let home_entity = cx.entity();
    let card_id: SharedString = format!("home-recovery-card-id:{}", card.entry.id).into();
    interactive_surface(
        card_id,
        selector,
        move |_, cx| {
            let entry = entry_card.clone();
            home_entity.update(cx, |_, cx| cx.emit(HomeEvent::RestoreRecovery(entry)));
        },
        window,
        cx,
    )
    .role(Role::Button)
    .aria_label(format!("Recovered: {}", card.name))
    .w_full()
    .h(px(HOME_CARD_HEIGHT))
    .p(px(8.0))
    .gap(px(8.0))
    .rounded(px(HOME_CARD_RADIUS))
    .bg(theme::color(active.bg_card))
    .border_1()
    .border_color(theme::color(active.rule))
    .hover(|style| style.bg(theme::color(active.bg_raised)))
    .flex()
    .flex_col()
    .child(thumb)
    .child(
        div()
            .px(px(6.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.0))
                            .text_color(theme::color(active.text_primary))
                            .child(card.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family("Source Code Pro")
                            .text_size(px(11.0))
                            .text_color(theme::color(active.text_secondary))
                            .child(card.relative_time.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family("Inter")
                            .text_size(px(12.0))
                            .text_color(theme::color(active.text_secondary))
                            .child(card.subtitle.clone()),
                    )
                    .child(actions),
            ),
    )
    .into_any_element()
}

fn recent_grid_card(
    idx: usize,
    card: &RecentCardData,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    let open_path = card.path.clone();
    let remove_path = card.path.clone();
    let selector = format!("home-recent-card-{idx}");
    let remove_id: SharedString = format!("home-recent-remove-{idx}").into();
    let parts_text = format_part_count(card.parts);

    let thumb = if !card.missing
        && let Some(preview) = card.preview.as_ref().filter(|p| !p.is_empty())
    {
        div()
            .w_full()
            .h(px(HOME_THUMB_HEIGHT))
            .rounded(px(8.0))
            .bg(theme::color(active.stage_paper))
            .overflow_hidden()
            .child(
                div()
                    .id(("home-recent-preview", idx))
                    .debug_selector(move || format!("home-recent-preview-{idx}"))
                    .size_full()
                    .child(HomePreviewElement::new(
                        preview.clone(),
                        theme::color(active.stage_ink),
                    )),
            )
    } else {
        div()
            .w_full()
            .h(px(HOME_THUMB_HEIGHT))
            .rounded(px(8.0))
            .bg(theme::color(active.stage_paper))
            .p(px(10.0))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .when(card.missing, |this| this.child(missing_badge(active))),
            )
            .child(
                div()
                    .font_family("Source Code Pro")
                    .text_size(px(11.5))
                    .text_color(theme::color(active.stage_ink_secondary))
                    .child(if card.missing {
                        SharedString::from("File missing on disk")
                    } else {
                        parts_text.clone()
                    }),
            )
    };

    let title_color = if card.missing {
        active.text_secondary
    } else {
        active.text_primary
    };

    let footer = if card.missing {
        let remove_btn = stop_card_click_propagation(div().id(("home-recent-actions", idx))).child(
            TextButton::new(remove_id, "Remove from Recent")
                .variant(ButtonVariant::Plain)
                .height(px(24.0))
                .padding_x(px(8.0))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(HomeEvent::RemoveRecent(remove_path.clone()));
                })),
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family("Inter")
                    .text_size(px(12.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(card.folder_name.clone()),
            )
            .child(remove_btn)
    } else {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family("Inter")
                    .text_size(px(12.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(card.folder_name.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .font_family("Source Code Pro")
                    .text_size(px(11.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(card.relative_time.clone()),
            )
    };

    let home_entity = cx.entity();
    let card_id: SharedString =
        format!("home-recent-card-id:{}", card.path.to_string_lossy()).into();
    interactive_surface(
        card_id,
        selector,
        move |_, cx| {
            let path = open_path.clone();
            home_entity.update(cx, |_, cx| cx.emit(HomeEvent::OpenRecent(path)));
        },
        window,
        cx,
    )
    .role(Role::Button)
    .aria_label(card.name.clone())
    .w_full()
    .h(px(HOME_CARD_HEIGHT))
    .p(px(8.0))
    .gap(px(10.0))
    .rounded(px(HOME_CARD_RADIUS))
    .bg(theme::color(active.bg_card))
    .border_1()
    .border_color(theme::color(active.rule))
    .hover(|style| style.bg(theme::color(active.bg_raised)))
    .flex()
    .flex_col()
    .child(thumb)
    .child(
        div()
            .px(px(6.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(14.0))
                    .text_color(theme::color(title_color))
                    .child(card.name.clone()),
            )
            .child(footer),
    )
    .into_any_element()
}

fn recovery_list_row(
    idx: usize,
    card: &RecoveryCardData,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    let entry_restore = card.entry.clone();
    let entry_discard = card.entry.clone();
    let entry_row = card.entry.clone();
    let selector = format!("home-recovery-row-{idx}");
    let restore_id: SharedString = format!("home-recovery-restore-{idx}").into();
    let discard_id: SharedString = format!("home-recovery-discard-{idx}").into();

    let actions = stop_card_click_propagation(
        div()
            .id(("home-recovery-row-actions", idx))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0)),
    )
    .child(
        TextButton::new(discard_id, "Discard")
            .variant(ButtonVariant::Plain)
            .height(px(26.0))
            .padding_x(px(10.0))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(HomeEvent::DiscardRecovery(entry_discard.clone()));
            })),
    )
    .child(
        TextButton::new(restore_id, "Restore")
            .variant(ButtonVariant::Primary)
            .height(px(26.0))
            .padding_x(px(12.0))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(HomeEvent::RestoreRecovery(entry_restore.clone()));
            })),
    );

    let home_entity = cx.entity();
    let row_id: SharedString = format!("home-recovery-row-id:{}", card.entry.id).into();
    interactive_surface(
        row_id,
        selector,
        move |_, cx| {
            let entry = entry_row.clone();
            home_entity.update(cx, |_, cx| cx.emit(HomeEvent::RestoreRecovery(entry)));
        },
        window,
        cx,
    )
    .role(Role::Button)
    .aria_label(format!("Recovered: {}", card.name))
    .w_full()
    .min_h(px(48.0))
    .px(px(14.0))
    .py(px(8.0))
    .rounded(px(10.0))
    .bg(theme::color(active.bg_card))
    .border_1()
    .border_color(theme::color(active.rule))
    .hover(|style| style.bg(theme::color(active.bg_raised)))
    .flex()
    .flex_row()
    .items_center()
    .justify_between()
    .gap(px(12.0))
    .child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .min_w_0()
            .flex_1()
            .child(
                Icon::new("restore")
                    .size(px(18.0))
                    .color(active.accent_mint),
            )
            .child(recovered_badge(active))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.5))
                    .text_color(theme::color(active.text_primary))
                    .child(card.name.clone()),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(12.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(card.subtitle.clone()),
            ),
    )
    .child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .font_family("Source Code Pro")
                    .text_size(px(11.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(card.relative_time.clone()),
            )
            .child(actions),
    )
    .into_any_element()
}

fn recent_list_row(
    idx: usize,
    card: &RecentCardData,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    let open_path = card.path.clone();
    let remove_path = card.path.clone();
    let selector = format!("home-recent-row-{idx}");
    let remove_id: SharedString = format!("home-recent-remove-{idx}").into();
    let parts_text = format_part_count(card.parts);

    let title_color = if card.missing {
        active.text_secondary
    } else {
        active.text_primary
    };

    let trailing: AnyElement = if card.missing {
        stop_card_click_propagation(
            div()
                .id(("home-recent-row-actions", idx))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0)),
        )
        .child(missing_badge(active))
        .child(
            TextButton::new(remove_id, "Remove from Recent")
                .variant(ButtonVariant::Plain)
                .height(px(26.0))
                .padding_x(px(10.0))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(HomeEvent::RemoveRecent(remove_path.clone()));
                })),
        )
        .into_any_element()
    } else {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(16.0))
            .child(
                div()
                    .font_family("Source Code Pro")
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_secondary))
                    .child(parts_text),
            )
            .child(
                div()
                    .w(px(90.0))
                    .flex()
                    .justify_end()
                    .font_family("Source Code Pro")
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_secondary))
                    .child(card.relative_time.clone()),
            )
            .into_any_element()
    };

    let home_entity = cx.entity();
    let row_id: SharedString = format!("home-recent-row-id:{}", card.path.to_string_lossy()).into();
    interactive_surface(
        row_id,
        selector,
        move |_, cx| {
            let path = open_path.clone();
            home_entity.update(cx, |_, cx| cx.emit(HomeEvent::OpenRecent(path)));
        },
        window,
        cx,
    )
    .role(Role::Button)
    .aria_label(card.name.clone())
    .w_full()
    .min_h(px(46.0))
    .px(px(14.0))
    .py(px(8.0))
    .rounded(px(10.0))
    .bg(theme::color(active.bg_card))
    .border_1()
    .border_color(theme::color(active.rule))
    .hover(|style| style.bg(theme::color(active.bg_raised)))
    .flex()
    .flex_row()
    .items_center()
    .justify_between()
    .gap(px(12.0))
    .child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .min_w_0()
            .flex_1()
            .child(
                Icon::new("file")
                    .size(px(18.0))
                    .color(active.text_secondary),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.5))
                    .text_color(theme::color(title_color))
                    .child(card.name.clone()),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(12.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(card.folder_name.clone()),
            ),
    )
    .child(trailing)
    .into_any_element()
}

fn render_templates_section(
    templates: &[TemplateItem],
    cols: usize,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let tiles: Vec<AnyElement> = templates
        .iter()
        .enumerate()
        .map(|(idx, tpl)| {
            let item = tpl.clone();
            let selector = format!("home-template-{idx}");
            let home_entity = cx.entity();
            interactive_surface(
                ("home-template", idx),
                selector,
                move |_, cx| {
                    let item = item.clone();
                    home_entity.update(cx, |_, cx| cx.emit(HomeEvent::OpenTemplate(item)));
                },
                window,
                cx,
            )
            .role(Role::Button)
            .aria_label(tpl.title.clone())
            .w_full()
            .h(px(HOME_TEMPLATE_HEIGHT))
            .p(px(14.0))
            .gap(px(10.0))
            .rounded(px(HOME_CARD_RADIUS))
            .bg(theme::color(active.bg_inset))
            .border_1()
            .border_color(theme::color(active.rule))
            .hover(|style| style.bg(theme::color(active.bg_raised)))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .size(px(36.0))
                    .rounded(px(9.0))
                    .bg(theme::color(active.bg_raised))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(tpl.icon)
                            .size(px(18.0))
                            .color(active.text_primary),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.5))
                            .text_color(theme::color(active.text_primary))
                            .child(tpl.title.clone()),
                    )
                    .child(
                        div()
                            .font_family("Source Code Pro")
                            .text_size(px(10.5))
                            // UQ1/UD20: `text/primary` on `bg/inset` clears >= 4.5:1 in all themes.
                            .text_color(theme::color(active.text_primary))
                            .child(tpl.subtitle.clone()),
                    ),
            )
            .into_any_element()
        })
        .collect();

    div()
        .id("home-templates-section")
        .debug_selector(|| "home-templates-section".to_owned())
        .flex()
        .flex_col()
        .gap(px(12.0))
        .pt(px(8.0))
        .child(
            div()
                .font_family("Inter")
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(15.0))
                .text_color(theme::color(active.text_primary))
                .child("Start from a template"),
        )
        .child(chunk_into_rows(tiles, cols, 12.0))
}

fn empty_state(filtered: bool, active: &Theme) -> impl IntoElement {
    let (title, body) = if filtered {
        (
            "No matching designs",
            "Try a different search or clear the project folder filter.",
        )
    } else {
        (
            "No recent designs yet",
            "Create a new design or open an existing .omnia schematic to get started.",
        )
    };
    div()
        .id("home-empty-state")
        .debug_selector(|| "home-empty-state".to_owned())
        .w_full()
        .py(px(48.0))
        .px(px(24.0))
        .rounded(px(HOME_CARD_RADIUS))
        .bg(theme::color(active.bg_inset))
        .border_1()
        .border_color(theme::color(active.rule))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(
            div()
                .font_family("Inter")
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(15.0))
                .text_color(theme::color(active.text_primary))
                .child(title),
        )
        .child(
            div()
                .font_family("Inter")
                .text_size(px(13.0))
                // UQ1/UD20: `text/primary` on `bg/inset` clears >= 4.5:1 in all themes.
                .text_color(theme::color(active.text_primary))
                .child(body),
        )
}

fn recovered_badge(active: &Theme) -> impl IntoElement {
    div()
        .h(px(22.0))
        .px(px(8.0))
        .rounded(px(11.0))
        .bg(theme::color(active.stage_tag_bg))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .child(
            div()
                .size(px(6.0))
                .rounded(px(3.0))
                .bg(theme::color(active.accent_mint)),
        )
        .child(
            div()
                .font_family("Source Code Pro")
                .text_size(px(10.5))
                .text_color(theme::color(active.stage_tag_text))
                .child("Recovered"),
        )
}

fn missing_badge(active: &Theme) -> impl IntoElement {
    div()
        .h(px(22.0))
        .px(px(8.0))
        .rounded(px(11.0))
        .bg(theme::color(active.stage_tag_bg))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .child(
            div()
                .size(px(6.0))
                .rounded(px(3.0))
                .bg(theme::color(active.mark_conflict)),
        )
        .child(
            div()
                .font_family("Source Code Pro")
                .text_size(px(10.5))
                .text_color(theme::color(active.stage_tag_text))
                .child("Missing"),
        )
}

fn format_part_count(parts: u32) -> SharedString {
    if parts == 1 {
        "1 part".into()
    } else {
        format!("{parts} parts").into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ud12_grid_columns_follow_panel_width() {
        assert_eq!(grid_columns(1116.0), 3);
        assert_eq!(grid_columns(960.0), 3);
        assert_eq!(grid_columns(959.0), 2);
        assert_eq!(grid_columns(680.0), 2);
        assert_eq!(grid_columns(636.0), 1);
        assert_eq!(grid_columns(400.0), 1);
    }

    #[test]
    fn template_columns_follow_panel_width() {
        assert_eq!(template_columns(1116.0), 6);
        assert_eq!(template_columns(796.0), 3);
        assert_eq!(template_columns(636.0), 2);
    }
}
