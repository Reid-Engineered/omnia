//! The Toolbox dock's part inspector: designator, typed parameters, the fallback value and the
//! catalog variant of the one selected part (`ui-plan.md` Toolbox inspector, `PD6`, `PD8`).
//!
//! The inspector is its own cached view (UD4) mounted with [`super::StubPanel::set_content`].
//! `Workspace` hands it the active [`Document`] only while the Toolbox is open
//! ([`PartInspector::set_document`]); the inspector reads the document and its selection at
//! render and rebuilds its fields only when the part or its definition changes, so a new
//! revision of the same part keeps the field entities, their focus and any unsaved draft.
//!
//! Every edit is one `Doc::apply` through [`omnia_canvas::OverlayView::apply_command`], the
//! path tools commit through: undo and redo, the modified flag, autosave, ERC and simulation
//! staleness all follow from the document events it causes. Validation happens here before a
//! command is built; a value that fails shows an inline error and changes nothing, and Esc
//! restores the document's value (UB3: none of this paints the sheet).

use crate::{
    document::{DocState, Document, SelectionTarget},
    theme::{self, ThemeObserver},
    widgets::{
        Icon, TextButton,
        button::no_pointer_focus,
        text_field::{TextField, TextFieldEvent},
    },
};
use gpui::{
    App, ClickEvent, Context, Entity, EntityId, FocusHandle, Focusable, FontWeight, IntoElement,
    Render, Role, SharedString, Subscription, Window, div, prelude::*, px,
};
use omnia_doc::{
    Command, DocLineage, EmbeddedPartDef, EmbeddedSimBinding, ItemId, ParamKind, ParamValue,
    Params, PartDefId, PartId, TextField as DocTextField, parse_value,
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
    /// Several items, or one wire or label.
    Summary { count: usize },
    /// One part.
    Part(PartId),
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
    /// The document's text for this field at the last sync; a draft differs from it.
    committed: SharedString,
    error: Option<SharedString>,
    _subscriptions: [Subscription; 2],
}

enum ParamControl {
    Field(FieldState),
    Bool(bool),
    Enum {
        variants: Vec<Arc<str>>,
        current: Arc<str>,
    },
}

struct ParamRow {
    name: Arc<str>,
    label: SharedString,
    kind: ParamKind,
    unit: Option<SharedString>,
    overridden: bool,
    control: ParamControl,
}

struct Variant {
    source_id: Arc<str>,
    name: SharedString,
}

struct PartPanel {
    part: PartId,
    def_id: PartDefId,
    lineage: DocLineage,
    designator_text: SharedString,
    title: SharedString,
    binding: SharedString,
    designator: FieldState,
    value: Option<FieldState>,
    params: Vec<ParamRow>,
    primary: Option<Arc<str>>,
    /// Catalog entries for this part's symbol, by `(name, source_id)`; empty when there is
    /// only one.
    variants: Vec<Variant>,
    current_source: Arc<str>,
    variant_error: Option<SharedString>,
}

/// What a sync reads from the document, owned so no borrow outlives it.
struct PartSnapshot {
    part: PartId,
    def_id: PartDefId,
    lineage: DocLineage,
    designator: Arc<str>,
    value: Arc<str>,
    symbol: SymbolId,
    def: EmbeddedPartDef,
    params: Params,
}

enum Snapshot {
    Empty,
    Summary(usize),
    Part(Box<PartSnapshot>),
}

