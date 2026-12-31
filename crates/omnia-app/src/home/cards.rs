//! Home's inset main sheet (`UK8` Option B): the `+ New design` / `Open file…` header with the
//! chirp, the first-run welcome, the `Recent | Examples` filter with search and `Grid | List`,
//! framed recovery, recent and example cards, the Projects folders and the library summary
//! (`UD12`, `UD15`, `UK8`, `UK13`).

use super::{
    HOME_PANEL_RADIUS, HomeEvent, HomeFilter, HomeScreen, HomeSection, HomeViewMode,
    RecentCardData, RecoveryCardData, interactive_surface,
    preview::{self, HomePreviewElement},
    projects::{PROJECT_PAGE, ProjectContents, SavedProject},
    stop_card_click_propagation, toast_overlay,
};
use crate::{
    fonts, keymap, theme,
    widgets::{ButtonVariant, Icon, TextButton, Wordmark},
};
use gpui::{
    AnyElement, App, Bounds, Context, FontWeight, IntoElement, ParentElement as _, Path,
    PathBuilder, Pixels, Role, SharedString, Toggled, Window, canvas, div, point, prelude::*, px,
};
use omnia_theme::Theme;
use std::{cell::RefCell, path::PathBuf, rc::Rc};

pub(super) struct CachedChirp {
    bounds: Bounds<Pixels>,
    base: Option<Path>,
    wave: Option<Path>,
}

pub(super) type ChirpCache = Rc<RefCell<Option<CachedChirp>>>;

/// Card height in Grid view (`UK8`: framed `304x318` sheet cards at 1440 px).
pub const HOME_CARD_HEIGHT: f32 = 300.0;
/// Framed preview height inside a Grid card (`UK8`).
pub const HOME_THUMB_HEIGHT: f32 = 208.0;
/// Card corner radius (`UK8`).
pub const HOME_CARD_RADIUS: f32 = 14.0;
/// Gap between cards (`UK8`).
pub const HOME_CARD_GAP: f32 = 20.0;
/// Main sheet inner padding (`UK8`).
pub const HOME_MAIN_PADDING: f32 = 32.0;
/// Template tile height (`UK8`): example cards share the Grid card shape.
pub const HOME_TEMPLATE_HEIGHT: f32 = HOME_CARD_HEIGHT;
/// The Home chirp waveform's size (`UD15`: single-colour windowed chirp in the header).
pub const CHIRP_WIDTH: f32 = 420.0;
pub const CHIRP_HEIGHT: f32 = 64.0;
/// Main sheet width below which the chirp is left out of the header (chosen).
pub const CHIRP_MIN_PANEL_WIDTH: f32 = 860.0;

/// Responsive card column count (`UD12`: 3, 2, 1 as the main sheet narrows).
pub fn grid_columns(panel_width: f32) -> usize {
    if panel_width >= 960.0 {
        3
    } else if panel_width >= 680.0 {
        2
    } else {
        1
    }
}

/// Renders the Home main sheet (`UK8` Option B, `UD15`, `UD12`).
pub(super) fn render_main_panel(
    home: &HomeScreen,
    panel_width: f32,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let content: AnyElement = match home.section {
        HomeSection::Projects if home.selected_project.is_none() => {
            render_projects(home, panel_width, active, window, cx).into_any_element()
        }
        HomeSection::Library => render_library(home, active).into_any_element(),
        _ => render_designs(home, panel_width, active, window, cx).into_any_element(),
    };

    div()
        .id("home-main-panel")
        .debug_selector(|| "home-main-panel".to_owned())
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .rounded(px(HOME_PANEL_RADIUS))
        .bg(theme::color(active.bg_sheet))
        .border_1()
        .border_color(theme::color(active.rule))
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
                .child(render_header(&home.chirp_cache, panel_width, active, cx))
                .when(
                    home.section == HomeSection::Home && home.is_first_run(),
                    |this| this.child(render_welcome(active)),
                )
                .child(content),
        )
        .children(toast_overlay(home.toast_layer.as_ref()))
}

/// `+ New design` and `Open file…` with their live shortcuts, and the chirp (`UK8`).
fn render_header(
    chirp_cache: &ChirpCache,
    panel_width: f32,
    active: &Theme,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let mut new_design = TextButton::new("home-new-design", "+ New design")
        .variant(ButtonVariant::Primary)
        .height(px(36.0))
        .padding_x(px(14.0))
        .radius(px(9.0))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::NewDesign)));
    if let Some(shortcut) = keymap::shortcut_label("file.new") {
        new_design = new_design.shortcut(shortcut);
    }
    let mut open = TextButton::new("home-open", "Open file\u{2026}")
        .variant(ButtonVariant::Plain)
        .height(px(36.0))
        .padding_x(px(14.0))
        .radius(px(9.0))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::OpenPrompt)));
    if let Some(shortcut) = keymap::shortcut_label("file.open") {
        open = open.shortcut(shortcut);
    }
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(new_design)
        .child(open)
        .child(div().flex_1())
        .when(panel_width >= CHIRP_MIN_PANEL_WIDTH, |this| {
            this.child(chirp(chirp_cache, active))
        })
}

