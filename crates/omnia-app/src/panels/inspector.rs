//! The Toolbox dock's part inspector: designator, typed parameters, the fallback value and the
//! catalog variant of the one selected part (`ui-plan.md` Toolbox inspector, `PD6`, `PD8`).
//!
//! The inspector is its own cached view (UD4), the lower panel of
//! [`super::toolbox::ToolboxPanel`] (UD24). It draws the panel's header, with the shown part's
//! designator and the collapse button, and its body. `Workspace` hands it the active
//! [`Document`] only while the Toolbox is open and the panel expanded
//! ([`PartInspector::set_document`]); the inspector reads the document and its selection at
//! render and rebuilds its fields only when the part or its definition changes, so a new
//! revision of the same part keeps the field entities, their focus and any unsaved draft.
//!
//! Every edit is one `Doc::apply` through [`omnia_canvas::OverlayView::apply_command`], the
//! path tools commit through: undo and redo, the modified flag, autosave, ERC and simulation
//! staleness all follow from the document events it causes. Validation happens here before a
//! command is built; a value that fails shows an inline error and changes nothing, and Esc
//! restores the document's value (UB3: none of this paints the sheet).

use super::{
    reveal::Reveal,
    toolbox::{header_button, panel_header},
};
use crate::key_target::KeyTargetRouter;
use crate::{
    document::{DocState, Document, SelectionTarget},
    theme::{self, ThemeObserver},
    widgets::{
        Icon, TextButton,
        button::{ClickHandler, no_pointer_focus},
        text_field::{TextField, TextFieldEvent, single_line},
    },
};
use gpui::{
    App, ClickEvent, Context, Entity, EntityId, FocusHandle, Focusable, FontWeight, IntoElement,
    KeyDownEvent, Render, Role, SharedString, Subscription, Window, div, prelude::*, px,
    transparent_black,
};
use omnia_doc::{
    Command, DocLineage, EmbeddedPartDef, EmbeddedSimBinding, GlobalLabelScale, GlobalLabelShape,
    ItemId, LabelId, LabelKind, Orient, ParamKind, ParamValue, Params, PartDefId, PartId,
    PrimitiveKind, TextField as DocTextField, parse_value, part_def::MAX_PARAM_STRING_BYTES,
};
use omnia_parts::{Catalog, PartQuery, rail_default_name};
use omnia_symbols::{SymbolId, SymbolLibrary};
use omnia_theme::Theme;
use std::sync::Arc;

/// Width of a row's label column (chosen, `07 · Part inspector` draft).
const LABEL_WIDTH: f32 = 96.0;

/// Which document state the inspector last built itself from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SyncKey {
    document: EntityId,
    lineage: DocLineage,
    revision: u64,
    state: DocState,
    target: SelectionTarget,
}

/// What the inspector shows (for tests and the render).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InspectorMode {
    /// No document, or nothing selected.
    Empty,
    /// Several items, or one wire.
    Summary { count: usize },
    /// One part.
    Part(PartId),
    /// One local net label or global label.
    Label(LabelId),
}

/// A field the inspector owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldSlot {
    Designator,
    /// `Part::value`, shown only when the definition has no primary parameter (`PD6`).
    Value,
    /// A declared parameter, by name.
    Param(Arc<str>),
}

struct FieldState {
    field: Entity<TextField>,
    /// The document's raw text for this field at the last sync.
    committed: SharedString,
    /// What the single-line `TextField` widget displays for `committed`; draft detection
    /// compares against this so display-only sanitization is never saved as a user edit.
    displayed: SharedString,
    error: Option<SharedString>,
    _subscriptions: [Subscription; 2],
}

enum ParamControl {
    Field(FieldState),
    Bool {
        on: bool,
        focus: FocusHandle,
    },
    Enum {
        variants: Vec<(Arc<str>, FocusHandle)>,
        current: Arc<str>,
    },
}

struct ParamRow {
    name: Arc<str>,
    label: SharedString,
    kind: ParamKind,
    unit: Option<SharedString>,
    overridden: bool,
    reset_focus: FocusHandle,
    control: ParamControl,
}

struct Variant {
    source_id: Arc<str>,
    name: SharedString,
}

struct VariantRow {
    source_id: Arc<str>,
    name: SharedString,
    focus: FocusHandle,
}

struct PartPanel {
    id: u64,
    document: Entity<Document>,
    part: PartId,
    def_id: PartDefId,
    lineage: DocLineage,
    is_rail: bool,
    /// Independent voltage or current source with a `waveform` selector (`dc`, `sin`, `pulse`).
    is_waveform_source: bool,
    /// Whether the collapsed `Advanced` parameter group is currently expanded.
    advanced_open: bool,
    advanced_focus: FocusHandle,
    /// The part's effective `ac_mag` (document value, never a draft) is non-zero, so the AC
    /// stimulus controls render outside the collapsed `Advanced` group (`UD12`).
    ac_active: bool,
    designator_text: SharedString,
    title: SharedString,
    binding: SharedString,
    designator: FieldState,
    value: Option<FieldState>,
    params: Vec<ParamRow>,
    primary: Option<Arc<str>>,
    /// Catalog entries for this part's symbol, by `(name, source_id)`; empty when there is
    /// only one.
    variants: Vec<VariantRow>,
    current_source: Arc<str>,
    variant_error: Option<SharedString>,
}

/// What a sync reads from the document, owned so no borrow outlives it.
struct PartSnapshot {
    document: Entity<Document>,
    part: PartId,
    def_id: PartDefId,
    lineage: DocLineage,
    designator: Arc<str>,
    value: Arc<str>,
    symbol: SymbolId,
    def: EmbeddedPartDef,
    params: Params,
}

struct LabelSnapshot {
    document: Entity<Document>,
    label: LabelId,
    lineage: DocLineage,
    text: Arc<str>,
    kind: LabelKind,
}

struct LabelPanel {
    id: u64,
    document: Entity<Document>,
    label: LabelId,
    lineage: DocLineage,
    kind: LabelKind,
    name: FieldState,
    scale: FieldState,
    kind_focus: [FocusHandle; 2],
    shape_focus: [FocusHandle; 5],
    orient_focus: [FocusHandle; 4],
    scale_focus: [FocusHandle; 6],
}

#[derive(Clone, Copy)]
enum LabelKindUpdate {
    ToLocal,
    ToGlobal,
    Shape(GlobalLabelShape),
    Orient(Orient),
    Scale(GlobalLabelScale),
}

enum Snapshot {
    Empty,
    Summary(usize),
    Part(Box<PartSnapshot>),
    Label(LabelSnapshot),
}

/// The Toolbox inspector view.
pub struct PartInspector {
    document: Option<Entity<Document>>,
    key: Option<SyncKey>,
    /// `set_document` saw a different key: rebuild at the next render.
    stale: bool,
    mode: InspectorMode,
    panel: Option<PartPanel>,
    label_panel: Option<LabelPanel>,
    next_panel_id: u64,
    /// Suppresses blur-triggered commits while an unsaved-changes modal owns focus (`UINV7`).
    defer_blur_commit: bool,
    /// The header's collapse button; `None` outside a Toolbox draws no header.
    toggle: Option<InspectorToggle>,
    /// Keeps the focused control in view: the panel is 208 high by default (UK17), so most
    /// fields start out of it.
    reveal: Reveal<FocusHandle>,
    renders: u64,
    theme_observer: ThemeObserver,
}

/// Height of the Inspector's header, and of the collapsed panel (UK17).
pub const INSPECTOR_HEADER_HEIGHT: f32 = 34.0;

/// The Inspector's collapse button: one focus handle and handler for the header drawn expanded
/// (by [`PartInspector`]) and collapsed (by the Toolbox), so keyboard focus survives a toggle.
#[derive(Clone)]
pub struct InspectorToggle {
    pub focus: FocusHandle,
    pub on_toggle: ClickHandler,
}

/// The Inspector panel's header (UK17): title, the shown part's designator and the collapse
/// button. A collapsed Inspector is not fed, so it shows no designator (chosen, U8.2).
pub(super) fn render_header(
    designator: Option<SharedString>,
    expanded: bool,
    toggle: &InspectorToggle,
    active: &'static Theme,
) -> impl IntoElement {
    let on_toggle = toggle.on_toggle.clone();
    let (icon, label) = if expanded {
        ("chevron-down", "Collapse")
    } else {
        ("chevron-up", "Expand")
    };
    panel_header("inspector-header", "Inspector", active)
        .when(!expanded, |header| header.border_b_0())
        .children(designator.map(|designator| {
            div()
                .debug_selector(|| "inspector-header-designator".to_owned())
                .flex_none()
                .max_w(px(96.0))
                .truncate()
                .font_family(crate::fonts::MONO)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(11.5))
                .text_color(theme::color(active.text_primary))
                .child(designator)
        }))
        .child(
            header_button("inspector-collapse", icon, &toggle.focus)
                .aria_label(format!("{label} Inspector"))
                .aria_expanded(expanded)
                .tooltip(label)
                .on_click(move |event, window, cx| on_toggle(event, window, cx)),
        )
}

impl Default for PartInspector {
    fn default() -> Self {
        Self::new()
    }
}

impl PartInspector {
    pub fn new() -> Self {
        Self {
            document: None,
            key: None,
            stale: false,
            mode: InspectorMode::Empty,
            panel: None,
            label_panel: None,
            next_panel_id: 1,
            defer_blur_commit: false,
            toggle: None,
            reveal: Reveal::new(),
            renders: 0,
            theme_observer: ThemeObserver::default(),
        }
    }

    /// Gives the header its collapse button (UD24).
    pub(super) fn set_toggle(&mut self, toggle: InspectorToggle) {
        self.toggle = Some(toggle);
    }

    /// Suppresses or re-enables blur-triggered commits while an unsaved-changes confirmation
    /// dialog is open, so opening the modal does not silently mutate the document before the
    /// user chooses Save, Don't Save, or Cancel (`UINV7`).
    pub fn set_defer_blur_commit(&mut self, defer: bool) {
        self.defer_blur_commit = defer;
    }

    /// Whether the inspector holds at least one valid, uncommitted field draft targeting
    /// `document_id` (`UINV7`).
    pub fn has_pending_valid_draft(&self, document_id: EntityId, cx: &App) -> bool {
        if let Some(lp) = self
            .label_panel
            .as_ref()
            .filter(|lp| lp.document.entity_id() == document_id)
        {
            let d = lp.document.read(cx);
            let doc = d.doc().read(cx);
            if d.state() == DocState::Loading
                || doc.lineage() != lp.lineage
                || doc.label(lp.label).is_none()
            {
                return false;
            }
            let raw = lp.name.field.read(cx).text();
            if raw != lp.name.displayed.as_ref() {
                let trimmed = raw.trim();
                if !trimmed.is_empty() && trimmed != lp.name.committed.as_ref() {
                    return true;
                }
            }
            if let Some(current_scale) = lp.kind.scale() {
                let raw_scale = lp.scale.field.read(cx).text();
                if raw_scale != lp.scale.displayed.as_ref()
                    && let Ok(parsed) = GlobalLabelScale::parse(raw_scale)
                    && parsed != current_scale
                {
                    return true;
                }
            }
            return false;
        }
        let Some(panel) = self
            .panel
            .as_ref()
            .filter(|panel| panel.document.entity_id() == document_id)
        else {
            return false;
        };
        let d = panel.document.read(cx);
        let doc = d.doc().read(cx);
        if d.state() == DocState::Loading
            || doc.lineage() != panel.lineage
            || doc.part_def_id(panel.part) != Some(panel.def_id)
        {
            return false;
        }
        let is_pending_valid = |slot: FieldSlot, state: &FieldState| {
            let text = state.field.read(cx).text();
            if text == state.displayed.as_ref() {
                return false;
            }
            matches!(build_field_command(panel, &slot, text), Ok(Some(_)))
        };
        if is_pending_valid(FieldSlot::Designator, &panel.designator) {
            return true;
        }
        if panel
            .value
            .as_ref()
            .is_some_and(|state| is_pending_valid(FieldSlot::Value, state))
        {
            return true;
        }
        panel.params.iter().any(|row| match &row.control {
            ParamControl::Field(state) => {
                is_pending_valid(FieldSlot::Param(row.name.clone()), state)
            }
            _ => false,
        })
    }

    /// Flushes valid pending drafts only when the active panel belongs to `document_id`.
    pub fn flush_valid_drafts_for(
        &mut self,
        document_id: EntityId,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let matches_part = self
            .panel
            .as_ref()
            .is_some_and(|panel| panel.document.entity_id() == document_id);
        let matches_label = self
            .label_panel
            .as_ref()
            .is_some_and(|lp| lp.document.entity_id() == document_id);
        if matches_part || matches_label {
            self.flush_valid_drafts(window, cx);
        }
    }

    /// The entity id of the document the inspector is currently pointing at, if any.
    pub fn document_id(&self) -> Option<EntityId> {
        self.document.as_ref().map(Entity::entity_id)
    }

    /// Releases any handles held for closed document `id` without notifying (UB5: a closed
    /// Toolbox must not render when a tab closes).
    pub fn release_document(&mut self, id: EntityId) {
        let mut released = false;
        if self.document.as_ref().is_some_and(|d| d.entity_id() == id) {
            self.document = None;
            released = true;
        }
        if self
            .panel
            .as_ref()
            .is_some_and(|panel| panel.document.entity_id() == id)
        {
            self.panel = None;
            released = true;
        }
        if self
            .label_panel
            .as_ref()
            .is_some_and(|panel| panel.document.entity_id() == id)
        {
            self.label_panel = None;
            released = true;
        }
        if released {
            self.key = None;
            self.stale = true;
            self.mode = InspectorMode::Empty;
        }
    }

    /// Releases any held document or panel handle that is no longer present in `live`,
    /// without notifying (UB5).
    pub fn release_closed_documents(&mut self, live: &[Entity<Document>]) {
        if let Some(id) = self.document.as_ref().map(Entity::entity_id)
            && !live.iter().any(|doc| doc.entity_id() == id)
        {
            self.release_document(id);
        }
        if let Some(id) = self.panel.as_ref().map(|panel| panel.document.entity_id())
            && !live.iter().any(|doc| doc.entity_id() == id)
        {
            self.release_document(id);
        }
        if let Some(id) = self
            .label_panel
            .as_ref()
            .map(|panel| panel.document.entity_id())
            && !live.iter().any(|doc| doc.entity_id() == id)
        {
            self.release_document(id);
        }
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Whether GPUI focus is on one of the inspector's controls: a field, a switch, an enum
    /// pill, a reset button, the `Advanced` toggle or a variant pill. The Toolbox asks before
    /// it hides this pane, so no hidden control keeps focus (UD22 Hidden focus, UINV15).
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        if let Some(lp) = self.label_panel.as_ref() {
            let base_focus = lp.name.field.read(cx).focus_handle(cx).is_focused(window)
                || lp.kind_focus.iter().any(|f| f.is_focused(window));
            let global_focus = lp.kind.is_global()
                && (lp.shape_focus.iter().any(|f| f.is_focused(window))
                    || lp.orient_focus.iter().any(|f| f.is_focused(window))
                    || lp.scale.field.read(cx).focus_handle(cx).is_focused(window)
                    || lp.scale_focus.iter().any(|f| f.is_focused(window)));
            return base_focus || global_focus;
        }
        let Some(panel) = self.panel.as_ref() else {
            return false;
        };
        let field = |state: &FieldState| state.field.read(cx).focus_handle(cx).is_focused(window);
        field(&panel.designator)
            || panel.value.as_ref().is_some_and(field)
            || panel.advanced_focus.is_focused(window)
            || panel
                .variants
                .iter()
                .any(|row| row.focus.is_focused(window))
            || panel.params.iter().any(|row| {
                row.reset_focus.is_focused(window)
                    || match &row.control {
                        ParamControl::Field(state) => field(state),
                        ParamControl::Bool { focus, .. } => focus.is_focused(window),
                        ParamControl::Enum { variants, .. } => {
                            variants.iter().any(|(_, focus)| focus.is_focused(window))
                        }
                    }
            })
    }

    /// What the inspector showed at its last sync.
    pub fn mode(&self) -> InspectorMode {
        self.mode
    }

    /// The field for `slot`, when the inspector shows it.
    pub fn field(&self, slot: &FieldSlot) -> Option<Entity<TextField>> {
        self.field_state(slot).map(|state| state.field.clone())
    }

    /// The inline error under `slot`, if any.
    pub fn error(&self, slot: &FieldSlot) -> Option<SharedString> {
        self.field_state(slot).and_then(|state| state.error.clone())
    }

    /// The source ids the variant switcher offers, in display order (empty when hidden).
    pub fn variant_sources(&self) -> Vec<Arc<str>> {
        self.panel.as_ref().map_or_else(Vec::new, |panel| {
            panel
                .variants
                .iter()
                .map(|variant| variant.source_id.clone())
                .collect()
        })
    }

    /// Points the inspector at `document` (the active tab, or `None`). Commits valid pending
    /// drafts to the outgoing document before switching tabs. Notifies only when the document,
    /// its revision or its selection target changed since the last sync, so an unchanged state
    /// renders nothing.
    pub fn set_document(&mut self, document: Option<Entity<Document>>, cx: &mut Context<Self>) {
        let same_document = self.document.as_ref().map(Entity::entity_id)
            == document.as_ref().map(Entity::entity_id);
        if !same_document {
            self.flush_valid_drafts(None, cx);
            self.document = document;
        }
        let key = self.current_key(cx);
        if !same_document || key != self.key {
            self.stale = true;
            cx.notify();
        }
    }

