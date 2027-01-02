//! The Agent dock (UD25, UK18; mcp-plan.md 11.6.7): which agents are attached, what they did, and
//! how to connect one.
//!
//! [`AgentPanel`] is the Agent [`super::StubPanel`]'s content. It draws a copy of what
//! [`AgentHost`] reports and keeps no agent state of its own: [`AgentPanel::refresh`] reads the
//! host again after the current update, and the panel repaints only when something it shows
//! changed (UINV19). A closed dock is never refreshed. Times are clock times and nothing here runs
//! a timer, so an idle agent costs nothing (UINV9).
//!
//! Names come from clients and documents. They are drawn as plain text and never decide anything
//! (AD14). Only the rows in view are built, plus each row that offers Undo, so Tab reaches it.
//!
//! Disconnect and Undo ignore the second click of a double-click: the first may have moved
//! another session or edit under the pointer.

use super::{
    Panel,
    reveal::Reveal,
    toolbox::{focus_ring, header_button, panel_header},
};
use crate::{
    actions::ToggleAgent,
    agent_activity::{ActivityEntry, ActivityOutcome, SessionView},
    agent_host::AgentHost,
    chrome::tab_order,
    fonts, keymap,
    theme::{self, ThemeObserver},
    toast::ToastKind,
    widgets::{
        Icon,
        button::{ClickHandler, IconButton, activation},
    },
    workspace::Workspace,
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, ElementId, Entity, FocusHandle, FontWeight,
    IntoElement, Render, Role, SharedString, Toggled, WeakEntity, Window, canvas, div, prelude::*,
    px,
};
use omnia_agent::SessionId;
use omnia_theme::Theme;
use std::{
    cell::Cell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
};

/// Height of the Disconnect and Undo buttons (UK18).
pub const AGENT_BUTTON_HEIGHT: f32 = 22.0;
/// Corner radius of the dock's buttons and its command box (UK18).
pub const AGENT_BUTTON_RADIUS: f32 = 7.0;
/// Width of an Activity row's time column (UK18).
pub const ACTIVITY_TIME_WIDTH: f32 = 36.0;
/// Height of an Activity row: 6 above and below a 17 px and a 16 px line (chosen: the mockup's).
pub const ACTIVITY_ROW_HEIGHT: f32 = 45.0;
/// How far outside the view rows are built, so a fast scroll does not show a gap.
const ROW_MARGIN: f32 = 200.0;
/// Side padding of everything under the header (chosen: the mockup's).
const INSET: f32 = 12.0;
/// The box of the auto-approve checkbox (UK15's look, at the mockup's size).
const CHECKBOX_SIZE: f32 = 14.0;

/// Tab order inside the dock. Everything after the close button shares one index, which GPUI
/// orders as drawn.
const CLOSE_TAB_INDEX: isize = 0;
const BODY_TAB_INDEX: isize = 1;

/// One Activity row, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    id: u64,
    time: SharedString,
    label: SharedString,
    detail: SharedString,
    undone: bool,
    /// The document's next Undo undoes exactly this entry.
    offers_undo: bool,
}

impl Row {
    fn new(entry: &ActivityEntry, offers_undo: bool) -> Self {
        Self {
            id: entry.id,
            time: entry.time.to_string().into(),
            label: entry.label.clone(),
            detail: detail(entry).into(),
            undone: entry.undone(),
            offers_undo,
        }
    }
}

/// An entry's second line: how it ended, then where. Connecting and the like name no design, so
/// they say what kind of client it was.
fn detail(entry: &ActivityEntry) -> String {
    let mut parts = Vec::new();
    if entry.undone() {
        parts.push("Undone".to_owned());
    }
    if entry.outcome != ActivityOutcome::Done {
        parts.push(entry.outcome.to_string());
    }
    if entry.no_change {
        parts.push("No change".to_owned());
    }
    if entry.count > 1 {
        parts.push(format!("{} times", entry.count));
    }
    match (&entry.design, entry.client) {
        (Some(design), _) => parts.push(design.to_string()),
        (None, Some(client)) => parts.push(client.label().to_owned()),
        (None, None) => {}
    }
    parts.join(" \u{b7} ")
}

/// What the dock shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Shown {
    sessions: Vec<SessionView>,
    rows: Vec<Row>,
}

impl Shown {
    fn read(host: &AgentHost, cx: &App) -> Self {
        Self {
            sessions: host.session_views(),
            rows: host
                .activity()
                .map(|entry| Row::new(entry, host.activity_undo_target(entry.id, cx).is_some()))
                .collect(),
        }
    }
}

/// The stops of one session's block.
struct SessionFocus {
    disconnect: FocusHandle,
    auto_approve: FocusHandle,
}

