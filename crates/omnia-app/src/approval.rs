//! A4.3: in-app approval policy, top-right inset approval dialog, FIFO queue, and
//! `AgentPreviewGhost` builder (`mcp-plan.md` §§11.6.3–11.6.4, `AD7`, `AD14`, `AQ7`, `AQ10`,
//! `AINV9`, `AINV13`, `UINV1`, `UINV11`, `UINV12`, `UINV13`, `UINV14`).

use crate::{
    Shell, Workspace,
    agent_activity::{ActivityOutcome, Approval, Ticket},
    agent_host::{AppDocHost, GestureGate, NewTabNames, checked_out, closed_window},
    chrome::{menu_bar::MENU_ROW_HEIGHT, tab_strip::TAB_ROW_HEIGHT, toolbar::TOOLBAR_HEIGHT},
    dialogs::{DIALOG_WIDTH, attach_dialog_nav, dialog_card},
    document::{DocState, Document},
    theme::{self, ThemeObserver},
    widgets::{
        ButtonVariant, Icon, TextButton,
        button::{
            FOCUS_RING_WIDTH, TEXT_BUTTON_HEIGHT, TEXT_BUTTON_ICON_SIZE, TEXT_BUTTON_RADIUS,
            no_pointer_focus,
        },
    },
};
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, EventEmitter, FocusHandle,
    FontWeight, InteractiveElement as _, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement,
    Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    WeakEntity, Window, div, prelude::*, px,
};
use omnia_agent::{
    AgentError, AgentService, CallContext, CancelReason, CancelToken, DocHost, EditOpName,
    ErrorKind, IDEMPOTENCY_CACHE_ENTRIES, JobId, JobPhase, NoopProgress, OpName, Policy, Request,
    Response, Roots, SessionId, Tier,
    approval::{ApprovalStore, GuardedEffect, TierDecision},
    diff,
    error::{Effect, Limit},
    files,
    jobs::{DocTarget, ExecutionStop, JobOutcome, JobRegistry},
    ops, preview,
    schema::{
        ApprovalEcho, CloseArgs, Diff, DocId, EditArgs, EditOp, JobState, KeyArgs, Operation,
        Output, PreviewId, Progress, RequestStatus, SaveArgs, StoredResponse,
    },
};
use omnia_canvas::{AgentGhostMovedPart, AgentGhostPart, AgentPreviewGhost};
use omnia_doc::{
    Change, Command, Doc, DocLineage, ItemId, LabelId, PartId, Pt, Rect, SHEET_LIMIT_NM, WireId,
    prefs::WiringPrefs,
};
use omnia_symbols::SymbolLibrary;
use std::{
    collections::{BTreeSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context as TaskContext, Poll, Waker},
};

/// Maximum queued + active approval requests per session (`mcp-plan.md` §11.6.4).
pub const MAX_PENDING_APPROVALS: usize = 64;

/// Top chrome height above the sheet area (`MenuBar + TabStrip + Toolbar`).
pub(crate) const AGENT_SHEET_TOP_OFFSET_PX: f32 = MENU_ROW_HEIGHT + TAB_ROW_HEIGHT + TOOLBAR_HEIGHT;

/// Margin between the sheet area and [`AgentApprovalDialog`] (`mcp-plan.md` §11.6.4).
pub(crate) const AGENT_DIALOG_MARGIN_PX: f32 = 16.0;

const EDIT_OP_BREAKDOWN_ORDER: [EditOpName; 7] = [
    EditOpName::PlacePart,
    EditOpName::AddWires,
    EditOpName::AddLabel,
    EditOpName::Move,
    EditOpName::Reorient,
    EditOpName::Delete,
    EditOpName::SetText,
];

/// App-mode security policy (`mcp-plan.md` §11.6.4, `AD7`, `AQ7`):
/// Tiers 1, 2, and 3 require interactive in-app confirmation.
#[must_use]
pub fn app_policy(roots: Roots) -> Policy {
    Policy::custom(
        roots,
        TierDecision::RequireEcho,
        TierDecision::RequireEcho,
        TierDecision::RequireEcho,
    )
}

/// Returns the catalog snake_case label of `name`.
const fn edit_op_label(name: EditOpName) -> &'static str {
    match name {
        EditOpName::PlacePart => "place_part",
        EditOpName::AddWires => "add_wires",
        EditOpName::AddLabel => "add_label",
        EditOpName::Move => "move",
        EditOpName::Reorient => "reorient",
        EditOpName::Delete => "delete",
        EditOpName::SetText => "set_text",
    }
}

/// Counts operations by static `EditOpName` in deterministic catalog order (`AD14`).
#[must_use]
pub fn summarize_edit_ops(operations: &[EditOp]) -> Vec<EditOpCount> {
    let mut counts = [0usize; EDIT_OP_BREAKDOWN_ORDER.len()];
    for op in operations {
        if let Some(idx) = EDIT_OP_BREAKDOWN_ORDER
            .iter()
            .position(|kind| *kind == op.name())
        {
            counts[idx] += 1;
        }
    }
    EDIT_OP_BREAKDOWN_ORDER
        .iter()
        .zip(counts)
        .filter_map(|(&name, count)| {
            (count > 0).then_some(EditOpCount {
                name: edit_op_label(name),
                count,
            })
        })
        .collect()
}

/// Builds a protocol-free [`AgentPreviewGhost`] from a preview fork (`mcp-plan.md` §11.6.3).
///
/// Captures item geometry changes and full-sheet K6 junction deltas cleanly from `before` and
/// `after` using the caller's live `(base_revision, base_lineage)`.
#[must_use]
pub fn build_preview_ghost_for(
    base_revision: u64,
    base_lineage: DocLineage,
    before: &Doc,
    after: &Doc,
    change: &Change,
    _symbols: &SymbolLibrary,
) -> AgentPreviewGhost {
    let mut added_ids = change.added.clone();
    added_ids.sort_unstable();
    added_ids.dedup();

    let mut removed_ids = change.removed.clone();
    removed_ids.sort_unstable();
    removed_ids.dedup();

    let mut added_parts = Vec::new();
    let mut added_wires = Vec::new();
    let mut added_labels = Vec::new();
    for &id in &added_ids {
        match id {
            ItemId::Part(pid) => {
                if let (Some(part), Some(body)) = (after.part(pid), after.part_body(pid)) {
                    added_parts.push(AgentGhostPart {
                        symbol: part.symbol,
                        at: part.at,
                        orient: part.orient,
                        body,
                    });
                }
            }
            ItemId::Wire(wid) => {
                if let Some(wire) = after.wire(wid) {
                    added_wires.push(*wire);
                }
            }
            ItemId::Label(lid) => {
                if let Some(label) = after.label(lid) {
                    added_labels.push(label.clone());
                }
            }
        }
    }

    let mut removed_parts = Vec::new();
    let mut removed_wires = Vec::new();
    let mut removed_labels = Vec::new();
    for &id in &removed_ids {
        match id {
            ItemId::Part(pid) => {
                if let Some(body) = before.part_body(pid) {
                    removed_parts.push(body);
                }
            }
            ItemId::Wire(wid) => {
                if let Some(wire) = before.wire(wid) {
                    removed_wires.push(*wire);
                }
            }
            ItemId::Label(lid) => {
                if let Some(label) = before.label(lid) {
                    removed_labels.push(label.clone());
                }
            }
        }
    }

    let mut edited_parts: Vec<PartId> = change.edited_parts.clone();
    edited_parts.sort_unstable();
    edited_parts.dedup();
    let mut moved_parts = Vec::new();
    for pid in edited_parts {
        let id = ItemId::Part(pid);
        if added_ids.binary_search(&id).is_ok() || removed_ids.binary_search(&id).is_ok() {
            continue;
        }
        if let (Some(bp), Some(bb), Some(ap), Some(ab)) = (
            before.part(pid),
            before.part_body(pid),
            after.part(pid),
            after.part_body(pid),
        ) {
            let geom_same =
                bp.symbol == ap.symbol && bp.at == ap.at && bp.orient == ap.orient && bb == ab;
            let text_same = bp.designator == ap.designator && bp.value == ap.value;
            if geom_same && text_same {
                continue;
            }
            moved_parts.push(AgentGhostMovedPart {
                before_body: bb,
                after: AgentGhostPart {
                    symbol: ap.symbol,
                    at: ap.at,
                    orient: ap.orient,
                    body: ab,
                },
                text_only: geom_same,
            });
        }
    }

    let mut mod_wires: Vec<WireId> = change.modified_wires.clone();
    mod_wires.sort_unstable();
    mod_wires.dedup();
    let mut modified_wires = Vec::new();
    for wid in mod_wires {
        let id = ItemId::Wire(wid);
        if added_ids.binary_search(&id).is_ok() || removed_ids.binary_search(&id).is_ok() {
            continue;
        }
        if let (Some(bw), Some(aw)) = (before.wire(wid), after.wire(wid))
            && bw != aw
        {
            modified_wires.push((*bw, *aw));
        }
    }

    let mut mod_labels: Vec<LabelId> = change.modified_labels.clone();
    mod_labels.sort_unstable();
    mod_labels.dedup();
    let mut modified_labels = Vec::new();
    for lid in mod_labels {
        let id = ItemId::Label(lid);
        if added_ids.binary_search(&id).is_ok() || removed_ids.binary_search(&id).is_ok() {
            continue;
        }
        if let (Some(bl), Some(al)) = (before.label(lid), after.label(lid))
            && bl != al
        {
            modified_labels.push((bl.clone(), al.clone()));
        }
    }

    let full_sheet = Rect::new(
        Pt {
            x: -SHEET_LIMIT_NM,
            y: -SHEET_LIMIT_NM,
        },
        Pt {
            x: SHEET_LIMIT_NM,
            y: SHEET_LIMIT_NM,
        },
    )
    .expect("sheet limits form a valid rect");
    let mut before_j = Vec::new();
    let mut after_j = Vec::new();
    before.junctions(full_sheet, &mut before_j);
    after.junctions(full_sheet, &mut after_j);
    let before_set: BTreeSet<(i32, i32)> = before_j.into_iter().map(|p| (p.y, p.x)).collect();
    let after_set: BTreeSet<(i32, i32)> = after_j.into_iter().map(|p| (p.y, p.x)).collect();
    let added_junctions = after_set
        .difference(&before_set)
        .map(|&(y, x)| Pt { x, y })
        .collect();
    let removed_junctions = before_set
        .difference(&after_set)
        .map(|&(y, x)| Pt { x, y })
        .collect();

    AgentPreviewGhost {
        base_revision,
        base_lineage,
        added_parts,
        moved_parts,
        removed_parts,
        added_wires,
        modified_wires,
        removed_wires,
        added_labels,
        modified_labels,
        removed_labels,
        added_junctions,
        removed_junctions,
        dirty: change.dirty,
    }
}

/// Convenience wrapper over [`build_preview_ghost_for`] using `before`'s own revision/lineage.
#[must_use]
pub fn build_preview_ghost(
    before: &Doc,
    after: &Doc,
    change: &Change,
    symbols: &SymbolLibrary,
) -> AgentPreviewGhost {
    build_preview_ghost_for(
        before.revision(),
        before.lineage(),
        before,
        after,
        change,
        symbols,
    )
}

/// Person's choice in [`AgentApprovalDialog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approve,
    Reject,
}

/// Count of one static `EditOp` variant inside a Tier-1 edit prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditOpCount {
    pub name: &'static str,
    pub count: usize,
}

/// Item-level diff summary displayed inside a Tier-1 edit prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffSummary {
    pub added: usize,
    pub modified: usize,
    pub removed: usize,
    pub nets_changed: bool,
    pub truncated: bool,
}

impl DiffSummary {
    /// Builds summary counts from an `omnia-agent` `Diff` and `Change`.
    #[must_use]
    pub fn from_diff(diff: &Diff, change: &Change) -> Self {
        Self {
            added: diff.added.len(),
            modified: diff.modified.len(),
            removed: diff.removed.len(),
            nets_changed: change.nets_changed,
            truncated: diff.truncated,
        }
    }
}

/// Tier-specific details shown by [`AgentApprovalDialog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalPromptDetail {
    Edit {
        op_count: usize,
        op_breakdown: Vec<EditOpCount>,
        diff: DiffSummary,
    },
    HistoryStep {
        is_undo: bool,
        action_label: Option<SharedString>,
    },
    Save {
        display_path: SharedString,
        overwrite: bool,
        warning: &'static str,
    },
    DiscardUnsaved {
        unsaved_warning: &'static str,
    },
}

/// Inert data view-model for [`AgentApprovalDialog`] (`AD14`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalPrompt {
    pub approval_id: SharedString,
    pub tier: Tier,
    pub effect: Effect,
    pub effect_digest: SharedString,
    pub doc_id: DocId,
    pub base_revision: u64,
    pub tab_name: SharedString,
    pub queue_position: usize,
    pub queue_total: usize,
    pub detail: ApprovalPromptDetail,
}

impl ApprovalPrompt {
    fn static_heading(&self) -> &'static str {
        match (&self.effect, &self.detail) {
            (Effect::Edit, ApprovalPromptDetail::HistoryStep { is_undo: true, .. }) => {
                "Approve agent undo"
            }
            (Effect::Edit, ApprovalPromptDetail::HistoryStep { is_undo: false, .. }) => {
                "Approve agent redo"
            }
            (Effect::Edit, _) => "Approve agent edit",
            (Effect::WriteFile, _) => "Approve new file save",
            (Effect::OverwriteFile, _) => "Approve file overwrite",
            (Effect::DiscardUnsaved, _) => "Approve discarding unsaved changes",
        }
    }

    fn header_icon(&self) -> &'static str {
        match self.tier {
            Tier::Destructive => "alert-triangle",
            Tier::WriteFile => "file-plus",
            Tier::Read | Tier::Edit => "cpu",
        }
    }
}

/// Event emitted by [`AgentApprovalDialog`] (`UD5`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentApprovalDialogEvent {
    Decided {
        decision: ApprovalDecision,
        session_auto_approve: bool,
    },
    SessionAutoApproveChanged(bool),
}

/// Interactive confirmation dialog for Tier 1/2/3 agent requests (`UD3`, `UD5`, `UINV1`–`UINV13`).
///
/// Renders anchored at the top-right inset of `ModalLayer` so the sheet and its
/// `AgentPreviewGhost` remain visible under the occluding scrim (`UINV13`). `Reject` is focused by
/// default; document-derived values render strictly as inert text (`AD14`).
pub struct AgentApprovalDialog {
    prompt: ApprovalPrompt,
    session_auto_approve: bool,
    theme_observer: ThemeObserver,
    reject_focus: FocusHandle,
    approve_focus: FocusHandle,
    session_toggle_focus: FocusHandle,
    renders: u64,
}

impl EventEmitter<AgentApprovalDialogEvent> for AgentApprovalDialog {}

impl AgentApprovalDialog {
    /// Creates an approval dialog for `prompt`, initialising Tier-1 session toggle state.
    pub fn new(
        prompt: ApprovalPrompt,
        initial_session_auto_approve: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let session_auto_approve = prompt.tier == Tier::Edit && initial_session_auto_approve;
        Self {
            prompt,
            session_auto_approve,
            theme_observer: ThemeObserver::default(),
            reject_focus: cx.focus_handle(),
            approve_focus: cx.focus_handle(),
            session_toggle_focus: cx.focus_handle(),
            renders: 0,
        }
    }

    /// Safe default focus: `Reject` (`mcp-plan.md` §11.6.4, `UINV13`).
    pub fn default_focus(&self) -> &FocusHandle {
        &self.reject_focus
    }

    /// Focus handle for the `Approve` action button.
    pub fn approve_focus(&self) -> &FocusHandle {
        &self.approve_focus
    }

    /// Focus handle for the Tier-1 `"Approve undoable edits for this session"` checkbox.
    pub fn session_toggle_focus(&self) -> &FocusHandle {
        &self.session_toggle_focus
    }

    /// Immutable access to the prompt being displayed.
    pub fn prompt(&self) -> &ApprovalPrompt {
        &self.prompt
    }

    /// Current value of the Tier-1 session auto-approve toggle.
    pub fn session_auto_approve(&self) -> bool {
        self.prompt.tier == Tier::Edit && self.session_auto_approve
    }

    /// Updates the displayed `"1 of N"` queue counter without closing the dialog.
    pub fn set_queue_position(&mut self, pos: usize, total: usize, cx: &mut Context<Self>) {
        if self.prompt.queue_position == pos && self.prompt.queue_total == total {
            return;
        }
        self.prompt.queue_position = pos;
        self.prompt.queue_total = total;
        cx.notify();
    }

    /// Emits `Decided` for `Approve` or `Reject`.
    pub fn decide(&mut self, decision: ApprovalDecision, cx: &mut Context<Self>) {
        cx.emit(AgentApprovalDialogEvent::Decided {
            decision,
            session_auto_approve: self.session_auto_approve(),
        });
    }

    /// Toggles the Tier-1 memory-only session auto-approve checkbox (`AQ7`).
    pub fn toggle_session_auto_approve(&mut self, cx: &mut Context<Self>) {
        if self.prompt.tier != Tier::Edit {
            return;
        }
        self.session_auto_approve = !self.session_auto_approve;
        cx.emit(AgentApprovalDialogEvent::SessionAutoApproveChanged(
            self.session_auto_approve,
        ));
        cx.notify();
    }

    fn info_panel(active: &omnia_theme::Theme) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(theme::color(active.bg_panel))
            .border_1()
            .border_color(theme::color(active.rule))
    }

    fn render_detail(&self, active: &omnia_theme::Theme) -> gpui::Div {
        let mut panel = Self::info_panel(active);
        match &self.prompt.detail {
            ApprovalPromptDetail::Edit {
                op_count,
                op_breakdown,
                diff,
            } => {
                let count_text = if *op_count == 1 {
                    SharedString::from("1 operation")
                } else {
                    SharedString::from(format!("{op_count} operations"))
                };
                let breakdown_text = op_breakdown
                    .iter()
                    .map(|entry| format!("{} {}", entry.count, entry.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                let diff_text = format!(
                    "+{} added  ~{} modified  -{} removed",
                    diff.added, diff.modified, diff.removed
                );
                panel = panel
                    .child(
                        div()
                            .id("agent-approval-op-count")
                            .debug_selector(|| "agent-approval-op-count".to_owned())
                            .font_family("Inter")
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(12.5))
                            .text_color(theme::color(active.text_primary))
                            .child(count_text),
                    )
                    .when(!breakdown_text.is_empty(), |col| {
                        col.child(
                            div()
                                .id("agent-approval-op-breakdown")
                                .debug_selector(|| "agent-approval-op-breakdown".to_owned())
                                .font_family("Source Code Pro")
                                .text_size(px(11.5))
                                .text_color(theme::color(active.text_secondary))
                                .child(breakdown_text),
                        )
                    })
                    .child(
                        div()
                            .id("agent-approval-diff-summary")
                            .debug_selector(|| "agent-approval-diff-summary".to_owned())
                            .font_family("Source Code Pro")
                            .text_size(px(11.5))
                            .text_color(theme::color(active.text_primary))
                            .child(diff_text),
                    );
                if diff.nets_changed || diff.truncated {
                    let mut badges = div().flex().flex_row().flex_wrap().gap(px(6.0));
                    if diff.nets_changed {
                        badges = badges.child(
                            div()
                                .id("agent-approval-nets-changed")
                                .debug_selector(|| "agent-approval-nets-changed".to_owned())
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(theme::color(active.rule))
                                .font_family("Inter")
                                .text_size(px(11.0))
                                .text_color(theme::color(active.text_primary))
                                .child("nets changed"),
                        );
                    }
                    if diff.truncated {
                        badges = badges.child(
                            div()
                                .id("agent-approval-diff-truncated")
                                .debug_selector(|| "agent-approval-diff-truncated".to_owned())
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(theme::color(active.rule))
                                .font_family("Inter")
                                .text_size(px(11.0))
                                .text_color(theme::color(active.text_secondary))
                                .child("diff truncated"),
                        );
                    }
                    panel = panel.child(badges);
                }
            }
            ApprovalPromptDetail::HistoryStep {
                is_undo,
                action_label,
            } => {
                let headline = if *is_undo {
                    "Revert 1 edit step"
                } else {
                    "Reapply 1 edit step"
                };
                panel = panel
                    .child(
                        div()
                            .id("agent-approval-history-summary")
                            .debug_selector(|| "agent-approval-history-summary".to_owned())
                            .font_family("Inter")
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(12.5))
                            .text_color(theme::color(active.text_primary))
                            .child(headline),
                    )
                    .when_some(action_label.clone(), |col, label| {
                        col.child(
                            div()
                                .id("agent-approval-history-label")
                                .debug_selector(|| "agent-approval-history-label".to_owned())
                                .font_family("Inter")
                                .text_size(px(12.0))
                                .text_color(theme::color(active.text_secondary))
                                .child(label),
                        )
                    });
            }
            ApprovalPromptDetail::Save {
                display_path,
                overwrite,
                warning,
            } => {
                panel = panel.child(
                    div()
                        .id("agent-approval-save-path")
                        .debug_selector(|| "agent-approval-save-path".to_owned())
                        .min_w_0()
                        .overflow_hidden()
                        .font_family("Source Code Pro")
                        .text_size(px(11.5))
                        .text_color(theme::color(active.text_primary))
                        .child(display_path.clone()),
                );
                if *overwrite {
                    panel = panel.child(
                        div()
                            .id("agent-approval-overwrite-warning")
                            .debug_selector(|| "agent-approval-overwrite-warning".to_owned())
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                Icon::new("alert-triangle")
                                    .size(px(14.0))
                                    .color(active.mark_conflict),
                            )
                            .child(
                                div()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(12.0))
                                    .text_color(theme::color(active.text_primary))
                                    .child(*warning),
                            ),
                    );
                }
            }
            ApprovalPromptDetail::DiscardUnsaved { unsaved_warning } => {
                panel = panel.child(
                    div()
                        .id("agent-approval-discard-warning")
                        .debug_selector(|| "agent-approval-discard-warning".to_owned())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            Icon::new("alert-triangle")
                                .size(px(14.0))
                                .color(active.mark_conflict),
                        )
                        .child(
                            div()
                                .font_family("Inter")
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(12.0))
                                .text_color(theme::color(active.text_primary))
                                .child(*unsaved_warning),
                        ),
                );
            }
        }
        panel
    }

    fn render_destructive_approve_button(
        &self,
        active: &omnia_theme::Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id: gpui::ElementId = "agent-approval-approve".into();
        let pressed = window.use_keyed_state(
            gpui::ElementId::NamedChild(Arc::new(id.clone()), "press".into()),
            cx,
            |_, _| None::<MouseDownEvent>,
        );
        let down = pressed.clone();
        let up = pressed.clone();
        let out = pressed;
        let weak_click = cx.weak_entity();
        let weak_key = cx.weak_entity();
        let ring = theme::color(active.focus_ring);

        no_pointer_focus(
            div()
                .id(id)
                .debug_selector(|| "agent-approval-approve".to_owned())
                .role(Role::Button)
                .aria_label("Approve")
                .track_focus(&self.approve_focus)
                .focus(|style| style.border_color(ring))
                .h(px(TEXT_BUTTON_HEIGHT))
                .px(px(12.0))
                .rounded(px(TEXT_BUTTON_RADIUS))
                .bg(theme::color(active.mark_conflict))
                .border(px(FOCUS_RING_WIDTH))
                .border_color(theme::color(active.mark_conflict))
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                    down.update(cx, |state, _| *state = Some(event.clone()));
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    if up.update(cx, |state, _| state.take()).is_some() {
                        let _ = weak_click.update(cx, |dialog, cx| {
                            dialog.decide(ApprovalDecision::Approve, cx);
                        });
                    }
                })
                .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                    out.update(cx, |state, _| *state = None);
                })
                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                    let s = &event.keystroke;
                    if !s.modifiers.control
                        && !s.modifiers.alt
                        && !s.modifiers.platform
                        && (s.key == "enter" || s.key == "space")
                    {
                        let _ = weak_key.update(cx, |dialog, cx| {
                            dialog.decide(ApprovalDecision::Approve, cx);
                        });
                        cx.stop_propagation();
                    }
                })
                .child(
                    Icon::new("alert-triangle")
                        .size(px(TEXT_BUTTON_ICON_SIZE))
                        .color(active.button_on_primary),
                )
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(12.5))
                        .text_color(theme::color(active.button_on_primary))
                        .child("Approve"),
                ),
        )
    }

    fn render_session_checkbox(
        &self,
        active: &omnia_theme::Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let checked = self.session_auto_approve;
        let id = SharedString::from("agent-approval-session-toggle");
        let pressed = window.use_keyed_state(
            gpui::ElementId::NamedChild(
                Arc::new(gpui::ElementId::Name(id.clone())),
                "press".into(),
            ),
            cx,
            |_, _| None::<MouseDownEvent>,
        );
        let down = pressed.clone();
        let up = pressed.clone();
        let out = pressed;
        let weak_click = cx.weak_entity();
        let weak_key = cx.weak_entity();
        let ring = theme::color(active.focus_ring);
        let box_bg = if checked {
            theme::color(active.button_primary)
        } else {
            theme::color(active.bg_panel)
        };
        let box_border = if checked {
            theme::color(active.button_primary)
        } else {
            theme::color(active.text_secondary)
        };

        no_pointer_focus(
            div()
                .id(id)
                .debug_selector(|| "agent-approval-session-toggle".to_owned())
                .role(Role::CheckBox)
                .aria_label("Approve undoable edits for this session")
                .track_focus(&self.session_toggle_focus)
                .focus(|style| style.border_color(ring))
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(theme::color(active.rule))
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                    down.update(cx, |state, _| *state = Some(event.clone()));
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    if up.update(cx, |state, _| state.take()).is_some() {
                        let _ = weak_click.update(cx, |dialog, cx| {
                            dialog.toggle_session_auto_approve(cx);
                        });
                    }
                })
                .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                    out.update(cx, |state, _| *state = None);
                })
                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                    let s = &event.keystroke;
                    if !s.modifiers.control
                        && !s.modifiers.alt
                        && !s.modifiers.platform
                        && s.key == "space"
                    {
                        let _ = weak_key.update(cx, |dialog, cx| {
                            dialog.toggle_session_auto_approve(cx);
                        });
                        cx.stop_propagation();
                    }
                })
                .child(
                    div()
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(px(4.0))
                        .bg(box_bg)
                        .border_1()
                        .border_color(box_border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(checked, |bx| {
                            bx.child(
                                Icon::new("check")
                                    .size(px(12.0))
                                    .color(active.button_on_primary),
                            )
                        }),
                )
                .child(
                    div()
                        .font_family("Inter")
                        .text_size(px(12.0))
                        .text_color(theme::color(active.text_primary))
                        .child("Approve undoable edits for this session"),
                ),
        )
    }
}

