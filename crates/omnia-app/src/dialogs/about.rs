//! Modal About Omnia dialog with build version and third-party notices parsed directly from
//! `THIRD_PARTY.md` (`UD5`, `UQ1`, `UINV1`, `UINV13`).

use super::{CachedStaticText, attach_dialog_nav, attach_scroll_keys, dialog_card};
use crate::{
    theme::{self, ThemeObserver},
    widgets::{ButtonVariant, Icon, TextButton},
};
use gpui::{
    Context, EventEmitter, FocusHandle, FontWeight, IntoElement, ParentElement as _, Render, Role,
    ScrollHandle, SharedString, Window, div, prelude::*, px,
};
use std::sync::OnceLock;

/// Modal width for About Omnia (`UD5`).
pub const ABOUT_DIALOG_WIDTH: f32 = 500.0;

/// Application version compiled into `omnia-app`.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Raw repository `THIRD_PARTY.md` embedded at compile time so notices never drift.
pub const THIRD_PARTY_RAW: &str = include_str!("../../../../THIRD_PARTY.md");

/// Event emitted when [`AboutDialog`] is dismissed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AboutDialogEvent;

/// One `## Heading` notice section parsed from `THIRD_PARTY.md`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeSection {
    pub title: String,
    pub body: String,
}

fn strip_inline_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after_open) = rest.strip_prefix('[')
            && let Some(mid) = after_open.find("](")
            && let Some(close) = after_open[mid + 2..].find(')')
        {
            let label = &after_open[..mid];
            let target = &after_open[mid + 2..mid + 2 + close];
            out.push_str(&label.replace('`', ""));
            if target.starts_with("http://") || target.starts_with("https://") {
                out.push_str(" (");
                out.push_str(target);
                out.push(')');
            }
            rest = &after_open[mid + 2 + close + 1..];
            continue;
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch != '`' {
            out.push(ch);
        }
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn normalize_markdown_notice(lines: &[String]) -> String {
    let mut blocks: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_bullets = false;

    let flush_block = |current: &mut String, blocks: &mut Vec<String>| {
        if !current.is_empty() {
            blocks.push(strip_inline_markdown(current.trim()));
            current.clear();
        }
    };

    for raw in lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            flush_block(&mut current, &mut blocks);
            in_bullets = false;
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            if !in_bullets {
                flush_block(&mut current, &mut blocks);
                in_bullets = true;
            } else if !current.is_empty() {
                current.push('\n');
            }
            current.push_str("• ");
            current.push_str(item.trim());
        } else {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(trimmed);
        }
    }
    flush_block(&mut current, &mut blocks);
    blocks.join("\n\n")
}

/// Parses every `## ` section in `THIRD_PARTY.md` in document order as readable plain text.
pub fn parse_third_party_notices(markdown: &str) -> Vec<NoticeSection> {
    let mut sections = Vec::new();
    let mut current_title: Option<String> = None;
    let mut current_lines: Vec<String> = Vec::new();

    let flush =
        |title: &mut Option<String>, lines: &mut Vec<String>, out: &mut Vec<NoticeSection>| {
            if let Some(t) = title.take() {
                let body = normalize_markdown_notice(lines);
                lines.clear();
                out.push(NoticeSection { title: t, body });
            }
        };

    for raw_line in markdown.lines() {
        let line = raw_line.trim_end();
        if let Some(heading) = line.strip_prefix("## ") {
            flush(&mut current_title, &mut current_lines, &mut sections);
            current_title = Some(heading.trim().to_owned());
        } else if current_title.is_some() {
            current_lines.push(line.to_owned());
        }
    }
    flush(&mut current_title, &mut current_lines, &mut sections);
    sections
}

static THIRD_PARTY_CACHE: OnceLock<Vec<NoticeSection>> = OnceLock::new();
static THIRD_PARTY_SHARED_CACHE: OnceLock<Vec<(SharedString, SharedString)>> = OnceLock::new();

/// Returns all third-party notice sections compiled from `THIRD_PARTY.md`.
pub fn third_party_sections() -> Vec<NoticeSection> {
    cached_third_party_sections().to_vec()
}

fn cached_third_party_sections() -> &'static [NoticeSection] {
    THIRD_PARTY_CACHE
        .get_or_init(|| parse_third_party_notices(THIRD_PARTY_RAW))
        .as_slice()
}

fn cached_third_party_shared() -> &'static [(SharedString, SharedString)] {
    THIRD_PARTY_SHARED_CACHE
        .get_or_init(|| {
            cached_third_party_sections()
                .iter()
                .map(|s| {
                    (
                        SharedString::new_static(s.title.as_str()),
                        SharedString::new_static(s.body.as_str()),
                    )
                })
                .collect()
        })
        .as_slice()
}

