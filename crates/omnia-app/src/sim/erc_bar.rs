//! Status-bar ERC indicator and its issues popover (S3.1, U6.2; `SD8`, `UK6`, `UK11`).
//!
//! The indicator shows the error and warning counts of the active sheet's debounced background
//! ERC. Pressing it, or Enter/Space while it holds keyboard focus (its own `UINV12` tab stop,
//! [`tab_order::STATUS_ERC`]), opens an in-window popover above it (`docs/omnia-5-review.md`
//! item 3): errors first, then warnings, each a two-line row with a short title and a corrective
//! hint. Activating a row emits [`ErcBarEvent::JumpTo`] for its next part, cycling through the
//! parts on repeated activation; sheet-wide rows have no target and no chevron. The footer emits
//! [`ErcBarEvent::OpenDiagnostics`].
//!
//! It is its own view embedded in [`StatusBar`](crate::status_bar::StatusBar)'s ERC slot, the
//! way the toolbar embeds its part picker: it re-renders only when fresh diagnostics land or its
//! own popover state changes. Pointer activation follows `UQ14`/`UG15`/`UG16`
//! (`no_pointer_focus` + mouse-down/up rather than `Div::on_click`), and the open popover is a
//! [`KeyTarget::Popover`] (UD3), so neither opening, navigating nor closing it moves GPUI focus or
//! repaints the sheet (UINV2).

use crate::{
    chrome::tab_order,
    key_target::{KeyTarget, KeyTargetRouter, Nav, PopoverId},
    theme,
    widgets::{
        button::no_pointer_focus,
        icon::Icon,
        popover::{Popover, PopoverCloseEvent, PopoverCloseReason},
    },
};
use gpui::{
    Anchor, AnyElement, Bounds, Context, EventEmitter, FocusHandle, IntoElement, KeyDownEvent,
    MouseButton, Pixels, Render, Role, ScrollHandle, SharedString, WeakEntity, Window, canvas, div,
    point, prelude::*, px,
};
use omnia_doc::PartId;
use omnia_sim::{ErcCode, ErcDiagnostic, ErcSeverity};
use omnia_theme::{Rgba, Theme};
use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

/// The ERC issues popover as a key target (UD3, UQ14).
pub const ERC_POPOVER: PopoverId = PopoverId("erc-issues");

/// Popover width (`design/omnia-5-erc.figcraft`, frame `Electrical rules`).
pub const ERC_POPOVER_WIDTH: f32 = 348.0;
/// Popover corner radius (same frame).
pub const ERC_POPOVER_RADIUS: f32 = 11.0;
/// Header and footer height, each without its 1 px divider.
pub const ERC_POPOVER_BAR_HEIGHT: f32 = 42.0;
/// Two-line issue row height.
pub const ERC_ROW_HEIGHT: f32 = 52.0;
/// Tallest the issue list grows before it scrolls; the header and footer stay visible.
pub const ERC_LIST_MAX_HEIGHT: f32 = 312.0;
/// The shortest the list is squeezed to in a short window.
pub const ERC_LIST_MIN_HEIGHT: f32 = 104.0;
/// Room kept below the popover for the tab row and status bar, and above it for the window
/// edge, when sizing the list in a short window.
const ERC_LIST_WINDOW_RESERVE: f32 = 200.0;
/// The popover's left edge sits this far left of the indicator, and its bottom this far above.
const ERC_POPOVER_OFFSET: (f32, f32) = (-24.0, -10.0);
/// Indicator pill height and radius (UK6, item 3).
pub const ERC_PILL_HEIGHT: f32 = 28.0;
const ERC_PILL_RADIUS: f32 = 7.0;

/// What the indicator shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErcSummary {
    /// ERC has not run for the current document yet.
    NotRun { stale: bool },
    /// Fresh diagnostics: `(errors, warnings)`, plus whether run results are stale.
    Fresh {
        errors: usize,
        warnings: usize,
        stale: bool,
    },
}

