//! Home's unified sidebar (`UK8` Option B, `UD15`, `UD20`).
//!
//! One sidebar inside the main window, replacing the floating two-piece rail: a top row that
//! clears the native macOS traffic lights at (12, 11) with the collapse toggle on its right, the
//! official globe-O `omnia` wordmark, the primary navigation (Home, Projects, Omnia basics), a
//! `Recent` quick-jump list, and a utility dock (Plugins, Settings) above the
//! `v0.1.0 · local library` footer. Collapsed, it becomes a compact icon rail; the two are never
//! shown at once. `New design` and `Open` live only in the main sheet's header.

use super::{HomeEvent, HomeScreen, HomeSection, interactive_surface};
use crate::{
    assets,
    chrome::title_bar::{self, TITLE_BAR_HEIGHT},
    fonts, keymap, theme,
    widgets::{BrandMark, Icon, Wordmark},
};
use gpui::{
    AnyElement, App, Context, FontWeight, IntoElement, ParentElement as _, Role, SharedString,
    Toggled, Window, div, prelude::*, px,
};
use omnia_theme::Theme;

/// Expanded sidebar width (`UK8`).
pub const SIDEBAR_WIDTH: f32 = 288.0;
/// Collapsed icon-rail width: wide enough for the native traffic lights (`UK8`, chosen).
pub const SIDEBAR_COLLAPSED_WIDTH: f32 = 76.0;
/// Height of the sidebar's top row, matching the title bar so the traffic lights at (12, 11)
/// centre in it (`UK2`, `UK8`).
pub const SIDEBAR_TOP_ROW: f32 = TITLE_BAR_HEIGHT;
/// Height of the wordmark in the sidebar header (`UK8`).
pub const SIDEBAR_WORDMARK_HEIGHT: f32 = 26.0;
/// Navigation and utility row height (`UK8`).
pub const SIDEBAR_ROW_HEIGHT: f32 = 38.0;
/// Recent quick-jump rows shown at most (`UK8`, chosen).
pub const SIDEBAR_RECENT_MAX: usize = 8;

/// Renders the sidebar, expanded or as the compact rail (`UK8`).
pub(super) fn render_sidebar(
    home: &HomeScreen,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    if home.sidebar_collapsed {
        render_rail(home, active, window, cx)
    } else {
        render_expanded(home, active, window, cx)
    }
}

fn top_row(
    active: &Theme,
    collapsed: bool,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    let (id, icon, label) = if collapsed {
        (
            "home-sidebar-expand",
            "layout-sidebar-left-expand",
            "Expand sidebar",
        )
    } else {
        (
            "home-sidebar-collapse",
            "layout-sidebar-left-collapse",
            "Collapse sidebar",
        )
    };
    let home = cx.entity();
    let toggle = interactive_surface(
        id,
        id,
        move |_, cx| home.update(cx, |h, cx| h.toggle_sidebar(cx)),
        window,
        cx,
    )
    .role(Role::Button)
    .aria_label(label)
    .aria_expanded(!collapsed)
    .flex()
    .flex_none()
    .items_center()
    .justify_center()
    .size(px(30.0))
    .rounded(px(8.0))
    .border_color(theme::color(active.bg_panel))
    .hover(|style| style.bg(theme::color(active.bg_raised)))
    .child(Icon::new(icon).size(px(18.0)).color(active.text_secondary));

    let row = div()
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .w_full()
        .h(px(SIDEBAR_TOP_ROW));
    // The row is the window's drag area beside the native traffic lights (UD1, UG5).
    let row = title_bar::drag_area(row, window);
    if collapsed {
        // The traffic lights take the whole rail width at y = 11; the toggle sits below them.
        div()
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .child(row)
            .child(toggle)
            .into_any_element()
    } else {
        row.justify_end()
            .pr(px(10.0))
            .child(toggle)
            .into_any_element()
    }
}

struct NavSpec {
    id: &'static str,
    label: &'static str,
    icon: &'static str,
    selected: bool,
    pill: Option<SharedString>,
    shortcut: Option<SharedString>,
    expanded: Option<bool>,
}