/// The windowed chirp `y = A·sin²(πx/L)·sin(2π(f0·x + (f1 − f0)x²/2L))`, f0 = 2 and f1 = 20
/// cycles across the width, in `accent/mint` over a `rule` baseline with ticks (`UD15`).
fn chirp(cache: &ChirpCache, active: &Theme) -> impl IntoElement {
    let ink = theme::color(active.accent_mint);
    let rule = theme::color(active.rule);
    let cache = Rc::clone(cache);
    div()
        .id("home-chirp")
        .debug_selector(|| "home-chirp".to_owned())
        .flex_none()
        .w(px(CHIRP_WIDTH))
        .h(px(CHIRP_HEIGHT))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let mut guard = cache.borrow_mut();
                    let regenerate = guard.as_ref().is_none_or(|cached| cached.bounds != bounds);
                    if regenerate {
                        let x0 = f32::from(bounds.origin.x);
                        let w = f32::from(bounds.size.width);
                        let h = f32::from(bounds.size.height);
                        let mid = f32::from(bounds.origin.y) + h / 2.0;
                        let mut base = PathBuilder::stroke(px(1.0));
                        base.move_to(point(px(x0), px(mid)));
                        base.line_to(point(px(x0 + w), px(mid)));
                        for tick in 1..10 {
                            let x = x0 + w * tick as f32 / 10.0;
                            base.move_to(point(px(x), px(mid - 3.0)));
                            base.line_to(point(px(x), px(mid + 3.0)));
                        }
                        let base_path = base.build().ok();
                        let (f0, f1, amp) = (2.0_f32, 20.0_f32, h * 0.46);
                        let steps = 360;
                        let mut wave = PathBuilder::stroke(px(1.5));
                        for i in 0..=steps {
                            let t = i as f32 / steps as f32;
                            let window_fn = (std::f32::consts::PI * t).sin().powi(2);
                            let phase = std::f32::consts::TAU * (f0 * t + (f1 - f0) * t * t / 2.0);
                            let p = point(px(x0 + w * t), px(mid - amp * window_fn * phase.sin()));
                            if i == 0 {
                                wave.move_to(p);
                            } else {
                                wave.line_to(p);
                            }
                        }
                        let wave_path = wave.build().ok();
                        *guard = Some(CachedChirp {
                            bounds,
                            base: base_path,
                            wave: wave_path,
                        });
                    }
                    if let Some(cached) = guard.as_ref() {
                        if let Some(path) = &cached.base {
                            window.paint_path(path.clone(), rule);
                        }
                        if let Some(path) = &cached.wave {
                            window.paint_path(path.clone(), ink);
                        }
                    }
                },
            )
            .size_full(),
        )
}

/// First-run heading (`UD15` `Home · blank`): `Welcome to` in Asimovian and the wordmark.
fn render_welcome(active: &Theme) -> impl IntoElement {
    div()
        .id("home-welcome")
        .debug_selector(|| "home-welcome".to_owned())
        .role(Role::Heading)
        .aria_label("Welcome to Omnia")
        .flex()
        .flex_row()
        .items_end()
        .gap(px(14.0))
        .child(
            div()
                .font_family(fonts::BRAND)
                .text_size(px(30.0))
                .line_height(px(36.0))
                .text_color(theme::color(active.text_primary))
                .child("Welcome to"),
        )
        .child(
            div()
                .pb(px(2.0))
                .child(Wordmark::new(px(34.0), active.text_primary)),
        )
}