impl ErcSummary {
    /// Indicator text (kept short: the slot reserves `ERC_RESERVE` px, UK6).
    pub fn label(&self) -> SharedString {
        match self {
            Self::NotRun { stale: false } => "ERC not run".into(),
            Self::NotRun { stale: true } => "ERC not run · stale".into(),
            Self::Fresh {
                errors: 0,
                warnings: 0,
                stale: false,
            } => "ERC clear".into(),
            Self::Fresh {
                errors: 0,
                warnings: 0,
                stale: true,
            } => "ERC clear · stale".into(),
            Self::Fresh {
                errors,
                warnings,
                stale,
            } => {
                let mut text = format!("ERC {errors} err · {warnings} warn");
                if *stale {
                    text.push_str(" · stale");
                }
                text.into()
            }
        }
    }

    fn has_errors(&self) -> bool {
        matches!(self, Self::Fresh { errors, .. } if *errors > 0)
    }

    fn has_warnings(&self) -> bool {
        matches!(self, Self::Fresh { warnings, .. } if *warnings > 0)
    }

    fn is_clear(&self) -> bool {
        matches!(
            self,
            Self::Fresh {
                errors: 0,
                warnings: 0,
                stale: false
            }
        )
    }
}

/// One row of the issues popover: a diagnostic reduced to a short title and a corrective hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErcIssue {
    pub severity: ErcSeverity,
    pub code: ErcCode,
    /// Short title, with the first part's designator when the issue names parts.
    pub title: SharedString,
    /// The diagnostic's hint, else its message.
    pub hint: SharedString,
    /// The full diagnostic message (the row's accessible description).
    pub message: SharedString,
    /// Parts a row activation cycles through; empty for sheet-wide issues.
    pub parts: Vec<PartId>,
}

/// The popover's short title for each ERC code.
pub fn issue_title(code: ErcCode) -> &'static str {
    match code {
        ErcCode::Erc001 => "Missing reference ground",
        ErcCode::Erc002 => "Duplicate designator",
        ErcCode::Erc003 => "Invalid parameter",
        ErcCode::Erc004 => "Source loop",
        ErcCode::Erc005 => "Unconnected instrument or probe",
        ErcCode::Erc006 => "Floating pin",
        ErcCode::Erc008 => "Supply pins not connected",
        ErcCode::Erc009 => "No simulation model",
        ErcCode::Erc010 => "Conflicting rail voltage",
    }
}

/// Builds the popover rows from diagnostics: errors first, then warnings, each in diagnostic
/// order; info diagnostics are left to Results → Diagnostics. `designator` names a part for the
/// title (`"Duplicate designator · R4"`).
pub fn erc_issues(
    diagnostics: &[ErcDiagnostic],
    designator: impl Fn(PartId) -> Option<Arc<str>>,
) -> Vec<ErcIssue> {
    let mut issues = Vec::new();
    for severity in [ErcSeverity::Error, ErcSeverity::Warning] {
        for d in diagnostics.iter().filter(|d| d.severity == severity) {
            let title = match d.parts.first().and_then(|&part| designator(part)) {
                Some(name) if !name.is_empty() => format!("{} · {name}", issue_title(d.code)),
                _ => issue_title(d.code).to_owned(),
            };
            issues.push(ErcIssue {
                severity,
                code: d.code,
                title: title.into(),
                hint: d.hint.clone().unwrap_or_else(|| d.message.clone()).into(),
                message: d.message.clone().into(),
                parts: d.parts.clone(),
            });
        }
    }
    issues
}

/// Events from the ERC indicator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErcBarEvent {
    /// Select this part on the sheet (S3.1, item 3). The workspace ignores a part that no
    /// longer exists.
    JumpTo(PartId),
    /// Show Results → Diagnostics (the popover's footer).
    OpenDiagnostics,
}

/// A keyboard-reachable row of the open popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavItem {
    Issue(usize),
    Footer,
}

pub struct ErcBar {
    summary: ErcSummary,
    /// A newer edit is waiting for the debounced ERC: the rows are from the previous check.
    pending: bool,
    issues: Vec<ErcIssue>,
    /// Per-issue index of the next part a row activation jumps to.
    cursors: Vec<usize>,
    open: bool,
    /// The keyboard-highlighted row, an index into [`Self::nav_items`].
    highlight: Option<usize>,
    /// The row pressed with the mouse, activated on release over the same row (UG16).
    pressed_row: Option<NavItem>,
    /// A click-outside that landed on the indicator closed the popover; that press must not
    /// reopen it.
    suppress_press: bool,
    /// The indicator's bounds, recorded at prepaint.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    router: Option<WeakEntity<KeyTargetRouter>>,
    focus: Option<FocusHandle>,
    scroll: ScrollHandle,
    theme: &'static Theme,
    renders: u64,
}

