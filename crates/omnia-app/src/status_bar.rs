//! The static half of the status bar (T1.5, extended by U1.8 per UD18): the message, the
//! context hint from the active tool and the ERC indicator, in UK6's slots.
//!
//! It is its own view, embedded with `.cached(..)` as a sibling of the dynamic
//! [`Readouts`](crate::readout::Readouts) view, and re-renders only when a message, hint,
//! ERC state or the active tab changes (UD4, UD18, US3). The dynamic readouts (cursor, grid,
//! zoom, simulation time, counts) live in `readout.rs`; a status update never re-renders
//! this view (UINV2). It never reads the canvas while rendering.

use crate::theme;
use gpui::{Context, IntoElement, Render, SharedString, Window, div, prelude::*, px};
use omnia_theme::Theme;
use std::time::Duration;

/// Mockup status bar height (`build-omnia.mjs`, "Status bar").
pub const STATUS_BAR_HEIGHT: f32 = 40.0;

/// UK6 slot positions, from the bar's left edge.
const MESSAGE_X: f32 = 14.0;
const HINT_X: f32 = 220.0;
const ERC_X: f32 = 760.0;

/// The idle left-hand message (UD18).
pub const DEFAULT_MESSAGE: &str = "Ready — F1 for help";
/// The ERC indicator until ERC exists (UD18).
pub const ERC_NOT_RUN: &str = "ERC not run";
/// A status message lives until the next input or 5 s (UK12).
pub const MESSAGE_LIFETIME: Duration = Duration::from_secs(5);

pub struct StatusBar {
    message: SharedString,
    hint: SharedString,
    theme: &'static Theme,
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
            renders: 0,
            message_gen: 0,
        }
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

    /// How many times this view has rendered (tests check D7/UINV2 with it).
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for StatusBar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        div()
            .relative()
            .w_full()
            .h(px(STATUS_BAR_HEIGHT))
            .bg(theme::color(self.theme.bg_panel))
            .border_t_1()
            .border_color(theme::color(self.theme.rule))
            .font_family("Inter")
            .text_size(px(12.0))
            .text_color(theme::color(self.theme.text_secondary))
            .child(
                div()
                    .absolute()
                    .left(px(MESSAGE_X))
                    .top_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .child(self.message.clone()),
            )
            .child(
                div()
                    .absolute()
                    .left(px(HINT_X))
                    .top_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .child(self.hint.clone()),
            )
            .child(
                div()
                    .absolute()
                    .left(px(ERC_X))
                    .top_0()
                    .h_full()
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

        // Next input ends a fresh message at once, and its timer must not clear a later one.
        cx.update(|_, cx| {
            bar.update(cx, |bar, cx| {
                bar.show_message("Move refused", cx);
                bar.clear_message(cx);
                bar.show_message("Saved again", cx);
            })
        });
        cx.executor().advance_clock(Duration::from_secs(6));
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
