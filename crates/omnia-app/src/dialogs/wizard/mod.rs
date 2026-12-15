//! U6.4. A draft is local to the modal. Only Export publishes an archive.
mod archive;
mod view;
use self::archive::{Draft, Model, Models, Refusal};
use crate::widgets::text_field::{TextField, TextFieldEvent};
use gpui::{
    App, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, PathPromptOptions, Pixels,
    ScrollHandle, prelude::*,
};
use omnia_doc::{EmbeddedSimBinding, PinRole, SymbolId};
use omnia_parts::{Catalog, PartIdSlug};
use omnia_symbols::SymbolLibrary;
use serde_json::json;
use std::{
    cell::Cell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

pub(crate) struct Closed;
impl EventEmitter<Closed> for Wizard {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Control {
    Next,
    Back,
    Cancel,
    Step(usize),
    Symbol(SymbolId),
    Role(usize),
    ChooseRole(usize, usize),
    Browse,
    RetryBrowse,
    ModelBrowser,
    Entry(usize),
    UseModel,
    Unmodelled,
    Builtin,
    Map(usize),
    Assign(usize, usize),
    Dismiss,
    Category,
    ChooseCategory(usize),
    Reveal,
}
struct Pin {
    number: &'static str,
    name: Entity<TextField>,
    role: PinRole,
}
const ROLES: [(PinRole, &str, &str); 7] = [
    (PinRole::Passive, "passive", "Passive"),
    (PinRole::Input, "input", "Input"),
    (PinRole::Output, "output", "Output"),
    (PinRole::Bidir, "bidir", "Bidirectional"),
    (PinRole::Power, "power", "Power"),
    (PinRole::Ground, "ground", "Ground"),
    (PinRole::NoConnect, "no_connect", "No connect"),
];
fn role_name(role: PinRole) -> &'static str {
    ROLES.iter().find(|r| r.0 == role).unwrap().1
}
fn role_label(role: PinRole) -> &'static str {
    ROLES.iter().find(|r| r.0 == role).unwrap().2
}
struct ModelBrowserState {
    models: Arc<Models>,
    entries: Vec<archive::EntrySummary>,
    selected: usize,
}
pub(crate) struct Wizard {
    symbols: Arc<SymbolLibrary>,
    symbol: SymbolId,
    categories: Vec<String>,
    export_dir: Option<PathBuf>,
    refused: Option<Refusal>,
    fields: [Entity<TextField>; 6],
    pins: Vec<Pin>,
    models: Option<Arc<Models>>,
    selected_entry: Option<usize>,
    model_browser: Option<ModelBrowserState>,
    model: Option<Model>,
    order: Vec<usize>,
    step: usize,
    choice: Option<Control>,
    trigger_bounds: HashMap<Control, Rc<Cell<Bounds<Pixels>>>>,
    review_scroll: ScrollHandle,
    error: Option<String>,
    busy: bool,
    prepared: Arc<[u8]>,
    saved: Option<PathBuf>,
    focus: HashMap<Control, FocusHandle>,
    anchor: FocusHandle,
    refocus: bool,
    refocus_target: Option<Control>,
}
fn field(label: &str, value: &str, cx: &mut Context<Wizard>) -> Entity<TextField> {
    let field = cx.new(|cx| {
        let mut field = TextField::new(label.to_owned(), "", cx).chromeless();
        field.set_text_in(value, None, cx);
        field
    });
    cx.subscribe(
        &field,
        |wizard, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Cancel => wizard.cancel(cx),
            TextFieldEvent::Submit => wizard.act(Control::Next, cx),
            TextFieldEvent::Changed => {
                wizard.error = None;
                cx.notify();
            }
        },
    )
    .detach();
    field
}
impl Wizard {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let symbols = SymbolLibrary::builtin();
        let symbol = symbols
            .by_name("Transistor-COM-BJT-NPN")
            .expect("bundled NPN symbol");
        let mut wizard = Self {
            symbols,
            symbol,
            categories: {
                let mut categories: Vec<_> = Catalog::builtin()
                    .search(&Default::default())
                    .into_iter()
                    .map(|p| p.category.to_string())
                    .collect();
                categories.sort();
                categories.dedup();
                categories
            },
            export_dir: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .filter(|p| !p.is_empty())
                .map(PathBuf::from),
            refused: None,
            fields: [
                ("Name", "Small-signal NPN"),
                ("Prefix", "Q"),
                ("Part ID", "signal-npn"),
                ("Category", "Transistors"),
                (
                    "Description",
                    "General-purpose silicon transistor for small signals.",
                ),
                ("Search symbols", ""),
            ]
            .map(|(k, v)| field(k, v, cx)),
            pins: vec![],
            models: None,
            selected_entry: None,
            model_browser: None,
            model: None,
            order: vec![],
            step: 0,
            choice: None,
            trigger_bounds: HashMap::new(),
            review_scroll: ScrollHandle::new(),
            error: None,
            busy: false,
            prepared: Arc::default(),
            saved: None,
            focus: HashMap::new(),
            anchor: cx.focus_handle(),
            refocus: false,
            refocus_target: None,
        };
        wizard.set_symbol(symbol, cx);
        wizard
    }
    pub(crate) fn set_export_dir(&mut self, dir: Option<PathBuf>) {
        if dir.is_some() {
            self.export_dir = dir;
        }
    }
    pub(crate) fn is_busy(&self) -> bool {
        self.busy
    }
    fn detail_error(&self, i: usize, cx: &App) -> Option<&'static str> {
        let v = self.value(i, cx);
        match i {
            0 if v.is_empty() => Some("Enter a component name."),
            1 if v.is_empty() || !v.chars().all(|c| c.is_ascii_alphabetic()) => {
                Some("Use letters only for the designator prefix.")
            }
            2 if v.parse::<PartIdSlug>().is_err() => Some(
                "Use 1–64 lowercase letters, digits, dots, underscores or dashes. Start with a letter or digit.",
            ),
            3 if !self.categories.contains(&v) => Some("Choose a category."),
            4 if v.len() > 2048 => Some("Use at most 2,048 bytes for the description (PK7)."),
            _ => None,
        }
    }
    fn step_error(&self, cx: &App) -> Option<String> {
        match self.step {
            0 => (0..5).find_map(|i| self.detail_error(i, cx).map(str::to_owned)),
            2 if self
                .pins
                .iter()
                .any(|p| p.name.read(cx).text().trim().is_empty()) =>
            {
                Some("Name every pin before continuing.".into())
            }
            3 => self
                .refused
                .as_ref()
                .map(|_| "Choose another model file or explicitly choose No model.".into())
                .or_else(|| self.draft(cx).err()),
            _ => None,
        }
    }
    fn can_continue(&self, cx: &App) -> bool {
        !self.busy && self.step_error(cx).is_none()
    }
    fn mapping_issue(&self) -> Option<usize> {
        self.order.iter().enumerate().find_map(|(i, &p)| {
            (self
                .pins
                .get(p)
                .is_none_or(|p| p.role == PinRole::NoConnect)
                || self.order[..i].contains(&p))
            .then_some(i)
        })
    }
    fn mapping_fix(&self) -> Option<(usize, usize)> {
        let i = self.mapping_issue()?;
        self.pins.iter().enumerate().find_map(|(p, pin)| {
            (pin.role != PinRole::NoConnect && !self.order.contains(&p)).then_some((i, p))
        })
    }
    pub(crate) fn default_focus(&self, cx: &App) -> FocusHandle {
        self.fields[0].focus_handle(cx)
    }
    fn value(&self, i: usize, cx: &App) -> String {
        self.fields[i].read(cx).text().trim().to_owned()
    }
    fn set_symbol(&mut self, id: SymbolId, cx: &mut Context<Self>) {
        let part = Catalog::builtin().default_for_symbol(id);
        self.symbol = id;
        self.pins = self
            .symbols
            .get(id)
            .pins
            .iter()
            .map(|pin| {
                let p = part.as_ref().and_then(|part| {
                    part.embedded
                        .pins
                        .iter()
                        .find(|p| p.number.as_ref() == pin.number)
                });
                Pin {
                    number: pin.number,
                    name: field(
                        &format!("Pin {}", pin.number),
                        p.map_or(pin.number, |p| p.name.as_ref()),
                        cx,
                    ),
                    role: p.map_or(PinRole::Passive, |p| p.role),
                }
            })
            .collect();
        self.refused = None;
        self.models = None;
        self.selected_entry = None;
        self.model_browser = None;
        self.model = None;
        self.order.clear();
        self.use_builtin();
    }
    fn use_builtin(&mut self) {
        let Some(part) = Catalog::builtin().default_for_symbol(self.symbol) else {
            return;
        };
        let (entry, text, terminals) = match &part.embedded.sim {
            EmbeddedSimBinding::Model {
                entry,
                spice,
                terminals,
                ..
            }
            | EmbeddedSimBinding::Subckt {
                entry,
                spice,
                terminals,
                ..
            } => (entry, spice, terminals),
            _ => return,
        };
        let file_name = part
            .license
            .as_ref()
            .and_then(|l| l.source.as_deref())
            .and_then(|s| Path::new(s).file_name())
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("model.lib")
            .to_owned();
        let result = Models::parse_named(file_name, text.as_bytes().to_vec()).and_then(|models| {
            let index = models
                .entries
                .iter()
                .position(|(_, s)| s == entry.as_ref())
                .ok_or("Missing model entry")?;
            models.select(index, self.symbols.get(self.symbol).name)
        });
        if let Ok(mut model) = result {
            model.supply = part.embedded.sim.supply().map(|supply| archive::Supply {
                // Keep model terminal positions, independent of the editable symbol mapping.
                terminals: [supply.pos, supply.neg].map(|pin| {
                    terminals
                        .iter()
                        .position(|&terminal| terminal == pin)
                        .expect("validated bundled supply terminal")
                }),
                implicit: supply.implicit,
            });
            model.license = part.license.as_ref().map(|l| {
                let mut value = json!({"spdx":l.spdx.as_ref()});
                if let Some(source) = &l.source {
                    value["source"] = json!(source.as_ref());
                }
                value
            });
            self.refused = None;
            self.models = None;
            self.selected_entry = None;
            self.model_browser = None;
            self.model = Some(model);
            self.order = terminals.iter().map(|&i| usize::from(i)).collect();
        }
    }
    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(trigger) = self.choice.take() {
            self.refocus_target = Some(trigger);
            cx.notify()
        } else if self.model_browser.take().is_some() {
            self.refocus_target = Some(Control::ModelBrowser);
            cx.notify()
        } else if !self.busy {
            cx.emit(Closed)
        }
    }
    fn draft(&self, cx: &App) -> Result<Draft, String> {
        let pins: Vec<_> = self
            .pins
            .iter()
            .map(|pin| {
                json!({
                    "name": pin.name.read(cx).text(),
                    "number": pin.number,
                    "role": role_name(pin.role)
                })
            })
            .collect();
        let sim = match &self.model {
            Some(model) => model.binding(&self.order, &pins)?,
            None => json!({"kind":"none"}),
        };
        let mut manifest = json!({
            "schema": 1,
            "name": self.value(0, cx),
            "designator_prefix": self.value(1, cx),
            "id": self.value(2, cx),
            "category": self.value(3, cx),
            "description": self.value(4, cx),
            "symbol": {"builtin": self.symbols.get(self.symbol).name},
            "pins": pins,
            "sim": sim
        });
        if let Some(license) = self.model.as_ref().and_then(|m| m.license.as_ref()) {
            manifest["license"] = license.clone();
        }
        Ok(Draft {
            manifest,
            spice: self.model.as_ref().map(|m| m.text.clone()),
        })
    }
    fn move_to(&mut self, step: usize) {
        self.step = step;
        self.refocus = true;
        self.refocus_target = None;
        self.choice = None;
        self.model_browser = None;
    }
    fn advance(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if let Some(error) = self.step_error(cx) {
            return Err(error);
        }
        match self.step {
            0 => self.move_to(1),
            1 => self.move_to(2),
            2 => self.move_to(3),
            3 => {
                let draft = self.draft(cx)?;
                self.busy = true;
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { draft.prepare() })
                        .await;
                    let _ = this.update(cx, |wizard, cx| {
                        wizard.busy = false;
                        match result {
                            Ok(bytes) => {
                                wizard.prepared = bytes.into();
                                wizard.move_to(4)
                            }
                            Err(e) => {
                                wizard.error =
                                    Some(format!("Could not validate the component archive: {e}"))
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            4 => self.export(cx),
            _ => cx.emit(Closed),
        }
        Ok(())
    }
    fn act(&mut self, cmd: Control, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.error = None;
        let previous_choice = self.choice.take();
        match cmd {
            Control::Cancel => cx.emit(Closed),
            Control::Next => self.error = self.advance(cx).err(),
            Control::Back => self.move_to(self.step.saturating_sub(1)),
            Control::Step(i) => self.move_to(i),
            Control::Symbol(id) => {
                if self.symbol != id {
                    self.set_symbol(id, cx)
                }
            }
            Control::Role(_) | Control::Map(_) | Control::Category => {
                if previous_choice == Some(cmd) {
                    self.refocus_target = Some(cmd);
                } else {
                    self.choice = Some(cmd);
                    self.refocus = true;
                }
            }
            Control::ChooseRole(i, r) => {
                self.pins[i].role = ROLES[r].0;
                self.refocus_target = Some(Control::Role(i));
            }
            Control::Assign(i, p) => {
                self.order[i] = p;
                self.refocus_target = Some(Control::Map(i));
            }
            Control::Dismiss => {
                if let Some(trigger) = previous_choice {
                    self.refocus_target = Some(trigger);
                } else if self.model_browser.take().is_some() {
                    self.refocus_target = Some(Control::ModelBrowser);
                } else {
                    self.refocus = true;
                }
            }
            Control::Browse | Control::RetryBrowse => self.browse(cx),
            Control::ModelBrowser => self.open_model_browser(cx),
            Control::Entry(i) => {
                if let Some(browser) = &mut self.model_browser {
                    if i < browser.entries.len() {
                        browser.selected = i;
                    }
                } else {
                    self.select_entry(i, cx);
                }
            }
            Control::UseModel => {
                if let Some(browser) = self.model_browser.take() {
                    self.models = Some(browser.models);
                    self.select_entry(browser.selected, cx);
                }
            }
            Control::ChooseCategory(i) => {
                self.fields[3].update(cx, |f, cx| f.set_text_in(&self.categories[i], None, cx));
                self.refocus_target = Some(Control::Category);
            }
            Control::Reveal => {
                if let Some(path) = &self.saved {
                    cx.reveal_path(path);
                }
            }
            Control::Unmodelled => {
                self.models = None;
                self.refused = None;
                self.selected_entry = None;
                self.model_browser = None;
                self.model = None;
                self.order.clear()
            }
            Control::Builtin => self.use_builtin(),
        }
        cx.notify();
    }
    fn open_model_browser(&mut self, cx: &mut Context<Self>) {
        let Some(models) = self.models.clone() else {
            return;
        };
        let symbol = self.symbols.get(self.symbol).name;
        let connected = self
            .pins
            .iter()
            .filter(|p| p.role != PinRole::NoConnect)
            .count();
        let initial = self
            .selected_entry
            .filter(|&i| i < models.entries.len())
            .unwrap_or(0);
        self.busy = true;
        cx.spawn(async move |this, cx| {
            let entries = cx
                .background_executor()
                .spawn({
                    let models = models.clone();
                    async move { models.describe_entries(symbol, connected) }
                })
                .await;
            let _ = this.update(cx, |w, cx| {
                w.busy = false;
                w.model_browser = Some(ModelBrowserState {
                    models,
                    entries,
                    selected: initial,
                });
                w.refocus = true;
                cx.notify();
            });
        })
        .detach();
    }
    fn select_entry(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(models) = self.models.clone() else {
            return;
        };
        let symbol = self.symbols.get(self.symbol).name;
        self.busy = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { models.select(index, symbol) })
                .await;
            let _ = this.update(cx, |w, cx| {
                w.busy = false;
                w.selected_entry = Some(index);
                w.model = None;
                w.order.clear();
                w.refused = None;
                let connected = w.pins.iter().filter(|p| p.role != PinRole::NoConnect).count();
                let file_name = w
                    .models
                    .as_ref()
                    .map_or_else(|| "model.lib".to_owned(), |m| m.file_name.clone());
                match result {
                    Ok(model) if model.ports.len() != connected => {
                        w.refused = Some(Refusal::new(
                            &file_name,
                            &model.text,
                            format!(
                                "PD10/PINV3: {} has {} terminals, but the symbol has {} connected pins. Change the symbol or pin roles, then select the entry again.",
                                model.entry,
                                model.ports.len(),
                                connected
                            ),
                        ));
                    }
                    Ok(model) => {
                        w.order.extend(
                            w.pins
                                .iter()
                                .enumerate()
                                .filter_map(|(j, p)| (p.role != PinRole::NoConnect).then_some(j)),
                        );
                        w.order.resize(model.ports.len(), usize::MAX);
                        w.model = Some(model);
                    }
                    Err(e) => {
                        let preview = w
                            .models
                            .as_ref()
                            .map_or("", |m| m.preview.as_str());
                        w.refused = Some(Refusal::new(&file_name, preview, format!("PD10: {e}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose SPICE model".into()),
        });
        let symbol = self.symbols.get(self.symbol).name;
        let connected = self
            .pins
            .iter()
            .filter(|p| p.role != PinRole::NoConnect)
            .count();
        self.busy = true;
        cx.spawn(async move |this, cx| {
            let result = match rx.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => Some(
                    cx.background_executor()
                        .spawn(async move {
                            let models = Models::read(&paths[0])?;
                            let entries = if models.entries.len() > 1 {
                                models.describe_entries(symbol, connected)
                            } else {
                                Vec::new()
                            };
                            Ok((models, entries))
                        })
                        .await,
                ),
                Ok(Err(e)) => Some(Err(Refusal::new("model.lib", "", e.to_string()))),
                _ => None,
            };
            let _ = this.update(cx, |w, cx| {
                w.busy = false;
                match result {
                    Some(Ok((models, entries))) => {
                        if models.entries.len() > 1 {
                            let initial = entries
                                .iter()
                                .position(|entry| entry.compatible)
                                .unwrap_or(0);
                            // Keep the previously active model untouched until Use model confirms.
                            w.model_browser = Some(ModelBrowserState {
                                models: Arc::new(models),
                                entries,
                                selected: initial,
                            });
                            w.refocus = true;
                        } else {
                            w.model_browser = None;
                            w.models = Some(Arc::new(models));
                            w.select_entry(0, cx);
                        }
                    }
                    Some(Err(e)) => {
                        w.models = None;
                        w.selected_entry = None;
                        w.model_browser = None;
                        w.model = None;
                        w.order.clear();
                        w.refused = Some(e);
                    }
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn export(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.export_dir.clone() else {
            self.error = Some(
                "The home folder is unavailable. Save the document first, then reopen the wizard."
                    .into(),
            );
            return;
        };
        let rx = cx.prompt_for_new_path(&dir, Some(&format!("{}.opart", self.value(2, cx))));
        let bytes = self.prepared.clone();
        self.busy = true;
        cx.spawn(async move |this, cx| {
            let result = match rx.await {
                Ok(Ok(Some(path))) => Some(
                    cx.background_executor()
                        .spawn(async move { archive::save(path, &bytes) })
                        .await,
                ),
                Ok(Err(e)) => Some(Err(e.to_string())),
                _ => None,
            };
            let _ = this.update(cx, |w, cx| {
                w.busy = false;
                match result {
                    Some(Ok(path)) => {
                        w.saved = Some(path);
                        w.move_to(5)
                    }
                    Some(Err(e)) => w.error = Some(e),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::test_support::{bounds, click_on, keys, open};
    use gpui::{TestAppContext, VisualTestContext, px, size};

    #[gpui::test]
    fn u6_4_toolbar_duplicate_pin_recovery_and_export(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });
        for step in 1..=3 {
            click_on(cx, "wizard-Next");
            cx.update(|_, cx| assert_eq!(dialog.read(cx).step, step));
        }
        click_on(cx, "wizard-Map(2)");
        click_on(cx, "wizard-Assign(2, 1)");
        click_on(cx, "wizard-Next");
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            assert_eq!(w.step, 3);
            assert!(!w.can_continue(cx));
            assert!(w.step_error(cx).unwrap().contains("already assigned"));
        });
        // UD5: the duplicate mapping offers the deterministic unused pin as a fix.
        assert!(cx.debug_bounds("wizard-Assign(2, 2)").is_some());
        click_on(cx, "wizard-Assign(2, 2)");
        click_on(cx, "wizard-Next");
        cx.update(|_, cx| assert_eq!(dialog.read(cx).step, 4, "{:?}", dialog.read(cx).error));
        click_on(cx, "wizard-Next");
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        click_on(cx, "wizard-Next");
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("test.opart");
        cx.simulate_new_path_selection(|_| Some(out.clone()));
        cx.run_until_parked();
        let mut catalog = Catalog::builtin();
        let id = catalog.mount_opart(&out).unwrap();
        let part = catalog.to_embedded(&format!("custom:{id}")).unwrap();
        assert_eq!(part.name.as_ref(), "Small-signal NPN");
        assert_eq!(part.sim.terminals(), [0, 1, 2]);
        assert!(matches!(
            part.sim,
            EmbeddedSimBinding::Model {
                spice_prefix: 'Q',
                ..
            }
        ));
        cx.update(|_, cx| assert_eq!(dialog.read(cx).saved.as_ref(), Some(&out)));
        assert!(cx.debug_bounds("wizard-Reveal").is_some());
        // GPUI's pinned headless platform leaves reveal_path unimplemented.
        // Verify the action is present; native invocation needs the desktop check.
        click_on(cx, "wizard-Next");
        assert!(h.sheet_focused(cx));
    }

    #[gpui::test]
    fn u6_4_tools_menu_imports_a_selected_subcircuit(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        keys(cx, "alt-t enter");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });
        for _ in 0..3 {
            click_on(cx, "wizard-Next");
        }
        let dir = tempfile::tempdir().unwrap();
        let deck = dir.path().join("two.lib");
        std::fs::write(
            &deck,
            ".model BAD UNKNOWN\n.subckt BUFFER C B E\nR1 C E 1k\nR2 B E 2k\n.ends BUFFER\n",
        )
        .unwrap();
        click_on(cx, "wizard-Browse");
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| Some(vec![deck]));
        cx.run_until_parked();
        // Multi-entry files open the nested model selection card (Frame 9).
        cx.update(|_, cx| assert!(dialog.read(cx).model_browser.is_some()));
        click_on(cx, "wizard-Entry(0)");
        click_on(cx, "wizard-UseModel");
        cx.run_until_parked();
        click_on(cx, "wizard-Next");
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            assert_eq!(w.step, 3);
            assert!(w.refused.is_some());
            assert!(!w.can_continue(cx));
        });
        click_on(cx, "wizard-ModelBrowser");
        click_on(cx, "wizard-Entry(1)");
        click_on(cx, "wizard-UseModel");
        cx.run_until_parked();
        click_on(cx, "wizard-Next");
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            assert_eq!(w.step, 4, "{:?}", w.error);
            let archive = omnia_parts::LibrarySource::from_zip(&*w.prepared).unwrap();
            let deck = String::from_utf8(archive.read("model.lib").unwrap()).unwrap();
            assert!(deck.contains("BUFFER"));
            assert!(!deck.contains("BAD"));
        });
        keys(cx, "escape");
        assert!(h.sheet_focused(cx));
    }

    #[gpui::test]
    fn u6_4_search_and_unmodelled_part(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });
        let symbol = cx.update(|window, cx| {
            let w = dialog.read(cx);
            let id = w.fields[2].clone();
            let symbol = w.symbols.by_name("Transistor-COM-BJT-PNP").unwrap();
            id.update(cx, |field, cx| field.set_text("INVALID", window, cx));
            symbol
        });
        click_on(cx, "wizard-Next");
        cx.update(|window, cx| {
            let w = dialog.read(cx);
            assert_eq!(w.step, 0);
            assert!(!w.can_continue(cx));
            let id = w.fields[2].clone();
            id.update(cx, |field, cx| field.set_text("my-pnp", window, cx));
        });
        click_on(cx, "wizard-Next");
        keys(cx, "p n p");
        cx.update(|_, cx| assert_eq!(dialog.read(cx).value(5, cx), "pnp"));
        click_on(cx, &format!("wizard-Symbol({symbol:?})"));
        click_on(cx, "wizard-Next");
        click_on(cx, "wizard-Role(0)");
        click_on(cx, "wizard-ChooseRole(0, 2)");
        click_on(cx, "wizard-Next");
        click_on(cx, "wizard-Unmodelled");
        click_on(cx, "wizard-Next");
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            assert_eq!(w.step, 4, "{:?}", w.error);
            let archive = omnia_parts::LibrarySource::from_zip(&*w.prepared).unwrap();
            let part = archive.part("part.toml").unwrap();
            assert_eq!(part.id.as_str(), "my-pnp");
            assert_eq!(part.symbol.builtin, "Transistor-COM-BJT-PNP");
            assert_eq!(part.pins[0].role, omnia_parts::schema::PinRole::Output);
            assert!(matches!(part.sim, omnia_parts::schema::SimToml::None));
        });
        click_on(cx, "wizard-close");
        assert!(h.sheet_focused(cx));
    }

    #[gpui::test]
    fn u6_4_small_window_modal_keyboard_and_themes(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        cx.simulate_resize(size(px(960.), px(600.)));
        for theme in [
            crate::theme::ThemeChoice::Gray,
            crate::theme::ThemeChoice::Graphite,
        ] {
            cx.update(|window, cx| {
                crate::theme::set_choice(theme, cx);
                window.dispatch_action(Box::new(crate::actions::CreateComponent), cx);
            });
            cx.run_until_parked();
            let card = bounds(cx, "component-wizard");
            assert!(card.size.width <= px(960.) && card.size.height <= px(600.));
            keys(cx, "escape");
            assert!(h.sheet_focused(cx));
        }
    }
    #[gpui::test]
    fn u6_4_pk10_pk3_pd10_refusals_disable_continue_and_recover(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });
        for _ in 0..3 {
            click_on(cx, "wizard-Next");
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("model.lib");
        for text in [
            ".control\nshell forbidden\n.endc\n.model BAD NPN\n".to_owned(),
            "*".repeat(2 * 1024 * 1024 + 1),
            ".subckt TWO a b\nR1 a b 1k\n.ends TWO\n".to_owned(),
        ] {
            std::fs::write(&file, text).unwrap();
            click_on(cx, "wizard-Browse");
            keys(cx, "escape");
            cx.update(|_, cx| assert!(h.shell.read(cx).modal_layer().read(cx).is_open()));
            cx.simulate_path_prompt_response(|_| Some(vec![file.clone()]));
            cx.run_until_parked();
            cx.update(|_, cx| {
                let w = dialog.read(cx);
                assert!(w.refused.is_some());
                assert!(
                    w.model.is_none(),
                    "A refusal must discard the previous bundled model"
                );
                assert!(!w.can_continue(cx));
            });
            // Mouse and keyboard must both leave the invalid model step in place.
            click_on(cx, "wizard-Next");
            cx.update(|_, cx| dialog.update(cx, |w, cx| w.act(Control::Next, cx)));
            cx.update(|_, cx| assert_eq!(dialog.read(cx).step, 3));
            click_on(cx, "wizard-Unmodelled");
            cx.update(|_, cx| assert!(dialog.read(cx).can_continue(cx)));
        }
        std::fs::write(
            &file,
            "* SPDX-License-Identifier: MIT\n.model GOOD NPN(BF=100)\n",
        )
        .unwrap();
        click_on(cx, "wizard-Browse");
        cx.simulate_path_prompt_response(|_| Some(vec![file]));
        cx.run_until_parked();
        click_on(cx, "wizard-Next");
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            assert_eq!(w.step, 4);
            let archive = omnia_parts::LibrarySource::from_zip(&*w.prepared).unwrap();
            let part = archive.part("part.toml").unwrap();
            let license = part.license.unwrap();
            assert_eq!(license.spdx, "MIT");
            assert_eq!(license.source.as_deref(), Some("model.lib"));
        });
    }

    #[gpui::test]
    fn u6_4_pd5_bundled_supply_and_uq20_license_round_trip(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });
        let expected = cx.update(|_, cx| {
            dialog.update(cx, |w, cx| {
                let id = w.symbols.by_name("IC-COM-OpAmp").unwrap();
                w.set_symbol(id, cx);
                let part = Catalog::builtin().default_for_symbol(id).unwrap();
                let draft = w.draft(cx).unwrap();
                assert_eq!(
                    draft.manifest["license"]["spdx"],
                    part.license.as_ref().unwrap().spdx.as_ref()
                );
                let bytes = draft.prepare().unwrap();
                let out = tempfile::tempdir().unwrap();
                let file = archive::save(out.path().join("opamp.opart"), &bytes).unwrap();
                let mut catalog = Catalog::builtin();
                let slug = catalog.mount_opart(&file).unwrap();
                let mounted = catalog.to_embedded(&format!("custom:{slug}")).unwrap();
                assert_eq!(mounted.sim.supply(), part.embedded.sim.supply());
                assert_eq!(mounted.sim.terminals(), part.embedded.sim.terminals());
                part.embedded.sim.supply().cloned()
            })
        });
        assert!(
            expected.is_some(),
            "The fixture must exercise ERC008's supply declaration"
        );
    }

    #[gpui::test]
    fn u6_4_uq18_export_uses_document_folder_and_category_is_chosen(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dir = tempfile::tempdir().unwrap();
        cx.update(|_, cx| {
            let doc = h.workspace.read(cx).active_document().unwrap().clone();
            doc.update(cx, |d, cx| d.set_path(dir.path().join("circuit.omnia"), cx));
        });
        click_on(cx, "toolbar-tools.create_component");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });
        click_on(cx, "wizard-Category");
        click_on(cx, "wizard-ChooseCategory(0)");
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            assert_eq!(w.value(3, cx), w.categories[0]);
        });
        for _ in 0..4 {
            click_on(cx, "wizard-Next");
        }
        click_on(cx, "wizard-Next");
        cx.simulate_new_path_selection(|path| {
            assert_eq!(path, dir.path());
            None
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(dialog.read(cx).step, 4));
    }
    #[gpui::test]
    fn u6_4_uinv13_refused_model_tab_reaches_footer_in_both_themes(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("refused.lib");
        std::fs::write(&file, ".control\nshell forbidden\n.endc\n").unwrap();
        for theme in [
            crate::theme::ThemeChoice::Gray,
            crate::theme::ThemeChoice::Graphite,
        ] {
            cx.update(|_, cx| crate::theme::set_choice(theme, cx));
            click_on(cx, "toolbar-tools.create_component");
            let dialog = cx.update(|_, cx| {
                h.shell
                    .read(cx)
                    .modal_layer()
                    .read(cx)
                    .active_dialog()
                    .unwrap()
                    .clone()
                    .downcast::<Wizard>()
                    .unwrap()
            });
            for _ in 0..3 {
                click_on(cx, "wizard-Next");
            }
            click_on(cx, "wizard-Browse");
            cx.simulate_path_prompt_response(|_| Some(vec![file.clone()]));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let w = dialog.read(cx);
                assert!(w.refused.is_some());
                let focus = w.focus[&Control::Browse].clone();
                window.focus(&focus, cx);
            });
            keys(cx, "tab tab tab tab");
            cx.update(|window, cx| {
                assert!(
                    dialog.read(cx).focus[&Control::Cancel].is_focused(window),
                    "Forward Tab must pass both browse controls and reach Cancel"
                )
            });
            keys(cx, "tab");
            cx.update(|window, cx| {
                assert!(dialog.read(cx).focus[&Control::Back].is_focused(window))
            });
            keys(cx, "shift-tab shift-tab shift-tab");
            cx.update(|window, cx| {
                assert!(dialog.read(cx).focus[&Control::Builtin].is_focused(window))
            });
            keys(cx, "escape");
            assert!(h.sheet_focused(cx));
        }
    }

    #[gpui::test]
    fn u6_4_late_archive_failure_does_not_refuse_the_model(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });
        for _ in 0..3 {
            click_on(cx, "wizard-Next");
        }
        // Exercise the archive validator independently of Details' early validation.
        cx.update(|_, cx| {
            let description = dialog.read(cx).fields[4].clone();
            description.update(cx, |f, cx| f.set_text_in(&"x".repeat(2049), None, cx));
        });
        click_on(cx, "wizard-Next");
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            assert_eq!(w.step, 3);
            assert!(w.error.as_ref().unwrap().contains("component archive"));
            assert!(w.error.as_ref().unwrap().contains("description"));
            assert!(
                w.refused.is_none(),
                "An archive error must not label the model file Refused"
            );
            assert!(w.model.is_some());
        });
    }
    #[gpui::test]
    fn u6_4_uinv13_retry_model_keeps_keyboard_in_dialog(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.lib");
        let good = dir.path().join("good.lib");
        std::fs::write(&bad, ".control\nshell forbidden\n.endc\n").unwrap();
        std::fs::write(&good, ".model GOOD NPN(BF=100)\n").unwrap();
        for theme in [
            crate::theme::ThemeChoice::Gray,
            crate::theme::ThemeChoice::Graphite,
        ] {
            cx.update(|_, cx| crate::theme::set_choice(theme, cx));
            click_on(cx, "toolbar-tools.create_component");
            let dialog = cx.update(|_, cx| {
                h.shell
                    .read(cx)
                    .modal_layer()
                    .read(cx)
                    .active_dialog()
                    .unwrap()
                    .clone()
                    .downcast::<Wizard>()
                    .unwrap()
            });
            for _ in 0..3 {
                click_on(cx, "wizard-Next");
            }
            click_on(cx, "wizard-Browse");
            cx.simulate_path_prompt_response(|_| Some(vec![bad.clone()]));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let focus = dialog.read(cx).focus[&Control::RetryBrowse].clone();
                window.focus(&focus, cx);
            });
            keys(cx, "enter");
            assert!(cx.did_prompt_for_paths());
            cx.simulate_path_prompt_response(|_| Some(vec![good.clone()]));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let w = dialog.read(cx);
                assert!(w.refused.is_none());
                assert!(
                    w.focus[&Control::Unmodelled].is_focused(window)
                        || w.focus[&Control::Browse].is_focused(window),
                    "The removed retry control must yield focus to a rendered control"
                );
            });
            // Pointer transitions must also repair focus when a model control vanishes.
            cx.update(|window, cx| {
                let focus = dialog.read(cx).focus[&Control::Map(0)].clone();
                window.focus(&focus, cx);
            });
            click_on(cx, "wizard-Unmodelled");
            cx.update(|window, cx| {
                let w = dialog.read(cx);
                assert!(
                    w.focus[&Control::Unmodelled].is_focused(window)
                        || w.focus[&Control::Browse].is_focused(window)
                );
            });
            click_on(cx, "wizard-Builtin");
            cx.update(|window, cx| {
                let focus = dialog.read(cx).focus[&Control::Map(0)].clone();
                window.focus(&focus, cx);
            });
            click_on(cx, "wizard-Browse");
            cx.simulate_path_prompt_response(|_| Some(vec![bad.clone()]));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let w = dialog.read(cx);
                assert!(
                    w.focus[&Control::Unmodelled].is_focused(window)
                        || w.focus[&Control::Browse].is_focused(window)
                );
            });
            keys(cx, "escape");
            assert!(h.sheet_focused(cx));
        }
    }

    #[gpui::test]
    fn u6_4_uinv13_disabled_continue_cannot_confirm_a_finished_step(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });
        for _ in 0..3 {
            click_on(cx, "wizard-Next");
        }
        cx.update(|window, cx| {
            let focus = dialog.read(cx).focus[&Control::Next].clone();
            window.focus(&focus, cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.lib");
        std::fs::write(&bad, ".control\n.endc\n").unwrap();
        click_on(cx, "wizard-Browse");
        cx.simulate_path_prompt_response(|_| Some(vec![bad]));
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(
                !dialog.read(cx).focus[&Control::Next].is_focused(window),
                "A newly disabled Continue must yield focus"
            )
        });
        keys(cx, "enter");
        cx.update(|_, cx| assert_eq!(dialog.read(cx).step, 3));
        if cx.did_prompt_for_paths() {
            cx.simulate_path_prompt_response(|_| None);
            cx.run_until_parked();
        }
        keys(cx, "escape");
        assert!(h.sheet_focused(cx));
    }

    #[gpui::test]
    fn u6_4_pd5_supply_follows_remapped_model_terminals(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        cx.update(|_, cx| {
            let dialog = cx.new(Wizard::new);
            dialog.update(cx, |w, cx| {
                let symbol = w.symbols.by_name("IC-COM-OpAmp").unwrap();
                w.set_symbol(symbol, cx);
                w.order.swap(2, 3);
                let draft = w.draft(cx).unwrap();
                assert_eq!(
                    draft.manifest["sim"]["pins"],
                    json!(["3", "2", "4", "8", "1"])
                );
                assert_eq!(draft.manifest["sim"]["supply"]["pins"], json!(["4", "8"]));
                let bytes = draft.prepare().unwrap();
                let dir = tempfile::tempdir().unwrap();
                let file = archive::save(dir.path().join("swapped.opart"), &bytes).unwrap();
                let mut catalog = Catalog::builtin();
                let id = catalog.mount_opart(&file).unwrap();
                let part = catalog.to_embedded(&format!("custom:{id}")).unwrap();
                let supply = part.sim.supply().unwrap();
                assert_eq!(part.pins[usize::from(supply.pos)].number.as_ref(), "4");
                assert_eq!(part.pins[usize::from(supply.neg)].number.as_ref(), "8");
                w.order.swap(0, 2);
                assert!(w.draft(cx).err().unwrap().contains("power role"));
                let positive_pin = w.order[2];
                let previous_positive_pin = w.order[0];
                w.pins[positive_pin].role = PinRole::Power;
                w.pins[previous_positive_pin].role = PinRole::Input;
                let draft = w.draft(cx).unwrap();
                assert_eq!(draft.manifest["sim"]["supply"]["pins"], json!(["3", "8"]));
                assert!(draft.prepare().is_ok());
            });
        });
    }
    #[gpui::test]
    fn u6_4_uinv13_busy_export_keeps_focus_inside_the_modal(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });
        for _ in 0..4 {
            click_on(cx, "wizard-Next");
        }
        cx.update(|window, cx| {
            let focus = dialog.read(cx).focus[&Control::Back].clone();
            window.focus(&focus, cx);
        });
        click_on(cx, "wizard-Next");
        assert!(cx.did_prompt_for_new_path());
        cx.update(|window, cx| assert!(dialog.read(cx).anchor.is_focused(window)));
        keys(cx, "tab shift-tab escape");
        cx.update(|window, cx| {
            assert!(dialog.read(cx).busy);
            assert!(dialog.read(cx).anchor.is_focused(window));
            assert!(h.shell.read(cx).modal_layer().read(cx).is_open());
        });
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        cx.update(|window, cx| {
            let w = dialog.read(cx);
            assert!(!w.busy);
            assert_eq!(w.step, 4);
            assert!(w.focus[&Control::Cancel].is_focused(window));
        });
        keys(cx, "escape");
        assert!(h.sheet_focused(cx));
    }

    #[gpui::test]
    fn u6_4_visual_layout_review_fits_and_mapping_error_stays_inside_card(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        for theme in [
            crate::theme::ThemeChoice::Gray,
            crate::theme::ThemeChoice::Graphite,
        ] {
            cx.update(|_, cx| crate::theme::set_choice(theme, cx));
            click_on(cx, "toolbar-tools.create_component");
            let dialog = cx.update(|_, cx| {
                h.shell
                    .read(cx)
                    .modal_layer()
                    .read(cx)
                    .active_dialog()
                    .unwrap()
                    .clone()
                    .downcast::<Wizard>()
                    .unwrap()
            });
            for _ in 0..3 {
                click_on(cx, "wizard-Next");
            }
            // Frame 8: pin selection opens an anchored dropdown without hiding the form.
            click_on(cx, "wizard-Map(2)");
            assert!(cx.debug_bounds("wizard-dropdown").is_some());
            assert!(cx.debug_bounds("wizard-Browse").is_some());
            assert!(cx.debug_bounds("wizard-Map(0)").is_some());
            let trigger = bounds(cx, "wizard-Map(2)");
            let menu = bounds(cx, "wizard-dropdown");
            assert!(
                menu.top() >= trigger.bottom(),
                "Pin dropdown must anchor below its trigger"
            );
            // Frame 7: duplicate pin error must stay inside the modal card without clipping.
            click_on(cx, "wizard-Assign(2, 1)");
            let card = bounds(cx, "component-wizard");
            let issue = bounds(cx, "wizard-mapping-issue");
            assert!(
                issue.right() <= card.right() - px(16.),
                "Mapping error {:?} must stay inside modal card {:?}",
                issue,
                card
            );
            click_on(cx, "wizard-Assign(2, 2)");
            // Frame 5: Review summary fits without vertical scrolling.
            click_on(cx, "wizard-Next");
            cx.update(|_, cx| {
                let w = dialog.read(cx);
                assert_eq!(w.step, 4);
                assert_eq!(
                    w.review_scroll.max_offset().y,
                    px(0.),
                    "Review summary must fit without scrolling in {:?}",
                    theme
                );
            });
            // Frame 6: Exported places Show in folder and Done side by side.
            click_on(cx, "wizard-Next");
            let dir = tempfile::tempdir().unwrap();
            let out = dir.path().join("layout.opart");
            cx.simulate_new_path_selection(|_| Some(out.clone()));
            cx.run_until_parked();
            let reveal = bounds(cx, "wizard-Reveal");
            let done = bounds(cx, "wizard-Next");
            assert!(
                (reveal.top() - done.top()).abs() <= px(2.),
                "Show in folder {:?} and Done {:?} must align side by side",
                reveal,
                done
            );
            assert!(reveal.right() < done.left());
            click_on(cx, "wizard-Next");
            assert!(h.sheet_focused(cx));
        }
    }

    #[gpui::test]
    fn u6_4_cancelling_second_multi_entry_file_keeps_prior_model_and_never_panics(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });
        for _ in 0..3 {
            click_on(cx, "wizard-Next");
        }
        let dir = tempfile::tempdir().unwrap();
        let file_a = dir.path().join("three.lib");
        let file_b = dir.path().join("two.lib");
        std::fs::write(
            &file_a,
            ".model A1 NPN(BF=100)\n.model A2 NPN(BF=150)\n.model A3 NPN(BF=200)\n",
        )
        .unwrap();
        std::fs::write(&file_b, ".model B1 NPN(BF=120)\n.model B2 PNP(BF=120)\n").unwrap();

        // Pick entry 3 (index 2) from 3-entry File A and confirm it.
        click_on(cx, "wizard-Browse");
        cx.simulate_path_prompt_response(|_| Some(vec![file_a]));
        cx.run_until_parked();
        click_on(cx, "wizard-Entry(2)");
        click_on(cx, "wizard-UseModel");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            assert_eq!(w.selected_entry, Some(2));
            assert_eq!(w.model.as_ref().unwrap().entry, "A3");
            assert_eq!(w.models.as_ref().unwrap().file_name, "three.lib");
        });

        // Browse to 2-entry File B and cancel with Escape.
        click_on(cx, "wizard-Browse");
        cx.simulate_path_prompt_response(|_| Some(vec![file_b]));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            let browser = w.model_browser.as_ref().unwrap();
            assert_eq!(browser.models.file_name, "two.lib");
            assert_eq!(browser.entries[1].note, "PNP · incompatible symbol");
        });
        keys(cx, "escape");
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            assert!(w.model_browser.is_none());
            // File A's model, entry index, and loaded deck must remain paired and intact.
            assert_eq!(w.selected_entry, Some(2));
            assert_eq!(w.model.as_ref().unwrap().entry, "A3");
            assert_eq!(w.models.as_ref().unwrap().file_name, "three.lib");
        });

        // Reopen the browser from File A and confirm Use model: must never panic.
        click_on(cx, "wizard-ModelBrowser");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            let browser = w.model_browser.as_ref().unwrap();
            assert_eq!(browser.models.file_name, "three.lib");
            assert_eq!(browser.selected, 2);
        });
        click_on(cx, "wizard-UseModel");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let w = dialog.read(cx);
            assert_eq!(w.model.as_ref().unwrap().entry, "A3");
        });
    }

    #[gpui::test]
    fn u6_4_uinv12_up_and_down_navigate_wizard_lists_and_dropdowns(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<Wizard>()
                .unwrap()
        });

        // Step 0 Category dropdown: opens focused on the currently selected category; Up/Down move.
        click_on(cx, "wizard-Category");
        let selected_cat = cx.update(|window, cx| {
            let w = dialog.read(cx);
            let current = w.value(3, cx);
            let idx = w.categories.iter().position(|c| *c == current).unwrap();
            assert!(
                w.focus[&Control::ChooseCategory(idx)].is_focused(window),
                "Dropdown must open focused on the currently selected option"
            );
            idx
        });
        keys(cx, "down");
        cx.update(|window, cx| {
            let w = dialog.read(cx);
            let next = (selected_cat + 1) % w.categories.len();
            assert!(w.focus[&Control::ChooseCategory(next)].is_focused(window));
        });
        keys(cx, "up");
        cx.update(|window, cx| {
            let w = dialog.read(cx);
            assert!(w.focus[&Control::ChooseCategory(selected_cat)].is_focused(window));
        });
        keys(cx, "escape");

        // Step 1 Symbol list: Down moves from Search symbols into the first symbol row.
        click_on(cx, "wizard-Next");
        cx.update(|window, cx| {
            assert!(
                dialog.read(cx).fields[5]
                    .focus_handle(cx)
                    .is_focused(window)
            );
        });
        keys(cx, "down");
        cx.update(|window, cx| {
            let w = dialog.read(cx);
            assert!(!w.fields[5].focus_handle(cx).is_focused(window));
            assert!(
                w.focus
                    .iter()
                    .any(|(cmd, handle)| matches!(cmd, Control::Symbol(_))
                        && handle.is_focused(window)),
                "Down from symbol search must focus a symbol row"
            );
        });
        keys(cx, "up");
        cx.update(|window, cx| {
            assert!(
                dialog.read(cx).fields[5]
                    .focus_handle(cx)
                    .is_focused(window)
            );
        });

        // Step 2 Role dropdown: opens focused on pin 2's current role (Input) and Up/Down move.
        click_on(cx, "wizard-Next");
        click_on(cx, "wizard-Role(1)");
        cx.update(|window, cx| {
            let w = dialog.read(cx);
            let current = ROLES.iter().position(|r| r.0 == w.pins[1].role).unwrap();
            assert!(w.focus[&Control::ChooseRole(1, current)].is_focused(window));
        });
        keys(cx, "down");
        cx.update(|window, cx| {
            let w = dialog.read(cx);
            let next =
                (ROLES.iter().position(|r| r.0 == w.pins[1].role).unwrap() + 1) % ROLES.len();
            assert!(w.focus[&Control::ChooseRole(1, next)].is_focused(window));
        });
        keys(cx, "escape");

        // Step 3 Pin mapping dropdown and multi-entry Model browser: Up/Down navigate both.
        click_on(cx, "wizard-Next");
        click_on(cx, "wizard-Map(2)");
        cx.update(|window, cx| {
            assert!(dialog.read(cx).focus[&Control::Assign(2, 2)].is_focused(window));
        });
        keys(cx, "up");
        cx.update(|window, cx| {
            assert!(dialog.read(cx).focus[&Control::Assign(2, 1)].is_focused(window));
        });
        keys(cx, "down");
        cx.update(|window, cx| {
            assert!(dialog.read(cx).focus[&Control::Assign(2, 2)].is_focused(window));
        });
        keys(cx, "escape");

        let dir = tempfile::tempdir().unwrap();
        let deck = dir.path().join("pair.lib");
        std::fs::write(&deck, ".model M1 NPN(BF=100)\n.model M2 NPN(BF=200)\n").unwrap();
        click_on(cx, "wizard-Browse");
        cx.simulate_path_prompt_response(|_| Some(vec![deck]));
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(dialog.read(cx).focus[&Control::Entry(0)].is_focused(window));
        });
        keys(cx, "down");
        cx.update(|window, cx| {
            assert!(dialog.read(cx).focus[&Control::Entry(1)].is_focused(window));
        });
        keys(cx, "up");
        cx.update(|window, cx| {
            assert!(dialog.read(cx).focus[&Control::Entry(0)].is_focused(window));
        });
        keys(cx, "escape escape");
        assert!(h.sheet_focused(cx));
    }

    fn active_wizard(
        h: &crate::shell::test_support::H,
        cx: &mut VisualTestContext,
    ) -> Entity<Wizard> {
        cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("the wizard stays open")
                .clone()
                .downcast::<Wizard>()
                .expect("the open dialog is the wizard")
        })
    }

    fn click_at(cx: &mut VisualTestContext, at: gpui::Point<Pixels>) {
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// Fails loudly if a target point lies under the open menu or card, so the test can never
    /// pass by clicking the overlay itself instead of the area outside it.
    fn outside(cx: &mut VisualTestContext, overlay: &str, target: &str) -> gpui::Point<Pixels> {
        let at = bounds(cx, target).center();
        assert!(
            !bounds(cx, overlay).contains(&at),
            "{target} lies under {overlay}; pick another target"
        );
        at
    }

    #[gpui::test]
    fn u6_4_uinv13_dropdown_outside_click_only_dismisses(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = active_wizard(&h, cx);
        let name = cx.update(|_, cx| dialog.read(cx).fields[0].entity_id());
        let name_box = format!("wizard-text-{name}");

        // UD5: a click on the footer Cancel while a menu is open only closes the menu.
        click_on(cx, "wizard-Category");
        let at = outside(cx, "wizard-dropdown", "wizard-Cancel");
        click_at(cx, at);
        let dialog = active_wizard(&h, cx);
        cx.update(|window, cx| {
            let w = dialog.read(cx);
            assert!(w.choice.is_none());
            assert!(w.focus[&Control::Category].is_focused(window));
        });

        // UINV13: a click on a text field closes the menu without the field taking focus, so
        // focus is never pulled back from a field the user just clicked.
        click_on(cx, "wizard-Category");
        // Click near the field's left edge, where a mouse-down would move the caret to 0. A
        // caret that has not moved proves the click never reached the field, even if focus was
        // then pulled back to the trigger.
        let field = bounds(cx, &name_box);
        let at = gpui::point(field.left() + px(12.), field.center().y);
        assert!(!bounds(cx, "wizard-dropdown").contains(&at));
        let caret = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| dialog.read(cx).fields[0].read(cx).caret())
        };
        let before = caret(cx);
        assert_ne!(before, 0, "the caret must start away from the click point");
        click_at(cx, at);
        assert_eq!(
            caret(cx),
            before,
            "the click reached the name field beneath the menu"
        );
        cx.update(|window, cx| {
            let w = dialog.read(cx);
            assert!(w.choice.is_none());
            assert!(!w.fields[0].focus_handle(cx).is_focused(window));
            assert!(w.focus[&Control::Category].is_focused(window));
        });

        // Clicking the trigger again closes the open menu.
        click_on(cx, "wizard-Category");
        cx.update(|_, cx| assert_eq!(dialog.read(cx).choice, Some(Control::Category)));
        click_on(cx, "wizard-Category");
        cx.update(|_, cx| assert!(dialog.read(cx).choice.is_none()));

        // UINV13: Tab and Shift-Tab stay inside an open menu; Esc closes only the menu.
        click_on(cx, "wizard-Category");
        let focused_choice = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                dialog.read(cx).focus.iter().find_map(|(cmd, handle)| {
                    (matches!(cmd, Control::ChooseCategory(_)) && handle.is_focused(window))
                        .then_some(*cmd)
                })
            })
        };
        let mut previous = focused_choice(cx).expect("the menu opens focused on an option");
        for key in ["tab", "tab", "shift-tab", "shift-tab", "shift-tab"] {
            keys(cx, key);
            let now = focused_choice(cx).unwrap_or_else(|| panic!("{key} left the open menu"));
            assert_ne!(now, previous, "{key} did not move focus within the menu");
            previous = now;
        }
        keys(cx, "escape");
        let dialog = active_wizard(&h, cx);
        cx.update(|window, cx| {
            let w = dialog.read(cx);
            assert!(w.choice.is_none());
            assert!(w.focus[&Control::Category].is_focused(window));
        });

        // UD5: Continue and Back under the pin menu neither advance nor go back.
        for _ in 0..3 {
            click_on(cx, "wizard-Next");
        }
        for target in ["wizard-Next", "wizard-Back"] {
            click_on(cx, "wizard-Map(2)");
            let at = outside(cx, "wizard-dropdown", target);
            click_at(cx, at);
            cx.update(|window, cx| {
                let w = dialog.read(cx);
                assert_eq!(w.step, 3, "{target} fired under the open menu");
                assert!(w.choice.is_none());
                assert!(w.focus[&Control::Map(2)].is_focused(window));
            });
        }
        keys(cx, "escape");
        assert!(h.sheet_focused(cx));
    }

    #[gpui::test]
    fn u6_4_uinv13_model_browser_scrim_blocks_the_wizard_beneath(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        click_on(cx, "toolbar-tools.create_component");
        let dialog = active_wizard(&h, cx);
        for _ in 0..3 {
            click_on(cx, "wizard-Next");
        }
        let dir = tempfile::tempdir().unwrap();
        let deck = dir.path().join("pair.lib");
        std::fs::write(&deck, ".model M1 NPN(BF=100)\n.model M2 NPN(BF=200)\n").unwrap();

        for target in ["wizard-Back", "wizard-Cancel"] {
            click_on(cx, "wizard-Browse");
            cx.simulate_path_prompt_response(|_| Some(vec![deck.clone()]));
            cx.run_until_parked();
            cx.update(|_, cx| assert!(dialog.read(cx).model_browser.is_some()));
            let at = outside(cx, "wizard-model-browser", target);
            assert!(bounds(cx, "wizard-model-browser-scrim").contains(&at));
            click_at(cx, at);
            // The scrim click closes the browser; the footer control beneath never fires.
            let dialog = active_wizard(&h, cx);
            cx.update(|_, cx| {
                let w = dialog.read(cx);
                assert!(w.model_browser.is_none(), "{target}: browser stayed open");
                assert_eq!(w.step, 3, "{target} fired under the model browser");
            });
        }

        // UINV13: Tab cycles only through the browser's own controls.
        click_on(cx, "wizard-Browse");
        cx.simulate_path_prompt_response(|_| Some(vec![deck.clone()]));
        cx.run_until_parked();
        let focused_browser_control = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                dialog.read(cx).focus.iter().find_map(|(cmd, handle)| {
                    (matches!(
                        cmd,
                        Control::Entry(_) | Control::Dismiss | Control::UseModel
                    ) && handle.is_focused(window))
                    .then_some(*cmd)
                })
            })
        };
        let mut previous =
            focused_browser_control(cx).expect("the browser opens focused on an entry");
        for _ in 0..6 {
            keys(cx, "tab");
            let now = focused_browser_control(cx).expect("Tab left the open model browser");
            assert_ne!(now, previous, "Tab did not move focus within the browser");
            previous = now;
        }
        keys(cx, "escape");
        cx.update(|_, cx| assert!(dialog.read(cx).model_browser.is_none()));
        keys(cx, "escape");
        assert!(h.sheet_focused(cx));
    }

    #[gpui::test]
    fn u6_4_ud5_long_terminal_names_wrap_inside_the_card(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        // Terminal names come from the user's model file, so they can be any length. A message
        // and fix-it naming them must wrap inside the card rather than clip or overflow.
        let ports = [
            "COLLECTOR_TERMINAL_WITH_A_VERY_LONG_DESCRIPTIVE_NAME",
            "BASE_TERMINAL_WITH_A_VERY_LONG_DESCRIPTIVE_NAME_TOO",
            "EMITTER_TERMINAL_WITH_A_VERY_LONG_DESCRIPTIVE_NAME",
        ];
        let dir = tempfile::tempdir().unwrap();
        let deck = dir.path().join("long.lib");
        std::fs::write(
            &deck,
            format!(
                ".subckt LONGNAMES {0} {1} {2}\nR1 {0} {2} 1k\nR2 {1} {2} 2k\n.ends LONGNAMES\n",
                ports[0], ports[1], ports[2]
            ),
        )
        .unwrap();
        for theme in [
            crate::theme::ThemeChoice::Gray,
            crate::theme::ThemeChoice::Graphite,
        ] {
            cx.update(|_, cx| crate::theme::set_choice(theme, cx));
            click_on(cx, "toolbar-tools.create_component");
            let dialog = active_wizard(&h, cx);
            for _ in 0..3 {
                click_on(cx, "wizard-Next");
            }
            click_on(cx, "wizard-Browse");
            cx.simulate_path_prompt_response(|_| Some(vec![deck.clone()]));
            cx.run_until_parked();
            let first = cx.update(|_, cx| dialog.read(cx).order[0]);
            click_on(cx, "wizard-Map(1)");
            click_on(cx, &format!("wizard-Assign(1, {first})"));
            let message = cx.update(|_, cx| dialog.read(cx).step_error(cx).unwrap());
            assert!(message.contains(ports[0]), "{message}");

            let card = bounds(cx, "component-wizard");
            let issue = bounds(cx, "wizard-mapping-issue");
            assert!(
                issue.right() <= card.right() - px(16.),
                "{theme:?}: mapping error {issue:?} overflows card {card:?}"
            );
            assert!(
                issue.size.height >= px(36.),
                "{theme:?}: a {}-character message must wrap onto more than one line, got {issue:?}",
                message.len()
            );
            let fix = (0..3)
                .find_map(|pin| {
                    cx.debug_bounds(Box::leak(
                        format!("wizard-Assign(1, {pin})").into_boxed_str(),
                    ))
                })
                .expect("the duplicate offers a fix-it button");
            assert!(
                fix.right() <= card.right() - px(16.),
                "{theme:?}: fix-it button {fix:?} overflows card {card:?}"
            );
            keys(cx, "escape");
            assert!(h.sheet_focused(cx));
        }
    }
}
