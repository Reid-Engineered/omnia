//! Notification toast layer anchored at the top-right of the sheet area (`UD11`, `UK12`,
//! `UINV2`, `UINV9`).
//!
//! `ToastLayer` is its own cached view embedded in `Workspace`'s sheet area: pushing,
//! dismissing or expiring a toast notifies only `ToastLayer` (the sheet replays, `UINV2`). At
//! most three toasts are shown at once using the `bg/card` token, each with a dismiss button
//! and an 8 s lifetime (`UK12`). The expiry timer task exists only while at least one toast is
//! shown (`UINV9`).

use crate::{
    theme::{self, ThemeObserver},
    widgets::{Icon, IconButton},
};
use gpui::{
    BoxShadow, Context, IntoElement, ParentElement as _, Render, Role, SharedString, Task, Window,
    div, point, prelude::*, px,
};
use std::time::{Duration, Instant};

/// Maximum number of toasts visible at once (`UD11`).
pub const MAX_TOASTS: usize = 3;
/// Lifetime of each toast (`UK12`).
pub const TOAST_LIFETIME: Duration = Duration::from_secs(8);
/// Width of each toast card.
pub const TOAST_WIDTH: f32 = 320.0;
/// Corner radius of each toast card.
pub const TOAST_RADIUS: f32 = 8.0;

/// Visual severity of a toast (`UD11`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Warning,
}

impl ToastKind {
    const fn icon_name(self) -> &'static str {
        match self {
            Self::Info => "info-circle",
            Self::Warning => "alert-triangle",
        }
    }
}

/// One notification currently displayed in [`ToastLayer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub title: SharedString,
    pub detail: Option<SharedString>,
    pub expires_at: Instant,
}

/// Cached overlay view displaying up to [`MAX_TOASTS`] transient notifications (`UD4`, `UD11`).
#[derive(Default)]
pub struct ToastLayer {
    toasts: Vec<Toast>,
    next_id: u64,
    timer_task: Option<Task<()>>,
    timer_deadline: Option<Instant>,
    timer_generation: u64,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl ToastLayer {
    /// Creates an empty toast layer with no timer (`UINV9`).
    pub fn new() -> Self {
        Self::default()
    }

    /// Currently visible toasts, oldest first.
    pub fn toasts(&self) -> &[Toast] {
        &self.toasts
    }

    /// Whether an expiry timer task is currently alive (`UINV9`).
    pub fn has_active_timer(&self) -> bool {
        self.timer_task.is_some()
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Adds a toast with an 8 s lifetime (`UK12`), dropping the oldest if already at
    /// [`MAX_TOASTS`]. Returns the new toast's id.
    pub fn push(
        &mut self,
        kind: ToastKind,
        title: impl Into<SharedString>,
        detail: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> u64 {
        if self.toasts.len() >= MAX_TOASTS {
            self.toasts.remove(0);
        }
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        let expires_at = cx.background_executor().now() + TOAST_LIFETIME;
        self.toasts.push(Toast {
            id,
            kind,
            title: title.into(),
            detail,
            expires_at,
        });
        self.sync_timer(cx);
        cx.notify();
        id
    }

    /// Dismisses toast `id` immediately. Drops the expiry timer if no toasts remain (`UINV9`).
    pub fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let before = self.toasts.len();
        self.toasts.retain(|toast| toast.id != id);
        if self.toasts.len() == before {
            return false;
        }
        self.sync_timer(cx);
        cx.notify();
        true
    }

    /// Dismisses every toast and cancels any running timer (`UINV9`).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.toasts.is_empty() && self.timer_task.is_none() {
            return;
        }
        self.toasts.clear();
        self.cancel_timer();
        cx.notify();
    }

    fn cancel_timer(&mut self) {
        self.timer_task = None;
        self.timer_deadline = None;
        self.timer_generation = self.timer_generation.wrapping_add(1);
    }

    /// Ensures a timer exists if and only if at least one toast is shown (`UINV9`).
    fn sync_timer(&mut self, cx: &mut Context<Self>) {
        let Some(earliest) = self.toasts.iter().map(|toast| toast.expires_at).min() else {
            self.cancel_timer();
            return;
        };
        if self.timer_task.is_some() && self.timer_deadline == Some(earliest) {
            return;
        }
        self.timer_generation = self.timer_generation.wrapping_add(1);
        let generation = self.timer_generation;
        let now = cx.background_executor().now();
        let delay = earliest.saturating_duration_since(now);
        self.timer_deadline = Some(earliest);
        self.timer_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |layer, cx| layer.on_timer(generation, cx));
        }));
    }

    fn on_timer(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.timer_generation != generation {
            return;
        }
        self.timer_task = None;
        self.timer_deadline = None;
        let now = cx.background_executor().now();
        let before = self.toasts.len();
        self.toasts.retain(|toast| toast.expires_at > now);
        self.sync_timer(cx);
        if self.toasts.len() != before {
            cx.notify();
        }
    }
}

