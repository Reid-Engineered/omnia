//! Home screen sidebar: wordmark, search, New design, navigation, project folders, and
//! instruments blurb (`UD15`, `UK8`, `UQ3`, `UQ7`, `UD20`).

use super::{
    HOME_PANEL_RADIUS, HomeEvent, HomeScreen, HomeSection, SIDEBAR_WIDTH, interactive_surface,
};
use crate::{
    theme,
    widgets::{ButtonVariant, Icon, TextButton, Tooltip, tooltip::TOOLTIP_DELAY},
};
use gpui::{
    AnyElement, App, Context, FontWeight, IntoElement, ParentElement as _, Role, SharedString,
    Window, div, prelude::*, px,
};
use omnia_theme::Theme;

/// Renders the 288 px Home sidebar (`UK8`, `UD15`).
pub(super) fn render_sidebar(
    home: &HomeScreen,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let home_selected = home.section == HomeSection::Home && home.selected_project.is_none();
    let recent_selected = home.section == HomeSection::Recent && home.selected_project.is_none();
    let recent_count = home.recent_entries.len();

    let wordmark = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .px(px(4.0))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(26.0))
                .rounded(px(7.0))
                .bg(theme::color(active.brand_tile))
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.0))
                        .text_color(theme::color(active.brand_mark))
                        .child("O"),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(8.0))
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(18.0))
                        .text_color(theme::color(active.text_primary))
                        .child("Omnia"),
                )
                .child(
                    div()
                        .font_family("Inter")
                        .text_size(px(11.5))
                        .text_color(theme::color(active.text_secondary))
                        .child("capture \u{b7} simulate"),
                ),
        );

    let search = div()
        .id("home-search")
        .debug_selector(|| "home-search".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(px(38.0))
        .px(px(10.0))
        .rounded(px(10.0))
        .bg(theme::color(active.bg_inset))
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
        .child(div().flex_1().min_w_0().child(home.search_field.clone()));

    let new_design = TextButton::new("home-new-design", "New design")
        .variant(ButtonVariant::Primary)
        .full_width()
        .height(px(38.0))
        .radius(px(8.0))
        .shortcut("Ctrl+N")
        .on_click(cx.listener(|_, _, _, cx| {
            cx.emit(HomeEvent::NewDesign);
        }));

    let home_view = cx.entity();
    let recent_view = cx.entity();
    let nav = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(nav_row(
            NavRowSpec {
                id: "home-nav-home",
                label: "Home",
                icon_name: "home",
                selected: home_selected,
                disabled: false,
                pill: None,
            },
            active,
            window,
            cx,
            move |_, cx| {
                home_view.update(cx, |h, cx| h.set_section(HomeSection::Home, cx));
            },
        ))
        .child(nav_row(
            NavRowSpec {
                id: "home-nav-recent",
                label: "Recent",
                icon_name: "clock",
                selected: recent_selected,
                disabled: false,
                pill: (recent_count > 0).then(|| recent_count.to_string().into()),
            },
            active,
            window,
            cx,
            move |_, cx| {
                recent_view.update(cx, |h, cx| h.set_section(HomeSection::Recent, cx));
            },
        ))
        .child(nav_row(
            NavRowSpec {
                id: "home-nav-templates",
                label: "Templates",
                icon_name: "layout-grid",
                selected: false,
                disabled: true,
                pill: None,
            },
            active,
            window,
            cx,
            |_, _| {},
        ))
        .child(nav_row(
            NavRowSpec {
                id: "home-nav-libraries",
                label: "Part libraries",
                icon_name: "books",
                selected: false,
                disabled: true,
                pill: None,
            },
            active,
            window,
            cx,
            |_, _| {},
        ))
        .child(nav_row(
            NavRowSpec {
                id: "home-nav-sim",
                label: "Simulation results",
                icon_name: "chart-line",
                selected: false,
                disabled: true,
                pill: None,
            },
            active,
            window,
            cx,
            |_, _| {},
        ));

    let divider = div().w_full().h(px(1.0)).bg(theme::color(active.rule));

    let mut projects_list = div()
        .id("home-projects-list")
        .debug_selector(|| "home-projects-list".to_owned())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap(px(2.0))
        .child(
            div()
                .px(px(6.0))
                .pb(px(4.0))
                .font_family("Inter")
                .text_size(px(12.0))
                .text_color(theme::color(active.text_secondary))
                .child("Projects"),
        );

    if home.projects.is_empty() {
        projects_list = projects_list.child(
            div()
                .px(px(6.0))
                .py(px(4.0))
                .font_family("Inter")
                .text_size(px(12.0))
                .text_color(theme::color(active.text_secondary))
                .child("No project folders yet"),
        );
    } else {
        for (idx, project) in home.projects.iter().enumerate() {
            let selected = home.selected_project.as_ref() == Some(&project.path);
            let folder_path = project.path.clone();
            let view = cx.entity();
            let selector = format!("home-project-{idx}");
            let count_text: SharedString = project.count.to_string().into();
            let row = interactive_surface(
                ("home-project", idx),
                selector,
                move |_, cx| {
                    let path = folder_path.clone();
                    view.update(cx, |h, cx| h.toggle_project_filter(path, cx));
                },
                window,
                cx,
            )
            .role(Role::Button)
            .aria_label(project.name.clone())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .h(px(34.0))
            .px(px(8.0))
            .rounded(px(8.0))
            .border_color(theme::color(if selected {
                active.bg_raised
            } else {
                active.bg_panel
            }))
            .when(selected, |this| this.bg(theme::color(active.bg_raised)))
            .hover(|style| style.bg(theme::color(active.bg_raised)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .min_w_0()
                    .flex_1()
                    .child(Icon::new("folder").size(px(18.0)).color(if selected {
                        active.text_primary
                    } else {
                        active.text_secondary
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family("Inter")
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_size(px(13.5))
                            .text_color(theme::color(active.text_primary))
                            .child(project.name.clone()),
                    ),
            )
            .child(count_pill(count_text, active));

            projects_list = projects_list.child(row);
        }
    }

    let instruments = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .px(px(4.0))
        .pt(px(8.0))
        .child(
            div()
                .font_family("Inter")
                .text_size(px(12.0))
                .text_color(theme::color(active.text_secondary))
                .child("Instruments"),
        )
        .child(
            div()
                .font_family("Inter")
                .text_size(px(12.5))
                .line_height(px(18.0))
                .text_color(theme::color(active.text_secondary))
                .child(
                    "14 virtual instruments, from multimeter to network analyzer. Drag one onto a sheet to wire it in.",
                ),
        );

    div()
        .id("home-sidebar")
        .debug_selector(|| "home-sidebar".to_owned())
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .flex_none()
        .rounded(px(HOME_PANEL_RADIUS))
        .bg(theme::color(active.bg_panel))
        .p(px(14.0))
        .gap(px(14.0))
        .flex()
        .flex_col()
        .child(wordmark)
        .child(search)
        .child(new_design)
        .child(nav)
        .child(divider)
        .child(projects_list)
        .child(instruments)
}

struct NavRowSpec {
    id: &'static str,
    label: &'static str,
    icon_name: &'static str,
    selected: bool,
    disabled: bool,
    pill: Option<SharedString>,
}

fn nav_row(
    spec: NavRowSpec,
    active: &Theme,
    window: &mut Window,
    cx: &mut App,
    on_activate: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    // UQ1/UD20: disabled rows on `bg/panel` use `text/secondary` (>= 4.5:1) rather than
    // `text/muted` (2.32-3.88:1).
    let icon_color = if spec.disabled {
        active.text_secondary
    } else if spec.selected {
        active.text_primary
    } else {
        active.text_secondary
    };
    let text_color = if spec.disabled {
        active.text_secondary
    } else {
        active.text_primary
    };

    let base = if spec.disabled {
        div()
            .id(spec.id)
            .debug_selector(move || spec.id.to_owned())
            .role(Role::Button)
            .aria_label(spec.label)
            .aria_description("unavailable")
            .tab_stop(false)
            .cursor_default()
            .border_2()
            .border_color(theme::color(active.bg_panel))
            .tooltip_show_delay(TOOLTIP_DELAY)
            .tooltip(Tooltip::builder("Not available yet", None::<&str>))
    } else {
        interactive_surface(spec.id, spec.id, on_activate, window, cx)
            .role(Role::Button)
            .aria_label(spec.label)
            .border_color(theme::color(if spec.selected {
                active.bg_raised
            } else {
                active.bg_panel
            }))
            .when(spec.selected, |this| {
                this.bg(theme::color(active.bg_raised))
            })
            .hover(|style| style.bg(theme::color(active.bg_raised)))
    };

    base.flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .h(px(34.0))
        .px(px(8.0))
        .rounded(px(8.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(Icon::new(spec.icon_name).size(px(18.0)).color(icon_color))
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(if spec.selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_size(px(14.0))
                        .text_color(theme::color(text_color))
                        .child(spec.label),
                ),
        )
        .when_some(spec.pill, |this, text| this.child(count_pill(text, active)))
        .into_any_element()
}

fn count_pill(text: SharedString, active: &Theme) -> impl IntoElement {
    div()
        .min_w(px(22.0))
        .h(px(18.0))
        .px(px(6.0))
        .rounded(px(9.0))
        .bg(theme::color(active.bg_raised))
        .flex()
        .items_center()
        .justify_center()
        .font_family("Source Code Pro")
        .text_size(px(11.0))
        .text_color(theme::color(active.text_secondary))
        .child(text)
}
