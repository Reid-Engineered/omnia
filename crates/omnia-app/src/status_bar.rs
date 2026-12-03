//! The static half of the status bar (T1.5, extended by U1.8 per UD18): the message, the
//! context hint from the active tool and the ERC indicator, in UK6's slots.
//!
//! It is its own view, embedded with `.cached(..)` as a sibling of the dynamic
//! [`Readouts`](crate::readout::Readouts) view, and re-renders only when a message, hint,
//! ERC state or the active tab changes (UD4, UD18, US3). The dynamic readouts (cursor, grid,
//! zoom, simulation time, counts) live in `readout.rs`; a status update never re-renders
//! this view (UINV2). It never reads the canvas while rendering.

use crate::{chrome::tab_order, theme, widgets::button::no_pointer_focus};
use gpui::{
    Context, FocusHandle, IntoElement, Render, Role, SharedString, Window, div, prelude::*, px,
};
use omnia_theme::Theme;
use std::time::Duration;

/// Mockup status bar height (`build-omnia.mjs`, "Status bar").
pub const STATUS_BAR_HEIGHT: f32 = 40.0;

/// UK6 slots at the mockup's 1440 px: message at x = 14, hint at x = 220, ERC ending at
/// the readouts. The slots are a flex row (message 192 wide from 14, hint flexible), so at
/// the minimum window width the hint shrinks and the ERC indicator stays inside the bar
/// instead of falling off its right edge.
const MESSAGE_X: f32 = 14.0;
const MESSAGE_WIDTH: f32 = 192.0;
const HINT_GAP: f32 = 14.0;

/// The idle left-hand message (UD18: middle dot, as in the mockup).
pub const DEFAULT_MESSAGE: &str = "Ready · F1 for help";
/// The ERC indicator until ERC exists (UD18).
pub const ERC_NOT_RUN: &str = "ERC not run";
/// A status message lives until the next input or 5 s (UK12).
pub const MESSAGE_LIFETIME: Duration = Duration::from_secs(5);

pub struct StatusBar {
    message: SharedString,
    hint: SharedString,
    theme: &'static Theme,
    focus: Option<FocusHandle>,
    renders: u64,
    /// Bumped on every message change, so a stale 5 s timer cannot clear a newer message.
    message_gen: u64,
}

impl StatusBar {
    pub fn new(theme: &'static Theme) -> Self {
        Self {
            message: DEFAULT_MESSAGE.into(),
            hint: SharedString::default(),
            theme,
            focus: None,
            renders: 0,
            message_gen: 0,
        }
    }

    /// Focus handle at the `STATUS_BAR` tab stop (`UINV12`), initialized on first render.
    pub fn focus_handle(&self) -> Option<&FocusHandle> {
        self.focus.as_ref()
    }

    /// Follows the active tab (UD4, UD18): the message and hint belong to the previous tab's
    /// context, so both reset. Called on a tab switch (U2.2 and later); the readouts follow
    /// through [`Readouts::follow`](crate::readout::Readouts::follow).
    pub fn follow(&mut self, cx: &mut Context<Self>) {
        self.message_gen += 1;
        self.message = DEFAULT_MESSAGE.into();
        self.hint = SharedString::default();
        cx.notify();
    }