impl Render for ToastLayer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        if self.toasts.is_empty() {
            // Empty, the layer has no hitbox and lets every sheet event through.
            return div();
        }
        let mut stack = div()
            .id("toast-layer")
            .debug_selector(|| "toast-layer".to_owned())
            .flex()
            .flex_col()
            .gap(px(8.0))
            .w(px(TOAST_WIDTH));

        for toast in &self.toasts {
            let toast_id = toast.id;
            let selector = format!("toast-{toast_id}");
            let dismiss_selector = format!("toast-dismiss-{toast_id}");
            let icon_color = match toast.kind {
                ToastKind::Info => active.text_primary,
                ToastKind::Warning => active.mark_conflict,
            };
            let title_text = toast.title.clone();
            let detail_text = toast.detail.clone();
            let card = div()
                .id(("toast-card", toast_id))
                .debug_selector(move || selector.clone())
                .role(Role::Status)
                .aria_label(title_text.clone())
                .occlude()
                .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                .flex()
                .flex_row()
                .items_start()
                .gap(px(10.0))
                .w_full()
                .p(px(12.0))
                .rounded(px(TOAST_RADIUS))
                .bg(theme::color(active.bg_card))
                .border_1()
                .border_color(theme::color(active.rule))
                .shadow(vec![BoxShadow {
                    color: theme::color(active.shadow),
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(18.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(
                    div().pt(px(2.0)).flex_none().child(
                        Icon::new(toast.kind.icon_name())
                            .size(px(16.0))
                            .color(icon_color),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family("Inter")
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_size(px(12.5))
                                .text_color(theme::color(active.text_primary))
                                .child(title_text),
                        )
                        .when_some(detail_text, |col, detail| {
                            col.child(
                                div()
                                    .font_family("Inter")
                                    .text_size(px(11.5))
                                    .text_color(theme::color(active.text_secondary))
                                    .child(detail),
                            )
                        }),
                )
                .child(
                    IconButton::new(SharedString::from(dismiss_selector), "x")
                        .size(px(22.0))
                        .icon_size(px(14.0))
                        .radius(px(6.0))
                        .tab_stop(false)
                        .aria_label("Dismiss notification")
                        .on_click(cx.listener(move |layer, _, _, cx| {
                            layer.dismiss(toast_id, cx);
                        })),
                );
            stack = stack.child(card);
        }

        div().w_full().flex().flex_col().items_end().child(stack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ActiveTheme;
    use gpui::{TestAppContext, VisualTestContext};

    fn open(cx: &mut TestAppContext) -> (gpui::Entity<ToastLayer>, &mut VisualTestContext) {
        cx.update(ActiveTheme::install);
        cx.add_window_view(|_, _| ToastLayer::new())
    }

    #[gpui::test]
    fn uinv9_timer_exists_only_while_a_toast_is_shown(cx: &mut TestAppContext) {
        let (layer, cx) = open(cx);
        cx.update(|_, cx| {
            let l = layer.read(cx);
            assert!(l.toasts().is_empty());
            assert!(!l.has_active_timer(), "no timer before any toast");
        });

        let id1 = cx.update(|_, cx| {
            layer.update(cx, |l, cx| {
                l.push(
                    ToastKind::Warning,
                    "Preferences file unreadable",
                    Some("Using defaults".into()),
                    cx,
                )
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let l = layer.read(cx);
            assert_eq!(l.toasts().len(), 1);
            assert!(l.has_active_timer(), "timer active while toast shown");
        });
        let toast_sel: &'static str = Box::leak(format!("toast-{id1}").into_boxed_str());
        assert!(cx.debug_bounds(toast_sel).is_some());

        // Still shown just before 8 s.
        cx.executor().advance_clock(Duration::from_millis(7_999));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(layer.read(cx).toasts().len(), 1);
            assert!(layer.read(cx).has_active_timer());
        });

        // Expires after 8 s, leaving no timer alive.
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let l = layer.read(cx);
            assert!(l.toasts().is_empty());
            assert!(!l.has_active_timer(), "UINV9: no timer after expiry");
        });
        assert!(cx.debug_bounds("toast-layer").is_none());
    }

    #[gpui::test]
    fn max_three_toasts_and_manual_dismiss_drops_timer(cx: &mut TestAppContext) {
        let (layer, cx) = open(cx);
        let ids = cx.update(|_, cx| {
            layer.update(cx, |l, cx| {
                let a = l.push(ToastKind::Info, "First", None, cx);
                let b = l.push(ToastKind::Info, "Second", None, cx);
                let c = l.push(ToastKind::Info, "Third", None, cx);
                let d = l.push(ToastKind::Info, "Fourth", None, cx);
                (a, b, c, d)
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let l = layer.read(cx);
            let shown: Vec<&str> = l.toasts().iter().map(|t| t.title.as_ref()).collect();
            assert_eq!(shown, vec!["Second", "Third", "Fourth"]);
            assert!(l.has_active_timer());
        });

        // Clicking dismiss on each remaining toast removes it and drops the timer once empty.
        for id in [ids.1, ids.2, ids.3] {
            let sel = format!("toast-dismiss-{id}");
            let sel_static: &'static str = Box::leak(sel.into_boxed_str());
            let at = cx.debug_bounds(sel_static).unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let l = layer.read(cx);
            assert!(l.toasts().is_empty());
            assert!(!l.has_active_timer(), "UINV9: no timer after dismiss");
        });
    }

    #[gpui::test]
    fn staggered_toasts_rearm_timer_for_remaining_toast(cx: &mut TestAppContext) {
        let (layer, cx) = open(cx);
        cx.update(|_, cx| {
            layer.update(cx, |l, cx| {
                l.push(ToastKind::Info, "Early", None, cx);
            });
        });
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        cx.update(|_, cx| {
            layer.update(cx, |l, cx| {
                l.push(ToastKind::Warning, "Later", None, cx);
            });
        });
        cx.run_until_parked();

        // At t = 8.1 s, "Early" has expired while "Later" stays until t = 11 s.
        cx.executor().advance_clock(Duration::from_millis(5_100));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let l = layer.read(cx);
            assert_eq!(l.toasts().len(), 1);
            assert_eq!(l.toasts()[0].title.as_ref(), "Later");
            assert!(l.has_active_timer());
        });

        // At t = 11.1 s, "Later" expires and no timer remains.
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let l = layer.read(cx);
            assert!(l.toasts().is_empty());
            assert!(!l.has_active_timer());
        });
    }
}