impl EventEmitter<ErcBarEvent> for ErcBar {}

impl ErcBar {
    pub fn new(theme: &'static Theme) -> Self {
        Self {
            summary: ErcSummary::NotRun { stale: false },
            pending: false,
            issues: Vec::new(),
            cursors: Vec::new(),
            open: false,
            highlight: None,
            pressed_row: None,
            suppress_press: false,
            bounds: Rc::new(Cell::new(Bounds::default())),
            router: None,
            focus: None,
            scroll: ScrollHandle::new(),
            theme,
            renders: 0,
        }
    }

    /// Updates the theme used when rendering the ERC indicator (`U3.2`).
    pub fn set_theme(&mut self, theme: &'static Theme, cx: &mut Context<Self>) {
        if self.theme != theme {
            self.theme = theme;
            cx.notify();
        }
    }

    /// Resets the indicator to `NotRun` (e.g. before the first debounced ERC lands).
    pub fn set_not_run(&mut self, stale: bool, cx: &mut Context<Self>) {
        let summary = ErcSummary::NotRun { stale };
        if self.summary != summary || !self.issues.is_empty() || self.pending {
            self.summary = summary;
            self.pending = false;
            self.issues.clear();
            self.cursors.clear();
            self.clamp_highlight();
            cx.notify();
        }
    }

    /// Replaces the shown diagnostics with a fresh check of the live document.
    pub fn set_diagnostics(
        &mut self,
        diagnostics: &[ErcDiagnostic],
        stale: bool,
        cx: &mut Context<Self>,
    ) {
        self.set_issues(erc_issues(diagnostics, |_| None), stale, cx);
    }

    /// Replaces the shown rows with a fresh check of the live document. A list equal to the
    /// shown one keeps each row's place in its target cycle.
    pub fn set_issues(&mut self, issues: Vec<ErcIssue>, stale: bool, cx: &mut Context<Self>) {
        let errors = issues
            .iter()
            .filter(|i| i.severity == ErcSeverity::Error)
            .count();
        let summary = ErcSummary::Fresh {
            errors,
            warnings: issues.len() - errors,
            stale,
        };
        if summary == self.summary && !self.pending && issues == self.issues {
            return;
        }
        self.summary = summary;
        self.pending = false;
        if issues != self.issues {
            self.cursors = vec![0; issues.len()];
            self.issues = issues;
            self.clamp_highlight();
        }
        cx.notify();
    }

    /// Updates the stale flag without discarding shown diagnostics (`SD11`, `SQ7`).
    pub fn set_stale(&mut self, stale: bool, cx: &mut Context<Self>) {
        let next = match self.summary {
            ErcSummary::NotRun { .. } => ErcSummary::NotRun { stale },
            ErcSummary::Fresh {
                errors, warnings, ..
            } => ErcSummary::Fresh {
                errors,
                warnings,
                stale,
            },
        };
        if next != self.summary {
            self.summary = next;
            cx.notify();
        }
    }

    /// Marks the shown rows as waiting for the debounced ERC of a newer edit (item 3: pending
    /// is told apart from a fresh clear check).
    pub fn set_pending(&mut self, pending: bool, cx: &mut Context<Self>) {
        if self.pending != pending {
            self.pending = pending;
            cx.notify();
        }
    }

    /// The part the next activation of issue row `row` jumps to, if it names one.
    pub fn next_target(&self, row: usize) -> Option<PartId> {
        let issue = self.issues.get(row)?;
        let cursor = *self.cursors.get(row)?;
        issue.parts.get(cursor % issue.parts.len().max(1)).copied()
    }

    pub fn summary(&self) -> &ErcSummary {
        &self.summary
    }

    pub fn issues(&self) -> &[ErcIssue] {
        &self.issues
    }