    /// Applies any valid, uncommitted field drafts on the active panel to the document that
    /// produced those fields, normalizing each committed widget to its canonical text. Invalid
    /// or refused drafts are skipped and leave the widget and document untouched.
    pub fn flush_valid_drafts(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(lp) = self.label_panel.as_ref() {
            let panel_id = lp.id;
            let document = lp.document.clone();
            let lineage = lp.lineage;
            let label = lp.label;
            let still_valid = {
                let d = document.read(cx);
                let doc = d.doc().read(cx);
                d.state() != DocState::Loading
                    && doc.lineage() == lineage
                    && doc.label(label).is_some()
            };
            if !still_valid {
                return;
            }
            let raw = lp.name.field.read(cx).text().to_owned();
            let name_changed = raw != lp.name.displayed.as_ref();
            let raw_scale = lp.scale.field.read(cx).text().to_owned();
            let scale_changed = lp.kind.is_global() && raw_scale != lp.scale.displayed.as_ref();
            let current_kind = lp.kind;
            if name_changed {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    let canonical: SharedString = trimmed.to_owned().into();
                    let command = Command::SetText {
                        item: ItemId::Label(label),
                        field: DocTextField::Label,
                        text: Arc::from(trimmed),
                    };
                    if let Ok(applied) = self.commit_command_to(&document, lineage, command, cx)
                        && let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id)
                        && (applied || canonical == lp.name.committed)
                    {
                        let displayed: SharedString = single_line(&canonical).into_owned().into();
                        lp.name.committed = canonical;
                        lp.name.displayed = displayed.clone();
                        let had_error = lp.name.error.take().is_some();
                        let field = lp.name.field.clone();
                        let win_ref = window.as_deref();
                        field.update(cx, |field, cx| {
                            if field.text() != displayed.as_ref() {
                                field.set_text_in(&displayed, win_ref, cx);
                            }
                            field.set_invalid(false, cx);
                        });
                        if had_error {
                            cx.notify();
                        }
                    }
                }
            }
            if scale_changed
                && let LabelKind::Global {
                    shape,
                    orient,
                    scale: _,
                } = current_kind
                && let Ok(parsed) = GlobalLabelScale::parse(&raw_scale)
            {
                let next_kind = LabelKind::Global {
                    shape,
                    orient,
                    scale: parsed,
                };
                let canonical: SharedString = format!("{}%", parsed.percent()).into();
                if let Ok(applied) = self.commit_command_to(
                    &document,
                    lineage,
                    Command::SetLabelKind {
                        label,
                        kind: next_kind,
                    },
                    cx,
                ) && let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id)
                    && (applied || canonical == lp.scale.committed)
                {
                    lp.kind = next_kind;
                    lp.scale.committed = canonical.clone();
                    lp.scale.displayed = canonical.clone();
                    let had_error = lp.scale.error.take().is_some();
                    let field = lp.scale.field.clone();
                    let win_ref = window.as_deref();
                    field.update(cx, |field, cx| {
                        if field.text() != canonical.as_ref() {
                            field.set_text_in(&canonical, win_ref, cx);
                        }
                        field.set_invalid(false, cx);
                    });
                    if had_error {
                        cx.notify();
                    }
                }
            }
            return;
        }
        let Some(panel) = self.panel.as_ref() else {
            return;
        };
        let panel_id = panel.id;
        let document = panel.document.clone();
        let lineage = panel.lineage;
        let part = panel.part;
        let def_id = panel.def_id;
        let still_valid = {
            let d = document.read(cx);
            let doc = d.doc().read(cx);
            d.state() != DocState::Loading
                && doc.lineage() == lineage
                && doc.part_def_id(part) == Some(def_id)
        };
        if !still_valid {
            return;
        }
        let mut pending: Vec<(FieldSlot, Command, SharedString)> = Vec::new();
        let mut collect = |slot: FieldSlot, state: &FieldState| {
            let text = state.field.read(cx).text().to_owned();
            if text == state.displayed.as_ref() {
                return;
            }
            if let Ok(Some((command, canonical))) = build_field_command(panel, &slot, &text) {
                pending.push((slot, command, canonical));
            }
        };
        collect(FieldSlot::Designator, &panel.designator);
        if let Some(value) = panel.value.as_ref() {
            collect(FieldSlot::Value, value);
        }
        for row in &panel.params {
            if let ParamControl::Field(state) = &row.control {
                collect(FieldSlot::Param(row.name.clone()), state);
            }
        }
        for (slot, command, canonical) in pending {
            if let Ok(applied) = self.commit_command_to(&document, lineage, command, cx)
                && self.panel.as_ref().is_some_and(|p| p.id == panel_id)
                && let Some(state) = self.field_state_mut(&slot)
                && (applied || canonical == state.committed)
            {
                let displayed: SharedString = single_line(&canonical).into_owned().into();
                state.committed = canonical;
                state.displayed = displayed.clone();
                let had_error = state.error.take().is_some();
                let field = state.field.clone();
                let win_ref = window.as_deref();
                field.update(cx, |field, cx| {
                    if field.text() != displayed.as_ref() {
                        field.set_text_in(&displayed, win_ref, cx);
                    }
                    field.set_invalid(false, cx);
                });
                if had_error {
                    cx.notify();
                }
            }
        }
    }

    /// Commits valid pending drafts to the document, then drops any remaining invalid or
    /// refused drafts by restoring every field to its canonical displayed text and clearing
    /// inline errors (`UD22` Hidden focus, close-Toolbox path).
    pub fn flush_and_discard_invalid_drafts(
        &mut self,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.flush_valid_drafts(window.as_deref_mut(), cx);
        if let Some(lp) = self.label_panel.as_mut() {
            let win_ref = window.as_deref();
            let discarded_name = discard_draft_in(&mut lp.name, win_ref, cx);
            let discarded_scale = discard_draft_in(&mut lp.scale, win_ref, cx);
            if discarded_name || discarded_scale {
                cx.notify();
            }
            return;
        }
        let Some(panel) = self.panel.as_mut() else {
            return;
        };
        let win_ref = window.as_deref();
        let mut cleared_error = false;
        cleared_error |= discard_draft_in(&mut panel.designator, win_ref, cx);
        if let Some(value) = panel.value.as_mut() {
            cleared_error |= discard_draft_in(value, win_ref, cx);
        }
        for row in &mut panel.params {
            if let ParamControl::Field(state) = &mut row.control {
                cleared_error |= discard_draft_in(state, win_ref, cx);
            }
        }
        if panel.variant_error.take().is_some() {
            cleared_error = true;
        }
        if cleared_error {
            cx.notify();
        }
    }

    fn current_key(&self, cx: &App) -> Option<SyncKey> {
        let document = self.document.as_ref()?;
        let d = document.read(cx);
        let doc = d.doc().read(cx);
        Some(SyncKey {
            document: document.entity_id(),
            lineage: doc.lineage(),
            revision: doc.revision(),
            state: d.state(),
            target: d.selection_target(cx),
        })
    }

    /// Brings the fields in line with the document now (render calls this when stale).
    pub fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.current_key(cx);
        if !self.stale && key == self.key {
            return;
        }
        self.stale = false;
        self.key = key;
        let had_focus = self
            .holds_focus(window, cx)
            .then(|| window.focused(cx))
            .flatten();
        match self.snapshot(cx) {
            Snapshot::Empty => {
                self.flush_valid_drafts(Some(window), cx);
                self.mode = InspectorMode::Empty;
                self.panel = None;
                self.label_panel = None;
            }
            Snapshot::Summary(count) => {
                self.flush_valid_drafts(Some(window), cx);
                self.mode = InspectorMode::Summary { count };
                self.panel = None;
                self.label_panel = None;
            }
            Snapshot::Label(snap) => {
                let reuse = self.label_panel.as_ref().is_some_and(|lp| {
                    lp.document.entity_id() == snap.document.entity_id()
                        && lp.label == snap.label
                        && lp.lineage == snap.lineage
                });
                if !reuse {
                    self.flush_valid_drafts(Some(window), cx);
                }
                self.mode = InspectorMode::Label(snap.label);
                self.panel = None;
                if reuse {
                    if let Some(lp) = self.label_panel.as_mut() {
                        lp.kind = snap.kind;
                        let committed: SharedString = snap.text.to_string().into();
                        if lp.name.committed != committed {
                            let is_focused =
                                lp.name.field.read(cx).focus_handle(cx).is_focused(window);
                            let unchanged =
                                lp.name.field.read(cx).text() == lp.name.displayed.as_ref();
                            lp.name.committed = committed.clone();
                            if !is_focused || unchanged {
                                lp.name.field.update(cx, |f, cx| {
                                    f.set_text(&committed, window, cx);
                                    f.set_invalid(false, cx);
                                });
                                lp.name.displayed = lp.name.field.read(cx).text().to_owned().into();
                                lp.name.error = None;
                            }
                        }
                        let scale_committed: SharedString =
                            format!("{}%", snap.kind.scale().unwrap_or_default().percent()).into();
                        if lp.scale.committed != scale_committed {
                            let is_focused =
                                lp.scale.field.read(cx).focus_handle(cx).is_focused(window);
                            let unchanged =
                                lp.scale.field.read(cx).text() == lp.scale.displayed.as_ref();
                            lp.scale.committed = scale_committed.clone();
                            if !is_focused || unchanged {
                                lp.scale.field.update(cx, |f, cx| {
                                    f.set_text(&scale_committed, window, cx);
                                    f.set_invalid(false, cx);
                                });
                                lp.scale.displayed =
                                    lp.scale.field.read(cx).text().to_owned().into();
                                lp.scale.error = None;
                            }
                        }
                    }
                } else {
                    self.label_panel = Some(self.build_label_panel(snap, window, cx));
                }
            }
            Snapshot::Part(snapshot) => {
                let reuse = self.panel.as_ref().is_some_and(|panel| {
                    panel.document.entity_id() == snapshot.document.entity_id()
                        && panel.part == snapshot.part
                        && panel.def_id == snapshot.def_id
                        && panel.lineage == snapshot.lineage
                });
                if !reuse {
                    self.flush_valid_drafts(Some(window), cx);
                }
                self.label_panel = None;
                self.mode = InspectorMode::Part(snapshot.part);
                if reuse {
                    self.refresh_panel(&snapshot, window, cx);
                } else {
                    // When rebuilding for the same part after a definition change (e.g. Undo
                    // of SetPartDef or a keyboard model switch), preserve keyboard focus and
                    // any unsubmitted field drafts on matching slots (`UINV12`, `ui-plan.md`).
                    let same_part = self.panel.as_ref().filter(|panel| {
                        panel.document.entity_id() == snapshot.document.entity_id()
                            && panel.part == snapshot.part
                            && panel.lineage == snapshot.lineage
                    });
                    let focused_variant = same_part.and_then(|panel| {
                        panel
                            .variants
                            .iter()
                            .find(|variant| variant.focus.is_focused(window))
                            .map(|variant| variant.source_id.clone())
                    });
                    let mut carried_drafts: Vec<(FieldSlot, String, Option<SharedString>, bool)> =
                        Vec::new();
                    if let Some(old_panel) = same_part {
                        let mut capture = |slot: FieldSlot, state: &FieldState| {
                            let text = state.field.read(cx).text().to_owned();
                            if text != state.displayed.as_ref() {
                                let focused =
                                    state.field.read(cx).focus_handle(cx).is_focused(window);
                                carried_drafts.push((slot, text, state.error.clone(), focused));
                            }
                        };
                        capture(FieldSlot::Designator, &old_panel.designator);
                        if let Some(value) = old_panel.value.as_ref() {
                            capture(FieldSlot::Value, value);
                        }
                        for row in &old_panel.params {
                            if let ParamControl::Field(state) = &row.control {
                                capture(FieldSlot::Param(row.name.clone()), state);
                            }
                        }
                    }
                    let mut panel = self.build_panel(*snapshot, window, cx);
                    for (slot, draft, error, focused) in carried_drafts {
                        if let Some(state) = panel_field_state_mut(&mut panel, &slot) {
                            if draft != state.displayed.as_ref() {
                                let invalid = error.is_some();
                                state.error = error;
                                state.field.update(cx, |field, cx| {
                                    field.set_text(&draft, window, cx);
                                    field.set_invalid(invalid, cx);
                                });
                            }
                            if focused {
                                let handle = state.field.read(cx).focus_handle(cx);
                                window.focus(&handle, cx);
                            }
                        }
                    }
                    if let Some(source_id) = focused_variant
                        && let Some(variant) = panel
                            .variants
                            .iter()
                            .find(|variant| variant.source_id == source_id)
                    {
                        window.focus(&variant.focus, cx);
                    }
                    self.panel = Some(panel);
                }
            }
        }
        self.key = self.current_key(cx);
        // The focused control went with its part (an undo, an agent's delete). Focus goes to the
        // sheet, or every shortcut would be dead (UINV12). Deferred: `render` calls this, and a
        // caller such as `focus_primary` may still pick a control of the new panel.
        if let Some(lost) = had_focus
            && !self.holds_focus(window, cx)
        {
            window.defer(cx, move |window, cx| {
                if window.focused(cx).is_none_or(|now| now == lost) {
                    KeyTargetRouter::focus_sheet(window, cx);
                }
            });
        }
    }

    /// Syncs, then focuses the control a double-click on `part` should land in: the primary
    /// parameter, else the first editable parameter (field, Bool switch, or selected Enum
    /// pill), else the designator. The target is always a rendered control: a primary inside
    /// the collapsed `Advanced` group expands it, and a primary the active waveform hides falls
    /// back to the first visible control (`UD12`).
    pub fn focus_primary(&mut self, part: PartId, window: &mut Window, cx: &mut Context<Self>) {
        self.stale = true;
        self.sync(window, cx);
        let Some(panel) = self.panel.as_mut().filter(|panel| panel.part == part) else {
            return;
        };
        let (primary_rows, advanced_rows) = panel.param_groups();
        let primary_idx = panel
            .primary
            .as_ref()
            .and_then(|primary| panel.params.iter().position(|row| row.name == *primary));
        let mut expand = false;
        let target = match primary_idx {
            Some(idx) if primary_rows.contains(&idx) => Some(idx),
            Some(idx) if advanced_rows.contains(&idx) => {
                expand = true;
                Some(idx)
            }
            _ => None,
        };
        let expanded = expand || panel.advanced_expanded(&advanced_rows);
        let visible = primary_rows.iter().copied().chain(
            expanded
                .then_some(advanced_rows.iter().copied())
                .into_iter()
                .flatten(),
        );
        let handle = target
            .or_else(|| {
                visible
                    .into_iter()
                    .find(|&idx| control_focus(&panel.params[idx].control, cx).is_some())
            })
            .and_then(|idx| control_focus(&panel.params[idx].control, cx));
        if expand {
            panel.advanced_open = true;
        }
        let handle = handle.unwrap_or_else(|| panel.designator.field.read(cx).focus_handle(cx));
        // The same field may have been scrolled away or hidden since it was last shown.
        self.reveal.reset();
        window.focus(&handle, cx);
        cx.notify();
    }

    fn snapshot(&self, cx: &App) -> Snapshot {
        let Some(document) = self.document.as_ref() else {
            return Snapshot::Empty;
        };
        let d = document.read(cx);
        if d.state() == DocState::Loading {
            return Snapshot::Empty;
        }
        let target = d.selection_target(cx);
        let doc = d.doc().read(cx);
        match (target.count, target.part, target.label) {
            (0, _, _) => Snapshot::Empty,
            (_, Some(part), _) => {
                let (Some(p), Some(def_id), Some(params)) =
                    (doc.part(part), doc.part_def_id(part), doc.part_params(part))
                else {
                    return Snapshot::Empty;
                };
                let Some(def) = doc.part_def(def_id) else {
                    return Snapshot::Empty;
                };
                Snapshot::Part(Box::new(PartSnapshot {
                    document: document.clone(),
                    part,
                    def_id,
                    lineage: doc.lineage(),
                    designator: p.designator.clone(),
                    value: p.value.clone(),
                    symbol: p.symbol,
                    def: def.clone(),
                    params: params.clone(),
                }))
            }
            (_, None, Some(label)) => {
                let (Some(l), Some(kind)) = (doc.label(label), doc.label_kind(label)) else {
                    return Snapshot::Empty;
                };
                Snapshot::Label(LabelSnapshot {
                    document: document.clone(),
                    label,
                    lineage: doc.lineage(),
                    text: l.text.clone(),
                    kind,
                })
            }
            (count, None, None) => Snapshot::Summary(count),
        }
    }

    fn build_label_panel(
        &mut self,
        snap: LabelSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> LabelPanel {
        let panel_id = self.next_panel_id;
        self.next_panel_id = self.next_panel_id.wrapping_add(1);
        let text: SharedString = snap.text.to_string().into();
        let field = cx.new(|cx| TextField::new("Net name", "", cx));
        field.update(cx, |field, cx| field.set_text(&text, window, cx));
        let displayed: SharedString = field.read(cx).text().to_owned().into();
        let events = cx.subscribe_in(
            &field,
            window,
            move |this, _, event: &TextFieldEvent, window, cx| match event {
                TextFieldEvent::Changed => {}
                TextFieldEvent::Submit => this.commit_label_name(panel_id, window, cx),
                TextFieldEvent::Cancel => this.revert_label_name(panel_id, window, cx),
            },
        );
        let focus = field.read(cx).focus_handle(cx);
        let blur = cx.on_blur(&focus, window, move |this, window, cx| {
            if !this.defer_blur_commit {
                this.commit_label_name(panel_id, window, cx);
            }
        });
        let name = FieldState {
            field,
            committed: text,
            displayed,
            error: None,
            _subscriptions: [events, blur],
        };
        let scale_text: SharedString =
            format!("{}%", snap.kind.scale().unwrap_or_default().percent()).into();
        let scale_field = cx.new(|cx| TextField::new("Global label scale", "100%", cx));
        scale_field.update(cx, |field, cx| field.set_text(&scale_text, window, cx));
        let scale_displayed: SharedString = scale_field.read(cx).text().to_owned().into();
        let scale_events = cx.subscribe_in(
            &scale_field,
            window,
            move |this, _, event: &TextFieldEvent, window, cx| match event {
                TextFieldEvent::Changed => {}
                TextFieldEvent::Submit => this.commit_label_scale(panel_id, window, cx),
                TextFieldEvent::Cancel => this.revert_label_scale(panel_id, window, cx),
            },
        );
        let scale_focus_handle = scale_field.read(cx).focus_handle(cx);
        let scale_blur = cx.on_blur(&scale_focus_handle, window, move |this, window, cx| {
            if !this.defer_blur_commit {
                this.commit_label_scale(panel_id, window, cx);
            }
        });
        let scale = FieldState {
            field: scale_field,
            committed: scale_text,
            displayed: scale_displayed,
            error: None,
            _subscriptions: [scale_events, scale_blur],
        };
        LabelPanel {
            id: panel_id,
            document: snap.document,
            label: snap.label,
            lineage: snap.lineage,
            kind: snap.kind,
            name,
            scale,
            kind_focus: [cx.focus_handle(), cx.focus_handle()],
            shape_focus: [
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
            ],
            orient_focus: [
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
            ],
            scale_focus: [
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
            ],
        }
    }

    fn commit_label_name(&mut self, panel_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id) else {
            return;
        };
        let raw = lp.name.field.read(cx).text().to_owned();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            lp.name.error = Some("Label name cannot be empty.".into());
            lp.name.field.update(cx, |f, cx| f.set_invalid(true, cx));
            cx.notify();
            return;
        }
        if trimmed == lp.name.committed.as_ref() {
            lp.name.error = None;
            lp.name.field.update(cx, |f, cx| f.set_invalid(false, cx));
            cx.notify();
            return;
        }
        let document = lp.document.clone();
        let lineage = lp.lineage;
        let label = lp.label;
        match self.commit_command_to(
            &document,
            lineage,
            Command::SetText {
                item: ItemId::Label(label),
                field: DocTextField::Label,
                text: Arc::from(trimmed),
            },
            cx,
        ) {
            Ok(_) => {
                if let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id) {
                    let committed: SharedString = trimmed.to_owned().into();
                    lp.name.committed = committed.clone();
                    lp.name.error = None;
                    lp.name.field.update(cx, |f, cx| {
                        f.set_text(&committed, window, cx);
                        f.set_invalid(false, cx);
                    });
                    lp.name.displayed = lp.name.field.read(cx).text().to_owned().into();
                    cx.notify();
                }
            }
            Err(message) => {
                if let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id) {
                    lp.name.error = Some(message.into());
                    lp.name.field.update(cx, |f, cx| f.set_invalid(true, cx));
                    cx.notify();
                }
            }
        }
    }

    fn revert_label_name(&mut self, panel_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id) else {
            return;
        };
        let committed = lp.name.committed.clone();
        lp.name.error = None;
        lp.name.field.update(cx, |f, cx| {
            f.set_text(&committed, window, cx);
            f.set_invalid(false, cx);
        });
        lp.name.displayed = lp.name.field.read(cx).text().to_owned().into();
        cx.notify();
    }

    fn commit_label_scale(&mut self, panel_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id) else {
            return;
        };
        let LabelKind::Global {
            shape,
            orient,
            scale: cur_scale,
        } = lp.kind
        else {
            return;
        };
        let raw = lp.scale.field.read(cx).text().to_owned();
        let parsed = match GlobalLabelScale::parse(&raw) {
            Ok(scale) => scale,
            Err(message) => {
                lp.scale.error = Some(message.into());
                lp.scale.field.update(cx, |f, cx| f.set_invalid(true, cx));
                cx.notify();
                return;
            }
        };
        let canonical: SharedString = format!("{}%", parsed.percent()).into();
        if parsed == cur_scale {
            lp.scale.committed = canonical.clone();
            lp.scale.error = None;
            lp.scale.field.update(cx, |f, cx| {
                f.set_text(&canonical, window, cx);
                f.set_invalid(false, cx);
            });
            lp.scale.displayed = lp.scale.field.read(cx).text().to_owned().into();
            cx.notify();
            return;
        }
        let document = lp.document.clone();
        let lineage = lp.lineage;
        let label = lp.label;
        let next_kind = LabelKind::Global {
            shape,
            orient,
            scale: parsed,
        };
        match self.commit_command_to(
            &document,
            lineage,
            Command::SetLabelKind {
                label,
                kind: next_kind,
            },
            cx,
        ) {
            Ok(_) => {
                if let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id) {
                    lp.kind = next_kind;
                    lp.scale.committed = canonical.clone();
                    lp.scale.error = None;
                    lp.scale.field.update(cx, |f, cx| {
                        f.set_text(&canonical, window, cx);
                        f.set_invalid(false, cx);
                    });
                    lp.scale.displayed = lp.scale.field.read(cx).text().to_owned().into();
                    cx.notify();
                }
            }
            Err(message) => {
                if let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id) {
                    lp.scale.error = Some(message.into());
                    lp.scale.field.update(cx, |f, cx| f.set_invalid(true, cx));
                    cx.notify();
                }
            }
        }
    }

    fn revert_label_scale(&mut self, panel_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id) else {
            return;
        };
        let committed = lp.scale.committed.clone();
        lp.scale.error = None;
        lp.scale.field.update(cx, |f, cx| {
            f.set_text(&committed, window, cx);
            f.set_invalid(false, cx);
        });
        lp.scale.displayed = lp.scale.field.read(cx).text().to_owned().into();
        cx.notify();
    }

    fn apply_label_kind_update(
        &mut self,
        panel_id: u64,
        update: LabelKindUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lp) = self.label_panel.as_ref().filter(|lp| lp.id == panel_id) else {
            return;
        };
        let cur_kind = lp.kind;
        let cur_shape = cur_kind.shape().unwrap_or_default();
        let cur_orient = cur_kind.orient().unwrap_or(Orient::IDENTITY);
        let cur_scale = cur_kind.scale().unwrap_or_default();
        let pending_valid_scale = if cur_kind.is_global() {
            let raw = lp.scale.field.read(cx).text();
            (raw != lp.scale.displayed.as_ref())
                .then(|| GlobalLabelScale::parse(raw).ok())
                .flatten()
        } else {
            None
        };
        let (kind, sync_scale_field) = match update {
            LabelKindUpdate::ToLocal => (LabelKind::Local, true),
            LabelKindUpdate::ToGlobal => (
                LabelKind::Global {
                    shape: cur_shape,
                    orient: cur_orient,
                    scale: cur_scale,
                },
                true,
            ),
            LabelKindUpdate::Shape(shape) => (
                LabelKind::Global {
                    shape,
                    orient: cur_orient,
                    scale: pending_valid_scale.unwrap_or(cur_scale),
                },
                pending_valid_scale.is_some(),
            ),
            LabelKindUpdate::Orient(orient) => (
                LabelKind::Global {
                    shape: cur_shape,
                    orient,
                    scale: pending_valid_scale.unwrap_or(cur_scale),
                },
                pending_valid_scale.is_some(),
            ),
            LabelKindUpdate::Scale(scale) => (
                LabelKind::Global {
                    shape: cur_shape,
                    orient: cur_orient,
                    scale,
                },
                true,
            ),
        };
        let global_had_focus = cur_kind.is_global()
            && !kind.is_global()
            && (lp.shape_focus.iter().any(|f| f.is_focused(window))
                || lp.orient_focus.iter().any(|f| f.is_focused(window))
                || lp.scale.field.read(cx).focus_handle(cx).is_focused(window)
                || lp.scale_focus.iter().any(|f| f.is_focused(window)));
        if cur_kind == kind {
            if sync_scale_field
                && let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id)
            {
                let canonical: SharedString =
                    format!("{}%", kind.scale().unwrap_or_default().percent()).into();
                lp.scale.committed = canonical.clone();
                lp.scale.displayed = canonical.clone();
                lp.scale.error = None;
                lp.scale.field.update(cx, |f, cx| {
                    if f.text() != canonical.as_ref() {
                        f.set_text(&canonical, window, cx);
                    }
                    f.set_invalid(false, cx);
                });
                cx.notify();
            }
            return;
        }
        let document = lp.document.clone();
        let lineage = lp.lineage;
        let label = lp.label;
        if self
            .commit_command_to(
                &document,
                lineage,
                Command::SetLabelKind { label, kind },
                cx,
            )
            .is_ok()
            && let Some(lp) = self.label_panel.as_mut().filter(|lp| lp.id == panel_id)
        {
            lp.kind = kind;
            if sync_scale_field {
                let canonical: SharedString =
                    format!("{}%", kind.scale().unwrap_or_default().percent()).into();
                lp.scale.committed = canonical.clone();
                lp.scale.displayed = canonical.clone();
                lp.scale.error = None;
                lp.scale.field.update(cx, |f, cx| {
                    if f.text() != canonical.as_ref() {
                        f.set_text(&canonical, window, cx);
                    }
                    f.set_invalid(false, cx);
                });
            }
            // UD22 Hidden focus / UINV12: converting Global -> Local unmounts global-only
            // controls immediately, so hand focus back to the sheet if one held it.
            if global_had_focus {
                KeyTargetRouter::focus_sheet(window, cx);
            }
            cx.notify();
        }
    }

    fn render_label(
        &self,
        lp: &LabelPanel,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel_id = lp.id;
        let is_global = lp.kind.is_global();
        let cur_shape = lp.kind.shape().unwrap_or_default();
        let cur_orient = lp.kind.orient().unwrap_or(Orient::IDENTITY);
        let cur_scale = lp.kind.scale().unwrap_or_default();

        let heading = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.0))
                    .text_color(theme::color(active.text_primary))
                    .child(if is_global {
                        "Global Label"
                    } else {
                        "Net Label"
                    }),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(10.5))
                    .text_color(theme::color(active.text_secondary))
                    .child(if is_global {
                        "Connects matching nets across the sheet with a directional flag."
                    } else {
                        "Names and connects matching nets on this sheet."
                    }),
            );

        let name_row = self.revealed_on_focus(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(row_label("Net name".into(), active))
                        .child(div().flex_1().min_w_0().child(lp.name.field.clone())),
                )
                .when_some(lp.name.error.clone(), |col, msg| {
                    col.child(error_banner(
                        "inspector-label-name-error".to_owned(),
                        msg,
                        active,
                    ))
                }),
            vec![lp.name.field.read(cx).focus_handle(cx)],
            cx,
        );

        let kind_options: [(&str, bool, LabelKindUpdate, &FocusHandle); 2] = [
            ("Local", false, LabelKindUpdate::ToLocal, &lp.kind_focus[0]),
            ("Global", true, LabelKindUpdate::ToGlobal, &lp.kind_focus[1]),
        ];
        let mut kind_pills = div()
            .id("inspector-label-kind")
            .role(Role::RadioGroup)
            .aria_label("Label kind")
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme::color(active.bg_inset));
        for (i, (title, target_is_global, update, focus)) in kind_options.into_iter().enumerate() {
            let selected = target_is_global == is_global;
            let kind_selector = format!("inspector-label-kind-{}", title.to_ascii_lowercase());
            let pill = div()
                .id(("inspector-label-kind-opt", i))
                .debug_selector(move || kind_selector.clone())
                .role(Role::RadioButton)
                .aria_label(title)
                .aria_toggled(selected.into())
                .track_focus(focus)
                .flex_1()
                .flex()
                .justify_center()
                .py(px(3.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .font_family("Inter")
                .text_size(px(11.0))
                .text_color(theme::color(active.text_primary))
                .border_1()
                .when(selected, |p| {
                    p.font_weight(FontWeight::SEMIBOLD)
                        .bg(theme::color(active.bg_raised))
                        .border_color(theme::color(active.rule))
                })
                .when(!selected, |p| p.border_color(transparent_black()))
                .focus_visible(|s| s.border_color(theme::color(active.focus_ring)))
                .child(title)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.apply_label_kind_update(panel_id, update, window, cx);
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if !event.is_held
                        && !event.keystroke.modifiers.modified()
                        && matches!(event.keystroke.key.as_str(), "enter" | "space")
                    {
                        cx.stop_propagation();
                        this.apply_label_kind_update(panel_id, update, window, cx);
                    }
                }));
            kind_pills = kind_pills.child(no_pointer_focus(pill));
        }
        let kind_row = self.revealed_on_focus(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .w_full()
                .child(row_label("Kind".into(), active))
                .child(kind_pills),
            lp.kind_focus.to_vec(),
            cx,
        );

        let global_controls = is_global.then(|| {
            let mut shape_list = div()
                .id("inspector-global-shape")
                .role(Role::RadioGroup)
                .aria_label("Global label shape")
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(4.0));
            for (i, shape) in GlobalLabelShape::ALL.into_iter().enumerate() {
                let selected = shape == cur_shape;
                let update = LabelKindUpdate::Shape(shape);
                let shape_selector = format!(
                    "inspector-global-shape-{}",
                    shape.display_name().to_ascii_lowercase()
                );
                let pill = div()
                    .id(("inspector-global-shape-opt", i))
                    .debug_selector(move || shape_selector.clone())
                    .role(Role::RadioButton)
                    .aria_label(shape.display_name())
                    .aria_toggled(selected.into())
                    .track_focus(&lp.shape_focus[i])
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .font_family("Inter")
                    .text_size(px(11.0))
                    .text_color(theme::color(active.text_primary))
                    .border_1()
                    .when(selected, |p| {
                        p.font_weight(FontWeight::SEMIBOLD)
                            .bg(theme::color(active.bg_raised))
                            .border_color(theme::color(active.rule))
                    })
                    .when(!selected, |p| {
                        p.bg(theme::color(active.bg_inset))
                            .border_color(theme::color(active.rule))
                    })
                    .focus_visible(|s| s.border_color(theme::color(active.focus_ring)))
                    .child(shape.display_name())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.apply_label_kind_update(panel_id, update, window, cx);
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if !event.is_held
                            && !event.keystroke.modifiers.modified()
                            && matches!(event.keystroke.key.as_str(), "enter" | "space")
                        {
                            cx.stop_propagation();
                            this.apply_label_kind_update(panel_id, update, window, cx);
                        }
                    }));
                shape_list = shape_list.child(no_pointer_focus(pill));
            }

            let cur_u = Orient::apply(cur_orient, omnia_doc::Pt { x: 1, y: 0 });
            let cur_dir_idx = if cur_u.x > 0 {
                0
            } else if cur_u.y > 0 {
                1
            } else if cur_u.x < 0 {
                2
            } else {
                3
            };
            let dirs = [
                ("Right", Orient::IDENTITY),
                ("Down", Orient::ROT_90),
                ("Left", Orient::ROT_180),
                ("Up", Orient::ROT_270),
            ];
            let mut dir_pills = div()
                .id("inspector-global-orient")
                .role(Role::RadioGroup)
                .aria_label("Global label direction")
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .gap(px(2.0))
                .p(px(2.0))
                .rounded(px(6.0))
                .bg(theme::color(active.bg_inset));
            for (i, (title, orient)) in dirs.into_iter().enumerate() {
                let selected = i == cur_dir_idx;
                let update = LabelKindUpdate::Orient(orient);
                let orient_selector =
                    format!("inspector-global-orient-{}", title.to_ascii_lowercase());
                let pill = div()
                    .id(("inspector-global-orient-opt", i))
                    .debug_selector(move || orient_selector.clone())
                    .role(Role::RadioButton)
                    .aria_label(title)
                    .aria_toggled(selected.into())
                    .track_focus(&lp.orient_focus[i])
                    .flex_1()
                    .flex()
                    .justify_center()
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .font_family("Inter")
                    .text_size(px(11.0))
                    .text_color(theme::color(active.text_primary))
                    .border_1()
                    .when(selected, |p| {
                        p.font_weight(FontWeight::SEMIBOLD)
                            .bg(theme::color(active.bg_raised))
                            .border_color(theme::color(active.rule))
                    })
                    .when(!selected, |p| p.border_color(transparent_black()))
                    .focus_visible(|s| s.border_color(theme::color(active.focus_ring)))
                    .child(title)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.apply_label_kind_update(panel_id, update, window, cx);
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if !event.is_held
                            && !event.keystroke.modifiers.modified()
                            && matches!(event.keystroke.key.as_str(), "enter" | "space")
                        {
                            cx.stop_propagation();
                            this.apply_label_kind_update(panel_id, update, window, cx);
                        }
                    }));
                dir_pills = dir_pills.child(no_pointer_focus(pill));
            }

            let mut scale_presets = div()
                .id("inspector-global-scale")
                .role(Role::RadioGroup)
                .aria_label("Global label scale presets")
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(4.0));
            for (i, preset) in GlobalLabelScale::PRESETS.into_iter().enumerate() {
                let selected = preset == cur_scale;
                let title = preset.preset_label().unwrap_or("1×");
                let update = LabelKindUpdate::Scale(preset);
                let scale_selector = format!("inspector-global-scale-{}", preset.percent());
                let pill = div()
                    .id(("inspector-global-scale-opt", i))
                    .debug_selector(move || scale_selector.clone())
                    .role(Role::RadioButton)
                    .aria_label(title)
                    .aria_toggled(selected.into())
                    .track_focus(&lp.scale_focus[i])
                    .px(px(6.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .font_family("Inter")
                    .text_size(px(11.0))
                    .text_color(theme::color(active.text_primary))
                    .border_1()
                    .when(selected, |p| {
                        p.font_weight(FontWeight::SEMIBOLD)
                            .bg(theme::color(active.bg_raised))
                            .border_color(theme::color(active.rule))
                    })
                    .when(!selected, |p| {
                        p.bg(theme::color(active.bg_inset))
                            .border_color(theme::color(active.rule))
                    })
                    .focus_visible(|s| s.border_color(theme::color(active.focus_ring)))
                    .child(title)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.apply_label_kind_update(panel_id, update, window, cx);
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if !event.is_held
                            && !event.keystroke.modifiers.modified()
                            && matches!(event.keystroke.key.as_str(), "enter" | "space")
                        {
                            cx.stop_propagation();
                            this.apply_label_kind_update(panel_id, update, window, cx);
                        }
                    }));
                scale_presets = scale_presets.child(no_pointer_focus(pill));
            }

            let mut scale_controls = Vec::with_capacity(1 + lp.scale_focus.len());
            scale_controls.push(lp.scale.field.read(cx).focus_handle(cx));
            scale_controls.extend(lp.scale_focus.iter().cloned());
            let scale_row = self.revealed_on_focus(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .w_full()
                            .child(row_label("Scale".into(), active))
                            .child(div().flex_1().min_w_0().child(lp.scale.field.clone())),
                    )
                    .when_some(lp.scale.error.clone(), |col, msg| {
                        col.child(error_banner(
                            "inspector-global-scale-error".to_owned(),
                            msg,
                            active,
                        ))
                    })
                    .child(scale_presets),
                scale_controls,
                cx,
            );

            let dir_row = self.revealed_on_focus(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .child(row_label("Direction".into(), active))
                    .child(dir_pills),
                lp.orient_focus.to_vec(),
                cx,
            );

            let shape_section = self.revealed_on_focus(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(section_label("SHAPE", active))
                    .child(shape_list),
                lp.shape_focus.to_vec(),
                cx,
            );

            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(rule(active))
                .child(shape_section)
                .child(dir_row)
                .child(scale_row)
        });

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .w_full()
            .child(heading)
            .child(rule(active))
            .child(name_row)
            .child(kind_row)
            .children(global_controls)
    }

    fn new_field(
        &mut self,
        panel_id: u64,
        slot: FieldSlot,
        label: SharedString,
        text: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FieldState {
        let field = cx.new(|cx| TextField::new(label, "", cx));
        field.update(cx, |field, cx| field.set_text(&text, window, cx));
        let displayed: SharedString = field.read(cx).text().to_owned().into();
        let events = {
            let slot = slot.clone();
            cx.subscribe_in(
                &field,
                window,
                move |this, _, event: &TextFieldEvent, window, cx| {
                    this.on_field_event(panel_id, &slot, *event, window, cx);
                },
            )
        };
        let focus = field.read(cx).focus_handle(cx);
        let blur = cx.on_blur(&focus, window, move |this, window, cx| {
            if !this.defer_blur_commit {
                this.commit(panel_id, &slot, window, cx);
            }
        });
        FieldState {
            field,
            committed: text,
            displayed,
            error: None,
            _subscriptions: [events, blur],
        }
    }

    fn build_panel(
        &mut self,
        snap: PartSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PartPanel {
        let panel_id = self.next_panel_id;
        self.next_panel_id = self.next_panel_id.wrapping_add(1);
        let def = &snap.def;
        let is_rail = matches!(
            def.sim,
            EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::Rail,
                ..
            }
        );
        let is_waveform_source = matches!(
            def.sim,
            EmbeddedSimBinding::Primitive {
                kind: PrimitiveKind::VSource | PrimitiveKind::ISource,
                ..
            }
        ) && def.params.iter().any(|spec| {
            spec.name.as_ref() == "waveform" && matches!(spec.kind, ParamKind::Enum(_))
        });
        let designator = self.new_field(
            panel_id,
            FieldSlot::Designator,
            "Designator".into(),
            SharedString::from(snap.designator.to_string()),
            window,
            cx,
        );
        let value = def.primary_param.is_none().then(|| {
            self.new_field(
                panel_id,
                FieldSlot::Value,
                "Value".into(),
                SharedString::from(snap.value.to_string()),
                window,
                cx,
            )
        });
        let mut params = Vec::with_capacity(def.params.len());
        for spec in &def.params {
            let resolved = snap.params.get(&spec.name).unwrap_or(&spec.default);
            let control = match (&spec.kind, resolved) {
                (ParamKind::Bool, ParamValue::Bool(on)) => ParamControl::Bool {
                    on: *on,
                    focus: cx.focus_handle().tab_stop(true),
                },
                (ParamKind::Enum(variants), ParamValue::Enum(current)) => ParamControl::Enum {
                    variants: variants
                        .iter()
                        .map(|variant| (variant.clone(), cx.focus_handle().tab_stop(true)))
                        .collect(),
                    current: current.clone(),
                },
                _ => ParamControl::Field(self.new_field(
                    panel_id,
                    FieldSlot::Param(spec.name.clone()),
                    SharedString::from(spec.label.to_string()),
                    display_text(resolved),
                    window,
                    cx,
                )),
            };
            let unit = match &spec.kind {
                ParamKind::Real {
                    unit: Some(unit), ..
                } => Some(unit_label(unit)),
                _ => None,
            };
            params.push(ParamRow {
                name: spec.name.clone(),
                label: SharedString::from(spec.label.to_string()),
                kind: spec.kind.clone(),
                unit,
                overridden: snap.params.contains_key(&spec.name),
                reset_focus: cx.focus_handle().tab_stop(true),
                control,
            });
        }
        let variants = catalog_variants(snap.symbol)
            .into_iter()
            .map(|variant| VariantRow {
                source_id: variant.source_id,
                name: variant.name,
                focus: cx.focus_handle().tab_stop(true),
            })
            .collect();
        PartPanel {
            id: panel_id,
            document: snap.document,
            part: snap.part,
            def_id: snap.def_id,
            lineage: snap.lineage,
            is_rail,
            is_waveform_source,
            advanced_open: false,
            advanced_focus: cx.focus_handle().tab_stop(true),
            ac_active: ac_stimulus_active(def, &snap.params),
            designator_text: SharedString::from(snap.designator.to_string()),
            title: part_title(def, snap.symbol),
            binding: binding_summary(&def.sim),
            designator,
            value,
            params,
            primary: def.primary_param.clone(),
            variants,
            current_source: def.source_id.clone(),
            variant_error: None,
        }
    }

    /// Same part, same definition, new revision: update texts the document changed and leave
    /// drafts the user is typing alone.
    fn refresh_panel(&mut self, snap: &PartSnapshot, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.panel.as_mut() else {
            return;
        };
        panel.designator_text = SharedString::from(snap.designator.to_string());
        panel.variant_error = None;
        refresh_field(
            &mut panel.designator,
            SharedString::from(snap.designator.to_string()),
            window,
            cx,
        );
        if let Some(value) = panel.value.as_mut() {
            refresh_field(
                value,
                SharedString::from(snap.value.to_string()),
                window,
                cx,
            );
        }
        for row in &mut panel.params {
            let Some(spec) = snap.def.param(&row.name) else {
                continue;
            };
            let resolved = snap.params.get(&row.name).unwrap_or(&spec.default);
            row.overridden = snap.params.contains_key(&row.name);
            match (&mut row.control, resolved) {
                (ParamControl::Field(state), resolved) => {
                    refresh_field(state, display_text(resolved), window, cx);
                }
                (ParamControl::Bool { on, .. }, ParamValue::Bool(value)) => *on = *value,
                (ParamControl::Enum { current, .. }, ParamValue::Enum(value)) => {
                    *current = value.clone();
                }
                _ => {}
            }
        }
        panel.ac_active = ac_stimulus_active(&snap.def, &snap.params);
        // A field the active waveform no longer shows drops its pending edit and any inline
        // error, so nothing invalid lingers out of sight (`UD12`).
        if panel.is_waveform_source {
            let (primary, advanced) = source_param_groups(panel);
            for (idx, row) in panel.params.iter_mut().enumerate() {
                if primary.contains(&idx) || advanced.contains(&idx) {
                    continue;
                }
                if let ParamControl::Field(state) = &mut row.control {
                    discard_draft_in(state, Some(window), cx);
                }
            }
        }
    }

    fn field_state(&self, slot: &FieldSlot) -> Option<&FieldState> {
        let panel = self.panel.as_ref()?;
        match slot {
            FieldSlot::Designator => Some(&panel.designator),
            FieldSlot::Value => panel.value.as_ref(),
            FieldSlot::Param(name) => panel.params.iter().find_map(|row| match &row.control {
                ParamControl::Field(state) if row.name == *name => Some(state),
                _ => None,
            }),
        }
    }

    fn field_state_mut(&mut self, slot: &FieldSlot) -> Option<&mut FieldState> {
        let panel = self.panel.as_mut()?;
        match slot {
            FieldSlot::Designator => Some(&mut panel.designator),
            FieldSlot::Value => panel.value.as_mut(),
            FieldSlot::Param(name) => {
                panel
                    .params
                    .iter_mut()
                    .find_map(|row| match &mut row.control {
                        ParamControl::Field(state) if row.name == *name => Some(state),
                        _ => None,
                    })
            }
        }
    }

    fn on_field_event(
        &mut self,
        panel_id: u64,
        slot: &FieldSlot,
        event: TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .panel
            .as_ref()
            .is_some_and(|panel| panel.id == panel_id)
        {
            return;
        }
        match event {
            TextFieldEvent::Submit => self.commit(panel_id, slot, window, cx),
            TextFieldEvent::Cancel => {
                let Some(state) = self.field_state_mut(slot) else {
                    return;
                };
                let displayed = state.displayed.clone();
                let had_error = state.error.take().is_some();
                let field = state.field.clone();
                field.update(cx, |field, cx| {
                    if field.text() != displayed.as_ref() {
                        field.set_text(&displayed, window, cx);
                    }
                    field.set_invalid(false, cx);
                });
                if had_error {
                    cx.notify();
                }
            }
            TextFieldEvent::Changed => {
                // Typing after an error clears it; the next Enter or blur validates again.
                let Some(state) = self.field_state_mut(slot) else {
                    return;
                };
                if state.error.take().is_some() {
                    let field = state.field.clone();
                    field.update(cx, |field, cx| field.set_invalid(false, cx));
                    cx.notify();
                }
            }
        }
    }

    /// Validates `slot`'s text and, when it differs from the document, applies one command to
    /// the document that produced `panel_id`.
    fn commit(
        &mut self,
        panel_id: u64,
        slot: &FieldSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.panel.as_ref().filter(|panel| panel.id == panel_id) else {
            return;
        };
        let document = panel.document.clone();
        let lineage = panel.lineage;
        let Some(state) = self.field_state(slot) else {
            return;
        };
        let text = state.field.read(cx).text().to_owned();
        if text == state.displayed.as_ref() {
            return;
        }
        let displayed = state.displayed.clone();
        let built = build_field_command(panel, slot, &text);
        let result = match built {
            Ok(Some((command, canonical))) => self
                .commit_command_to(&document, lineage, command, cx)
                .map(|applied| Some((applied, canonical))),
            Ok(None) => Ok(None),
            Err(message) => Err(message),
        };
        if !self
            .panel
            .as_ref()
            .is_some_and(|panel| panel.id == panel_id)
        {
            return;
        }
        let Some(state) = self.field_state_mut(slot) else {
            return;
        };
        match result {
            Ok(Some((applied, canonical))) => {
                let had_error = state.error.take().is_some();
                let field = state.field.clone();
                if applied || canonical == state.committed {
                    let next_displayed: SharedString = single_line(&canonical).into_owned().into();
                    state.committed = canonical;
                    state.displayed = next_displayed.clone();
                    field.update(cx, |field, cx| {
                        if field.text() != next_displayed.as_ref() {
                            field.set_text(&next_displayed, window, cx);
                        }
                        field.set_invalid(false, cx);
                    });
                } else {
                    field.update(cx, |field, cx| field.set_invalid(false, cx));
                }
                if had_error {
                    cx.notify();
                }
            }
            Ok(None) => {
                let had_error = state.error.take().is_some();
                let field = state.field.clone();
                field.update(cx, |field, cx| field.set_invalid(false, cx));
                if had_error {
                    cx.notify();
                }
            }
            Err(message) => {
                let message = if displayed.is_empty() {
                    message
                } else {
                    format!("{message} Esc restores {displayed}.")
                };
                let error = Some(SharedString::from(message));
                if state.error != error {
                    state.error = error;
                    cx.notify();
                }
                let field = state.field.clone();
                field.update(cx, |field, cx| field.set_invalid(true, cx));
            }
        }
    }

    /// Commits `command` through `document`'s `SheetCanvas` (UINV14), on the history path,
    /// verifying that `document` still holds `lineage`.
    fn commit_command_to(
        &self,
        document: &Entity<Document>,
        lineage: DocLineage,
        command: Command,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        let canvas = {
            let d = document.read(cx);
            if d.state() == DocState::Loading || d.doc().read(cx).lineage() != lineage {
                return Err("This document can't be edited right now.".to_owned());
            }
            d.canvas().clone()
        };
        canvas
            .update(cx, |canvas, cx| canvas.apply_command(command, cx))
            .map(|change| change.is_some())
            .map_err(|err| format!("Omnia refused this value ({err})."))
    }

    fn set_param(
        &mut self,
        panel_id: u64,
        name: Arc<str>,
        value: Option<ParamValue>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.panel.as_ref().filter(|panel| panel.id == panel_id) else {
            return;
        };
        let document = panel.document.clone();
        let lineage = panel.lineage;
        let part = panel.part;
        let is_reset = value.is_none();
        let applied = self
            .commit_command_to(
                &document,
                lineage,
                Command::SetParam {
                    part,
                    name: name.clone(),
                    value,
                },
                cx,
            )
            .unwrap_or(false);
        // Resetting a parameter transfers keyboard focus before the Reset button disappears
        // (`UINV12`) and explicitly discards any dirty draft or inline error in its field so the
        // subsequent refresh restores the definition default.
        if is_reset
            && applied
            && let Some(window) = window
            && self
                .panel
                .as_ref()
                .is_some_and(|panel| panel.id == panel_id)
        {
            let focus_target = self.panel.as_ref().and_then(|panel| {
                let row = panel.params.iter().find(|row| row.name == name)?;
                if !row.reset_focus.is_focused(window) {
                    return None;
                }
                match &row.control {
                    ParamControl::Field(state) => Some(state.field.read(cx).focus_handle(cx)),
                    ParamControl::Bool { focus, .. } => Some(focus.clone()),
                    ParamControl::Enum { variants, current } => {
                        let resolved = document
                            .read(cx)
                            .doc()
                            .read(cx)
                            .resolved_param(part, &name)
                            .and_then(|value| match value {
                                ParamValue::Enum(selected) => Some(selected.clone()),
                                _ => None,
                            });
                        let target_name = resolved.as_ref().unwrap_or(current);
                        variants
                            .iter()
                            .find(|(variant, _)| variant == target_name)
                            .or_else(|| variants.first())
                            .map(|(_, focus)| focus.clone())
                    }
                }
            });
            if let Some(target) = focus_target {
                window.focus(&target, cx);
            }
            if let Some(state) = self.field_state_mut(&FieldSlot::Param(name)) {
                let displayed = state.displayed.clone();
                let had_error = state.error.take().is_some();
                let field = state.field.clone();
                field.update(cx, |field, cx| {
                    if field.text() != displayed.as_ref() {
                        field.set_text(&displayed, window, cx);
                    }
                    field.set_invalid(false, cx);
                });
                if had_error {
                    cx.notify();
                }
            }
        }
    }

    /// Moves only this part onto catalog entry `source_id` (`Command::SetPartDef`). A rail whose
    /// name is still its preset follows the new preset (`SD10`).
    fn set_variant(&mut self, panel_id: u64, source_id: Arc<str>, cx: &mut Context<Self>) {
        if !self
            .panel
            .as_ref()
            .is_some_and(|panel| panel.id == panel_id)
        {
            return;
        }
        if self
            .panel
            .as_ref()
            .is_some_and(|panel| panel.current_source == source_id)
        {
            return;
        }
        self.flush_valid_drafts(None, cx);
        let Some(panel) = self.panel.as_ref().filter(|panel| panel.id == panel_id) else {
            return;
        };
        let document = panel.document.clone();
        let lineage = panel.lineage;
        let part = panel.part;
        let to = match Catalog::builtin().to_embedded(&source_id) {
            Ok(to) => to,
            Err(err) => {
                self.set_variant_error(
                    panel_id,
                    Some(format!("Couldn't load {source_id}: {err}.")),
                    cx,
                );
                return;
            }
        };
        let rail_rename = {
            let doc = document.read(cx).doc().read(cx);
            (doc.lineage() == lineage)
                .then(|| {
                    let value = doc.part(part)?.value.clone();
                    let from = doc.part_def(doc.part_def_id(part)?)?;
                    let preset = rail_default_name(from)?;
                    let next = rail_default_name(&to)?;
                    (value == preset && next != value).then_some(next)
                })
                .flatten()
        };
        let switch = Command::SetPartDef { part, to };
        let command = match rail_rename {
            Some(text) => Command::Batch(vec![
                switch,
                Command::SetText {
                    item: ItemId::Part(part),
                    field: DocTextField::Value,
                    text,
                },
            ]),
            None => switch,
        };
        let error = self
            .commit_command_to(&document, lineage, command, cx)
            .err();
        self.set_variant_error(panel_id, error, cx);
    }

    fn toggle_advanced(&mut self, panel_id: u64, cx: &mut Context<Self>) {
        if let Some(panel) = self.panel.as_mut().filter(|panel| panel.id == panel_id) {
            panel.advanced_open = !panel.advanced_open;
            cx.notify();
        }
    }

    fn set_variant_error(&mut self, panel_id: u64, error: Option<String>, cx: &mut Context<Self>) {
        if let Some(panel) = self.panel.as_mut().filter(|panel| panel.id == panel_id) {
            let error = error.map(SharedString::from);
            if panel.variant_error != error {
                panel.variant_error = error;
                cx.notify();
            }
        }
    }
}