/// The Agent dock's content (UD25).
pub struct AgentPanel {
    host: Option<WeakEntity<AgentHost>>,
    workspace: WeakEntity<Workspace>,
    shown: Shown,
    /// A refresh is already due, so a burst of changes reads the host once.
    refresh_due: bool,
    /// The running app's executable; the `omnia` command sits beside it.
    app_exe: Option<PathBuf>,
    /// The command an MCP client runs to attach, or `None` if `omnia` is not beside the app.
    command: Option<SharedString>,
    copied: bool,
    close_focus: FocusHandle,
    copy_focus: FocusHandle,
    session_focus: BTreeMap<SessionId, SessionFocus>,
    undo_focus: BTreeMap<u64, FocusHandle>,
    /// The dock's stop that last had focus. If it is gone when focus is on it, at once or when a
    /// dialog that covered it gives focus back, the close button takes over.
    last_focus: Option<FocusHandle>,
    reveal: Reveal<FocusHandle>,
    /// The laid-out height of everything above the Activity rows.
    rows_top: Rc<Cell<f32>>,
    rows_built: usize,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl AgentPanel {
    pub fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            host: None,
            workspace,
            shown: Shown::default(),
            refresh_due: false,
            app_exe: std::env::current_exe().ok(),
            command: None,
            copied: false,
            close_focus: cx.focus_handle().tab_index(CLOSE_TAB_INDEX).tab_stop(true),
            copy_focus: body_stop(cx),
            session_focus: BTreeMap::new(),
            undo_focus: BTreeMap::new(),
            last_focus: None,
            reveal: Reveal::new(),
            rows_top: Rc::new(Cell::new(0.0)),
            rows_built: 0,
            renders: 0,
            theme_observer: ThemeObserver::default(),
        }
    }

    /// The host to show. It may be mid-update, so nothing is read from it here.
    pub(crate) fn set_host(&mut self, host: WeakEntity<AgentHost>) {
        self.host = Some(host);
    }

    /// The dock was just opened: looks for the `omnia` command again.
    pub(crate) fn opened(&mut self, cx: &mut Context<Self>) {
        self.command = self
            .app_exe
            .as_deref()
            .and_then(setup_command)
            .map(SharedString::from);
        self.copied = false;
        cx.notify();
    }

    /// Reads the host again once the current update is over, because reading it also reads the
    /// workspace, which is often what is being updated. Repaints only on a change (UINV19).
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refresh_due {
            return;
        }
        self.refresh_due = true;
        let panel = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = panel.update(cx, |panel, cx| {
                panel.refresh_due = false;
                let host = panel.host.as_ref().and_then(WeakEntity::upgrade);
                let shown = host.map_or_else(Shown::default, |host| Shown::read(host.read(cx), cx));
                panel.show(shown, cx);
            });
        });
    }

    fn show(&mut self, shown: Shown, cx: &mut Context<Self>) {
        if shown == self.shown {
            return;
        }
        let sessions = &shown.sessions;
        self.session_focus
            .retain(|session, _| sessions.iter().any(|view| view.session == *session));
        for view in sessions {
            self.session_focus
                .entry(view.session)
                .or_insert_with(|| SessionFocus {
                    disconnect: body_stop(cx),
                    auto_approve: body_stop(cx),
                });
        }
        if self.shown.sessions.is_empty() && !sessions.is_empty() {
            self.copied = false;
        }
        let mut old = std::mem::take(&mut self.undo_focus);
        for row in shown.rows.iter().filter(|row| row.offers_undo) {
            let focus = old.remove(&row.id).unwrap_or_else(|| body_stop(cx));
            self.undo_focus.insert(row.id, focus);
        }
        self.shown = shown;
        cx.notify();
    }

    /// The focus handle of the header's close button (a UINV12 stop).
    pub fn close_focus(&self) -> &FocusHandle {
        &self.close_focus
    }

    /// The focus handle of the setup command's copy button (a UINV12 stop with no agent).
    pub fn copy_focus(&self) -> &FocusHandle {
        &self.copy_focus
    }

    /// The command the setup text shows.
    pub fn command(&self) -> Option<&SharedString> {
        self.command.as_ref()
    }

    /// Looks for `omnia` beside `exe` instead of beside the running app.
    #[doc(hidden)]
    pub fn set_app_exe(&mut self, exe: PathBuf) {
        self.app_exe = Some(exe);
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Whether GPUI focus is anywhere in the dock.
    pub fn holds_focus(&self, window: &Window) -> bool {
        self.stops()
            .chain(&self.last_focus)
            .any(|focus| focus.is_focused(window))
    }

    /// The stops now in the dock.
    fn stops(&self) -> impl Iterator<Item = &FocusHandle> {
        let copy = self.shown.sessions.is_empty() && self.command.is_some();
        std::iter::once(&self.close_focus)
            .chain(copy.then_some(&self.copy_focus))
            .chain(
                self.session_focus
                    .values()
                    .flat_map(|focus| [&focus.disconnect, &focus.auto_approve]),
            )
            .chain(self.undo_focus.values())
    }

    /// A handler that runs `f` on the host after the event, when the window can be updated again:
    /// the host may open or close a dialog in it.
    fn on_host(
        &self,
        f: impl Fn(&mut AgentHost, &mut Context<AgentHost>) + Clone + 'static,
    ) -> ClickHandler {
        let host = self.host.clone();
        Rc::new(move |event, _, cx| {
            let Some(host) = host.clone().filter(|_| event.click_count() <= 1) else {
                return;
            };
            let f = f.clone();
            cx.defer(move |cx| {
                let _ = host.update(cx, f);
            });
        })
    }

    /// `row`, scrolled into view when `control` takes focus.
    fn revealed(&self, row: AnyElement, control: &FocusHandle, cx: &Context<Self>) -> gpui::Div {
        let control = control.clone();
        self.reveal.row(row, cx.entity_id(), move |window| {
            control.is_focused(window).then(|| control.clone())
        })
    }

    fn render_header(&self, active: &'static Theme) -> impl IntoElement {
        panel_header("agent-header", "Agent", active).child(
            header_button("agent-close", "x", &self.close_focus)
                .aria_label("Close Agent")
                .tooltip_with_shortcut(
                    "Close",
                    keymap::shortcut_label(Panel::Agent.action_id()).map(SharedString::from),
                )
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleAgent), cx)),
        )
    }

    /// How to connect an agent (UD25).
    fn render_setup(&self, active: &'static Theme, cx: &mut Context<Self>) -> AnyElement {
        let body = |text: &'static str| {
            div()
                .font_family(fonts::UI)
                .text_size(px(12.0))
                .line_height(px(17.0))
                .text_color(theme::color(active.text_secondary))
                .child(text)
        };
        let column = div()
            .id("agent-setup")
            .debug_selector(|| "agent-setup".to_owned())
            .flex_none()
            .p(px(INSET))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.5))
                    .text_color(theme::color(active.text_primary))
                    .child("No agent connected"),
            );
        let Some(command) = self.command.clone() else {
            return column
                .child(body(
                    "Omnia's command-line program was not found beside the app, so an agent \
                     cannot be connected. Reinstalling Omnia puts it back.",
                ))
                .into_any_element();
        };
        let (icon, label) = if self.copied {
            ("check", "Copied")
        } else {
            ("copy", "Copy command")
        };
        let copy = IconButton::new("agent-copy", icon)
            .size(px(24.0))
            .radius(px(6.0))
            .icon_size(px(14.0))
            .focus_handle(&self.copy_focus)
            .aria_label(label)
            .tooltip(label)
            .on_click(cx.listener(|panel, _, _, cx| {
                if let Some(command) = &panel.command {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.to_string()));
                    panel.copied = true;
                    cx.notify();
                }
            }));
        let boxed = div()
            .flex_none()
            .min_h(px(32.0))
            .pl(px(10.0))
            .pr(px(4.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .rounded(px(AGENT_BUTTON_RADIUS))
            .border_1()
            .border_color(theme::color(active.rule))
            .bg(theme::color(active.bg_card))
            .child(
                // The path is shown whole, so it wraps.
                div()
                    .debug_selector(|| "agent-command".to_owned())
                    .flex_1()
                    .min_w_0()
                    .py(px(7.0))
                    .font_family(fonts::MONO)
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .text_color(theme::color(active.text_primary))
                    .child(command),
            )
            .child(copy);
        column
            .child(body(
                "Add this command to your agent as an MCP server, then start the agent while \
                 Omnia is open.",
            ))
            .child(self.revealed(boxed.into_any_element(), &self.copy_focus, cx))
            .child(body(
                "It can read your open designs. Every edit waits for your approval.",
            ))
            .into_any_element()
    }

    /// One attached session: name, state, Disconnect and its auto-approve checkbox.
    fn render_session(
        &self,
        view: &SessionView,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let session = view.session;
        let n = session.as_u64();
        let focus = &self.session_focus[&session];
        let title = view.title();
        let disconnect = SmallButton {
            id: format!("agent-disconnect-{n}").into(),
            text: "Disconnect",
            label: format!("Disconnect {title}").into(),
            focus: &focus.disconnect,
            handler: self.on_host(move |host, cx| {
                host.disconnect_session(session, cx);
            }),
        }
        .render(active, window, cx);
        let state = match view.waiting {
            0 | 1 => SharedString::from(view.state.label()),
            n => format!("{} ({n})", view.state.label()).into(),
        };
        let head = div()
            .flex_none()
            .px(px(INSET))
            .pt(px(10.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .debug_selector(move || format!("agent-name-{n}"))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(fonts::UI)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(12.5))
                            .text_color(theme::color(active.text_primary))
                            .child(title.clone()),
                    )
                    .child(disconnect),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("agent-state-{n}").into()))
                    .debug_selector(move || format!("agent-state-{n}"))
                    // Says what the session waits for without taking focus (UD25). GPUI's elements
                    // have no live-region setter, so a reader may not announce a change.
                    .role(Role::Status)
                    .aria_label(state.clone())
                    .truncate()
                    .font_family(fonts::UI)
                    .text_size(px(12.0))
                    .line_height(px(17.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(state),
            );
        let checkbox = self.render_auto_approve(view, &focus.auto_approve, active, window, cx);
        div()
            .id(ElementId::Name(format!("agent-session-{n}").into()))
            .debug_selector(move || format!("agent-session-{n}"))
            .role(Role::Group)
            .aria_label(title)
            .flex_none()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(theme::color(active.rule))
            .child(self.revealed(head.into_any_element(), &focus.disconnect, cx))
            .child(self.revealed(checkbox, &focus.auto_approve, cx))
            .into_any_element()
    }

    /// The session's "Approve undoable edits for this session" (AQ7), which can also be turned
    /// off here.
    fn render_auto_approve(
        &self,
        view: &SessionView,
        focus: &FocusHandle,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        const LABEL: &str = "Approve undoable edits for this session";
        let (session, on) = (view.session, view.auto_approve);
        let id: SharedString = format!("agent-auto-approve-{}", session.as_u64()).into();
        let hint = match (on, view.waiting) {
            (false, _) => "Off. Every edit asks first.",
            (true, 0) => "On. Clear this to be asked again.",
            (true, _) => "Starts with the next edit.",
        };
        let ring = focus.is_focused(window) && window.last_input_was_keyboard();
        let tick = div()
            .flex_none()
            .mt(px(1.0))
            .size(px(CHECKBOX_SIZE))
            .rounded(px(4.0))
            .border_1()
            .flex()
            .items_center()
            .justify_center()
            .map(|tick| {
                if on {
                    tick.bg(theme::color(active.text_primary))
                        .border_color(theme::color(active.text_primary))
                        .child(
                            Icon::new("check")
                                .size(px(10.0))
                                .color(active.button_on_primary),
                        )
                } else {
                    tick.bg(theme::color(active.bg_inset))
                        .border_color(theme::color(active.rule))
                }
            });
        let selector = id.clone();
        let row = div()
            .id(id.clone())
            .debug_selector(move || selector.to_string())
            .track_focus(focus)
            .role(Role::CheckBox)
            .aria_label(LABEL)
            .aria_description(hint)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .relative()
            .px(px(INSET))
            .py(px(10.0))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.0))
            .cursor_pointer()
            .child(tick)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(fonts::UI)
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(17.0))
                            .text_color(theme::color(active.text_primary))
                            .child(LABEL),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .text_color(theme::color(active.text_secondary))
                            .child(hint),
                    ),
            )
            .when(ring, |row| {
                row.child(focus_ring(AGENT_BUTTON_RADIUS, active))
            });
        let handler = self.on_host(move |host, cx| {
            host.set_session_tier1_auto_approve(session, !on, cx);
        });
        activation(row, &id.into(), Some(handler), window, cx).into_any_element()
    }

    fn render_row(
        &self,
        row: &Row,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = row.id;
        let ink = theme::color(if row.undone {
            active.text_secondary
        } else {
            active.text_primary
        });
        let quiet = theme::color(active.text_secondary);
        let line = div()
            .id(ElementId::Name(format!("agent-entry-{id}").into()))
            .debug_selector(move || format!("agent-entry-{id}"))
            .role(Role::ListItem)
            .aria_label(format!("{} {}, {}", row.time, row.label, row.detail))
            .flex_none()
            .h(px(ACTIVITY_ROW_HEIGHT))
            .pl(px(INSET))
            .pr(px(10.0))
            .py(px(6.0))
            .flex()
            .flex_row()
            .gap(px(8.0))
            .child(
                div()
                    .flex_none()
                    .w(px(ACTIVITY_TIME_WIDTH))
                    .font_family(fonts::MONO)
                    .text_size(px(11.0))
                    .line_height(px(17.0))
                    .text_color(quiet)
                    .child(row.time.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(fonts::UI)
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .line_height(px(17.0))
                            .text_color(ink)
                            .child(row.label.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .text_color(quiet)
                            .child(row.detail.clone()),
                    ),
            );
        let Some(focus) = self.undo_focus.get(&id) else {
            return line.into_any_element();
        };
        let (host, workspace) = (self.host.clone(), self.workspace.clone());
        let handler: ClickHandler = Rc::new(move |event, window, cx| {
            if let (Some(host), Some(workspace)) = (
                host.as_ref().and_then(WeakEntity::upgrade),
                workspace.upgrade(),
            ) && event.click_count() <= 1
            {
                undo_entry(&host, &workspace, id, window, cx);
            }
        });
        let undo = SmallButton {
            id: format!("agent-undo-{id}").into(),
            text: "Undo",
            label: format!("Undo: {}", row.label).into(),
            focus,
            handler,
        }
        .render(active, window, cx);
        self.revealed(
            line.child(div().flex_none().flex().items_center().child(undo))
                .into_any_element(),
            focus,
            cx,
        )
        .into_any_element()
    }

    /// The rows in view and those that offer Undo, with gaps for the rest.
    fn render_rows(
        &mut self,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let len = self.shown.rows.len();
        let height = f32::from(window.viewport_size().height);
        // A list that just got shorter is scrolled back only after this frame is built.
        let end = (self.rows_top.get() + len as f32 * ACTIVITY_ROW_HEIGHT - height).max(0.0);
        let top = (-f32::from(self.reveal.offset())).min(end) - self.rows_top.get();
        let in_view = |n: usize| {
            let y = n as f32 * ACTIVITY_ROW_HEIGHT;
            y + ACTIVITY_ROW_HEIGHT >= top - ROW_MARGIN && y <= top + height + ROW_MARGIN
        };
        let mut out = Vec::new();
        let mut skipped = 0;
        self.rows_built = 0;
        for (n, row) in self.shown.rows.iter().enumerate() {
            if !in_view(n) && !row.offers_undo {
                skipped += 1;
                continue;
            }
            out.extend(gap(std::mem::take(&mut skipped)));
            out.push(self.render_row(row, active, window, cx));
            self.rows_built += 1;
        }
        out.extend(gap(skipped));
        out
    }
}

