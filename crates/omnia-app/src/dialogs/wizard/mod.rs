//! U6.4. A draft is local to the modal. Only Export publishes an archive.
mod archive;
mod view;
use self::archive::{Draft, Model, Models};
use crate::widgets::text_field::{TextField, TextFieldEvent};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, PathPromptOptions, Window,
    prelude::*,
};
use omnia_doc::{EmbeddedSimBinding, PinRole, SymbolId};
use omnia_parts::{Catalog, PartIdSlug};
use omnia_symbols::SymbolLibrary;
use serde_json::json;
use std::{collections::HashMap, path::PathBuf, sync::Arc};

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
    Entry(usize),
    Page(usize),
    Unmodelled,
    Builtin,
    Map(usize),
    Assign(usize, usize),
    Dismiss,
}
struct Pin {
    number: &'static str,
    name: Entity<TextField>,
    role: PinRole,
}
const ROLES: [(PinRole, &str); 7] = [
    (PinRole::Passive, "passive"),
    (PinRole::Input, "input"),
    (PinRole::Output, "output"),
    (PinRole::Bidir, "bidir"),
    (PinRole::Power, "power"),
    (PinRole::Ground, "ground"),
    (PinRole::NoConnect, "no_connect"),
];
fn role_name(role: PinRole) -> &'static str {
    ROLES.iter().find(|r| r.0 == role).unwrap().1
}
pub(crate) struct Wizard {
    symbols: Arc<SymbolLibrary>,
    symbol: SymbolId,
    fields: [Entity<TextField>; 6],
    pins: Vec<Pin>,
    models: Option<Arc<Models>>,
    selected_entry: Option<usize>,
    model: Option<Model>,
    order: Vec<usize>,
    step: usize,
    page: usize,
    choice: Option<Control>,
    error: Option<String>,
    busy: bool,
    prepared: Arc<[u8]>,
    saved: Option<PathBuf>,
    focus: HashMap<Control, FocusHandle>,
    refocus: bool,
}
fn field(label: &str, value: &str, cx: &mut Context<Wizard>) -> Entity<TextField> {
    let field = cx.new(|cx| {
        let mut field = TextField::new(label.to_owned(), "", cx);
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
                wizard.page = 0;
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
            model: None,
            order: vec![],
            step: 0,
            page: 0,
            choice: None,
            error: None,
            busy: false,
            prepared: Arc::default(),
            saved: None,
            focus: HashMap::new(),
            refocus: false,
        };
        wizard.set_symbol(symbol, cx);
        wizard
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
        self.models = None;
        self.selected_entry = None;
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
        let result = Models::parse(text.as_bytes().to_vec()).and_then(|models| {
            let index = models
                .entries
                .iter()
                .position(|(_, s)| s == entry.as_ref())
                .ok_or("Missing model entry")?;
            models.select(index, self.symbols.get(self.symbol).name)
        });
        if let Ok(model) = result {
            self.selected_entry = None;
            self.model = Some(model);
            self.order = terminals.iter().map(|&i| usize::from(i)).collect();
        }
    }
    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.choice.take().is_some() {
            self.refocus = true;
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
                    "name": pin.name.read(cx).text().trim(),
                    "number": pin.number,
                    "role": role_name(pin.role)
                })
            })
            .collect();
        let sim = match &self.model {
            Some(model) => model.binding(&self.order, &pins)?,
            None => json!({"kind":"none"}),
        };
        Ok(Draft {
            manifest: json!({
                "schema": 1,
                "name": self.value(0, cx),
                "designator_prefix": self.value(1, cx),
                "id": self.value(2, cx),
                "category": self.value(3, cx),
                "description": self.value(4, cx),
                "symbol": {"builtin": self.symbols.get(self.symbol).name},
                "pins": pins,
                "sim": sim
            }),
            spice: self.model.as_ref().map(|m| m.text.clone()),
        })
    }
    fn move_to(&mut self, step: usize) {
        self.step = step;
        self.page = 0;
        self.refocus = true;
        self.choice = None;
    }
    fn advance(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        match self.step {
            0 => {
                if (0..4).any(|i| self.value(i, cx).is_empty()) {
                    return Err("Enter a name, prefix, part ID and category.".into());
                }
                if self.value(2, cx).parse::<PartIdSlug>().is_err() {
                    return Err("Use 1–64 lowercase letters, digits, dots, underscores or dashes. Start with a letter or digit.".into());
                }
                if !self.value(1, cx).chars().all(|c| c.is_ascii_alphabetic()) {
                    return Err("Use letters only for the designator prefix.".into());
                }
                self.move_to(1)
            }
            1 => self.move_to(2),
            2 => {
                if self
                    .pins
                    .iter()
                    .any(|p| p.name.read(cx).text().trim().is_empty())
                {
                    return Err("Name every pin before continuing.".into());
                }
                self.move_to(3);
            }
            3 => {
                if self.selected_entry.is_some() && self.model.is_none() {
                    return Err("Select a supported entry or explicitly choose No model.".into());
                }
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
                            Err(e) => wizard.error = Some(e),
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
        self.choice = None;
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
            Control::Role(_) | Control::Map(_) => {
                self.choice = Some(cmd);
                self.refocus = true
            }
            Control::ChooseRole(i, r) => {
                self.pins[i].role = ROLES[r].0;
                self.refocus = true
            }
            Control::Assign(i, p) => {
                self.order[i] = p;
                self.refocus = true
            }
            Control::Dismiss => self.refocus = true,
            Control::Browse => self.browse(cx),
            Control::Page(i) => {
                self.page = i;
                self.refocus = true;
            }
            Control::Entry(i) => self.select_entry(i, cx),
            Control::Unmodelled => {
                self.selected_entry = None;
                self.model = None;
                self.order.clear()
            }
            Control::Builtin => self.use_builtin(),
        }
        cx.notify();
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
                match result {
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
                    Err(e) => w.error = Some(e),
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
        self.busy = true;
        cx.spawn(async move |this, cx| {
            let result = match rx.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => Some(
                    cx.background_executor()
                        .spawn(async move { Models::read(&paths[0]) })
                        .await,
                ),
                Ok(Err(e)) => Some(Err(e.to_string())),
                _ => None,
            };
            let _ = this.update(cx, |w, cx| {
                w.busy = false;
                match result {
                    Some(Ok(models)) => {
                        w.models = Some(Arc::new(models));
                        w.page = 0;
                        w.act(Control::Entry(0), cx)
                    }
                    Some(Err(e)) => w.error = Some(e),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn export(&mut self, cx: &mut Context<Self>) {
        let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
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
    use gpui::{TestAppContext, px, size};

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
            assert!(w.error.as_ref().unwrap().contains("already assigned"));
        });
        click_on(cx, "wizard-Map(2)");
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
        click_on(cx, "wizard-Next");
        cx.update(|_, cx| assert_eq!(dialog.read(cx).step, 3));
        click_on(cx, "wizard-Entry(1)");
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
            assert!(w.error.is_some());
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
}