/// The `Recent | Examples` filter, search and `Grid | List` row with its hairline (`UK8`).
fn render_filter_row(
    home: &HomeScreen,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let recent_count = home.recent_entries.len() + home.recovery_entries.len();
    let filter = div()
        .id("home-filter")
        .debug_selector(|| "home-filter".to_owned())
        .role(Role::TabList)
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .h(px(36.0))
        .p(px(3.0))
        .rounded(px(10.0))
        .bg(theme::color(active.bg_inset))
        .child(segment(
            Segment {
                id: "home-filter-recent",
                label: "Recent",
                count: recent_count,
                selected: home.filter == HomeFilter::Recent,
                target: HomeFilter::Recent,
            },
            active,
            window,
            cx,
        ))
        .child(segment(
            Segment {
                id: "home-filter-examples",
                label: "Examples",
                count: home.templates.len(),
                selected: home.filter == HomeFilter::Examples,
                target: HomeFilter::Examples,
            },
            active,
            window,
            cx,
        ));

    let search = div()
        .id("home-search")
        .debug_selector(|| "home-search".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .w(px(240.0))
        .h(px(36.0))
        .pl(px(10.0))
        .pr(px(2.0))
        .rounded(px(10.0))
        .bg(theme::color(active.bg_sheet))
        .border_1()
        .border_color(theme::color(active.rule))
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                let focus = gpui::Focusable::focus_handle(this.search_field.read(cx), cx);
                window.focus(&focus, cx);
            }),
        )
        .child(
            Icon::new("search")
                .size(px(16.0))
                .color(active.text_secondary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(fonts::UI)
                .text_size(px(13.0))
                .child(home.search_field.clone()),
        );

    div()
        .flex()
        .flex_col()
        .gap(px(18.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                // `Recent | Examples` does not apply inside a saved project (UD26).
                .when(home.open_saved_project().is_none(), |this| {
                    this.child(filter)
                })
                .child(div().flex_1())
                .child(search)
                .child(view_switch(home.view_mode, active, window, cx)),
        )
        .child(div().w_full().h(px(1.0)).bg(theme::color(active.rule)))
}

/// One segment of the `Recent | Examples` filter.
struct Segment {
    id: &'static str,
    label: &'static str,
    count: usize,
    selected: bool,
    target: HomeFilter,
}

fn segment(
    spec: Segment,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    let Segment {
        id,
        label,
        count,
        selected,
        target,
    } = spec;
    let home_entity = cx.entity();
    interactive_surface(
        id,
        id,
        move |_, cx| home_entity.update(cx, |this, cx| this.set_filter(target, cx)),
        window,
        cx,
    )
    .role(Role::Tab)
    .aria_label(label)
    .aria_selected(selected)
    .flex()
    .flex_row()
    .items_center()
    .gap(px(10.0))
    .h_full()
    .px(px(12.0))
    .rounded(px(8.0))
    .border_1()
    .border_color(theme::color(if selected {
        active.rule
    } else {
        active.bg_inset
    }))
    .when(selected, |this| this.bg(theme::color(active.bg_sheet)))
    .child(
        div()
            .font_family(fonts::UI)
            .font_weight(if selected {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .text_size(px(13.0))
            .text_color(theme::color(active.text_primary))
            .child(label),
    )
    .child(
        div()
            .font_family(fonts::MONO)
            .text_size(px(11.0))
            .text_color(theme::color(active.text_primary))
            .child(SharedString::from(count.to_string())),
    )
    .into_any_element()
}

/// The Home section's designs: recent and recovery cards, bundled examples, or the folder-
/// filtered designs of one project (`UD15`, `UK13`, `UQ3`).
fn render_designs(
    home: &HomeScreen,
    panel_width: f32,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let (recovery, recent) = home.filtered_cards();
    let cols = grid_columns(panel_width);
    let has_filter = home.selected_project.is_some() || !home.search_query.trim().is_empty();
    let examples = home.section == HomeSection::Home && home.filter == HomeFilter::Examples;

    let mut column = div().flex().flex_col().gap(px(22.0));

    if let Some(proj) = &home.selected_project {
        let name = proj
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| proj.display().to_string());
        column = column.child(section_header(
            SharedString::from(format!("Projects \u{b7} {name}")),
            None,
            active,
        ));
    }
    column = column.child(render_filter_row(home, active, window, cx));

    let saved = home.open_saved_project();
    if let Some(project) = saved {
        let searching = !home.search_query.trim().is_empty();
        let matching = searching.then(|| recovery.len() + recent.len());
        column = column.child(project_summary_row(project, matching, active, cx));
    } else if has_filter {
        let (total, noun) = if examples {
            (home.matching_templates().count(), "example")
        } else {
            (recovery.len() + recent.len(), "design")
        };
        let summary = if total == 1 {
            format!("1 matching {noun}")
        } else {
            format!("{total} matching {noun}s")
        };
        column = column.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .font_family(fonts::UI)
                        .text_size(px(13.0))
                        .text_color(theme::color(active.text_secondary))
                        .child(summary),
                )
                .child(
                    TextButton::new("home-clear-filters", "Clear filter")
                        .variant(ButtonVariant::Plain)
                        .height(px(24.0))
                        .padding_x(px(8.0))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_filters(window, cx);
                        })),
                ),
        );
    }

    if examples {
        if home.matching_templates().next().is_none() {
            return column.child(dashed_band(
                "home-empty-state",
                "No matching examples",
                "Try a different search.",
                active,
            ));
        }
        return column.child(render_templates_section(home, cols, active, window, cx));
    }

    if recovery.is_empty()
        && recent.is_empty()
        && let Some(project) = saved
    {
        return column.child(project_state(project, active));
    }
    if recovery.is_empty() && recent.is_empty() {
        if !has_filter && home.is_first_run() && !home.templates.is_empty() {
            column = column.child(render_templates_section(home, cols, active, window, cx));
        }
        return column.child(empty_state(has_filter, active));
    }

    // A project can hold thousands of designs; Recent never exceeds one page.
    let hidden = if saved.is_some() {
        recent.len().saturating_sub(home.shown_designs())
    } else {
        0
    };
    let recent = &recent[..recent.len() - hidden];

    let body: AnyElement = match home.view_mode {
        HomeViewMode::Grid => {
            let mut tiles: Vec<AnyElement> = Vec::with_capacity(recovery.len() + recent.len() + 1);
            for (idx, card) in recovery.iter().enumerate() {
                tiles.push(recovery_grid_card(idx, card, active, window, cx));
            }
            for (idx, card) in recent.iter().enumerate() {
                tiles.push(recent_grid_card(idx, card, active, window, cx));
            }
            if !has_filter && tiles.len() == 1 {
                // `Home · first design`: a dashed `+ New blank sheet` companion card.
                tiles.push(new_sheet_card(active, window, cx));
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
    };
    column.child(body).when(hidden > 0, |this| {
        this.child(
            div().flex().flex_row().justify_center().child(
                TextButton::new(
                    "home-show-more",
                    format!("Show {} more", hidden.min(PROJECT_PAGE)),
                )
                .variant(ButtonVariant::Plain)
                .height(px(36.0))
                .padding_x(px(14.0))
                .radius(px(9.0))
                .focus_handle(&home.show_more_focus)
                .on_click(cx.listener(|this, _, window, cx| this.show_more_designs(window, cx))),
            ),
        )
    })
}

/// An opened saved project's sheet count, how many match a search, the way back to every
/// project, and removing it (`UD26`).
fn project_summary_row(
    project: &SavedProject,
    matching: Option<usize>,
    active: &Theme,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let path = project.path.clone();
    let label = project.contents.label();
    let summary = match matching {
        Some(count) => format!("{count} matching \u{b7} {label}").into(),
        None => label,
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .font_family(fonts::UI)
                .text_size(px(13.0))
                .text_color(theme::color(active.text_secondary))
                .child(summary),
        )
        .child(
            TextButton::new("home-all-projects", "All projects")
                .variant(ButtonVariant::Plain)
                .height(px(24.0))
                .padding_x(px(8.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_section(HomeSection::Projects, cx);
                })),
        )
        .child(
            TextButton::new("home-remove-project", "Remove from projects")
                .variant(ButtonVariant::Plain)
                .height(px(24.0))
                .padding_x(px(8.0))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(HomeEvent::RemoveProject(path.clone()));
                })),
        )
}