impl Render for AgentApprovalDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let heading = self.prompt.static_heading();
        let icon_token = if self.prompt.tier == Tier::Destructive {
            active.mark_conflict
        } else {
            active.stage_select
        };
        let target_meta = SharedString::from(format!(
            "{}  ·  rev {}",
            self.prompt.doc_id, self.prompt.base_revision
        ));
        let queue_badge = (self.prompt.queue_total > 1).then(|| {
            SharedString::from(format!(
                "{} of {}",
                self.prompt.queue_position, self.prompt.queue_total
            ))
        });

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(
                        Icon::new(self.prompt.header_icon())
                            .size(px(18.0))
                            .color(icon_token),
                    )
                    .child(
                        div()
                            .id("agent-approval-title")
                            .debug_selector(|| "agent-approval-title".to_owned())
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label(heading)
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.0))
                            .text_color(theme::color(active.text_primary))
                            .child(heading),
                    ),
            )
            .when_some(queue_badge, |row, badge| {
                row.child(
                    div()
                        .id("agent-approval-queue-badge")
                        .debug_selector(|| "agent-approval-queue-badge".to_owned())
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(999.0))
                        .bg(theme::color(active.bg_panel))
                        .border_1()
                        .border_color(theme::color(active.rule))
                        .font_family("Inter")
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(11.0))
                        .text_color(theme::color(active.text_primary))
                        .child(badge),
                )
            });

        let target_row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .id("agent-approval-tab-name")
                    .debug_selector(|| "agent-approval-tab-name".to_owned())
                    .min_w_0()
                    .overflow_hidden()
                    .font_family("Inter")
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(13.0))
                    .text_color(theme::color(active.text_primary))
                    .child(self.prompt.tab_name.clone()),
            )
            .child(
                div()
                    .id("agent-approval-doc-meta")
                    .debug_selector(|| "agent-approval-doc-meta".to_owned())
                    .font_family("Source Code Pro")
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_secondary))
                    .child(target_meta),
            );

        let verify_row = Self::info_panel(active)
            .child(
                div()
                    .id("agent-approval-id")
                    .debug_selector(|| "agent-approval-id".to_owned())
                    .font_family("Source Code Pro")
                    .text_size(px(11.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(SharedString::from(format!(
                        "ID: {}",
                        self.prompt.approval_id
                    ))),
            )
            .child(
                div()
                    .id("agent-approval-digest")
                    .debug_selector(|| "agent-approval-digest".to_owned())
                    .min_w_0()
                    .overflow_hidden()
                    .font_family("Source Code Pro")
                    .text_size(px(11.0))
                    .text_color(theme::color(active.text_primary))
                    .child(SharedString::from(format!(
                        "Digest: {}",
                        self.prompt.effect_digest
                    ))),
            );

        let approve_control: gpui::AnyElement = if self.prompt.tier == Tier::Destructive {
            self.render_destructive_approve_button(active, window, cx)
                .into_any_element()
        } else {
            TextButton::new("agent-approval-approve", "Approve")
                .variant(ButtonVariant::Primary)
                .focus_handle(&self.approve_focus)
                .on_click(cx.listener(|dialog, _, _, cx| {
                    dialog.decide(ApprovalDecision::Approve, cx);
                }))
                .into_any_element()
        };

        let buttons = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(8.0))
            .pt(px(2.0))
            .child(
                TextButton::new("agent-approval-reject", "Reject")
                    .variant(ButtonVariant::Plain)
                    .focus_handle(&self.reject_focus)
                    .on_click(cx.listener(|dialog, _, _, cx| {
                        dialog.decide(ApprovalDecision::Reject, cx);
                    })),
            )
            .child(approve_control);

        let mut card = dialog_card("dialog-agent-approval", heading, active)
            .w(px(DIALOG_WIDTH))
            .child(header)
            .child(target_row)
            .child(self.render_detail(active))
            .child(verify_row);

        let has_toggle = self.prompt.tier == Tier::Edit;
        if has_toggle {
            card = card.child(self.render_session_checkbox(active, window, cx));
        }
        card = card.child(buttons);

        let (handles, safe_index) = if has_toggle {
            (
                vec![
                    self.session_toggle_focus.clone(),
                    self.reject_focus.clone(),
                    self.approve_focus.clone(),
                ],
                1,
            )
        } else {
            (
                vec![self.reject_focus.clone(), self.approve_focus.clone()],
                0,
            )
        };
        let weak_activate = cx.weak_entity();
        let weak_cancel = cx.weak_entity();
        attach_dialog_nav(
            card,
            handles,
            safe_index,
            move |idx, cx| {
                let _ = weak_activate.update(cx, |dialog, cx| {
                    if has_toggle && idx == 0 {
                        dialog.toggle_session_auto_approve(cx);
                    } else if (has_toggle && idx == 1) || (!has_toggle && idx == 0) {
                        dialog.decide(ApprovalDecision::Reject, cx);
                    } else {
                        dialog.decide(ApprovalDecision::Approve, cx);
                    }
                });
            },
            move |cx| {
                let _ = weak_cancel.update(cx, |dialog, cx| {
                    dialog.decide(ApprovalDecision::Reject, cx);
                });
            },
        )
    }
}

// ---------------------------------------------------------------------------
// Async oneshot helper (zero external crates)
// ---------------------------------------------------------------------------

struct OneshotInner<T> {
    value: Option<T>,
    closed: bool,
    waker: Option<Waker>,
}

struct OneshotSender<T> {
    inner: Arc<Mutex<OneshotInner<T>>>,
}

impl<T> OneshotSender<T> {
    fn send(self, value: T) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.value = Some(value);
            if let Some(waker) = guard.waker.take() {
                waker.wake();
            }
        }
    }
}

impl<T> Drop for OneshotSender<T> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.closed = true;
            if let Some(waker) = guard.waker.take() {
                waker.wake();
            }
        }
    }
}

struct OneshotReceiver<T> {
    inner: Arc<Mutex<OneshotInner<T>>>,
}

