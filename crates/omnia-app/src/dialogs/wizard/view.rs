use super::*;
use crate::{
    assets::UI_CHIP_WIZARD,
    dialogs::{attach_dialog_nav, dialog_card},
    fonts,
    keymap::{NavDown, NavUp},
    parts::picker::symbol_category,
    shell::MODAL_PRIORITY,
    theme::{color, theme},
    widgets::{Icon, button::activation},
};
use gpui::{
    Anchor, BoxShadow, Div, ElementId, FontWeight, MouseDownEvent, Pixels, Render, Role, Stateful,
    Window, anchored, canvas, deferred, div, point, px, svg,
};
use omnia_symbols::SymbolClass;
use omnia_theme::Theme;

const STEPS: [(&str, &str, &str); 5] = [
    (
        "Details",
        "Component details",
        "Name the part and choose where it appears in the library.",
    ),
    (
        "Symbol",
        "Choose a symbol",
        "Select a built-in symbol with the right number of terminals.",
    ),
    (
        "Pins",
        "Define electrical pins",
        "Assign a name and electrical role to each symbol terminal.",
    ),
    (
        "Model",
        "Connect a model",
        "Match each SPICE terminal to a symbol pin.",
    ),
    (
        "Review",
        "Review component",
        "Check the component before you export it.",
    ),
];

fn row() -> Div {
    div().flex().flex_row().items_center().gap(px(12.))
}

fn column() -> Div {
    div().flex().flex_col().min_w_0()
}

fn field_label(text: &str, t: &Theme) -> Div {
    div()
        .font_family(fonts::UI)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.))
        .text_color(color(t.text_secondary))
        .child(text.to_owned())
}

fn focus_ring_shadow(t: &Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: color(t.focus_ring),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: false,
    }]
}

fn card_shadow(t: &Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: color(t.shadow),
        offset: point(px(0.), px(10.)),
        blur_radius: px(28.),
        spread_radius: px(0.),
        inset: false,
    }]
}

fn mapped_count_sentence(count: usize) -> String {
    match count {
        1 => "Pin is mapped.".to_owned(),
        2 => "Both pins are mapped.".to_owned(),
        3 => "All three pins are mapped.".to_owned(),
        4 => "All four pins are mapped.".to_owned(),
        5 => "All five pins are mapped.".to_owned(),
        n => format!("All {n} pins are mapped."),
    }
}

fn issue(selector: Option<&'static str>, message: &str, cx: &App) -> Div {
    let t = theme(cx);
    let mut r = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.))
        .font_family(fonts::UI)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(14.))
        .text_color(color(t.mark_conflict))
        .child(
            div()
                .flex_none()
                .pt(px(1.))
                .child(Icon::new("circle-x").size(px(17.)).color(t.mark_conflict)),
        )
        .child(div().flex_1().min_w_0().child(message.to_owned()));
    if let Some(sel) = selector {
        r = r.debug_selector(move || sel.to_owned());
    }
    r
}

fn cycle_focus(handles: &[FocusHandle], forward: bool, window: &mut Window, cx: &mut App) {
    if handles.is_empty() {
        return;
    }
    let next = match handles.iter().position(|h| h.is_focused(window)) {
        Some(idx) if forward => (idx + 1) % handles.len(),
        Some(idx) => (idx + handles.len() - 1) % handles.len(),
        None => 0,
    };
    window.focus(&handles[next], cx);
}

#[derive(Default)]
struct Navigation(Vec<(FocusHandle, Control)>);

struct ButtonStyle {
    primary: bool,
    width: Option<Pixels>,
    height: Pixels,
}

impl ButtonStyle {
    fn primary(width: Pixels) -> Self {
        Self {
            primary: true,
            width: Some(width),
            height: px(36.),
        }
    }

    fn secondary(width: Option<Pixels>) -> Self {
        Self {
            primary: false,
            width,
            height: px(36.),
        }
    }
}

struct ControlMeta {
    cmd: Control,
    aria: String,
    disabled: bool,
}

struct TriggerStyle {
    height: Pixels,
    invalid: bool,
}

impl Wizard {
    fn register_focus(
        &mut self,
        nav: &mut Navigation,
        cmd: Control,
        enabled: bool,
        cx: &Context<Self>,
    ) -> FocusHandle {
        let handle = self
            .focus
            .entry(cmd)
            .or_insert_with(|| cx.focus_handle())
            .clone();
        if enabled {
            nav.0.push((handle.clone(), cmd));
        }
        handle
    }

    fn interactive_control(
        &mut self,
        nav: &mut Navigation,
        meta: ControlMeta,
        base: Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let cmd = meta.cmd;
        let debug_id = format!("wizard-{cmd:?}");
        let id = ElementId::Name(debug_id.clone().into());
        let handle = self.register_focus(nav, cmd, !meta.disabled, cx);
        let t = theme(cx);
        let focus_shadow = focus_ring_shadow(t);
        let mut el = base
            .id(id.clone())
            .debug_selector(move || debug_id.clone())
            .role(Role::Button)
            .aria_label(meta.aria)
            .track_focus(&handle.tab_stop(!meta.disabled));
        if meta.disabled {
            el = el.cursor_default();
            activation(el, &id, None, window, cx)
        } else {
            el = el
                .cursor_pointer()
                .focus_visible(move |s| s.shadow(focus_shadow.clone()));
            let handler = cx.listener(move |this, _, _, cx| this.act(cmd, cx));
            activation(el, &id, Some(std::rc::Rc::new(handler)), window, cx)
        }
    }

