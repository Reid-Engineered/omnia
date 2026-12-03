//! Modal About Omnia dialog with build version and third-party notices parsed directly from
//! `THIRD_PARTY.md` (`UD5`, `UQ1`, `UINV1`, `UINV13`).

use super::{attach_dialog_nav, dialog_card};
use crate::{
    theme,
    widgets::{ButtonVariant, Icon, TextButton},
};
use gpui::{
    Context, EventEmitter, FocusHandle, FontWeight, IntoElement, ParentElement as _, Render,
    Window, div, prelude::*, px,
};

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

/// Parses every `## ` section in `THIRD_PARTY.md` in document order.
pub fn parse_third_party_notices(markdown: &str) -> Vec<NoticeSection> {
    let mut sections = Vec::new();
    let mut current_title: Option<String> = None;
    let mut current_lines: Vec<String> = Vec::new();

    let flush =
        |title: &mut Option<String>, lines: &mut Vec<String>, out: &mut Vec<NoticeSection>| {
            if let Some(t) = title.take() {
                let body = lines.join("\n").trim().to_owned();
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

/// Returns all third-party notice sections compiled from `THIRD_PARTY.md`.
pub fn third_party_sections() -> Vec<NoticeSection> {
    parse_third_party_notices(THIRD_PARTY_RAW)
}

/// Modal About Omnia dialog showing the application version and third-party notices.
pub struct AboutDialog {
    version: &'static str,
    notices: Vec<NoticeSection>,
    close_focus: FocusHandle,
    renders: u64,
}

impl EventEmitter<AboutDialogEvent> for AboutDialog {}

impl AboutDialog {
    /// Builds the About dialog using [`APP_VERSION`] and [`THIRD_PARTY_RAW`].
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            version: APP_VERSION,
            notices: third_party_sections(),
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
        &self.notices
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
        let active = theme::theme(cx);

        let mut notice_list = div()
            .id("dialog-about-notices")
            .debug_selector(|| "dialog-about-notices".to_owned())
            .max_h(px(300.0))
            .overflow_y_scroll()
            .p(px(12.0))
            .rounded(px(8.0))
            .bg(theme::color(active.bg_inset))
            .border_1()
            .border_color(theme::color(active.rule))
            .flex()
            .flex_col()
            .gap(px(12.0));

        for (idx, section) in self.notices.iter().enumerate() {
            let section_id = format!("dialog-about-notice-{idx}");
            notice_list = notice_list.child(
                div()
                    .id(section_id.clone())
                    .debug_selector(move || section_id.clone())
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(12.5))
                            .text_color(theme::color(active.text_primary))
                            .child(section.title.clone()),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(12.0))
                            .text_color(theme::color(active.text_primary))
                            .child(section.body.clone()),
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
        attach_dialog_nav(
            card,
            vec![self.close_focus.clone()],
            0,
            move |_, cx| {
                let _ = weak_activate.update(cx, |dialog, cx| dialog.close(cx));
            },
            move |cx| {
                let _ = weak_cancel.update(cx, |dialog, cx| dialog.close(cx));
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        }
    }
}