/// Why an opened saved project shows no designs (`UD26`).
fn project_state(project: &SavedProject, active: &Theme) -> impl IntoElement {
    let (title, body) = match &project.contents {
        ProjectContents::Scanning => ("Scanning\u{2026}", "Looking for .omnia designs."),
        ProjectContents::Missing => (
            "Folder not found",
            "It may have been moved, renamed or be on a drive that is not connected.",
        ),
        ProjectContents::Unreadable => (
            "Folder can't be read",
            "Omnia does not have permission to read this folder.",
        ),
        ProjectContents::Found { designs, .. } if designs.is_empty() => (
            "No designs yet",
            "Save a design in this folder or one of its subfolders and it shows up here.",
        ),
        ProjectContents::Found { .. } => ("No matching designs", "Try a different search."),
    };
    dashed_band("home-project-state", title, body, active)
}

/// A Chakra Petch view header (`UK7`) with an optional secondary line.
fn section_header(
    title: SharedString,
    subtitle: Option<SharedString>,
    active: &Theme,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .font_family(fonts::HEADER)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(24.0))
                .text_color(theme::color(active.text_primary))
                .child(title),
        )
        .when_some(subtitle, |this, line| {
            this.child(
                div()
                    .font_family(fonts::UI)
                    .text_size(px(13.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(line),
            )
        })
}

/// `Projects` (`UD26`, `UQ3`): the saved projects, then the folders of recent designs. A saved
/// project opens its own view; a recent folder filters Home to it.
fn render_projects(
    home: &HomeScreen,
    panel_width: f32,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let cols = grid_columns(panel_width);
    let any_saved = !home.saved_projects().is_empty();
    let subtitle = if any_saved {
        "Folders you saved, with every .omnia sheet in them."
    } else {
        "Folders of .omnia sheets you have opened."
    };
    let mut new_project = TextButton::new("home-new-project", "+ New project")
        .variant(ButtonVariant::Primary)
        .height(px(36.0))
        .padding_x(px(14.0))
        .radius(px(9.0))
        .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::NewProject)));
    if let Some(shortcut) = keymap::shortcut_label("file.new_project") {
        new_project = new_project.shortcut(shortcut);
    }
    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(div().flex_1().min_w_0().child(section_header(
            "Projects".into(),
            Some(subtitle.into()),
            active,
        )))
        .child(new_project)
        .child(
            TextButton::new("home-add-folder", "Add folder\u{2026}")
                .variant(ButtonVariant::Plain)
                .height(px(36.0))
                .padding_x(px(14.0))
                .radius(px(9.0))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::AddFolder))),
        );
    let column = div().flex().flex_col().gap(px(22.0)).child(header);
    if !any_saved && home.projects.is_empty() {
        return column.child(dashed_band(
            "home-projects-empty",
            "No project folders yet",
            "Create one, or add a folder of .omnia designs you already have.",
            active,
        ));
    }
    let mut saved: Vec<AnyElement> = home
        .saved_projects()
        .iter()
        .enumerate()
        .map(|(idx, project)| {
            let view = cx.entity();
            let path = project.path.clone();
            let card = FolderCard {
                id: "home-saved-project",
                idx,
                name: project.name.clone(),
                detail: project.contents.label(),
                add: None,
            };
            folder_card(
                card,
                move |cx| {
                    let path = path.clone();
                    view.update(cx, |h, cx| h.show_saved_project(path, cx));
                },
                active,
                window,
                cx,
            )
        })
        .collect();
    let mut recent: Vec<AnyElement> = home
        .projects
        .iter()
        .enumerate()
        .map(|(idx, project)| {
            let view = cx.entity();
            let path = project.path.clone();
            let card = FolderCard {
                id: "home-project",
                idx,
                name: project.name.clone(),
                detail: if project.count == 1 {
                    "1 sheet".into()
                } else {
                    format!("{} sheets", project.count).into()
                },
                add: Some(project.path.clone()),
            };
            folder_card(
                card,
                move |cx| {
                    let path = path.clone();
                    view.update(cx, |h, cx| {
                        h.section = HomeSection::Home;
                        h.filter = HomeFilter::Recent;
                        h.toggle_project_filter(path, cx);
                    });
                },
                active,
                window,
                cx,
            )
        })
        .collect();
    let recent_heading = any_saved && !recent.is_empty();
    // The dashed card follows the project cards, or the recent folders when none is saved.
    let new_card = new_project_card(active, window, cx);
    if any_saved {
        saved.push(new_card);
    } else {
        recent.push(new_card);
    }
    column
        .when(any_saved, |this| {
            this.child(chunk_into_rows(saved, cols, HOME_CARD_GAP))
        })
        .when(recent_heading, |this| {
            this.child(
                div()
                    .debug_selector(|| "home-projects-recent".to_owned())
                    .font_family(fonts::HEADER)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(16.0))
                    .text_color(theme::color(active.text_primary))
                    .child("Recent folders"),
            )
        })
        .when(!recent.is_empty(), |this| {
            this.child(chunk_into_rows(recent, cols, HOME_CARD_GAP))
        })
}