/// The Toolbox inspector view.
pub struct PartInspector {
    document: Option<Entity<Document>>,
    key: Option<SyncKey>,
    /// `set_document` saw a different key: rebuild at the next render.
    stale: bool,
    mode: InspectorMode,
    panel: Option<PartPanel>,
    renders: u64,
    theme_observer: ThemeObserver,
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
            renders: 0,
            theme_observer: ThemeObserver::default(),
        }
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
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

    /// Points the inspector at `document` (the active tab, or `None`). Notifies only when the
    /// document, its revision or its selection target changed since the last sync, so an
    /// unchanged state renders nothing.
    pub fn set_document(&mut self, document: Option<Entity<Document>>, cx: &mut Context<Self>) {
        let same_document = self.document.as_ref().map(Entity::entity_id)
            == document.as_ref().map(Entity::entity_id);
        if !same_document {
            self.document = document;
        }
        let key = self.current_key(cx);
        if !same_document || key != self.key {
            self.stale = true;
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
        match self.snapshot(cx) {
            Snapshot::Empty => {
                self.mode = InspectorMode::Empty;
                self.panel = None;
            }
            Snapshot::Summary(count) => {
                self.mode = InspectorMode::Summary { count };
                self.panel = None;
            }
            Snapshot::Part(snapshot) => {
                self.mode = InspectorMode::Part(snapshot.part);
                let reuse = self.panel.as_ref().is_some_and(|panel| {
                    panel.part == snapshot.part
                        && panel.def_id == snapshot.def_id
                        && panel.lineage == snapshot.lineage
                });
                if reuse {
                    self.refresh_panel(&snapshot, window, cx);
                } else {
                    self.panel = Some(self.build_panel(*snapshot, window, cx));
                }
            }
        }
    }

    /// Syncs, then focuses the field a double-click on `part` should land in: the primary
    /// parameter, else the first editable parameter, else the designator.
    pub fn focus_primary(&mut self, part: PartId, window: &mut Window, cx: &mut Context<Self>) {
        self.stale = true;
        self.sync(window, cx);
        let Some(panel) = self.panel.as_ref().filter(|panel| panel.part == part) else {
            return;
        };
        let primary = panel.primary.as_ref().and_then(|primary| {
            panel.params.iter().find_map(|row| match &row.control {
                ParamControl::Field(state) if row.name == *primary => Some(&state.field),
                _ => None,
            })
        });
        let first = panel.params.iter().find_map(|row| match &row.control {
            ParamControl::Field(state) => Some(&state.field),
            _ => None,
        });
        let field = primary.or(first).unwrap_or(&panel.designator.field);
        let handle: FocusHandle = field.read(cx).focus_handle(cx);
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
        match (target.count, target.part) {
            (0, _) => Snapshot::Empty,
            (_, Some(part)) => {
                let (Some(p), Some(def_id), Some(params)) =
                    (doc.part(part), doc.part_def_id(part), doc.part_params(part))
                else {
                    return Snapshot::Empty;
                };
                let Some(def) = doc.part_def(def_id) else {
                    return Snapshot::Empty;
                };
                Snapshot::Part(Box::new(PartSnapshot {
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
            (count, None) => Snapshot::Summary(count),
        }
    }

    fn new_field(
        &mut self,
        slot: FieldSlot,
        label: SharedString,
        text: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FieldState {
        let field = cx.new(|cx| TextField::new(label, "", cx));
        field.update(cx, |field, cx| field.set_text(&text, window, cx));
        let events = {
            let slot = slot.clone();
            cx.subscribe_in(
                &field,
                window,
                move |this, _, event: &TextFieldEvent, window, cx| {
                    this.on_field_event(&slot, *event, window, cx);
                },
            )
        };
        let focus = field.read(cx).focus_handle(cx);
        let blur = cx.on_blur(&focus, window, move |this, window, cx| {
            this.commit(&slot, window, cx);
        });
        FieldState {
            field,
            committed: text,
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
        let def = &snap.def;
        let designator = self.new_field(
            FieldSlot::Designator,
            "Designator".into(),
            SharedString::from(snap.designator.to_string()),
            window,
            cx,
        );
        let value = def.primary_param.is_none().then(|| {
            self.new_field(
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
                (ParamKind::Bool, ParamValue::Bool(on)) => ParamControl::Bool(*on),
                (ParamKind::Enum(variants), ParamValue::Enum(current)) => ParamControl::Enum {
                    variants: variants.clone(),
                    current: current.clone(),
                },
                _ => ParamControl::Field(self.new_field(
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
                control,
            });
        }
        PartPanel {
            part: snap.part,
            def_id: snap.def_id,
            lineage: snap.lineage,
            designator_text: SharedString::from(snap.designator.to_string()),
            title: part_title(def, snap.symbol),
            binding: binding_summary(&def.sim),
            designator,
            value,
            params,
            primary: def.primary_param.clone(),
            variants: catalog_variants(snap.symbol),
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
                (ParamControl::Bool(on), ParamValue::Bool(value)) => *on = *value,
                (ParamControl::Enum { current, .. }, ParamValue::Enum(value)) => {
                    *current = value.clone();
                }
                _ => {}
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
        slot: &FieldSlot,
        event: TextFieldEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Submit => self.commit(slot, window, cx),
            TextFieldEvent::Cancel => {
                let Some(state) = self.field_state_mut(slot) else {
                    return;
                };
                let committed = state.committed.clone();
                let had_error = state.error.take().is_some();
                let field = state.field.clone();
                field.update(cx, |field, cx| {
                    if field.text() != committed.as_ref() {
                        field.set_text(&committed, window, cx);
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

    /// Validates `slot`'s text and, when it differs from the document, applies one command.
    fn commit(&mut self, slot: &FieldSlot, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.panel.as_ref() else {
            return;
        };
        let part = panel.part;
        let Some(state) = self.field_state(slot) else {
            return;
        };
        let text = state.field.read(cx).text().to_owned();
        if text == state.committed.as_ref() {
            return;
        }
        let committed = state.committed.clone();
        let built = match slot {
            FieldSlot::Designator => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    Err("Designator can't be empty.".to_owned())
                } else {
                    Ok(Some(Command::SetText {
                        item: ItemId::Part(part),
                        field: DocTextField::Designator,
                        text: Arc::from(trimmed),
                    }))
                }
            }
            FieldSlot::Value => Ok(Some(Command::SetText {
                item: ItemId::Part(part),
                field: DocTextField::Value,
                text: Arc::from(text.trim()),
            })),
            FieldSlot::Param(name) => {
                let Some(row) = panel.params.iter().find(|row| row.name == *name) else {
                    return;
                };
                parse_param(&row.label, &row.kind, &text).map(|value| {
                    Some(Command::SetParam {
                        part,
                        name: name.clone(),
                        value: Some(value),
                    })
                })
            }
        };
        let result = match built {
            Ok(Some(command)) => self.commit_command(command, cx).map(|_| ()),
            Ok(None) => Ok(()),
            Err(message) => Err(message),
        };
        let Some(state) = self.field_state_mut(slot) else {
            return;
        };
        let error = result.err().map(|message| {
            let message = if committed.is_empty() {
                message
            } else {
                format!("{message} Esc restores {committed}.")
            };
            SharedString::from(message)
        });
        let invalid = error.is_some();
        if state.error != error {
            state.error = error;
            cx.notify();
        }
        let field = state.field.clone();
        field.update(cx, |field, cx| field.set_invalid(invalid, cx));
    }

    /// Commits `command` through the active tab's `SheetCanvas` (UINV14), on the history path.
    fn commit_command(&mut self, command: Command, cx: &mut Context<Self>) -> Result<bool, String> {
        let canvas = self
            .document
            .as_ref()
            .filter(|document| document.read(cx).state() != DocState::Loading)
            .map(|document| document.read(cx).canvas().clone())
            .ok_or_else(|| "This document can't be edited right now.".to_owned())?;
        canvas
            .update(cx, |canvas, cx| canvas.apply_command(command, cx))
            .map(|change| change.is_some())
            .map_err(|err| format!("Omnia refused this value ({err})."))
    }

    fn set_param(&mut self, name: Arc<str>, value: Option<ParamValue>, cx: &mut Context<Self>) {
        let Some(part) = self.panel.as_ref().map(|panel| panel.part) else {
            return;
        };
        let _ = self.commit_command(Command::SetParam { part, name, value }, cx);
    }

    /// Moves only this part onto catalog entry `source_id` (`Command::SetPartDef`). A rail whose
    /// name is still its preset follows the new preset (`SD10`).
    fn set_variant(&mut self, source_id: Arc<str>, cx: &mut Context<Self>) {
        let Some(panel) = self.panel.as_ref() else {
            return;
        };
        if panel.current_source == source_id {
            return;
        }
        let part = panel.part;
        let to = match Catalog::builtin().to_embedded(&source_id) {
            Ok(to) => to,
            Err(err) => {
                self.set_variant_error(Some(format!("Couldn't load {source_id}: {err}.")), cx);
                return;
            }
        };
        let rail_rename = self.document.as_ref().and_then(|document| {
            let doc = document.read(cx).doc().read(cx);
            let value = doc.part(part)?.value.clone();
            let from = doc.part_def(doc.part_def_id(part)?)?;
            let preset = rail_default_name(from)?;
            let next = rail_default_name(&to)?;
            (value == preset && next != value).then_some(next)
        });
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
        let error = self.commit_command(command, cx).err();
        self.set_variant_error(error, cx);
    }

    fn set_variant_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        if let Some(panel) = self.panel.as_mut() {
            let error = error.map(SharedString::from);
            if panel.variant_error != error {
                panel.variant_error = error;
                cx.notify();
            }
        }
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
    state.committed = text.clone();
    state.error = None;
    state.field.update(cx, |field, cx| {
        if field.text() != text.as_ref() {
            field.set_text(&text, window, cx);
        }
        field.set_invalid(false, cx);
    });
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
        ParamKind::Text => Ok(ParamValue::Text(Arc::from(trimmed))),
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

/// The built-in catalog entries placed with `symbol`, by `(name, source_id)`; empty when there
/// is at most one, so the switcher shows only when there is a choice.
fn catalog_variants(symbol: SymbolId) -> Vec<Variant> {
    let mut found = Catalog::builtin().search(&PartQuery {
        symbol: Some(symbol),
        ..PartQuery::default()
    });
    if found.len() < 2 {
        return Vec::new();
    }
    found.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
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

impl PartInspector {
    fn render_field_row(
        id: String,
        label: SharedString,
        state: &FieldState,
        unit: Option<SharedString>,
        reset: Option<Arc<str>>,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selector = id.clone();
        let error_id = format!("{id}-error");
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
                    .child(row_label(label, active))
                    .child(
                        div()
                            .id(SharedString::from(id))
                            .debug_selector(move || selector)
                            .flex_1()
                            .min_w_0()
                            .relative()
                            .font_family("Source Code Pro")
                            .text_size(px(11.5))
                            .child(state.field.clone())
                            .when_some(unit, |cell, unit| {
                                cell.child(
                                    div()
                                        .absolute()
                                        .right(px(10.0))
                                        .top(px(0.0))
                                        .bottom(px(0.0))
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.0))
                                        // Gray `text/secondary` is 4.43:1 on `bg/inset`
                                        // (UD20), so the unit inside a field is primary.
                                        .text_color(theme::color(active.text_primary))
                                        .child(unit),
                                )
                            }),
                    )
                    .when_some(reset, |row, name| row.child(Self::render_reset(name, cx))),
            )
            .when_some(state.error.clone(), |col, message| {
                col.child(error_banner(error_id, message, active))
            })
    }

    fn render_part(
        &self,
        panel: &PartPanel,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
            .child(Self::render_field_row(
                "inspector-designator".to_owned(),
                "Designator".into(),
                &panel.designator,
                None,
                None,
                active,
                cx,
            ));
        if let Some(value) = &panel.value {
            properties = properties.child(Self::render_field_row(
                "inspector-value".to_owned(),
                "Value".into(),
                value,
                None,
                None,
                active,
                cx,
            ));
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
                let row = div()
                    .id(SharedString::from(id))
                    .debug_selector(move || selector)
                    .role(Role::RadioButton)
                    .aria_label(variant.name.clone())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(9.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .when(current, |row| {
                        row.bg(theme::color(active.bg_raised))
                            .border_1()
                            .border_color(theme::color(active.rule))
                    })
                    .when(!current, |row| {
                        row.hover(|style| style.bg(theme::color(active.bg_raised)))
                    })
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
                        this.set_variant(source.clone(), cx);
                    }));
                list = list.child(no_pointer_focus(row));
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
        }
        for row in &panel.params {
            let reset = row.overridden.then(|| row.name.clone());
            let element = match &row.control {
                ParamControl::Field(state) => Self::render_field_row(
                    format!("inspector-param-{}", row.name),
                    row.label.clone(),
                    state,
                    row.unit.clone(),
                    reset,
                    active,
                    cx,
                )
                .into_any_element(),
                ParamControl::Bool(on) => self
                    .render_bool_row(row, *on, reset, active, cx)
                    .into_any_element(),
                ParamControl::Enum { variants, current } => self
                    .render_enum_row(row, variants, current, reset, active, cx)
                    .into_any_element(),
            };
            params = params.child(element);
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

    fn render_reset(name: Arc<str>, cx: &mut Context<Self>) -> impl IntoElement {
        let id = format!("inspector-reset-{name}");
        let selector = id.clone();
        div().debug_selector(move || selector).child(
            TextButton::new(SharedString::from(id), "Reset")
                .height(px(26.0))
                .padding_x(px(8.0))
                .radius(px(6.0))
                .aria_label("Reset to the definition default")
                .tab_stop(false)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_param(name.clone(), None, cx);
                })),
        )
    }

    fn render_bool_row(
        &self,
        row: &ParamRow,
        on: bool,
        reset: Option<Arc<str>>,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = format!("inspector-param-{}", row.name);
        let selector = id.clone();
        let name = row.name.clone();
        let toggle = div()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .role(Role::Switch)
            .aria_label(row.label.clone())
            .aria_toggled(on.into())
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
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.set_param(name.clone(), Some(ParamValue::Bool(!on)), cx);
            }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .child(row_label(row.label.clone(), active))
            .child(div().flex_1().child(no_pointer_focus(toggle)))
            .when_some(reset, |r, name| r.child(Self::render_reset(name, cx)))
    }

    fn render_enum_row(
        &self,
        row: &ParamRow,
        variants: &[Arc<str>],
        current: &Arc<str>,
        reset: Option<Arc<str>>,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
        for variant in variants {
            let selected = variant == current;
            let id = format!("inspector-enum-{}-{variant}", row.name);
            let selector = id.clone();
            let name = row.name.clone();
            let value = variant.clone();
            let pill = div()
                .id(SharedString::from(id))
                .debug_selector(move || selector)
                .role(Role::RadioButton)
                .aria_label(SharedString::from(variant.to_string()))
                .flex_1()
                .flex()
                .justify_center()
                .py(px(3.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .font_family("Source Code Pro")
                .text_size(px(11.0))
                .text_color(theme::color(active.text_primary))
                .when(selected, |pill| {
                    pill.font_weight(FontWeight::SEMIBOLD)
                        .bg(theme::color(active.bg_raised))
                        .border_1()
                        .border_color(theme::color(active.rule))
                })
                .child(SharedString::from(variant.to_string()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.set_param(name.clone(), Some(ParamValue::Enum(value.clone())), cx);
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
            .when_some(reset, |r, name| r.child(Self::render_reset(name, cx)))
    }
}

impl Render for PartInspector {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        if self.stale {
            self.sync(window, cx);
        }
        let active = self.theme_observer.theme(cx);
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.5))
                    .text_color(theme::color(active.text_primary))
                    .child("Inspector"),
            );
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
        let body = match (self.mode, self.panel.as_ref()) {
            (InspectorMode::Part(_), Some(panel)) => div()
                .id("inspector-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(self.render_part(panel, active, cx))
                .into_any_element(),
            (InspectorMode::Summary { count }, _) => centred(
                if count == 1 {
                    "1 item selected".into()
                } else {
                    format!("{count} items selected").into()
                },
                "Select a single part to inspect it.",
            )
            .into_any_element(),
            _ => centred(
                "Select a part to edit its properties".into(),
                "Double-click a part on the sheet to jump here.",
            )
            .into_any_element(),
        };
        div()
            .id("inspector")
            .debug_selector(|| "inspector".to_owned())
            .role(Role::Group)
            .aria_label("Inspector")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(12.0))
            .bg(theme::color(active.bg_panel))
            .child(header)
            .child(rule(active))
            .child(body)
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

    /// Variants sort by `(name, source_id)` and only symbols with a choice get a switcher.
    #[test]
    fn catalog_variants_are_sorted_and_hidden_without_a_choice() {
        let catalog = Catalog::builtin();
        let opamp = catalog.resolve("omnia:opamp-gp").unwrap().embedded.symbol;
        let names: Vec<_> = catalog_variants(opamp)
            .into_iter()
            .map(|v| v.source_id.to_string())
            .collect();
        assert!(names.len() >= 3, "{names:?}");
        let mut sorted = catalog_variants(opamp);
        sorted.sort_by(|a, b| a.name.cmp(&b.name).then(a.source_id.cmp(&b.source_id)));
        assert_eq!(
            names,
            sorted
                .into_iter()
                .map(|v| v.source_id.to_string())
                .collect::<Vec<_>>()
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
}