/// Validates `text` for `slot` on `panel` and builds `(command, canonical_text)` when valid.
fn build_field_command(
    panel: &PartPanel,
    slot: &FieldSlot,
    text: &str,
) -> Result<Option<(Command, SharedString)>, String> {
    let part = panel.part;
    match slot {
        FieldSlot::Designator => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Err("Designator can't be empty.".to_owned())
            } else {
                Ok(Some((
                    Command::SetText {
                        item: ItemId::Part(part),
                        field: DocTextField::Designator,
                        text: Arc::from(trimmed),
                    },
                    SharedString::from(trimmed.to_owned()),
                )))
            }
        }
        FieldSlot::Value => {
            let trimmed = text.trim();
            if panel.is_rail && trimmed.is_empty() {
                Err("Rail name can't be empty.".to_owned())
            } else {
                Ok(Some((
                    Command::SetText {
                        item: ItemId::Part(part),
                        field: DocTextField::Value,
                        text: Arc::from(trimmed),
                    },
                    SharedString::from(trimmed.to_owned()),
                )))
            }
        }
        FieldSlot::Param(name) => {
            let Some(row) = panel.params.iter().find(|row| row.name == *name) else {
                return Ok(None);
            };
            parse_param(&row.label, &row.kind, text).map(|value| {
                let canonical = display_text(&value);
                Some((
                    Command::SetParam {
                        part,
                        name: name.clone(),
                        value: Some(value),
                    },
                    canonical,
                ))
            })
        }
    }
}