fn nav_row(
    spec: NavSpec,
    compact: bool,
    active: &Theme,
    window: &mut Window,
    cx: &mut App,
    on_activate: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let NavSpec {
        id,
        label,
        icon,
        selected,
        pill,
        shortcut,
        expanded,
    } = spec;
    let row = interactive_surface(id, id, on_activate, window, cx)
        .role(Role::Button)
        .aria_label(label)
        .when(compact || expanded.is_some(), |this| {
            this.aria_toggled(if selected || expanded == Some(true) {
                Toggled::True
            } else {
                Toggled::False
            })
        })
        .when_some(expanded, |this, open| this.aria_expanded(open))
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .h(px(SIDEBAR_ROW_HEIGHT))
        .rounded(px(10.0))
        .border_1()
        .border_color(theme::color(if selected {
            active.rule
        } else {
            active.bg_panel
        }))
        .when(selected, |this| this.bg(theme::color(active.bg_raised)))
        .hover(|style| style.bg(theme::color(active.bg_raised)));
    let icon_color = if selected {
        active.text_primary
    } else {
        active.text_secondary
    };
    if compact {
        return row
            .w(px(SIDEBAR_ROW_HEIGHT + 2.0))
            .justify_center()
            .child(Icon::new(icon).size(px(19.0)).color(icon_color))
            .into_any_element();
    }
    row.w_full()
        .px(px(10.0))
        .gap(px(12.0))
        .child(Icon::new(icon).size(px(19.0)).color(icon_color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(fonts::UI)
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_size(px(14.0))
                .text_color(theme::color(active.text_primary))
                .child(label),
        )
        .when_some(pill, |this, text| this.child(count_pill(text, active)))
        .when_some(shortcut, |this, text| {
            this.child(
                div()
                    .flex_none()
                    .font_family(fonts::MONO)
                    .text_size(px(11.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(text),
            )
        })
        .into_any_element()
}

/// Selects a primary section of Home.
fn section_handler(
    section: HomeSection,
    cx: &mut Context<HomeScreen>,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let home = cx.entity();
    move |_, cx| home.update(cx, |h, cx| h.set_section(section, cx))
}

fn primary_nav(
    home: &HomeScreen,
    compact: bool,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let projects = home.saved_projects().len() + home.projects.len();
    let library = home.library_count;
    let on_home = section_handler(HomeSection::Home, cx);
    let on_projects = section_handler(HomeSection::Projects, cx);
    let on_library = section_handler(HomeSection::Library, cx);
    div()
        .flex()
        .flex_col()
        .when(compact, |this| this.items_center())
        .gap(px(4.0))
        .child(nav_row(
            NavSpec {
                id: "home-nav-home",
                label: "Home",
                icon: "home",
                selected: matches!(home.section, HomeSection::Home | HomeSection::Recent),
                pill: None,
                shortcut: None,
                expanded: None,
            },
            compact,
            active,
            window,
            cx,
            on_home,
        ))
        .child(nav_row(
            NavSpec {
                id: "home-nav-projects",
                label: "Projects",
                icon: "layout-grid",
                selected: home.section == HomeSection::Projects,
                pill: Some(projects.to_string().into()),
                shortcut: None,
                expanded: None,
            },
            compact,
            active,
            window,
            cx,
            on_projects,
        ))
        .child(nav_row(
            NavSpec {
                id: "home-nav-library",
                label: "Omnia basics",
                icon: "books",
                selected: home.section == HomeSection::Library,
                pill: Some(library.to_string().into()),
                shortcut: None,
                expanded: None,
            },
            compact,
            active,
            window,
            cx,
            on_library,
        ))
}

fn utility_dock(
    home: &HomeScreen,
    compact: bool,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let plugins_home = cx.entity();
    let settings_home = cx.entity();
    div()
        .flex()
        .flex_col()
        .when(compact, |this| this.items_center())
        .gap(px(2.0))
        .child(nav_row(
            NavSpec {
                id: "home-sidebar-plugins",
                label: "Plugins",
                icon: assets::UI_STAR_4,
                selected: false,
                pill: None,
                shortcut: None,
                expanded: Some(home.plugins_open),
            },
            compact,
            active,
            window,
            cx,
            move |window, cx| plugins_home.update(cx, |h, cx| h.open_plugins(window, cx)),
        ))
        .child(nav_row(
            NavSpec {
                id: "home-sidebar-settings",
                label: "Settings",
                icon: "adjustments-horizontal",
                selected: false,
                pill: None,
                // The live registry binding for Preferences (UD2, UD3).
                shortcut: keymap::shortcut_label("file.preferences").map(SharedString::from),
                expanded: None,
            },
            compact,
            active,
            window,
            cx,
            move |_, cx| settings_home.update(cx, |_, cx| cx.emit(HomeEvent::OpenSettings)),
        ))
}

fn divider(active: &Theme) -> impl IntoElement {
    div()
        .flex_none()
        .mx(px(8.0))
        .h(px(1.0))
        .bg(theme::color(active.rule))
}

fn render_expanded(
    home: &HomeScreen,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    let mut recent = div()
        .id("home-sidebar-recent")
        .debug_selector(|| "home-sidebar-recent".to_owned())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap(px(2.0))
        .child(
            div()
                .px(px(10.0))
                .pb(px(6.0))
                .font_family(fonts::UI)
                .text_size(px(12.0))
                .text_color(theme::color(active.text_secondary))
                .child("Recent"),
        );
    if home.recent_entries.is_empty() {
        recent = recent.child(
            div()
                .px(px(10.0))
                .py(px(4.0))
                .font_family(fonts::UI)
                .text_size(px(12.5))
                .text_color(theme::color(active.text_secondary))
                .child("Nothing opened yet"),
        );
    }
    for (idx, card) in home
        .recent_entries
        .iter()
        .take(SIDEBAR_RECENT_MAX)
        .enumerate()
    {
        let path = card.path.clone();
        let view = cx.entity();
        let row = interactive_surface(
            ("home-sidebar-recent", idx),
            format!("home-sidebar-recent-{idx}"),
            move |_, cx| {
                let path = path.clone();
                view.update(cx, |_, cx| cx.emit(HomeEvent::OpenRecent(path)));
            },
            window,
            cx,
        )
        .role(Role::Button)
        .aria_label(card.name.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .h(px(34.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .border_color(theme::color(active.bg_panel))
        .hover(|style| style.bg(theme::color(active.bg_raised)))
        .child(
            Icon::new("clock")
                .size(px(18.0))
                .color(active.text_secondary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(fonts::UI)
                .text_size(px(13.5))
                .text_color(theme::color(if card.missing {
                    active.text_secondary
                } else {
                    active.text_primary
                }))
                .child(card.name.clone()),
        );
        recent = recent.child(row);
    }

    let version: SharedString =
        format!("v{} \u{b7} local library", env!("CARGO_PKG_VERSION")).into();

    div()
        .id("home-sidebar")
        .debug_selector(|| "home-sidebar".to_owned())
        .role(Role::Navigation)
        .aria_label("Home navigation")
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .px(px(12.0))
        .pb(px(14.0))
        .child(top_row(active, false, window, cx))
        .child(
            div()
                .id("home-sidebar-wordmark")
                .debug_selector(|| "home-sidebar-wordmark".to_owned())
                .role(Role::Image)
                .aria_label("Omnia")
                .flex_none()
                .px(px(8.0))
                .pt(px(4.0))
                .pb(px(20.0))
                .child(Wordmark::new(
                    px(SIDEBAR_WORDMARK_HEIGHT),
                    active.text_primary,
                )),
        )
        .child(primary_nav(home, false, active, window, cx))
        .child(div().h(px(14.0)).flex_none())
        .child(divider(active))
        .child(div().h(px(14.0)).flex_none())
        .child(recent)
        .child(divider(active))
        .child(div().h(px(10.0)).flex_none())
        .child(utility_dock(home, false, active, window, cx))
        .child(
            div()
                .id("home-sidebar-footer")
                .debug_selector(|| "home-sidebar-footer".to_owned())
                .flex_none()
                .px(px(10.0))
                .pt(px(14.0))
                .font_family(fonts::UI)
                .text_size(px(12.0))
                .text_color(theme::color(active.text_secondary))
                .child(version),
        )
        .into_any_element()
}

fn render_rail(
    home: &HomeScreen,
    active: &Theme,
    window: &mut Window,
    cx: &mut Context<HomeScreen>,
) -> AnyElement {
    div()
        .id("home-sidebar")
        .debug_selector(|| "home-sidebar".to_owned())
        .role(Role::Navigation)
        .aria_label("Home navigation")
        .w(px(SIDEBAR_COLLAPSED_WIDTH))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .pb(px(14.0))
        .child(top_row(active, true, window, cx))
        .child(
            div()
                .id("home-sidebar-mark")
                .debug_selector(|| "home-sidebar-mark".to_owned())
                .role(Role::Image)
                .aria_label("Omnia")
                .flex_none()
                .py(px(16.0))
                .child(BrandMark::new(active.text_primary).size(px(22.0))),
        )
        .child(primary_nav(home, true, active, window, cx))
        .child(div().flex_1())
        .child(utility_dock(home, true, active, window, cx))
        .into_any_element()
}

fn count_pill(text: SharedString, active: &Theme) -> impl IntoElement {
    div()
        .flex_none()
        .min_w(px(24.0))
        .h(px(20.0))
        .px(px(7.0))
        .rounded(px(10.0))
        .bg(theme::color(active.bg_raised))
        .flex()
        .items_center()
        .justify_center()
        .font_family(fonts::MONO)
        .text_size(px(11.0))
        .text_color(theme::color(active.text_secondary))
        .child(text)
}
