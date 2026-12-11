//! The Home `Plugins` (`0.1 preview`) popover opened from the sidebar's Plugins row (`UD15`,
//! `UK8`): the bundles built into this release, each with its status.
//!
//! It sits on a transparent full-window scrim, so a press anywhere outside the panel (the
//! Plugins row included) only closes it, and the press that closes it never reopens it.

use super::HomeScreen;
use crate::{fonts, theme};
use gpui::{
    BoxShadow, Context, FontWeight, IntoElement, MouseButton, ParentElement as _, Role,
    SharedString, deferred, div, point, prelude::*, px,
};
use omnia_theme::Theme;

/// Popover width (`UD15` `Home · Plugins`: 396 wide).
pub const PLUGINS_POPOVER_WIDTH: f32 = 396.0;
/// Gap between the sidebar edge and the popover (chosen).
pub const PLUGINS_POPOVER_GAP: f32 = 8.0;
/// Distance from the window bottom to the popover's bottom edge, level with the utility dock
/// (chosen).
pub const PLUGINS_POPOVER_BOTTOM: f32 = 40.0;

/// One built-in bundle row.
struct Bundle {
    name: &'static str,
    detail: SharedString,
}

pub(super) fn render_plugins_overlay(
    sidebar_width: f32,
    library_count: usize,
    active: &Theme,
    cx: &mut Context<HomeScreen>,
) -> impl IntoElement {
    let bundles = [
        Bundle {
            name: "Omnia basics",
            detail: format!("{library_count} IEEE and IEC symbols \u{b7} ships with the app")
                .into(),
        },
        Bundle {
            name: "ngspice analog models",
            detail: "Bundled simulator models \u{b7} SPICE".into(),
        },
    ];

    let mut list = div().flex().flex_col().gap(px(8.0));
    for (idx, bundle) in bundles.into_iter().enumerate() {
        list = list.child(
            div()
                .id(("home-plugins-bundle", idx))
                .debug_selector(move || format!("home-plugins-bundle-{idx}"))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .p(px(12.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(theme::color(active.rule))
                .bg(theme::color(active.bg_card))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family(fonts::UI)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(13.5))
                                .text_color(theme::color(active.text_primary))
                                .child(bundle.name),
                        )
                        .child(
                            div()
                                .font_family(fonts::UI)
                                .text_size(px(12.0))
                                .text_color(theme::color(active.text_secondary))
                                .child(bundle.detail),
                        ),
                )
                .child(status_pill("Active", active)),
        );
    }

    let panel = div()
        .id("home-plugins-popover")
        .debug_selector(|| "home-plugins-popover".to_owned())
        .role(Role::Dialog)
        .aria_label("Plugins")
        .occlude()
        .absolute()
        .left(px(sidebar_width + PLUGINS_POPOVER_GAP))
        .bottom(px(PLUGINS_POPOVER_BOTTOM))
        .w(px(PLUGINS_POPOVER_WIDTH))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .p(px(16.0))
        .rounded(px(14.0))
        .bg(theme::color(active.bg_card))
        .border_1()
        .border_color(theme::color(active.rule))
        .shadow(vec![BoxShadow {
            color: theme::color(active.shadow),
            offset: point(px(0.0), px(14.0)),
            blur_radius: px(36.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family(fonts::HEADER)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(17.0))
                        .text_color(theme::color(active.text_primary))
                        .child("Plugins"),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .h(px(20.0))
                        .flex()
                        .items_center()
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(theme::color(active.rule))
                        .font_family(fonts::MONO)
                        .text_size(px(10.5))
                        .text_color(theme::color(active.text_secondary))
                        .child("0.1 preview"),
                ),
        )
        .child(list)
        .child(
            div()
                .id("home-plugins-note")
                .debug_selector(|| "home-plugins-note".to_owned())
                .p(px(12.0))
                .rounded(px(10.0))
                .border_1()
                .border_dashed()
                .border_color(theme::color(active.rule))
                .font_family(fonts::UI)
                .text_size(px(12.0))
                .line_height(px(17.0))
                .text_color(theme::color(active.text_secondary))
                .child(
                    "Both bundles are built into 0.1. Installing .opart and .olib bundles from \
                     Home is not available yet.",
                ),
        );

    let home = cx.entity();
    deferred(
        div()
            .id("home-plugins-scrim")
            .debug_selector(|| "home-plugins-scrim".to_owned())
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                home.update(cx, |h, cx| h.set_plugins_open(false, cx));
            })
            .child(panel),
    )
    .with_priority(1)
}

fn status_pill(label: &'static str, active: &Theme) -> impl IntoElement {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .h(px(22.0))
        .px(px(8.0))
        .rounded(px(11.0))
        .bg(theme::color(active.bg_raised))
        .child(
            div()
                .size(px(5.0))
                .rounded(px(2.5))
                .bg(theme::color(active.accent_mint)),
        )
        .child(
            div()
                .font_family(fonts::MONO)
                .text_size(px(10.5))
                .text_color(theme::color(active.text_primary))
                .child(label),
        )
}