    pub fn is_pending(&self) -> bool {
        self.pending
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Focus handle at the [`tab_order::STATUS_ERC`] stop (`UINV12`), created on first render.
    pub fn focus_handle(&self) -> Option<&FocusHandle> {
        self.focus.as_ref()
    }

    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Opens the popover, or closes it when open. The popover becomes the key target; GPUI
    /// focus does not move (UQ14).
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.dismiss(cx);
        } else {
            self.open(window, cx);
        }
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            return;
        }
        self.open = true;
        self.highlight = None;
        self.pressed_row = None;
        if let Some(router) = KeyTargetRouter::for_window(window, cx) {
            let bar = cx.weak_entity();
            router.update(cx, |router, _| {
                router.open(
                    KeyTarget::Popover(ERC_POPOVER),
                    bar.clone(),
                    Rc::new(move |nav, _, cx| {
                        let _ = bar.update(cx, |bar, cx| bar.nav(nav, cx));
                    }),
                )
            });
            self.router = Some(router.downgrade());
        }
        cx.notify();
    }

    /// Closes the popover and returns the key target to where it was (normally the sheet).
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.highlight = None;
        self.pressed_row = None;
        if let Some(router) = self.router.take().and_then(|router| router.upgrade()) {
            router.update(cx, |router, _| {
                router.close(KeyTarget::Popover(ERC_POPOVER))
            });
        }
        cx.notify();
    }

    /// The rows the keyboard reaches: issues with a target, then the footer (UD2: rows with
    /// no action are skipped).
    fn nav_items(&self) -> Vec<NavItem> {
        self.issues
            .iter()
            .enumerate()
            .filter(|(_, issue)| !issue.parts.is_empty())
            .map(|(index, _)| NavItem::Issue(index))
            .chain(std::iter::once(NavItem::Footer))
            .collect()
    }

    fn clamp_highlight(&mut self) {
        let len = self.nav_items().len();
        if self.highlight.is_some_and(|h| h >= len) {
            self.highlight = Some(len - 1);
        }
    }

    /// A navigation key while the popover is the key target (UD3, UQ14).
    fn nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let items = self.nav_items();
        match nav {
            Nav::Cancel => self.dismiss(cx),
            Nav::Down | Nav::Next | Nav::Up | Nav::Prev => {
                let len = items.len();
                let forward = matches!(nav, Nav::Down | Nav::Next);
                let next = match self.highlight {
                    None if forward => 0,
                    None => len - 1,
                    Some(h) if forward => (h + 1) % len,
                    Some(h) => (h + len - 1) % len,
                };
                if self.highlight != Some(next) {
                    self.highlight = Some(next);
                    if let NavItem::Issue(row) = items[next] {
                        self.scroll.scroll_to_item(self.list_child_index(row));
                    }
                    cx.notify();
                }
            }
            Nav::Confirm => {
                if let Some(item) = self.highlight.and_then(|h| items.get(h).copied()) {
                    self.activate(item, cx);
                }
            }
            Nav::Left | Nav::Right => {}
        }
    }

    /// Activates a row: an issue jumps to its next part (cycling), the footer opens
    /// Results → Diagnostics.
    fn activate(&mut self, item: NavItem, cx: &mut Context<Self>) {
        match item {
            NavItem::Issue(row) => {
                if let Some(part) = self.next_target(row) {
                    let len = self.issues[row].parts.len();
                    self.cursors[row] = (self.cursors[row] + 1) % len;
                    cx.emit(ErcBarEvent::JumpTo(part));
                }
            }
            NavItem::Footer => {
                self.dismiss(cx);
                cx.emit(ErcBarEvent::OpenDiagnostics);
            }
        }
    }

    /// A press on the indicator: toggles, unless this press already closed the popover.
    fn press(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.suppress_press) {
            return;
        }
        self.toggle(window, cx);
    }

    fn close(&mut self, reason: PopoverCloseReason, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.dismiss(cx);
        if reason == PopoverCloseReason::ClickOutside {
            if self.bounds.get().contains(&window.mouse_position()) {
                // The indicator's own press handler runs next: it must not reopen.
                self.suppress_press = true;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::ZERO).await;
                    let _ = this.update(cx, |this, _| this.suppress_press = false);
                })
                .detach();
            } else {
                // Anywhere else the press only dismisses (UQ14).
                cx.stop_propagation();
            }
        }
    }

    /// The scroll child index of issue `row`: each severity group adds a label, and the
    /// warnings group a divider.
    fn list_child_index(&self, row: usize) -> usize {
        let errors = self
            .issues
            .iter()
            .filter(|i| i.severity == ErcSeverity::Error)
            .count();
        if row < errors {
            row + 1
        } else if errors > 0 {
            row + 3
        } else {
            row + 1
        }
    }

    fn dot_color(&self) -> Rgba {
        if self.summary.has_errors() {
            self.theme.mark_conflict
        } else if self.summary.has_warnings() {
            self.theme.status_warning
        } else {
            // A clear check keeps `text/secondary`: `accent/mint` on `bg/panel` is under 3:1 in
            // Gray (UD20, UINV11); the popover shows the green check instead.
            self.theme.text_secondary
        }
    }

    fn render_popover(&self, window: &Window, cx: &mut Context<Self>) -> Popover {
        let t = self.theme;
        let items = self.nav_items();
        let highlighted = self.highlight.and_then(|h| items.get(h).copied());
        let errors = self
            .issues
            .iter()
            .filter(|i| i.severity == ErcSeverity::Error)
            .count();
        let warnings = self.issues.len() - errors;
        let (status, status_color): (SharedString, Rgba) = if self.pending {
            ("Checking…".into(), t.text_secondary)
        } else {
            match self.summary {
                ErcSummary::NotRun { .. } => ("Not run".into(), t.text_secondary),
                _ if self.issues.is_empty() => {
                    if self.summary.is_clear() {
                        // `accent/mint` text is under 4.5:1 on `bg/card` in Gray (UINV11).
                        ("Clear".into(), t.text_secondary)
                    } else {
                        ("Clear · stale".into(), t.text_secondary)
                    }
                }
                _ => {
                    let n = self.issues.len();
                    let text = if n == 1 {
                        "1 issue".to_owned()
                    } else {
                        format!("{n} issues")
                    };
                    (text.into(), t.text_secondary)
                }
            }
        };

        let header = div()
            .id("erc-popover-header")
            .debug_selector(|| "erc-popover-header".to_owned())
            .flex_none()
            .h(px(ERC_POPOVER_BAR_HEIGHT))
            .px(px(16.0))
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(theme::color(t.rule))
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_size(px(13.0))
                    .text_color(theme::color(t.text_primary))
                    .child("Electrical rules check"),
            )
            .child(
                div()
                    .id("erc-popover-status")
                    .debug_selector(|| "erc-popover-status".to_owned())
                    .role(Role::Status)
                    .aria_label(status.clone())
                    .font_family("Inter")
                    .text_size(px(11.5))
                    .text_color(theme::color(status_color))
                    .child(status),
            );

        let viewport = f32::from(window.viewport_size().height);
        let list_max =
            (viewport - ERC_LIST_WINDOW_RESERVE).clamp(ERC_LIST_MIN_HEIGHT, ERC_LIST_MAX_HEIGHT);
        let mut list = div()
            .id("erc-issues-list")
            .debug_selector(|| "erc-issues-list".to_owned())
            .role(Role::List)
            .aria_label("Electrical issues")
            .flex()
            .flex_col()
            .flex_shrink(1.0)
            .min_h_0()
            .max_h(px(list_max))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .pb(px(6.0));
        if self.issues.is_empty() {
            list = list.child(self.render_empty_state());
        } else {
            for (label, severity, count) in [
                ("Errors", ErcSeverity::Error, errors),
                ("Warnings", ErcSeverity::Warning, warnings),
            ] {
                if count == 0 {
                    continue;
                }
                if severity == ErcSeverity::Warning && errors > 0 {
                    list = list.child(
                        div()
                            .mx(px(16.0))
                            .mt(px(4.0))
                            .h(px(1.0))
                            .flex_none()
                            .bg(theme::color(t.rule)),
                    );
                }
                list = list.child(
                    div()
                        .flex_none()
                        .px(px(16.0))
                        .pt(px(12.0))
                        .pb(px(6.0))
                        .font_family("Inter")
                        .text_size(px(11.5))
                        .text_color(theme::color(t.text_secondary))
                        .child(format!("{label} · {count}")),
                );
                for (row, issue) in self.issues.iter().enumerate() {
                    if issue.severity == severity {
                        let lit = highlighted == Some(NavItem::Issue(row));
                        list = list.child(self.render_row(row, issue, lit, cx));
                    }
                }
            }
        }

        let footer_lit = highlighted == Some(NavItem::Footer);
        let footer = self
            .pressable(
                div()
                    .id("erc-open-diagnostics")
                    .debug_selector(|| "erc-open-diagnostics".to_owned())
                    .role(Role::MenuItem)
                    .aria_label("Open Diagnostics"),
                NavItem::Footer,
                cx,
            )
            .flex_none()
            .h(px(ERC_POPOVER_BAR_HEIGHT + 1.0))
            .px(px(16.0))
            .flex()
            .items_center()
            .gap(px(13.0))
            .border_t_1()
            .border_color(theme::color(t.rule))
            .rounded_b(px(ERC_POPOVER_RADIUS - 1.0))
            .cursor_pointer()
            .when(footer_lit, |row| row.bg(theme::color(t.bg_raised)))
            .hover(|style| style.bg(theme::color(t.bg_raised)))
            .child(
                Icon::new("layout-bottombar")
                    .size(px(16.0))
                    .color(t.text_secondary),
            )
            .child(
                div()
                    .flex_1()
                    .font_family("Inter")
                    .text_size(px(12.5))
                    .text_color(theme::color(t.text_primary))
                    .child("Open Diagnostics"),
            )
            .child(
                Icon::new("arrow-up-right")
                    .size(px(14.0))
                    .color(t.text_secondary),
            );

        Popover::new("erc-popover")
            .aria_label("Electrical rules check")
            .role(Role::Dialog)
            .anchor(Anchor::BottomLeft)
            .offset(point(px(ERC_POPOVER_OFFSET.0), px(ERC_POPOVER_OFFSET.1)))
            .width(px(ERC_POPOVER_WIDTH))
            .radius(px(ERC_POPOVER_RADIUS))
            .padding(px(0.0))
            .on_close(cx.listener(|this, event: &PopoverCloseEvent, window, cx| {
                this.close(event.reason, window, cx);
            }))
            .child(header)
            .child(list)
            .child(footer)
    }

    fn render_empty_state(&self) -> AnyElement {
        let t = self.theme;
        let (icon, icon_color, title, detail): (&str, Rgba, &str, &str) = if self.pending {
            (
                "info-circle",
                t.text_secondary,
                "Checking the sheet…",
                "Results update shortly after the latest edit.",
            )
        } else {
            match self.summary {
                ErcSummary::NotRun { .. } => (
                    "info-circle",
                    t.text_secondary,
                    "Not checked yet",
                    "ERC runs shortly after the sheet changes.",
                ),
                _ if self.summary.is_clear() => (
                    "circle-check",
                    t.accent_mint,
                    "No errors or warnings",
                    "All electrical checks passed on this sheet.",
                ),
                _ => (
                    "info-circle",
                    t.text_secondary,
                    "No errors or warnings",
                    "Simulation results are stale; run again to refresh them.",
                ),
            }
        };
        div()
            .id("erc-empty-state")
            .debug_selector(|| "erc-empty-state".to_owned())
            .role(Role::Status)
            .aria_label(format!("{title}. {detail}"))
            .flex_none()
            .mt(px(6.0))
            .mx(px(6.0))
            .h(px(ERC_ROW_HEIGHT + 12.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(13.0))
            .child(Icon::new(icon).size(px(18.0)).color(icon_color))
            .child(two_lines(t, title.into(), detail.into()))
            .into_any_element()
    }

    fn render_row(
        &self,
        row: usize,
        issue: &ErcIssue,
        lit: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let navigable = !issue.parts.is_empty();
        let (icon, icon_color) = match issue.severity {
            ErcSeverity::Error => ("circle-x", t.mark_conflict),
            _ => ("alert-triangle", t.status_warning),
        };
        let id = SharedString::from(format!("erc-issue-{row}"));
        let selector = id.to_string();
        let base = div()
            .id(id)
            .debug_selector(move || selector)
            .role(if navigable {
                Role::MenuItem
            } else {
                Role::ListItem
            })
            .aria_label(issue.title.clone())
            .aria_description(issue.message.clone());
        let base = if navigable {
            self.pressable(base, NavItem::Issue(row), cx)
                .cursor_pointer()
                .hover(|style| style.bg(theme::color(t.bg_raised)))
        } else {
            base
        };
        base.flex_none()
            .mx(px(6.0))
            .h(px(ERC_ROW_HEIGHT))
            .pl(px(10.0))
            .pr(px(12.0))
            .rounded(px(7.0))
            .flex()
            .items_center()
            .gap(px(13.0))
            // The border is always drawn so a highlight never shifts the row (as the picker).
            .border_1()
            .border_color(theme::color(if lit { t.focus_ring } else { t.bg_card }))
            .when(lit, |row| row.bg(theme::color(t.bg_raised)))
            .child(Icon::new(icon).size(px(17.0)).color(icon_color))
            .child(two_lines(t, issue.title.clone(), issue.hint.clone()).flex_1())
            .when(navigable, |row| {
                row.child(
                    Icon::new("chevron-right")
                        .size(px(14.0))
                        .color(t.text_secondary),
                )
            })
            .into_any_element()
    }

    /// Mouse-down/up activation of a popover row without `on_click` (UG16) and without moving
    /// focus (UG15).
    fn pressable(
        &self,
        element: gpui::Stateful<gpui::Div>,
        item: NavItem,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        no_pointer_focus(element)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.pressed_row = Some(item);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if this.pressed_row.take() == Some(item) {
                        this.activate(item, cx);
                    }
                }),
            )
    }
}