    fn action_button(
        &mut self,
        nav: &mut Navigation,
        cmd: Control,
        label: impl Into<String>,
        style: ButtonStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let label = label.into();
        let disabled = self.busy || (cmd == Control::Next && !self.can_continue(cx));
        let t = theme(cx);
        let hug = style.width.is_none();
        let mut base = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .h(style.height)
            .px(px(16.))
            .rounded(px(8.))
            .font_family(fonts::UI)
            .text_size(px(13.))
            .when_some(style.width, |d, w| d.flex_none().w(w))
            // UD5: a hug-width button (a fix-it naming a model terminal, which can be any
            // length) shrinks to its row and truncates; the full label stays the accessible name.
            .when(hug, |d| d.flex_shrink_1().min_w_0().max_w_full());
        if disabled {
            base = base
                .bg(color(t.bg_raised))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color(t.text_secondary));
        } else if style.primary {
            base = base
                .bg(color(t.button_primary))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(t.button_on_primary))
                .hover(|s| s.opacity(0.9));
        } else {
            base = base
                .bg(color(t.bg_sheet))
                .border_1()
                .border_color(color(t.rule))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(t.text_primary))
                .hover(|s| s.bg(color(t.bg_raised)));
        }
        base = if hug {
            base.child(div().min_w_0().truncate().child(label.clone()))
        } else {
            base.child(label.clone())
        };
        self.interactive_control(
            nav,
            ControlMeta {
                cmd,
                aria: label,
                disabled,
            },
            base,
            window,
            cx,
        )
    }

    fn mode_chip(
        &mut self,
        nav: &mut Navigation,
        cmd: Control,
        label: &str,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = theme(cx);
        let base = div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(24.))
            .px(px(10.))
            .rounded(px(6.))
            .font_family(fonts::UI)
            .text_size(px(12.))
            .when(selected, |d| {
                d.bg(color(t.bg_raised))
                    .border_1()
                    .border_color(color(t.rule))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(t.text_primary))
            })
            .when(!selected, |d| {
                d.border_1()
                    .border_color(gpui::transparent_black())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(t.text_secondary))
                    .hover(|s| s.bg(color(t.bg_raised)).text_color(color(t.text_primary)))
            })
            .child(label.to_owned());
        self.interactive_control(
            nav,
            ControlMeta {
                cmd,
                aria: label.to_owned(),
                disabled: self.busy,
            },
            base,
            window,
            cx,
        )
    }

    fn dropdown_trigger(
        &mut self,
        nav: &mut Navigation,
        cmd: Control,
        label: impl Into<String>,
        style: TriggerStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let label = label.into();
        let t = theme(cx);
        let bounds_cell = self
            .trigger_bounds
            .entry(cmd)
            .or_insert_with(|| Rc::new(Cell::new(Bounds::default())))
            .clone();
        let base = div()
            .relative()
            .w_full()
            .min_w_0()
            .h(style.height)
            .px(px(12.))
            .rounded(px(8.))
            .bg(color(t.bg_raised))
            .border_1()
            .border_color(color(if style.invalid {
                t.mark_conflict
            } else {
                t.rule
            }))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .font_family(fonts::UI)
            .font_weight(FontWeight::NORMAL)
            .text_size(px(14.))
            .text_color(color(t.text_primary))
            .child(
                canvas(move |area, _, _| bounds_cell.set(area), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(div().flex_1().min_w_0().truncate().child(label.clone()))
            .child(
                div().flex_none().child(
                    Icon::new("chevron-down")
                        .size(px(14.))
                        .color(t.text_primary),
                ),
            );
        self.interactive_control(
            nav,
            ControlMeta {
                cmd,
                aria: label,
                disabled: self.busy,
            },
            base,
            window,
            cx,
        )
    }

    fn text_box(
        &self,
        nav: &mut Navigation,
        field: &Entity<TextField>,
        height: Pixels,
        mono: bool,
        invalid: bool,
        cx: &App,
    ) -> Div {
        let t = theme(cx);
        if !self.busy {
            nav.0.push((field.focus_handle(cx), Control::Next));
        }
        let selector = format!("wizard-text-{}", field.entity_id());
        div()
            .debug_selector(move || selector.clone())
            .w_full()
            .min_w_0()
            .h(height)
            .px(px(2.))
            .rounded(px(8.))
            .bg(color(t.bg_raised))
            .border_1()
            .border_color(color(if invalid { t.mark_conflict } else { t.rule }))
            .flex()
            .flex_row()
            .items_center()
            .font_family(if mono { fonts::MONO } else { fonts::UI })
            .font_weight(FontWeight::MEDIUM)
            .text_size(px(14.))
            .text_color(color(t.text_primary))
            .child(field.clone())
    }

    fn detail_field(
        &self,
        nav: &mut Navigation,
        label: &str,
        index: usize,
        mono: bool,
        cx: &App,
    ) -> Div {
        let t = theme(cx);
        let error = self.detail_error(index, cx);
        column()
            .flex_1()
            .gap(px(6.))
            .child(field_label(label, t))
            .child(self.text_box(nav, &self.fields[index], px(38.), mono, error.is_some(), cx))
            .when_some(error, |d, e| d.child(issue(None, e, cx)))
    }

    fn preview(&self, cx: &App) -> Div {
        let symbol = self.symbols.get(self.symbol);
        let friendly = symbol_category(symbol).1;
        let mut data = Vec::new();
        symbol
            .art
            .write_svg(symbol.art.view_box_size * 0.015, &mut data);
        let t = theme(cx);
        let mut drawing = div().relative().size(px(136.)).child(
            svg()
                .data(&data)
                .size_full()
                .text_color(color(t.text_primary)),
        );
        // Place terminal marks in the same square viewBox as the compiled symbol.
        let b = symbol.bounds;
        for (pin, definition) in symbol.pins.iter().zip(&self.pins) {
            let x = 136. * (pin.at.x - b.min.x) as f32 / (b.max.x - b.min.x).max(1) as f32;
            let y = 136. * (pin.at.y - b.min.y) as f32 / (b.max.y - b.min.y).max(1) as f32;
            drawing = drawing.child(
                div()
                    .absolute()
                    .left(px(x - 4.))
                    .top(px(y - 4.))
                    .size(px(8.))
                    .rounded_full()
                    .bg(color(t.text_primary)),
            );
            if symbol.pins.len() <= 6 {
                let raw = definition.name.read(cx).text().trim().to_owned();
                let short: String = raw.chars().take(5).collect();
                drawing = drawing.child(
                    div()
                        .absolute()
                        .left(px(if x < 68. { x - 72. } else { x + 12. }))
                        .top(px(y - 8.))
                        .w(px(60.))
                        .when(x < 68., |d| d.text_right())
                        .font_family(fonts::MONO)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(13.))
                        .text_color(color(t.text_secondary))
                        .truncate()
                        .child(format!("{}  {short}", pin.number)),
                );
            }
        }
        column()
            .w(px(364.))
            .h(px(267.))
            .flex_none()
            .rounded(px(12.))
            .bg(color(t.bg_raised))
            .border_1()
            .border_color(color(t.rule))
            .child(
                row()
                    .px(px(18.))
                    .pt(px(15.))
                    .justify_between()
                    .child(
                        div()
                            .font_family(fonts::UI)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.))
                            .text_color(color(t.text_primary))
                            .child("Symbol preview"),
                    )
                    .child(
                        div()
                            .font_family(fonts::MONO)
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(13.))
                            .text_color(color(t.text_secondary))
                            .child(format!("{}1", self.value(1, cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(drawing),
            )
            .child(div().w_full().h(px(1.)).bg(color(t.rule)))
            .child(
                div()
                    .h(px(42.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(16.))
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(14.))
                    .text_color(color(t.text_primary))
                    .truncate()
                    .child(friendly),
            )
    }

    fn stepper(
        &mut self,
        nav: &mut Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let mut bar = div()
            .w_full()
            .h(px(74.))
            .flex_none()
            .px(px(24.))
            .border_b_1()
            .border_color(color(t.rule))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.));
        for (i, (name, _, _)) in STEPS.iter().enumerate() {
            let active = i == self.step;
            let done = i < self.step;
            let badge = div()
                .size(px(24.))
                .flex_none()
                .rounded_full()
                .border_1()
                .border_color(color(t.rule))
                .flex()
                .items_center()
                .justify_center()
                .font_family(fonts::UI)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(12.))
                .map(|d| {
                    if active {
                        d.bg(color(t.button_primary))
                            .text_color(color(t.button_on_primary))
                            .child(format!("{}", i + 1))
                    } else if done {
                        d.bg(color(t.bg_sheet))
                            .child(Icon::new("check").size(px(12.)).color(t.text_primary))
                    } else {
                        d.bg(color(t.bg_sheet))
                            .text_color(color(t.text_secondary))
                            .child(format!("{}", i + 1))
                    }
                });
            let label = div()
                .font_family(fonts::UI)
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_size(px(14.))
                .text_color(color(if active || done {
                    t.text_primary
                } else {
                    t.text_secondary
                }))
                .child(*name);
            let mut pill = div()
                .w(px(166.))
                .h(px(38.))
                .flex_none()
                .px(px(10.))
                .rounded(px(9.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .when(active, |d| d.bg(color(t.bg_raised)))
                .child(badge)
                .child(label);
            if i + 1 < STEPS.len() {
                pill = pill
                    .child(div().flex_1())
                    .child(div().w(px(24.)).h(px(1.)).flex_none().bg(color(t.rule)));
            }
            if done {
                let pill = pill.hover(|s| s.bg(color(t.bg_raised)));
                bar = bar.child(self.interactive_control(
                    nav,
                    ControlMeta {
                        cmd: Control::Step(i),
                        aria: format!("Step {} {name}", i + 1),
                        disabled: self.busy,
                    },
                    pill,
                    window,
                    cx,
                ));
            } else {
                bar = bar.child(pill);
            }
        }
        bar
    }

    fn details_page(
        &mut self,
        nav: &mut Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let category_error = self.detail_error(3, cx);
        let category_value = self.value(3, cx);
        let category_trigger = self.dropdown_trigger(
            nav,
            Control::Category,
            category_value,
            TriggerStyle {
                height: px(38.),
                invalid: category_error.is_some(),
            },
            window,
            cx,
        );
        column()
            .w_full()
            .gap(px(16.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(16.))
                    .child(self.detail_field(nav, "Name", 0, false, cx))
                    .child(
                        div()
                            .w(px(100.))
                            .flex_none()
                            .child(self.detail_field(nav, "Prefix", 1, false, cx)),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(16.))
                    .child(self.detail_field(nav, "Part ID", 2, true, cx))
                    .child(
                        column()
                            .w(px(224.))
                            .flex_none()
                            .gap(px(6.))
                            .child(field_label("Category", t))
                            .child(category_trigger)
                            .when_some(category_error, |d, e| d.child(issue(None, e, cx))),
                    ),
            )
            .child(self.detail_field(nav, "Description", 4, false, cx))
    }

    fn symbol_page(
        &mut self,
        nav: &mut Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let search_box = self.text_box(nav, &self.fields[5], px(38.), false, false, cx);
        let query = self.value(5, cx).to_lowercase();
        let lib = self.symbols.clone();
        let mut matches: Vec<_> = lib
            .iter()
            .filter(|s| {
                if s.class != SymbolClass::Component {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                let (cat, label) = symbol_category(s);
                label.to_lowercase().contains(&query)
                    || s.name.to_lowercase().contains(&query)
                    || cat.to_lowercase().contains(&query)
            })
            .collect();
        matches.sort_by_key(|s| (symbol_category(s).1, s.id.0));

        let mut list = div()
            .id("wizard-symbol-list")
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.));
        if matches.is_empty() {
            list = list.child(
                div()
                    .py(px(12.))
                    .font_family(fonts::UI)
                    .text_size(px(14.))
                    .text_color(color(t.text_secondary))
                    .child("No matching symbols. Try a shorter name."),
            );
        } else {
            for s in matches {
                let selected = self.symbol == s.id;
                let friendly = symbol_category(s).1;
                let pins_label = if s.pins.len() == 1 {
                    "1 pin".to_owned()
                } else {
                    format!("{} pins", s.pins.len())
                };
                let row_div = div()
                    .w_full()
                    .h(px(44.))
                    .flex_none()
                    .px(px(14.))
                    .rounded(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .when(selected, |d| {
                        d.bg(color(t.bg_raised))
                            .border_1()
                            .border_color(color(t.rule))
                    })
                    .when(!selected, |d| {
                        d.border_1()
                            .border_color(gpui::transparent_black())
                            .hover(|st| st.bg(color(t.bg_raised)))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(fonts::UI)
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_size(px(14.))
                            .text_color(color(t.text_primary))
                            .child(friendly),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(fonts::UI)
                            .font_weight(FontWeight::NORMAL)
                            .text_size(px(13.))
                            .text_color(color(t.text_secondary))
                            .child(pins_label),
                    )
                    .child(
                        div()
                            .w(px(18.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_end()
                            .when(selected, |d| {
                                d.child(Icon::new("check").size(px(14.)).color(t.text_primary))
                            }),
                    );
                list = list.child(self.interactive_control(
                    nav,
                    ControlMeta {
                        cmd: Control::Symbol(s.id),
                        aria: friendly.to_owned(),
                        disabled: self.busy,
                    },
                    row_div,
                    window,
                    cx,
                ));
            }
        }
        column()
            .w_full()
            .h_full()
            .min_h_0()
            .gap(px(14.))
            .child(
                column()
                    .w_full()
                    .gap(px(6.))
                    .child(field_label("Search symbols", t))
                    .child(search_box),
            )
            .child(list)
    }

    fn pins_page(
        &mut self,
        nav: &mut Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let header = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .font_family(fonts::UI)
            .font_weight(FontWeight::MEDIUM)
            .text_size(px(13.))
            .text_color(color(t.text_secondary))
            .child(div().w(px(80.)).flex_none().child("Pin"))
            .child(div().w(px(148.)).flex_none().child("Name"))
            .child(div().flex_1().child("Role"));
        let mut rows = div()
            .id("wizard-pins-list")
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(14.));
        for index in 0..self.pins.len() {
            let number = self.pins[index].number;
            let name_field = self.pins[index].name.clone();
            let role = self.pins[index].role;
            let invalid = name_field.read(cx).text().trim().is_empty();
            let role_trigger = self.dropdown_trigger(
                nav,
                Control::Role(index),
                role_label(role),
                TriggerStyle {
                    height: px(40.),
                    invalid: false,
                },
                window,
                cx,
            );
            rows =
                rows.child(
                    column()
                        .w_full()
                        .gap(px(6.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(80.))
                                        .flex_none()
                                        .font_family(fonts::MONO)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_size(px(14.))
                                        .text_color(color(t.text_primary))
                                        .child(number),
                                )
                                .child(div().w(px(132.)).mr(px(16.)).flex_none().child(
                                    self.text_box(nav, &name_field, px(40.), false, invalid, cx),
                                ))
                                .child(div().flex_1().min_w_0().child(role_trigger)),
                        )
                        .when(invalid, |d| {
                            d.child(
                                div()
                                    .pl(px(80.))
                                    .child(issue(None, "Enter a pin name.", cx)),
                            )
                        }),
                );
        }
        column()
            .w_full()
            .h_full()
            .min_h_0()
            .gap(px(12.))
            .child(header)
            .child(rows)
            .child(
                div()
                    .pt(px(4.))
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::NORMAL)
                    .text_size(px(13.))
                    .text_color(color(t.text_secondary))
                    .child("Pin numbers follow the selected symbol."),
            )
    }

    fn model_page(
        &mut self,
        nav: &mut Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let has_builtin = Catalog::builtin()
            .default_for_symbol(self.symbol)
            .is_some_and(|p| {
                matches!(
                    p.embedded.sim,
                    EmbeddedSimBinding::Model { .. } | EmbeddedSimBinding::Subckt { .. }
                )
            });
        let unmodelled_selected =
            self.refused.is_none() && self.model.is_none() && self.selected_entry.is_none();
        let builtin_selected = self.model.is_some() && self.selected_entry.is_none();

        let file_label = if let Some(refused) = &self.refused {
            refused.file_name.clone()
        } else if let Some(model) = &self.model {
            model.file_name.clone()
        } else if let Some(models) = &self.models {
            models.file_name.clone()
        } else {
            "No model".to_owned()
        };
        let multi_entry = self.models.as_ref().is_some_and(|m| m.entries.len() > 1);
        let file_box = {
            let inner = div()
                .flex_1()
                .min_w_0()
                .h(px(38.))
                .px(px(12.))
                .rounded(px(8.))
                .bg(color(t.bg_raised))
                .border_1()
                .border_color(color(t.rule))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .font_family(fonts::MONO)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(14.))
                .text_color(color(if self.model.is_none() && self.refused.is_none() {
                    t.text_secondary
                } else {
                    t.text_primary
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(file_label.clone()),
                )
                .when(multi_entry, |d| {
                    d.child(
                        div().flex_none().child(
                            Icon::new("chevron-down")
                                .size(px(14.))
                                .color(t.text_primary),
                        ),
                    )
                });
            if multi_entry {
                self.interactive_control(
                    nav,
                    ControlMeta {
                        cmd: Control::ModelBrowser,
                        aria: format!("Choose SPICE model in {file_label}"),
                        disabled: self.busy,
                    },
                    inner,
                    window,
                    cx,
                )
                .into_any_element()
            } else {
                inner.into_any_element()
            }
        };

        let browse_btn = self.action_button(
            nav,
            Control::Browse,
            "Browse…",
            ButtonStyle::secondary(Some(px(112.))),
            window,
            cx,
        );
        let mut mode_strip =
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(self.mode_chip(
                    nav,
                    Control::Unmodelled,
                    "No model",
                    unmodelled_selected,
                    window,
                    cx,
                ));
        if has_builtin {
            mode_strip = mode_strip.child(self.mode_chip(
                nav,
                Control::Builtin,
                "Use built-in",
                builtin_selected,
                window,
                cx,
            ));
        }

        let (source_title, source_tag, source_tag_conflict, source_body) = if let Some(refused) =
            &self.refused
        {
            (
                refused.file_name.clone(),
                "Refused",
                true,
                refused.preview.clone(),
            )
        } else if let Some(model) = &self.model {
            let mut preview = model.text.chars().take(900).collect::<String>();
            if preview.len() < model.text.len() {
                preview.push_str("\n… (preview truncated)");
            }
            (model.entry.clone(), "SPICE", false, preview)
        } else {
            let message = if Catalog::builtin()
                .default_for_symbol(self.symbol)
                .is_some_and(|p| matches!(p.embedded.sim, EmbeddedSimBinding::Primitive { .. }))
            {
                "The bundled part uses a primitive simulation model. This wizard exports it without a model unless you choose a SPICE file."
            } else {
                "This component will be skipped during simulation."
            };
            ("No model".to_owned(), "Skipped", false, message.to_owned())
        };

        let source_card = div()
            .w_full()
            .flex_1()
            .min_h(px(140.))
            .max_h(px(184.))
            .rounded(px(10.))
            .bg(color(t.bg_raised))
            .border_1()
            .border_color(color(t.rule))
            .p(px(15.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(fonts::UI)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.))
                            .text_color(color(t.text_primary))
                            .child(source_title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(fonts::UI)
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(12.))
                            .text_color(color(if source_tag_conflict {
                                t.mark_conflict
                            } else {
                                t.text_secondary
                            }))
                            .child(source_tag),
                    ),
            )
            .child(
                div()
                    .id("wizard-spice-source")
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(self.model.is_some() || self.refused.is_some(), |d| {
                        d.font_family(fonts::MONO)
                            .font_weight(FontWeight::NORMAL)
                            .text_size(px(13.))
                            .text_color(color(t.text_primary))
                    })
                    .when(self.model.is_none() && self.refused.is_none(), |d| {
                        d.font_family(fonts::UI)
                            .font_weight(FontWeight::NORMAL)
                            .text_size(px(13.))
                            .text_color(color(t.text_secondary))
                    })
                    .child(source_body),
            );

        let mut left = column()
            .w(px(426.))
            .h_full()
            .min_h_0()
            .flex_none()
            .gap(px(8.))
            .child(field_label("Model file", t))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(file_box)
                    .child(browse_btn),
            )
            .child(mode_strip)
            .child(source_card);
        if self.selected_entry.is_some() && self.refused.is_none() {
            left = left.child(
                div()
                    .w_full()
                    .min_w_0()
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::NORMAL)
                    .text_size(px(12.))
                    .text_color(color(t.text_secondary))
                    .child(
                        "Model files do not carry a supply-pin declaration. Check supply connections before simulation.",
                    ),
            );
        }

        let right = if let Some(refused) = &self.refused {
            let findings = refused.findings.clone();
            let mut panel = column()
                .flex_1()
                .min_w_0()
                .pt(px(20.))
                .gap(px(14.))
                .child(issue(None, "This model file can't be used.", cx));
            let mut list = column()
                .w_full()
                .min_w_0()
                .gap(px(4.))
                .font_family(fonts::UI)
                .font_weight(FontWeight::NORMAL)
                .text_size(px(13.))
                .text_color(color(t.text_primary));
            for finding in findings {
                list = list.child(div().w_full().min_w_0().child(finding));
            }
            panel = panel
                .child(list)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .font_family(fonts::UI)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(px(13.))
                        .text_color(color(t.text_secondary))
                        .child(
                            "A model file must be self-contained, at most 2 MiB, and have one terminal for each symbol pin.",
                        ),
                )
                .child(
                    div().pt(px(4.)).child(self.action_button(
                        nav,
                        Control::RetryBrowse,
                        "Choose another file",
                        ButtonStyle::secondary(Some(px(186.))),
                        window,
                        cx,
                    )),
                );
            panel
        } else if let Some(model) = &self.model {
            let ports = model.ports.clone();
            let bad_mapping = self.mapping_issue();
            let draft_result = self.draft(cx);
            let fix = self.mapping_fix();
            let mut mapping_rows = div()
                .id("wizard-mapping-rows")
                .w_full()
                .max_h(px(180.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(14.));
            for (i, port) in ports.iter().enumerate() {
                let label = self.pins.get(self.order[i]).map_or_else(
                    || "Choose pin".to_owned(),
                    |p| format!("{}   {}", p.number, p.name.read(cx).text()),
                );
                let trigger = self.dropdown_trigger(
                    nav,
                    Control::Map(i),
                    label,
                    TriggerStyle {
                        height: px(38.),
                        invalid: bad_mapping == Some(i),
                    },
                    window,
                    cx,
                );
                mapping_rows = mapping_rows.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(
                            div()
                                .w(px(168.))
                                .flex_none()
                                .pr(px(12.))
                                .truncate()
                                .font_family(fonts::UI)
                                .font_weight(FontWeight::NORMAL)
                                .text_size(px(14.))
                                .text_color(color(t.text_primary))
                                .child(port.clone()),
                        )
                        .child(div().flex_1().min_w_0().child(trigger)),
                );
            }
            let mut panel = column()
                .flex_1()
                .min_w_0()
                .gap(px(10.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(
                            div()
                                .w(px(168.))
                                .flex_none()
                                .child(field_label("Model terminal", t)),
                        )
                        .child(div().flex_1().child(field_label("Symbol pin", t))),
                )
                .child(mapping_rows);
            panel = match draft_result {
                Ok(_) => panel.child(
                    div()
                        .pt(px(10.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .font_family(fonts::UI)
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(14.))
                        .text_color(color(t.text_primary))
                        .child(Icon::new("check").size(px(14.)).color(t.text_primary))
                        .child(mapped_count_sentence(ports.len())),
                ),
                Err(e) => {
                    let mut err_col = column()
                        .w_full()
                        .min_w_0()
                        .pt(px(8.))
                        .gap(px(12.))
                        .child(issue(Some("wizard-mapping-issue"), &e, cx));
                    if let Some((terminal, pin)) = fix {
                        let label =
                            format!("Use pin {} for {}", self.pins[pin].number, ports[terminal]);
                        err_col = err_col.child(div().w_full().min_w_0().flex().flex_row().child(
                            self.action_button(
                                nav,
                                Control::Assign(terminal, pin),
                                label,
                                ButtonStyle::secondary(None),
                                window,
                                cx,
                            ),
                        ));
                    }
                    panel.child(err_col)
                }
            };
            panel
        } else {
            column().flex_1().min_w_0().pt(px(20.)).child(
                div()
                    .w_full()
                    .min_w_0()
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::NORMAL)
                    .text_size(px(14.))
                    .text_color(color(t.text_secondary))
                    .child("Export without a simulation model, or choose a SPICE file to map terminals."),
            )
        };

        div()
            .w_full()
            .h_full()
            .min_h_0()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(38.))
            .child(left)
            .child(right)
    }

    fn review_page(&self, cx: &App) -> Div {
        let t = theme(cx);
        let symbol = self.symbols.get(self.symbol);
        let pins_summary = self
            .pins
            .iter()
            .map(|p| format!("{} {}", p.number, p.name.read(cx).text()))
            .collect::<Vec<_>>()
            .join("   ");
        let roles_summary = self
            .pins
            .iter()
            .map(|p| format!("{} {}", p.number, role_name(p.role)))
            .collect::<Vec<_>>()
            .join("   ");
        let model_summary = match &self.model {
            Some(m) => format!("{}, saved as model.lib", m.entry),
            None => "No simulation model".to_owned(),
        };
        let licence_summary = self
            .model
            .as_ref()
            .and_then(|m| m.license.as_ref())
            .map_or_else(
                || "Not stated".to_owned(),
                |l| {
                    let spdx = l["spdx"].as_str().unwrap_or_default();
                    l["source"].as_str().map_or_else(
                        || spdx.to_owned(),
                        |source| {
                            let file = Path::new(source)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(source);
                            format!("{spdx}, from {file}")
                        },
                    )
                },
            );
        let rows = [
            ("Name", self.value(0, cx)),
            ("Part ID", self.value(2, cx)),
            ("Category", self.value(3, cx)),
            ("Symbol", format!("{} (built-in)", symbol.name)),
            ("Pins", pins_summary),
            ("Roles", roles_summary),
            ("Model", model_summary),
            ("Licence", licence_summary),
        ];
        let mut table = div()
            .id("wizard-review-summary")
            .track_scroll(&self.review_scroll)
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for (label, value) in rows {
            let wrappable = matches!(label, "Pins" | "Roles");
            table = table.child(
                div()
                    .w_full()
                    .min_h(px(30.))
                    .when(!wrappable, |d| d.h(px(30.)).items_center())
                    .when(wrappable, |d| {
                        d.py(px(4.)).line_height(px(20.)).items_start()
                    })
                    .flex_none()
                    .border_b_1()
                    .border_color(color(t.rule))
                    .flex()
                    .flex_row()
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(14.))
                    .child(
                        div()
                            .w(px(130.))
                            .flex_none()
                            .text_color(color(t.text_secondary))
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(!wrappable, |d| d.truncate())
                            .text_color(color(t.text_primary))
                            .child(value),
                    ),
            );
        }
        table = table.child(
            div()
                .pt(px(16.))
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .font_family(fonts::UI)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(14.))
                .text_color(color(t.text_primary))
                .child(Icon::new("check").size(px(14.)).color(t.text_primary))
                .child(format!("Ready to export {}.opart", self.value(2, cx))),
        );
        div()
            .w_full()
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(table)
    }

    fn render_dropdown(
        &mut self,
        trigger: Control,
        nav: &mut Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (impl IntoElement, Option<usize>) {
        let t = theme(cx);
        let bounds = self
            .trigger_bounds
            .get(&trigger)
            .map(|cell| cell.get())
            .unwrap_or_default();
        let width = if bounds.size.width > px(0.) {
            bounds.size.width
        } else {
            px(224.)
        };
        let options: Vec<(Control, String, bool)> = match trigger {
            Control::Category => {
                let current = self.value(3, cx);
                self.categories
                    .iter()
                    .enumerate()
                    .map(|(i, label)| {
                        (Control::ChooseCategory(i), label.clone(), *label == current)
                    })
                    .collect()
            }
            Control::Role(index) => {
                let current = self.pins[index].role;
                ROLES
                    .iter()
                    .enumerate()
                    .map(|(r, (role, _, label))| {
                        (
                            Control::ChooseRole(index, r),
                            (*label).to_owned(),
                            *role == current,
                        )
                    })
                    .collect()
            }
            Control::Map(index) => {
                let current = self.order[index];
                self.pins
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.role != PinRole::NoConnect)
                    .map(|(j, p)| {
                        (
                            Control::Assign(index, j),
                            format!("{}   {}", p.number, p.name.read(cx).text()),
                            j == current,
                        )
                    })
                    .collect()
            }
            _ => Vec::new(),
        };

        let mut selected_index = None;
        let mut list = div()
            .id("wizard-dropdown-scroll")
            .w_full()
            .max_h(px(220.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(1.));
        for (option_idx, (cmd, label, selected)) in options.into_iter().enumerate() {
            if selected {
                selected_index = Some(option_idx);
            }
            let item = div()
                .w_full()
                .h(px(34.))
                .flex_none()
                .px(px(10.))
                .rounded(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .font_family(fonts::UI)
                .font_weight(FontWeight::NORMAL)
                .text_size(px(14.))
                .text_color(color(t.text_primary))
                .when(selected, |d| d.bg(color(t.bg_raised)))
                .when(!selected, |d| d.hover(|s| s.bg(color(t.bg_raised))))
                .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                .when(selected, |d| {
                    d.child(Icon::new("check").size(px(14.)).color(t.text_primary))
                });
            list = list.child(self.interactive_control(
                nav,
                ControlMeta {
                    cmd,
                    aria: label,
                    disabled: false,
                },
                item,
                window,
                cx,
            ));
        }

        let panel = div()
            .id("wizard-dropdown")
            .debug_selector(|| "wizard-dropdown".to_owned())
            .role(Role::Menu)
            .occlude()
            .w(width)
            .rounded(px(10.))
            .bg(color(t.bg_sheet))
            .border_1()
            .border_color(color(t.rule))
            .p(px(4.))
            .shadow(card_shadow(t))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(list);

        let anchor = if bounds.size.width > px(0.) {
            anchored()
                .anchor(Anchor::TopLeft)
                .position(point(bounds.left(), bounds.bottom() + px(3.)))
                .snap_to_window_with_margin(px(8.))
                .child(panel)
        } else {
            anchored()
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(panel)
        };
        // UD5, UINV13: a transparent window-sized backdrop under the menu takes every click
        // outside it. The click only dismisses the menu (focus returns to the trigger); it never
        // reaches the control beneath, so a footer button does not fire and a text field does
        // not take focus that the dismissal then moves back. Clicking the trigger closes it too.
        let viewport = window.viewport_size();
        let backdrop = div()
            .id("wizard-dropdown-backdrop")
            .debug_selector(|| "wizard-dropdown-backdrop".to_owned())
            .w(viewport.width)
            .h(viewport.height)
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.act(Control::Dismiss, cx);
            }))
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(anchor);
        (
            deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(point(px(0.), px(0.)))
                    .child(backdrop),
            )
            .with_priority(MODAL_PRIORITY + 1),
            selected_index,
        )
    }

    fn render_model_browser(
        &mut self,
        nav: &mut Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Stateful<Div>, Option<usize>) {
        let t = theme(cx);
        let (models, entry_summaries, selected_entry) = {
            let browser = self
                .model_browser
                .as_ref()
                .expect("model browser requires open browser state");
            (
                browser.models.clone(),
                browser.entries.clone(),
                browser.selected,
            )
        };
        let mut entries = div()
            .id("wizard-model-browser-list")
            .w_full()
            .max_h(px(184.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(6.));
        for (i, ((_, name), summary)) in models.entries.iter().zip(entry_summaries).enumerate() {
            let selected = selected_entry == i;
            let row_div = div()
                .w_full()
                .h(px(54.))
                .flex_none()
                .px(px(14.))
                .rounded(px(8.))
                .bg(color(t.bg_raised))
                .border_1()
                .border_color(color(t.rule))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(16.))
                .child(
                    div()
                        .w(px(190.))
                        .flex_none()
                        .truncate()
                        .font_family(fonts::MONO)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(14.))
                        .text_color(color(t.text_primary))
                        .child(name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(fonts::UI)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(px(14.))
                        .text_color(color(t.text_secondary))
                        .child(summary.note),
                )
                .child(
                    div()
                        .w(px(18.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_end()
                        .when(selected, |d| {
                            d.child(Icon::new("check").size(px(14.)).color(t.text_primary))
                        }),
                );
            entries = entries.child(self.interactive_control(
                nav,
                ControlMeta {
                    cmd: Control::Entry(i),
                    aria: name.clone(),
                    disabled: self.busy,
                },
                row_div,
                window,
                cx,
            ));
        }

        let cancel_btn = self.action_button(
            nav,
            Control::Dismiss,
            "Cancel",
            ButtonStyle::secondary(Some(px(86.))),
            window,
            cx,
        );
        let use_btn = self.action_button(
            nav,
            Control::UseModel,
            "Use model",
            ButtonStyle::primary(px(144.)),
            window,
            cx,
        );
        let card = div()
            .id("wizard-model-browser")
            .debug_selector(|| "wizard-model-browser".to_owned())
            .w(px(578.))
            .rounded(px(12.))
            .bg(color(t.bg_sheet))
            .border_1()
            .border_color(color(t.rule))
            .p(px(24.))
            .shadow(card_shadow(t))
            .flex()
            .flex_col()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(20.))
                    .text_color(color(t.text_primary))
                    .child("Choose a SPICE model"),
            )
            .child(
                div()
                    .pt(px(10.))
                    .pb(px(18.))
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(14.))
                    .text_color(color(t.text_secondary))
                    .truncate()
                    .child(models.file_name.clone()),
            )
            .child(entries)
            .child(
                div()
                    .pt(px(22.))
                    .w_full()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(10.))
                    .child(cancel_btn)
                    .child(use_btn),
            );

        // UD5, UINV13: the scrim occludes the wizard beneath it, so a click or scroll outside the
        // card only dismisses the browser and never reaches the footer or the step's controls.
        let overlay = div()
            .id("wizard-model-browser-scrim")
            .debug_selector(|| "wizard-model-browser-scrim".to_owned())
            .absolute()
            .inset_0()
            .rounded(px(16.))
            .bg(color(t.shadow))
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .on_any_mouse_down(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.act(Control::Dismiss, cx);
            }))
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(card);
        (overlay, Some(selected_entry))
    }

    fn exported_body(
        &mut self,
        path: &Path,
        nav: &mut Navigation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme(cx);
        let reveal_btn = self.action_button(
            nav,
            Control::Reveal,
            "Show in folder",
            ButtonStyle::secondary(Some(px(140.))),
            window,
            cx,
        );
        let done_btn = self.action_button(
            nav,
            Control::Next,
            "Done",
            ButtonStyle::primary(px(128.)),
            window,
            cx,
        );
        let archive_note = if self.model.is_some() {
            "The archive holds part.toml and model.lib. It is not added to a parts library."
        } else {
            "The archive holds part.toml. It is not added to a parts library."
        };
        column()
            .w_full()
            .flex_1()
            .items_center()
            .justify_center()
            .px(px(48.))
            .child(
                div()
                    .size(px(64.))
                    .rounded_full()
                    .bg(color(t.button_primary))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new("check").size(px(30.)).color(t.button_on_primary)),
            )
            .child(
                div()
                    .pt(px(28.))
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(28.))
                    .text_color(color(t.text_primary))
                    .child("Component exported"),
            )
            .child(
                div()
                    .pt(px(14.))
                    .w_full()
                    .text_center()
                    .font_family(fonts::MONO)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(16.))
                    .text_color(color(t.text_primary))
                    .child(path.display().to_string()),
            )
            .child(
                div()
                    .pt(px(24.))
                    .w_full()
                    .text_center()
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::NORMAL)
                    .text_size(px(14.))
                    .text_color(color(t.text_secondary))
                    .child(archive_note),
            )
            .child(
                div()
                    .pt(px(6.))
                    .w_full()
                    .text_center()
                    .font_family(fonts::UI)
                    .font_weight(FontWeight::NORMAL)
                    .text_size(px(14.))
                    .text_color(color(t.text_secondary))
                    .child("To use it in a design, copy it into a parts library folder."),
            )
            .child(
                div()
                    .pt(px(40.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(16.))
                    .child(reveal_btn)
                    .child(done_btn),
            )
    }
}

