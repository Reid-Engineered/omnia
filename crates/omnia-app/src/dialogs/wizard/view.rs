use super::*;
use crate::{
    assets::UI_CHIP_WIZARD,
    dialogs::{attach_dialog_nav, dialog_card},
    theme::{color, theme},
    widgets::{Icon, TextButton},
};
use gpui::{Div, FontWeight, Render, div, px, svg};
use omnia_symbols::SymbolClass;

const STEPS: [(&str, &str, &str); 5] = [
    (
        "Details",
        "Component details",
        "Name the part and choose its library category.",
    ),
    (
        "Symbol",
        "Choose a symbol",
        "Select a built-in symbol with the right terminals.",
    ),
    (
        "Pins",
        "Define electrical pins",
        "Name each pin and assign its electrical role.",
    ),
    (
        "Model",
        "Connect a model",
        "Match SPICE terminals to symbol pins, or export without simulation.",
    ),
    (
        "Review",
        "Review component",
        "Check the definition before exporting a portable part.",
    ),
];
fn row() -> Div {
    div().flex().flex_row().items_center().gap(px(12.))
}
fn column() -> Div {
    div().flex().flex_col().gap(px(10.)).min_w_0()
}
fn heading(text: &str) -> Div {
    div()
        .font_family(crate::fonts::HEADER)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(20.))
        .child(text.to_string())
}

fn issue(message: &str, cx: &App) -> Div {
    row()
        .items_start()
        .text_color(color(theme(cx).mark_conflict))
        .child(
            Icon::new("circle-x")
                .size(px(17.))
                .color(theme(cx).mark_conflict),
        )
        .child(div().flex_1().child(message.to_owned()))
}

#[derive(Default)]
struct Navigation(Vec<(FocusHandle, Control)>);
impl Navigation {
    fn input(&mut self, label: &str, field: &Entity<TextField>, cx: &App) -> Div {
        self.0.push((field.focus_handle(cx), Control::Next));
        column()
            .gap(px(5.))
            .flex_1()
            .child(label.to_owned())
            .child(field.clone())
    }
}