/// Height of a folder card, and of the dashed card beside them.
const FOLDER_CARD_HEIGHT: f32 = 132.0;

/// What one folder card on `Projects` shows.
struct FolderCard {
    id: &'static str,
    idx: usize,
    name: SharedString,
    /// Its sheet count, or why there is none.
    detail: SharedString,
    /// The folder its "Add to projects" button saves; `None` for a saved project.
    add: Option<PathBuf>,
}

fn folder_card(
    card: FolderCard,
    on_open: impl Fn(&mut App) + Clone + 'static,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    let FolderCard {
        id,
        idx,
        name,
        detail,
        add,
    } = card;
    let add = add.map(|path| {
        stop_card_click_propagation(div().id(("home-project-actions", idx))).child(
            TextButton::new(
                SharedString::from(format!("home-project-add-{idx}")),
                "Add to projects",
            )
            .variant(ButtonVariant::Plain)
            .height(px(24.0))
            .padding_x(px(8.0))
            .aria_label(format!("Add {name} to projects"))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(HomeEvent::AddProject(path.clone()));
            })),
        )
    });
    interactive_surface(
        (id, idx),
        format!("{id}-{idx}"),
        move |_, cx| on_open(cx),
        window,
        cx,
    )
    .role(Role::Button)
    .aria_label(SharedString::from(format!("{name}, {detail}")))
    .w_full()
    .h(px(FOLDER_CARD_HEIGHT))
    .p(px(16.0))
    .rounded(px(HOME_CARD_RADIUS))
    .bg(theme::color(active.bg_sheet))
    .border_1()
    .border_color(theme::color(active.rule))
    .hover(|style| style.bg(theme::color(active.bg_raised)))
    .flex()
    .flex_col()
    .justify_between()
    .child(
        div()
            .flex()
            .flex_row()
            .items_start()
            .justify_between()
            .child(
                Icon::new("folder")
                    .size(px(22.0))
                    .color(active.text_primary),
            )
            .children(add),
    )
    .child(
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.0))
                    .text_color(theme::color(active.text_primary))
                    .child(name),
            )
            .child(
                div()
                    .font_family(fonts::MONO)
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_secondary))
                    .child(detail),
            ),
    )
    .into_any_element()
}