/// The space `rows` rows that are not built would take.
fn gap(rows: usize) -> Option<AnyElement> {
    (rows > 0).then(|| {
        div()
            .flex_none()
            .h(px(rows as f32 * ACTIVITY_ROW_HEIGHT))
            .into_any_element()
    })
}

fn body_stop(cx: &App) -> FocusHandle {
    cx.focus_handle().tab_index(BODY_TAB_INDEX).tab_stop(true)
}

/// An outlined 22 px text button (UK18).
struct SmallButton<'a> {
    id: SharedString,
    text: &'static str,
    /// What assistive technology reads: the text and what it acts on.
    label: SharedString,
    focus: &'a FocusHandle,
    handler: ClickHandler,
}

impl SmallButton<'_> {
    fn render(self, active: &'static Theme, window: &mut Window, cx: &mut App) -> AnyElement {
        let ring = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let selector = self.id.clone();
        let button = div()
            .id(self.id.clone())
            .debug_selector(move || selector.to_string())
            .track_focus(self.focus)
            .role(Role::Button)
            .aria_label(self.label)
            .relative()
            .flex_none()
            .h(px(AGENT_BUTTON_HEIGHT))
            .px(px(8.0))
            .flex()
            .items_center()
            .rounded(px(AGENT_BUTTON_RADIUS))
            .border_1()
            .border_color(theme::color(active.rule))
            .hover(|style| style.bg(theme::color(active.bg_raised)))
            .cursor_pointer()
            .font_family(fonts::UI)
            .font_weight(FontWeight::MEDIUM)
            .text_size(px(11.5))
            .text_color(theme::color(active.text_primary))
            .child(self.text)
            .when(ring, |button| {
                button.child(focus_ring(AGENT_BUTTON_RADIUS, active))
            });
        activation(button, &self.id.into(), Some(self.handler), window, cx).into_any_element()
    }
}