impl Render for Wizard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let mut main_nav = Navigation::default();
        let mut overlay_nav = Navigation::default();
        let modal_overlay_active = self.choice.is_some() || self.model_browser.is_some();

        let mut card = dialog_card("component-wizard", "Create component", t)
            .when(self.busy, |card| {
                card.track_focus(&self.anchor).tab_stop(false)
            })
            .relative()
            .w(px(920.))
            .max_w(px(920.))
            .h(px(f32::from(window.viewport_size().height).min(648.) - 32.))
            .p_0()
            .gap_0()
            .rounded(px(16.))
            .bg(color(t.bg_sheet))
            .text_color(color(t.text_primary))
            .font_family(fonts::UI)
            .text_size(px(14.))
            .child(
                div()
                    .w_full()
                    .h(px(62.))
                    .flex_none()
                    .pl(px(28.))
                    .pr(px(20.))
                    .border_b_1()
                    .border_color(color(t.rule))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        Icon::new(UI_CHIP_WIZARD)
                            .size(px(18.))
                            .color(t.text_primary),
                    )
                    .child(
                        div()
                            .font_family(fonts::UI)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(18.))
                            .text_color(color(t.text_primary))
                            .child("Create component"),
                    )
                    .child(div().flex_1())
                    .child(
                        crate::widgets::IconButton::new("wizard-close", "x")
                            .aria_label("Close component wizard")
                            .disabled(self.busy)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    ),
            );

        if let Some(path) = self.saved.clone() {
            card = card.child(self.exported_body(&path, &mut main_nav, window, cx));
        } else {
            let stepper = self.stepper(&mut main_nav, window, cx);
            let (_, title, help) = STEPS[self.step];
            let content = match self.step {
                0 => self.details_page(&mut main_nav, window, cx),
                1 => self.symbol_page(&mut main_nav, window, cx),
                2 => self.pins_page(&mut main_nav, window, cx),
                3 => self.model_page(&mut main_nav, window, cx),
                4 => self.review_page(cx),
                _ => column(),
            };
            let body = column()
                .w_full()
                .flex_1()
                .min_h_0()
                .px(px(32.))
                .pt(px(24.))
                .pb(px(16.))
                .child(
                    div()
                        .font_family(fonts::UI)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(23.))
                        .text_color(color(t.text_primary))
                        .child(title),
                )
                .child(
                    div()
                        .pt(px(6.))
                        .font_family(fonts::UI)
                        .font_weight(FontWeight::NORMAL)
                        .text_size(px(14.))
                        .text_color(color(t.text_secondary))
                        .child(help),
                )
                .child(
                    div()
                        .pt(px(22.))
                        .w_full()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(32.))
                        .child(div().flex_1().h_full().min_w_0().min_h_0().child(content))
                        .when(self.step != 3, |d| d.child(self.preview(cx))),
                );

            let mut footer = div()
                .w_full()
                .h(px(72.))
                .flex_none()
                .pl(px(26.))
                .pr(px(32.))
                .border_t_1()
                .border_color(color(t.rule))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(14.));
            if self.busy {
                footer = footer.child(div().flex_1()).child(self.action_button(
                    &mut main_nav,
                    Control::Next,
                    "Working…",
                    ButtonStyle::primary(px(110.)),
                    window,
                    cx,
                ));
            } else {
                footer = footer
                    .child(self.action_button(
                        &mut main_nav,
                        Control::Cancel,
                        "Cancel",
                        ButtonStyle::secondary(Some(px(88.))),
                        window,
                        cx,
                    ))
                    .child(div().flex_1());
                if self.step > 0 {
                    footer = footer.child(self.action_button(
                        &mut main_nav,
                        Control::Back,
                        "Back",
                        ButtonStyle::secondary(Some(px(90.))),
                        window,
                        cx,
                    ));
                }
                let (label, width) = if self.step == 4 {
                    ("Export .opart", px(164.))
                } else {
                    ("Continue", px(108.))
                };
                footer = footer.child(self.action_button(
                    &mut main_nav,
                    Control::Next,
                    label,
                    ButtonStyle::primary(width),
                    window,
                    cx,
                ));
            }

            card = card.child(stepper).child(body);
            if let Some(error) = &self.error {
                card = card.child(div().px(px(32.)).pb(px(10.)).child(issue(None, error, cx)));
            }
            card = card.child(footer);
        }

        let overlay_initial_focus = if let Some(trigger) = self.choice {
            let (dropdown, selected_index) =
                self.render_dropdown(trigger, &mut overlay_nav, window, cx);
            card = card.child(dropdown);
            selected_index
        } else if self.model_browser.is_some() {
            let (browser, selected_index) = self.render_model_browser(&mut overlay_nav, window, cx);
            card = card.child(browser);
            selected_index
        } else {
            None
        };

        let active_nav = if modal_overlay_active {
            overlay_nav
        } else {
            main_nav
        };
        let (handles, commands): (Vec<_>, Vec<_>) = active_nav.0.into_iter().unzip();
        // A removed or newly disabled control must never leave focus detached from the
        // modal dispatch tree. While busy, every action is disabled; the card is an anchor.
        if self.busy {
            if !self.anchor.is_focused(window) {
                window.focus(&self.anchor, cx);
            }
        } else if !handles.is_empty() {
            if let Some(target) = self.refocus_target.take()
                && let Some(pos) = commands.iter().position(|&c| c == target)
            {
                self.refocus = false;
                window.focus(&handles[pos], cx);
            } else if self.refocus || !handles.iter().any(|handle| handle.is_focused(window)) {
                self.refocus = false;
                let first = overlay_initial_focus
                    .filter(|&idx| idx < handles.len())
                    .or_else(|| commands.iter().position(|c| !matches!(c, Control::Step(_))))
                    .unwrap_or(0);
                window.focus(&handles[first], cx);
            }
        }
        let up_handles = handles.clone();
        let down_handles = handles.clone();
        let run = cx.weak_entity();
        let cancel = run.clone();
        attach_dialog_nav(
            card,
            handles,
            0,
            move |i, cx| {
                let _ = run.update(cx, |this, cx| this.act(commands[i], cx));
            },
            move |cx| {
                let _ = cancel.update(cx, |this, cx| this.cancel(cx));
            },
        )
        .on_action(move |_: &NavDown, window, cx| {
            cycle_focus(&down_handles, true, window, cx);
        })
        .on_action(move |_: &NavUp, window, cx| {
            cycle_focus(&up_handles, false, window, cx);
        })
    }
}