/// A title over a one-line hint, both truncated (the two-line row of dropdown E).
fn two_lines(t: &Theme, title: SharedString, detail: SharedString) -> gpui::Div {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .child(
            div()
                .truncate()
                .font_family("Inter")
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_size(px(13.0))
                .text_color(theme::color(t.text_primary))
                .child(title),
        )
        .child(
            div()
                .truncate()
                .font_family("Inter")
                .text_size(px(11.5))
                .text_color(theme::color(t.text_secondary))
                .child(detail),
        )
}

impl Render for ErcBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let t = self.theme;
        let focus = self
            .focus
            .get_or_insert_with(|| {
                cx.focus_handle()
                    .tab_index(tab_order::STATUS_ERC)
                    .tab_stop(true)
            })
            .clone();
        let focus_visible = focus.is_focused(window) && window.last_input_was_keyboard();
        let label = self.summary.label();
        let bounds = self.bounds.clone();
        let pill = no_pointer_focus(div().id("status-erc"))
            .debug_selector(|| "status-erc".to_owned())
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(self.open)
            .track_focus(&focus)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .h(px(ERC_PILL_HEIGHT))
            .pl(px(10.0))
            .pr(px(8.0))
            .rounded(px(ERC_PILL_RADIUS))
            .cursor_pointer()
            .when(self.open, |pill| pill.bg(theme::color(t.bg_raised)))
            .hover(|style| style.bg(theme::color(t.bg_raised)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.press(window, cx);
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if (key == "enter" || key == "space")
                    && !event.is_held
                    && !event.keystroke.modifiers.modified()
                    && !this.open
                {
                    cx.stop_propagation();
                    this.open(window, cx);
                }
            }))
            .child(
                canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded_full()
                    .bg(theme::color(self.dot_color())),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(12.0))
                    .text_color(theme::color(if self.open {
                        t.text_primary
                    } else {
                        t.text_secondary
                    }))
                    .child(label),
            )
            .child(
                Icon::new("chevron-up")
                    .size(px(14.0))
                    .color(t.text_secondary),
            )
            .when(focus_visible, |pill| {
                pill.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .rounded(px(ERC_PILL_RADIUS))
                        .border_2()
                        .border_color(theme::color(t.focus_ring)),
                )
            });
        div()
            .relative()
            .flex_none()
            .child(pill)
            .when(self.open, |wrapper| {
                wrapper.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .child(self.render_popover(window, cx)),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::cell::RefCell;

    fn diag(
        code: ErcCode,
        severity: ErcSeverity,
        parts: &[u32],
        hint: Option<&str>,
    ) -> ErcDiagnostic {
        ErcDiagnostic {
            code,
            severity,
            message: format!("{code} message"),
            parts: parts.iter().map(|&p| PartId(p)).collect(),
            pin: None,
            nets: Vec::new(),
            probe: None,
            requested_net: None,
            hint: hint.map(str::to_owned),
        }
    }

    /// Item 3: errors before warnings, titles name the first part, the hint falls back to the
    /// message, and info diagnostics stay in Results → Diagnostics.
    #[test]
    fn issues_put_errors_first_with_titles_and_hints() {
        let diagnostics = vec![
            diag(ErcCode::Erc008, ErcSeverity::Warning, &[3], None),
            diag(
                ErcCode::Erc001,
                ErcSeverity::Error,
                &[],
                Some("Place a Ground symbol."),
            ),
            diag(
                ErcCode::Erc002,
                ErcSeverity::Error,
                &[1, 2],
                Some("Rename one."),
            ),
            diag(ErcCode::Erc006, ErcSeverity::Info, &[4], None),
        ];
        let issues = erc_issues(&diagnostics, |part| {
            (part == PartId(1)).then(|| Arc::from("R4"))
        });
        let rows: Vec<(&str, &str)> = issues
            .iter()
            .map(|i| (i.title.as_ref(), i.hint.as_ref()))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("Missing reference ground", "Place a Ground symbol."),
                ("Duplicate designator · R4", "Rename one."),
                ("Supply pins not connected", "ERC008 message"),
            ]
        );
    }

    #[gpui::test]
    fn summary_labels_and_row_jump_cycle(cx: &mut TestAppContext) {
        let bar = cx.new(|_| ErcBar::new(&omnia_theme::GRAPHITE));
        let events: Rc<RefCell<Vec<ErcBarEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let events_sub = events.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&bar, move |_, event: &ErcBarEvent, _| {
                events_sub.borrow_mut().push(event.clone());
            })
        });

        cx.update(|cx| {
            assert_eq!(bar.read(cx).summary(), &ErcSummary::NotRun { stale: false });
            assert_eq!(bar.read(cx).summary().label().as_ref(), "ERC not run");
        });

        let diagnostics = vec![
            diag(ErcCode::Erc009, ErcSeverity::Error, &[1, 2], None),
            diag(ErcCode::Erc008, ErcSeverity::Warning, &[3], None),
            diag(ErcCode::Erc001, ErcSeverity::Error, &[], None),
        ];

        cx.update(|cx| {
            bar.update(cx, |b, cx| b.set_diagnostics(&diagnostics, false, cx));
            assert_eq!(
                bar.read(cx).summary().label().as_ref(),
                "ERC 2 err · 1 warn"
            );
            bar.update(cx, |b, cx| b.set_stale(true, cx));
            assert_eq!(
                bar.read(cx).summary().label().as_ref(),
                "ERC 2 err · 1 warn · stale"
            );
            // Rows: [ERC009 (1, 2), ERC001 (sheet-wide), ERC008 (3)]. The sheet-wide row is
            // not reachable from the keyboard.
            assert_eq!(
                bar.read(cx).nav_items(),
                vec![NavItem::Issue(0), NavItem::Issue(2), NavItem::Footer]
            );
            bar.update(cx, |b, cx| {
                b.activate(NavItem::Issue(0), cx);
                b.activate(NavItem::Issue(0), cx);
                b.activate(NavItem::Issue(0), cx);
                b.activate(NavItem::Issue(1), cx);
                b.activate(NavItem::Issue(2), cx);
                b.activate(NavItem::Footer, cx);
            });
        });

        assert_eq!(
            *events.borrow(),
            vec![
                ErcBarEvent::JumpTo(PartId(1)),
                ErcBarEvent::JumpTo(PartId(2)),
                ErcBarEvent::JumpTo(PartId(1)),
                ErcBarEvent::JumpTo(PartId(3)),
                ErcBarEvent::OpenDiagnostics,
            ]
        );

        // Re-applying identical diagnostics keeps each row's place in its cycle.
        cx.update(|cx| {
            assert_eq!(bar.read(cx).next_target(0), Some(PartId(2)));
            bar.update(cx, |b, cx| b.set_diagnostics(&diagnostics, true, cx));
            assert_eq!(bar.read(cx).next_target(0), Some(PartId(2)));
        });

        // Pending is told apart from a fresh clear check.
        cx.update(|cx| {
            bar.update(cx, |b, cx| b.set_diagnostics(&[], false, cx));
            assert!(bar.read(cx).summary().is_clear());
            bar.update(cx, |b, cx| b.set_pending(true, cx));
            assert!(bar.read(cx).is_pending());
            assert_eq!(
                bar.read(cx).dot_color(),
                omnia_theme::GRAPHITE.text_secondary
            );
            bar.update(cx, |b, cx| b.set_diagnostics(&[], false, cx));
            assert!(!bar.read(cx).is_pending());
            assert!(bar.read(cx).summary().is_clear());
        });
    }
}