/// `Omnia basics` (the library row in the sidebar): what ships with the app.
fn render_library(home: &HomeScreen, active: &Theme) -> impl IntoElement {
    let count = home.library_count;
    div()
        .id("home-library")
        .debug_selector(|| "home-library".to_owned())
        .flex()
        .flex_col()
        .gap(px(22.0))
        .child(section_header(
            "Omnia basics".into(),
            Some(SharedString::from(format!(
                "{count} built-in symbols that ship with the app. Place them from the \
                 workspace's Place strip or part picker."
            ))),
            active,
        ))
        .child(div().w_full().h(px(1.0)).bg(theme::color(active.rule)))
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(HOME_CARD_GAP))
                .child(library_fact(
                    "Symbols",
                    SharedString::from(count.to_string()),
                    active,
                ))
                .child(library_fact("Styles", "IEEE \u{b7} IEC".into(), active))
                .child(library_fact("Models", "ngspice".into(), active)),
        )
}

fn library_fact(label: &'static str, value: SharedString, active: &Theme) -> impl IntoElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(16.0))
        .rounded(px(HOME_CARD_RADIUS))
        .border_1()
        .border_color(theme::color(active.rule))
        .child(
            div()
                .font_family(fonts::UI)
                .text_size(px(12.0))
                .text_color(theme::color(active.text_secondary))
                .child(label),
        )
        .child(
            div()
                .font_family(fonts::MONO)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(18.0))
                .text_color(theme::color(active.text_primary))
                .child(value),
        )
}

fn dashed_band(
    id: &'static str,
    title: &'static str,
    body: &'static str,
    active: &Theme,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w_full()
        .py(px(40.0))
        .px(px(24.0))
        .rounded(px(HOME_CARD_RADIUS))
        .border_1()
        .border_dashed()
        .border_color(theme::color(active.rule))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(
            div()
                .font_family(fonts::UI)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(14.5))
                .text_color(theme::color(active.text_primary))
                .child(title),
        )
        .child(
            div()
                .font_family(fonts::UI)
                .text_size(px(13.0))
                .text_color(theme::color(active.text_secondary))
                .child(body),
        )
}

/// The dashed `+ New blank sheet` companion card (`Home · first design`).
fn new_sheet_card(active: &Theme, window: &mut Window, cx: &mut Context<HomeScreen>) -> AnyElement {
    let card = DashedCard {
        id: "home-new-sheet-card",
        title: "New blank sheet",
        detail: "Empty IEEE schematic",
        action: "file.new",
        height: HOME_CARD_HEIGHT,
        event: || HomeEvent::NewDesign,
    };
    dashed_card(card, active, window, cx)
}

/// The dashed `+ New project` card after the project cards (`UD15`, `UD26`).
fn new_project_card(
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    let card = DashedCard {
        id: "home-new-project-card",
        title: "New project",
        detail: "Create a project folder",
        action: "file.new_project",
        height: FOLDER_CARD_HEIGHT,
        event: || HomeEvent::NewProject,
    };
    dashed_card(card, active, window, cx)
}

/// A dashed card that makes something new.
struct DashedCard {
    id: &'static str,
    title: &'static str,
    detail: &'static str,
    /// The command whose shortcut follows `detail`.
    action: &'static str,
    height: f32,
    event: fn() -> HomeEvent,
}

