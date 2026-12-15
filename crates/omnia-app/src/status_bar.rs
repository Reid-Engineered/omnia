//! The static half of the status bar (T1.5, extended by U1.8 per UD18): the message, the
//! context hint from the active tool and the ERC indicator, in UK6's slots.
//!
//! It is its own view, embedded with `.cached(..)` as a sibling of the dynamic
//! [`Readouts`](crate::readout::Readouts) view, and re-renders only when a message, hint,
//! ERC state or the active tab changes (UD4, UD18, US3). The dynamic readouts (cursor, grid,
//! zoom, simulation time, counts) live in `readout.rs`; a status update never re-renders
//! this view (UINV2). It never reads the canvas while rendering.
//!
//! As the window narrows, the context hint is the first thing the status bar gives up (UD12):
//! below [`HINT_MIN_BAR_WIDTH`] it is not drawn and the message takes its room, so the ERC
//! indicator stays inside the bar beside the readouts.

use crate::sim::ErcBar;
use crate::{
    chrome::{tab_order, toolbar::fit_to_size},
    theme,
    widgets::button::no_pointer_focus,
};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, IntoElement, Pixels, Render, Role, SharedString,
    Size, Window, div, prelude::*, px,
};
use omnia_theme::Theme;
use std::time::Duration;

/// Mockup status bar height (`build-omnia.mjs`, "Status bar").
pub const STATUS_BAR_HEIGHT: f32 = 40.0;

/// UK6 slots at the mockup's 1440 px: message at x = 14, hint at x = 220, ERC ending at
/// the readouts. The slots are a flex row (message 192 wide from 14, hint flexible).
const MESSAGE_X: f32 = 14.0;
const MESSAGE_WIDTH: f32 = 192.0;
const HINT_GAP: f32 = 14.0;
/// The narrowest hint slot worth drawing (chosen).
pub const HINT_MIN_WIDTH: f32 = 160.0;
/// Room kept for the ERC indicator pill: its dot, text and chevron (U6.2,
/// `docs/omnia-5-review.md` item 3: the pill of `design/omnia-5-erc.figcraft` showing
/// "ERC 2 err · 1 warn").
pub const ERC_RESERVE: f32 = 166.0;
/// The narrowest status bar that still draws the context hint (UD12).
pub const HINT_MIN_BAR_WIDTH: f32 =
    MESSAGE_X + MESSAGE_WIDTH + HINT_GAP + HINT_MIN_WIDTH + ERC_RESERVE;

/// Whether a status bar `width` wide still draws the context hint (UD12).
pub fn shows_hint(width: f32) -> bool {
    width >= HINT_MIN_BAR_WIDTH
}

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
    /// Live ERC indicator (S3.1); replaces the static `ERC not run` slot when set.
    erc_bar: Option<Entity<ErcBar>>,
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
            erc_bar: None,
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

    /// Installs the live ERC indicator in the ERC slot (S3.1).
    pub fn set_erc_bar(&mut self, erc_bar: Entity<ErcBar>, cx: &mut Context<Self>) {
        self.erc_bar = Some(erc_bar);
        cx.notify();
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn hint(&self) -> &str {
        &self.hint
    }

    /// Updates the theme used when rendering the status bar.
    pub fn set_theme(&mut self, theme: &'static Theme, cx: &mut Context<Self>) {
        if let Some(erc_bar) = &self.erc_bar {
            erc_bar.update(cx, |bar, cx| bar.set_theme(theme, cx));
        }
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
        let bar = cx.entity();
        no_pointer_focus(div().id("status-bar"))
            .debug_selector(|| "status-bar".to_owned())
            .role(Role::Status)
            .aria_label("Status bar")
            .track_focus(&focus)
            .relative()
            .w_full()
            .h(px(STATUS_BAR_HEIGHT))
            .bg(theme::color(self.theme.bg_panel))
            .border_t_1()
            .border_color(theme::color(self.theme.rule))
            .child(fit_to_size(move |size, _, cx| bar.read(cx).slots(size)))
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

impl StatusBar {
    /// The UK6 slots in a bar of `size`, without the context hint when it is too narrow
    /// (UD12).
    fn slots(&self, size: Size<Pixels>) -> AnyElement {
        let hint_label = if self.hint.is_empty() {
            SharedString::from("No tool hint")
        } else {
            self.hint.clone()
        };
        let show_hint = shows_hint(f32::from(size.width));
        div()
            .w(size.width)
            .h(size.height)
            .flex()
            .items_center()
            .font_family("Inter")
            .text_size(px(12.0))
            .text_color(theme::color(self.theme.text_secondary))
            .child(
                div()
                    .id("status-message")
                    .debug_selector(|| "status-message".to_owned())
                    .role(Role::Status)
                    .aria_label(self.message.clone())
                    .ml(px(MESSAGE_X))
                    .map(|message| {
                        if show_hint {
                            message.flex_none().w(px(MESSAGE_WIDTH))
                        } else {
                            // The message takes the dropped hint's room.
                            message.flex_1().min_w_0()
                        }
                    })
                    .truncate()
                    .child(self.message.clone()),
            )
            .when(show_hint, |bar| {
                bar.child(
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
            })
            .child(match &self.erc_bar {
                // Live ERC (S3.1): the `ErcBar` view owns the dot, label and click.
                Some(erc_bar) => div()
                    .when(!show_hint, |erc| erc.ml(px(HINT_GAP)))
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(erc_bar.clone())
                    .into_any_element(),
                None => div()
                    .when(!show_hint, |erc| erc.ml(px(HINT_GAP)))
                    .id("status-erc")
                    .debug_selector(|| "status-erc".to_owned())
                    .role(Role::Status)
                    .aria_label(ERC_NOT_RUN)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        // A `Mark`-style dot (UD18); `text/secondary` (UQ1/UD20: `text/muted` on
                        // `bg/panel` fails 3.0:1 in Gray) while ERC has not run.
                        div()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded_full()
                            .bg(theme::color(self.theme.text_secondary)),
                    )
                    .child(ERC_NOT_RUN)
                    .into_any_element(),
            })
            .into_any_element()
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

    /// UD12: the hint is the first thing to go. The bar keeps it exactly from
    /// [`HINT_MIN_BAR_WIDTH`] up, and the message and ERC indicator never leave it.
    #[gpui::test]
    fn ud12_context_hint_drops_first_as_the_window_narrows(cx: &mut TestAppContext) {
        let (bar, cx) = open(cx);
        cx.update(|_, cx| {
            bar.update(cx, |bar, cx| {
                bar.set_hint(Some("Wire: click to place"), cx);
                bar.show_message("Move refused: no route for 2 wires", cx);
            })
        });
        // 360 is the bar's share of the UK1 minimum window, 840 of the mockup's.
        for (width, shown) in [
            (840.0, true),
            (HINT_MIN_BAR_WIDTH, true),
            (HINT_MIN_BAR_WIDTH - 1.0, false),
            (360.0, false),
        ] {
            cx.simulate_resize(gpui::size(px(width), px(600.0)));
            cx.run_until_parked();
            assert_eq!(
                cx.debug_bounds("status-hint").is_some(),
                shown,
                "hint at a {width} px window"
            );
            let message = cx.debug_bounds("status-message").expect("message");
            let erc = cx.debug_bounds("status-erc").expect("ERC");
            assert!(message.right() <= erc.left(), "{message:?} {erc:?}");
            assert!(erc.right() <= px(width));
            assert!(
                erc.size.width <= px(ERC_RESERVE),
                "{erc:?} fits its reserve"
            );
        }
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