    /// Shows a UD11 status message: it replaces the left status text until the next input
    /// ([`clear_message`](Self::clear_message)) or 5 s pass (UK12).
    pub fn show_message(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.message = message.into();
        self.message_gen += 1;
        let generation = self.message_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MESSAGE_LIFETIME).await;
            let _ = this.update(cx, |this, cx| {
                if this.message_gen == generation && this.message.as_ref() != DEFAULT_MESSAGE {
                    this.message = DEFAULT_MESSAGE.into();
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The next input ends a status message early (UK12: "until the next input or 5 s").
    pub fn clear_message(&mut self, cx: &mut Context<Self>) {
        if self.message.as_ref() != DEFAULT_MESSAGE {
            self.message_gen += 1;
            self.message = DEFAULT_MESSAGE.into();
            cx.notify();
        }
    }

    /// Sets the context hint from the active tool (UD18's second slot). Tools feed this as
    /// they land; it is empty until then.
    pub fn set_hint(&mut self, hint: Option<&str>, cx: &mut Context<Self>) {
        let hint: SharedString = hint.unwrap_or_default().to_owned().into();
        if self.hint != hint {
            self.hint = hint;
            cx.notify();
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn hint(&self) -> &str {
        &self.hint
    }

    /// Updates the theme used when rendering the status bar.
    pub fn set_theme(&mut self, theme: &'static Theme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            cx.notify();
        }
    }

    pub fn theme(&self) -> &'static Theme {
        self.theme
    }

    /// How many times this view has rendered (tests check D7/UINV2 with it).
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for StatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let focus = self
            .focus
            .get_or_insert_with(|| {
                cx.focus_handle()
                    .tab_index(tab_order::STATUS_BAR)
                    .tab_stop(true)
            })
            .clone();
        let focus_visible = focus.is_focused(window) && window.last_input_was_keyboard();
        let hint_label = if self.hint.is_empty() {
            SharedString::from("No tool hint")
        } else {
            self.hint.clone()
        };
        no_pointer_focus(div().id("status-bar"))
            .debug_selector(|| "status-bar".to_owned())
            .role(Role::Status)
            .aria_label("Status bar")
            .track_focus(&focus)
            .relative()
            .w_full()
            .h(px(STATUS_BAR_HEIGHT))
            .flex()
            .items_center()
            .bg(theme::color(self.theme.bg_panel))
            .border_t_1()
            .border_color(theme::color(self.theme.rule))
            .font_family("Inter")
            .text_size(px(12.0))
            .text_color(theme::color(self.theme.text_secondary))
            .child(
                div()
                    .id("status-message")
                    .debug_selector(|| "status-message".to_owned())
                    .role(Role::Status)
                    .aria_label(self.message.clone())
                    .flex_none()
                    .w(px(MESSAGE_WIDTH))
                    .ml(px(MESSAGE_X))
                    .overflow_hidden()
                    .child(self.message.clone()),
            )
            .child(
                div()
                    .id("status-hint")
                    .debug_selector(|| "status-hint".to_owned())
                    .role(Role::Status)
                    .aria_label(hint_label)
                    .flex_1()
                    .min_w_0()
                    .ml(px(HINT_GAP))
                    .overflow_hidden()
                    .child(self.hint.clone()),
            )
            .child(
                div()
                    .id("status-erc")
                    .debug_selector(|| "status-erc".to_owned())
                    .role(Role::Status)
                    .aria_label(ERC_NOT_RUN)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        // A `Mark`-style dot (UD18); muted while ERC has not run.
                        div()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded_full()
                            .bg(theme::color(self.theme.text_muted)),
                    )
                    .child(ERC_NOT_RUN),
            )
            .when(focus_visible, |bar| {
                bar.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .border_2()
                        .border_color(theme::color(self.theme.focus_ring)),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn open(cx: &mut TestAppContext) -> (gpui::Entity<StatusBar>, &mut gpui::VisualTestContext) {
        cx.add_window_view(|_, _| StatusBar::new(&omnia_theme::GRAPHITE))
    }

    #[gpui::test]
    fn default_message_and_erc_not_run(cx: &mut TestAppContext) {
        let (bar, cx) = open(cx);
        cx.update(|_, cx| {
            let bar = bar.read(cx);
            assert_eq!(bar.message(), DEFAULT_MESSAGE);
            assert_eq!(bar.hint(), "");
            assert_eq!(bar.render_count(), 1);
        });
    }

    /// UK12: a status message reverts after 5 s, and the next input ends it sooner.
    #[gpui::test]
    fn message_lifetime_is_five_seconds_or_next_input(cx: &mut TestAppContext) {
        let (bar, cx) = open(cx);
        cx.update(|_, cx| bar.update(cx, |bar, cx| bar.show_message("Saved wien.omnia", cx)));
        cx.update(|_, cx| assert_eq!(bar.read(cx).message(), "Saved wien.omnia"));
        // Still shown just before 5 s, gone after.
        cx.executor().advance_clock(Duration::from_millis(4_999));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(bar.read(cx).message(), "Saved wien.omnia"));
        cx.executor().advance_clock(Duration::from_millis(2));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(bar.read(cx).message(), DEFAULT_MESSAGE));

        // Next input ends a fresh message at once.
        cx.update(|_, cx| {
            bar.update(cx, |bar, cx| {
                bar.show_message("Move refused", cx);
                bar.clear_message(cx);
            })
        });
        cx.update(|_, cx| assert_eq!(bar.read(cx).message(), DEFAULT_MESSAGE));

        // A stale timer must not clear a newer message: show one, let 3 s pass, show
        // another, then cross the first message's 5 s deadline. An unconditional-clear
        // timer would wipe the second message here and fail this check.
        cx.update(|_, cx| bar.update(cx, |bar, cx| bar.show_message("First", cx)));
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        cx.update(|_, cx| bar.update(cx, |bar, cx| bar.show_message("Second", cx)));
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(bar.read(cx).message(), "Second"));
        cx.executor().advance_clock(Duration::from_millis(2_001));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(bar.read(cx).message(), DEFAULT_MESSAGE));
    }

    /// `follow` resets message and hint for the new active tab (UD18).
    #[gpui::test]
    fn follow_resets_message_and_hint(cx: &mut TestAppContext) {
        let (bar, cx) = open(cx);
        cx.update(|_, cx| {
            bar.update(cx, |bar, cx| {
                bar.show_message("Saved wien.omnia", cx);
                bar.set_hint(Some("Wire: click to place"), cx);
                bar.follow(cx);
            })
        });
        cx.update(|_, cx| {
            let bar = bar.read(cx);
            assert_eq!(bar.message(), DEFAULT_MESSAGE);
            assert_eq!(bar.hint(), "");
        });
    }
}