/// Modal About Omnia dialog showing the application version and third-party notices.
pub struct AboutDialog {
    version: &'static str,
    notices: &'static [NoticeSection],
    shared_notices: &'static [(SharedString, SharedString)],
    scroll_handle: ScrollHandle,
    scroll_focus: FocusHandle,
    close_focus: FocusHandle,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<AboutDialogEvent> for AboutDialog {}

impl AboutDialog {
    /// Builds the About dialog using [`APP_VERSION`] and [`THIRD_PARTY_RAW`].
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            theme_observer: ThemeObserver::default(),
            version: APP_VERSION,
            notices: cached_third_party_sections(),
            shared_notices: cached_third_party_shared(),
            scroll_handle: ScrollHandle::new(),
            scroll_focus: cx.focus_handle().tab_stop(true),
            close_focus: cx.focus_handle(),
            renders: 0,
        }
    }

    /// Application version shown in the header.
    pub fn version(&self) -> &'static str {
        self.version
    }

    /// Third-party notice sections shown in the dialog.
    pub fn notices(&self) -> &[NoticeSection] {
        self.notices
    }

    /// Scroll handle for the third-party notices pane (`UINV12`).
    pub fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll_handle
    }

    /// Safe default focus handle (`Close`).
    pub fn default_focus(&self) -> &FocusHandle {
        &self.close_focus
    }

    /// Dismisses the dialog.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(AboutDialogEvent);
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for AboutDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);

        let mut notice_list = div()
            .id("dialog-about-notices")
            .debug_selector(|| "dialog-about-notices".to_owned())
            .role(Role::List)
            .aria_label("Third-party notices")
            .track_focus(&self.scroll_focus)
            .track_scroll(&self.scroll_handle)
            .max_h(px(300.0))
            .overflow_y_scroll()
            .p(px(12.0))
            .rounded(px(8.0))
            .bg(theme::color(active.bg_inset))
            .border_2()
            .border_color(theme::color(active.rule))
            .focus(|style| style.border_color(theme::color(active.focus_ring)))
            .flex()
            .flex_col()
            .gap(px(12.0));

        for (idx, (title, body)) in self.shared_notices.iter().enumerate() {
            let section_id = format!("dialog-about-notice-{idx}");
            notice_list = notice_list.child(
                div()
                    .id(section_id.clone())
                    .debug_selector(move || section_id.clone())
                    .role(Role::ListItem)
                    .aria_label(title.clone())
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(12.5))
                            .text_color(theme::color(active.text_primary))
                            .child(CachedStaticText::new(title.clone())),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(12.0))
                            .text_color(theme::color(active.text_primary))
                            .child(CachedStaticText::new(body.clone())),
                    ),
            );
        }

        let close_btn = TextButton::new("dialog-about-close", "Close")
            .variant(ButtonVariant::Primary)
            .focus_handle(&self.close_focus)
            .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx)));

        let card = dialog_card("dialog-about", "About Omnia", active)
            .w(px(ABOUT_DIALOG_WIDTH))
            .max_w(px(560.0))
            .child(
                div()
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
                            .gap(px(10.0))
                            .child(
                                Icon::new("info-circle")
                                    .size(px(20.0))
                                    .color(active.text_primary),
                            )
                            .child(
                                div()
                                    .id("dialog-about-title")
                                    .debug_selector(|| "dialog-about-title".to_owned())
                                    .role(Role::Heading)
                                    .aria_level(1)
                                    .aria_label("Omnia")
                                    .font_family("Inter")
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(16.0))
                                    .text_color(theme::color(active.text_primary))
                                    .child("Omnia"),
                            ),
                    )
                    .child(
                        div()
                            .id("dialog-about-version")
                            .debug_selector(|| "dialog-about-version".to_owned())
                            .role(Role::Status)
                            .aria_label(format!("Version {}", self.version))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(theme::color(active.bg_inset))
                            .border_1()
                            .border_color(theme::color(active.rule))
                            .font_family("Source Code Pro")
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(11.5))
                            .text_color(theme::color(active.text_primary))
                            .child(format!("Version {}", self.version)),
                    ),
            )
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(12.5))
                    .text_color(theme::color(active.text_secondary))
                    .child("Third-party notices"),
            )
            .child(notice_list)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .pt(px(4.0))
                    .child(close_btn),
            );

        let weak_activate = cx.weak_entity();
        let weak_cancel = cx.weak_entity();
        let weak_scroll = cx.weak_entity();
        let card = attach_dialog_nav(
            card,
            vec![self.scroll_focus.clone(), self.close_focus.clone()],
            1,
            move |idx, cx| {
                if idx == 1 {
                    let _ = weak_activate.update(cx, |dialog, cx| dialog.close(cx));
                }
            },
            move |cx| {
                let _ = weak_cancel.update(cx, |dialog, cx| dialog.close(cx));
            },
        );
        attach_scroll_keys(card, self.scroll_handle.clone(), move |cx| {
            let _ = weak_scroll.update(cx, |_, cx| cx.notify());
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{actions::KeyContext, keymap, theme::ActiveTheme};
    use gpui::{Entity, TestAppContext, size};
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn third_party_notices_match_third_party_md_headings_and_version_is_present() {
        assert!(!APP_VERSION.is_empty());
        let sections = third_party_sections();
        let expected_titles: Vec<&str> = THIRD_PARTY_RAW
            .lines()
            .filter_map(|line| line.strip_prefix("## ").map(str::trim))
            .collect();
        let actual_titles: Vec<&str> = sections.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(actual_titles, expected_titles);
        assert!(!sections.is_empty());
        for section in &sections {
            assert!(
                !section.body.is_empty(),
                "notice section '{}' must include body text",
                section.title
            );
            assert!(
                !section.body.contains('`') && !section.body.contains("]("),
                "notice section '{}' should render clean plain text without raw markdown: {}",
                section.title,
                section.body
            );
        }
    }

    struct AboutHost {
        dialog: Option<Entity<AboutDialog>>,
    }

    impl Render for AboutHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .key_context(KeyContext::Shell.as_str())
                .size_full()
                .child(
                    div()
                        .key_context(KeyContext::Dialog.as_str())
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when_some(self.dialog.as_ref(), |this, dialog| {
                            this.child(dialog.clone())
                        }),
                )
        }
    }

    fn send_key(cx: &mut gpui::VisualTestContext, key: &str) {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn uinv12_uinv13_about_dialog_scrolls_reopens_with_parity_and_dismisses_cleanly(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            ActiveTheme::install(cx);
            cx.bind_keys(keymap::default_bindings());
        });
        let closed_count = Rc::new(Cell::new(0));
        let (host, cx) = cx.add_window_view(|_, _| AboutHost { dialog: None });
        cx.simulate_resize(size(px(1200.0), px(800.0)));
        cx.update(|window, _| window.activate_window());

        let open_about = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let dialog = cx.new(AboutDialog::new);
                let focus = dialog.read(cx).default_focus().clone();
                let count = Rc::clone(&closed_count);
                let host_weak = host.downgrade();
                cx.subscribe(&dialog, move |_, _: &AboutDialogEvent, cx| {
                    count.set(count.get() + 1);
                    let _ = host_weak.update(cx, |h, cx| {
                        h.dialog = None;
                        cx.notify();
                    });
                })
                .detach();
                host.update(cx, |h, cx| {
                    h.dialog = Some(dialog.clone());
                    cx.notify();
                });
                window.focus(&focus, cx);
                dialog
            })
        };

        let first = open_about(cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-about").is_some());
        assert!(cx.debug_bounds("dialog-about-notice-0").is_some());
        let first_max_y = cx.update(|_, cx| first.read(cx).scroll_handle().max_offset().y);
        assert!(first_max_y > px(0.0));
        let first_bounds = cx.debug_bounds("dialog-about-notices").unwrap();

        // UINV12: keyboard scrolling & Tab between scroll viewport and Close.
        send_key(cx, "down");
        let after_down = cx.update(|_, cx| first.read(cx).scroll_handle().offset().y);
        assert!(after_down < px(0.0));
        send_key(cx, "end");
        assert_eq!(
            cx.update(|_, cx| first.read(cx).scroll_handle().offset().y),
            -first_max_y
        );
        send_key(cx, "home");
        assert_eq!(
            cx.update(|_, cx| first.read(cx).scroll_handle().offset().y),
            px(0.0)
        );
        send_key(cx, "tab");
        send_key(cx, "enter");
        assert!(
            cx.debug_bounds("dialog-about").is_some(),
            "Enter on scroll viewport must not close About"
        );
        send_key(cx, "escape");
        assert!(cx.debug_bounds("dialog-about").is_none());
        assert_eq!(closed_count.get(), 1);

        // Re-opening hits cached layouts and produces identical bounds and scroll range.
        let second = open_about(cx);
        cx.run_until_parked();
        let second_max_y = cx.update(|_, cx| second.read(cx).scroll_handle().max_offset().y);
        let second_bounds = cx.debug_bounds("dialog-about-notices").unwrap();
        assert_eq!(second_max_y, first_max_y);
        assert_eq!(second_bounds, first_bounds);
        send_key(cx, "enter");
        assert!(cx.debug_bounds("dialog-about").is_none());
        assert_eq!(closed_count.get(), 2);
    }
}