impl Wizard {
    fn button(
        &mut self,
        nav: &mut Navigation,
        cmd: Control,
        label: impl Into<String>,
        cx: &Context<Self>,
    ) -> TextButton {
        let selected = match cmd {
            Control::Symbol(id) => self.symbol == id,
            Control::Entry(i) => self.selected_entry == Some(i),
            Control::Unmodelled => {
                self.refused.is_none() && self.model.is_none() && self.selected_entry.is_none()
            }
            Control::Builtin => self.model.is_some() && self.selected_entry.is_none(),
            Control::ChooseRole(pin, r) => self.pins[pin].role == ROLES[r].0,
            Control::Assign(i, p) => self.order[i] == p,
            _ => false,
        };
        let disabled = self.busy || (cmd == Control::Next && !self.can_continue(cx));
        let handle = self.focus.entry(cmd).or_insert_with(|| cx.focus_handle());
        if !disabled {
            nav.0.push((handle.clone(), cmd));
        }
        let button = TextButton::new(format!("wizard-{cmd:?}"), label.into())
            .height(px(32.))
            .disabled(disabled)
            .focus_handle(handle)
            .on_click(cx.listener(move |this, _, _, cx| this.act(cmd, cx)));
        if selected {
            button.primary().active(true)
        } else {
            button
        }
    }
    fn page_controls(&mut self, nav: &mut Navigation, count: usize, cx: &Context<Self>) -> Div {
        let mut bar = row().justify_between();
        if self.page > 0 {
            bar = bar.child(self.button(nav, Control::Page(self.page - 1), "Previous", cx));
        }
        bar = bar.child(format!("{} of {}", self.page + 1, count));
        if self.page + 1 < count {
            bar = bar.child(self.button(nav, Control::Page(self.page + 1), "More", cx));
        }
        bar
    }
    fn preview(&self, cx: &App) -> Div {
        let symbol = self.symbols.get(self.symbol);
        let mut data = Vec::new();
        symbol
            .art
            .write_svg(symbol.art.view_box_size * 0.015, &mut data);
        let t = theme(cx);
        let mut drawing = div().relative().size(px(146.)).child(
            svg()
                .data(&data)
                .size_full()
                .text_color(color(t.text_primary)),
        );
        // Place terminal marks in the same square viewBox as the compiled symbol.
        let b = symbol.bounds;
        for (pin, definition) in symbol.pins.iter().zip(&self.pins) {
            let x = 146. * (pin.at.x - b.min.x) as f32 / (b.max.x - b.min.x).max(1) as f32;
            let y = 146. * (pin.at.y - b.min.y) as f32 / (b.max.y - b.min.y).max(1) as f32;
            drawing = drawing.child(
                div()
                    .absolute()
                    .left(px(x - 3.))
                    .top(px(y - 3.))
                    .size(px(6.))
                    .rounded(px(3.))
                    .bg(color(t.text_primary)),
            );
            if symbol.pins.len() <= 6 {
                let label = definition
                    .name
                    .read(cx)
                    .text()
                    .chars()
                    .take(5)
                    .collect::<String>();
                drawing = drawing.child(
                    div()
                        .absolute()
                        .left(px(if x < 73. { x - 69. } else { x + 8. }))
                        .top(px(y - 8.))
                        .w(px(60.))
                        .when(x < 73., |d| d.text_right())
                        .text_size(px(12.))
                        .truncate()
                        .child(format!("{}  {label}", pin.number)),
                );
            }
        }
        column()
            .w(px(332.))
            .flex_none()
            .rounded(px(12.))
            .bg(color(t.bg_raised))
            .p(px(18.))
            .child(
                row()
                    .justify_between()
                    .child("Symbol preview")
                    .child(format!("{}1", self.value(1, cx))),
            )
            .child(div().flex().justify_center().py(px(8.)).child(drawing))
            .child(div().text_center().child(symbol.name))
            .child(
                div()
                    .text_center()
                    .child(format!("{} pins", symbol.pins.len())),
            )
    }
    fn detail_input(&self, nav: &mut Navigation, label: &str, i: usize, cx: &App) -> Div {
        let error = self.detail_error(i, cx);
        column()
            .flex_1()
            .child(
                div()
                    .border_1()
                    .rounded(px(7.))
                    .border_color(color(if error.is_some() {
                        theme(cx).mark_conflict
                    } else {
                        theme(cx).rule
                    }))
                    .child(nav.input(label, &self.fields[i], cx)),
            )
            .when_some(error, |d, e| d.child(issue(e, cx)))
    }
    fn page(&mut self, nav: &mut Navigation, cx: &mut Context<Self>) -> Div {
        let mut body = column().w_full();
        match self.choice {
            Some(Control::Category) => {
                for (i, label) in self.categories.clone().into_iter().enumerate() {
                    body = body.child(
                        self.button(nav, Control::ChooseCategory(i), label, cx)
                            .full_width(),
                    );
                }
                return body;
            }
            Some(Control::Role(index)) => {
                body = body.child(format!(
                    "Electrical role for pin {}",
                    self.pins[index].number
                ));
                for (r, (_, label)) in ROLES.iter().enumerate() {
                    body = body.child(
                        self.button(nav, Control::ChooseRole(index, r), *label, cx)
                            .full_width(),
                    );
                }
                return body;
            }
            Some(Control::Map(index)) => {
                body = body.child(format!(
                    "Choose a pin for {}",
                    self.model.as_ref().unwrap().ports[index]
                ));
                for j in 0..self.pins.len() {
                    let p = &self.pins[j];
                    if p.role != PinRole::NoConnect {
                        let label = format!("{}    {}", p.number, p.name.read(cx).text());
                        body = body.child(
                            self.button(nav, Control::Assign(index, j), label, cx)
                                .full_width(),
                        )
                    }
                }
                return body;
            }
            _ => {}
        }
        match self.step {
            0 => {
                body = body
                    .child(
                        row().child(self.detail_input(nav, "Name", 0, cx)).child(
                            div()
                                .w(px(110.))
                                .child(self.detail_input(nav, "Prefix", 1, cx)),
                        ),
                    )
                    .child(
                        row().child(self.detail_input(nav, "Part ID", 2, cx)).child(
                            column().flex_1().gap(px(5.)).child("Category").child(
                                self.button(nav, Control::Category, self.value(3, cx), cx)
                                    .full_width()
                                    .icon("chevron-down"),
                            ),
                        ),
                    )
                    .child(self.detail_input(nav, "Description", 4, cx));
            }
            1 => {
                body = body.child(nav.input("Search symbols", &self.fields[5], cx));
                let query = self.value(5, cx).to_lowercase();
                let lib = self.symbols.clone();
                let mut matches: Vec<_> = lib
                    .iter()
                    .filter(|s| {
                        s.class == SymbolClass::Component && s.name.to_lowercase().contains(&query)
                    })
                    .collect();
                matches.sort_by_key(|s| (s.name, s.id.0));
                if matches.is_empty() {
                    body = body.child("No matching symbols. Try a shorter name.")
                }
                const ROWS: usize = 4;
                let pages = matches.len().div_ceil(ROWS);
                if pages > 1 {
                    body = body.child(self.page_controls(nav, pages, cx));
                }
                for s in matches.into_iter().skip(self.page * ROWS).take(ROWS) {
                    body = body.child(
                        self.button(
                            nav,
                            Control::Symbol(s.id),
                            format!("{}   ·   {} pins", s.name, s.pins.len()),
                            cx,
                        )
                        .full_width(),
                    );
                }
            }
            2 => {
                for index in 0..self.pins.len() {
                    let pin = &self.pins[index];
                    let invalid = pin.name.read(cx).text().trim().is_empty();
                    let name = column()
                        .flex_1()
                        .child(
                            div()
                                .border_1()
                                .rounded(px(7.))
                                .border_color(color(if invalid {
                                    theme(cx).mark_conflict
                                } else {
                                    theme(cx).rule
                                }))
                                .child(nav.input(&format!("Pin {}", pin.number), &pin.name, cx)),
                        )
                        .when(invalid, |d| d.child(issue("Enter a pin name.", cx)));
                    let label = role_name(pin.role);
                    body = body.child(
                        row().child(name).child(
                            column().gap(px(5.)).child("Role").child(
                                self.button(nav, Control::Role(index), label, cx)
                                    .width(px(160.))
                                    .icon("chevron-down"),
                            ),
                        ),
                    )
                }
            }
            3 => return self.model_page(nav, cx),
            4 => {
                for (label, index) in [
                    ("Name", 0),
                    ("Part ID", 2),
                    ("Prefix", 1),
                    ("Category", 3),
                    ("Description", 4),
                ] {
                    body = body.child(
                        row()
                            .items_start()
                            .child(div().w(px(100.)).flex_none().child(label))
                            .child(div().flex_1().child(self.value(index, cx))),
                    )
                }
                let symbol = self.symbols.get(self.symbol);
                for (label, value) in [
                    (
                        "Symbol",
                        format!("{} ({}, built-in)", symbol.name, symbol.id.0),
                    ),
                    (
                        "Pins",
                        self.pins
                            .iter()
                            .map(|p| format!("{} {}", p.number, p.name.read(cx).text()))
                            .collect::<Vec<_>>()
                            .join(" · "),
                    ),
                    (
                        "Roles",
                        self.pins
                            .iter()
                            .map(|p| format!("{} {}", p.number, role_name(p.role)))
                            .collect::<Vec<_>>()
                            .join(" · "),
                    ),
                    (
                        "Licence",
                        self.model
                            .as_ref()
                            .and_then(|m| m.license.as_ref())
                            .map_or_else(
                                || "Not stated".to_owned(),
                                |l| {
                                    let spdx = l["spdx"].as_str().unwrap_or_default();
                                    l["source"].as_str().map_or_else(
                                        || spdx.to_owned(),
                                        |source| format!("{spdx} · {source}"),
                                    )
                                },
                            ),
                    ),
                ] {
                    body = body.child(
                        row()
                            .items_start()
                            .child(div().w(px(100.)).flex_none().child(label))
                            .child(div().flex_1().child(value)),
                    );
                }
                if let Some(m) = &self.model {
                    body = body.child(format!("Model   ·   {}, saved as model.lib", m.entry));
                    for (port, &i) in m.ports.iter().zip(&self.order) {
                        body = body.child(format!(
                            "{port}   →   {}   {}",
                            self.pins[i].number,
                            self.pins[i].name.read(cx).text()
                        ))
                    }
                } else {
                    body = body.child("No simulation model")
                }
                body = body.child(format!("Ready to export {}.opart", self.value(2, cx)));
            }
            _ => {}
        }
        body
    }
    fn model_page(&mut self, nav: &mut Navigation, cx: &Context<Self>) -> Div {
        let mut actions = row()
            .child(self.button(nav, Control::Browse, "Browse…", cx))
            .child(self.button(nav, Control::Unmodelled, "No model", cx));
        if Catalog::builtin()
            .default_for_symbol(self.symbol)
            .is_some_and(|p| {
                matches!(
                    p.embedded.sim,
                    EmbeddedSimBinding::Model { .. } | EmbeddedSimBinding::Subckt { .. }
                )
            })
        {
            actions = actions.child(self.button(nav, Control::Builtin, "Use built-in", cx));
        }
        let mut left = column().w(px(410.)).child(actions);
        if let Some(models) = &self.models {
            let models = models.clone();
            let mut list = column()
                .id("model-entries")
                .max_h(px(102.))
                .overflow_y_scroll();
            const ROWS: usize = 8;
            let pages = models.entries.len().div_ceil(ROWS);
            if pages > 1 {
                left = left.child(self.page_controls(nav, pages, cx));
            }
            for (i, (_, name)) in models
                .entries
                .iter()
                .enumerate()
                .skip(self.page * ROWS)
                .take(ROWS)
            {
                list = list.child(self.button(nav, Control::Entry(i), name, cx).full_width())
            }
            left = left.child(list);
        }
        if let Some(refused) = &self.refused {
            let preview = refused.preview.clone();
            let mut findings = column()
                .flex_1()
                .child(heading("This model file can't be used."));
            for finding in &refused.findings {
                findings = findings.child(issue(finding, cx));
            }
            findings = findings.child("Model files must be self-contained, at most 2 MiB, contain no disallowed SPICE directives, and match the symbol's connected pin count.")
                .child(self.button(nav, Control::RetryBrowse, "Choose another file", cx));
            left = left.child(issue("Refused", cx)).child(
                div()
                    .font_family("Source Code Pro")
                    .text_size(px(12.))
                    .child(preview),
            );
            return row().items_start().child(left).child(findings);
        }
        let Some(model) = &self.model else {
            return left.child(if Catalog::builtin().default_for_symbol(self.symbol).is_some_and(|p| matches!(p.embedded.sim, EmbeddedSimBinding::Primitive { .. })) {
                "The bundled part uses a primitive simulation model. This wizard exports it without a model unless you choose a SPICE file."
            } else {
                "This component will be skipped during simulation."
            });
        };
        let mut preview = model.text.chars().take(900).collect::<String>();
        if preview.len() < model.text.len() {
            preview.push_str("\n… (preview truncated)");
        }
        left = left.child(model.entry.clone()).child(
            div()
                .rounded(px(8.))
                .bg(color(theme(cx).bg_raised))
                .p(px(12.))
                .font_family("Source Code Pro")
                .text_size(px(12.))
                .child(preview),
        );
        if self.selected_entry.is_some() {
            left = left.child("Model files do not carry a supply-pin declaration. Check supply connections before simulation.");
        }
        let mut right = column().flex_1().child(
            row()
                .justify_between()
                .child("Model terminal")
                .child("Symbol pin"),
        );
        let bad_mapping = self.mapping_issue();
        for (i, port) in model.ports.clone().into_iter().enumerate() {
            let label = self.pins.get(self.order[i]).map_or_else(
                || "Choose pin".to_string(),
                |p| format!("{}   {}", p.number, p.name.read(cx).text()),
            );
            right = right.child(
                row().justify_between().child(port).child(
                    div()
                        .border_1()
                        .rounded(px(7.))
                        .border_color(color(if bad_mapping == Some(i) {
                            theme(cx).mark_conflict
                        } else {
                            theme(cx).rule
                        }))
                        .child(
                            self.button(nav, Control::Map(i), label, cx)
                                .width(px(180.))
                                .icon("chevron-down"),
                        ),
                ),
            );
        }
        right = match self.draft(cx) {
            Ok(_) => right.child("All terminals mapped"),
            Err(e) => right.child(issue(&e, cx)),
        };
        if let Some((terminal, pin)) = self.mapping_fix() {
            let label = format!(
                "Use pin {} for {}",
                self.pins[pin].number,
                self.model.as_ref().unwrap().ports[terminal]
            );
            right = right.child(self.button(nav, Control::Assign(terminal, pin), label, cx));
        }
        row().items_start().gap(px(28.)).child(left).child(right)
    }
}
impl Render for Wizard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let mut nav = Navigation::default();
        let mut card = dialog_card("component-wizard", "Create component", t)
            .when(self.busy, |card| {
                card.track_focus(&self.anchor).tab_stop(false)
            })
            .w(px(920.))
            .max_w(px(920.))
            .h(px(f32::from(window.viewport_size().height).min(648.) - 32.))
            .bg(color(t.bg_sheet))
            .text_color(color(t.text_primary))
            .text_size(px(14.))
            .child(
                row()
                    .child(
                        Icon::new(UI_CHIP_WIZARD)
                            .size(px(20.))
                            .color(t.text_primary),
                    )
                    .child(heading("Create component"))
                    .child(div().flex_1())
                    .child(
                        crate::widgets::IconButton::new("wizard-close", "x")
                            .aria_label("Close component wizard")
                            .disabled(self.busy)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    ),
            );
        if let Some(path) = &self.saved {
            card = card.child(
                column()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new("circle-check")
                            .size(px(50.))
                            .color(t.text_primary),
                    )
                    .child(heading("Component exported"))
                    .child(path.display().to_string())
                    .child(if self.model.is_some() {
                        "The archive contains part.toml and model.lib."
                    } else {
                        "The archive contains part.toml."
                    })
                    .child("This component has not been added to a parts library.")
                    .child("To use it in a design, copy it into a parts library folder.")
                    .child(self.button(&mut nav, Control::Reveal, "Show in folder", cx)),
            );
        } else {
            let mut steps = row();
            for (i, (name, _, _)) in STEPS.iter().enumerate() {
                let label = format!("{}   {name}", i + 1);
                if i < self.step && self.choice.is_none() {
                    steps = steps.child(
                        self.button(&mut nav, Control::Step(i), label, cx)
                            .plain()
                            .icon("check")
                            .width(px(162.)),
                    );
                } else {
                    steps = steps.child(
                        div()
                            .w(px(162.))
                            .p(px(8.))
                            .rounded(px(8.))
                            .text_center()
                            .when(i == self.step, |d| {
                                d.bg(color(t.bg_raised)).font_weight(FontWeight::SEMIBOLD)
                            })
                            .child(label),
                    )
                }
            }
            let (_, title, help) = STEPS[self.step];
            let content = self.page(&mut nav, cx);
            let scroll = div()
                .id(format!("wizard-page-{}-{:?}", self.step, self.choice))
                .h_full()
                .flex_1()
                .min_w_0()
                .overflow_y_scroll()
                .child(content);
            card = card
                .child(steps)
                .child(column().gap(px(5.)).child(heading(title)).child(help))
                .child(
                    row()
                        .flex_1()
                        .min_h_0()
                        .items_start()
                        .gap(px(30.))
                        .child(scroll)
                        .when(self.step != 3, |d| d.child(self.preview(cx))),
                );
        }
        if let Some(error) = &self.error {
            card = card.child(issue(error, cx));
        }
        let mut footer = row().border_t_1().border_color(color(t.rule)).pt(px(12.));
        if self.busy {
            footer = footer.child(div().flex_1()).child(self.button(
                &mut nav,
                Control::Next,
                "Working…",
                cx,
            ))
        } else if self.choice.is_some() {
            footer = footer.child(self.button(&mut nav, Control::Dismiss, "Back", cx))
        } else {
            if self.saved.is_none() {
                footer = footer.child(self.button(&mut nav, Control::Cancel, "Cancel", cx));
            }
            footer = footer.child(div().flex_1());
            if self.step > 0 && self.saved.is_none() {
                footer = footer.child(self.button(&mut nav, Control::Back, "Back", cx))
            }
            let label = match self.step {
                4 => "Export .opart",
                5 => "Done",
                _ => "Continue",
            };
            footer = footer.child(
                self.button(&mut nav, Control::Next, label, cx)
                    .primary()
                    .min_width(px(110.)),
            );
        }
        let (handles, commands): (Vec<_>, Vec<_>) = nav.0.into_iter().unzip();
        // A removed or newly disabled control must never leave focus detached from the
        // modal dispatch tree. While busy, every action is disabled; the card is an anchor.
        if self.busy {
            if !self.anchor.is_focused(window) {
                window.focus(&self.anchor, cx);
            }
        } else if !handles.is_empty()
            && (self.refocus || !handles.iter().any(|handle| handle.is_focused(window)))
        {
            self.refocus = false;
            let first = commands
                .iter()
                .position(|c| !matches!(c, Control::Step(_)))
                .unwrap_or(0);
            window.focus(&handles[first], cx);
        }
        let run = cx.weak_entity();
        let cancel = run.clone();
        attach_dialog_nav(
            card.child(footer),
            handles,
            0,
            move |i, cx| {
                let _ = run.update(cx, |this, cx| this.act(commands[i], cx));
            },
            move |cx| {
                let _ = cancel.update(cx, |this, cx| this.cancel(cx));
            },
        )
    }
}