/// Undoes log entry `id` as the person's own Undo (mcp-plan.md 11.6.7). It shows the design's tab
/// first and then checks the entry again, so nothing done by showing the tab can make this undo
/// another edit. If the design moved on, it only says so.
fn undo_entry(
    host: &Entity<AgentHost>,
    workspace: &Entity<Workspace>,
    id: u64,
    window: &mut Window,
    cx: &mut App,
) {
    let target = host.read(cx).activity_undo_target(id, cx);
    if let Some(document) = &target {
        workspace.update(cx, |ws, cx| {
            if let Some(index) = ws.documents().iter().position(|open| open == document) {
                ws.activate(index, window, cx);
            }
        });
        if host.read(cx).activity_undo_target(id, cx) == target {
            workspace.update(cx, |ws, cx| ws.undo(window, cx));
            if host.read(cx).activity_undo_target(id, cx).is_none() {
                return;
            }
        }
    }
    workspace.update(cx, |ws, cx| {
        ws.push_toast(
            ToastKind::Warning,
            "Nothing was undone",
            Some("The design changed after this edit.".into()),
            cx,
        );
    });
}

/// The command that runs the `omnia` beside `app_exe` as an MCP server attached to this app, or
/// `None` if there is none. The full path names the `omnia` shipped with this app, and works where
/// no package put one on the PATH (UD25).
fn setup_command(app_exe: &Path) -> Option<String> {
    let program = app_exe.with_file_name(format!("omnia{}", std::env::consts::EXE_SUFFIX));
    if !program.is_file() {
        return None;
    }
    Some(format!("{} mcp --attach", quoted(program.to_str()?)))
}