/// Focus handle for any editable parameter control (field, Bool switch, or selected Enum pill).
fn control_focus(control: &ParamControl, cx: &App) -> Option<FocusHandle> {
    match control {
        ParamControl::Field(state) => Some(state.field.read(cx).focus_handle(cx)),
        ParamControl::Bool { focus, .. } => Some(focus.clone()),
        ParamControl::Enum { variants, current } => variants
            .iter()
            .find(|(variant, _)| variant == current)
            .or_else(|| variants.first())
            .map(|(_, focus)| focus.clone()),
    }
}

fn panel_field_state_mut<'a>(
    panel: &'a mut PartPanel,
    slot: &FieldSlot,
) -> Option<&'a mut FieldState> {
    match slot {
        FieldSlot::Designator => Some(&mut panel.designator),
        FieldSlot::Value => panel.value.as_mut(),
        FieldSlot::Param(name) => panel
            .params
            .iter_mut()
            .find_map(|row| match &mut row.control {
                ParamControl::Field(state) if row.name == *name => Some(state),
                _ => None,
            }),
    }
}

fn refresh_field(
    state: &mut FieldState,
    text: SharedString,
    window: &mut Window,
    cx: &mut Context<PartInspector>,
) {
    if state.committed == text {
        return;
    }
    let next_displayed: SharedString = single_line(&text).into_owned().into();
    state.committed = text;
    let previous_displayed = std::mem::replace(&mut state.displayed, next_displayed.clone());
    let current = state.field.read(cx).text().to_owned();
    let is_clean = current == previous_displayed.as_ref();
    let matches_next = current == next_displayed.as_ref();
    if is_clean || matches_next {
        state.error = None;
        state.field.update(cx, |field, cx| {
            if !matches_next {
                field.set_text(&next_displayed, window, cx);
            }
            field.set_invalid(false, cx);
        });
    }
}

/// The text a parameter shows: a real's text as entered (`PK4`), otherwise its value.
fn display_text(value: &ParamValue) -> SharedString {
    match value {
        ParamValue::Real { raw, .. } => SharedString::from(raw.to_string()),
        ParamValue::Int(n) => SharedString::from(n.to_string()),
        ParamValue::Bool(on) => SharedString::from(if *on { "true" } else { "false" }),
        ParamValue::Enum(text) | ParamValue::Text(text) => SharedString::from(text.to_string()),
    }
}

fn unit_label(unit: &str) -> SharedString {
    match unit {
        "ohm" => "Ω".into(),
        other => SharedString::from(other.to_owned()),
    }
}

fn format_bound(value: f64) -> String {
    omnia_sim::format_spice_number(value).unwrap_or_else(|| value.to_string())
}

/// Validates `text` against `kind` (`PK4`, `PD6`) and builds the override it stands for.
pub(crate) fn parse_param(label: &str, kind: &ParamKind, text: &str) -> Result<ParamValue, String> {
    let trimmed = text.trim();
    match kind {
        ParamKind::Real { unit, min, max } => {
            let suffix = unit
                .as_deref()
                .map_or(String::new(), |unit| format!(" {}", unit_label(unit)));
            let value = parse_value(trimmed, unit.as_deref())
                .map_err(|_| format!("{label} needs a number such as 4.7k."))?;
            if let Some(min) = min
                && value < *min
            {
                return Err(format!(
                    "{label} must be at least {}{suffix}.",
                    format_bound(min.get())
                ));
            }
            if let Some(max) = max
                && value > *max
            {
                return Err(format!(
                    "{label} must be at most {}{suffix}.",
                    format_bound(max.get())
                ));
            }
            if trimmed.len() > MAX_PARAM_STRING_BYTES {
                return Err(format!(
                    "{label} must be at most {MAX_PARAM_STRING_BYTES} bytes."
                ));
            }
            Ok(ParamValue::Real {
                raw: Arc::from(trimmed),
                value,
            })
        }
        ParamKind::Int { min, max } => {
            let value = trimmed
                .parse::<i64>()
                .map_err(|_| format!("{label} needs a whole number."))?;
            if let Some(min) = min
                && value < *min
            {
                return Err(format!("{label} must be at least {min}."));
            }
            if let Some(max) = max
                && value > *max
            {
                return Err(format!("{label} must be at most {max}."));
            }
            Ok(ParamValue::Int(value))
        }
        ParamKind::Text => {
            if text.len() > MAX_PARAM_STRING_BYTES {
                return Err(format!(
                    "{label} must be at most {MAX_PARAM_STRING_BYTES} bytes."
                ));
            }
            Ok(ParamValue::Text(Arc::from(text)))
        }
        ParamKind::Bool => match trimmed {
            "true" => Ok(ParamValue::Bool(true)),
            "false" => Ok(ParamValue::Bool(false)),
            _ => Err(format!("{label} must be true or false.")),
        },
        ParamKind::Enum(variants) => variants
            .iter()
            .find(|variant| variant.as_ref() == trimmed)
            .map(|variant| ParamValue::Enum(variant.clone()))
            .ok_or_else(|| format!("{label} must be one of {}.", variants.join(", "))),
    }
}

fn part_title(def: &EmbeddedPartDef, symbol: SymbolId) -> SharedString {
    if def.name.is_empty() {
        SymbolLibrary::builtin()
            .try_get(symbol)
            .map_or_else(|| "Part".into(), |sym| sym.name.into())
    } else {
        SharedString::from(def.name.to_string())
    }
}

impl PartPanel {
    /// Row indices rendered outside and inside the collapsed `Advanced` group, in render
    /// order. Without the source grouping every row renders in definition order, ungrouped.
    fn param_groups(&self) -> (Vec<usize>, Vec<usize>) {
        if self.is_waveform_source {
            source_param_groups(self)
        } else {
            ((0..self.params.len()).collect(), Vec::new())
        }
    }

    /// `Advanced` renders open when toggled open or when one of its fields shows an error.
    fn advanced_expanded(&self, advanced: &[usize]) -> bool {
        self.advanced_open
            || advanced.iter().any(|&idx| {
                matches!(
                    &self.params[idx].control,
                    ParamControl::Field(state) if state.error.is_some()
                )
            })
    }
}

/// Whether the definition's `ac_mag` resolves to a non-zero value (`UD12`).
fn ac_stimulus_active(def: &EmbeddedPartDef, params: &Params) -> bool {
    let Some(spec) = def.param("ac_mag") else {
        return false;
    };
    match params.get("ac_mag").unwrap_or(&spec.default) {
        ParamValue::Real { value, .. } => value.get() != 0.0,
        _ => false,
    }
}

/// Restores a field to the document's text and clears its error (the `Esc` behaviour).
/// Returns whether an inline error was cleared.
fn discard_draft_in(
    state: &mut FieldState,
    window: Option<&Window>,
    cx: &mut Context<PartInspector>,
) -> bool {
    let displayed = state.displayed.clone();
    let had_error = state.error.take().is_some();
    state.field.update(cx, |field, cx| {
        if field.text() != displayed.as_ref() {
            field.set_text_in(&displayed, window, cx);
        }
        field.set_invalid(false, cx);
    });
    had_error
}

/// Groups an independent voltage/current source's parameters into `(primary, advanced)` row
/// indices ordered for the active `waveform` (`"dc"`, `"sin"`, or `"pulse"`). Waveform-specific
/// parameters for inactive waveforms are omitted until that waveform is selected.
fn source_param_groups(panel: &PartPanel) -> (Vec<usize>, Vec<usize>) {
    let active_waveform = panel
        .params
        .iter()
        .find_map(|row| match &row.control {
            ParamControl::Enum { current, .. } if row.name.as_ref() == "waveform" => {
                Some(current.as_ref())
            }
            _ => None,
        })
        .unwrap_or("dc");

    let mut primary_names: Vec<&str> = match active_waveform {
        "sin" => vec!["waveform", "ampl", "freq", "offset", "delay"],
        "pulse" => vec![
            "waveform", "v1", "v2", "width", "period", "rise", "fall", "delay",
        ],
        _ => vec!["waveform", "dc"],
    };
    let mut advanced_names: Vec<&str> = match active_waveform {
        "sin" | "pulse" => vec!["dc"],
        _ => Vec::new(),
    };
    // A non-zero AC magnitude is the part's stimulus: show it and its phase without expanding.
    if panel.ac_active {
        primary_names.extend(["ac_mag", "ac_phase"]);
    } else {
        advanced_names.extend(["ac_mag", "ac_phase"]);
    }
    const KNOWN_WAVEFORM_ONLY: &[&str] = &[
        "offset", "ampl", "freq", "delay", "v1", "v2", "rise", "fall", "width", "period",
    ];

    let index_of = |name: &str| panel.params.iter().position(|r| r.name.as_ref() == name);
    let mut primary = Vec::with_capacity(primary_names.len());
    for name in primary_names {
        if let Some(idx) = index_of(name) {
            primary.push(idx);
        }
    }
    let mut advanced = Vec::with_capacity(advanced_names.len());
    for name in advanced_names {
        if let Some(idx) = index_of(name) {
            advanced.push(idx);
        }
    }
    for (idx, row) in panel.params.iter().enumerate() {
        let name = row.name.as_ref();
        if !primary.contains(&idx)
            && !advanced.contains(&idx)
            && !KNOWN_WAVEFORM_ONLY.contains(&name)
        {
            advanced.push(idx);
        }
    }
    (primary, advanced)
}

fn binding_summary(sim: &EmbeddedSimBinding) -> SharedString {
    match sim {
        EmbeddedSimBinding::None => "unmodelled".into(),
        EmbeddedSimBinding::Primitive { kind, .. } => {
            format!("primitive · {}", format!("{kind:?}").to_lowercase()).into()
        }
        EmbeddedSimBinding::Model { entry, .. } => format!(".model {entry}").into(),
        EmbeddedSimBinding::Subckt { entry, .. } => format!(".subckt {entry}").into(),
    }
}

/// The built-in catalog entries placed with `symbol`, with core generic/default definitions
/// first followed by concrete named parts in alphabetical order; empty when there is at most one.
fn catalog_variants(symbol: SymbolId) -> Vec<Variant> {
    let catalog = Catalog::builtin();
    let default_source = catalog
        .default_for_symbol(symbol)
        .map(|d| d.source_id.clone());
    let mut found = catalog.search(&PartQuery {
        symbol: Some(symbol),
        ..PartQuery::default()
    });
    if found.len() < 2 {
        return Vec::new();
    }
    let priority = |s: &omnia_parts::PartSummary| -> u8 {
        if default_source.as_deref() == Some(s.source_id.as_ref()) {
            0
        } else if !s.tags.iter().any(|t| {
            matches!(
                t.as_ref(),
                "approximate-model"
                    | "behavioural-model"
                    | "schematic-only"
                    | "generic approximation"
            )
        }) {
            1
        } else {
            2
        }
    };
    found.sort_by(|a, b| {
        priority(a)
            .cmp(&priority(b))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.source_id.cmp(&b.source_id))
    });
    found
        .into_iter()
        .map(|summary| Variant {
            source_id: summary.source_id,
            name: SharedString::from(summary.name.to_string()),
        })
        .collect()
}

fn section_label(text: &'static str, active: &Theme) -> impl IntoElement {
    div()
        .font_family("Source Code Pro")
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(10.0))
        .text_color(theme::color(active.text_secondary))
        .child(text)
}

fn rule(active: &Theme) -> impl IntoElement {
    div()
        .h(px(1.0))
        .w_full()
        .flex_none()
        .bg(theme::color(active.rule))
}

fn row_label(text: SharedString, active: &Theme) -> impl IntoElement {
    div()
        .w(px(LABEL_WIDTH))
        .flex_none()
        .font_family("Inter")
        .text_size(px(11.5))
        // UQ1/UD20: `text/muted` fails 4.5:1 on `bg/panel`; labels use `text/secondary`.
        .text_color(theme::color(active.text_secondary))
        .child(text)
}

fn error_banner(id: String, message: SharedString, active: &Theme) -> impl IntoElement {
    let selector = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || selector)
        .role(Role::Alert)
        .aria_label(message.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(7.0))
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .bg(theme::color(active.bg_inset))
        .border_1()
        // A 3:1 non-text cue in both themes; the message stays `text/primary` (UD20).
        .border_color(theme::color(active.mark_conflict))
        .child(
            Icon::new("alert-triangle")
                .size(px(13.0))
                .color(active.mark_conflict),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family("Inter")
                .text_size(px(11.0))
                .text_color(theme::color(active.text_primary))
                .child(message),
        )
}

struct FieldRow<'a> {
    id: String,
    label: SharedString,
    state: &'a FieldState,
    unit: Option<SharedString>,
    reset: Option<(Arc<str>, FocusHandle)>,
}

impl PartInspector {
    fn render_field_row(
        panel_id: u64,
        row: FieldRow<'_>,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selector = row.id.clone();
        let error_id = format!("{}-error", row.id);
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .child(row_label(row.label, active))
                    .child(
                        div()
                            .id(SharedString::from(row.id.clone()))
                            .debug_selector(move || selector)
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .font_family("Source Code Pro")
                            .text_size(px(11.5))
                            .child({
                                let input_selector = format!("{}-input", row.id);
                                div()
                                    .debug_selector(move || input_selector)
                                    .flex_1()
                                    .min_w_0()
                                    .child(row.state.field.clone())
                            })
                            .when_some(row.unit, |cell, unit| {
                                let unit_selector = format!("{}-unit", row.id);
                                cell.child(
                                    div()
                                        .debug_selector(move || unit_selector)
                                        .flex_none()
                                        .text_size(px(11.0))
                                        // On `bg/panel`, `text/secondary` keeps >=4.5:1 in both
                                        // themes (UD20).
                                        .text_color(theme::color(active.text_secondary))
                                        .child(unit),
                                )
                            }),
                    )
                    .when_some(row.reset, |el, (name, focus)| {
                        el.child(Self::render_reset(panel_id, name, focus, cx))
                    }),
            )
            .when_some(row.state.error.clone(), |col, message| {
                col.child(error_banner(error_id, message, active))
            })
    }

    fn render_part(
        &self,
        panel: &PartPanel,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel_id = panel.id;
        let header = div()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(theme::color(active.bg_card))
            .border_1()
            .border_color(theme::color(active.rule))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(8.0))
                    .min_w_0()
                    .child(
                        div()
                            .font_family("Source Code Pro")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.0))
                            .text_color(theme::color(active.text_primary))
                            .child(panel.designator_text.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(12.0))
                            .text_color(theme::color(active.text_primary))
                            .child(panel.title.clone()),
                    ),
            )
            .child(
                div().flex().child(
                    div()
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        // `text/secondary` keeps 4.5:1 on `bg/panel`, not on `bg/inset` (UD20).
                        .bg(theme::color(active.bg_panel))
                        .font_family("Source Code Pro")
                        .text_size(px(10.0))
                        .text_color(theme::color(active.text_secondary))
                        .child(panel.binding.clone()),
                ),
            );

        let mut properties = div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_label("PROPERTIES", active))
            .child({
                let row = Self::render_field_row(
                    panel_id,
                    FieldRow {
                        id: "inspector-designator".to_owned(),
                        label: "Designator".into(),
                        state: &panel.designator,
                        unit: None,
                        reset: None,
                    },
                    active,
                    cx,
                )
                .into_any_element();
                let focus = panel.designator.field.read(cx).focus_handle(cx);
                self.revealed_on_focus(row, vec![focus], cx)
            });
        if let Some(value) = &panel.value {
            let row = Self::render_field_row(
                panel_id,
                FieldRow {
                    id: "inspector-value".to_owned(),
                    label: "Value".into(),
                    state: value,
                    unit: None,
                    reset: None,
                },
                active,
                cx,
            )
            .into_any_element();
            let focus = value.field.read(cx).focus_handle(cx);
            properties = properties.child(self.revealed_on_focus(row, vec![focus], cx));
        }

        let model = (!panel.variants.is_empty()).then(|| {
            let mut list = div()
                .id("inspector-variants")
                .role(Role::RadioGroup)
                .aria_label("Model")
                .flex()
                .flex_col()
                .gap(px(2.0))
                .p(px(3.0))
                .rounded(px(8.0))
                // `text/secondary` (the source ids) keeps 4.5:1 on `bg/card` (UD20).
                .bg(theme::color(active.bg_card))
                .border_1()
                .border_color(theme::color(active.rule));
            for variant in &panel.variants {
                let current = variant.source_id == panel.current_source;
                let id = format!("inspector-variant-{}", variant.source_id);
                let selector = id.clone();
                let source = variant.source_id.clone();
                let key_source = variant.source_id.clone();
                let row = div()
                    .id(SharedString::from(id))
                    .debug_selector(move || selector)
                    .role(Role::RadioButton)
                    .aria_label(variant.name.clone())
                    .aria_toggled(current.into())
                    .track_focus(&variant.focus)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(9.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .border_1()
                    .when(current, |row| {
                        row.bg(theme::color(active.bg_raised))
                            .border_color(theme::color(active.rule))
                    })
                    .when(!current, |row| {
                        row.border_color(transparent_black())
                            .hover(|style| style.bg(theme::color(active.bg_raised)))
                    })
                    .focus_visible(|style| style.border_color(theme::color(active.focus_ring)))
                    .child(
                        div()
                            .size(px(12.0))
                            .flex_none()
                            .rounded_full()
                            .border(px(if current { 4.0 } else { 1.2 }))
                            .border_color(theme::color(if current {
                                active.text_primary
                            } else {
                                active.text_secondary
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .font_family("Inter")
                                    .when(current, |text| text.font_weight(FontWeight::SEMIBOLD))
                                    .text_size(px(11.5))
                                    .text_color(theme::color(active.text_primary))
                                    .truncate()
                                    .child(variant.name.clone()),
                            )
                            .child(
                                div()
                                    .font_family("Source Code Pro")
                                    .text_size(px(9.5))
                                    .text_color(theme::color(active.text_secondary))
                                    .truncate()
                                    .child(SharedString::from(variant.source_id.to_string())),
                            ),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_variant(panel_id, source.clone(), cx);
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        let stroke = &event.keystroke;
                        if !event.is_held
                            && !stroke.modifiers.modified()
                            && matches!(stroke.key.as_str(), "enter" | "space")
                        {
                            cx.stop_propagation();
                            this.set_variant(panel_id, key_source.clone(), cx);
                        }
                    }));
                list = list.child(self.revealed_on_focus(
                    no_pointer_focus(row),
                    vec![variant.focus.clone()],
                    cx,
                ));
            }
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(rule(active))
                .child(section_label("MODEL", active))
                .child(list)
                .child(
                    div()
                        .font_family("Inter")
                        .text_size(px(10.5))
                        .text_color(theme::color(active.text_secondary))
                        .child("Changes this part only."),
                )
                .when_some(panel.variant_error.clone(), |col, message| {
                    col.child(error_banner(
                        "inspector-variant-error".to_owned(),
                        message,
                        active,
                    ))
                })
        });

        let mut params = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(rule(active))
            .child(section_label("PARAMETERS", active));
        if panel.params.is_empty() {
            params = params.child(
                div()
                    .font_family("Inter")
                    .text_size(px(11.5))
                    .text_color(theme::color(active.text_secondary))
                    .child("This model has no adjustable parameters."),
            );
        } else if panel.is_waveform_source {
            let (primary_indices, advanced_indices) = source_param_groups(panel);
            for idx in primary_indices {
                params =
                    params.child(self.render_param_row(panel_id, &panel.params[idx], active, cx));
            }
            if !advanced_indices.is_empty() {
                let expanded = panel.advanced_expanded(&advanced_indices);
                let overridden_count = advanced_indices
                    .iter()
                    .filter(|&&idx| panel.params[idx].overridden)
                    .count();
                let header_label = if overridden_count > 0 {
                    format!("ADVANCED · {overridden_count}")
                } else {
                    "ADVANCED".to_owned()
                };
                let toggle = div()
                    .id("inspector-advanced-toggle")
                    .debug_selector(|| "inspector-advanced-toggle".to_owned())
                    .role(Role::Button)
                    .aria_label("Advanced parameters")
                    .aria_toggled(expanded.into())
                    .track_focus(&panel.advanced_focus)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .border_1()
                    .border_color(transparent_black())
                    .hover(|style| style.bg(theme::color(active.bg_raised)))
                    .focus_visible(|style| style.border_color(theme::color(active.focus_ring)))
                    .child(
                        div()
                            .font_family("Source Code Pro")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(10.0))
                            .text_color(theme::color(active.text_secondary))
                            .child(header_label),
                    )
                    .child(
                        Icon::new(if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        })
                        .size(px(13.0))
                        .color(active.text_secondary),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.toggle_advanced(panel_id, cx);
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        let stroke = &event.keystroke;
                        if !event.is_held
                            && !stroke.modifiers.modified()
                            && matches!(stroke.key.as_str(), "enter" | "space")
                        {
                            cx.stop_propagation();
                            this.toggle_advanced(panel_id, cx);
                        }
                    }));
                params = params.child(div().pt(px(2.0)).child(rule(active))).child(
                    self.revealed_on_focus(
                        no_pointer_focus(toggle),
                        vec![panel.advanced_focus.clone()],
                        cx,
                    ),
                );
                if expanded {
                    let mut adv = div()
                        .id("inspector-advanced-section")
                        .debug_selector(|| "inspector-advanced-section".to_owned())
                        .flex()
                        .flex_col()
                        .gap(px(8.0));
                    for idx in advanced_indices {
                        adv = adv.child(self.render_param_row(
                            panel_id,
                            &panel.params[idx],
                            active,
                            cx,
                        ));
                    }
                    params = params.child(adv);
                }
            }
        } else {
            for row in &panel.params {
                params = params.child(self.render_param_row(panel_id, row, active, cx));
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(header)
            .child(properties)
            .children(model)
            .child(params)
            .child(
                div()
                    .pt(px(4.0))
                    .font_family("Inter")
                    .text_size(px(10.5))
                    .text_color(theme::color(active.text_secondary))
                    .child("Enter applies · Esc reverts"),
            )
    }

    /// `row`, scrolled into view when one of `controls` takes focus, by Tab or by a
    /// double-clicked part.
    fn revealed_on_focus(
        &self,
        row: impl IntoElement,
        controls: Vec<FocusHandle>,
        cx: &Context<Self>,
    ) -> gpui::Div {
        self.reveal.row(row, cx.entity_id(), move |window| {
            controls
                .iter()
                .find(|focus| focus.is_focused(window))
                .cloned()
        })
    }

    fn render_param_row(
        &self,
        panel_id: u64,
        row: &ParamRow,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut controls = match &row.control {
            ParamControl::Field(state) => vec![state.field.read(cx).focus_handle(cx)],
            ParamControl::Bool { focus, .. } => vec![focus.clone()],
            ParamControl::Enum { variants, .. } => {
                variants.iter().map(|(_, focus)| focus.clone()).collect()
            }
        };
        controls.push(row.reset_focus.clone());
        let element = self.render_param_controls(panel_id, row, active, cx);
        self.revealed_on_focus(element, controls, cx)
            .into_any_element()
    }

    fn render_param_controls(
        &self,
        panel_id: u64,
        row: &ParamRow,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        match &row.control {
            ParamControl::Field(state) => Self::render_field_row(
                panel_id,
                FieldRow {
                    id: format!("inspector-param-{}", row.name),
                    label: row.label.clone(),
                    state,
                    unit: row.unit.clone(),
                    reset: row
                        .overridden
                        .then(|| (row.name.clone(), row.reset_focus.clone())),
                },
                active,
                cx,
            )
            .into_any_element(),
            ParamControl::Bool { on, focus } => self
                .render_bool_row(panel_id, row, *on, focus, active, cx)
                .into_any_element(),
            ParamControl::Enum { variants, current } => self
                .render_enum_row(panel_id, row, variants, current, active, cx)
                .into_any_element(),
        }
    }

    fn render_reset(
        panel_id: u64,
        name: Arc<str>,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = format!("inspector-reset-{name}");
        let selector = id.clone();
        div().debug_selector(move || selector).child(
            TextButton::new(SharedString::from(id), "Reset")
                .height(px(26.0))
                .padding_x(px(8.0))
                .radius(px(6.0))
                .aria_label("Reset to the definition default")
                .focus_handle(&focus)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.set_param(panel_id, name.clone(), None, Some(window), cx);
                })),
        )
    }

    fn render_bool_row(
        &self,
        panel_id: u64,
        row: &ParamRow,
        on: bool,
        focus: &FocusHandle,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let reset = row
            .overridden
            .then(|| (row.name.clone(), row.reset_focus.clone()));
        let id = format!("inspector-param-{}", row.name);
        let selector = id.clone();
        let name = row.name.clone();
        let key_name = row.name.clone();
        let toggle = div()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .role(Role::Switch)
            .aria_label(row.label.clone())
            .aria_toggled(on.into())
            .track_focus(focus)
            .w(px(28.0))
            .h(px(16.0))
            .flex_none()
            .flex()
            .items_center()
            .px(px(2.0))
            .rounded(px(8.0))
            .cursor_pointer()
            .border_1()
            .border_color(theme::color(active.text_secondary))
            .focus_visible(|style| style.border_color(theme::color(active.focus_ring)))
            .bg(theme::color(if on {
                active.text_primary
            } else {
                active.bg_inset
            }))
            .when(on, |track| track.justify_end())
            .child(div().size(px(10.0)).rounded_full().bg(theme::color(if on {
                active.bg_panel
            } else {
                active.text_secondary
            })))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.set_param(
                    panel_id,
                    name.clone(),
                    Some(ParamValue::Bool(!on)),
                    Some(window),
                    cx,
                );
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let stroke = &event.keystroke;
                if !event.is_held
                    && !stroke.modifiers.modified()
                    && matches!(stroke.key.as_str(), "enter" | "space")
                {
                    cx.stop_propagation();
                    this.set_param(
                        panel_id,
                        key_name.clone(),
                        Some(ParamValue::Bool(!on)),
                        Some(window),
                        cx,
                    );
                }
            }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .child(row_label(row.label.clone(), active))
            .child(div().flex_1().child(no_pointer_focus(toggle)))
            .when_some(reset, |r, (name, focus)| {
                r.child(Self::render_reset(panel_id, name, focus, cx))
            })
    }

    fn render_enum_row(
        &self,
        panel_id: u64,
        row: &ParamRow,
        variants: &[(Arc<str>, FocusHandle)],
        current: &Arc<str>,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let reset = row
            .overridden
            .then(|| (row.name.clone(), row.reset_focus.clone()));
        let mut pills = div()
            .id(SharedString::from(format!("inspector-param-{}", row.name)))
            .role(Role::RadioGroup)
            .aria_label(row.label.clone())
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(theme::color(active.bg_inset));
        for (variant, focus) in variants {
            let selected = variant == current;
            let id = format!("inspector-enum-{}-{variant}", row.name);
            let selector = id.clone();
            let name = row.name.clone();
            let key_name = row.name.clone();
            let value = variant.clone();
            let key_value = variant.clone();
            let pill = div()
                .id(SharedString::from(id))
                .debug_selector(move || selector)
                .role(Role::RadioButton)
                .aria_label(SharedString::from(variant.to_string()))
                .aria_toggled(selected.into())
                .track_focus(focus)
                .flex_1()
                .flex()
                .justify_center()
                .py(px(3.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .font_family("Source Code Pro")
                .text_size(px(11.0))
                .text_color(theme::color(active.text_primary))
                .border_1()
                .when(selected, |pill| {
                    pill.font_weight(FontWeight::SEMIBOLD)
                        .bg(theme::color(active.bg_raised))
                        .border_color(theme::color(active.rule))
                })
                .when(!selected, |pill| pill.border_color(transparent_black()))
                .focus_visible(|style| style.border_color(theme::color(active.focus_ring)))
                .child(SharedString::from(variant.to_string()))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.set_param(
                        panel_id,
                        name.clone(),
                        Some(ParamValue::Enum(value.clone())),
                        Some(window),
                        cx,
                    );
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    let stroke = &event.keystroke;
                    if !event.is_held
                        && !stroke.modifiers.modified()
                        && matches!(stroke.key.as_str(), "enter" | "space")
                    {
                        cx.stop_propagation();
                        this.set_param(
                            panel_id,
                            key_name.clone(),
                            Some(ParamValue::Enum(key_value.clone())),
                            Some(window),
                            cx,
                        );
                    }
                }));
            pills = pills.child(no_pointer_focus(pill));
        }
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .child(row_label(row.label.clone(), active))
            .child(pills)
            .when_some(reset, |r, (name, focus)| {
                r.child(Self::render_reset(panel_id, name, focus, cx))
            })
    }
}