fn dashed_card(
    card: DashedCard,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    let home = cx.entity();
    let DashedCard {
        id,
        title,
        detail,
        action,
        height,
        event,
    } = card;
    let detail: SharedString = keymap::shortcut_label(action)
        .map(|keys| format!("{detail} \u{b7} {keys}"))
        .unwrap_or_else(|| detail.to_owned())
        .into();
    interactive_surface(
        id,
        id,
        move |_, cx| home.update(cx, |_, cx| cx.emit(event())),
        window,
        cx,
    )
    .role(Role::Button)
    .aria_label(title)
    .w_full()
    .h(px(height))
    .rounded(px(HOME_CARD_RADIUS))
    .border_1()
    .border_dashed()
    .border_color(theme::color(active.rule))
    .hover(|style| style.bg(theme::color(active.bg_raised)))
    .flex()
    .flex_col()
    .items_center()
    .justify_center()
    .gap(px(10.0))
    .child(
        div()
            .size(px(36.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(theme::color(active.rule))
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new("plus").size(px(18.0)).color(active.text_primary)),
    )
    .child(
        div()
            .font_family(fonts::UI)
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(14.0))
            .text_color(theme::color(active.text_primary))
            .child(title),
    )
    .child(
        div()
            .font_family(fonts::MONO)
            .text_size(px(11.0))
            .text_color(theme::color(active.text_secondary))
            .child(detail),
    )
    .into_any_element()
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
        // UQ1/UD20: `text/primary` for both segments; the active one is raised and Semibold.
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
        .w(px(52.0))
        .h_full()
        .rounded(px(8.0))
        .border_1()
        .border_color(theme::color(if selected {
            active.rule
        } else {
            active.bg_inset
        }))
        .when(selected, |this| this.bg(theme::color(active.bg_sheet)))
        .flex()
        .items_center()
        .justify_center()
        .font_family(fonts::UI)
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_size(px(13.0))
        .text_color(theme::color(active.text_primary))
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
        .h(px(36.0))
        .p(px(3.0))
        .rounded(px(10.0))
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
        .rounded(px(9.0))
        .bg(theme::color(active.stage_paper))
        .border_1()
        .border_color(theme::color(active.rule))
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
    .bg(theme::color(active.bg_sheet))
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
    let open_event = card.open_event();
    let remove_path = card.path.clone();
    let selector = format!("home-recent-card-{idx}");
    let remove_id: SharedString = format!("home-recent-remove-{idx}").into();
    let parts_text = card.parts.map(format_part_count).unwrap_or_default();

    let thumb = if !card.missing
        && let Some(preview) = card.preview.as_ref().filter(|p| !p.is_empty())
    {
        // The preview fills the thumbnail (U4.6's geometry); the frame is an overlay so it
        // does not inset the drawing.
        div()
            .relative()
            .w_full()
            .h(px(HOME_THUMB_HEIGHT))
            .rounded(px(9.0))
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
            .child(preview_frame(active))
    } else {
        div()
            .w_full()
            .h(px(HOME_THUMB_HEIGHT))
            .rounded(px(9.0))
            .bg(theme::color(active.stage_paper))
            .border_1()
            .border_color(theme::color(active.rule))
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
            let event = open_event.clone();
            home_entity.update(cx, |_, cx| cx.emit(event));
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
    .bg(theme::color(active.bg_sheet))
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
                            .font_family(fonts::UI)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.5))
                            .text_color(theme::color(title_color))
                            .child(card.name.clone()),
                    )
                    .when(!card.missing, |this| {
                        this.child(
                            div()
                                .flex_none()
                                .font_family(fonts::MONO)
                                .text_size(px(11.0))
                                .text_color(theme::color(active.text_secondary))
                                .child(parts_text.clone()),
                        )
                    }),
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
    .bg(theme::color(active.bg_sheet))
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
    let open_event = card.open_event();
    let remove_path = card.path.clone();
    let selector = format!("home-recent-row-{idx}");
    let remove_id: SharedString = format!("home-recent-remove-{idx}").into();
    let parts_text = card.parts.map(format_part_count).unwrap_or_default();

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
            let event = open_event.clone();
            home_entity.update(cx, |_, cx| cx.emit(event));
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
    .bg(theme::color(active.bg_sheet))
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
    home: &HomeScreen,
    cols: usize,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    // Indices stay those of `home.templates`, so selectors and previews follow the item.
    let tiles: Vec<AnyElement> = home
        .matching_templates()
        .map(|(idx, tpl)| {
            let item = tpl.clone();
            let selector = format!("home-template-{idx}");
            let home_entity = cx.entity();
            let thumb = framed_preview(
                ("home-template-preview", idx),
                home.template_preview(idx),
                tpl.badge.clone(),
                active,
            );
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
            .p(px(8.0))
            .gap(px(10.0))
            .rounded(px(HOME_CARD_RADIUS))
            .bg(theme::color(active.bg_sheet))
            .border_1()
            .border_color(theme::color(active.rule))
            .hover(|style| style.bg(theme::color(active.bg_raised)))
            .flex()
            .flex_col()
            .child(thumb)
            .child(card_text(
                tpl.title.clone(),
                None,
                tpl.subtitle.clone(),
                None,
                active,
            ))
            .into_any_element()
        })
        .collect();

    div()
        .id("home-templates-section")
        .debug_selector(|| "home-templates-section".to_owned())
        .flex()
        .flex_col()
        .gap(px(14.0))
        .when(
            home.is_first_run() && home.filter == HomeFilter::Recent,
            |this| {
                this.child(
                    div()
                        .font_family(fonts::UI)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(14.5))
                        .text_color(theme::color(active.text_primary))
                        .child("Start from an example"),
                )
            },
        )
        .child(chunk_into_rows(tiles, cols, HOME_CARD_GAP))
}