/// `path` for the platform's shell, quoted only if it needs it.
fn quoted(path: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/._-+:@".contains(c);
    if cfg!(windows) {
        // A Windows path cannot hold a double quote.
        if path.chars().all(|c| plain(c) || c == '\\') {
            path.to_owned()
        } else {
            format!("\"{path}\"")
        }
    } else if path.chars().all(plain) {
        path.to_owned()
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

impl Render for AgentPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        // A control that left with its session or edit must not take the keyboard with it. Focus
        // moves while this frame is built: `Window::focus` outside a frame redraws every view, the
        // sheet included (UINV19).
        let left = self
            .last_focus
            .take_if(|last| last.is_focused(window))
            .filter(|last| self.stops().all(|stop| stop != last));
        if left.is_some() {
            window.focus(&self.close_focus, cx);
        }
        let focused = self.stops().find(|stop| stop.is_focused(window)).cloned();
        if focused.is_some() {
            self.last_focus = focused;
        }
        if !self.holds_focus(window) || self.close_focus.is_focused(window) {
            self.reveal.reset();
        }
        let blocks: Vec<AnyElement> = if self.shown.sessions.is_empty() {
            vec![self.render_setup(active, cx)]
        } else {
            self.shown
                .sessions
                .iter()
                .map(|view| self.render_session(view, active, window, cx))
                .collect()
        };
        let rows = self.render_rows(active, window, cx);
        let (rows_top, view) = (self.rows_top.clone(), cx.entity_id());
        let above = div()
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .children(blocks)
            .when(!rows.is_empty(), |above| {
                above.child(
                    div()
                        .px(px(INSET))
                        .pt(px(11.0))
                        .pb(px(3.0))
                        .font_family(fonts::UI)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.0))
                        .text_color(theme::color(active.text_primary))
                        .child("Activity"),
                )
            })
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let height = f32::from(bounds.size.height);
                        // The rows were chosen for the old height: choose again next frame.
                        if (rows_top.replace(height) - height).abs() >= 1.0 {
                            cx.defer(move |cx| cx.notify(view));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        div()
            .tab_group()
            .tab_index(tab_order::AGENT_BASE)
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_header(active))
            .child(
                self.reveal
                    .area("agent-body")
                    .debug_selector(|| "agent-body".to_owned())
                    .child(above)
                    .child(
                        div()
                            .id("agent-activity")
                            .debug_selector(|| "agent-activity".to_owned())
                            .role(Role::List)
                            .aria_label("Activity")
                            .flex_none()
                            .flex()
                            .flex_col()
                            .children(rows),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent_activity::ClientKind,
        agent_host::AgentHostEvent,
        approval::app_policy,
        panels::{AGENT_SHEET_MIN_WIDTH, AGENT_WIDTH},
        shell::test_support::{H, bounds, click_on, keys, move_to, open, to_mouse},
    };
    use gpui::{Modifiers, Pixels, Point, TestAppContext, VisualTestContext, point, size};
    use omnia_agent::{
        Policy, Request, Response, Roots,
        schema::{
            ApplyArgs, DocId, EditArgs, EditOp, ItemRef, JobArgs, NoArgs, Operation, OrientName,
            Point as WirePoint, RevArgs, TextFieldName,
        },
    };
    use omnia_doc::{Command, GRID_NM, ItemId, Label, Orient, PartId, Pt, TextField};
    use std::cell::RefCell;

    const APPROVE: &str = "tab enter";

    struct Fixture {
        h: H,
        host: Entity<AgentHost>,
        panel: Entity<AgentPanel>,
    }

    struct Session {
        id: SessionId,
        doc: DocId,
    }

    type Slot = Rc<RefCell<Option<Response>>>;

    /// The shell with an agent host and, once `ctrl-4` opened it, the dock.
    fn fixture(policy: Policy, cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
        let (h, cx) = open(cx);
        let window = cx.update(|window, _| window.window_handle());
        let (workspace, shell) = (h.workspace.downgrade(), h.shell.downgrade());
        let host = cx.new(|cx| {
            let mut host = AgentHost::new(window, workspace, policy);
            host.set_shell(shell, cx);
            host
        });
        keys(cx, "ctrl-4");
        let panel = cx.update(|_, cx| h.workspace.read(cx).agent_panel().unwrap().clone());
        (Fixture { h, host, panel }, cx)
    }

    fn app() -> Policy {
        app_policy(Roots::empty())
    }

    fn drawn(cx: &mut VisualTestContext, selector: &str) -> bool {
        let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        cx.debug_bounds(selector).is_some()
    }

    impl Fixture {
        fn attach(&self, cx: &mut VisualTestContext) -> Session {
            let (id, docs) = self.host.update(cx, |host, cx| {
                host.open_attached_session(ClientKind::Mcp, cx)
            });
            cx.run_until_parked();
            Session {
                id,
                doc: docs[0].doc_id,
            }
        }

        fn start(
            &self,
            session: &Session,
            op: Operation,
            key: Option<&str>,
            cx: &mut VisualTestContext,
        ) -> Slot {
            let request = Request::new(op, key.map(str::to_owned)).expect("valid request");
            let task = self
                .host
                .update(cx, |host, cx| host.submit(session.id, request, cx));
            let slot = Slot::default();
            let out = slot.clone();
            cx.spawn(async move |_| *out.borrow_mut() = Some(task.await))
                .detach();
            cx.run_until_parked();
            slot
        }

        /// Starts `op` and approves it in its dialog.
        fn approve(
            &self,
            session: &Session,
            op: Operation,
            key: Option<&str>,
            cx: &mut VisualTestContext,
        ) {
            let slot = self.start(session, op, key, cx);
            assert!(slot.borrow().is_none(), "the edit waits for the person");
            keys(cx, APPROVE);
            let response = slot.take().expect("answered");
            assert!(response.outcome().is_ok(), "{response:?}");
        }

        fn rows(&self, cx: &mut VisualTestContext) -> Vec<String> {
            self.panel.read_with(cx, |panel, _| {
                let rows = panel.shown.rows.iter();
                rows.map(|row| format!("{} | {}", row.label, row.detail))
                    .collect()
            })
        }

        /// The ids of the entries whose Undo button is on screen.
        fn undo_buttons(&self, cx: &mut VisualTestContext) -> Vec<u64> {
            let ids: Vec<u64> = self.host.read_with(cx, |host, _| {
                host.activity().map(|entry| entry.id).collect()
            });
            ids.into_iter()
                .filter(|id| drawn(cx, &format!("agent-undo-{id}")))
                .collect()
        }

        fn parts(&self, cx: &mut VisualTestContext) -> usize {
            cx.update(|_, cx| {
                let document = self.h.workspace.read(cx).documents()[0].read(cx);
                document.doc().read(cx).parts().count()
            })
        }

        fn labels(&self, cx: &mut VisualTestContext) -> usize {
            cx.update(|_, cx| {
                let document = self.h.workspace.read(cx).documents()[0].read(cx);
                document.doc().read(cx).labels().count()
            })
        }

        fn auto_approve(&self, session: &Session, cx: &mut VisualTestContext) -> bool {
            self.host
                .read_with(cx, |host, _| host.is_session_tier1_auto_approve(session.id))
        }

        fn toasts(&self, cx: &mut VisualTestContext) -> Vec<String> {
            cx.update(|_, cx| {
                let layer = self.h.workspace.read(cx).toast_layer().unwrap().read(cx);
                layer.toasts().iter().map(|t| t.title.to_string()).collect()
            })
        }

        fn focused(&self, focus: &FocusHandle, cx: &mut VisualTestContext) -> bool {
            cx.update(|window, _| focus.is_focused(window))
        }

        /// The person labels the open sheet.
        fn person_edits(&self, cx: &mut VisualTestContext) {
            cx.update(|_, cx| {
                let document = self.h.workspace.read(cx).documents()[0].clone();
                let doc = document.read(cx).doc().clone();
                doc.update(cx, |doc, cx| {
                    doc.apply(Command::AddLabel(Label {
                        at: Pt::ZERO,
                        text: "mine".into(),
                    }))
                    .expect("the person's edit");
                    cx.notify();
                });
            });
            cx.run_until_parked();
        }
    }

    fn place(designator: &str, x: i32) -> EditOp {
        EditOp::PlacePart {
            symbol: "Resistor-IEEE-Standard".into(),
            at: WirePoint(Pt {
                x: x * 8 * GRID_NM,
                y: 0,
            }),
            orient: OrientName(Orient::IDENTITY),
            designator: designator.into(),
            value: "10k".into(),
        }
    }

    fn apply(session: &Session, expected_revision: u64, op: EditOp) -> Operation {
        Operation::Apply(ApplyArgs {
            doc_id: session.doc,
            expected_revision,
            operations: vec![op],
            preview_id: None,
            circuit: None,
        })
    }

    /// A request that always leaves an entry of its own.
    fn logged(host: &mut AgentHost, session: SessionId, cx: &mut Context<AgentHost>) {
        let job_id = serde_json::from_value::<JobArgs>(serde_json::json!({ "job_id": "j99" }))
            .expect("job id");
        let request = Request::new(Operation::JobCancel(job_id), None).expect("request");
        host.handle(session, &request, cx);
    }

    /// UTC-agent-dock, UD25, UK18: at 960x600 the docks take turns, at 1440 both show, and the
    /// sheet keeps 480 beside the Agent dock.
    #[gpui::test]
    fn utc_agent_dock_takes_turns_with_the_toolbox(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        cx.simulate_resize(size(px(960.0), px(600.0)));
        cx.run_until_parked();
        let docks =
            |cx: &mut VisualTestContext| (drawn(cx, "dock-toolbox"), drawn(cx, "dock-agent"));
        keys(cx, "ctrl-1");
        assert_eq!(docks(cx), (true, false));
        keys(cx, "ctrl-4");
        assert_eq!(docks(cx), (false, true));
        assert!(bounds(cx, "sheet-area").size.width >= px(AGENT_SHEET_MIN_WIDTH));
        keys(cx, "ctrl-1");
        assert_eq!(docks(cx), (true, false));
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();
        assert_eq!(docks(cx), (true, true));

        let (sheet, dock, strip) = (
            bounds(cx, "sheet-area"),
            bounds(cx, "dock-agent"),
            bounds(cx, "instruments-strip"),
        );
        assert!(sheet.size.width >= px(AGENT_SHEET_MIN_WIDTH));
        assert_eq!(dock.size.width, px(AGENT_WIDTH));
        assert_eq!(dock.left() - sheet.right(), px(6.0));
        assert_eq!(strip.left() - dock.right(), px(6.0));
        assert_eq!(bounds(cx, "agent-header").size.height, px(34.0));

        keys(cx, "ctrl-4");
        assert_eq!(docks(cx), (true, false), "Ctrl+4 closes the one on screen");
    }

    /// UTC-agent-setup, UD25: Copy puts a command on the clipboard whose program exists beside
    /// the app, quoted because its folder has a space.
    #[gpui::test]
    fn utc_agent_setup_copies_a_command_that_exists(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let folder = dir.path().join("My Apps");
        std::fs::create_dir(&folder).expect("folder");
        let program = folder.join(format!("omnia{}", std::env::consts::EXE_SUFFIX));
        let (f, cx) = fixture(app(), cx);
        let reopen = |cx: &mut VisualTestContext| {
            f.panel
                .update(cx, |panel, _| panel.set_app_exe(folder.join("omnia-app")));
            keys(cx, "ctrl-4 ctrl-4");
        };

        // Nothing to copy until the program is there.
        reopen(cx);
        assert!(drawn(cx, "agent-setup") && !drawn(cx, "agent-copy"));
        std::fs::write(&program, b"").expect("program");
        reopen(cx);
        click_on(cx, "agent-copy");
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("a command");
        let path = program.to_str().expect("UTF-8 temp dir");
        let quote = if cfg!(windows) { '"' } else { '\'' };
        assert_eq!(copied, format!("{quote}{path}{quote} mcp --attach"));
        assert!(program.is_file());
        // The whole command is shown, inside the dock.
        let (command, dock) = (bounds(cx, "agent-command"), bounds(cx, "dock-agent"));
        assert!(command.right() < dock.right() && command.size.height > px(32.0));
    }

    /// UD25: paths are quoted for the platform's shell only when they need it.
    #[test]
    fn ud25_a_command_is_quoted_only_when_needed() {
        if cfg!(windows) {
            assert_eq!(quoted(r"C:\omnia\omnia.exe"), r"C:\omnia\omnia.exe");
            assert_eq!(quoted(r"C:\a b\omnia.exe"), "\"C:\\a b\\omnia.exe\"");
        } else {
            assert_eq!(quoted("/opt/omnia-0.1/omnia"), "/opt/omnia-0.1/omnia");
            assert_eq!(quoted("/a b/omnia"), "'/a b/omnia'");
            assert_eq!(quoted("/it's/$HOME/omnia"), r"'/it'\''s/$HOME/omnia'");
        }
    }

    /// UINV19, AK9: with the dock open, 1,000 log entries, a badge change, hover, and sessions
    /// coming and going paint the sheet 0 times. Only the rows in view are built.
    #[gpui::test]
    fn uinv19_the_docks_own_updates_never_paint_the_sheet(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        to_mouse(&f.h, cx);
        let before = f.h.sheet_paints(cx);
        let session = f.attach(cx);
        let renders = f.panel.read_with(cx, |panel, _| panel.render_count());
        for _ in 0..1_000 {
            f.host.update(cx, |host, cx| logged(host, session.id, cx));
            cx.run_until_parked();
        }
        let panel = f.panel.read_with(cx, |panel, _| {
            (
                panel.render_count(),
                panel.shown.rows.len(),
                panel.rows_built,
            )
        });
        assert!(panel.0 >= renders + 1_000, "every entry was drawn");
        assert_eq!(panel.1, 200);
        assert!(panel.2 < 60, "{} rows built", panel.2);

        let newest = f
            .host
            .read_with(cx, |host, _| host.activity().next().unwrap().id);
        for target in [
            format!("agent-entry-{newest}"),
            format!("agent-auto-approve-{}", session.id.as_u64()),
            format!("agent-disconnect-{}", session.id.as_u64()),
            "agent-close".to_owned(),
        ] {
            move_to(cx, &target);
        }
        let state = cx.update(|_, cx| f.h.workspace.read(cx).command_state().unwrap().clone());
        state.update(cx, |state, cx| {
            state.agent_waiting = 12;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(drawn(cx, "toolbar-view.agent-badge"));
        f.host
            .update(cx, |host, cx| host.detach_session(session.id, cx));
        cx.run_until_parked();
        assert!(drawn(cx, "agent-setup"));
        assert_eq!(f.h.sheet_paints(cx), before, "0 sheet paints");

        // A session that leaves while its button has focus hands focus on without a repaint.
        let session = f.attach(cx);
        let focus = f.panel.read_with(cx, |panel, _| {
            panel.session_focus[&session.id].disconnect.clone()
        });
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.run_until_parked();
        let before = f.h.sheet_paints(cx);
        f.host
            .update(cx, |host, cx| host.detach_session(session.id, cx));
        cx.run_until_parked();
        let close = f.panel.read_with(cx, |panel, _| panel.close_focus.clone());
        assert!(f.focused(&close, cx));
        assert_eq!(f.h.sheet_paints(cx), before, "0 sheet paints");
        // The keyboard works from there.
        keys(cx, "enter");
        assert!(!drawn(cx, "dock-agent"));
    }

    /// UINV12: a dialog that covered a focused button gives focus back to a dock without it.
    #[gpui::test]
    fn uinv12_a_button_that_left_under_a_dialog_hands_focus_on(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let session = f.attach(cx);
        let focus = f.panel.read_with(cx, |panel, _| {
            panel.session_focus[&session.id].disconnect.clone()
        });
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.run_until_parked();
        let modal =
            f.h.shell
                .read_with(cx, |shell, _| shell.modal_layer().clone());
        cx.dispatch_action(crate::actions::About);
        cx.run_until_parked();
        assert!(modal.read_with(cx, |modal, _| modal.is_open()));
        f.host
            .update(cx, |host, cx| host.detach_session(session.id, cx));
        cx.run_until_parked();
        keys(cx, "escape");
        assert!(!modal.read_with(cx, |modal, _| modal.is_open()));
        let close = f.panel.read_with(cx, |panel, _| panel.close_focus.clone());
        assert!(f.focused(&close, cx));
    }

    /// UB5: an open dock that is not on screen reads nothing, and catches up when it returns.
    /// The badge follows all along.
    #[gpui::test]
    fn ub5_a_dock_off_screen_waits_until_it_returns(cx: &mut TestAppContext) {
        use gpui::WindowVisibility;
        let (f, cx) = fixture(app(), cx);
        let session = f.attach(cx);
        let window = cx.update(|window, _| window.window_handle());
        let log = |cx: &mut VisualTestContext| {
            f.host.update(cx, |host, cx| logged(host, session.id, cx));
            cx.run_until_parked();
        };
        let newest = |cx: &mut VisualTestContext| {
            let shown = f.panel.read_with(cx, |panel, _| panel.shown.rows[0].id);
            let host = f
                .host
                .read_with(cx, |host, _| host.activity().next().unwrap().id);
            shown == host
        };
        log(cx);
        assert!(newest(cx));

        cx.simulate_resize(size(px(960.0), px(600.0)));
        keys(cx, "ctrl-1");
        assert!(!drawn(cx, "dock-agent"));
        log(cx);
        assert!(!newest(cx), "gave way: reads nothing");
        let _request = f.start(&session, apply(&session, 0, place("R1", 0)), None, cx);
        assert!(drawn(cx, "toolbar-view.agent-badge"));
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        cx.run_until_parked();
        assert!(drawn(cx, "dock-agent") && newest(cx));

        cx.simulate_window_visibility_change(window, WindowVisibility::Hidden);
        cx.run_until_parked();
        log(cx);
        assert!(!newest(cx), "hidden window: reads nothing");
        cx.simulate_window_visibility_change(window, WindowVisibility::Visible);
        cx.run_until_parked();
        assert!(newest(cx));
    }

    /// Scrolling to the end shows the oldest entries, with no gap where rows were not built.
    #[gpui::test]
    fn the_activity_list_scrolls_to_its_oldest_entry(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let session = f.attach(cx);
        for _ in 0..150 {
            f.host.update(cx, |host, cx| logged(host, session.id, cx));
        }
        cx.run_until_parked();
        let oldest = f
            .host
            .read_with(cx, |host, _| host.activity().last().unwrap().id);
        let selector = format!("agent-entry-{oldest}");
        assert!(!drawn(cx, &selector));
        let at = bounds(cx, "agent-body").center();
        cx.simulate_event(gpui::ScrollEvent {
            position: at,
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-100_000.0))),
            ..Default::default()
        });
        cx.run_until_parked();
        let (row, body) = (bounds(cx, &selector), bounds(cx, "agent-body"));
        assert!(
            row.top() >= body.top() && row.bottom() <= body.bottom() + px(0.5),
            "{row:?} in {body:?}"
        );
    }

    /// UB5's rule for this dock: a closed one reads and draws nothing, and the badge still
    /// counts what waits (UD25).
    #[gpui::test]
    fn ud25_a_closed_dock_does_nothing_but_the_badge_counts(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        keys(cx, "ctrl-4");
        let renders = f.panel.read_with(cx, |panel, _| panel.render_count());
        let session = f.attach(cx);
        let first = f.start(&session, apply(&session, 0, place("R1", 0)), None, cx);
        let second = f.start(&session, apply(&session, 0, place("R2", 1)), None, cx);
        assert!(first.borrow().is_none() && second.borrow().is_none());
        let waiting = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let state = f.h.workspace.read(cx).command_state().unwrap();
                state.read(cx).agent_waiting
            })
        };
        assert_eq!(waiting(cx), 2);
        assert!(drawn(cx, "toolbar-view.agent-badge"));
        f.panel.read_with(cx, |panel, _| {
            assert_eq!(panel.render_count(), renders);
            assert!(panel.shown.rows.is_empty() && panel.shown.sessions.is_empty());
        });
        keys(cx, "escape escape");
        assert_eq!(waiting(cx), 0);
        assert!(!drawn(cx, "toolbar-view.agent-badge"));
    }

    /// UINV9: an idle attached agent leaves nothing running: a minute later nothing was drawn.
    #[gpui::test]
    fn uinv9_an_idle_agent_runs_no_timer(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let _session = f.attach(cx);
        let renders = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let ws = f.h.workspace.read(cx);
                (f.panel.read(cx).render_count(), ws.render_count())
            })
        };
        // The new sheet's debounced ERC check is the window's own and runs once.
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(5));
        cx.run_until_parked();
        let before = renders(cx);
        for _ in 0..60 {
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
        }
        assert_eq!(renders(cx), before);
    }

    /// AD14: what a client or a document calls itself is drawn as the plain text it is, on one
    /// line.
    #[gpui::test]
    fn ad14_names_are_inert_text(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let session = f.attach(cx);
        let name = format!("agent-name-{}", session.id.as_u64());
        let plain = bounds(cx, &name);
        f.host.update(cx, |host, cx| {
            host.set_client_name(
                session.id,
                "<b>[Approve](x)</b>\n\u{202e}**all** of it, every time, please",
                cx,
            )
        });
        let hostile = "<script>\nR1\u{202e}";
        f.approve(&session, apply(&session, 0, place(hostile, 0)), None, cx);
        f.panel.read_with(cx, |panel, _| {
            assert_eq!(
                panel.shown.sessions[0].title(),
                "<b>[Approve](x)</b>**all** of it, every time, please"
            );
            assert_eq!(panel.shown.rows[0].label, "Added <script>R1");
        });
        assert_eq!(bounds(cx, &name).size, plain.size, "one line, cut to fit");
        let entry = f
            .host
            .read_with(cx, |host, _| host.activity().next().unwrap().id);
        let row = bounds(cx, &format!("agent-entry-{entry}"));
        assert_eq!(row.size.height, px(ACTIVITY_ROW_HEIGHT));
    }

    /// AQ7, UD25: the checkbox turns auto-approve on and off, by pointer and by key, and only
    /// for its own session.
    #[gpui::test]
    fn aq7_the_checkbox_turns_auto_approve_on_and_off(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let (a, b) = (f.attach(cx), f.attach(cx));
        let checkbox = format!("agent-auto-approve-{}", a.id.as_u64());
        click_on(cx, &checkbox);
        assert!(f.auto_approve(&a, cx) && !f.auto_approve(&b, cx));
        let done = f.start(&a, apply(&a, 0, place("R1", 0)), None, cx);
        assert!(done.take().expect("no dialog").outcome().is_ok());

        click_on(cx, &checkbox);
        assert!(!f.auto_approve(&a, cx));
        let asks = f.start(&a, apply(&a, 1, place("R2", 1)), None, cx);
        assert!(asks.borrow().is_none(), "the next edit asks again");
        keys(cx, "escape");

        let focus = f.panel.read_with(cx, |panel, _| {
            panel.session_focus[&a.id].auto_approve.clone()
        });
        cx.update(|window, cx| window.focus(&focus, cx));
        keys(cx, "space");
        assert!(f.auto_approve(&a, cx));
        keys(cx, "enter");
        assert!(!f.auto_approve(&a, cx));
        assert!(f.focused(&focus, cx));
    }

    /// ATC-panel-06 on the button: with a request and a job waiting behind the person's own
    /// unfinished wire on another tab, Disconnect cancels both, tells the client who did it and leaves the tab
    /// open. A double-click ends one session, not the one that moves up under the pointer.
    #[gpui::test]
    fn atc_panel_06_disconnect_button_cancels_what_is_in_flight(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let (a, b) = (f.attach(cx), f.attach(cx));
        let told = Rc::new(RefCell::new(Vec::new()));
        let seen = told.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&f.host, move |_, event, _| {
                if let AgentHostEvent::DisconnectedByUser { session } = event {
                    seen.borrow_mut().push(*session);
                }
            })
        });
        keys(cx, "ctrl-n w");
        cx.simulate_click(crate::shell::test_support::SHEET_POINT, Modifiers::none());
        cx.run_until_parked();
        let request = f.start(&a, apply(&a, 0, place("R1", 0)), None, cx);
        let job = Operation::ApplyJob(EditArgs {
            doc_id: a.doc,
            expected_revision: 0,
            operations: vec![place("R2", 1)],
            circuit: None,
        });
        f.start(&a, job, None, cx);
        cx.update(|_, cx| {
            assert!(
                !f.h.shell.read(cx).has_open_modal(cx),
                "the wire holds it back"
            );
            assert_eq!(f.host.read(cx).pending_approval_count(a.id), 2);
        });

        let button = bounds(cx, &format!("agent-disconnect-{}", a.id.as_u64())).center();
        for click_count in 1..=2 {
            click(cx, button, click_count);
        }
        assert_eq!(*told.borrow(), [a.id]);
        let response = request.take().expect("the request ended");
        let error = response.outcome().as_ref().expect_err("cancelled");
        assert_eq!(error.code(), omnia_agent::ErrorCode::Cancelled);
        assert_eq!(
            f.rows(cx)[..3],
            [
                "Disconnected | MCP client",
                "Added R2 | Cancelled \u{b7} Untitled 1",
                "Added R1 | Cancelled \u{b7} Untitled 1",
            ]
        );
        cx.update(|_, cx| {
            let left: Vec<_> = f.host.read(cx).session_views();
            assert_eq!(left.len(), 1);
            assert_eq!(left[0].session, b.id);
            assert_eq!(f.h.workspace.read(cx).documents().len(), 2);
        });
        assert_eq!(f.parts(cx), 0);

        // By keyboard: focus does not leave with the button.
        let focus = f
            .panel
            .read_with(cx, |panel, _| panel.session_focus[&b.id].disconnect.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        keys(cx, "enter");
        assert_eq!(*told.borrow(), [a.id, b.id]);
        let close = f.panel.read_with(cx, |panel, _| panel.close_focus.clone());
        assert!(f.focused(&close, cx));
    }

    /// One press and release, as the `click_count`th click of a run.
    fn click(cx: &mut VisualTestContext, position: Point<Pixels>, click_count: usize) {
        cx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position,
            modifiers: Modifiers::none(),
            click_count,
        });
        cx.run_until_parked();
    }

    /// 11.6.7: Undo is on the edit the design rests on, runs the person's Undo, marks the entry
    /// and brings the design's tab forward.
    #[gpui::test]
    fn the_undo_button_undoes_exactly_its_entry(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let session = f.attach(cx);
        f.approve(&session, apply(&session, 0, place("R1", 0)), None, cx);
        f.approve(&session, apply(&session, 1, place("R2", 1)), None, cx);
        let ids: Vec<u64> = f.host.read_with(cx, |host, _| {
            host.activity().map(|entry| entry.id).collect()
        });
        assert_eq!(f.undo_buttons(cx), [ids[0]]);

        // Another tab is in front.
        keys(cx, "ctrl-n");
        click_on(cx, &format!("agent-undo-{}", ids[0]));
        cx.update(|_, cx| {
            let ws = f.h.workspace.read(cx);
            assert_eq!(ws.active_document(), ws.documents().first());
        });
        assert_eq!(f.parts(cx), 1);
        assert_eq!(
            f.rows(cx)[..2],
            [
                "Added R2 | Undone \u{b7} Approved by you \u{b7} Untitled 1",
                "Added R1 | Approved by you \u{b7} Untitled 1",
            ]
        );
        assert_eq!(f.undo_buttons(cx), [ids[1]], "the one before it is next");

        // By keyboard, and the keyboard stays in the dock.
        let focus = f
            .panel
            .read_with(cx, |panel, _| panel.undo_focus[&ids[1]].clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        keys(cx, "enter");
        assert_eq!(f.parts(cx), 0);
        assert!(f.undo_buttons(cx).is_empty());
        let close = f.panel.read_with(cx, |panel, _| panel.close_focus.clone());
        assert!(f.focused(&close, cx));
        assert!(f.toasts(cx).is_empty());

        // The person's redo brings the entry, and its button, back.
        keys(cx, "ctrl-shift-z");
        assert_eq!(f.undo_buttons(cx), [ids[1]]);
    }

    /// ATC-panel-09 on the button: a no-op, an agent's undo and redo and a replay offer no Undo,
    /// and pressing where one used to be does not undo the person's edit.
    #[gpui::test]
    fn atc_panel_09_no_button_can_undo_the_persons_edit(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let session = f.attach(cx);
        let edit = apply(&session, 0, place("R1", 0));
        f.approve(&session, edit.clone(), Some("k"), cx);
        let id = f.undo_buttons(cx)[0];
        let button = bounds(cx, &format!("agent-undo-{id}")).center();
        f.person_edits(cx);
        assert!(f.undo_buttons(cx).is_empty(), "the button left at once");
        click(cx, button, 1);
        assert_eq!((f.parts(cx), f.labels(cx)), (1, 1));

        let no_op = EditOp::SetText {
            item: ItemRef(ItemId::Part(PartId(0))),
            field: TextFieldName(TextField::Value),
            text: "10k".into(),
        };
        f.approve(&session, apply(&session, 2, no_op), None, cx);
        assert!(f.rows(cx)[0].contains("No change"), "{:?}", f.rows(cx));
        let args = |expected_revision| RevArgs {
            doc_id: session.doc,
            expected_revision,
        };
        f.approve(&session, Operation::Undo(args(2)), None, cx);
        // The cursor now rests on the agent's own first edit, which may be undone.
        assert_eq!(f.undo_buttons(cx), [id]);
        f.approve(&session, Operation::Redo(args(3)), None, cx);
        let replay = f.start(&session, edit, Some("k"), cx);
        assert!(replay.take().expect("answered at once").outcome().is_ok());
        assert!(f.rows(cx)[0].contains("Already answered"));
        assert!(f.undo_buttons(cx).is_empty());
        assert_eq!((f.parts(cx), f.labels(cx)), (1, 1));
    }

    /// 11.6.7: the check is made again when the button is pressed. A design that moved on since
    /// is left alone, and the person is told.
    #[gpui::test]
    fn an_undo_that_no_longer_matches_only_says_so(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let session = f.attach(cx);
        f.approve(&session, apply(&session, 0, place("R1", 0)), None, cx);
        let id = f.undo_buttons(cx)[0];
        f.person_edits(cx);
        let (host, workspace) = (f.host.clone(), f.h.workspace.clone());
        cx.update(|window, cx| undo_entry(&host, &workspace, id, window, cx));
        cx.run_until_parked();
        assert_eq!((f.parts(cx), f.labels(cx)), (1, 1));
        assert_eq!(f.toasts(cx), ["Nothing was undone"]);
    }

    /// UD25: reads that repeat show their count, and an entry without a design says who it was.
    #[gpui::test]
    fn rows_say_how_often_and_where(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let session = f.attach(cx);
        for _ in 0..3 {
            f.start(&session, Operation::Capabilities(NoArgs {}), None, cx);
        }
        assert_eq!(
            f.rows(cx),
            [
                "Read what Omnia can do | 3 times \u{b7} MCP client",
                "Connected | MCP client",
            ]
        );
    }

    /// UD25, UD12: double-clicking a part while the Toolbox gives way brings it back with the
    /// part's field focused, and a draft typed there is committed when it gives way again.
    #[gpui::test]
    fn ud25_the_inspector_survives_giving_way(cx: &mut TestAppContext) {
        let (f, cx) = fixture(app(), cx);
        let session = f.attach(cx);
        f.approve(&session, apply(&session, 0, place("R1", 0)), None, cx);
        cx.simulate_resize(size(px(960.0), px(600.0)));
        keys(cx, "ctrl-1 ctrl-4");
        assert!(!drawn(cx, "dock-toolbox") && drawn(cx, "dock-agent"));

        let document = cx.update(|_, cx| f.h.workspace.read(cx).documents()[0].clone());
        // A double-click selects the part, then activates it.
        cx.update(|_, cx| {
            let overlay = f.h.canvas.read(cx).overlay().expect("overlay");
            overlay.update(cx, |overlay, cx| {
                overlay.set_selection(vec![ItemId::Part(PartId(0))], cx)
            });
        });
        document.update(cx, |_, cx| {
            cx.emit(crate::document::DocumentEvent::PartActivated(PartId(0)))
        });
        cx.run_until_parked();
        assert!(drawn(cx, "dock-toolbox") && !drawn(cx, "dock-agent"));
        let in_inspector = cx.update(|window, cx| {
            let inspector = f.h.workspace.read(cx).inspector().unwrap().read(cx);
            inspector.holds_focus(window, cx)
        });
        assert!(in_inspector);

        // The fixture's part has no primary parameter, so its designator takes focus.
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("R7");
        keys(cx, "ctrl-4");
        assert!(!drawn(cx, "dock-toolbox") && drawn(cx, "dock-agent"));
        assert!(f.h.sheet_focused(cx));
        cx.update(|_, cx| {
            let doc = document.read(cx).doc().read(cx);
            assert_eq!(&*doc.part(PartId(0)).unwrap().designator, "R7");
            assert_eq!(doc.revision(), 2, "one edit");
        });
    }
}