impl Render for PartInspector {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        if self.stale {
            self.sync(window, cx);
        }
        if !self.holds_focus(window, cx) {
            self.reveal.reset();
        }
        let active = self.theme_observer.theme(cx);
        let centred = |title: SharedString, hint: &'static str| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(12.0))
                        .text_color(theme::color(active.text_primary))
                        .child(title),
                )
                .child(
                    div()
                        .font_family("Inter")
                        .text_size(px(11.0))
                        .text_color(theme::color(active.text_secondary))
                        .child(hint),
                )
        };
        let body = match (self.mode, self.panel.as_ref(), self.label_panel.as_ref()) {
            (InspectorMode::Part(_), Some(panel), _) => self
                .reveal
                .area("inspector-scroll")
                .child(self.render_part(panel, active, cx))
                .into_any_element(),
            (InspectorMode::Label(_), _, Some(lp)) => self
                .reveal
                .area("inspector-scroll")
                .child(self.render_label(lp, active, cx))
                .into_any_element(),
            (InspectorMode::Summary { count }, _, _) => centred(
                if count == 1 {
                    "1 item selected".into()
                } else {
                    format!("{count} items selected").into()
                },
                "Select a single part or label to inspect it.",
            )
            .into_any_element(),
            _ => centred(
                "Select a part or label to edit its properties".into(),
                "Double-click a part or label on the sheet to edit it.",
            )
            .into_any_element(),
        };
        let designator = match (self.mode, self.panel.as_ref(), self.label_panel.as_ref()) {
            (InspectorMode::Part(_), Some(panel), _) => Some(panel.designator.committed.clone()),
            (InspectorMode::Label(_), _, Some(lp)) => Some(lp.name.committed.clone()),
            _ => None,
        };
        let header = self
            .toggle
            .as_ref()
            .map(|toggle| render_header(designator, true, toggle, active));
        div().size_full().flex().flex_col().children(header).child(
            // The body's stops follow the header's button (UINV12). The group has no id, so
            // it never becomes a stop itself.
            div()
                .tab_group()
                .tab_index(1)
                .flex_1()
                .min_h_0()
                .px(px(12.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("inspector")
                        .debug_selector(|| "inspector".to_owned())
                        .role(Role::Group)
                        .aria_label("Inspector")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .bg(theme::color(active.bg_panel))
                        .child(body),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omnia_doc::FiniteF64;

    fn real(unit: Option<&str>, min: Option<f64>, max: Option<f64>) -> ParamKind {
        ParamKind::Real {
            unit: unit.map(Arc::from),
            min: min.map(|v| FiniteF64::new(v).unwrap()),
            max: max.map(|v| FiniteF64::new(v).unwrap()),
        }
    }

    /// PK4/PD6: the inspector accepts what `parse_value` accepts within bounds and reports
    /// unparseable and out-of-range text without building an override.
    #[test]
    fn parse_param_checks_kind_and_bounds() {
        let kind = real(Some("ohm"), Some(1e-6), None);
        assert_eq!(
            parse_param("Resistance", &kind, " 4.7k "),
            Ok(ParamValue::Real {
                raw: "4.7k".into(),
                value: parse_value("4.7k", Some("ohm")).unwrap(),
            })
        );
        assert_eq!(
            parse_param("Resistance", &kind, "abc"),
            Err("Resistance needs a number such as 4.7k.".to_owned())
        );
        assert!(
            parse_param("Resistance", &kind, "-5")
                .unwrap_err()
                .starts_with("Resistance must be at least ")
        );
        let int = ParamKind::Int {
            min: Some(1),
            max: Some(8),
        };
        assert_eq!(parse_param("N", &int, "3"), Ok(ParamValue::Int(3)));
        assert!(parse_param("N", &int, "9").is_err());
        assert!(parse_param("N", &int, "x").is_err());
        let choice = ParamKind::Enum(vec!["dc".into(), "sin".into()]);
        assert_eq!(
            parse_param("Waveform", &choice, "sin"),
            Ok(ParamValue::Enum("sin".into()))
        );
        assert!(parse_param("Waveform", &choice, "pulse").is_err());

        // Text parameters preserve leading/trailing spaces and reject > MAX_PARAM_STRING_BYTES.
        assert_eq!(
            parse_param("Note", &ParamKind::Text, " NB "),
            Ok(ParamValue::Text(" NB ".into()))
        );
        let max_text = "a".repeat(MAX_PARAM_STRING_BYTES);
        assert_eq!(
            parse_param("Note", &ParamKind::Text, &max_text),
            Ok(ParamValue::Text(Arc::from(max_text.as_str())))
        );
        let oversized_text = "a".repeat(MAX_PARAM_STRING_BYTES + 1);
        assert!(parse_param("Note", &ParamKind::Text, &oversized_text).is_err());
        let oversized_real = format!("{}1", "0".repeat(MAX_PARAM_STRING_BYTES));
        assert!(parse_param("Resistance", &kind, &oversized_real).is_err());
    }

    /// UINV1/UD20: every text and background pair the inspector draws keeps 4.5:1 in both
    /// themes, and the error and switch cues keep the 3:1 non-text minimum.
    #[test]
    fn inspector_text_pairs_meet_contrast_in_both_themes() {
        use crate::theme::contrast_ratio;
        for (name, t) in [
            ("Graphite", &omnia_theme::GRAPHITE),
            ("Gray", &omnia_theme::GRAY),
        ] {
            let text = [
                ("primary on panel", t.text_primary, t.bg_panel),
                ("secondary on panel", t.text_secondary, t.bg_panel),
                ("primary on card", t.text_primary, t.bg_card),
                ("secondary on card", t.text_secondary, t.bg_card),
                ("primary on inset", t.text_primary, t.bg_inset),
                ("primary on raised", t.text_primary, t.bg_raised),
                ("secondary on raised", t.text_secondary, t.bg_raised),
            ];
            for (pair, fg, bg) in text {
                let ratio = contrast_ratio(fg, bg);
                assert!(ratio >= 4.5, "{name} {pair}: {ratio:.2}");
            }
            for (pair, fg, bg) in [
                ("conflict border on inset", t.mark_conflict, t.bg_inset),
                ("conflict border on panel", t.mark_conflict, t.bg_panel),
                ("switch track on panel", t.text_secondary, t.bg_panel),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(ratio >= 3.0, "{name} {pair}: {ratio:.2}");
            }
        }
    }

    /// Variants keep the symbol default and core built-ins first, then concrete catalog parts
    /// sorted by `(name, source_id)`, and only symbols with a choice get a switcher.
    #[test]
    fn catalog_variants_are_sorted_and_hidden_without_a_choice() {
        let catalog = Catalog::builtin();
        let opamp = catalog.resolve("omnia:opamp-gp").unwrap().embedded.symbol;
        let variants = catalog_variants(opamp);
        let ids: Vec<_> = variants.iter().map(|v| v.source_id.as_ref()).collect();
        let sharing_the_symbol = catalog
            .search(&PartQuery::default())
            .iter()
            .filter(|part| part.symbol == Some(opamp))
            .count();
        assert_eq!(ids.len(), sharing_the_symbol, "{ids:?}");
        assert!(ids.contains(&"omnia:lm358"), "{ids:?}");
        assert_eq!(ids[0], "omnia:opamp-generic", "default variant comes first");
        assert_eq!(
            &ids[1..3],
            ["omnia:opamp-jfet", "omnia:opamp-gp"],
            "core built-in variants precede named catalog parts"
        );
        let rest = &variants[3..];
        let mut sorted_rest = rest
            .iter()
            .map(|v| (&v.name, &v.source_id))
            .collect::<Vec<_>>();
        sorted_rest.sort();
        assert_eq!(
            rest.iter()
                .map(|v| (&v.name, &v.source_id))
                .collect::<Vec<_>>(),
            sorted_rest
        );
        let resistor = catalog.resolve("omnia:resistor").unwrap().embedded.symbol;
        assert!(catalog_variants(resistor).is_empty());
    }
}

/// GPUI integration tests: the inspector inside a real workspace and shell.
#[cfg(test)]
mod workspace_tests {
    use super::*;
    use crate::{panels::Panel, shell::test_support::*};
    use gpui::{Modifiers, MouseDownEvent, TestAppContext, VisualTestContext};
    use omnia_canvas::OverlayView;
    use omnia_doc::{Doc, Orient, Pt, Wire};
    use std::time::Duration;

    const G: i32 = 5_080_000;

    struct Fx {
        document: Entity<Document>,
        doc: Entity<Doc>,
        overlay: Entity<OverlayView>,
    }

    fn fixture(h: &H, cx: &mut VisualTestContext) -> Fx {
        cx.update(|_, cx| {
            let document = h.workspace.read(cx).active_document().unwrap().clone();
            let doc = document.read(cx).doc().clone();
            let overlay = h.canvas.read(cx).overlay().unwrap();
            Fx {
                document,
                doc,
                overlay,
            }
        })
    }

    fn place(
        fx: &Fx,
        source: &str,
        at: Pt,
        des: &str,
        value: Option<&str>,
        cx: &mut VisualTestContext,
    ) -> PartId {
        cx.update(|_, cx| {
            fx.doc.update(cx, |doc, cx| {
                let command = Catalog::builtin()
                    .place_command_with_value(source, at, Orient::IDENTITY, des.into(), value)
                    .expect("part places");
                let change = doc.apply(command).expect("part applies");
                cx.notify();
                match change.added.as_slice() {
                    [ItemId::Part(part)] => *part,
                    other => panic!("one part, got {other:?}"),
                }
            })
        })
    }

    fn select(fx: &Fx, items: &[ItemId], cx: &mut VisualTestContext) {
        let items = items.to_vec();
        cx.update(|_, cx| {
            fx.overlay
                .update(cx, |overlay, cx| overlay.set_selection(items, cx));
        });
        cx.run_until_parked();
    }

    fn inspector(h: &H, cx: &mut VisualTestContext) -> Entity<PartInspector> {
        cx.update(|_, cx| h.workspace.read(cx).inspector().unwrap().clone())
    }

    fn field(h: &H, slot: FieldSlot, cx: &mut VisualTestContext) -> Entity<TextField> {
        let inspector = inspector(h, cx);
        cx.update(|_, cx| inspector.read(cx).field(&slot))
            .unwrap_or_else(|| panic!("{slot:?} is shown"))
    }

    fn text(field: &Entity<TextField>, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| field.read(cx).text().to_owned())
    }

    /// Focuses `field`, replaces its text with `draft` and presses `key` (enter or escape).
    fn type_and(field: &Entity<TextField>, draft: &str, key: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let handle = field.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            field.update(cx, |field, cx| field.set_text(draft, window, cx));
        });
        cx.run_until_parked();
        keys(cx, key);
    }

    fn revision(fx: &Fx, cx: &mut VisualTestContext) -> u64 {
        cx.update(|_, cx| fx.doc.read(cx).revision())
    }

    fn static_paints(fx: &Fx, cx: &mut VisualTestContext) -> u64 {
        cx.update(|_, cx| fx.overlay.read(cx).sheet_paint_count(cx))
    }

    fn resistance(fx: &Fx, part: PartId, cx: &mut VisualTestContext) -> (String, String) {
        cx.update(|_, cx| {
            let doc = fx.doc.read(cx);
            let raw = match doc.resolved_param(part, "resistance") {
                Some(ParamValue::Real { raw, .. }) => raw.to_string(),
                other => panic!("resistance {other:?}"),
            };
            (raw, doc.part(part).unwrap().value.to_string())
        })
    }

    /// Opens the Toolbox with Ctrl+1 from keyboard modality; the dock resize may repaint the
    /// sheet once, as every dock toggle may (`utc_dock_toggles_draw_next_frame...`).
    fn open_toolbox(h: &H, cx: &mut VisualTestContext) {
        to_keyboard(h, cx);
        let before = h.sheet_paints(cx);
        keys(cx, "ctrl-1");
        assert!(cx.debug_bounds("dock-toolbox").is_some());
        assert!(
            h.sheet_paints(cx) - before <= 1,
            "a dock toggle paints at most once"
        );
        // These tests click controls all over the body, so give the panel its full height
        // (UK17); at the default height the lower ones are scrolled out of view.
        let toolbox = cx.update(|_, cx| h.workspace.read(cx).toolbox().unwrap().clone());
        cx.update(|_, cx| toolbox.update(cx, |toolbox, cx| toolbox.drag_inspector(-1000.0, cx)));
        cx.run_until_parked();
    }

    /// UB3/UB5 and the selection pitfall: switching R1 -> C1 directly (no `has_selection`
    /// change) updates the inspector; selection moves paint the sheet 0 times; with the Toolbox
    /// closed the inspector neither renders nor is fed.
    #[gpui::test]
    fn selection_drives_the_inspector_with_zero_sheet_paints(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        let c1 = place(
            &fx,
            "omnia:capacitor",
            Pt { x: 4 * G, y: 0 },
            "C1",
            Some("100n"),
            cx,
        );
        cx.run_until_parked();
        let inspector = inspector(&h, cx);

        // Closed Toolbox (the default): selecting feeds and renders nothing (UB5).
        let renders = cx.update(|_, cx| inspector.read(cx).render_count());
        let events = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = events.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(
                &fx.document,
                move |_, event: &crate::document::DocumentEvent, _| {
                    if matches!(
                        event,
                        crate::document::DocumentEvent::SelectionTargetChanged(_)
                    ) {
                        seen.set(seen.get() + 1);
                    }
                },
            )
        });
        to_keyboard(&h, cx);
        let closed_before = h.sheet_paints(cx);
        let static_closed = static_paints(&fx, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        select(&fx, &[ItemId::Part(c1)], cx);
        // Each selection move re-renders `SheetCanvas` around the overlay once, inspector or
        // not; the static `SheetView` is never repainted (D7, UB3).
        let closed_canvas_renders = h.sheet_paints(cx) - closed_before;
        assert_eq!(static_paints(&fx, cx), static_closed);
        assert_eq!(
            cx.update(|_, cx| inspector.read(cx).render_count()),
            renders
        );
        assert_eq!(events.get(), 0, "no selection-target events while closed");

        open_toolbox(&h, cx);
        assert_eq!(
            cx.update(|_, cx| inspector.read(cx).mode()),
            InspectorMode::Part(c1),
            "opening syncs lazily to the current selection"
        );
        let sheet_before = h.sheet_paints(cx);
        let static_before = static_paints(&fx, cx);

        select(&fx, &[ItemId::Part(r1)], cx);
        select(&fx, &[ItemId::Part(c1)], cx);
        assert_eq!(
            h.sheet_paints(cx) - sheet_before,
            closed_canvas_renders,
            "UB5: an open inspector adds no sheet renders to selection moves"
        );
        let sheet_before = h.sheet_paints(cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        cx.update(|_, cx| {
            let inspector = inspector.read(cx);
            assert_eq!(inspector.mode(), InspectorMode::Part(r1));
            let unit = inspector.panel.as_ref().unwrap().params[0].unit.clone();
            assert_eq!(unit.as_deref(), Some("Ω"));
        });
        assert_eq!(text(&field(&h, FieldSlot::Designator, cx), cx), "R1");
        assert_eq!(
            text(&field(&h, FieldSlot::Param("resistance".into()), cx), cx),
            "10k"
        );

        // R1 -> C1 directly: `has_selection` stays true, the inspector still follows.
        select(&fx, &[ItemId::Part(c1)], cx);
        assert_eq!(
            cx.update(|_, cx| inspector.read(cx).mode()),
            InspectorMode::Part(c1)
        );
        assert_eq!(text(&field(&h, FieldSlot::Designator, cx), cx), "C1");
        assert_eq!(
            text(&field(&h, FieldSlot::Param("capacitance".into()), cx), cx),
            "100n"
        );
        select(&fx, &[ItemId::Part(r1), ItemId::Part(c1)], cx);
        assert_eq!(
            cx.update(|_, cx| inspector.read(cx).mode()),
            InspectorMode::Summary { count: 2 }
        );
        select(&fx, &[], cx);
        assert_eq!(
            cx.update(|_, cx| inspector.read(cx).mode()),
            InspectorMode::Empty
        );
        assert_eq!(
            h.sheet_paints(cx) - sheet_before,
            4 * closed_canvas_renders / 2,
            "four selection moves, as without the inspector"
        );
        assert_eq!(
            static_paints(&fx, cx),
            static_before,
            "UB3: 0 SheetView paints"
        );
    }

    /// INV6/UINV1: the open inspector follows a live Graphite <-> Gray switch through its
    /// `ThemeObserver`, keeping its fields and selection.
    #[gpui::test]
    fn theme_switch_rerenders_the_open_inspector(cx: &mut TestAppContext) {
        use crate::theme::{ThemeChoice, set_choice};
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        let inspector = inspector(&h, cx);
        let designator = field(&h, FieldSlot::Designator, cx);
        for choice in [ThemeChoice::Gray, ThemeChoice::Graphite] {
            let renders = cx.update(|_, cx| inspector.read(cx).render_count());
            cx.update(|_, cx| set_choice(choice, cx));
            cx.run_until_parked();
            assert!(
                cx.update(|_, cx| inspector.read(cx).render_count()) > renders,
                "{choice:?}: the inspector re-renders"
            );
            assert_eq!(
                field(&h, FieldSlot::Designator, cx),
                designator,
                "fields kept"
            );
        }
    }

    fn wire_rc(fx: &Fx, cx: &mut VisualTestContext) -> PartId {
        let v = place(
            fx,
            "omnia:vsource-dc",
            Pt { x: 0, y: 0 },
            "V1",
            Some("5"),
            cx,
        );
        let r = place(
            fx,
            "omnia:resistor",
            Pt {
                x: 20_320_000,
                y: -10_160_000,
            },
            "R1",
            Some("10k"),
            cx,
        );
        let g = place(
            fx,
            "omnia:ground",
            Pt {
                x: 20_320_000,
                y: 20_320_000,
            },
            "",
            None,
            cx,
        );
        cx.update(|_, cx| {
            fx.doc.update(cx, |doc, cx| {
                let vp = doc.pins(v).unwrap().to_vec();
                let rp = doc.pins(r).unwrap().to_vec();
                let gp = doc.pins(g).unwrap().to_vec();
                let mut path = |pts: &[Pt]| {
                    let wires: Vec<Wire> = pts
                        .windows(2)
                        .filter(|w| w[0] != w[1])
                        .map(|w| Wire { a: w[0], b: w[1] })
                        .collect();
                    doc.apply(Command::AddWires(wires)).unwrap();
                };
                path(&[
                    vp[0],
                    Pt {
                        x: vp[0].x,
                        y: rp[0].y,
                    },
                    rp[0],
                ]);
                let right = rp[1].x + 5_080_000;
                path(&[
                    rp[1],
                    Pt {
                        x: right,
                        y: rp[1].y,
                    },
                    Pt {
                        x: right,
                        y: gp[0].y,
                    },
                    gp[0],
                ]);
                path(&[
                    vp[1],
                    Pt {
                        x: vp[1].x,
                        y: gp[0].y,
                    },
                    gp[0],
                ]);
                doc.apply(Command::AddLabel(omnia_doc::Label {
                    at: vp[0],
                    text: "VIN".into(),
                }))
                .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        r
    }

    /// Editing R1's resistance commits one `SetParam`: the schematic value follows (`PD6`),
    /// the document is modified, simulation results go stale (`XD7`), undo and redo reverse
    /// and reapply it, and Reset clears the override.
    #[gpui::test]
    fn resistance_edit_undo_redo_reset_and_sim_staleness(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = wire_rc(&fx, cx);
        let controller = cx.update(|_, cx| h.workspace.read(cx).sim_controller().unwrap().clone());
        cx.update(|_, cx| {
            controller.update(cx, |c, cx| {
                c.select_engine(crate::actions::EngineChoice::RiscPreview, cx);
                c.select_analysis(crate::actions::AnalysisChoice::DcOp, cx);
                c.run(&fx.doc, cx);
            });
        });
        for _ in 0..60 {
            cx.run_until_parked();
            if cx.update(|_, cx| controller.read(cx).last_result().is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            cx.executor().advance_clock(Duration::from_millis(100));
        }
        assert!(cx.update(|_, cx| controller.read(cx).last_result().is_some()));

        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        let rev = revision(&fx, cx);
        let resistance = field(&h, FieldSlot::Param("resistance".into()), cx);
        type_and(&resistance, "4.7k", "enter", cx);

        assert_eq!(revision(&fx, cx), rev + 1, "one Doc::apply");
        assert_eq!(resistance_of(&fx, r1, cx), ("4.7k".into(), "4.7k".into()));
        cx.update(|_, cx| {
            assert!(fx.document.read(cx).is_modified(cx));
            assert!(
                fx.doc
                    .read(cx)
                    .part_params(r1)
                    .unwrap()
                    .contains_key("resistance")
            );
            assert!(matches!(
                controller.read(cx).phase(),
                crate::sim::SimPhase::Stale
            ));
        });
        assert!(cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .inspector()
                .unwrap()
                .read(cx)
                .error(&FieldSlot::Param("resistance".into()))
                .is_none()
        }));

        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();
        assert_eq!(resistance_of(&fx, r1, cx), ("10k".into(), "10k".into()));
        assert_eq!(text(&resistance, cx), "10k", "the field follows undo");
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.redo(window, cx)));
        cx.run_until_parked();
        assert_eq!(resistance_of(&fx, r1, cx), ("4.7k".into(), "4.7k".into()));
        assert_eq!(text(&resistance, cx), "4.7k", "the field follows redo");

        click_on(cx, "inspector-reset-resistance");
        assert_eq!(resistance_of(&fx, r1, cx), ("10k".into(), "10k".into()));
        cx.update(|_, cx| {
            assert!(
                !fx.doc
                    .read(cx)
                    .part_params(r1)
                    .unwrap()
                    .contains_key("resistance")
            );
        });
        assert_eq!(text(&resistance, cx), "10k");
    }

    fn resistance_of(fx: &Fx, part: PartId, cx: &mut VisualTestContext) -> (String, String) {
        resistance(fx, part, cx)
    }

    /// The designator commits through `SetText`; empty text is refused inline and the
    /// document is untouched.
    #[gpui::test]
    fn designator_commits_and_rejects_empty(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        let designator = field(&h, FieldSlot::Designator, cx);
        let rev = revision(&fx, cx);

        type_and(&designator, "   ", "enter", cx);
        assert_eq!(revision(&fx, cx), rev);
        let error = cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .inspector()
                .unwrap()
                .read(cx)
                .error(&FieldSlot::Designator)
        });
        assert!(error.unwrap().starts_with("Designator can't be empty."));
        assert!(cx.update(|_, cx| designator.read(cx).is_invalid()));
        assert!(cx.debug_bounds("inspector-designator-error").is_some());

        type_and(&designator, "R7", "enter", cx);
        assert_eq!(revision(&fx, cx), rev + 1);
        cx.update(|_, cx| {
            assert_eq!(&*fx.doc.read(cx).part(r1).unwrap().designator, "R7");
            assert!(
                h.workspace
                    .read(cx)
                    .inspector()
                    .unwrap()
                    .read(cx)
                    .error(&FieldSlot::Designator)
                    .is_none()
            );
            assert!(!designator.read(cx).is_invalid());
        });
    }

    /// Invalid reals (`"abc"`, below `min`) show an inline error, leave `Doc::revision`
    /// unchanged and paint the sheet 0 times (UB3); Esc restores the document's value.
    #[gpui::test]
    fn invalid_values_error_inline_with_zero_sheet_paints_and_esc_restores(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        let resistance = field(&h, FieldSlot::Param("resistance".into()), cx);
        let rev = revision(&fx, cx);
        // UQ14: a text field takes GPUI focus, and `Window::focus` refreshes the window once
        // (UG15). Count from there: drafts, errors and Esc then paint nothing.
        let before_focus = static_paints(&fx, cx);
        cx.update(|window, cx| {
            let handle = resistance.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        assert!(
            static_paints(&fx, cx) - before_focus <= 1,
            "UQ14: one focus refresh"
        );
        let sheet_before = h.sheet_paints(cx);
        let static_before = static_paints(&fx, cx);
        let slot = FieldSlot::Param("resistance".into());

        for draft in ["abc", "-5"] {
            type_and(&resistance, draft, "enter", cx);
            assert_eq!(revision(&fx, cx), rev, "{draft}: Doc untouched");
            let error = cx.update(|_, cx| {
                h.workspace
                    .read(cx)
                    .inspector()
                    .unwrap()
                    .read(cx)
                    .error(&slot)
            });
            assert!(error.is_some(), "{draft}: inline error");
            assert!(
                cx.debug_bounds("inspector-param-resistance-error")
                    .is_some()
            );
            assert_eq!(text(&resistance, cx), draft, "{draft}: the draft stays");
        }
        keys(cx, "escape");
        assert_eq!(text(&resistance, cx), "10k");
        assert!(
            cx.update(|_, cx| h
                .workspace
                .read(cx)
                .inspector()
                .unwrap()
                .read(cx)
                .error(&slot))
                .is_none()
        );
        assert!(!cx.update(|_, cx| resistance.read(cx).is_invalid()));
        assert_eq!(revision(&fx, cx), rev);
        assert_eq!(
            h.sheet_paints(cx),
            sheet_before,
            "UB3: drafts, errors and Esc"
        );
        assert_eq!(static_paints(&fx, cx), static_before);
    }

    /// `SetPartDef` through the switcher moves one op-amp and one rail; the twin keeps its
    /// model, a preset rail name follows the new preset, and undo restores the original.
    #[gpui::test]
    fn variant_switch_changes_one_instance_and_undoes(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let u1 = place(&fx, "omnia:opamp-gp", Pt { x: 0, y: 0 }, "U1", None, cx);
        let u2 = place(&fx, "omnia:opamp-gp", Pt { x: 8 * G, y: 0 }, "U2", None, cx);
        let x1 = place(
            &fx,
            "omnia:rail-pos-5v",
            Pt { x: 0, y: 8 * G },
            "X1",
            None,
            cx,
        );
        let x2 = place(
            &fx,
            "omnia:rail-pos-5v",
            Pt { x: 8 * G, y: 8 * G },
            "X2",
            None,
            cx,
        );
        open_toolbox(&h, cx);
        let source = |part: PartId, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let doc = fx.doc.read(cx);
                doc.part_def(doc.part_def_id(part).unwrap())
                    .unwrap()
                    .source_id
                    .to_string()
            })
        };

        select(&fx, &[ItemId::Part(u1)], cx);
        let offered = cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .inspector()
                .unwrap()
                .read(cx)
                .variant_sources()
        });
        assert!(
            offered.iter().any(|s| &**s == "omnia:opamp-jfet"),
            "{offered:?}"
        );
        let rev = revision(&fx, cx);
        click_on(cx, "inspector-variant-omnia:opamp-jfet");
        assert_eq!(revision(&fx, cx), rev + 1);
        assert_eq!(source(u1, cx), "omnia:opamp-jfet");
        assert_eq!(source(u2, cx), "omnia:opamp-gp", "the twin keeps its model");
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();
        assert_eq!(source(u1, cx), "omnia:opamp-gp");

        select(&fx, &[ItemId::Part(x1)], cx);
        assert!(
            cx.update(|_, cx| h
                .workspace
                .read(cx)
                .inspector()
                .unwrap()
                .read(cx)
                .field(&FieldSlot::Value))
                .is_some()
        );
        click_on(cx, "inspector-variant-omnia:rail-pos-12v");
        assert_eq!(source(x1, cx), "omnia:rail-pos-12v");
        assert_eq!(source(x2, cx), "omnia:rail-pos-5v");
        cx.update(|_, cx| {
            let doc = fx.doc.read(cx);
            assert_eq!(&*doc.part(x1).unwrap().value, "+12V", "preset name follows");
            assert_eq!(&*doc.part(x2).unwrap().value, "+5V");
        });
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();
        assert_eq!(source(x1, cx), "omnia:rail-pos-5v");
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).part(x1).unwrap().value.to_string()),
            "+5V"
        );
    }

    fn double_click(at: gpui::Point<gpui::Pixels>, cx: &mut VisualTestContext) {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: gpui::MouseButton::Left,
                position: at,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::none());
        }
        cx.run_until_parked();
    }

    /// Double-clicking R1 with the Toolbox closed opens it, shows R1 and focuses its primary
    /// parameter; double-clicking XSC1 still opens the floating oscilloscope.
    #[gpui::test]
    fn double_click_opens_inspector_and_instruments_still_open(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        let xsc_at = Pt { x: -12 * G, y: 0 };
        place(&fx, "omnia:oscilloscope", xsc_at, "XSC1", None, cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("dock-toolbox").is_none());
        let r1_screen = cx.update(|_, cx| h.canvas.read(cx).camera().world_to_pixels(Pt::ZERO));

        double_click(r1_screen, cx);
        assert!(cx.debug_bounds("dock-toolbox").is_some(), "Toolbox opened");
        cx.update(|window, cx| {
            let ws = h.workspace.read(cx);
            assert!(ws.command_state().unwrap().read(cx).toolbox);
            let inspector = ws.inspector().unwrap().read(cx);
            assert_eq!(inspector.mode(), InspectorMode::Part(r1));
            let field = inspector
                .field(&FieldSlot::Param("resistance".into()))
                .unwrap();
            assert!(
                field.read(cx).focus_handle(cx).is_focused(window),
                "primary focused"
            );
            assert_eq!(fx.doc.read(cx).part(r1).unwrap().at, Pt::ZERO, "no drag");
        });

        // The open Toolbox moved the sheet: read XSC1's position now.
        let xsc_screen = cx.update(|_, cx| h.canvas.read(cx).camera().world_to_pixels(xsc_at));
        double_click(xsc_screen, cx);
        assert!(
            cx.update(|_, cx| h.workspace.read(cx).oscilloscope_view().is_some()),
            "XSC1 still opens the floating oscilloscope"
        );
        // Ctrl+1 closes it again and syncs `CommandState`.
        cx.update(|_, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.toggle_panel(Panel::Toolbox, cx))
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("dock-toolbox").is_none());
    }

    /// UD3/UINV4/UQ14: sheet keys typed in an inspector field edit its text; the part is not
    /// rotated, wired or deleted, and the document is untouched.
    #[gpui::test]
    fn sheet_keys_in_an_inspector_field_edit_text(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        let designator = field(&h, FieldSlot::Designator, cx);
        let rev = revision(&fx, cx);
        cx.update(|window, cx| {
            let handle = designator.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        keys(cx, "end r w x y");
        assert_eq!(text(&designator, cx), "R1rwxy");
        keys(cx, "backspace delete left delete");
        assert_eq!(text(&designator, cx), "R1rw");
        cx.update(|_, cx| {
            let doc = fx.doc.read(cx);
            let part = doc.part(r1).expect("R1 not deleted");
            assert_eq!(part.orient, Orient::IDENTITY, "not rotated or mirrored");
            assert_eq!(doc.revision(), rev);
            assert_eq!(h.canvas.read(cx).tool(cx), omnia_canvas::tool::Tool::Select);
        });
        keys(cx, "escape");
        assert_eq!(text(&designator, cx), "R1");
    }

    /// Types `draft` into `field` while focused without pressing Enter or Escape.
    fn type_draft(field: &Entity<TextField>, draft: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let handle = field.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            field.update(cx, |field, cx| field.set_text(draft, window, cx));
        });
        cx.run_until_parked();
    }

    /// Valid uncommitted drafts commit to the document that produced their fields before the
    /// fields are replaced on selection changes, cleared selections, and tab switches. Invalid
    /// drafts stay visible on blur without changing the document, and are never applied across
    /// tabs even when two documents share the same local `PartId`.
    #[gpui::test]
    fn valid_drafts_commit_on_selection_change_clear_and_tab_switch(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx_a = fixture(&h, cx);
        let r1_a = place(
            &fx_a,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        let c1_a = place(
            &fx_a,
            "omnia:capacitor",
            Pt { x: 4 * G, y: 0 },
            "C1",
            Some("100n"),
            cx,
        );
        open_toolbox(&h, cx);

        // 1. Selection change (R1 -> C1) commits a valid draft to R1 before replacing fields.
        select(&fx_a, &[ItemId::Part(r1_a)], cx);
        let res_field = field(&h, FieldSlot::Param("resistance".into()), cx);
        type_draft(&res_field, "4.7k", cx);
        assert_eq!(resistance(&fx_a, r1_a, cx).0, "10k", "not committed yet");
        select(&fx_a, &[ItemId::Part(c1_a)], cx);
        assert_eq!(
            resistance(&fx_a, r1_a, cx),
            ("4.7k".into(), "4.7k".into()),
            "valid draft committed on selection change"
        );

        // 2. Clearing selection commits a valid draft to R1.
        select(&fx_a, &[ItemId::Part(r1_a)], cx);
        let res_field = field(&h, FieldSlot::Param("resistance".into()), cx);
        type_draft(&res_field, "2.2k", cx);
        select(&fx_a, &[], cx);
        assert_eq!(
            resistance(&fx_a, r1_a, cx),
            ("2.2k".into(), "2.2k".into()),
            "valid draft committed when selection clears"
        );

        // 3. Invalid draft stays visible and unapplied on blur, and is not applied on switch.
        select(&fx_a, &[ItemId::Part(r1_a)], cx);
        let res_field = field(&h, FieldSlot::Param("resistance".into()), cx);
        let des_field = field(&h, FieldSlot::Designator, cx);
        let rev = revision(&fx_a, cx);
        type_draft(&res_field, "not-a-number", cx);
        cx.update(|window, cx| {
            let handle = des_field.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        assert_eq!(revision(&fx_a, cx), rev, "invalid draft leaves Doc alone");
        assert_eq!(text(&res_field, cx), "not-a-number", "invalid draft stays");
        let insp = inspector(&h, cx);
        assert!(
            cx.update(|_, cx| insp
                .read(cx)
                .error(&FieldSlot::Param("resistance".into()))
                .is_some()),
            "blur surfaces inline error"
        );
        select(&fx_a, &[ItemId::Part(c1_a)], cx);
        assert_eq!(revision(&fx_a, cx), rev, "invalid draft never commits");
        assert_eq!(resistance(&fx_a, r1_a, cx).0, "2.2k");

        // 4. Tab switch commits to Tab A's document and never writes to Tab B, even when
        // both tabs share the same local PartId.
        let doc_b = cx
            .update(|window, cx| h.workspace.update(cx, |ws, cx| ws.new_document(window, cx)))
            .expect("second tab opens");
        cx.run_until_parked();
        let fx_b = Fx {
            document: doc_b.clone(),
            doc: cx.update(|_, cx| doc_b.read(cx).doc().clone()),
            overlay: cx.update(|_, cx| doc_b.read(cx).canvas().read(cx).overlay().unwrap()),
        };
        let r1_b = place(
            &fx_b,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("100k"),
            cx,
        );
        assert_eq!(r1_a, r1_b, "both tabs start with the same local PartId");

        // Switch back to Tab A (index 0), type a valid draft on r1_a, then switch to Tab B.
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.activate(0, window, cx)));
        cx.run_until_parked();
        select(&fx_a, &[ItemId::Part(r1_a)], cx);
        let res_field = field(&h, FieldSlot::Param("resistance".into()), cx);
        type_draft(&res_field, "3.3k", cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.activate(1, window, cx)));
        cx.run_until_parked();

        assert_eq!(
            resistance(&fx_a, r1_a, cx),
            ("3.3k".into(), "3.3k".into()),
            "outgoing tab A receives its draft"
        );
        assert_eq!(
            resistance(&fx_b, r1_b, cx),
            ("100k".into(), "100k".into()),
            "incoming tab B is untouched despite matching PartId"
        );
    }

    /// Empty rail names are refused inline without changing the document (matching simulation
    /// lowering's `InvalidRailName`), while non-rail definitions without a primary parameter
    /// still accept empty free text.
    #[gpui::test]
    fn empty_rail_name_is_rejected_inline_while_non_rail_allows_empty(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let rail = place(&fx, "omnia:rail-pos-5v", Pt { x: 0, y: 0 }, "X1", None, cx);
        let bjt = place(
            &fx,
            "omnia:bjt-npn-gp",
            Pt { x: 6 * G, y: 0 },
            "Q1",
            None,
            cx,
        );
        open_toolbox(&h, cx);

        select(&fx, &[ItemId::Part(rail)], cx);
        let value_field = field(&h, FieldSlot::Value, cx);
        let rev = revision(&fx, cx);
        type_and(&value_field, "   ", "enter", cx);
        assert_eq!(revision(&fx, cx), rev, "empty rail name leaves Doc alone");
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).part(rail).unwrap().value.to_string()),
            "+5V"
        );
        let insp = inspector(&h, cx);
        let error = cx.update(|_, cx| insp.read(cx).error(&FieldSlot::Value));
        assert!(
            error
                .as_deref()
                .is_some_and(|msg| msg.starts_with("Rail name can't be empty.")),
            "{error:?}"
        );
        assert!(cx.update(|_, cx| value_field.read(cx).is_invalid()));

        keys(cx, "escape");
        assert_eq!(text(&value_field, cx), "+5V");
        type_and(&value_field, "VCC_3V3", "enter", cx);
        assert_eq!(revision(&fx, cx), rev + 1);
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).part(rail).unwrap().value.to_string()),
            "VCC_3V3"
        );

        // Non-rail part without a primary parameter still allows setting and clearing its
        // free-text Value.
        select(&fx, &[ItemId::Part(bjt)], cx);
        let value_field = field(&h, FieldSlot::Value, cx);
        let rev = revision(&fx, cx);
        type_and(&value_field, "2N2222", "enter", cx);
        assert_eq!(revision(&fx, cx), rev + 1);
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).part(bjt).unwrap().value.to_string()),
            "2N2222"
        );
        type_and(&value_field, "", "enter", cx);
        assert_eq!(revision(&fx, cx), rev + 2);
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).part(bjt).unwrap().value.to_string()),
            ""
        );
        assert!(cx.update(|_, cx| insp.read(cx).error(&FieldSlot::Value).is_none()));
    }

    /// When a new revision changes a part's value (e.g. via Undo) while a field holds an
    /// unsubmitted draft, the draft stays in the field and its Esc restore baseline updates
    /// to the new document value.
    #[gpui::test]
    fn dirty_draft_survives_undo_and_updates_restore_baseline(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        let res_field = field(&h, FieldSlot::Param("resistance".into()), cx);

        type_and(&res_field, "4.7k", "enter", cx);
        assert_eq!(resistance(&fx, r1, cx).0, "4.7k");

        // Type an unsubmitted draft, then undo (doc reverts to 10k while field keeps focus).
        type_draft(&res_field, "8k", cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();

        assert_eq!(resistance(&fx, r1, cx).0, "10k", "doc undone to 10k");
        assert_eq!(
            text(&res_field, cx),
            "8k",
            "dirty draft must survive the revision change"
        );

        keys(cx, "escape");
        assert_eq!(
            text(&res_field, cx),
            "10k",
            "Esc restores the updated document baseline"
        );
    }

    /// Model rows, Bool switches, Enum pills, and Reset buttons are reachable via Tab and
    /// activate on Enter and Space.
    #[gpui::test]
    fn keyboard_tab_reaches_and_activates_model_bool_enum_and_reset(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let u1 = place(&fx, "omnia:opamp-gp", Pt { x: 0, y: 0 }, "U1", None, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 6 * G, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        // Synthetic part with both Bool and Enum parameters to test keyboard control traversal.
        let custom = place(
            &fx,
            "omnia:resistor",
            Pt { x: 12 * G, y: 0 },
            "K1",
            None,
            cx,
        );
        cx.update(|_, cx| {
            let mut def = (*Catalog::builtin().to_embedded("omnia:resistor").unwrap()).clone();
            def.source_id = "test:bool-enum".into();
            def.name = "Custom".into();
            def.primary_param = None;
            def.sim = EmbeddedSimBinding::None;
            def.params = vec![
                omnia_doc::EmbeddedParamSpec {
                    name: "enabled".into(),
                    label: "Enabled".into(),
                    kind: ParamKind::Bool,
                    default: ParamValue::Bool(false),
                    optional: false,
                },
                omnia_doc::EmbeddedParamSpec {
                    name: "mode".into(),
                    label: "Mode".into(),
                    kind: ParamKind::Enum(vec!["dc".into(), "ac".into()]),
                    default: ParamValue::Enum("dc".into()),
                    optional: false,
                },
            ];
            fx.doc.update(cx, |doc, cx| {
                doc.apply(Command::SetPartDef {
                    part: custom,
                    to: Arc::new(def),
                })
                .expect("custom def applies");
                cx.notify();
            });
        });
        cx.run_until_parked();
        open_toolbox(&h, cx);
        let insp = inspector(&h, cx);

        // 1. Model row reachable via Tab and activated with Enter.
        select(&fx, &[ItemId::Part(u1)], cx);
        let designator = field(&h, FieldSlot::Designator, cx);
        cx.update(|window, cx| {
            let handle = designator.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        // Tab from Designator -> Value -> variant rows until we focus the JFET opamp row.
        let target_idx = cx.update(|_, cx| {
            insp.read(cx)
                .panel
                .as_ref()
                .unwrap()
                .variants
                .iter()
                .position(|v| &*v.source_id == "omnia:opamp-jfet")
                .expect("opamp-jfet variant present")
        });
        for _ in 0..=(1 + target_idx) {
            keys(cx, "tab");
        }
        assert!(cx.update(|window, cx| {
            insp.read(cx).panel.as_ref().unwrap().variants[target_idx]
                .focus
                .is_focused(window)
        }));
        keys(cx, "enter");
        assert_eq!(
            cx.update(|_, cx| {
                let doc = fx.doc.read(cx);
                doc.part_def(doc.part_def_id(u1).unwrap())
                    .unwrap()
                    .source_id
                    .to_string()
            }),
            "omnia:opamp-jfet"
        );
        // UINV12: keyboard model switch preserves focus on the corresponding variant row.
        assert!(
            cx.update(|window, cx| {
                insp.read(cx)
                    .panel
                    .as_ref()
                    .unwrap()
                    .variants
                    .iter()
                    .find(|v| &*v.source_id == "omnia:opamp-jfet")
                    .unwrap()
                    .focus
                    .is_focused(window)
            }),
            "keyboard model switch must preserve focus on the switched variant row"
        );
        // Pointer activation on a variant row must not steal focus from another control.
        let designator = field(&h, FieldSlot::Designator, cx);
        cx.update(|window, cx| {
            let handle = designator.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        click_on(cx, "inspector-variant-omnia:opamp-gp");
        assert!(
            cx.update(|window, cx| {
                !insp
                    .read(cx)
                    .panel
                    .as_ref()
                    .unwrap()
                    .variants
                    .iter()
                    .any(|v| v.focus.is_focused(window))
            }),
            "pointer model switch must not focus any variant row"
        );

        // 2. Reset button reachable via Tab, activated with Space, and moves focus back to
        // the parameter's field before Reset disappears (UINV12).
        select(&fx, &[ItemId::Part(r1)], cx);
        let res_field = field(&h, FieldSlot::Param("resistance".into()), cx);
        type_and(&res_field, "4.7k", "enter", cx);
        assert_eq!(resistance(&fx, r1, cx).0, "4.7k");
        // Focus is in resistance field; one Tab lands on its Reset button.
        keys(cx, "tab");
        assert!(cx.update(|window, cx| {
            insp.read(cx).panel.as_ref().unwrap().params[0]
                .reset_focus
                .is_focused(window)
        }));
        keys(cx, "space");
        assert_eq!(resistance(&fx, r1, cx).0, "10k");
        assert!(
            cx.update(|window, cx| res_field.read(cx).focus_handle(cx).is_focused(window)),
            "resetting via keyboard moves focus to the parameter's field before Reset disappears"
        );

        // 3. Bool switch and Enum pills reachable via Tab and activated with Space/Enter;
        // their Reset buttons also transfer focus back to the switch / default enum pill.
        select(&fx, &[ItemId::Part(custom)], cx);
        let designator = field(&h, FieldSlot::Designator, cx);
        cx.update(|window, cx| {
            let handle = designator.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        // Tab: Designator -> Value -> Bool switch.
        keys(cx, "tab tab");
        keys(cx, "space");
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).resolved_param(custom, "enabled").cloned()),
            Some(ParamValue::Bool(true))
        );
        // Tab to Bool Reset -> Space resets Bool and moves focus back to Bool switch.
        keys(cx, "tab");
        keys(cx, "space");
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).resolved_param(custom, "enabled").cloned()),
            Some(ParamValue::Bool(false))
        );
        assert!(
            cx.update(|window, cx| {
                match &insp.read(cx).panel.as_ref().unwrap().params[0].control {
                    ParamControl::Bool { focus, .. } => focus.is_focused(window),
                    _ => false,
                }
            }),
            "Bool reset transfers focus back to the Bool switch"
        );
        // Tab from Bool switch -> first Enum pill ("dc") -> second Enum pill ("ac").
        keys(cx, "tab tab");
        keys(cx, "enter");
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).resolved_param(custom, "mode").cloned()),
            Some(ParamValue::Enum("ac".into()))
        );
        // Tab to Enum Reset -> Space resets Enum to "dc" and focuses the "dc" pill.
        keys(cx, "tab");
        keys(cx, "space");
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).resolved_param(custom, "mode").cloned()),
            Some(ParamValue::Enum("dc".into()))
        );
        assert!(
            cx.update(|window, cx| {
                match &insp.read(cx).panel.as_ref().unwrap().params[1].control {
                    ParamControl::Enum { variants, .. } => variants[0].1.is_focused(window),
                    _ => false,
                }
            }),
            "Enum reset transfers focus to the default selected pill"
        );
    }

    /// Closing a tab that the Toolbox inspected releases its document handle even while the
    /// Toolbox is closed, without rendering the closed inspector (UB5).
    #[gpui::test]
    fn closing_tab_while_toolbox_closed_releases_document_handle(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx_a = fixture(&h, cx);
        let r1 = place(
            &fx_a,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        open_toolbox(&h, cx);
        select(&fx_a, &[ItemId::Part(r1)], cx);
        let inspector = inspector(&h, cx);
        assert_eq!(
            cx.update(|_, cx| inspector.read(cx).document_id()),
            Some(fx_a.document.entity_id())
        );

        // Open a second tab so closing Tab A stays in the workspace, then re-activate Tab A.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| ws.new_document(window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.activate(0, window, cx)));
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| inspector.read(cx).document_id()),
            Some(fx_a.document.entity_id())
        );

        // Close the Toolbox, then force-close Tab A (which was modified by placing R1).
        cx.update(|_, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.toggle_panel(Panel::Toolbox, cx));
        });
        cx.run_until_parked();
        let renders_closed = cx.update(|_, cx| inspector.read(cx).render_count());
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.force_close_document(&fx_a.document, window, cx)
            });
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).documents().len()),
            1,
            "Tab A was removed"
        );

        cx.update(|_, cx| {
            let insp = inspector.read(cx);
            assert_eq!(
                insp.document_id(),
                None,
                "closed document must be released even while Toolbox is closed"
            );
            assert!(
                insp.panel.is_none(),
                "panel holding the closed document must also be released"
            );
            assert_eq!(
                insp.render_count(),
                renders_closed,
                "UB5: releasing a closed document does not render a closed Toolbox"
            );
        });
    }

    /// UINV7: a valid uncommitted inspector draft on a saved sheet counts as unsaved for
    /// close and quit checks. Cancel leaves the document and draft untouched; Save commits
    /// the draft before writing to disk; Don't Save discards without mutating the document.
    #[gpui::test]
    fn unsaved_changes_check_includes_pending_draft_for_close_and_quit(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        let dir = std::env::temp_dir().join(format!(
            "omnia-inspector-uinv7-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("saved.omnia");
        let initial_bytes =
            cx.update(|_, cx| crate::files::serialize_doc(fx.doc.read(cx)).unwrap().0);
        std::fs::write(&path, &initial_bytes).unwrap();
        cx.update(|_, cx| {
            fx.document.update(cx, |doc, cx| {
                doc.set_path(path.clone(), cx);
                doc.mark_saved(cx);
            });
        });
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| fx.document.read(cx).is_modified(cx)));

        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        let res_field = field(&h, FieldSlot::Param("resistance".into()), cx);

        // An invalid draft does not mark a clean saved sheet dirty.
        type_draft(&res_field, "not-a-number", cx);
        assert!(
            cx.update(|_, cx| h.workspace.read(cx).dirty_documents(cx).is_empty()),
            "invalid draft must not mark clean doc dirty"
        );

        // A valid uncommitted draft marks the clean saved sheet dirty for close and quit.
        type_draft(&res_field, "4.7k", cx);
        assert!(!cx.update(|_, cx| fx.document.read(cx).is_modified(cx)));
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).dirty_documents(cx).len()),
            1,
            "pending valid draft included in dirty_documents"
        );

        // 1. Close -> Cancel leaves the document untouched and preserves the draft.
        let rev = revision(&fx, cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.close_tab(0, window, cx)));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("dialog-unsaved-cancel").is_some(),
            "Ctrl+W prompts on pending valid draft"
        );
        click_on(cx, "dialog-unsaved-cancel");
        assert_eq!(revision(&fx, cx), rev, "Cancel must not mutate Doc");
        assert!(!cx.update(|_, cx| fx.document.read(cx).is_modified(cx)));
        assert_eq!(text(&res_field, cx), "4.7k", "Cancel keeps the draft");
        assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 1);

        // 2. Close -> Save commits the valid draft before writing to disk and closes the tab.
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.close_tab(0, window, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-unsaved-save").is_some());
        click_on(cx, "dialog-unsaved-save");
        for _ in 0..80 {
            cx.run_until_parked();
            if cx.update(|_, cx| h.workspace.read(cx).documents().is_empty()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            cx.update(|_, cx| h.workspace.read(cx).documents().is_empty()),
            "tab closed after saving pending draft"
        );
        let saved_text = std::fs::read_to_string(&path).unwrap();
        assert!(
            saved_text.contains("4.7k"),
            "saved file must contain the flushed draft: {saved_text}"
        );

        // 3. Close -> Don't Save discards the draft without mutating Doc or writing to disk.
        let doc2 = cx
            .update(|window, cx| h.workspace.update(cx, |ws, cx| ws.new_document(window, cx)))
            .expect("second tab opens");
        cx.run_until_parked();
        let fx2 = Fx {
            document: doc2.clone(),
            doc: cx.update(|_, cx| doc2.read(cx).doc().clone()),
            overlay: cx.update(|_, cx| doc2.read(cx).canvas().read(cx).overlay().unwrap()),
        };
        let r2 = place(
            &fx2,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        let path2 = dir.join("saved2.omnia");
        let bytes2 = cx.update(|_, cx| crate::files::serialize_doc(fx2.doc.read(cx)).unwrap().0);
        std::fs::write(&path2, &bytes2).unwrap();
        cx.update(|_, cx| {
            fx2.document.update(cx, |doc, cx| {
                doc.set_path(path2.clone(), cx);
                doc.mark_saved(cx);
            });
        });
        cx.run_until_parked();
        select(&fx2, &[ItemId::Part(r2)], cx);
        let res_field2 = field(&h, FieldSlot::Param("resistance".into()), cx);
        type_draft(&res_field2, "3.3k", cx);
        let rev2 = revision(&fx2, cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.close_tab(0, window, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-unsaved-dont-save").is_some());
        click_on(cx, "dialog-unsaved-dont-save");
        assert!(cx.update(|_, cx| h.workspace.read(cx).documents().is_empty()));
        assert_eq!(revision(&fx2, cx), rev2, "Don't Save must not mutate Doc");
        assert_eq!(resistance(&fx2, r2, cx).0, "10k");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A multiline Text parameter displayed in a single-line TextField must not be treated as
    /// a user draft or saved as an override when switching parts without editing the field.
    #[gpui::test]
    fn multiline_text_param_is_not_overridden_without_user_edit(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let custom = place(&fx, "omnia:resistor", Pt { x: 0, y: 0 }, "K1", None, cx);
        let other = place(
            &fx,
            "omnia:resistor",
            Pt { x: 6 * G, y: 0 },
            "R2",
            Some("10k"),
            cx,
        );
        cx.update(|_, cx| {
            let mut def = (*Catalog::builtin().to_embedded("omnia:resistor").unwrap()).clone();
            def.source_id = "test:multiline-text".into();
            def.name = "NotePart".into();
            def.primary_param = None;
            def.sim = EmbeddedSimBinding::None;
            def.params = vec![omnia_doc::EmbeddedParamSpec {
                name: "note".into(),
                label: "Note".into(),
                kind: ParamKind::Text,
                default: ParamValue::Text("line 1\nline 2".into()),
                optional: false,
            }];
            fx.doc.update(cx, |doc, cx| {
                doc.apply(Command::SetPartDef {
                    part: custom,
                    to: Arc::new(def),
                })
                .expect("custom def applies");
                cx.notify();
            });
        });
        cx.run_until_parked();
        open_toolbox(&h, cx);

        select(&fx, &[ItemId::Part(custom)], cx);
        let note_field = field(&h, FieldSlot::Param("note".into()), cx);
        assert_eq!(text(&note_field, cx), "line 1 line 2");
        let rev = revision(&fx, cx);

        // Switching parts without editing must not flush display-sanitized text as an override.
        select(&fx, &[ItemId::Part(other)], cx);
        assert_eq!(
            revision(&fx, cx),
            rev,
            "untouched multiline field must not mutate Doc"
        );
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).resolved_param(custom, "note").cloned()),
            Some(ParamValue::Text("line 1\nline 2".into()))
        );
        assert!(cx.update(|_, cx| {
            !fx.doc
                .read(cx)
                .part_params(custom)
                .unwrap()
                .contains_key("note")
        }));

        // An actual edit still commits normally.
        select(&fx, &[ItemId::Part(custom)], cx);
        let note_field = field(&h, FieldSlot::Param("note".into()), cx);
        type_draft(&note_field, "edited note", cx);
        select(&fx, &[ItemId::Part(other)], cx);
        assert_eq!(revision(&fx, cx), rev + 1);
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).resolved_param(custom, "note").cloned()),
            Some(ParamValue::Text("edited note".into()))
        );
    }

    /// The unit suffix sits in its own cell beside the numeric TextField so long values and
    /// the caret never overlap the unit label.
    #[gpui::test]
    fn unit_label_sits_outside_the_numeric_input_bounds(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        let input = bounds(cx, "inspector-param-resistance-input");
        let unit = bounds(cx, "inspector-param-resistance-unit");
        assert!(
            input.right() <= unit.left(),
            "input right ({:?}) must not overlap unit left ({:?})",
            input.right(),
            unit.left()
        );
    }

    /// Flushing a padded draft (e.g. `" R2 "` during Save) updates both the widget text and
    /// its baseline to canonical `"R2"` so the draft is consumed and not re-flagged as unsaved.
    #[gpui::test]
    fn flush_consumes_padded_draft_into_canonical_widget_text(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(
            &fx,
            "omnia:resistor",
            Pt { x: 0, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        let des_field = field(&h, FieldSlot::Designator, cx);
        type_draft(&des_field, " R2 ", cx);
        let insp = inspector(&h, cx);
        assert!(cx.update(|_, cx| {
            insp.read(cx)
                .has_pending_valid_draft(fx.document.entity_id(), cx)
        }));

        cx.update(|window, cx| {
            insp.update(cx, |insp, cx| {
                insp.flush_valid_drafts_for(fx.document.entity_id(), Some(window), cx);
            });
        });
        cx.run_until_parked();

        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).part(r1).unwrap().designator.to_string()),
            "R2"
        );
        assert_eq!(
            text(&des_field, cx),
            "R2",
            "widget text normalized to canonical text"
        );
        assert!(
            !cx.update(|_, cx| insp
                .read(cx)
                .has_pending_valid_draft(fx.document.entity_id(), cx)),
            "flushed draft is consumed"
        );
    }

    /// Undoing a model change while Designator holds an unsubmitted draft preserves both the
    /// draft and its keyboard focus across the panel rebuild, updating the Esc baseline.
    #[gpui::test]
    fn undo_of_model_switch_preserves_pending_designator_draft(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let u1 = place(&fx, "omnia:opamp-gp", Pt { x: 0, y: 0 }, "U1", None, cx);
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(u1)], cx);

        click_on(cx, "inspector-variant-omnia:opamp-jfet");
        assert_eq!(
            cx.update(|_, cx| {
                let doc = fx.doc.read(cx);
                doc.part_def(doc.part_def_id(u1).unwrap())
                    .unwrap()
                    .source_id
                    .to_string()
            }),
            "omnia:opamp-jfet"
        );

        let des_field = field(&h, FieldSlot::Designator, cx);
        type_draft(&des_field, "U7", cx);

        // Undo reverts the model switch while Designator still holds the unsubmitted "U7".
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();

        assert_eq!(
            cx.update(|_, cx| {
                let doc = fx.doc.read(cx);
                doc.part_def(doc.part_def_id(u1).unwrap())
                    .unwrap()
                    .source_id
                    .to_string()
            }),
            "omnia:opamp-gp"
        );
        let rebuilt_des = field(&h, FieldSlot::Designator, cx);
        assert_eq!(
            text(&rebuilt_des, cx),
            "U7",
            "pending Designator draft survives Undo model rebuild"
        );
        assert!(
            cx.update(|window, cx| rebuilt_des.read(cx).focus_handle(cx).is_focused(window)),
            "keyboard focus stays in Designator across rebuild"
        );
        keys(cx, "escape");
        assert_eq!(text(&rebuilt_des, cx), "U1");
    }

    /// `focus_primary` (double-click on a regular part) focuses Bool switches and selected
    /// Enum pills when they are the primary or first parameter (`ui-plan.md`).
    #[gpui::test]
    fn focus_primary_focuses_bool_and_enum_parameters(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let bool_part = place(&fx, "omnia:resistor", Pt { x: 0, y: 0 }, "K1", None, cx);
        let enum_part = place(&fx, "omnia:resistor", Pt { x: 6 * G, y: 0 }, "K2", None, cx);
        cx.update(|_, cx| {
            let base = (*Catalog::builtin().to_embedded("omnia:resistor").unwrap()).clone();
            let mut def_bool = base.clone();
            def_bool.source_id = "test:bool-primary".into();
            def_bool.name = "BoolPart".into();
            def_bool.sim = EmbeddedSimBinding::None;
            def_bool.primary_param = Some("enabled".into());
            def_bool.params = vec![omnia_doc::EmbeddedParamSpec {
                name: "enabled".into(),
                label: "Enabled".into(),
                kind: ParamKind::Bool,
                default: ParamValue::Bool(false),
                optional: false,
            }];
            let mut def_enum = base;
            def_enum.source_id = "test:enum-primary".into();
            def_enum.name = "EnumPart".into();
            def_enum.sim = EmbeddedSimBinding::None;
            def_enum.primary_param = Some("mode".into());
            def_enum.params = vec![omnia_doc::EmbeddedParamSpec {
                name: "mode".into(),
                label: "Mode".into(),
                kind: ParamKind::Enum(vec!["dc".into(), "ac".into()]),
                default: ParamValue::Enum("ac".into()),
                optional: false,
            }];
            fx.doc.update(cx, |doc, cx| {
                doc.apply(Command::SetPartDef {
                    part: bool_part,
                    to: Arc::new(def_bool),
                })
                .unwrap();
                doc.apply(Command::SetPartDef {
                    part: enum_part,
                    to: Arc::new(def_enum),
                })
                .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        open_toolbox(&h, cx);
        let insp = inspector(&h, cx);

        select(&fx, &[ItemId::Part(bool_part)], cx);
        cx.update(|window, cx| {
            insp.update(cx, |insp, cx| insp.focus_primary(bool_part, window, cx));
        });
        cx.run_until_parked();
        assert!(
            cx.update(|window, cx| {
                match &insp.read(cx).panel.as_ref().unwrap().params[0].control {
                    ParamControl::Bool { focus, .. } => focus.is_focused(window),
                    _ => false,
                }
            }),
            "Bool primary parameter gets focus"
        );

        select(&fx, &[ItemId::Part(enum_part)], cx);
        cx.update(|window, cx| {
            insp.update(cx, |insp, cx| insp.focus_primary(enum_part, window, cx));
        });
        cx.run_until_parked();
        assert!(
            cx.update(|window, cx| {
                match &insp.read(cx).panel.as_ref().unwrap().params[0].control {
                    ParamControl::Enum { variants, .. } => variants[1].1.is_focused(window),
                    _ => false,
                }
            }),
            "selected Enum pill ('ac') gets focus"
        );
    }

    /// Typing a valid draft in the inspector and then pressing and holding on a part on the
    /// sheet flushes the draft before the drag starts so the deferred blur callback cannot
    /// cancel the new drag.
    #[gpui::test]
    fn dragging_part_after_valid_draft_commits_draft_and_completes_drag(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place(&fx, "omnia:resistor", Pt::ZERO, "R1", Some("10k"), cx);
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        let res_field = field(&h, FieldSlot::Param("resistance".into()), cx);
        type_draft(&res_field, "4.7k", cx);
        assert_eq!(resistance(&fx, r1, cx).0, "10k");

        let start_screen = cx.update(|_, cx| h.canvas.read(cx).camera().world_to_pixels(Pt::ZERO));
        let dest_pt = Pt { x: 0, y: -4 * G };
        let dest_screen = cx.update(|_, cx| h.canvas.read(cx).camera().world_to_pixels(dest_pt));

        // Press R1 and hold through a full draw so GPUI delivers the field's blur callback
        // before mouse-move arrives.
        cx.simulate_mouse_move(start_screen, None, Modifiers::none());
        cx.simulate_event(MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: start_screen,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        cx.run_until_parked();
        assert_eq!(
            resistance(&fx, r1, cx),
            ("4.7k".into(), "4.7k".into()),
            "valid draft committed before drag started"
        );
        assert!(
            cx.update(|_, cx| fx.overlay.read(cx).has_active_gesture()),
            "blur did not cancel the new drag"
        );

        cx.simulate_mouse_move(dest_screen, gpui::MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(dest_screen, gpui::MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).part(r1).unwrap().at),
            dest_pt,
            "R1 completed its drag to dest_pt"
        );
    }

    #[gpui::test]
    fn source_inspector_shows_active_waveform_controls_and_collapses_advanced(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let v1 = place(&fx, "omnia:vsource-dc", Pt::ZERO, "X1", Some("5"), cx);
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(v1)], cx);

        // 1. With DC active: Designator, Waveform, and DC voltage appear in order at the top.
        let desig_b = bounds(cx, "inspector-designator");
        let wave_b = bounds(cx, "inspector-enum-waveform-dc");
        let dc_b = bounds(cx, "inspector-param-dc");
        assert!(
            desig_b.top() < wave_b.top() && wave_b.top() < dc_b.top(),
            "expected Designator < Waveform < DC voltage, got {desig_b:?}, {wave_b:?}, {dc_b:?}"
        );

        // Sine, Pulse, and collapsed Advanced (AC mag/phase) controls are hidden by default.
        for hidden in [
            "inspector-param-ampl",
            "inspector-param-freq",
            "inspector-param-offset",
            "inspector-param-delay",
            "inspector-param-v1",
            "inspector-param-v2",
            "inspector-param-width",
            "inspector-param-period",
            "inspector-param-ac_mag",
            "inspector-param-ac_phase",
            "inspector-advanced-section",
        ] {
            assert!(
                cx.debug_bounds(hidden).is_none(),
                "{hidden} must be hidden when DC waveform is active and Advanced is collapsed"
            );
        }
        assert!(
            cx.debug_bounds("inspector-advanced-toggle").is_some(),
            "Advanced toggle must be visible"
        );

        // 2. Expanding Advanced reveals AC magnitude and AC phase (still no sine/pulse fields).
        click_on(cx, "inspector-advanced-toggle");
        assert!(cx.debug_bounds("inspector-advanced-section").is_some());
        assert!(cx.debug_bounds("inspector-param-ac_mag").is_some());
        assert!(cx.debug_bounds("inspector-param-ac_phase").is_some());
        assert!(cx.debug_bounds("inspector-param-ampl").is_none());
        assert!(cx.debug_bounds("inspector-param-v1").is_none());

        // Collapsing Advanced hides AC magnitude and AC phase again.
        click_on(cx, "inspector-advanced-toggle");
        assert!(cx.debug_bounds("inspector-param-ac_mag").is_none());

        // 3. Switching Waveform to `sin` reveals sine fields and hides pulse fields.
        click_on(cx, "inspector-enum-waveform-sin");
        assert!(cx.debug_bounds("inspector-param-ampl").is_some());
        assert!(cx.debug_bounds("inspector-param-freq").is_some());
        assert!(cx.debug_bounds("inspector-param-offset").is_some());
        assert!(cx.debug_bounds("inspector-param-delay").is_some());
        assert!(cx.debug_bounds("inspector-param-v1").is_none());
        assert!(cx.debug_bounds("inspector-param-dc").is_none());

        // 4. Switching Waveform to `pulse` reveals pulse fields and hides sine fields.
        click_on(cx, "inspector-enum-waveform-pulse");
        assert!(cx.debug_bounds("inspector-param-v1").is_some());
        assert!(cx.debug_bounds("inspector-param-v2").is_some());
        assert!(cx.debug_bounds("inspector-param-width").is_some());
        assert!(cx.debug_bounds("inspector-param-period").is_some());
        assert!(cx.debug_bounds("inspector-param-rise").is_some());
        assert!(cx.debug_bounds("inspector-param-fall").is_some());
        assert!(cx.debug_bounds("inspector-param-ampl").is_none());

        // 5. Switching back to `dc` restores the clean DC view.
        click_on(cx, "inspector-enum-waveform-dc");
        assert!(cx.debug_bounds("inspector-param-dc").is_some());
        assert!(cx.debug_bounds("inspector-param-v1").is_none());
        assert!(cx.debug_bounds("inspector-param-ampl").is_none());
    }

    /// Whether the focused control is the currently selected pill of the `waveform` enum.
    fn waveform_pill_focused(insp: &Entity<PartInspector>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            let panel = insp.read(cx).panel.as_ref().unwrap();
            panel.params.iter().any(|row| match &row.control {
                ParamControl::Enum { variants, current } if row.name.as_ref() == "waveform" => {
                    variants
                        .iter()
                        .any(|(name, focus)| name == current && focus.is_focused(window))
                }
                _ => false,
            })
        })
    }

    fn param_focused(insp: &Entity<PartInspector>, name: &str, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            let panel = insp.read(cx).panel.as_ref().unwrap();
            panel.params.iter().any(|row| match &row.control {
                ParamControl::Field(state) if row.name.as_ref() == name => {
                    state.field.read(cx).focus_handle(cx).is_focused(window)
                }
                _ => false,
            })
        })
    }

    fn activate(insp: &Entity<PartInspector>, part: PartId, cx: &mut VisualTestContext) {
        cx.update(|window, cx| insp.update(cx, |insp, cx| insp.focus_primary(part, window, cx)));
        cx.run_until_parked();
    }

    /// `UD12`: a double-click always focuses a rendered control. A primary parameter inside the
    /// collapsed `Advanced` group expands it; a primary the active waveform hides falls back to
    /// the first visible control.
    #[gpui::test]
    fn source_focus_primary_lands_on_a_rendered_control(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let dc = place(&fx, "omnia:vsource-dc", Pt::ZERO, "X1", Some("5"), cx);
        let pulse = place(
            &fx,
            "omnia:vsource-pulse",
            Pt { x: 8 * G, y: 0 },
            "X2",
            None,
            cx,
        );
        let ac = place(
            &fx,
            "omnia:vsource-ac",
            Pt { x: 16 * G, y: 0 },
            "X3",
            None,
            cx,
        );
        open_toolbox(&h, cx);
        let insp = inspector(&h, cx);

        // Primary `dc` moves into the collapsed Advanced group under `sin`: expand and focus it.
        select(&fx, &[ItemId::Part(dc)], cx);
        click_on(cx, "inspector-enum-waveform-sin");
        assert!(cx.debug_bounds("inspector-param-dc").is_none());
        activate(&insp, dc, cx);
        assert!(cx.debug_bounds("inspector-advanced-section").is_some());
        assert!(cx.debug_bounds("inspector-param-dc").is_some());
        assert!(
            param_focused(&insp, "dc", cx),
            "dc focused after expanding Advanced"
        );

        // Primary `v2` is not rendered under `dc`: fall back to the first visible control.
        select(&fx, &[ItemId::Part(pulse)], cx);
        click_on(cx, "inspector-enum-waveform-dc");
        assert!(cx.debug_bounds("inspector-param-v2").is_none());
        activate(&insp, pulse, cx);
        assert!(!param_focused(&insp, "v2", cx));
        assert!(
            waveform_pill_focused(&insp, cx),
            "waveform pill is the first visible control"
        );

        // Same for `ampl` on the AC source.
        select(&fx, &[ItemId::Part(ac)], cx);
        click_on(cx, "inspector-enum-waveform-dc");
        assert!(cx.debug_bounds("inspector-param-ampl").is_none());
        activate(&insp, ac, cx);
        assert!(waveform_pill_focused(&insp, cx));
    }

    /// `UD12`: AC magnitude and phase render outside `Advanced` while the effective `ac_mag`
    /// is non-zero, by default or by override, and fold back when it is zero.
    #[gpui::test]
    fn source_ac_stimulus_is_visible_when_ac_mag_is_non_zero(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let ac = place(&fx, "omnia:vsource-ac", Pt::ZERO, "X1", None, cx);
        let dc = place(
            &fx,
            "omnia:vsource-dc",
            Pt { x: 8 * G, y: 0 },
            "X2",
            Some("5"),
            cx,
        );
        open_toolbox(&h, cx);

        // Default `ac_mag = 1`: visible without expanding, and Advanced holds only `dc`.
        select(&fx, &[ItemId::Part(ac)], cx);
        assert!(cx.debug_bounds("inspector-param-ac_mag").is_some());
        assert!(cx.debug_bounds("inspector-param-ac_phase").is_some());
        assert!(cx.debug_bounds("inspector-advanced-section").is_none());
        assert!(cx.debug_bounds("inspector-param-dc").is_none());

        // `vsource-dc` defaults to `ac_mag = 0`: collapsed. Overriding it promotes the pair.
        select(&fx, &[ItemId::Part(dc)], cx);
        assert!(cx.debug_bounds("inspector-param-ac_mag").is_none());
        click_on(cx, "inspector-advanced-toggle");
        let mag = field(&h, FieldSlot::Param("ac_mag".into()), cx);
        type_and(&mag, "2", "enter", cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("inspector-param-ac_mag").is_some());
        assert!(cx.debug_bounds("inspector-param-ac_phase").is_some());
        assert!(
            cx.debug_bounds("inspector-advanced-toggle").is_none(),
            "nothing left to hide for the dc waveform"
        );

        // Resetting to zero folds the pair back into Advanced.
        let zero = field(&h, FieldSlot::Param("ac_mag".into()), cx);
        type_and(&zero, "0", "enter", cx);
        cx.run_until_parked();
        // Advanced is still open from the first step, so the pair now sits inside it.
        assert!(cx.debug_bounds("inspector-advanced-section").is_some());
        click_on(cx, "inspector-advanced-toggle");
        assert!(cx.debug_bounds("inspector-param-ac_mag").is_none());
        assert!(cx.debug_bounds("inspector-param-ac_phase").is_none());
    }

    /// `UD12`: switching the waveform discards a pending invalid edit in a field it hides, so no
    /// error lingers out of sight; the field returns with the document's value.
    #[gpui::test]
    fn source_waveform_switch_discards_hidden_invalid_edit(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let v = place(&fx, "omnia:vsource-dc", Pt::ZERO, "X1", Some("5"), cx);
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Part(v)], cx);
        let insp = inspector(&h, cx);
        click_on(cx, "inspector-enum-waveform-sin");

        let freq_slot = FieldSlot::Param("freq".into());
        let freq = field(&h, freq_slot.clone(), cx);
        let before = text(&freq, cx);
        type_and(&freq, "not a number", "enter", cx);
        cx.run_until_parked();
        assert!(cx.update(|_, cx| insp.read(cx).error(&freq_slot).is_some()));

        click_on(cx, "inspector-enum-waveform-dc");
        assert!(cx.debug_bounds("inspector-param-freq").is_none());
        assert!(
            cx.update(|_, cx| insp.read(cx).error(&freq_slot).is_none()),
            "the hidden field's error is cleared"
        );
        assert_eq!(
            text(&freq, cx),
            before,
            "the hidden field shows the document value"
        );

        click_on(cx, "inspector-enum-waveform-sin");
        assert!(cx.debug_bounds("inspector-param-freq").is_some());
        assert_eq!(text(&freq, cx), before);
        assert!(cx.update(|_, cx| insp.read(cx).error(&freq_slot).is_none()));
    }

    #[gpui::test]
    fn global_label_inspector_edits_name_kind_shape_and_direction(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let label_id = cx.update(|_, cx| {
            fx.doc.update(cx, |doc, cx| {
                let change = doc
                    .apply(Command::AddGlobalLabel {
                        at: Pt { x: 4 * G, y: 2 * G },
                        text: "BUS_A".into(),
                        shape: GlobalLabelShape::Input,
                        orient: Orient::IDENTITY,
                    })
                    .expect("global label places");
                cx.notify();
                match change.added.as_slice() {
                    [ItemId::Label(id)] => *id,
                    other => panic!("expected one label, got {other:?}"),
                }
            })
        });
        open_toolbox(&h, cx);
        select(&fx, &[ItemId::Label(label_id)], cx);

        let insp = inspector(&h, cx);
        assert_eq!(
            cx.update(|_, cx| insp.read(cx).mode()),
            InspectorMode::Label(label_id)
        );
        assert!(cx.debug_bounds("inspector-label-kind-global").is_some());
        assert!(cx.debug_bounds("inspector-global-shape-input").is_some());
        assert!(cx.debug_bounds("inspector-global-orient-left").is_some());

        // Rename through the Net name field.
        let name_field = cx.update(|_, cx| {
            insp.read(cx)
                .label_panel
                .as_ref()
                .expect("label panel active")
                .name
                .field
                .clone()
        });
        assert_eq!(text(&name_field, cx), "BUS_A");
        type_and(&name_field, "BUS_B", "enter", cx);
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).label(label_id).unwrap().text.to_string()),
            "BUS_B"
        );

        // Change shape to Tri-State, direction to Left, and scale via preset + custom input.
        click_on(cx, "inspector-global-shape-tri-state");
        click_on(cx, "inspector-global-orient-left");
        let scale_field = cx.update(|_, cx| {
            insp.read(cx)
                .label_panel
                .as_ref()
                .expect("label panel active")
                .scale
                .field
                .clone()
        });
        // Focus the Scale field so `revealed_on_focus` scrolls the Scale row into the viewport.
        cx.update(|window, cx| {
            let handle = scale_field.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("inspector-global-scale-150").is_some());
        click_on(cx, "inspector-global-scale-150");
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).label_kind(label_id)),
            Some(LabelKind::Global {
                shape: GlobalLabelShape::TriState,
                orient: Orient::ROT_180,
                scale: GlobalLabelScale::from_percent(150).unwrap(),
            })
        );
        assert_eq!(text(&scale_field, cx), "150%");

        // Custom multiplier input normalizes to percentage and persists.
        type_and(&scale_field, "0.75x", "enter", cx);
        cx.run_until_parked();
        assert_eq!(text(&scale_field, cx), "75%");
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).label_kind(label_id)),
            Some(LabelKind::Global {
                shape: GlobalLabelShape::TriState,
                orient: Orient::ROT_180,
                scale: GlobalLabelScale::from_percent(75).unwrap(),
            })
        );

        // Out-of-range scale shows an inline error and leaves the document unchanged.
        type_and(&scale_field, "300%", "enter", cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("inspector-global-scale-error").is_some());
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).label_kind(label_id)),
            Some(LabelKind::Global {
                shape: GlobalLabelShape::TriState,
                orient: Orient::ROT_180,
                scale: GlobalLabelScale::from_percent(75).unwrap(),
            })
        );
        // Escape reverts the invalid draft.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(text(&scale_field, cx), "75%");
        assert!(cx.debug_bounds("inspector-global-scale-error").is_none());

        // Typing a valid Scale draft without pressing Enter, then clicking Shape or Direction,
        // commits the Scale draft atomically instead of discarding it.
        type_draft(&scale_field, "135%", cx);
        click_on(cx, "inspector-global-shape-output");
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).label_kind(label_id)),
            Some(LabelKind::Global {
                shape: GlobalLabelShape::Output,
                orient: Orient::ROT_180,
                scale: GlobalLabelScale::from_percent(135).unwrap(),
            })
        );
        assert_eq!(text(&scale_field, cx), "135%");
        // Restore Tri-State + 75% before testing Global -> Local focus handoff.
        click_on(cx, "inspector-global-shape-tri-state");
        type_and(&scale_field, "75%", "enter", cx);
        cx.run_until_parked();

        // UD22 Hidden focus / UINV12: clicking Local while Scale holds keyboard focus must not
        // leave focus on the unmounted Scale field; focus hands off to the sheet.
        cx.update(|window, cx| {
            let handle = scale_field.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.run_until_parked();
        assert!(
            cx.update(|window, cx| { scale_field.read(cx).focus_handle(cx).is_focused(window) })
        );
        click_on(cx, "inspector-label-kind-local");
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).label_kind(label_id)),
            Some(LabelKind::Local)
        );
        assert!(cx.debug_bounds("inspector-global-shape-input").is_none());
        assert!(cx.debug_bounds("inspector-global-orient-left").is_none());
        assert!(cx.debug_bounds("inspector-global-scale-150").is_none());
        assert!(
            cx.update(|window, cx| {
                !scale_field.read(cx).focus_handle(cx).is_focused(window)
                    && !insp.read(cx).holds_focus(window, cx)
            }),
            "UD22/UINV12: Global -> Local while Scale was focused must hand off focus to sheet"
        );

        // Undo restores the Global Tri-State Left 75% label and its inspector controls.
        cx.update(|_, cx| {
            fx.doc.update(cx, |doc, cx| {
                doc.undo().expect("undo SetLabelKind");
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).label_kind(label_id)),
            Some(LabelKind::Global {
                shape: GlobalLabelShape::TriState,
                orient: Orient::ROT_180,
                scale: GlobalLabelScale::from_percent(75).unwrap(),
            })
        );
        assert!(
            cx.debug_bounds("inspector-global-shape-tri-state")
                .is_some()
        );
        assert!(cx.debug_bounds("inspector-global-scale-75").is_some());
        assert_eq!(text(&scale_field, cx), "75%");
    }

    /// `UINV7`: unsubmitted label-name drafts in `InspectorMode::Label` report as pending valid
    /// drafts, flush cleanly on Save/Close (`flush_valid_drafts_for`), and commit before
    /// selection change (label->label, label->part), selection clear, and tab switch.
    #[gpui::test]
    fn label_valid_drafts_commit_on_selection_change_clear_save_and_tab_switch(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let fx_a = fixture(&h, cx);
        let add_global = |fx: &Fx, at: Pt, name: &str, cx: &mut VisualTestContext| -> LabelId {
            cx.update(|_, cx| {
                fx.doc.update(cx, |doc, cx| {
                    let change = doc
                        .apply(Command::AddGlobalLabel {
                            at,
                            text: Arc::from(name),
                            shape: GlobalLabelShape::Input,
                            orient: Orient::IDENTITY,
                        })
                        .expect("global label places");
                    cx.notify();
                    match change.added.as_slice() {
                        [ItemId::Label(id)] => *id,
                        other => panic!("expected one label, got {other:?}"),
                    }
                })
            })
        };
        let label_text = |fx: &Fx, id: LabelId, cx: &mut VisualTestContext| -> String {
            cx.update(|_, cx| fx.doc.read(cx).label(id).unwrap().text.to_string())
        };
        let l1_a = add_global(&fx_a, Pt { x: 0, y: 0 }, "AAA", cx);
        let l2_a = add_global(&fx_a, Pt { x: 4 * G, y: 0 }, "BBB", cx);
        let r1_a = place(
            &fx_a,
            "omnia:resistor",
            Pt { x: 8 * G, y: 0 },
            "R1",
            Some("10k"),
            cx,
        );
        open_toolbox(&h, cx);
        let insp = inspector(&h, cx);

        let name_field = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                insp.read(cx)
                    .label_panel
                    .as_ref()
                    .expect("label panel active")
                    .name
                    .field
                    .clone()
            })
        };

        // 1. Pending valid draft detection & Save/Close flush path (including trim normalization).
        select(&fx_a, &[ItemId::Label(l1_a)], cx);
        let f = name_field(cx);
        type_draft(&f, "  RENAMED  ", cx);
        assert!(
            cx.update(|_, cx| insp
                .read(cx)
                .has_pending_valid_draft(fx_a.document.entity_id(), cx)),
            "valid label draft must report pending for UINV7 save/close"
        );
        assert_eq!(label_text(&fx_a, l1_a, cx), "AAA", "not committed yet");
        cx.update(|window, cx| {
            insp.update(cx, |insp, cx| {
                insp.flush_valid_drafts_for(fx_a.document.entity_id(), Some(window), cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(label_text(&fx_a, l1_a, cx), "RENAMED");
        assert_eq!(text(&f, cx), "RENAMED");
        assert!(!cx.update(|_, cx| {
            insp.read(cx)
                .has_pending_valid_draft(fx_a.document.entity_id(), cx)
        }));

        // 2. Whitespace-only draft is invalid: not reported as valid pending draft and discarded.
        type_draft(&f, "   ", cx);
        assert!(!cx.update(|_, cx| {
            insp.read(cx)
                .has_pending_valid_draft(fx_a.document.entity_id(), cx)
        }));
        cx.update(|window, cx| {
            insp.update(cx, |insp, cx| {
                insp.flush_and_discard_invalid_drafts(Some(window), cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(label_text(&fx_a, l1_a, cx), "RENAMED");
        assert_eq!(text(&f, cx), "RENAMED");

        // 3. Selection change (Label -> Label) commits outgoing label draft.
        type_draft(&f, "CLK_0", cx);
        select(&fx_a, &[ItemId::Label(l2_a)], cx);
        assert_eq!(label_text(&fx_a, l1_a, cx), "CLK_0");

        // 4. Selection change (Label -> Part) commits outgoing label draft.
        let f2 = name_field(cx);
        type_draft(&f2, "DATA_0", cx);
        select(&fx_a, &[ItemId::Part(r1_a)], cx);
        assert_eq!(label_text(&fx_a, l2_a, cx), "DATA_0");

        // 5. Clearing selection commits outgoing label draft.
        select(&fx_a, &[ItemId::Label(l1_a)], cx);
        let f3 = name_field(cx);
        type_draft(&f3, "CLK_1", cx);
        select(&fx_a, &[], cx);
        assert_eq!(label_text(&fx_a, l1_a, cx), "CLK_1");

        // 6. Tab switch commits outgoing tab A label draft and never mutates tab B's LabelId(0).
        let doc_b = cx
            .update(|window, cx| h.workspace.update(cx, |ws, cx| ws.new_document(window, cx)))
            .expect("second tab opens");
        cx.run_until_parked();
        let fx_b = Fx {
            document: doc_b.clone(),
            doc: cx.update(|_, cx| doc_b.read(cx).doc().clone()),
            overlay: cx.update(|_, cx| doc_b.read(cx).canvas().read(cx).overlay().unwrap()),
        };
        let l1_b = add_global(&fx_b, Pt { x: 0, y: 0 }, "TAB_B", cx);
        assert_eq!(l1_a, l1_b, "both tabs share local LabelId(0)");

        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.activate(0, window, cx)));
        cx.run_until_parked();
        select(&fx_a, &[ItemId::Label(l1_a)], cx);
        let f4 = name_field(cx);
        type_draft(&f4, "CLK_TAB_A", cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.activate(1, window, cx)));
        cx.run_until_parked();

        assert_eq!(label_text(&fx_a, l1_a, cx), "CLK_TAB_A");
        assert_eq!(label_text(&fx_b, l1_b, cx), "TAB_B");

        // 7. Pending valid scale draft reports via `has_pending_valid_draft` and flushes on Save.
        select(&fx_b, &[ItemId::Label(l1_b)], cx);
        let sf = cx.update(|_, cx| {
            insp.read(cx)
                .label_panel
                .as_ref()
                .expect("label panel active")
                .scale
                .field
                .clone()
        });
        type_draft(&sf, "1.35x", cx);
        assert!(cx.update(|_, cx| insp.read(cx).has_pending_valid_draft(doc_b.entity_id(), cx)));
        cx.update(|window, cx| {
            insp.update(cx, |i, cx| {
                i.flush_valid_drafts_for(doc_b.entity_id(), Some(window), cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| fx_b.doc.read(cx).label_kind(l1_b)),
            Some(LabelKind::Global {
                shape: GlobalLabelShape::Input,
                orient: Orient::IDENTITY,
                scale: GlobalLabelScale::from_percent(135).unwrap(),
            })
        );
        assert_eq!(text(&sf, cx), "135%");
    }
}