/// A card's framed drafting-paper preview with an optional status pill (`UK8`).
fn framed_preview(
    id: impl Into<gpui::ElementId>,
    preview: Option<&preview::PreviewSummary>,
    badge: Option<SharedString>,
    active: &Theme,
) -> impl IntoElement {
    div()
        .id(id)
        .relative()
        .w_full()
        .h(px(HOME_THUMB_HEIGHT))
        .rounded(px(9.0))
        .bg(theme::color(active.stage_paper))
        .overflow_hidden()
        .when_some(
            preview.filter(|p| !p.is_empty()).cloned(),
            |this, preview| {
                this.child(div().size_full().child(HomePreviewElement::new(
                    preview,
                    theme::color(active.stage_ink),
                )))
            },
        )
        .child(preview_frame(active))
        .when_some(badge, |this, label| {
            this.child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .right(px(10.0))
                    .child(status_pill(label, active.accent_mint, active)),
            )
        })
}

/// The `rule` hairline around a card's drafting-paper preview (`UK8`), drawn over it.
fn preview_frame(active: &Theme) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(px(9.0))
        .border_1()
        .border_color(theme::color(active.rule))
}

/// Title and part count over folder and time: the two text rows under a card (`UK8`).
fn card_text(
    title: SharedString,
    title_note: Option<SharedString>,
    line: SharedString,
    line_note: Option<SharedString>,
    active: &Theme,
) -> impl IntoElement {
    let row = |left: AnyElement, right: Option<SharedString>| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(left)
            .when_some(right, |this, note| {
                this.child(
                    div()
                        .flex_none()
                        .font_family(fonts::MONO)
                        .text_size(px(11.0))
                        .text_color(theme::color(active.text_secondary))
                        .child(note),
                )
            })
    };
    div()
        .px(px(6.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(row(
            div()
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(fonts::UI)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(14.5))
                .text_color(theme::color(active.text_primary))
                .child(title)
                .into_any_element(),
            title_note,
        ))
        .child(row(
            div()
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(fonts::UI)
                .text_size(px(12.5))
                .text_color(theme::color(active.text_secondary))
                .child(line)
                .into_any_element(),
            line_note,
        ))
}

/// A quiet neutral pill with a 5 px status dot (`UD15`: colour only in the dot).
fn status_pill(label: SharedString, dot: omnia_theme::Rgba, active: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(px(22.0))
        .px(px(8.0))
        .rounded(px(11.0))
        .bg(theme::color(active.stage_tag_bg))
        .child(div().size(px(5.0)).rounded(px(2.5)).bg(theme::color(dot)))
        .child(
            div()
                .font_family(fonts::MONO)
                .text_size(px(10.5))
                .text_color(theme::color(active.stage_tag_text))
                .child(label),
        )
}

fn empty_state(filtered: bool, active: &Theme) -> impl IntoElement {
    if filtered {
        dashed_band(
            "home-empty-state",
            "No matching designs",
            "Try a different search or clear the project folder filter.",
            active,
        )
    } else {
        dashed_band(
            "home-empty-state",
            "No recent designs yet",
            "Create a new design or open an existing .omnia schematic to get started.",
            active,
        )
    }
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
        assert_eq!(grid_columns(664.0), 1);
        assert_eq!(grid_columns(400.0), 1);
    }
}