impl<T> Future for OneshotReceiver<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        let mut guard = self.inner.lock().expect("oneshot mutex poisoned");
        if let Some(value) = guard.value.take() {
            Poll::Ready(Some(value))
        } else if guard.closed {
            Poll::Ready(None)
        } else {
            guard.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

fn oneshot<T>() -> (OneshotSender<T>, OneshotReceiver<T>) {
    let inner = Arc::new(Mutex::new(OneshotInner {
        value: None,
        closed: false,
        waker: None,
    }));
    (
        OneshotSender {
            inner: inner.clone(),
        },
        OneshotReceiver { inner },
    )
}

struct DropCancelGuard {
    pending_id: u64,
    ticket: Ticket,
    completed: bool,
    cancel: CancelToken,
    host: WeakEntity<crate::AgentHost>,
    app: AsyncApp,
}

/// Closes a log item whose task is dropped before its first poll, when no [`DropCancelGuard`]
/// exists yet. It touches only the log: the request itself never started (AINV15).
struct UnstartedTicket(Option<(Ticket, WeakEntity<crate::AgentHost>, AsyncApp)>);

impl UnstartedTicket {
    fn new(ticket: Ticket, cx: &Context<crate::AgentHost>) -> Self {
        Self(Some((ticket, cx.weak_entity(), cx.to_async())))
    }

    /// The task runs now and closes the item itself.
    fn start(mut self) {
        self.0 = None;
    }
}

impl Drop for UnstartedTicket {
    fn drop(&mut self) {
        let Some((ticket, host, app)) = self.0.take() else {
            return;
        };
        app.spawn(async move |cx| {
            let _ = host.update(cx, |host, cx| {
                host.activity
                    .close(ticket, ActivityOutcome::Cancelled, None);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Drop for DropCancelGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.cancel.cancel(CancelReason::Client);
            let pending_id = self.pending_id;
            let ticket = self.ticket;
            let host = self.host.clone();
            self.app
                .spawn(async move |cx| {
                    let _ = host.update(cx, |host, cx| {
                        host.cancel_pending_approval(pending_id, CancelReason::Client, cx);
                        // Still open when the request was dropped before it reached the queue.
                        host.activity
                            .fail(ticket, &AgentError::new(ErrorKind::Cancelled));
                        cx.notify();
                    });
                })
                .detach();
        }
    }
}

// ---------------------------------------------------------------------------
// Idempotency cache for app-intercepted requests (IDEMPOTENCY_CACHE_ENTRIES)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct TerminalCacheEntry {
    key: String,
    canonical_request_json: String,
    op: OpName,
    response: Response,
}

#[derive(Default, Debug)]
struct TerminalKeyCache {
    entries: VecDeque<TerminalCacheEntry>,
}

impl TerminalKeyCache {
    fn lookup(&self, key: &str, canonical_json: &str) -> Option<Response> {
        let entry = self.entries.iter().find(|e| e.key == key)?;
        if entry.canonical_request_json == canonical_json {
            Some(entry.response.clone())
        } else {
            Some(err_response(
                None,
                None,
                AgentError::new(ErrorKind::IdempotencyConflict),
            ))
        }
    }

    fn status(&self, key: &str) -> Option<RequestStatus> {
        let entry = self.entries.iter().find(|e| e.key == key)?;
        Some(match entry.response.outcome() {
            Ok(_) => {
                let rev = entry.response.revision().unwrap_or(0);
                RequestStatus::Applied(
                    StoredResponse::new(entry.op, rev, entry.response.clone())
                        .expect("only keyed successes store Applied"),
                )
            }
            Err(error) => RequestStatus::Failed {
                error: error.clone(),
            },
        })
    }

    fn record(
        &mut self,
        key: String,
        canonical_request_json: String,
        op: OpName,
        response: &Response,
    ) {
        let store = match response.outcome() {
            Ok(_) => true,
            Err(err) => !err.retryable(),
        };
        if !store || self.entries.iter().any(|e| e.key == key) {
            return;
        }
        let cap = usize::try_from(IDEMPOTENCY_CACHE_ENTRIES).unwrap_or(usize::MAX);
        while self.entries.len() >= cap {
            self.entries.pop_front();
        }
        self.entries.push_back(TerminalCacheEntry {
            key,
            canonical_request_json,
            op,
            response: response.clone(),
        });
    }
}

// ---------------------------------------------------------------------------
// Pending queue & per-session approval state
// ---------------------------------------------------------------------------

#[derive(Default, Debug)]
struct SessionApprovalState {
    tier1_store: ApprovalStore,
    /// Opt-in session-scoped Tier-1 auto-approve (`AQ7`): false at every session start,
    /// memory-only, never persisted to `prefs.ron`.
    tier1_auto_approve: bool,
    terminal_cache: TerminalKeyCache,
}

enum PendingWork {
    Apply {
        request: Request,
        op_count: usize,
        op_breakdown: Vec<EditOpCount>,
        diff_summary: DiffSummary,
        preview_id: PreviewId,
        reply: OneshotSender<Response>,
    },
    ApplyJobCommit {
        job_id: JobId,
        command: Command,
        op_count: usize,
        op_breakdown: Vec<EditOpCount>,
        diff_summary: DiffSummary,
        preview_id: PreviewId,
        total_steps: u64,
    },
    Undo {
        request: Request,
        action_label: Option<SharedString>,
        reply: OneshotSender<Response>,
    },
    Redo {
        request: Request,
        action_label: Option<SharedString>,
        reply: OneshotSender<Response>,
    },
    Save {
        args: SaveArgs,
        overwrite: bool,
        display_path: SharedString,
        reply: OneshotSender<Response>,
    },
    Close {
        args: CloseArgs,
        reply: OneshotSender<Response>,
    },
}

struct QueuedApproval {
    pending_id: u64,
    /// The activity log item this request closes (A6.1).
    ticket: Ticket,
    session: SessionId,
    doc_id: DocId,
    target_document: WeakEntity<Document>,
    tab_name: SharedString,
    base_revision: u64,
    base_lineage: DocLineage,
    approval_id: String,
    effect: Effect,
    effect_digest: String,
    tier: Tier,
    ghost: Option<AgentPreviewGhost>,
    cancel: CancelToken,
    wire_key: Option<(String, String, OpName)>,
    work: PendingWork,
}

impl QueuedApproval {
    fn prompt(&self, queue_position: usize, queue_total: usize) -> ApprovalPrompt {
        let detail = match &self.work {
            PendingWork::Apply {
                op_count,
                op_breakdown,
                diff_summary,
                ..
            }
            | PendingWork::ApplyJobCommit {
                op_count,
                op_breakdown,
                diff_summary,
                ..
            } => ApprovalPromptDetail::Edit {
                op_count: *op_count,
                op_breakdown: op_breakdown.clone(),
                diff: *diff_summary,
            },
            PendingWork::Undo { action_label, .. } => ApprovalPromptDetail::HistoryStep {
                is_undo: true,
                action_label: action_label.clone(),
            },
            PendingWork::Redo { action_label, .. } => ApprovalPromptDetail::HistoryStep {
                is_undo: false,
                action_label: action_label.clone(),
            },
            PendingWork::Save {
                overwrite,
                display_path,
                ..
            } => ApprovalPromptDetail::Save {
                display_path: display_path.clone(),
                overwrite: *overwrite,
                warning: "This will overwrite an existing file on disk.",
            },
            PendingWork::Close { .. } => ApprovalPromptDetail::DiscardUnsaved {
                unsaved_warning: "Closing will discard unsaved schematic changes.",
            },
        };
        ApprovalPrompt {
            approval_id: SharedString::from(self.approval_id.clone()),
            tier: self.tier,
            effect: self.effect,
            effect_digest: SharedString::from(self.effect_digest.clone()),
            doc_id: self.doc_id,
            base_revision: self.base_revision,
            tab_name: self.tab_name.clone(),
            queue_position,
            queue_total,
            detail,
        }
    }

    fn job_id(&self) -> Option<JobId> {
        match &self.work {
            PendingWork::ApplyJobCommit { job_id, .. } => Some(*job_id),
            _ => None,
        }
    }

    fn is_tier1(&self) -> bool {
        self.tier == Tier::Edit
    }
}

struct ActiveApproval {
    item: QueuedApproval,
    dialog: Entity<AgentApprovalDialog>,
    _subs: Vec<Subscription>,
}

pub(crate) struct SettleContext<'a> {
    service: &'a mut AgentService<AppDocHost>,
    names: &'a mut NewTabNames,
    workspace: Option<&'a Entity<Workspace>>,
    window: AnyWindowHandle,
}

/// App-mode approval queue, active modal lifecycle, and session state (`mcp-plan.md` §11.6.4).
pub(crate) struct ApprovalCoordinator {
    next_pending_id: u64,
    shell: Option<WeakEntity<Shell>>,
    host_self: Option<WeakEntity<crate::AgentHost>>,
    async_app: Option<AsyncApp>,
    sessions: std::collections::BTreeMap<SessionId, SessionApprovalState>,
    queue: VecDeque<QueuedApproval>,
    active: Option<ActiveApproval>,
    gesture_subs: Vec<Subscription>,
}

impl Default for ApprovalCoordinator {
    fn default() -> Self {
        Self {
            next_pending_id: 1,
            shell: None,
            host_self: None,
            async_app: None,
            sessions: std::collections::BTreeMap::new(),
            queue: VecDeque::new(),
            active: None,
            gesture_subs: Vec::new(),
        }
    }
}

impl ApprovalCoordinator {
    pub(crate) fn set_shell(
        &mut self,
        shell: WeakEntity<Shell>,
        host_self: WeakEntity<crate::AgentHost>,
        app: AsyncApp,
    ) {
        self.shell = Some(shell);
        self.host_self = Some(host_self);
        self.async_app = Some(app);
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty()
    }

    pub(crate) fn open_session(&mut self, session: SessionId) {
        self.sessions
            .insert(session, SessionApprovalState::default());
    }

    pub(crate) fn close_session(
        &mut self,
        session: SessionId,
        mut settle: SettleContext<'_>,
        cx: &mut App,
    ) {
        self.sessions.remove(&session);
        let mut removed = Vec::new();
        if self
            .active
            .as_ref()
            .is_some_and(|act| act.item.session == session)
            && let Some(act) = self.active.take()
        {
            Self::dismiss_active_ui(
                act.item.target_document.clone(),
                self.shell.as_ref(),
                settle.window,
                cx,
            );
            removed.push(act.item);
        }
        let mut retained = VecDeque::with_capacity(self.queue.len());
        while let Some(item) = self.queue.pop_front() {
            if item.session == session {
                removed.push(item);
            } else {
                retained.push_back(item);
            }
        }
        self.queue = retained;
        for item in removed {
            settle_item_error(
                item,
                AgentError::new(ErrorKind::Cancelled),
                CancelReason::System,
                &mut settle,
                cx,
            );
        }
    }

    /// Fallback session teardown when called synchronously without `&mut App`.
    pub(crate) fn mark_session_closed_async(&mut self, session: SessionId) {
        let had_auto_approve = self
            .sessions
            .remove(&session)
            .is_some_and(|s| s.tier1_auto_approve);
        if had_auto_approve
            && let (Some(app), Some(host)) = (self.async_app.clone(), self.host_self.clone())
        {
            app.spawn(async move |cx| {
                let _ = host.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        let active_matches = self
            .active
            .as_ref()
            .is_some_and(|act| act.item.session == session);
        if let Some(act) = self.active.as_mut()
            && act.item.session == session
        {
            act.item.cancel.cancel(CancelReason::System);
        }
        let mut retained = VecDeque::with_capacity(self.queue.len());
        while let Some(item) = self.queue.pop_front() {
            if item.session == session {
                item.cancel.cancel(CancelReason::System);
                Self::send_error_only(item, AgentError::new(ErrorKind::Cancelled));
            } else {
                retained.push_back(item);
            }
        }
        self.queue = retained;
        if active_matches
            && let (Some(app), Some(host)) = (self.async_app.clone(), self.host_self.clone())
        {
            app.spawn(async move |cx| {
                let _ = host.update(cx, |host, cx| {
                    host.dismiss_active_cancelled_session(session, cx);
                });
            })
            .detach();
        }
    }

    pub(crate) fn is_session_tier1_auto_approve(&self, session: SessionId) -> bool {
        self.sessions
            .get(&session)
            .is_some_and(|s| s.tier1_auto_approve)
    }

    pub(crate) fn set_session_tier1_auto_approve(&mut self, session: SessionId, enabled: bool) {
        if let Some(state) = self.sessions.get_mut(&session) {
            state.tier1_auto_approve = enabled;
        }
    }

    pub(crate) fn any_tier1_auto_approve(&self) -> bool {
        self.sessions.values().any(|s| s.tier1_auto_approve)
    }

    fn clear_tier1_auto_approve(&mut self) {
        for state in self.sessions.values_mut() {
            state.tier1_auto_approve = false;
        }
    }

    pub(crate) fn pending_count(&self, session: SessionId) -> usize {
        let active = usize::from(
            self.active
                .as_ref()
                .is_some_and(|act| act.item.session == session),
        );
        active
            + self
                .queue
                .iter()
                .filter(|item| item.session == session)
                .count()
    }

    pub(crate) fn active_dialog(&self) -> Option<Entity<AgentApprovalDialog>> {
        self.active.as_ref().map(|act| act.dialog.clone())
    }

    pub(crate) fn lookup_terminal_cache(
        &self,
        session: SessionId,
        key: &str,
        canonical_json: &str,
    ) -> Option<Response> {
        self.sessions
            .get(&session)?
            .terminal_cache
            .lookup(key, canonical_json)
    }

    pub(crate) fn lookup_request_status(
        &self,
        session: SessionId,
        key: &str,
    ) -> Option<RequestStatus> {
        self.sessions.get(&session)?.terminal_cache.status(key)
    }

    fn alloc_pending_id(&mut self) -> u64 {
        let id = self.next_pending_id;
        self.next_pending_id = self.next_pending_id.wrapping_add(1).max(1);
        id
    }

    fn issue_tier1_challenge(
        &mut self,
        session: SessionId,
        policy: &Policy,
        effect: &GuardedEffect,
    ) -> Result<(String, String), AgentError> {
        let state = self.sessions.entry(session).or_default();
        let err = state
            .tier1_store
            .verify(policy, effect, None)
            .err()
            .ok_or_else(|| {
                AgentError::with_message(ErrorKind::Internal, "expected tier 1 RequireEcho")
            })?;
        match &err.kind {
            ErrorKind::ApprovalRequired {
                approval_id,
                effect_digest,
                ..
            } => Ok((approval_id.clone(), effect_digest.clone())),
            _ => Err(err),
        }
    }

    fn check_and_consume_tier1(
        &mut self,
        session: SessionId,
        policy: &Policy,
        effect: &GuardedEffect,
        approval_id: &str,
        effect_digest: &str,
    ) -> Result<(), AgentError> {
        let state = self.sessions.entry(session).or_default();
        let echo = ApprovalEcho {
            approval_id: approval_id.to_owned(),
            effect_digest: effect_digest.to_owned(),
        };
        let grant = state.tier1_store.verify(policy, effect, Some(&echo))?;
        state.tier1_store.consume(grant);
        Ok(())
    }

    pub(crate) fn drop_tier1_challenge(&mut self, session: SessionId, approval_id: &str) {
        let still_referenced =
            self.active.as_ref().is_some_and(|act| {
                act.item.session == session && act.item.approval_id == approval_id
            }) || self
                .queue
                .iter()
                .any(|queued| queued.session == session && queued.approval_id == approval_id);
        if still_referenced {
            return;
        }
        if let Some(state) = self.sessions.get_mut(&session) {
            state.tier1_store.consume(Some(approval_id.to_owned()));
        }
    }

    pub(crate) fn record_terminal_response(
        &mut self,
        session: SessionId,
        wire_key: Option<&(String, String, OpName)>,
        response: &Response,
    ) {
        let Some((key, canonical, op)) = wire_key else {
            return;
        };
        let store = match response.outcome() {
            Ok(_) => true,
            Err(err) => !err.retryable(),
        };
        if !store {
            return;
        }
        self.sessions
            .entry(session)
            .or_default()
            .terminal_cache
            .record(key.clone(), canonical.clone(), *op, response);
    }

    fn dismiss_active_ui(
        target_doc: WeakEntity<Document>,
        shell: Option<&WeakEntity<Shell>>,
        window: AnyWindowHandle,
        cx: &mut App,
    ) {
        if let Some(doc) = target_doc.upgrade()
            && let Some(overlay) = doc.read(cx).canvas().read(cx).overlay()
        {
            overlay.update(cx, |o, cx| o.set_agent_ghost(None, cx));
        }
        if let Some(shell) = shell.and_then(WeakEntity::upgrade) {
            let _ = window.update(cx, |_, window, cx| {
                shell.update(cx, |shell, cx| {
                    shell.close_agent_approval_dialog(window, cx)
                });
            });
        }
    }

    fn send_error_only(item: QueuedApproval, error: AgentError) {
        let doc_id = Some(item.doc_id);
        let rev = Some(item.base_revision);
        match item.work {
            PendingWork::Apply { reply, .. }
            | PendingWork::Undo { reply, .. }
            | PendingWork::Redo { reply, .. }
            | PendingWork::Save { reply, .. }
            | PendingWork::Close { reply, .. } => {
                reply.send(err_response(doc_id, rev, error));
            }
            PendingWork::ApplyJobCommit { .. } => {}
        }
    }
}

fn err_response(doc_id: Option<DocId>, revision: Option<u64>, error: AgentError) -> Response {
    let mut r_opt = revision;
    if doc_id.is_none() {
        r_opt = None;
    }
    Response::new(doc_id, r_opt, Err(error)).expect("valid error response")
}

fn ok_response(doc_id: DocId, revision: u64, output: Output) -> Response {
    Response::new(Some(doc_id), Some(revision), Ok(output)).expect("valid ok response")
}

fn sanitize_wire_request(req: &Request) -> Request {
    let (op, key) = req.clone().into_parts();
    let sanitized_op = match op {
        Operation::Save(mut args) => {
            args.approval = None;
            Operation::Save(args)
        }
        Operation::Close(mut args) => {
            args.approval = None;
            Operation::Close(args)
        }
        other => other,
    };
    Request::new(sanitized_op, key).expect("sanitized request remains valid")
}

fn sanitize_without_key(op: Operation) -> Request {
    Request::new(op, None).expect("unkeyed request remains valid")
}

/// Whether app mode sends `op` through the approval pipeline.
const fn needs_approval_gate(op: &Operation) -> bool {
    matches!(
        op,
        Operation::Apply(_)
            | Operation::ApplyJob(_)
            | Operation::Undo(_)
            | Operation::Redo(_)
            | Operation::Save(_)
            | Operation::Close(_)
    )
}

fn workspace_has_active_gesture(ws: &Workspace, cx: &App) -> bool {
    if ws.splitter_dragging()
        || ws
            .instrument_layer()
            .is_some_and(|layer| layer.read(cx).is_dragging())
    {
        return true;
    }
    ws.documents()
        .iter()
        .any(|doc| GestureGate::is_active(ws, doc, cx))
}

/// The session a gated request came from and the log item it closes.
#[derive(Clone, Copy)]
struct Caller {
    session: SessionId,
    ticket: Ticket,
}

struct HistoryApprovalReq {
    ticket: Ticket,
    session: SessionId,
    req: Request,
    doc_id: DocId,
    expected_revision: u64,
    is_undo: bool,
    wire_key: Option<(String, String, OpName)>,
    cancel: CancelToken,
}

/// Coordinates app-mode approval requests on `AgentHost` cleanly across UI and background turns.
impl crate::AgentHost {
    /// Connects this host to `shell` and returns the shell attachment hook (`mcp-plan.md` §11.6.4).
    pub fn set_shell(&mut self, shell: WeakEntity<Shell>, cx: &mut Context<Self>) {
        let weak_host = cx.weak_entity();
        self.approval
            .set_shell(shell.clone(), weak_host.clone(), cx.to_async());
        if let (Some(shell), Some(host)) = (shell.upgrade(), weak_host.upgrade()) {
            let on = self.any_tier1_auto_approve();
            shell.update(cx, |shell, cx| shell.attach_agent_host(&host, on, cx));
        }
    }

    pub(crate) fn dismiss_active_cancelled_session(
        &mut self,
        session: SessionId,
        cx: &mut Context<Self>,
    ) {
        if self
            .approval
            .active
            .as_ref()
            .is_some_and(|act| act.item.session == session)
            && let Some(act) = self.approval.active.take()
        {
            ApprovalCoordinator::dismiss_active_ui(
                act.item.target_document.clone(),
                self.approval.shell.as_ref(),
                self.window(),
                cx,
            );
            self.settle_error_item(
                act.item,
                AgentError::new(ErrorKind::Cancelled),
                CancelReason::System,
                cx,
            );
            self.pump_approvals(cx);
        }
    }

    fn settle_error_item(
        &mut self,
        item: QueuedApproval,
        error: AgentError,
        cancel_reason: CancelReason,
        cx: &mut Context<Self>,
    ) {
        if item.job_id().is_none() {
            self.activity.fail(item.ticket, &error);
            cx.notify();
        }
        if item.is_tier1() {
            self.approval
                .drop_tier1_challenge(item.session, &item.approval_id);
        }
        if item.wire_key.is_some() {
            let resp = err_response(Some(item.doc_id), Some(item.base_revision), error.clone());
            self.approval
                .record_terminal_response(item.session, item.wire_key.as_ref(), &resp);
        }
        let workspace = self.workspace().upgrade();
        let window = self.window();
        let (service, names, _) = self.split_approval_parts();
        let mut ctx = SettleContext {
            service,
            names,
            workspace: workspace.as_ref(),
            window,
        };
        settle_item_error(item, error, cancel_reason, &mut ctx, cx);
        self.settle_logged_jobs(cx);
    }

    /// True if `session` currently has Tier-1 auto-approve enabled in memory (`AQ7`).
    pub fn is_session_tier1_auto_approve(&self, session: SessionId) -> bool {
        self.approval.is_session_tier1_auto_approve(session)
    }

    /// Sets or revokes `session`'s memory-only Tier-1 session auto-approve toggle (`AQ7`).
    pub fn set_session_tier1_auto_approve(
        &mut self,
        session: SessionId,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.approval
            .set_session_tier1_auto_approve(session, enabled);
        cx.notify();
        if let Some(act) = &self.approval.active
            && act.item.session == session
            && act.item.tier == Tier::Edit
        {
            let dialog = act.dialog.clone();
            dialog.update(cx, |d, cx| {
                if d.session_auto_approve() != enabled {
                    d.toggle_session_auto_approve(cx);
                }
            });
        }
        self.pump_approvals(cx);
    }

    /// True while any session has Tier-1 auto-approve on (`AQ7`, A4.6).
    pub fn any_tier1_auto_approve(&self) -> bool {
        self.approval.any_tier1_auto_approve()
    }

    /// Turns Tier-1 auto-approve off for every session (`AQ7`, A4.6). Edits still queued ask when
    /// they reach the front; one already committed stays. An open edit dialog's checkbox is
    /// cleared too, so approving it cannot turn the session's flag back on.
    ///
    /// Never pumps the queue: `Shell` calls this from its own update, and pumping reads `Shell`.
    pub fn clear_tier1_auto_approve(&mut self, cx: &mut Context<Self>) {
        self.approval.clear_tier1_auto_approve();
        if let Some(dialog) = self.approval.active_dialog() {
            dialog.update(cx, |dialog, cx| {
                if dialog.session_auto_approve() {
                    dialog.toggle_session_auto_approve(cx);
                }
            });
        }
        cx.notify();
    }

    /// Currently active modal [`AgentApprovalDialog`], if one is open in `Shell`.
    pub fn active_approval_dialog(&self) -> Option<Entity<AgentApprovalDialog>> {
        self.approval.active_dialog()
    }

    /// Number of active + queued approval requests for `session`.
    pub fn pending_approval_count(&self, session: SessionId) -> usize {
        self.approval.pending_count(session)
    }

    /// True if any approval dialog or queued approval is waiting.
    pub fn has_pending_approvals(&self) -> bool {
        self.approval.has_pending()
    }

    /// Ends `session` cleanly and immediately dismisses any active dialog or ghost for it.
    pub fn detach_session(&mut self, session: SessionId, cx: &mut Context<Self>) -> bool {
        self.sessions.retain(|s| *s != session);
        self.attached_sessions.remove(&session);
        let workspace = self.workspace().upgrade();
        let window = self.window();
        let keep: BTreeSet<omnia_agent::DocHandle> = self
            .sessions
            .iter()
            .flat_map(|&s| self.service.session_docs(s).into_iter().map(|d| d.handle))
            .collect();
        let closed = {
            let (service, names, approval) = self.split_approval_parts();
            approval.close_session(
                session,
                SettleContext {
                    service,
                    names,
                    workspace: workspace.as_ref(),
                    window,
                },
                cx,
            );
            service.host_mut().detaching = true;
            service.host_mut().keep_on_detach = keep;
            let closed = service.close_session(session);
            service.host_mut().keep_on_detach.clear();
            service.host_mut().detaching = false;
            closed
        };
        self.activity.detached(session);
        cx.notify();
        self.pump_approvals(cx);
        closed
    }

    /// Cancels a queued or active approval request identified by `pending_id`.
    pub(crate) fn cancel_pending_approval(
        &mut self,
        pending_id: u64,
        reason: CancelReason,
        cx: &mut Context<Self>,
    ) {
        let window = self.window();
        if self
            .approval
            .active
            .as_ref()
            .is_some_and(|act| act.item.pending_id == pending_id)
            && let Some(act) = self.approval.active.take()
        {
            ApprovalCoordinator::dismiss_active_ui(
                act.item.target_document.clone(),
                self.approval.shell.as_ref(),
                window,
                cx,
            );
            self.settle_error_item(act.item, AgentError::new(ErrorKind::Cancelled), reason, cx);
            self.pump_approvals(cx);
            return;
        }
        if let Some(pos) = self
            .approval
            .queue
            .iter()
            .position(|item| item.pending_id == pending_id)
            && let Some(item) = self.approval.queue.remove(pos)
        {
            self.settle_error_item(item, AgentError::new(ErrorKind::Cancelled), reason, cx);
            self.refresh_active_queue_badge(cx);
        }
    }

    /// Cancels any active or queued detached `ApplyJob` approval matching `(session, job_id)`.
    pub(crate) fn cancel_job_approval(
        &mut self,
        session: SessionId,
        job_id: JobId,
        reason: CancelReason,
        cx: &mut Context<Self>,
    ) {
        let window = self.window();
        if self
            .approval
            .active
            .as_ref()
            .is_some_and(|act| act.item.session == session && act.item.job_id() == Some(job_id))
            && let Some(act) = self.approval.active.take()
        {
            ApprovalCoordinator::dismiss_active_ui(
                act.item.target_document.clone(),
                self.approval.shell.as_ref(),
                window,
                cx,
            );
            self.settle_error_item(act.item, AgentError::new(ErrorKind::Cancelled), reason, cx);
            self.pump_approvals(cx);
            return;
        }
        if let Some(pos) = self
            .approval
            .queue
            .iter()
            .position(|item| item.session == session && item.job_id() == Some(job_id))
            && let Some(item) = self.approval.queue.remove(pos)
        {
            self.settle_error_item(item, AgentError::new(ErrorKind::Cancelled), reason, cx);
            self.refresh_active_queue_badge(cx);
        }
    }

    /// Cancels any active or queued approvals whose [`CancelToken`] has been tripped.
    pub fn sweep_cancelled_approvals(&mut self, cx: &mut Context<Self>) {
        if let Some(reason) = self
            .approval
            .active
            .as_ref()
            .and_then(|act| act.item.cancel.reason())
            && let Some(act) = self.approval.active.take()
        {
            ApprovalCoordinator::dismiss_active_ui(
                act.item.target_document.clone(),
                self.approval.shell.as_ref(),
                self.window(),
                cx,
            );
            self.settle_error_item(act.item, AgentError::new(ErrorKind::Cancelled), reason, cx);
        }
        let mut retained = VecDeque::with_capacity(self.approval.queue.len());
        let mut removed = Vec::new();
        while let Some(item) = self.approval.queue.pop_front() {
            if let Some(reason) = item.cancel.reason() {
                removed.push((item, reason));
            } else {
                retained.push_back(item);
            }
        }
        self.approval.queue = retained;
        for (item, reason) in removed {
            self.settle_error_item(item, AgentError::new(ErrorKind::Cancelled), reason, cx);
        }
        self.refresh_active_queue_badge(cx);
        self.pump_approvals(cx);
    }

    /// Defers the active [`AgentApprovalDialog`] back to the front of the FIFO queue when an
    /// urgent user modal (`CloseDirty`, `QuitDirty`, or `FileError`) takes precedence (§11.6.4).
    /// Called by [`Shell`] after it closes its own modal layer so no re-entrant `Shell` update runs.
    pub(crate) fn defer_active_approval_for_urgent_modal(&mut self, cx: &mut Context<Self>) {
        let Some(act) = self.approval.active.take() else {
            return;
        };
        if let Some(doc) = act.item.target_document.upgrade()
            && let Some(overlay) = doc.read(cx).canvas().read(cx).overlay()
        {
            overlay.update(cx, |o, cx| o.set_agent_ghost(None, cx));
        }
        self.approval.queue.push_front(act.item);
    }

    /// Rejects all active and queued approvals when the application window quits (`§11.6.4`).
    /// Called by [`Shell`] after it closes its own modal layer so no re-entrant `Shell` update runs.
    pub(crate) fn reject_all_approvals_for_quit(&mut self, cx: &mut Context<Self>) {
        if let Some(act) = self.approval.active.take() {
            if let Some(doc) = act.item.target_document.upgrade()
                && let Some(overlay) = doc.read(cx).canvas().read(cx).overlay()
            {
                overlay.update(cx, |o, cx| o.set_agent_ghost(None, cx));
            }
            self.settle_error_item(
                act.item,
                AgentError::new(ErrorKind::ApprovalDenied),
                CancelReason::System,
                cx,
            );
        }
        while let Some(item) = self.approval.queue.pop_front() {
            self.settle_error_item(
                item,
                AgentError::new(ErrorKind::ApprovalDenied),
                CancelReason::System,
                cx,
            );
        }
    }

    fn refresh_active_queue_badge(&self, cx: &mut Context<Self>) {
        if let Some(act) = &self.approval.active {
            let total = 1 + self.approval.queue.len();
            let dialog = act.dialog.clone();
            dialog.update(cx, |d, cx| d.set_queue_position(1, total, cx));
        }
    }

    /// Runs `submit` in app mode (`Policy::app_policy`) with full two-phase non-blocking preview,
    /// ghost mounting, modal approval queueing, and cooperative client cancellation (`CancelToken`).
    pub(crate) fn submit_app_request(
        &mut self,
        session: SessionId,
        req: Request,
        cancel: CancelToken,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        if !needs_approval_gate(req.op()) {
            return self.submit_ungated_request(session, req, cx);
        }
        let ticket = self.begin_request(session, &req, cx);
        let mut task = self.submit_gated_request(session, req, cancel, ticket, cx);
        // An answer given at once never reaches the queue, so its log entry is closed here.
        if task.is_ready()
            && let Poll::Ready(response) =
                Pin::new(&mut task).poll(&mut TaskContext::from_waker(Waker::noop()))
        {
            self.finish_request(ticket, session, &response, cx);
            return Task::ready(response);
        }
        task
    }

    fn submit_ungated_request(
        &mut self,
        session: SessionId,
        req: Request,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        let op_name = req.op().name();
        if let Operation::RequestStatus(args) = req.op().clone() {
            let mut resp = self.handle_ungated(session, &req, cx);
            if let Ok(Output::RequestStatus(RequestStatus::NotRun)) = resp.outcome()
                && let Some(cached) = self
                    .approval
                    .lookup_request_status(session, &args.idempotency_key)
            {
                resp = ok_response_status(cached);
            }
            return Task::ready(resp);
        }
        if op_name == OpName::JobCancel
            && let Operation::JobCancel(args) = req.op().clone()
        {
            self.cancel_job_approval(session, args.job_id, CancelReason::Client, cx);
            let resp = self.handle_ungated(session, &req, cx);
            return Task::ready(resp);
        }

        cx.spawn(async move |this, cx| {
            this.update(cx, |host, cx| host.handle_ungated(session, &req, cx))
                .unwrap_or_else(|_| closed_window())
        })
    }

    fn submit_gated_request(
        &mut self,
        session: SessionId,
        req: Request,
        cancel: CancelToken,
        ticket: Ticket,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        let op_name = req.op().name();
        if cancel.is_cancelled() {
            return Task::ready(err_response(
                None,
                None,
                AgentError::new(ErrorKind::Cancelled),
            ));
        }

        let sanitized_req = sanitize_wire_request(&req);
        let canonical_json = sanitized_req.to_json();
        let wire_key = req
            .idempotency_key()
            .map(|k| (k.to_owned(), canonical_json.clone(), op_name));

        // Check app-side terminal key cache first, then AgentService's idempotency cache.
        if let Some((key, canonical, _)) = &wire_key {
            if let Some(cached) = self.approval.lookup_terminal_cache(session, key, canonical) {
                self.activity.set_approval(ticket, Approval::Repeated);
                return Task::ready(cached);
            }
            let status_req = Request::new(
                Operation::RequestStatus(KeyArgs {
                    idempotency_key: key.clone(),
                }),
                None,
            )
            .expect("valid request_status");
            let status_resp = self.handle_internal(session, &status_req, cx);
            if let Ok(Output::RequestStatus(status)) = status_resp.outcome()
                && !matches!(status, RequestStatus::NotRun)
            {
                self.activity.set_approval(ticket, Approval::Repeated);
                let unstarted = UnstartedTicket::new(ticket, cx);
                return cx.spawn(async move |this, cx| {
                    unstarted.start();
                    this.update(cx, |host, cx| {
                        let response = host.handle_internal(session, &sanitized_req, cx);
                        host.finish_request(ticket, session, &response, cx);
                        response
                    })
                    .unwrap_or_else(|_| closed_window())
                });
            }
        }

        // Enforce per-session pending queue capacity (MAX_PENDING_APPROVALS = 64).
        let pending_count = self.approval.pending_count(session);
        if pending_count >= MAX_PENDING_APPROVALS {
            let value = u64::try_from(pending_count + 1).unwrap_or(u64::MAX);
            return Task::ready(err_response(
                None,
                None,
                AgentError::new(ErrorKind::LimitExceeded {
                    limit: Limit::Operations,
                    value,
                }),
            ));
        }

        let caller = Caller { session, ticket };
        match sanitized_req.op().clone() {
            Operation::Apply(args) => {
                self.spawn_apply_approval(caller, sanitized_req, args, wire_key, cancel, cx)
            }
            Operation::ApplyJob(args) => {
                self.spawn_apply_job_approval(caller, args, wire_key, cancel, cx)
            }
            Operation::Undo(args) => self.spawn_history_approval(
                HistoryApprovalReq {
                    ticket,
                    session,
                    req: sanitized_req,
                    doc_id: args.doc_id,
                    expected_revision: args.expected_revision,
                    is_undo: true,
                    wire_key,
                    cancel,
                },
                cx,
            ),
            Operation::Redo(args) => self.spawn_history_approval(
                HistoryApprovalReq {
                    ticket,
                    session,
                    req: sanitized_req,
                    doc_id: args.doc_id,
                    expected_revision: args.expected_revision,
                    is_undo: false,
                    wire_key,
                    cancel,
                },
                cx,
            ),
            Operation::Save(args) => {
                self.spawn_save_approval(caller, sanitized_req, args, wire_key, cancel, cx)
            }
            Operation::Close(args) => {
                self.spawn_close_approval(caller, sanitized_req, args, wire_key, cancel, cx)
            }
            _ => unreachable!("guarded by requires_approval_gate"),
        }
    }

    fn spawn_apply_approval(
        &mut self,
        caller: Caller,
        req: Request,
        args: omnia_agent::schema::ApplyArgs,
        wire_key: Option<(String, String, OpName)>,
        cancel: CancelToken,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        let Caller { session, ticket } = caller;
        let prefs = WiringPrefs::default();
        let symbols = Arc::clone(self.service.symbols());
        let prep = self.turn(cx, |service, _| {
            let doc_id = args.doc_id;
            let Some(handle) = service.doc_handle(session, doc_id) else {
                return Err(Box::new(err_response(
                    None,
                    None,
                    AgentError::new(ErrorKind::DocumentNotFound),
                )));
            };
            let doc_entity = service.host().document(handle);
            let doc = match service.host().doc(handle) {
                Ok(d) => d,
                Err(e) => return Err(Box::new(err_response(Some(doc_id), None, e))),
            };
            let live_rev = doc.revision();
            let live_lineage = doc.lineage();
            if service.host().gesture_active(handle) {
                return Err(Box::new(err_response(
                    Some(doc_id),
                    Some(live_rev),
                    AgentError::new(ErrorKind::UserGestureInProgress),
                )));
            }
            if live_rev != args.expected_revision {
                return Err(Box::new(err_response(
                    Some(doc_id),
                    Some(live_rev),
                    AgentError::new(ErrorKind::StaleRevision {
                        expected: args.expected_revision,
                        actual: live_rev,
                    }),
                )));
            }
            let computed_preview = preview::preview_id(doc_id, live_rev, &args.operations, &prefs);
            if let Some(given) = args.preview_id
                && given != computed_preview
            {
                return Err(Box::new(err_response(
                    Some(doc_id),
                    Some(live_rev),
                    AgentError::new(ErrorKind::PreviewMismatch),
                )));
            }
            let cmd = match ops::to_command(&args.operations, &symbols, &prefs) {
                Ok(cmd) => cmd,
                Err(e) => return Err(Box::new(err_response(Some(doc_id), Some(live_rev), e))),
            };
            let before_fork = doc.fork();
            Ok((
                doc_id,
                doc_entity,
                live_rev,
                live_lineage,
                computed_preview,
                cmd,
                before_fork,
            ))
        });

        let prep = match prep {
            Some(Ok(data)) => data,
            Some(Err(resp)) => {
                self.approval
                    .record_terminal_response(session, wire_key.as_ref(), &resp);
                return Task::ready(*resp);
            }
            None => return Task::ready(closed_window()),
        };

        let (doc_id, doc_entity, live_rev, live_lineage, preview_id, cmd, before_fork) = prep;
        let operations = args.operations.clone();
        let bg = cx.background_executor().clone();
        let (tx, rx) = oneshot();
        let pending_id = self.approval.alloc_pending_id();
        let host_weak = cx.weak_entity();
        let app = cx.to_async();
        let unstarted = UnstartedTicket::new(ticket, cx);

        cx.spawn(async move |this, cx| {
            unstarted.start();
            let mut guard = DropCancelGuard {
                pending_id,
                ticket,
                completed: false,
                cancel: cancel.clone(),
                host: host_weak,
                app,
            };

            let bg_result = bg
                .spawn(async move {
                    let (after, change) =
                        preview::run(&before_fork, cmd).map_err(AgentError::from)?;
                    let diff_res = diff::diff(&before_fork, &after, &change, &symbols)?;
                    let diff_summary = DiffSummary::from_diff(&diff_res, &change);
                    let ghost = build_preview_ghost_for(
                        live_rev,
                        live_lineage,
                        &before_fork,
                        &after,
                        &change,
                        &symbols,
                    );
                    Ok::<_, AgentError>((diff_summary, ghost))
                })
                .await;

            let (diff_summary, ghost) = match bg_result {
                Ok(v) => v,
                Err(e) => {
                    guard.completed = true;
                    let resp = err_response(Some(doc_id), Some(live_rev), e);
                    let _ = this.update(cx, |host, cx| {
                        host.approval
                            .record_terminal_response(session, wire_key.as_ref(), &resp);
                        host.finish_request(ticket, session, &resp, cx);
                    });
                    return resp;
                }
            };

            if cancel.is_cancelled() {
                guard.completed = true;
                let resp = err_response(
                    Some(doc_id),
                    Some(live_rev),
                    AgentError::new(ErrorKind::Cancelled),
                );
                let _ = this.update(cx, |host, cx| {
                    host.approval
                        .record_terminal_response(session, wire_key.as_ref(), &resp);
                    host.finish_request(ticket, session, &resp, cx);
                });
                return resp;
            }

            let op_count = operations.len();
            let op_breakdown = summarize_edit_ops(&operations);
            let enqueue_ok = this.update(cx, |host, cx| {
                let Some(doc_entity) = doc_entity else {
                    let resp = err_response(
                        Some(doc_id),
                        Some(live_rev),
                        AgentError::new(ErrorKind::DocumentNotFound),
                    );
                    host.approval
                        .record_terminal_response(session, wire_key.as_ref(), &resp);
                    tx.send(resp);
                    return;
                };
                if host.approval.pending_count(session) >= MAX_PENDING_APPROVALS {
                    let value =
                        u64::try_from(host.approval.pending_count(session) + 1).unwrap_or(u64::MAX);
                    tx.send(err_response(
                        Some(doc_id),
                        Some(live_rev),
                        AgentError::new(ErrorKind::LimitExceeded {
                            limit: Limit::Operations,
                            value,
                        }),
                    ));
                    return;
                }
                let tab_name = doc_entity.read(cx).name().clone();
                let effect = GuardedEffect::Edit {
                    doc_id,
                    revision: live_rev,
                    preview_id,
                };
                let policy = host.service.policy().clone();
                let (approval_id, effect_digest) = match host
                    .approval
                    .issue_tier1_challenge(session, &policy, &effect)
                {
                    Ok(pair) => pair,
                    Err(e) => {
                        let resp = err_response(Some(doc_id), Some(live_rev), e);
                        host.approval
                            .record_terminal_response(session, wire_key.as_ref(), &resp);
                        tx.send(resp);
                        return;
                    }
                };
                let item = QueuedApproval {
                    pending_id,
                    ticket,
                    session,
                    doc_id,
                    target_document: doc_entity.downgrade(),
                    tab_name,
                    base_revision: live_rev,
                    base_lineage: live_lineage,
                    approval_id,
                    effect: Effect::Edit,
                    effect_digest,
                    tier: Tier::Edit,
                    ghost: Some(ghost),
                    cancel,
                    wire_key: wire_key.clone(),
                    work: PendingWork::Apply {
                        request: req,
                        op_count,
                        op_breakdown,
                        diff_summary,
                        preview_id,
                        reply: tx,
                    },
                };
                host.enqueue_approval(item, cx);
            });

            if enqueue_ok.is_err() {
                guard.completed = true;
                return closed_window();
            }

            let resp = rx.await.unwrap_or_else(closed_window);
            guard.completed = true;
            // Closes the log item only when the request was refused before it was queued.
            let _ = this.update(cx, |host, cx| {
                host.finish_request(ticket, session, &resp, cx);
            });
            resp
        })
    }

    fn spawn_apply_job_approval(
        &mut self,
        caller: Caller,
        args: EditArgs,
        wire_key: Option<(String, String, OpName)>,
        call_cancel: CancelToken,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        let Caller { session, ticket } = caller;
        let total_steps = args.operations.len() as u64 + 1;
        let symbols = Arc::clone(self.service.symbols());
        let prefs = WiringPrefs::default();

        let started = self.turn(cx, |service, _| {
            let doc_id = args.doc_id;
            let Some(handle) = service.doc_handle(session, doc_id) else {
                return Err(Box::new(err_response(
                    None,
                    None,
                    AgentError::new(ErrorKind::DocumentNotFound),
                )));
            };
            let doc_entity = service.host().document(handle);
            let doc = match service.host().doc(handle) {
                Ok(d) => d,
                Err(e) => return Err(Box::new(err_response(Some(doc_id), None, e))),
            };
            let live_rev = doc.revision();
            let live_lineage = doc.lineage();
            if service.host().gesture_active(handle) {
                return Err(Box::new(err_response(
                    Some(doc_id),
                    Some(live_rev),
                    AgentError::new(ErrorKind::UserGestureInProgress),
                )));
            }
            if live_rev != args.expected_revision {
                return Err(Box::new(err_response(
                    Some(doc_id),
                    Some(live_rev),
                    AgentError::new(ErrorKind::StaleRevision {
                        expected: args.expected_revision,
                        actual: live_rev,
                    }),
                )));
            }
            let target = DocTarget::capture(handle, doc);
            let before_fork = doc.fork();
            let init_progress = Some(Progress::new(0, Some(total_steps), "steps"));
            let jobs = service.jobs_mut(session).ok_or_else(|| {
                Box::new(err_response(
                    None,
                    None,
                    AgentError::with_message(ErrorKind::Internal, "no such session"),
                ))
            })?;
            let (job_id, job_cancel) = match jobs.enqueue_detached(Some(target), init_progress) {
                Ok(pair) => pair,
                Err(e) => return Err(Box::new(err_response(Some(doc_id), Some(live_rev), e))),
            };
            let job_state = match jobs.status(job_id) {
                Ok(s) => s,
                Err(e) => return Err(Box::new(err_response(Some(doc_id), Some(live_rev), e))),
            };
            Ok((
                doc_id,
                doc_entity,
                live_rev,
                live_lineage,
                before_fork,
                job_id,
                job_cancel,
                job_state,
            ))
        });

        let (
            doc_id,
            doc_entity,
            live_rev,
            live_lineage,
            before_fork,
            job_id,
            job_cancel,
            job_state,
        ) = match started {
            Some(Ok(data)) => data,
            Some(Err(resp)) => {
                self.approval
                    .record_terminal_response(session, wire_key.as_ref(), &resp);
                return Task::ready(*resp);
            }
            None => return Task::ready(closed_window()),
        };

        let bg = cx.background_executor().clone();
        let operations = args.operations.clone();
        let combined_cancel = job_cancel.clone();
        let call_cancel_watch = call_cancel;
        let pending_id = self.approval.alloc_pending_id();

        cx.spawn(async move |this, cx| {
            // Mark job as running before stepping off-thread.
            let mark_res = this.update(cx, |host, cx| {
                let workspace = host.workspace().upgrade();
                let window = host.window();
                let (service, names, _) = host.split_approval_parts();
                let _ = window.update(cx, |_, window, cx| {
                    let _ =
                        checked_out(service, names, workspace.as_ref(), window, cx, |svc, _| {
                            if let Some(jobs) = svc.jobs_mut(session) {
                                let _ = jobs.mark_running(
                                    job_id,
                                    Some(Progress::new(0, Some(total_steps), "steps")),
                                );
                            }
                        });
                });
            });
            if mark_res.is_err() {
                return;
            }

            let bg_ops = operations.clone();
            let bg_cancel = combined_cancel.clone();
            let bg_call_cancel = call_cancel_watch.clone();
            let bg_symbols = Arc::clone(&symbols);
            let bg_res = bg
                .spawn(async move {
                    if let Some(reason) = bg_call_cancel.reason() {
                        bg_cancel.cancel(reason);
                    }
                    if let Err(reason) = bg_cancel.check() {
                        return Err((None, reason));
                    }
                    let mut cmds = Vec::with_capacity(bg_ops.len());
                    for (idx, op) in bg_ops.iter().enumerate() {
                        if let Some(reason) = bg_call_cancel.reason() {
                            bg_cancel.cancel(reason);
                        }
                        if let Err(reason) = bg_cancel.check() {
                            return Err((None, reason));
                        }
                        let c = ops::edit_command(idx, op, &bg_symbols, &prefs)
                            .map_err(|e| (Some(e), CancelReason::System))?;
                        cmds.push(c);
                    }
                    let cmd = Command::Batch(cmds);
                    let (after, change) = preview::run(&before_fork, cmd.clone())
                        .map_err(|e| (Some(AgentError::from(e)), CancelReason::System))?;
                    let diff_res = diff::diff(&before_fork, &after, &change, &bg_symbols)
                        .map_err(|e| (Some(e), CancelReason::System))?;
                    let diff_summary = DiffSummary::from_diff(&diff_res, &change);
                    let ghost = build_preview_ghost_for(
                        live_rev,
                        live_lineage,
                        &before_fork,
                        &after,
                        &change,
                        &bg_symbols,
                    );
                    let preview_id = preview::preview_id(doc_id, live_rev, &bg_ops, &prefs);
                    Ok((cmd, preview_id, diff_summary, ghost))
                })
                .await;

            match bg_res {
                Err((Some(err), _)) => {
                    let _ = this.update(cx, |host, cx| {
                        host.finish_detached_job_in_turn(
                            session,
                            job_id,
                            ExecutionStop::Failed(err),
                            None,
                            cx,
                        );
                    });
                }
                Err((None, reason)) => {
                    let _ = this.update(cx, |host, cx| {
                        host.finish_detached_job_in_turn(
                            session,
                            job_id,
                            ExecutionStop::Cancelled(reason),
                            None,
                            cx,
                        );
                    });
                }
                Ok((cmd, preview_id, diff_summary, ghost)) => {
                    let _ = this.update(cx, |host, cx| {
                        let Some(doc_entity) = doc_entity else {
                            host.finish_detached_job_in_turn(
                                session,
                                job_id,
                                ExecutionStop::Failed(AgentError::new(ErrorKind::DocumentNotFound)),
                                None,
                                cx,
                            );
                            return;
                        };
                        if host.approval.pending_count(session) >= MAX_PENDING_APPROVALS {
                            let value = u64::try_from(host.approval.pending_count(session) + 1)
                                .unwrap_or(u64::MAX);
                            host.finish_detached_job_in_turn(
                                session,
                                job_id,
                                ExecutionStop::Failed(AgentError::new(ErrorKind::LimitExceeded {
                                    limit: Limit::Operations,
                                    value,
                                })),
                                None,
                                cx,
                            );
                            return;
                        }

                        // Update job progress to `"awaiting approval"`.
                        {
                            let workspace = host.workspace().upgrade();
                            let window = host.window();
                            let (service, names, _) = host.split_approval_parts();
                            let _ = window.update(cx, |_, window, cx| {
                                let _ = checked_out(
                                    service,
                                    names,
                                    workspace.as_ref(),
                                    window,
                                    cx,
                                    |svc, _| {
                                        if let Some(jobs) = svc.jobs_mut(session) {
                                            let _ = jobs.mark_running(
                                                job_id,
                                                Some(Progress {
                                                    completed: total_steps.saturating_sub(1),
                                                    total: Some(total_steps),
                                                    unit: "steps".into(),
                                                    message: Some("awaiting approval".into()),
                                                }),
                                            );
                                        }
                                    },
                                );
                            });
                        }

                        let tab_name = doc_entity.read(cx).name().clone();
                        let effect = GuardedEffect::Edit {
                            doc_id,
                            revision: live_rev,
                            preview_id,
                        };
                        let policy = host.service.policy().clone();
                        let (approval_id, effect_digest) = match host
                            .approval
                            .issue_tier1_challenge(session, &policy, &effect)
                        {
                            Ok(pair) => pair,
                            Err(err) => {
                                host.finish_detached_job_in_turn(
                                    session,
                                    job_id,
                                    ExecutionStop::Failed(err),
                                    None,
                                    cx,
                                );
                                return;
                            }
                        };
                        let op_count = operations.len();
                        let op_breakdown = summarize_edit_ops(&operations);
                        let item = QueuedApproval {
                            pending_id,
                            ticket,
                            session,
                            doc_id,
                            target_document: doc_entity.downgrade(),
                            tab_name,
                            base_revision: live_rev,
                            base_lineage: live_lineage,
                            approval_id,
                            effect: Effect::Edit,
                            effect_digest,
                            tier: Tier::Edit,
                            ghost: Some(ghost),
                            cancel: combined_cancel,
                            wire_key: None,
                            work: PendingWork::ApplyJobCommit {
                                job_id,
                                command: cmd,
                                op_count,
                                op_breakdown,
                                diff_summary,
                                preview_id,
                                total_steps,
                            },
                        };
                        host.enqueue_approval(item, cx);
                    });
                }
            }
        })
        .detach();

        let resp = ok_response(doc_id, live_rev, Output::JobStarted(job_state));
        self.approval
            .record_terminal_response(session, wire_key.as_ref(), &resp);
        Task::ready(resp)
    }

    fn spawn_history_approval(
        &mut self,
        hist: HistoryApprovalReq,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        let HistoryApprovalReq {
            ticket,
            session,
            req,
            doc_id,
            expected_revision,
            is_undo,
            wire_key,
            cancel,
        } = hist;
        let prep = self.turn(cx, |service, _| {
            let Some(handle) = service.doc_handle(session, doc_id) else {
                return Err(Box::new(err_response(
                    None,
                    None,
                    AgentError::new(ErrorKind::DocumentNotFound),
                )));
            };
            let doc_entity = service.host().document(handle);
            let doc = match service.host().doc(handle) {
                Ok(d) => d,
                Err(e) => return Err(Box::new(err_response(Some(doc_id), None, e))),
            };
            let live_rev = doc.revision();
            let live_lineage = doc.lineage();
            if service.host().gesture_active(handle) {
                return Err(Box::new(err_response(
                    Some(doc_id),
                    Some(live_rev),
                    AgentError::new(ErrorKind::UserGestureInProgress),
                )));
            }
            if live_rev != expected_revision {
                return Err(Box::new(err_response(
                    Some(doc_id),
                    Some(live_rev),
                    AgentError::new(ErrorKind::StaleRevision {
                        expected: expected_revision,
                        actual: live_rev,
                    }),
                )));
            }
            let possible = if is_undo {
                doc.can_undo()
            } else {
                doc.can_redo()
            };
            if !possible {
                let kind = if is_undo {
                    ErrorKind::NothingToUndo
                } else {
                    ErrorKind::NothingToRedo
                };
                return Err(Box::new(err_response(
                    Some(doc_id),
                    Some(live_rev),
                    AgentError::new(kind),
                )));
            }
            let action_label = if is_undo {
                doc.undo_label().map(SharedString::from)
            } else {
                doc.redo_label().map(SharedString::from)
            };
            Ok((doc_entity, live_rev, live_lineage, action_label))
        });

        let (doc_entity, live_rev, live_lineage, action_label) = match prep {
            Some(Ok(data)) => data,
            Some(Err(resp)) => {
                self.approval
                    .record_terminal_response(session, wire_key.as_ref(), &resp);
                return Task::ready(*resp);
            }
            None => return Task::ready(closed_window()),
        };

        let Some(doc_entity) = doc_entity else {
            let resp = err_response(
                Some(doc_id),
                Some(live_rev),
                AgentError::new(ErrorKind::DocumentNotFound),
            );
            self.approval
                .record_terminal_response(session, wire_key.as_ref(), &resp);
            return Task::ready(resp);
        };

        let tab_name = doc_entity.read(cx).name().clone();
        let preview_id = history_preview_id(doc_id, live_rev, is_undo);
        let effect = GuardedEffect::Edit {
            doc_id,
            revision: live_rev,
            preview_id,
        };
        let policy = self.service.policy().clone();
        let (approval_id, effect_digest) = match self
            .approval
            .issue_tier1_challenge(session, &policy, &effect)
        {
            Ok(pair) => pair,
            Err(e) => {
                let resp = err_response(Some(doc_id), Some(live_rev), e);
                self.approval
                    .record_terminal_response(session, wire_key.as_ref(), &resp);
                return Task::ready(resp);
            }
        };

        let (tx, rx) = oneshot();
        let pending_id = self.approval.alloc_pending_id();
        let item = QueuedApproval {
            pending_id,
            ticket,
            session,
            doc_id,
            target_document: doc_entity.downgrade(),
            tab_name,
            base_revision: live_rev,
            base_lineage: live_lineage,
            approval_id,
            effect: Effect::Edit,
            effect_digest,
            tier: Tier::Edit,
            // Doc::fork() starts with empty history, so undo/redo opens the approval dialog
            // without preview ghosts (mcp-plan.md §11.6.4).
            ghost: None,
            cancel: cancel.clone(),
            wire_key,
            work: if is_undo {
                PendingWork::Undo {
                    request: req,
                    action_label,
                    reply: tx,
                }
            } else {
                PendingWork::Redo {
                    request: req,
                    action_label,
                    reply: tx,
                }
            },
        };
        self.enqueue_approval(item, cx);

        let host_weak = cx.weak_entity();
        let app = cx.to_async();
        cx.spawn(async move |_, _| {
            let mut guard = DropCancelGuard {
                pending_id,
                ticket,
                completed: false,
                cancel,
                host: host_weak,
                app,
            };
            let resp = rx.await.unwrap_or_else(closed_window);
            guard.completed = true;
            resp
        })
    }

    fn spawn_save_approval(
        &mut self,
        caller: Caller,
        _sanitized_req: Request,
        args: SaveArgs,
        wire_key: Option<(String, String, OpName)>,
        cancel: CancelToken,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        let Caller { session, ticket } = caller;
        // Issue the deterministic Tier 2/3 challenge via AgentService (without committing to disk).
        let unkeyed_probe = sanitize_without_key(Operation::Save(SaveArgs {
            approval: None,
            ..args.clone()
        }));
        let probe = self.turn(cx, |service, _| {
            let cancel = CancelToken::new();
            let mut sink = NoopProgress;
            let mut call = CallContext::new(&cancel, &mut sink);
            let resp = service.handle_cx(session, &unkeyed_probe, &mut call);
            let doc_id = args.doc_id;
            let doc_entity = service
                .doc_handle(session, doc_id)
                .and_then(|h| service.host().document(h));
            let identity = service
                .doc_handle(session, doc_id)
                .and_then(|h| service.host().doc(h).ok())
                .map(|d| (d.revision(), d.lineage()));
            (resp, doc_entity, identity)
        });

        let (probe_resp, doc_entity, identity) = match probe {
            Some(v) => v,
            None => return Task::ready(closed_window()),
        };

        let Err(err) = probe_resp.outcome() else {
            self.approval
                .record_terminal_response(session, wire_key.as_ref(), &probe_resp);
            return Task::ready(probe_resp);
        };
        let ErrorKind::ApprovalRequired {
            approval_id,
            tier,
            effect,
            effect_digest,
        } = err.kind.clone()
        else {
            self.approval
                .record_terminal_response(session, wire_key.as_ref(), &probe_resp);
            return Task::ready(probe_resp);
        };

        let Some(doc_entity) = doc_entity else {
            let resp = err_response(
                Some(args.doc_id),
                None,
                AgentError::new(ErrorKind::DocumentNotFound),
            );
            self.approval
                .record_terminal_response(session, wire_key.as_ref(), &resp);
            return Task::ready(resp);
        };
        let (live_rev, live_lineage) = match identity {
            Some(pair) => pair,
            None => {
                let resp = err_response(
                    Some(args.doc_id),
                    None,
                    AgentError::new(ErrorKind::DocumentNotFound),
                );
                self.approval
                    .record_terminal_response(session, wire_key.as_ref(), &resp);
                return Task::ready(resp);
            }
        };

        let overwrite = effect == Effect::OverwriteFile;
        let display_path = resolve_save_display_path(
            self.service.policy().roots(),
            &args,
            doc_entity.read(cx).path(),
        );
        let tab_name = doc_entity.read(cx).name().clone();
        let (tx, rx) = oneshot();
        let pending_id = self.approval.alloc_pending_id();
        let item = QueuedApproval {
            pending_id,
            ticket,
            session,
            doc_id: args.doc_id,
            target_document: doc_entity.downgrade(),
            tab_name,
            base_revision: live_rev,
            base_lineage: live_lineage,
            approval_id,
            effect,
            effect_digest,
            tier: if tier >= 3 {
                Tier::Destructive
            } else {
                Tier::WriteFile
            },
            ghost: None,
            cancel: cancel.clone(),
            wire_key,
            work: PendingWork::Save {
                args,
                overwrite,
                display_path,
                reply: tx,
            },
        };
        self.enqueue_approval(item, cx);

        let host_weak = cx.weak_entity();
        let app = cx.to_async();
        cx.spawn(async move |_, _| {
            let mut guard = DropCancelGuard {
                pending_id,
                ticket,
                completed: false,
                cancel,
                host: host_weak,
                app,
            };
            let resp = rx.await.unwrap_or_else(closed_window);
            guard.completed = true;
            resp
        })
    }

    fn spawn_close_approval(
        &mut self,
        caller: Caller,
        sanitized_req: Request,
        args: CloseArgs,
        wire_key: Option<(String, String, OpName)>,
        cancel: CancelToken,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        let Caller { session, ticket } = caller;
        let probe_req = if !args.discard_unsaved {
            sanitized_req.clone()
        } else {
            sanitize_without_key(Operation::Close(CloseArgs {
                approval: None,
                ..args.clone()
            }))
        };
        let probe = self.turn(cx, |service, _| {
            let doc_id = args.doc_id;
            let doc_entity = service
                .doc_handle(session, doc_id)
                .and_then(|h| service.host().document(h));
            let identity = service
                .doc_handle(session, doc_id)
                .and_then(|h| service.host().doc(h).ok())
                .map(|d| (d.revision(), d.lineage()));
            let cancel = CancelToken::new();
            let mut sink = NoopProgress;
            let mut call = CallContext::new(&cancel, &mut sink);
            let resp = service.handle_cx(session, &probe_req, &mut call);
            (resp, doc_entity, identity)
        });

        let (probe_resp, doc_entity, identity) = match probe {
            Some(v) => v,
            None => return Task::ready(closed_window()),
        };

        // Clean close succeeded immediately; dirty close with discard_unsaved == false refuses
        // immediately without opening any approval dialog.
        if !args.discard_unsaved || probe_resp.outcome().is_ok() {
            self.approval
                .record_terminal_response(session, wire_key.as_ref(), &probe_resp);
            return Task::ready(probe_resp);
        }

        let Err(err) = probe_resp.outcome() else {
            self.approval
                .record_terminal_response(session, wire_key.as_ref(), &probe_resp);
            return Task::ready(probe_resp);
        };
        let ErrorKind::ApprovalRequired {
            approval_id,
            effect,
            effect_digest,
            ..
        } = err.kind.clone()
        else {
            self.approval
                .record_terminal_response(session, wire_key.as_ref(), &probe_resp);
            return Task::ready(probe_resp);
        };

        let (Some(doc_entity), Some((live_rev, live_lineage))) = (doc_entity, identity) else {
            let resp = err_response(
                Some(args.doc_id),
                None,
                AgentError::new(ErrorKind::DocumentNotFound),
            );
            self.approval
                .record_terminal_response(session, wire_key.as_ref(), &resp);
            return Task::ready(resp);
        };

        let tab_name = doc_entity.read(cx).name().clone();
        let (tx, rx) = oneshot();
        let pending_id = self.approval.alloc_pending_id();
        let item = QueuedApproval {
            pending_id,
            ticket,
            session,
            doc_id: args.doc_id,
            target_document: doc_entity.downgrade(),
            tab_name,
            base_revision: live_rev,
            base_lineage: live_lineage,
            approval_id,
            effect,
            effect_digest,
            tier: Tier::Destructive,
            ghost: None,
            cancel: cancel.clone(),
            wire_key,
            work: PendingWork::Close { args, reply: tx },
        };
        self.enqueue_approval(item, cx);

        let host_weak = cx.weak_entity();
        let app = cx.to_async();
        cx.spawn(async move |_, _| {
            let mut guard = DropCancelGuard {
                pending_id,
                ticket,
                completed: false,
                cancel,
                host: host_weak,
                app,
            };
            let resp = rx.await.unwrap_or_else(closed_window);
            guard.completed = true;
            resp
        })
    }

    /// Queues `item`. The session is now waiting, even while another request holds the dialog, so
    /// whoever shows its state is told.
    fn enqueue_approval(&mut self, item: QueuedApproval, cx: &mut Context<Self>) {
        self.approval.queue.push_back(item);
        cx.notify();
        self.pump_approvals(cx);
    }

    /// Advances the approval queue: presents the head item when the window is idle and modal-free,
    /// or auto-approves queued Tier-1 edits if session Tier-1 auto-approve is active (still
    /// enforcing full pre-commit revision/lineage/gesture checks, `mcp-plan.md` §11.6.4).
    pub fn pump_approvals(&mut self, cx: &mut Context<Self>) {
        if self.approval.active.is_some() {
            self.refresh_active_queue_badge(cx);
            return;
        }
        let Some(ws) = self.workspace().upgrade() else {
            return;
        };
        let Some(shell) = self.approval.shell.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };

        if shell.read(cx).has_open_modal(cx) || shell.read(cx).is_first_boot() {
            return;
        }

        if workspace_has_active_gesture(ws.read(cx), cx) {
            self.install_gesture_wake_watchers(&ws, cx);
            return;
        }
        self.approval.gesture_subs.clear();

        loop {
            let Some(item) = self.approval.queue.pop_front() else {
                break;
            };

            // Prune cancelled items silently before presenting.
            if let Some(reason) = item.cancel.reason() {
                self.settle_error_item(item, AgentError::new(ErrorKind::Cancelled), reason, cx);
                continue;
            }

            // Prune closed tabs or stale revisions/lineages cleanly.
            let stale_or_missing = check_item_live_state(&item, ws.read(cx), cx);
            if let Err((err, reason)) = stale_or_missing {
                self.settle_error_item(item, err, reason, cx);
                continue;
            }

            // Session Tier-1 auto-approve (`AQ7`): runs full pre-commit checks without dialog.
            if item.is_tier1() && self.approval.is_session_tier1_auto_approve(item.session) {
                self.execute_approved_item(item, Approval::Automatic, &ws, cx);
                continue;
            }

            // Present interactive `AgentApprovalDialog` + `AgentPreviewGhost`.
            let total = 1 + self.approval.queue.len();
            if self.present_approval_item(item, 1, total, &ws, &shell, cx) {
                break;
            }
        }
    }

    fn install_gesture_wake_watchers(&mut self, ws: &Entity<Workspace>, cx: &mut Context<Self>) {
        if !self.approval.gesture_subs.is_empty() {
            return;
        }
        let weak_host = cx.weak_entity();
        let mut subs = vec![cx.observe(ws, move |_, _, cx| {
            let weak = weak_host.clone();
            cx.spawn(async move |_, cx| {
                let _ = weak.update(cx, |h, cx| h.pump_approvals(cx));
            })
            .detach();
        })];
        let docs: Vec<Entity<Document>> = ws.read(cx).documents().to_vec();
        for doc in docs {
            let weak_canvas = doc.read(cx).canvas().clone();
            let weak_host = cx.weak_entity();
            subs.push(cx.observe(&weak_canvas, move |_, _, cx| {
                let weak = weak_host.clone();
                cx.spawn(async move |_, cx| {
                    let _ = weak.update(cx, |h, cx| h.pump_approvals(cx));
                })
                .detach();
            }));
            if let Some(overlay) = weak_canvas.read(cx).overlay() {
                let weak_host = cx.weak_entity();
                subs.push(cx.observe(&overlay, move |_, _, cx| {
                    let weak = weak_host.clone();
                    cx.spawn(async move |_, cx| {
                        let _ = weak.update(cx, |h, cx| h.pump_approvals(cx));
                    })
                    .detach();
                }));
            }
        }
        if let Some(layer) = ws.read(cx).instrument_layer().cloned() {
            let weak_host = cx.weak_entity();
            subs.push(cx.observe(&layer, move |_, _, cx| {
                let weak = weak_host.clone();
                cx.spawn(async move |_, cx| {
                    let _ = weak.update(cx, |h, cx| h.pump_approvals(cx));
                })
                .detach();
            }));
        }
        self.approval.gesture_subs = subs;
    }

    fn present_approval_item(
        &mut self,
        item: QueuedApproval,
        pos: usize,
        total: usize,
        ws: &Entity<Workspace>,
        shell: &Entity<Shell>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc_entity) = item.target_document.upgrade() else {
            self.settle_error_item(
                item,
                AgentError::new(ErrorKind::DocumentNotFound),
                CancelReason::System,
                cx,
            );
            return false;
        };
        let window_handle = self.window();
        let doc_idx = ws
            .read(cx)
            .documents()
            .iter()
            .position(|d| d == &doc_entity);
        let prompt = item.prompt(pos, total);
        let initial_toggle = self.approval.is_session_tier1_auto_approve(item.session);
        let dialog = cx.new(|cx| AgentApprovalDialog::new(prompt, initial_toggle, cx));

        // Subscribe to dialog decisions and staleness/tab-close events.
        let pending_id = item.pending_id;
        let expected_rev = item.base_revision;
        let expected_lineage = item.base_lineage;
        let dialog_sub = cx.subscribe(
            &dialog,
            move |host, _, event: &AgentApprovalDialogEvent, cx| match event {
                AgentApprovalDialogEvent::Decided {
                    decision,
                    session_auto_approve,
                } => {
                    host.on_dialog_decision(pending_id, *decision, *session_auto_approve, cx);
                }
                AgentApprovalDialogEvent::SessionAutoApproveChanged(_) => {
                    // Only apply `session_auto_approve` when the user clicks Approve (`AQ7`).
                }
            },
        );

        let raw_doc = doc_entity.read(cx).doc().clone();
        let raw_doc_sub = cx.observe(&raw_doc, move |host, raw_doc, cx| {
            let is_active = host
                .approval
                .active
                .as_ref()
                .is_some_and(|act| act.item.pending_id == pending_id);
            if !is_active {
                return;
            }
            let d = raw_doc.read(cx);
            if d.revision() != expected_rev || d.lineage() != expected_lineage {
                let actual = d.revision();
                host.dismiss_active_stale_or_closed(
                    AgentError::new(ErrorKind::StaleRevision {
                        expected: expected_rev,
                        actual,
                    }),
                    cx,
                );
            }
        });

        let watched_doc = doc_entity.clone();
        let ws_sub = cx.observe(ws, move |host, ws, cx| {
            let is_active = host
                .approval
                .active
                .as_ref()
                .is_some_and(|act| act.item.pending_id == pending_id);
            if !is_active {
                return;
            }
            if !ws.read(cx).documents().contains(&watched_doc) {
                host.dismiss_active_stale_or_closed(
                    AgentError::new(ErrorKind::DocumentNotFound),
                    cx,
                );
            }
        });

        let ghost_to_mount = item.ghost.clone();
        let weak_cancel_host = cx.weak_entity();
        let dialog_for_shell = dialog.clone();

        self.approval.active = Some(ActiveApproval {
            item,
            dialog,
            _subs: vec![dialog_sub, raw_doc_sub, ws_sub],
        });

        let open_res = window_handle.update(cx, |_, window, cx| {
            if let Some(idx) = doc_idx
                && ws.read(cx).active_index() != Some(idx)
            {
                ws.update(cx, |ws, cx| ws.activate(idx, window, cx));
            }
            let canvas = doc_entity.read(cx).canvas().clone();
            canvas.update(cx, |canvas, cx| canvas.mount_overlay(cx));
            if let Some(ghost) = ghost_to_mount
                && let Some(overlay) = canvas.read(cx).overlay()
            {
                overlay.update(cx, |o, cx| o.set_agent_ghost(Some(ghost), cx));
            }
            shell.update(cx, |shell, cx| {
                shell.open_agent_approval_dialog(
                    ws,
                    dialog_for_shell,
                    move |_, cx| {
                        let _ = weak_cancel_host.update(cx, |host, cx| {
                            host.on_dialog_decision(
                                pending_id,
                                ApprovalDecision::Reject,
                                false,
                                cx,
                            );
                        });
                    },
                    window,
                    cx,
                );
            });
        });

        if open_res.is_err() {
            if let Some(act) = self.approval.active.take() {
                self.settle_error_item(
                    act.item,
                    AgentError::with_message(ErrorKind::Internal, "the app window is closed"),
                    CancelReason::System,
                    cx,
                );
            }
            return false;
        }
        true
    }

    fn dismiss_active_stale_or_closed(&mut self, error: AgentError, cx: &mut Context<Self>) {
        let Some(act) = self.approval.active.take() else {
            return;
        };
        let window = self.window();
        ApprovalCoordinator::dismiss_active_ui(
            act.item.target_document.clone(),
            self.approval.shell.as_ref(),
            window,
            cx,
        );
        self.settle_error_item(act.item, error, CancelReason::System, cx);
        self.pump_approvals(cx);
    }

    fn on_dialog_decision(
        &mut self,
        pending_id: u64,
        decision: ApprovalDecision,
        session_auto_approve: bool,
        cx: &mut Context<Self>,
    ) {
        let is_match = self
            .approval
            .active
            .as_ref()
            .is_some_and(|act| act.item.pending_id == pending_id);
        if !is_match {
            return;
        }
        let Some(act) = self.approval.active.take() else {
            return;
        };
        let window = self.window();
        let workspace = self.workspace().upgrade();
        ApprovalCoordinator::dismiss_active_ui(
            act.item.target_document.clone(),
            self.approval.shell.as_ref(),
            window,
            cx,
        );

        let item = act.item;
        if decision == ApprovalDecision::Reject {
            self.settle_error_item(
                item,
                AgentError::new(ErrorKind::ApprovalDenied),
                CancelReason::Client,
                cx,
            );
            self.pump_approvals(cx);
            return;
        }

        if item.tier == Tier::Edit {
            self.approval
                .set_session_tier1_auto_approve(item.session, session_auto_approve);
            cx.notify();
        }

        if let Some(ws) = workspace {
            self.execute_approved_item(item, Approval::ByYou, &ws, cx);
        } else {
            self.settle_error_item(
                item,
                AgentError::with_message(ErrorKind::Internal, "the app window is closed"),
                CancelReason::System,
                cx,
            );
        }
        self.pump_approvals(cx);
    }

    fn execute_approved_item(
        &mut self,
        item: QueuedApproval,
        approval: Approval,
        ws: &Entity<Workspace>,
        cx: &mut Context<Self>,
    ) {
        self.activity.set_approval(item.ticket, approval);
        // Pre-commit re-check: cancellation, tab presence, DocState::Ready, revision + lineage,
        // and !GestureGate::is_active.
        if let Some(reason) = item.cancel.reason() {
            self.settle_error_item(item, AgentError::new(ErrorKind::Cancelled), reason, cx);
            return;
        }

        let Some(doc_entity) = item.target_document.upgrade() else {
            self.settle_error_item(
                item,
                AgentError::new(ErrorKind::DocumentNotFound),
                CancelReason::System,
                cx,
            );
            return;
        };

        if let Err((err, reason)) = check_item_live_state(&item, ws.read(cx), cx) {
            self.settle_error_item(item, err, reason, cx);
            return;
        }

        if GestureGate::is_active(ws.read(cx), &doc_entity, cx) {
            self.settle_error_item(
                item,
                AgentError::new(ErrorKind::UserGestureInProgress),
                CancelReason::System,
                cx,
            );
            return;
        }

        let session = item.session;
        let ticket = item.ticket;
        let doc_id = item.doc_id;
        let approval_id = item.approval_id.clone();
        let effect_digest = item.effect_digest.clone();
        let base_revision = item.base_revision;
        let wire_key = item.wire_key;
        let policy = self.service.policy().clone();

        match item.work {
            PendingWork::Apply {
                request,
                preview_id,
                reply,
                ..
            } => {
                let response = self.handle_internal(session, &request, cx);
                self.finish_request(ticket, session, &response, cx);
                if response.outcome().is_ok() {
                    let effect = GuardedEffect::Edit {
                        doc_id,
                        revision: base_revision,
                        preview_id,
                    };
                    let _ = self.approval.check_and_consume_tier1(
                        session,
                        &policy,
                        &effect,
                        &approval_id,
                        &effect_digest,
                    );
                } else {
                    self.approval.drop_tier1_challenge(session, &approval_id);
                }
                self.approval
                    .record_terminal_response(session, wire_key.as_ref(), &response);
                reply.send(response);
            }
            PendingWork::ApplyJobCommit {
                job_id,
                command,
                preview_id,
                total_steps,
                ..
            } => {
                let res = self.finish_detached_job_in_turn(
                    session,
                    job_id,
                    ExecutionStop::Finished(JobOutcome::Commit(command)),
                    Some(Progress::new(total_steps, Some(total_steps), "steps")),
                    cx,
                );
                if let Some(Ok(state)) = res
                    && state.state == JobPhase::Succeeded
                {
                    let effect = GuardedEffect::Edit {
                        doc_id,
                        revision: base_revision,
                        preview_id,
                    };
                    let _ = self.approval.check_and_consume_tier1(
                        session,
                        &policy,
                        &effect,
                        &approval_id,
                        &effect_digest,
                    );
                } else {
                    self.approval.drop_tier1_challenge(session, &approval_id);
                }
            }
            PendingWork::Undo { request, reply, .. } | PendingWork::Redo { request, reply, .. } => {
                let is_undo = matches!(request.op(), Operation::Undo(_));
                let response = self.handle_internal(session, &request, cx);
                self.finish_request(ticket, session, &response, cx);
                if response.outcome().is_ok() {
                    let effect = GuardedEffect::Edit {
                        doc_id,
                        revision: base_revision,
                        preview_id: history_preview_id(doc_id, base_revision, is_undo),
                    };
                    let _ = self.approval.check_and_consume_tier1(
                        session,
                        &policy,
                        &effect,
                        &approval_id,
                        &effect_digest,
                    );
                } else {
                    self.approval.drop_tier1_challenge(session, &approval_id);
                }
                self.approval
                    .record_terminal_response(session, wire_key.as_ref(), &response);
                reply.send(response);
            }
            PendingWork::Save {
                mut args,
                overwrite,
                reply,
                ..
            } => {
                // Pre-commit Roots + target-existence re-check: a Tier-2 write whose target
                // appeared on disk mid-dialog refuses `file_exists` without overwriting or burning
                // the grant (mcp-plan.md §11.6.4, AINV9).
                let stored = doc_entity.read(cx).path().map(std::path::Path::to_path_buf);
                let resolved = match (&args.path, stored.as_deref()) {
                    (Some(raw), _) => self.service.policy().roots().resolve_write(raw),
                    (None, Some(s)) => self.service.policy().roots().resolve_write_stored(s),
                    (None, None) => Err(AgentError::with_message(
                        ErrorKind::SchemaViolation {
                            path: "/params/path".into(),
                        },
                        "untitled document requires `path`",
                    )),
                };
                match resolved {
                    Err(err) => {
                        let resp = err_response(Some(doc_id), Some(base_revision), err);
                        self.approval
                            .record_terminal_response(session, wire_key.as_ref(), &resp);
                        self.finish_request(ticket, session, &resp, cx);
                        reply.send(resp);
                    }
                    Ok(target) if !overwrite && target.exists => {
                        let resp = err_response(
                            Some(doc_id),
                            Some(base_revision),
                            AgentError::new(ErrorKind::FileExists),
                        );
                        self.approval
                            .record_terminal_response(session, wire_key.as_ref(), &resp);
                        self.finish_request(ticket, session, &resp, cx);
                        reply.send(resp);
                    }
                    Ok(_) => {
                        args.approval = Some(ApprovalEcho {
                            approval_id,
                            effect_digest,
                        });
                        let internal_req = sanitize_without_key(Operation::Save(args));
                        let resp = self.handle_internal(session, &internal_req, cx);
                        self.approval
                            .record_terminal_response(session, wire_key.as_ref(), &resp);
                        self.finish_request(ticket, session, &resp, cx);
                        reply.send(resp);
                    }
                }
            }
            PendingWork::Close {
                mut args, reply, ..
            } => {
                args.approval = Some(ApprovalEcho {
                    approval_id,
                    effect_digest,
                });
                let internal_req = sanitize_without_key(Operation::Close(args));
                let resp = self.handle_internal(session, &internal_req, cx);
                self.finish_request(ticket, session, &resp, cx);
                self.approval
                    .record_terminal_response(session, wire_key.as_ref(), &resp);
                reply.send(resp);
            }
        }
    }
}

fn check_item_live_state(
    item: &QueuedApproval,
    ws: &Workspace,
    cx: &App,
) -> Result<(), (AgentError, CancelReason)> {
    let Some(doc_entity) = item.target_document.upgrade() else {
        return Err((
            AgentError::new(ErrorKind::DocumentNotFound),
            CancelReason::System,
        ));
    };
    if !ws.documents().contains(&doc_entity) {
        return Err((
            AgentError::new(ErrorKind::DocumentNotFound),
            CancelReason::System,
        ));
    }
    let state = doc_entity.read(cx).state();
    if state != DocState::Ready {
        let kind = match state {
            DocState::Loading | DocState::Saving => ErrorKind::IoError,
            DocState::Failed | DocState::Ready => ErrorKind::DocumentNotFound,
        };
        return Err((AgentError::new(kind), CancelReason::System));
    }
    let raw = doc_entity.read(cx).doc().read(cx);
    if raw.revision() != item.base_revision || raw.lineage() != item.base_lineage {
        return Err((
            AgentError::new(ErrorKind::StaleRevision {
                expected: item.base_revision,
                actual: raw.revision(),
            }),
            CancelReason::System,
        ));
    }
    Ok(())
}

fn settle_item_error(
    item: QueuedApproval,
    error: AgentError,
    cancel_reason: CancelReason,
    settle: &mut SettleContext<'_>,
    cx: &mut App,
) {
    let doc_id = Some(item.doc_id);
    let rev = Some(item.base_revision);
    match item.work {
        PendingWork::Apply { reply, .. }
        | PendingWork::Undo { reply, .. }
        | PendingWork::Redo { reply, .. }
        | PendingWork::Save { reply, .. }
        | PendingWork::Close { reply, .. } => {
            reply.send(err_response(doc_id, rev, error));
        }
        PendingWork::ApplyJobCommit { job_id, .. } => {
            let is_cancelled = matches!(error.kind, ErrorKind::Cancelled);
            let stop = if is_cancelled {
                ExecutionStop::Cancelled(cancel_reason)
            } else {
                ExecutionStop::Failed(error)
            };
            let _ = settle.window.update(cx, |_, window, cx| {
                let _ = checked_out(
                    settle.service,
                    settle.names,
                    settle.workspace,
                    window,
                    cx,
                    |svc, _| {
                        if is_cancelled && let Some(jobs) = svc.jobs_mut(item.session) {
                            let _ = jobs.cancel(job_id, cancel_reason);
                        }
                        let _ = finish_detached_in_service(svc, item.session, job_id, stop, None);
                    },
                );
            });
        }
    }
}

struct RestoreJobs<'a> {
    service: &'a mut AgentService<AppDocHost>,
    session: SessionId,
    jobs: Option<JobRegistry>,
}

impl Drop for RestoreJobs<'_> {
    fn drop(&mut self) {
        if let Some(taken) = self.jobs.take()
            && let Some(slot) = self.service.jobs_mut(self.session)
        {
            *slot = taken;
        }
    }
}

fn finish_detached_in_service(
    service: &mut AgentService<AppDocHost>,
    session: SessionId,
    job_id: JobId,
    stop: ExecutionStop,
    progress: Option<Progress>,
) -> Result<JobState, AgentError> {
    let Some(slot) = service.jobs_mut(session) else {
        return Err(AgentError::with_message(
            ErrorKind::Internal,
            "no such session",
        ));
    };
    let taken = std::mem::take(slot);
    let mut guard = RestoreJobs {
        service,
        session,
        jobs: Some(taken),
    };
    let jobs = guard.jobs.as_mut().expect("just moved");
    jobs.finish_detached(job_id, stop, progress, guard.service.host_mut())
}

impl crate::AgentHost {
    fn finish_detached_job_in_turn(
        &mut self,
        session: SessionId,
        job_id: JobId,
        stop: ExecutionStop,
        progress: Option<Progress>,
        cx: &mut Context<Self>,
    ) -> Option<Result<JobState, AgentError>> {
        let workspace = self.workspace().upgrade();
        let window = self.window();
        let (service, names, _) = self.split_approval_parts();
        let result = window
            .update(cx, |_, window, cx| {
                checked_out(service, names, workspace.as_ref(), window, cx, |svc, _| {
                    finish_detached_in_service(svc, session, job_id, stop, progress)
                })
            })
            .ok()
            .map(|r| r.unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        self.settle_logged_jobs(cx);
        result
    }
}

fn history_preview_id(doc_id: DocId, revision: u64, is_undo: bool) -> PreviewId {
    let tag = if is_undo { "undo" } else { "redo" };
    preview::preview_id(
        doc_id,
        revision,
        &[EditOp::AddLabel {
            at: omnia_agent::schema::Point(Pt::ZERO),
            text: tag.to_owned(),
        }],
        &WiringPrefs::default(),
    )
}

fn ok_response_status(status: RequestStatus) -> Response {
    Response::new(None, None, Ok(Output::RequestStatus(status)))
        .expect("request_status response is valid")
}

fn resolve_save_display_path(
    roots: &Roots,
    args: &SaveArgs,
    stored: Option<&std::path::Path>,
) -> SharedString {
    let resolved = match (&args.path, stored) {
        (Some(raw), _) => roots.resolve_write(raw),
        (None, Some(s)) => roots.resolve_write_stored(s),
        (None, None) => return SharedString::from("<untitled>"),
    };
    match resolved {
        Ok(target) => SharedString::from(files::display_path(&target.path)),
        Err(_) => SharedString::from(
            args.path
                .clone()
                .or_else(|| stored.map(files::display_path))
                .unwrap_or_else(|| "<untitled>".to_owned()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AgentHost,
        shell::test_support::{H, bounds, open},
    };
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use omnia_agent::{
        ErrorCode,
        schema::{
            ApplyArgs, CloseArgs, EditArgs, EditOp, JobArgs, NoArgs, OrientName,
            Point as WirePoint, RevArgs, SaveArgs,
        },
    };
    use omnia_doc::{Command, Doc, GRID_NM, ItemId, Label, Orient, Part, Pt, TextField, Wire};
    use omnia_symbols::SymbolLibrary;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    const RESISTOR: &str = "Resistor-IEEE-Standard";
    static NEXT_TEST_DIR: AtomicU64 = AtomicU64::new(1);

    struct TestRootDir(PathBuf);

    impl TestRootDir {
        fn new(label: &str) -> Self {
            let n = NEXT_TEST_DIR.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("omnia-a43-{label}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create test root dir");
            Self(dir)
        }

        fn roots(&self) -> Roots {
            Roots::new([self.0.clone()]).expect("valid test roots")
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TestRootDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct AppAgent {
        host: Entity<AgentHost>,
        session: SessionId,
    }

    fn attach_app(h: &H, roots: Roots, cx: &mut VisualTestContext) -> AppAgent {
        let window = cx.update(|window, _| window.window_handle());
        let workspace = h.workspace.downgrade();
        let shell = h.shell.downgrade();
        let host = cx.new(|cx| {
            let mut host = AgentHost::new(window, workspace, app_policy(roots));
            host.set_shell(shell, cx);
            host
        });
        let session = host.update(cx, |host, _| host.open_session());
        AppAgent { host, session }
    }

    fn place(designator: &str, at: Pt) -> EditOp {
        EditOp::PlacePart {
            symbol: RESISTOR.to_owned(),
            at: WirePoint(at),
            orient: OrientName(Orient::IDENTITY),
            designator: designator.to_owned(),
            value: "10k".to_owned(),
        }
    }

    fn apply_req(
        doc_id: DocId,
        expected_revision: u64,
        ops: Vec<EditOp>,
        key: Option<&str>,
    ) -> Request {
        Request::new(
            Operation::Apply(ApplyArgs {
                doc_id,
                expected_revision,
                operations: ops,
                preview_id: None,
                circuit: None,
            }),
            key.map(str::to_owned),
        )
        .expect("valid apply request")
    }

    fn code_of(resp: &Response) -> Option<ErrorCode> {
        resp.outcome().as_ref().err().map(AgentError::code)
    }

    fn sync_call(agent: &AppAgent, op: Operation, cx: &mut VisualTestContext) -> Response {
        sync_call_in(agent, agent.session, op, cx)
    }

    fn sync_call_in(
        agent: &AppAgent,
        session: SessionId,
        op: Operation,
        cx: &mut VisualTestContext,
    ) -> Response {
        let req = Request::new(op, None).expect("valid request");
        agent
            .host
            .update(cx, |host, cx| host.handle(session, &req, cx))
    }

    fn resolve_task(task: Task<Response>, cx: &mut VisualTestContext) -> Response {
        let slot: Arc<Mutex<Option<Response>>> = Arc::new(Mutex::new(None));
        let slot_w = Arc::clone(&slot);
        cx.spawn(async move |_| {
            let r = task.await;
            *slot_w.lock().expect("response slot") = Some(r);
        })
        .detach();
        cx.run_until_parked();
        slot.lock()
            .expect("response slot")
            .take()
            .expect("task finished")
    }

    fn start_task(
        task: Task<Response>,
        cx: &mut VisualTestContext,
    ) -> Arc<Mutex<Option<Response>>> {
        let slot: Arc<Mutex<Option<Response>>> = Arc::new(Mutex::new(None));
        let slot_w = Arc::clone(&slot);
        cx.spawn(async move |_| {
            let r = task.await;
            *slot_w.lock().expect("response slot") = Some(r);
        })
        .detach();
        cx.run_until_parked();
        slot
    }

    fn finish_started(slot: &Arc<Mutex<Option<Response>>>, cx: &mut VisualTestContext) -> Response {
        cx.run_until_parked();
        slot.lock()
            .expect("response slot")
            .take()
            .expect("pending task completed")
    }

    #[gpui::test]
    fn agent_approval_dialog_focus_keyboard_nav_checkbox_tier3_and_inert_ad14(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let ws = h.workspace.clone();

        // Untrusted strings must render strictly as inert text (AD14) with TopRightInset
        // placement (16 px from top-right of sheet area) and Reject default focus.
        let untrusted_name: SharedString = "</script> {{system}} \n\"R1\"".into();
        let prompt = ApprovalPrompt {
            approval_id: "ap-1".into(),
            tier: Tier::Edit,
            effect: Effect::Edit,
            effect_digest: "ed-0123456789abcdef".into(),
            doc_id: DocId(0),
            base_revision: 3,
            tab_name: untrusted_name.clone(),
            queue_position: 1,
            queue_total: 2,
            detail: ApprovalPromptDetail::Edit {
                op_count: 3,
                op_breakdown: summarize_edit_ops(&[
                    place("R1", Pt::ZERO),
                    EditOp::AddWires {
                        wires: vec![[
                            WirePoint(Pt::ZERO),
                            WirePoint(Pt {
                                x: 4 * GRID_NM,
                                y: 0,
                            }),
                        ]],
                    },
                    EditOp::AddLabel {
                        at: WirePoint(Pt::ZERO),
                        text: "NET".into(),
                    },
                ]),
                diff: DiffSummary {
                    added: 3,
                    modified: 0,
                    removed: 0,
                    nets_changed: true,
                    truncated: true,
                },
            },
        };

        let decisions: Arc<Mutex<Vec<(ApprovalDecision, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let decisions_sub = Arc::clone(&decisions);
        let dialog = cx.new(|cx| AgentApprovalDialog::new(prompt, false, cx));
        cx.update(|window, cx| {
            cx.subscribe(&dialog, move |_, ev: &AgentApprovalDialogEvent, _| {
                if let AgentApprovalDialogEvent::Decided {
                    decision,
                    session_auto_approve,
                } = *ev
                {
                    decisions_sub
                        .lock()
                        .expect("decisions")
                        .push((decision, session_auto_approve));
                }
            })
            .detach();
            h.shell.update(cx, |shell, cx| {
                shell.open_agent_approval_dialog(&ws, dialog.clone(), |_, _| {}, window, cx);
            });
        });
        cx.run_until_parked();

        // Safe default focus is Reject; checkbox starts unchecked (AQ7).
        cx.update(|window, cx| {
            assert!(h.shell.read(cx).has_open_modal(cx));
            let d = dialog.read(cx);
            assert!(d.default_focus().is_focused(window));
            assert!(!d.session_auto_approve());
            assert_eq!(d.prompt().tab_name, untrusted_name);
        });

        // Verify TopRightInset geometry inside 1440x900 window (sheet area ends at x=1440,
        // starts at y=AGENT_SHEET_TOP_OFFSET_PX, with 16 px margin).
        let card = bounds(cx, "dialog-agent-approval");
        let right_margin = 1440.0 - f32::from(card.right());
        let top_gap = f32::from(card.top()) - AGENT_SHEET_TOP_OFFSET_PX;
        assert!(
            (right_margin - AGENT_DIALOG_MARGIN_PX).abs() <= 2.0,
            "right margin expected 16px, got {right_margin}"
        );
        assert!(
            (top_gap - AGENT_DIALOG_MARGIN_PX).abs() <= 2.0,
            "top gap expected 16px, got {top_gap}"
        );

        // Enter on default focus emits Reject.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            decisions.lock().expect("decisions").as_slice(),
            &[(ApprovalDecision::Reject, false)]
        );

        // Shift+Tab reaches the Tier-1 checkbox; Space toggles it; Tab back -> Approve.
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| {
            assert!(dialog.read(cx).session_toggle_focus().is_focused(window));
        });
        cx.simulate_keystrokes("space");
        cx.update(|_, cx| {
            assert!(dialog.read(cx).session_auto_approve());
        });
        cx.simulate_keystrokes("tab tab");
        cx.update(|window, cx| {
            assert!(dialog.read(cx).approve_focus().is_focused(window));
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            decisions.lock().expect("decisions").last().copied(),
            Some((ApprovalDecision::Approve, true))
        );

        // Scrim blocks clicks behind the modal (UINV13) and Esc triggers Reject.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(
            decisions.lock().expect("decisions").last().copied(),
            Some((ApprovalDecision::Reject, true))
        );

        // Tier 3 prompt has no session toggle checkbox even if seeded true, and default focus
        // stays Reject.
        cx.update(|window, cx| {
            h.shell.update(cx, |shell, cx| {
                shell.close_agent_approval_dialog(window, cx)
            });
        });
        let tier3_prompt = ApprovalPrompt {
            approval_id: "ap-2".into(),
            tier: Tier::Destructive,
            effect: Effect::OverwriteFile,
            effect_digest: "ed-fedcba9876543210".into(),
            doc_id: DocId(0),
            base_revision: 4,
            tab_name: "Board.omni".into(),
            queue_position: 1,
            queue_total: 1,
            detail: ApprovalPromptDetail::Save {
                display_path: "sub/Board.omni".into(),
                overwrite: true,
                warning: "This will overwrite an existing file on disk.",
            },
        };
        let tier3_dialog = cx.new(|cx| AgentApprovalDialog::new(tier3_prompt, true, cx));
        cx.update(|window, cx| {
            assert!(!tier3_dialog.read(cx).session_auto_approve());
            h.shell.update(cx, |shell, cx| {
                shell.open_agent_approval_dialog(&ws, tier3_dialog.clone(), |_, _| {}, window, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(tier3_dialog.read(cx).default_focus().is_focused(window));
        });
        assert!(cx.debug_bounds("agent-approval-session-toggle").is_none());
        assert!(
            cx.debug_bounds("agent-approval-overwrite-warning")
                .is_some()
        );
    }

    #[gpui::test]
    fn app_policy_tier0_allows_and_tier1_apply_mounts_ghost_with_zero_sheet_paints(
        cx: &mut TestAppContext,
    ) {
        let root = TestRootDir::new("tier1-ghost");
        let (h, cx) = open(cx);
        let agent = attach_app(&h, root.roots(), cx);

        // Tier 0: New + Inspect + Validate + Preview succeed without opening ModalLayer.
        let created = resolve_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    Request::new(Operation::New(NoArgs {}), None).unwrap(),
                    cx,
                )
            }),
            cx,
        );
        let doc_id = created.doc_id().expect("doc created");
        assert!(cx.update(|_, cx| !h.shell.read(cx).has_open_modal(cx)));

        let document = agent
            .host
            .read_with(cx, |host, _| host.document(agent.session, doc_id))
            .expect("tab document");
        let overlay = cx.update(|_, cx| document.read(cx).canvas().read(cx).overlay().unwrap());
        // Let initial cached frame settle cleanly.
        cx.run_until_parked();
        let base_sheet_paints = cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));

        // Tier 1 Apply opens AgentApprovalDialog + mounts AgentPreviewGhost with ZERO SheetView repaints.
        let apply_slot = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_id, 0, vec![place("R1", Pt::ZERO)], None),
                    cx,
                )
            }),
            cx,
        );

        let open_paints = cx.update(|_, cx| {
            assert!(h.shell.read(cx).has_open_modal(cx));
            let dialog = agent
                .host
                .read(cx)
                .active_approval_dialog()
                .expect("active approval dialog");
            assert_eq!(dialog.read(cx).prompt().effect, Effect::Edit);
            let mut ghost2 = overlay
                .read(cx)
                .agent_ghost()
                .expect("agent ghost mounted")
                .clone();
            // Opening the modal changes GPUI focus from sheet to dialog (at most 1 GPUI focus
            // refresh on open), and mutating/updating the mounted ghost causes 0 SheetView
            // repaints (INV11).
            let open_paints = overlay.read(cx).sheet_paint_count(cx);
            assert!(
                open_paints <= base_sheet_paints + 1,
                "opening modal + ghost must cause at most the 1 focus-change refresh"
            );
            ghost2.dirty = None;
            overlay.update(cx, |o, cx| o.set_agent_ghost(Some(ghost2), cx));
            open_paints
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                overlay.read(cx).sheet_paint_count(cx),
                open_paints,
                "INV11: updating agent ghost and repainting overlay must not repaint SheetView"
            );
        });

        // Approve by clicking Approve button -> commits once, closes modal, clears ghost.
        let approve_bounds = bounds(cx, "agent-approval-approve");
        let center = approve_bounds.center();
        cx.simulate_mouse_move(center, None, Modifiers::none());
        cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());
        let resp = finish_started(&apply_slot, cx);
        assert_eq!(resp.revision(), Some(1), "{:?}", resp.outcome());
        cx.update(|_, cx| {
            assert!(!h.shell.read(cx).has_open_modal(cx));
            assert!(overlay.read(cx).agent_ghost().is_none());
        });

        // Also test build_preview_ghost directly over SetText (text_only) + K6 junctions.
        let lib = SymbolLibrary::builtin();
        let mut before = Doc::new();
        let sym = lib.by_name(RESISTOR).unwrap();
        let def = lib.get(sym);
        let ItemId::Part(r1) = before
            .apply(Command::PlacePart {
                part: Part {
                    symbol: sym,
                    at: Pt::ZERO,
                    orient: Orient::IDENTITY,
                    designator: "R1".into(),
                    value: "10k".into(),
                },
                local_pins: def.pins.iter().map(|p| p.at).collect(),
                local_bounds: def.bounds,
                def: omnia_doc::PlaceDef::Unmodelled,
                params: omnia_doc::Params::new(),
            })
            .unwrap()
            .added[0]
        else {
            unreachable!();
        };
        let mut after = before.fork();
        let mut cmd_change = after
            .apply(Command::Batch(vec![
                Command::SetText {
                    item: ItemId::Part(r1),
                    field: TextField::Designator,
                    text: "R99".into(),
                },
                Command::AddWires(vec![
                    Wire {
                        a: Pt {
                            x: -4 * GRID_NM,
                            y: 0,
                        },
                        b: Pt {
                            x: 4 * GRID_NM,
                            y: 0,
                        },
                    },
                    Wire {
                        a: Pt::ZERO,
                        b: Pt {
                            x: 0,
                            y: 4 * GRID_NM,
                        },
                    },
                ]),
                Command::AddLabel(Label {
                    at: Pt {
                        x: 2 * GRID_NM,
                        y: 0,
                    },
                    text: "MID".into(),
                }),
            ]))
            .unwrap();
        cmd_change.lineage = before.lineage();
        let ghost = build_preview_ghost(&before, &after, &cmd_change, &lib);
        assert_eq!(ghost.moved_parts.len(), 1);
        assert!(ghost.moved_parts[0].text_only);
        assert!(!ghost.added_wires.is_empty());
        assert_eq!(ghost.added_labels.len(), 1);
        assert!(ghost.added_junctions.contains(&Pt::ZERO));
    }

    #[gpui::test]
    fn app_policy_reject_returns_approval_denied_and_replays_idempotently(cx: &mut TestAppContext) {
        let root = TestRootDir::new("reject-idem");
        let (h, cx) = open(cx);
        let agent = attach_app(&h, root.roots(), cx);
        let doc_id = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();

        let req = apply_req(doc_id, 0, vec![place("R1", Pt::ZERO)], Some("key-deny"));
        let slot = start_task(
            agent
                .host
                .update(cx, |h, cx| h.submit(agent.session, req.clone(), cx)),
            cx,
        );
        assert!(cx.update(|_, cx| h.shell.read(cx).has_open_modal(cx)));

        // Esc / Reject refuses with ApprovalDenied and stores terminal response under idempotency key.
        cx.simulate_keystrokes("escape");
        let denied = finish_started(&slot, cx);
        assert_eq!(code_of(&denied), Some(ErrorCode::ApprovalDenied));
        assert!(!denied.outcome().as_ref().unwrap_err().retryable());

        // Exact retry replays immediately without opening a dialog.
        let replay = resolve_task(
            agent
                .host
                .update(cx, |h, cx| h.submit(agent.session, req, cx)),
            cx,
        );
        assert_eq!(code_of(&replay), Some(ErrorCode::ApprovalDenied));
        assert!(cx.update(|_, cx| !h.shell.read(cx).has_open_modal(cx)));

        // Mismatched params with same key -> IdempotencyConflict without opening a dialog.
        let conflict_req = apply_req(
            doc_id,
            0,
            vec![place(
                "R2",
                Pt {
                    x: 4 * GRID_NM,
                    y: 0,
                },
            )],
            Some("key-deny"),
        );
        let conflict = resolve_task(
            agent
                .host
                .update(cx, |h, cx| h.submit(agent.session, conflict_req, cx)),
            cx,
        );
        assert_eq!(code_of(&conflict), Some(ErrorCode::IdempotencyConflict));

        // request_status reflects Failed { ApprovalDenied }.
        let status = sync_call(
            &agent,
            Operation::RequestStatus(KeyArgs {
                idempotency_key: "key-deny".into(),
            }),
            cx,
        );
        let Ok(Output::RequestStatus(RequestStatus::Failed { error })) = status.outcome() else {
            panic!("expected Failed request_status, got {:?}", status.outcome());
        };
        assert_eq!(error.code(), ErrorCode::ApprovalDenied);
    }

    #[gpui::test]
    fn app_policy_apply_job_approval_commit_reject_and_job_cancel(cx: &mut TestAppContext) {
        let root = TestRootDir::new("apply-job");
        let (h, cx) = open(cx);
        let agent = attach_app(&h, root.roots(), cx);
        let doc_id = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();

        let job_req = |rev: u64, des: &str| {
            Request::new(
                Operation::ApplyJob(EditArgs {
                    doc_id,
                    expected_revision: rev,
                    operations: vec![place(des, Pt::ZERO)],
                    circuit: None,
                }),
                None,
            )
            .unwrap()
        };

        // Case 1: Approve job -> commits cleanly.
        let started1 = resolve_task(
            agent
                .host
                .update(cx, |h, cx| h.submit(agent.session, job_req(0, "R1"), cx)),
            cx,
        );
        let Ok(Output::JobStarted(state1)) = started1.outcome() else {
            panic!("expected JobStarted, got {:?}", started1.outcome());
        };
        let job_id1 = state1.job_id;
        cx.run_until_parked();
        assert!(cx.update(|_, cx| h.shell.read(cx).has_open_modal(cx)));
        let mid_state = sync_call(
            &agent,
            Operation::JobStatus(JobArgs { job_id: job_id1 }),
            cx,
        );
        let Ok(Output::Job(js1)) = mid_state.outcome() else {
            panic!("expected Job status");
        };
        assert_eq!(js1.state, JobPhase::Running);
        assert_eq!(
            js1.progress.as_ref().and_then(|p| p.message.as_deref()),
            Some("awaiting approval")
        );

        cx.simulate_keystrokes("tab enter"); // Tab past checkbox to Reject, wait: handles are [checkbox, Reject, Approve]!
        // Re-check handles order: Reject starts focused, so single Tab moves to Approve!
        // Let's inspect dialog state cleanly: if Reject was focused, Tab focused Approve and Enter approved!
        cx.run_until_parked();
        let done1 = sync_call(
            &agent,
            Operation::JobStatus(JobArgs { job_id: job_id1 }),
            cx,
        );
        let Ok(Output::Job(done1)) = done1.outcome() else {
            panic!("expected Job status");
        };
        assert_eq!(done1.state, JobPhase::Succeeded);

        // Case 2: Reject job -> job ends Failed with ApprovalDenied.
        let started2 = resolve_task(
            agent
                .host
                .update(cx, |h, cx| h.submit(agent.session, job_req(1, "R2"), cx)),
            cx,
        );
        let Ok(Output::JobStarted(state2)) = started2.outcome() else {
            panic!("expected JobStarted");
        };
        cx.run_until_parked();
        assert!(cx.update(|_, cx| h.shell.read(cx).has_open_modal(cx)));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let done2 = sync_call(
            &agent,
            Operation::JobStatus(JobArgs {
                job_id: state2.job_id,
            }),
            cx,
        );
        let Ok(Output::Job(done2)) = done2.outcome() else {
            panic!("expected Job status");
        };
        assert_eq!(done2.state, JobPhase::Failed);
        assert_eq!(
            done2.error.as_ref().map(AgentError::code),
            Some(ErrorCode::ApprovalDenied)
        );

        // Case 3: JobCancel while awaiting approval -> dismisses modal and transitions CancelledByClient.
        let started3 = resolve_task(
            agent
                .host
                .update(cx, |h, cx| h.submit(agent.session, job_req(1, "R3"), cx)),
            cx,
        );
        let Ok(Output::JobStarted(state3)) = started3.outcome() else {
            panic!("expected JobStarted");
        };
        cx.run_until_parked();
        assert!(cx.update(|_, cx| h.shell.read(cx).has_open_modal(cx)));
        let cancelled = sync_call(
            &agent,
            Operation::JobCancel(JobArgs {
                job_id: state3.job_id,
            }),
            cx,
        );
        cx.run_until_parked();
        let Ok(Output::Job(cancelled_js)) = cancelled.outcome() else {
            panic!("expected JobCancel JobState");
        };
        assert_eq!(cancelled_js.state, JobPhase::CancelledByClient);
        assert!(cx.update(|_, cx| !h.shell.read(cx).has_open_modal(cx)));
    }

    #[gpui::test]
    fn app_policy_undo_redo_and_tier2_tier3_save_close_and_file_exists_check(
        cx: &mut TestAppContext,
    ) {
        let root = TestRootDir::new("save-close");
        let (h, cx) = open(cx);
        let agent = attach_app(&h, root.roots(), cx);
        let doc_id = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();

        // Empty undo/redo fail without dialog.
        let undo_empty = resolve_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    Request::new(
                        Operation::Undo(RevArgs {
                            doc_id,
                            expected_revision: 0,
                        }),
                        None,
                    )
                    .unwrap(),
                    cx,
                )
            }),
            cx,
        );
        assert_eq!(code_of(&undo_empty), Some(ErrorCode::NothingToUndo));
        assert!(cx.update(|_, cx| !h.shell.read(cx).has_open_modal(cx)));

        // Commit one place so Undo/Redo have history.
        let apply_slot = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_id, 0, vec![place("R1", Pt::ZERO)], None),
                    cx,
                )
            }),
            cx,
        );
        cx.simulate_keystrokes("tab enter");
        let resp = finish_started(&apply_slot, cx);
        assert_eq!(resp.revision(), Some(1));

        // Undo opens Tier-1 approval with no ghosts and commits on Approve.
        let undo_slot = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    Request::new(
                        Operation::Undo(RevArgs {
                            doc_id,
                            expected_revision: 1,
                        }),
                        None,
                    )
                    .unwrap(),
                    cx,
                )
            }),
            cx,
        );
        let document = agent
            .host
            .read_with(cx, |h, _| h.document(agent.session, doc_id))
            .unwrap();
        cx.update(|_, cx| {
            let dialog = agent.host.read(cx).active_approval_dialog().unwrap();
            assert_eq!(
                dialog.read(cx).prompt().detail,
                ApprovalPromptDetail::HistoryStep {
                    is_undo: true,
                    action_label: None,
                }
            );
            assert!(
                document
                    .read(cx)
                    .canvas()
                    .read(cx)
                    .overlay()
                    .unwrap()
                    .read(cx)
                    .agent_ghost()
                    .is_none()
            );
        });
        cx.simulate_keystrokes("tab enter");
        let undone = finish_started(&undo_slot, cx);
        assert_eq!(undone.revision(), Some(2));

        // Wire ApprovalEcho does NOT bypass Save; if Tier-2 target appears mid-dialog, Approve
        // refuses FileExists without overwriting or burning grant.
        let race_path = root.path("raced.omni");
        let save_race = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    Request::new(
                        Operation::Save(SaveArgs {
                            doc_id,
                            path: Some(race_path.display().to_string()),
                            approval: Some(ApprovalEcho {
                                approval_id: "ap-spoof".into(),
                                effect_digest: "ed-0000000000000000".into(),
                            }),
                        }),
                        None,
                    )
                    .unwrap(),
                    cx,
                )
            }),
            cx,
        );
        cx.update(|_, cx| {
            let dialog = agent.host.read(cx).active_approval_dialog().unwrap();
            assert_eq!(dialog.read(cx).prompt().tier, Tier::WriteFile);
        });
        std::fs::write(&race_path, b"sentinel").expect("write race sentinel");
        cx.simulate_keystrokes("tab enter"); // default focus is Reject; single Tab focuses Approve
        let raced_resp = finish_started(&save_race, cx);
        assert_eq!(code_of(&raced_resp), Some(ErrorCode::FileExists));
        assert_eq!(std::fs::read(&race_path).unwrap(), b"sentinel");

        // Dirty Close with discard_unsaved == false fails immediately without dialog.
        let close_no_flag = resolve_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    Request::new(
                        Operation::Close(CloseArgs {
                            doc_id,
                            discard_unsaved: false,
                            approval: None,
                        }),
                        None,
                    )
                    .unwrap(),
                    cx,
                )
            }),
            cx,
        );
        assert_eq!(code_of(&close_no_flag), Some(ErrorCode::ApprovalRequired));
        assert!(cx.update(|_, cx| !h.shell.read(cx).has_open_modal(cx)));

        // Dirty Close with discard_unsaved == true opens Tier-3 dialog and closes tab on Approve.
        let close_slot = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    Request::new(
                        Operation::Close(CloseArgs {
                            doc_id,
                            discard_unsaved: true,
                            approval: Some(ApprovalEcho {
                                approval_id: "ap-spoof".into(),
                                effect_digest: "ed-0000000000000000".into(),
                            }),
                        }),
                        None,
                    )
                    .unwrap(),
                    cx,
                )
            }),
            cx,
        );
        cx.update(|_, cx| {
            let dialog = agent.host.read(cx).active_approval_dialog().unwrap();
            assert_eq!(dialog.read(cx).prompt().tier, Tier::Destructive);
            assert_eq!(dialog.read(cx).prompt().effect, Effect::DiscardUnsaved);
        });
        cx.simulate_keystrokes("tab enter");
        let closed_resp = finish_started(&close_slot, cx);
        assert!(closed_resp.outcome().is_ok(), "{:?}", closed_resp.outcome());
    }

    #[gpui::test]
    fn app_policy_live_staleness_tab_close_cancel_and_session_detach(cx: &mut TestAppContext) {
        let root = TestRootDir::new("stale-close");
        let (h, cx) = open(cx);
        let agent = attach_app(&h, root.roots(), cx);
        let doc_id = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        let document = agent
            .host
            .read_with(cx, |h, _| h.document(agent.session, doc_id))
            .unwrap();

        // 1. Live edit while dialog is open immediately dismisses dialog and returns StaleRevision.
        let slot1 = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_id, 0, vec![place("R1", Pt::ZERO)], None),
                    cx,
                )
            }),
            cx,
        );
        assert!(cx.update(|_, cx| h.shell.read(cx).has_open_modal(cx)));
        cx.update(|_, cx| {
            let raw = document.read(cx).doc().clone();
            raw.update(cx, |d, cx| {
                d.apply(Command::AddLabel(Label {
                    at: Pt { x: GRID_NM, y: 0 },
                    text: "LIVE".into(),
                }))
                .unwrap();
                cx.notify();
            });
        });
        let stale_resp = finish_started(&slot1, cx);
        assert_eq!(code_of(&stale_resp), Some(ErrorCode::StaleRevision));
        assert!(cx.update(|_, cx| !h.shell.read(cx).has_open_modal(cx)));

        // 2. Closing the tab via Workspace while dialog is open dismisses with DocumentNotFound.
        let doc_id2 = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        let doc2 = agent
            .host
            .read_with(cx, |h, _| h.document(agent.session, doc_id2))
            .unwrap();
        let slot2 = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_id2, 0, vec![place("R2", Pt::ZERO)], None),
                    cx,
                )
            }),
            cx,
        );
        assert!(cx.update(|_, cx| h.shell.read(cx).has_open_modal(cx)));
        cx.update(|window, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.force_close_document(&doc2, window, cx));
        });
        let missing_resp = finish_started(&slot2, cx);
        assert_eq!(code_of(&missing_resp), Some(ErrorCode::DocumentNotFound));
        assert!(cx.update(|_, cx| !h.shell.read(cx).has_open_modal(cx)));

        // 3. Cooperative CancelToken dismisses dialog cleanly.
        let token = CancelToken::new();
        let slot3 = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit_with_cancel(
                    agent.session,
                    apply_req(doc_id, 1, vec![place("R3", Pt::ZERO)], None),
                    token.clone(),
                    cx,
                )
            }),
            cx,
        );
        assert!(cx.update(|_, cx| h.shell.read(cx).has_open_modal(cx)));
        token.cancel(CancelReason::Client);
        agent
            .host
            .update(cx, |h, cx| h.sweep_cancelled_approvals(cx));
        let cancel_resp = finish_started(&slot3, cx);
        assert_eq!(code_of(&cancel_resp), Some(ErrorCode::Cancelled));
        assert!(cx.update(|_, cx| !h.shell.read(cx).has_open_modal(cx)));

        // 4. detach_session dismisses dialog and keeps open tabs intact.
        let slot4 = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_id, 1, vec![place("R4", Pt::ZERO)], None),
                    cx,
                )
            }),
            cx,
        );
        assert!(cx.update(|_, cx| h.shell.read(cx).has_open_modal(cx)));
        agent
            .host
            .update(cx, |h, cx| assert!(h.detach_session(agent.session, cx)));
        let detach_resp = finish_started(&slot4, cx);
        assert_eq!(code_of(&detach_resp), Some(ErrorCode::Cancelled));
        cx.update(|_, cx| {
            assert!(!h.shell.read(cx).has_open_modal(cx));
            assert!(h.workspace.read(cx).documents().contains(&document));
        });
    }

    #[gpui::test]
    fn app_policy_queue_cap_background_tab_switch_urgent_defer_and_tier1_session_toggle(
        cx: &mut TestAppContext,
    ) {
        let root = TestRootDir::new("queue-toggle");
        let (h, cx) = open(cx);
        let agent = attach_app(&h, root.roots(), cx);

        // Two agent tabs: activate tab 0 while agent edits tab 1 (non-active background tab).
        let doc_a = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        let doc_b = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        let doc_a_ent = agent
            .host
            .read_with(cx, |h, _| h.document(agent.session, doc_a))
            .unwrap();
        let doc_b_ent = agent
            .host
            .read_with(cx, |h, _| h.document(agent.session, doc_b))
            .unwrap();
        cx.update(|window, cx| {
            let idx_a = h
                .workspace
                .read(cx)
                .documents()
                .iter()
                .position(|d| d == &doc_a_ent)
                .unwrap();
            h.workspace
                .update(cx, |ws, cx| ws.activate(idx_a, window, cx));
        });
        cx.run_until_parked();

        // Enqueue request on non-active tab B + second request on tab A (FIFO 1 of 2 -> 1 of 1).
        let slot_b = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_b, 0, vec![place("R1", Pt::ZERO)], None),
                    cx,
                )
            }),
            cx,
        );
        let slot_a1 = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_a, 0, vec![place("R1", Pt::ZERO)], None),
                    cx,
                )
            }),
            cx,
        );
        cx.update(|_, cx| {
            // Workspace switched to tab B automatically so its ghosts are visible.
            assert_eq!(h.workspace.read(cx).active_document(), Some(&doc_b_ent));
            let dlg = agent.host.read(cx).active_approval_dialog().unwrap();
            assert_eq!(dlg.read(cx).prompt().queue_position, 1);
            assert_eq!(dlg.read(cx).prompt().queue_total, 2);
            assert!(
                doc_b_ent
                    .read(cx)
                    .canvas()
                    .read(cx)
                    .overlay()
                    .unwrap()
                    .read(cx)
                    .agent_ghost()
                    .is_some()
            );
        });

        // Urgent user modal (CloseDirty on a dirty user tab) defers active approval to queue
        // front and clears ghost; after Cancelling CloseDirty, approval re-opens intact.
        let dirty_doc = cx.update(|window, cx| {
            let ent = cx.new(|_| Doc::new());
            let doc_ent = h
                .workspace
                .update(cx, |ws, cx| {
                    ws.open_doc(ent, None, "DirtyTab.omni".into(), window, cx)
                })
                .unwrap();
            let raw = doc_ent.read(cx).doc().clone();
            raw.update(cx, |d, _| {
                d.apply(Command::AddLabel(Label {
                    at: Pt::ZERO,
                    text: "DIRTY".into(),
                }))
                .unwrap();
            });
            doc_ent
        });
        cx.update(|window, cx| {
            let idx_dirty = h
                .workspace
                .read(cx)
                .documents()
                .iter()
                .position(|d| d == &dirty_doc)
                .unwrap();
            h.workspace
                .update(cx, |ws, cx| ws.close_tab(idx_dirty, window, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(h.shell.read(cx).has_open_modal(cx));
            assert!(agent.host.read(cx).active_approval_dialog().is_none());
            assert!(
                doc_b_ent
                    .read(cx)
                    .canvas()
                    .read(cx)
                    .overlay()
                    .unwrap()
                    .read(cx)
                    .agent_ghost()
                    .is_none()
            );
        });
        // Cancel UnsavedDialog (`escape`), re-presenting deferred tab B approval (`1 of 2`).
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let dlg = agent.host.read(cx).active_approval_dialog().unwrap();
            assert_eq!(dlg.read(cx).prompt().doc_id, doc_b);
            assert_eq!(dlg.read(cx).prompt().queue_total, 2);
        });

        // Enable Tier-1 session toggle while approving B -> A1 (valid rev 0) auto-commits without
        // dialog, while a queued stale A2 (planned at rev 0) fails StaleRevision automatically.
        let slot_a2_stale = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(
                        doc_a,
                        0,
                        vec![place(
                            "R2",
                            Pt {
                                x: 8 * GRID_NM,
                                y: 0,
                            },
                        )],
                        None,
                    ),
                    cx,
                )
            }),
            cx,
        );
        // Toggle Tier-1 checkbox on active dialog for B (`shift-tab space tab tab enter`).
        cx.simulate_keystrokes("shift-tab space tab tab enter");
        let resp_b = finish_started(&slot_b, cx);
        let resp_a1 = finish_started(&slot_a1, cx);
        let resp_a2_stale = finish_started(&slot_a2_stale, cx);
        assert_eq!(resp_b.revision(), Some(1));
        assert_eq!(resp_a1.revision(), Some(1));
        assert_eq!(code_of(&resp_a2_stale), Some(ErrorCode::StaleRevision));

        // Tier-2 Save on doc_b (even with Tier-1 session auto-approve active!) still prompts
        // interactively in AgentApprovalDialog.
        let save_target = root.path("after-toggle.omni");
        let slot_save = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    Request::new(
                        Operation::Save(SaveArgs {
                            doc_id: doc_b,
                            path: Some(save_target.display().to_string()),
                            approval: None,
                        }),
                        None,
                    )
                    .unwrap(),
                    cx,
                )
            }),
            cx,
        );
        cx.update(|_, cx| {
            let dlg = agent.host.read(cx).active_approval_dialog().unwrap();
            assert_eq!(dlg.read(cx).prompt().tier, Tier::WriteFile);
        });
        cx.simulate_keystrokes("tab enter");
        let save_resp = finish_started(&slot_save, cx);
        assert!(save_resp.outcome().is_ok(), "{:?}", save_resp.outcome());
        assert!(save_target.exists());

        // New session resets Tier-1 auto-approve to false (`AQ7`).
        let session2 = agent.host.update(cx, |h, _| h.open_session());
        assert!(
            agent
                .host
                .read_with(cx, |h, _| !h.is_session_tier1_auto_approve(session2))
        );

        // Revoke Tier-1 session toggle cleanly, then verify gesture gate: while user is dragging
        // R1 on tab B, an approval queued for tab A waits without stealing focus or switching
        // tabs until the drag ends.
        agent.host.update(cx, |h, cx| {
            h.set_session_tier1_auto_approve(agent.session, false, cx);
        });
        cx.update(|window, cx| {
            let idx_b = h
                .workspace
                .read(cx)
                .documents()
                .iter()
                .position(|d| d == &doc_b_ent)
                .unwrap();
            h.workspace
                .update(cx, |ws, cx| ws.activate(idx_b, window, cx));
        });
        cx.run_until_parked();
        let drag_start = cx.update(|_, cx| {
            let p = doc_b_ent
                .read(cx)
                .canvas()
                .read(cx)
                .camera()
                .world_to_screen(Pt::ZERO);
            gpui::Point {
                x: gpui::px(p.x as f32),
                y: gpui::px(p.y as f32),
            }
        });
        let drag_mid = gpui::Point {
            x: drag_start.x + gpui::px(16.0),
            y: drag_start.y,
        };
        cx.simulate_mouse_move(drag_start, None, Modifiers::none());
        cx.simulate_mouse_down(drag_start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(drag_mid, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let held_slot = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(
                        doc_a,
                        1,
                        vec![place(
                            "HELD",
                            Pt {
                                x: 0,
                                y: 8 * GRID_NM,
                            },
                        )],
                        None,
                    ),
                    cx,
                )
            }),
            cx,
        );
        cx.update(|_, cx| {
            assert!(!h.shell.read(cx).has_open_modal(cx));
            assert_eq!(agent.host.read(cx).pending_approval_count(agent.session), 1);
            assert_eq!(h.workspace.read(cx).active_document(), Some(&doc_b_ent));
        });
        cx.simulate_mouse_up(drag_mid, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(h.shell.read(cx).has_open_modal(cx));
            assert_eq!(h.workspace.read(cx).active_document(), Some(&doc_a_ent));
        });
        cx.simulate_keystrokes("escape");
        assert_eq!(
            code_of(&finish_started(&held_slot, cx)),
            Some(ErrorCode::ApprovalDenied)
        );

        // Cap check: 64 queued requests hold, 65th fails with LimitExceeded.
        let doc2 = sync_call_in(&agent, session2, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        let mut hold_slots = Vec::new();
        for idx in 0..MAX_PENDING_APPROVALS {
            let s = start_task(
                agent.host.update(cx, |h, cx| {
                    h.submit(
                        session2,
                        apply_req(
                            doc2,
                            0,
                            vec![place(
                                &format!("Q{idx}"),
                                Pt {
                                    x: (i32::try_from(idx).unwrap() + 1) * 4 * GRID_NM,
                                    y: 4 * GRID_NM,
                                },
                            )],
                            None,
                        ),
                        cx,
                    )
                }),
                cx,
            );
            hold_slots.push(s);
        }
        let overflow = resolve_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    session2,
                    apply_req(doc2, 0, vec![place("OVERFLOW", Pt::ZERO)], None),
                    cx,
                )
            }),
            cx,
        );
        assert_eq!(code_of(&overflow), Some(ErrorCode::LimitExceeded));

        agent
            .host
            .update(cx, |h, cx| assert!(h.detach_session(session2, cx)));
        for s in hold_slots {
            assert_eq!(code_of(&finish_started(&s, cx)), Some(ErrorCode::Cancelled));
        }
    }

    fn shift_pt(p: gpui::Point<gpui::Pixels>, dx: f32, dy: f32) -> gpui::Point<gpui::Pixels> {
        gpui::Point::new(p.x + px(dx), p.y + px(dy))
    }

    fn submit_and_resolve(agent: &AppAgent, req: Request, cx: &mut VisualTestContext) -> Response {
        let task = agent
            .host
            .update(cx, |h, cx| h.submit(agent.session, req, cx));
        resolve_task(task, cx)
    }

    #[gpui::test]
    fn phase1_refuses_active_gesture_immediately_and_preserves_crosstab_deferral(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let dir = TestRootDir::new("phase1-gesture");
        let agent = attach_app(&h, dir.roots(), cx);
        let doc_a = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        let doc_b = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        let tab_a = agent
            .host
            .read_with(cx, |h, _| h.document(agent.session, doc_a))
            .unwrap();

        // Activate tab_a and start an anchored wire gesture on it.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                let idx = ws
                    .documents()
                    .iter()
                    .position(|d| d == &tab_a)
                    .expect("tab_a index");
                ws.activate(idx, window, cx);
            });
        });
        cx.run_until_parked();
        let canvas_center = cx.update(|_, cx| {
            let p = tab_a
                .read(cx)
                .canvas()
                .read(cx)
                .camera()
                .world_to_screen(Pt::ZERO);
            gpui::Point::new(px(p.x as f32), px(p.y as f32))
        });
        cx.simulate_keystrokes("w");
        cx.simulate_mouse_move(canvas_center, None, Modifiers::none());
        cx.simulate_mouse_down(canvas_center, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(canvas_center, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();

        // Active gesture on tab_a refuses Apply, ApplyJob, Undo immediately (`AINV13`).
        for req in [
            apply_req(doc_a, 0, vec![place("R1", Pt::ZERO)], Some("g-apply")),
            Request::new(
                Operation::ApplyJob(EditArgs {
                    doc_id: doc_a,
                    expected_revision: 0,
                    operations: vec![place("R1", Pt::ZERO)],
                    circuit: None,
                }),
                Some("g-job".into()),
            )
            .unwrap(),
            Request::new(
                Operation::Undo(RevArgs {
                    doc_id: doc_a,
                    expected_revision: 0,
                }),
                None,
            )
            .unwrap(),
        ] {
            let resp = submit_and_resolve(&agent, req, cx);
            assert_eq!(code_of(&resp), Some(ErrorCode::UserGestureInProgress));
            assert!(resp.outcome().as_ref().unwrap_err().retryable());
        }
        assert!(!agent.host.read_with(cx, |h, _| h.has_pending_approvals()));

        // Cross-tab approval on tab_b still queues and defers dialog until tab_a gesture ends.
        let held_b = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_b, 0, vec![place("R2", Pt::ZERO)], Some("g-b-defer")),
                    cx,
                )
            }),
            cx,
        );
        assert!(
            agent
                .host
                .read_with(cx, |h, _| h.active_approval_dialog().is_none())
        );
        assert_eq!(
            agent
                .host
                .read_with(cx, |h, _| h.pending_approval_count(agent.session)),
            1
        );

        // End anchored wire on tab_a; deferred dialog for tab_b presents.
        cx.simulate_keystrokes("escape escape");
        cx.run_until_parked();
        assert!(
            agent
                .host
                .read_with(cx, |h, _| h.active_approval_dialog().is_some())
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(
            code_of(&finish_started(&held_b, cx)),
            Some(ErrorCode::ApprovalDenied)
        );

        // Retry with same key succeeds past retryable UserGestureInProgress once idle.
        let retry_a = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_a, 0, vec![place("R1", Pt::ZERO)], Some("g-apply")),
                    cx,
                )
            }),
            cx,
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(
            code_of(&finish_started(&retry_a, cx)),
            Some(ErrorCode::ApprovalDenied)
        );

        // WorkspaceDrag refuses every tab immediately.
        cx.simulate_keystrokes("ctrl-2");
        let splitter = bounds(cx, "splitter-bottom").center();
        cx.simulate_mouse_move(splitter, None, Modifiers::none());
        cx.simulate_mouse_down(splitter, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            shift_pt(splitter, 0.0, -20.0),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        let drag_refused = submit_and_resolve(
            &agent,
            apply_req(doc_b, 0, vec![place("R3", Pt::ZERO)], None),
            cx,
        );
        assert_eq!(
            code_of(&drag_refused),
            Some(ErrorCode::UserGestureInProgress)
        );
        cx.simulate_mouse_up(
            shift_pt(splitter, 0.0, -20.0),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
    }

    #[gpui::test]
    fn session_checkbox_click_bounds_and_reject_does_not_enable_auto_approve(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let dir = TestRootDir::new("checkbox-reject");
        let agent = attach_app(&h, dir.roots(), cx);
        let doc_id = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();

        let s1 = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_id, 0, vec![place("R1", Pt::ZERO)], Some("cb-1")),
                    cx,
                )
            }),
            cx,
        );
        let s2 = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(
                        doc_id,
                        0,
                        vec![place(
                            "R2",
                            Pt {
                                x: 4 * GRID_NM,
                                y: 0,
                            },
                        )],
                        Some("cb-2"),
                    ),
                    cx,
                )
            }),
            cx,
        );

        let dialog = agent
            .host
            .read_with(cx, |h, _| h.active_approval_dialog())
            .expect("dialog open");
        let toggle_pt = bounds(cx, "agent-approval-session-toggle").center();

        // Press inside checkbox and release outside -> must NOT toggle (Minor 3).
        cx.simulate_mouse_down(toggle_pt, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(
            shift_pt(toggle_pt, 400.0, 400.0),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert!(!dialog.read_with(cx, |d, _| d.session_auto_approve()));

        // Click inside checkbox -> toggles dialog visual state, NOT host session policy yet (AQ7).
        cx.simulate_mouse_down(toggle_pt, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(toggle_pt, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(dialog.read_with(cx, |d, _| d.session_auto_approve()));
        assert!(
            !agent
                .host
                .read_with(cx, |h, _| h.is_session_tier1_auto_approve(agent.session)),
            "AQ7: session_tier1_auto_approve must stay false until Approve"
        );

        // Rejecting or Escaping leaves tier1_auto_approve false and drops challenge (Minor 1).
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(
            code_of(&finish_started(&s1, cx)),
            Some(ErrorCode::ApprovalDenied)
        );
        assert!(
            !agent
                .host
                .read_with(cx, |h, _| h.is_session_tier1_auto_approve(agent.session))
        );
        let dialog2 = agent
            .host
            .read_with(cx, |h, _| h.active_approval_dialog())
            .expect("second Tier-1 edit must still open interactive dialog");
        assert!(!dialog2.read_with(cx, |d, _| d.session_auto_approve()));
        dialog2.update(cx, |d, cx| d.decide(ApprovalDecision::Reject, cx));
        cx.run_until_parked();
        assert_eq!(
            code_of(&finish_started(&s2, cx)),
            Some(ErrorCode::ApprovalDenied)
        );
    }

    const ASK_ITEM: &str = "tools.ask_before_agent_edits";

    fn ask_item_enabled(h: &H, cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        cx.update(|_, cx| {
            let state = h.workspace.read(cx).command_state().unwrap().read(cx);
            (crate::actions::action_spec(ASK_ITEM).unwrap().enabled)(state)
        })
    }

    /// Opens Tools and clicks the item, as a person would.
    fn click_ask_item(cx: &mut VisualTestContext) {
        for selector in ["menu-tools", "menu-item-tools.ask_before_agent_edits"] {
            let at = bounds(cx, selector).center();
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
        }
    }

    fn submit_part(
        agent: &AppAgent,
        session: SessionId,
        doc_id: DocId,
        rev: u64,
        cx: &mut VisualTestContext,
    ) -> Arc<Mutex<Option<Response>>> {
        let at = Pt {
            x: rev as i32 * 8 * GRID_NM,
            y: 0,
        };
        let op = place(&format!("R{}", rev + 1), at);
        let task = agent.host.update(cx, |h, cx| {
            h.submit(session, apply_req(doc_id, rev, vec![op], None), cx)
        });
        start_task(task, cx)
    }

    fn dialog_open(agent: &AppAgent, cx: &mut VisualTestContext) -> bool {
        agent
            .host
            .read_with(cx, |h, _| h.active_approval_dialog().is_some())
    }

    /// AQ7, A4.6: the checkbox hides the dialog it lives on, so the menu item is the way back.
    #[gpui::test]
    fn ask_before_agent_edits_menu_item_turns_auto_approve_off(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dir = TestRootDir::new("ask-again");
        let agent = attach_app(&h, dir.roots(), cx);
        let doc = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        assert!(!ask_item_enabled(&h, cx), "no session has it on (UINV5)");

        // Tick the checkbox and approve.
        let first = submit_part(&agent, agent.session, doc, 0, cx);
        assert!(dialog_open(&agent, cx));
        assert!(!ask_item_enabled(&h, cx), "nothing is on until Approve");
        cx.simulate_keystrokes("shift-tab space tab tab enter");
        assert_eq!(finish_started(&first, cx).revision(), Some(1));
        assert!(ask_item_enabled(&h, cx));

        // The next edit applies without a dialog.
        let second = submit_part(&agent, agent.session, doc, 1, cx);
        assert!(!dialog_open(&agent, cx));
        assert_eq!(finish_started(&second, cx).revision(), Some(2));

        // Choosing the item changes no document, and the edit after it asks again, unticked.
        click_ask_item(cx);
        assert!(!ask_item_enabled(&h, cx));
        let third = submit_part(&agent, agent.session, doc, 2, cx);
        let dialog = agent
            .host
            .read_with(cx, |h, _| h.active_approval_dialog())
            .expect("the edit after the menu item asks");
        assert!(!dialog.read_with(cx, |d, _| d.session_auto_approve()));
        assert!(third.lock().unwrap().is_none(), "still waiting");
        cx.simulate_keystrokes("tab enter");
        assert_eq!(finish_started(&third, cx).revision(), Some(3));
        assert!(!ask_item_enabled(&h, cx), "approving did not turn it on");
    }

    /// A4.6: one choice covers every session, detaching the last one disables the item, and a
    /// disabled item does nothing (UINV5).
    #[gpui::test]
    fn ask_before_agent_edits_clears_every_session_and_follows_detach(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dir = TestRootDir::new("ask-again-two");
        let agent = attach_app(&h, dir.roots(), cx);
        let other = agent.host.update(cx, |h, _| h.open_session());
        let set = |session, on, cx: &mut VisualTestContext| {
            agent.host.update(cx, |h, cx| {
                h.set_session_tier1_auto_approve(session, on, cx);
            });
        };
        let on = |session, cx: &mut VisualTestContext| {
            agent
                .host
                .read_with(cx, |h, _| h.is_session_tier1_auto_approve(session))
        };
        sync_call(&agent, Operation::New(NoArgs {}), cx);

        set(agent.session, true, cx);
        set(other, true, cx);
        assert!(ask_item_enabled(&h, cx));
        click_ask_item(cx);
        assert!(!on(agent.session, cx) && !on(other, cx));
        assert!(!ask_item_enabled(&h, cx));

        // It never turns auto-approve on, by menu or by dispatch.
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::actions::AskBeforeAgentEdits), cx);
        });
        cx.run_until_parked();
        assert!(!on(agent.session, cx) && !on(other, cx));

        // It stays enabled until the last session with the flag has gone.
        set(agent.session, true, cx);
        set(other, true, cx);
        agent.host.update(cx, |h, cx| h.detach_session(other, cx));
        assert!(ask_item_enabled(&h, cx));
        agent
            .host
            .update(cx, |h, cx| h.detach_session(agent.session, cx));
        assert!(!ask_item_enabled(&h, cx));

        // The synchronous teardown path reports it as well.
        let last = agent.host.update(cx, |h, _| h.open_session());
        set(last, true, cx);
        assert!(ask_item_enabled(&h, cx));
        agent.host.update(cx, |h, _| h.close_session(last));
        assert!(!ask_item_enabled(&h, cx));
    }

    /// A4.6: a session that had auto-approve on before `Shell` attached can still be turned off.
    #[gpui::test]
    fn ask_before_agent_edits_is_enabled_when_the_shell_attaches_late(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dir = TestRootDir::new("ask-again-late");
        let window = cx.update(|window, _| window.window_handle());
        let workspace = h.workspace.downgrade();
        let host = cx.new(|_| AgentHost::new(window, workspace, app_policy(dir.roots())));
        let session = host.update(cx, |host, cx| {
            let session = host.open_session();
            host.set_session_tier1_auto_approve(session, true, cx);
            session
        });
        assert!(host.read_with(cx, |host, _| host.is_session_tier1_auto_approve(session)));
        cx.run_until_parked();
        assert!(!ask_item_enabled(&h, cx), "no Shell attached yet");

        let shell = h.shell.downgrade();
        host.update(cx, |host, cx| host.set_shell(shell, cx));
        assert!(ask_item_enabled(&h, cx));
        click_ask_item(cx);
        assert!(!host.read_with(cx, |host, _| host.is_session_tier1_auto_approve(session)));
        assert!(!ask_item_enabled(&h, cx));
    }

    /// A4.6: an edit queued behind another dialog was not yet approved, so it asks once cleared; the
    /// edit committed before the clear stays committed exactly once.
    #[gpui::test]
    fn clearing_auto_approve_makes_a_queued_edit_ask_and_keeps_the_committed_one(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let dir = TestRootDir::new("ask-again-queued");
        let agent = attach_app(&h, dir.roots(), cx);
        let doc = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        agent.host.update(cx, |h, cx| {
            h.set_session_tier1_auto_approve(agent.session, true, cx);
        });
        let done = submit_part(&agent, agent.session, doc, 0, cx);
        assert_eq!(finish_started(&done, cx).revision(), Some(1));

        // Another modal holds the queue, then the flag is cleared before the edit reaches the front.
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::actions::Preferences), cx);
        });
        cx.run_until_parked();
        assert!(h.shell.read_with(cx, |s, cx| s.has_open_modal(cx)));
        let queued = submit_part(&agent, agent.session, doc, 1, cx);
        assert!(queued.lock().unwrap().is_none());
        agent
            .host
            .update(cx, |h, cx| h.clear_tier1_auto_approve(cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(dialog_open(&agent, cx), "the queued edit asks");
        let entity = agent
            .host
            .read_with(cx, |h, _| h.document(agent.session, doc))
            .unwrap();
        cx.update(|_, cx| assert_eq!(entity.read(cx).doc().read(cx).revision(), 1));
        cx.simulate_keystrokes("tab enter");
        assert_eq!(finish_started(&queued, cx).revision(), Some(2));
    }

    #[gpui::test]
    fn oneshot_drop_wakes_and_dropped_document_settles_without_stalling_queue(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let dir = TestRootDir::new("oneshot-dead-doc");
        let agent = attach_app(&h, dir.roots(), cx);
        let doc1 = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();

        // Part A: dropping OneshotSender without .send() wakes OneshotReceiver -> None.
        let (tx, rx) = oneshot::<u32>();
        let got: Arc<Mutex<Option<Option<u32>>>> = Arc::new(Mutex::new(None));
        let got_w = Arc::clone(&got);
        cx.spawn(async move |_| {
            *got_w.lock().expect("slot") = Some(rx.await);
        })
        .detach();
        cx.run_until_parked();
        assert!(got.lock().expect("slot").is_none());
        drop(tx);
        cx.run_until_parked();
        assert_eq!(*got.lock().expect("slot"), Some(None));

        // Part B: queued item whose WeakEntity<Document> upgrades to None settles DocumentNotFound
        // in present_approval_item and advances the queue to subsequent live items.
        let (dead_tx, dead_rx) = oneshot::<Response>();
        let (dead_weak, dead_lineage) = {
            let doc_ent = agent
                .host
                .read_with(cx, |h, _| h.document(agent.session, doc1))
                .unwrap();
            let clone_raw = doc_ent.read_with(cx, |d, cx| d.doc().read(cx).fork());
            let dead_lineage = clone_raw.lineage();
            let raw_entity = cx.new(|_| clone_raw);
            let detached_entity = cx.update(|_, cx| {
                let th = theme::theme(cx);
                cx.new(|cx| Document::from_doc(raw_entity, None, "Dead".into(), th, cx))
            });
            (detached_entity.downgrade(), dead_lineage)
        };
        cx.run_until_parked();
        let dead_resp = start_task(
            cx.spawn(async move |_| dead_rx.await.unwrap_or_else(closed_window)),
            cx,
        );
        let dead_req = apply_req(doc1, 0, vec![place("DEAD", Pt::ZERO)], None);
        let dead_item = QueuedApproval {
            ticket: Ticket::default(),
            pending_id: 9_999,
            session: agent.session,
            doc_id: doc1,
            target_document: dead_weak,
            tab_name: "Dead".into(),
            base_revision: 0,
            base_lineage: dead_lineage,
            approval_id: "ap-dead".into(),
            effect: Effect::Edit,
            effect_digest: "ed-dead".into(),
            tier: Tier::Edit,
            ghost: None,
            cancel: CancelToken::new(),
            wire_key: None,
            work: PendingWork::Apply {
                request: dead_req,
                op_count: 1,
                op_breakdown: Vec::new(),
                diff_summary: DiffSummary {
                    added: 1,
                    modified: 0,
                    removed: 0,
                    nets_changed: false,
                    truncated: false,
                },
                preview_id: preview::preview_id(doc1, 0, &[], &WiringPrefs::default()),
                reply: dead_tx,
            },
        };

        let live_slot = start_task(
            agent.host.update(cx, |host, cx| {
                let live_req = apply_req(doc1, 0, vec![place("R1", Pt::ZERO)], None);
                let live_task = host.submit(agent.session, live_req, cx);
                // Reorder or test present_approval_item directly before pumping live item.
                let ws = host.workspace().upgrade().unwrap();
                let sh = host.approval.shell.as_ref().unwrap().upgrade().unwrap();
                assert!(!host.present_approval_item(dead_item, 1, 2, &ws, &sh, cx));
                live_task
            }),
            cx,
        );
        assert_eq!(
            code_of(&finish_started(&dead_resp, cx)),
            Some(ErrorCode::DocumentNotFound)
        );
        let dialog = agent
            .host
            .read_with(cx, |h, _| h.active_approval_dialog())
            .expect("live queued item still opens dialog");
        dialog.update(cx, |d, cx| d.decide(ApprovalDecision::Approve, cx));
        cx.run_until_parked();
        assert!(finish_started(&live_slot, cx).outcome().is_ok());
    }

    #[gpui::test]
    fn apply_job_challenge_failure_settles_detached_job_failed(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dir = TestRootDir::new("job-challenge-fail");
        let window = cx.update(|window, _| window.window_handle());
        let policy = Policy::custom(
            dir.roots(),
            omnia_agent::approval::TierDecision::Deny,
            omnia_agent::approval::TierDecision::RequireEcho,
            omnia_agent::approval::TierDecision::RequireEcho,
        );
        let host = cx.new(|cx| {
            let mut host = AgentHost::new(window, h.workspace.downgrade(), policy);
            host.set_shell(h.shell.downgrade(), cx);
            host
        });
        let session = host.update(cx, |host, _| host.open_session());
        let agent = AppAgent { host, session };

        let doc_id = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        let started = submit_and_resolve(
            &agent,
            Request::new(
                Operation::ApplyJob(EditArgs {
                    doc_id,
                    expected_revision: 0,
                    operations: vec![place("R1", Pt::ZERO)],
                    circuit: None,
                }),
                None,
            )
            .unwrap(),
            cx,
        );
        let Output::JobStarted(job) = started.outcome().as_ref().unwrap() else {
            panic!("expected JobStarted, got {started:?}");
        };
        let status = sync_call(
            &agent,
            Operation::JobStatus(JobArgs { job_id: job.job_id }),
            cx,
        );
        let Output::Job(state) = status.outcome().as_ref().unwrap() else {
            panic!("expected Job, got {status:?}");
        };
        assert_eq!(state.state, JobPhase::Failed);
        assert_eq!(
            state.error.as_ref().map(AgentError::code),
            Some(ErrorCode::ApprovalDenied)
        );
    }

    #[gpui::test]
    fn keyed_apply_job_and_phase1_non_retryable_errors_preserve_idempotency(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let dir = TestRootDir::new("phase1-idempotency");
        let agent = attach_app(&h, dir.roots(), cx);
        let doc_id = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();

        // 1. Keyed apply_job returns cached JobStarted on same replay and IdempotencyConflict on mismatch.
        let job_req = Request::new(
            Operation::ApplyJob(EditArgs {
                doc_id,
                expected_revision: 0,
                operations: vec![place("R1", Pt::ZERO)],
                circuit: None,
            }),
            Some("k-job".into()),
        )
        .unwrap();
        let job_first = resolve_task(
            agent
                .host
                .update(cx, |h, cx| h.submit(agent.session, job_req.clone(), cx)),
            cx,
        );
        let Output::JobStarted(s1) = job_first.outcome().as_ref().unwrap() else {
            panic!("expected JobStarted");
        };
        let job_replay = resolve_task(
            agent
                .host
                .update(cx, |h, cx| h.submit(agent.session, job_req, cx)),
            cx,
        );
        let Output::JobStarted(s2) = job_replay.outcome().as_ref().unwrap() else {
            panic!("expected cached JobStarted");
        };
        assert_eq!(s1.job_id, s2.job_id);
        let job_conflict = submit_and_resolve(
            &agent,
            Request::new(
                Operation::ApplyJob(EditArgs {
                    doc_id,
                    expected_revision: 0,
                    operations: vec![place("R2", Pt::ZERO)],
                    circuit: None,
                }),
                Some("k-job".into()),
            )
            .unwrap(),
            cx,
        );
        assert_eq!(code_of(&job_conflict), Some(ErrorCode::IdempotencyConflict));

        // 2. Phase-1 non-retryable apply failure (`UnknownSymbol`) caches for same-key replay.
        let bad_sym = EditOp::PlacePart {
            symbol: "NoSuchSymbol".into(),
            at: WirePoint(Pt::ZERO),
            orient: OrientName(Orient::IDENTITY),
            designator: "X1".into(),
            value: "1".into(),
        };
        let apply_bad = apply_req(doc_id, 0, vec![bad_sym], Some("k-apply-err"));
        let r1 = submit_and_resolve(&agent, apply_bad.clone(), cx);
        assert_eq!(code_of(&r1), Some(ErrorCode::UnknownSymbol));
        let r2 = submit_and_resolve(&agent, apply_bad, cx);
        assert_eq!(code_of(&r2), Some(ErrorCode::UnknownSymbol));
        let apply_conflict = submit_and_resolve(
            &agent,
            apply_req(doc_id, 0, vec![place("R3", Pt::ZERO)], Some("k-apply-err")),
            cx,
        );
        assert_eq!(
            code_of(&apply_conflict),
            Some(ErrorCode::IdempotencyConflict)
        );
        let st_apply = sync_call(
            &agent,
            Operation::RequestStatus(KeyArgs {
                idempotency_key: "k-apply-err".into(),
            }),
            cx,
        );
        assert!(matches!(
            st_apply.outcome(),
            Ok(Output::RequestStatus(RequestStatus::Failed { .. }))
        ));

        // 3. Phase-1 non-retryable undo failure (`NothingToUndo`) caches for same-key replay.
        let undo_bad = Request::new(
            Operation::Undo(RevArgs {
                doc_id,
                expected_revision: 0,
            }),
            Some("k-undo-err".into()),
        )
        .unwrap();
        assert_eq!(
            code_of(&submit_and_resolve(&agent, undo_bad.clone(), cx)),
            Some(ErrorCode::NothingToUndo)
        );
        assert_eq!(
            code_of(&submit_and_resolve(&agent, undo_bad, cx)),
            Some(ErrorCode::NothingToUndo)
        );
        let undo_conflict = submit_and_resolve(
            &agent,
            Request::new(
                Operation::Redo(RevArgs {
                    doc_id,
                    expected_revision: 0,
                }),
                Some("k-undo-err".into()),
            )
            .unwrap(),
            cx,
        );
        assert_eq!(
            code_of(&undo_conflict),
            Some(ErrorCode::IdempotencyConflict)
        );

        // Drain the queued job approval cleanly.
        agent
            .host
            .read_with(cx, |h, _| h.active_approval_dialog())
            .expect("pending job dialog")
            .update(cx, |d, cx| d.decide(ApprovalDecision::Reject, cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn direct_handle_refuses_mutations_under_app_policy_and_drops_stale_challenge(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let dir = TestRootDir::new("handle-ad7");
        let agent = attach_app(&h, dir.roots(), cx);
        let doc_id = sync_call(&agent, Operation::New(NoArgs {}), cx)
            .doc_id()
            .unwrap();
        let tab = agent
            .host
            .read_with(cx, |h, _| h.document(agent.session, doc_id))
            .unwrap();

        // Direct AgentHost::handle must refuse gated mutations synchronously (`AD7`).
        let gated_ops = [
            Operation::Apply(ApplyArgs {
                doc_id,
                expected_revision: 0,
                operations: vec![place("R1", Pt::ZERO)],
                preview_id: None,
                circuit: None,
            }),
            Operation::ApplyJob(EditArgs {
                doc_id,
                expected_revision: 0,
                operations: vec![place("R1", Pt::ZERO)],
                circuit: None,
            }),
            Operation::Undo(RevArgs {
                doc_id,
                expected_revision: 0,
            }),
            Operation::Redo(RevArgs {
                doc_id,
                expected_revision: 0,
            }),
            Operation::Save(SaveArgs {
                doc_id,
                path: Some("out.omni".into()),
                approval: None,
            }),
            Operation::Close(CloseArgs {
                doc_id,
                discard_unsaved: true,
                approval: None,
            }),
        ];
        for op in gated_ops {
            let resp = sync_call(&agent, op, cx);
            assert_eq!(code_of(&resp), Some(ErrorCode::UnsupportedInMode));
        }
        assert_eq!(tab.read_with(cx, |d, cx| d.doc().read(cx).revision()), 0);

        // Submitting through `submit` opens a Tier-1 challenge; live staleness drops it (Minor 1).
        let pending = start_task(
            agent.host.update(cx, |h, cx| {
                h.submit(
                    agent.session,
                    apply_req(doc_id, 0, vec![place("R1", Pt::ZERO)], None),
                    cx,
                )
            }),
            cx,
        );
        let (old_approval_id, effect, echo) = agent.host.read_with(cx, |h, _| {
            let act = h.approval.active.as_ref().expect("active dialog item");
            (
                act.item.approval_id.clone(),
                GuardedEffect::Edit {
                    doc_id,
                    revision: 0,
                    preview_id: match &act.item.work {
                        PendingWork::Apply { preview_id, .. } => *preview_id,
                        _ => panic!("expected Apply"),
                    },
                },
                ApprovalEcho {
                    approval_id: act.item.approval_id.clone(),
                    effect_digest: act.item.effect_digest.clone(),
                },
            )
        });
        // Trigger stale revision on live doc.
        cx.update(|_, cx| {
            let raw = tab.read(cx).doc().clone();
            raw.update(cx, |doc, cx| {
                doc.apply(Command::AddLabel(Label {
                    at: Pt::ZERO,
                    text: "USER".into(),
                }))
                .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert_eq!(
            code_of(&finish_started(&pending, cx)),
            Some(ErrorCode::StaleRevision)
        );
        agent.host.update(cx, |h, _| {
            let policy = h.service.policy().clone();
            let err = h
                .approval
                .sessions
                .get_mut(&agent.session)
                .unwrap()
                .tier1_store
                .verify(&policy, &effect, Some(&echo))
                .expect_err("stale challenge must have been dropped");
            if let ErrorKind::ApprovalRequired { approval_id, .. } = err.kind {
                assert_ne!(approval_id, old_approval_id);
            }
        });
    }
}
