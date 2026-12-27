//! First boot setup screen (`UD15`, `UK9`, `UQ9`, `UD1`, `UD3`, `UQ1`, `UQ12`, `UQ14`, `SQ6`,
//! `UINV1`, `UINV5`).
//!
//! Shown when the application launches without an existing `prefs.ron` and with no CLI file paths
//! (`UD15`). The window is frameless except for the window controls (`UD1`, `UK9`), has no menu
//! bar, and reuses the `Shell`-hosted [`crate::key_target::KeyTargetRouter`] outside any
//! `Workspace` (`UD3`, `UQ14`).
//!
//! Sections 1 and 2 are selectors for Appearance (`Graphite`, `Gray`, `Match system`, with live
//! previews in each theme) and Schematic symbols (`IEEE`, `IEC`, stored in [`Prefs`], `UQ12`).
//! Section 3 lists the built-in symbol library (`UQ9`) and a user library folder mounted
//! through [`omnia_parts::Catalog::mount_dir`] (`PQ4`). Section 4 selects
//! the default simulator (`ngspice` `stable` with an off-UI-thread `STC-lin-01` self-test on this
//! machine, or `RIS-C` `preview`, `SQ6`, `D8`). Accepting via `"Start designing"` or `Enter`
//! emits [`FirstBootEvent::Accept`] so [`crate::Shell`] persists `prefs.ron`, activates the
//! chosen theme, and transitions to `Home`.
//!
//! Every colour comes from `omnia-theme` tokens via [`crate::theme::color`] (`UINV1`).

use crate::{
    actions::{EngineChoice, KeyContext, Quit},
    chrome::title_bar::{
        self, TITLE_BAR_HEIGHT, WINDOW_CONTROL_ICON, WINDOW_CONTROL_MARGIN, WINDOW_CONTROL_PITCH,
        WindowControl,
    },
    fonts,
    keymap::{NavConfirm, NavLeft, NavRight},
    parts::mount_parts_dir,
    persist::{Prefs, SimEngineFile, SymbolStyle},
    sim::selftest::{self, SelfTestOverride, SelfTestStatus},
    theme::{self, ActiveTheme, ThemeChoice, ThemeObserver},
    widgets::{BrandMark, ButtonVariant, Icon, TextButton, Wordmark, button::no_pointer_focus},
};
use gpui::{
    App, Context, Div, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement as _, PathBuilder,
    PathPromptOptions, Render, Role, ScrollHandle, SharedString, Stateful, Toggled, Window,
    WindowControlArea, canvas, div, point, prelude::*, px,
};
use omnia_sim::EngineKind;
use omnia_symbols::SymbolLibrary;
use omnia_theme::{GRAPHITE, GRAY, Theme};
use std::{path::PathBuf, rc::Rc, sync::Arc};

/// Hero panel width at the 1440x900 reference frame (`UK9`).
pub const HERO_WIDTH: f32 = 588.0;
/// Outer margin around the hero panel (`UK9`: placed at `(12, 12)`).
pub const HERO_INSET: f32 = 12.0;
/// Corner radius of the hero panel (`UK9`).
pub const HERO_RADIUS: f32 = 18.0;
/// Height of the hero's globe-O `omnia` wordmark (`UK9`).
pub const HERO_WORDMARK_HEIGHT: f32 = 52.0;
/// Horizontal origin of the setup column at 1440x900 (`UK9`: `12 + 588 + 40 = 640`).
pub const SETUP_X: f32 = 640.0;
/// Width of the setup column at 1440x900 (`UK9`: `640 + 760 + 40 = 1440`).
pub const SETUP_WIDTH: f32 = 760.0;
/// Gap between the hero panel and setup column, and right margin at 1440x900 (`UK9`).
pub const SETUP_GAP: f32 = 40.0;

const THEME_OPTIONS: [ThemeChoice; 3] = [
    ThemeChoice::Graphite,
    ThemeChoice::Gray,
    ThemeChoice::System,
];
const SYMBOL_OPTIONS: [SymbolStyle; 2] = [SymbolStyle::Ieee, SymbolStyle::Iec];
const SIM_ENGINE_OPTIONS: [EngineChoice; 2] = [EngineChoice::Ngspice, EngineChoice::RiscPreview];

/// Events emitted from [`FirstBootScreen`] to [`crate::Shell`].
#[derive(Clone, Debug, PartialEq)]
pub enum FirstBootEvent {
    /// The user accepted the shown setup choices (`Enter` or `"Start designing"`).
    Accept(Prefs),
    /// The user accepted setup and asked to open a bundled sample design.
    OpenSample(Prefs),
}

impl EventEmitter<FirstBootEvent> for FirstBootScreen {}

/// The First boot setup screen (`UD15`, `UK9`).
pub struct FirstBootScreen {
    prefs: Prefs,
    builtin_symbol_count: usize,
    ngspice_status: SelfTestStatus,
    risc_status: SelfTestStatus,
    focus_handle: FocusHandle,
    theme_focus: [FocusHandle; 3],
    symbol_focus: [FocusHandle; 2],
    sim_focus: [FocusHandle; 2],
    own_parts_focus: FocusHandle,
    other_engine_focus: FocusHandle,
    sample_focus: FocusHandle,
    start_focus: FocusHandle,
    scroll_handle: ScrollHandle,
    parts_error: Option<SharedString>,
    mounted_part_count: Option<usize>,
    renders: u64,
    theme_observer: ThemeObserver,
}

#[derive(Clone, Copy)]
struct CompactLayout {
    w: bool,
    h: bool,
}

impl FirstBootScreen {
    /// Creates a First boot screen initialized from `initial` preferences (typically
    /// [`Prefs::default`]) and launches off-UI-thread `STC-lin-01` self-tests (`D8`).
    pub fn new(initial: Prefs, cx: &mut Context<Self>) -> Self {
        let builtin_symbol_count = SymbolLibrary::builtin().len();
        let (ngspice_status, risc_status) =
            if let Some(overridden) = cx.try_global::<SelfTestOverride>().cloned() {
                (overridden.ngspice, overridden.risc)
            } else {
                for kind in [EngineKind::Ngspice, EngineKind::RisC] {
                    let job = cx
                        .background_executor()
                        .spawn(async move { selftest::run_selftest(kind) });
                    cx.spawn(async move |this, cx| {
                        let status = job.await;
                        let _ = this.update(cx, |this, cx| {
                            match kind {
                                EngineKind::Ngspice => this.ngspice_status = status,
                                EngineKind::RisC => this.risc_status = status,
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
                (SelfTestStatus::Running, SelfTestStatus::Running)
            };
        let mounted_part_count = initial
            .parts_dir
            .as_deref()
            .and_then(|dir| mount_parts_dir(dir).ok().map(|summary| summary.part_count));
        Self {
            prefs: initial,
            builtin_symbol_count,
            ngspice_status,
            risc_status,
            focus_handle: cx.focus_handle().tab_stop(false),
            theme_focus: [
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ],
            symbol_focus: [
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ],
            sim_focus: [
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ],
            own_parts_focus: cx.focus_handle().tab_stop(true),
            other_engine_focus: cx.focus_handle().tab_stop(true),
            sample_focus: cx.focus_handle().tab_stop(true),
            start_focus: cx.focus_handle().tab_stop(true),
            scroll_handle: ScrollHandle::new(),
            parts_error: None,
            mounted_part_count,
            renders: 0,
            theme_observer: ThemeObserver::default(),
        }
    }

    /// Current working preferences shown on the screen.
    pub fn prefs(&self) -> &Prefs {
        &self.prefs
    }

    /// Currently selected Appearance choice.
    pub fn theme_choice(&self) -> ThemeChoice {
        self.prefs.theme
    }

    /// Currently selected Schematic symbols style (`UQ12`).
    pub fn symbol_style(&self) -> SymbolStyle {
        self.prefs.symbols
    }

    /// Count of built-in symbols reported in the Part libraries row (`UQ9`).
    pub fn builtin_symbol_count(&self) -> usize {
        self.builtin_symbol_count
    }

    /// Currently selected default simulator engine (`SQ6`).
    pub fn sim_engine(&self) -> EngineChoice {
        self.prefs.simulator.engine.into()
    }

    /// Latest `ngspice` self-test status (`S4.3`, `D8`).
    pub fn ngspice_status(&self) -> &SelfTestStatus {
        &self.ngspice_status
    }

    /// Latest `RIS-C` self-test status (`S4.3`, `D8`).
    pub fn risc_status(&self) -> &SelfTestStatus {
        &self.risc_status
    }

    /// Selects Appearance `choice` and updates [`ActiveTheme`] immediately for a live preview
    /// without writing `prefs.ron` until [`Self::accept`].
    pub fn set_theme_choice(&mut self, choice: ThemeChoice, cx: &mut Context<Self>) {
        let choice_changed = self.prefs.theme != choice;
        let global_differs = cx
            .try_global::<ActiveTheme>()
            .is_none_or(|active| active.choice != choice);
        if !choice_changed && !global_differs {
            return;
        }
        self.prefs.theme = choice;
        theme::set_choice(choice, cx);
        cx.notify();
    }

    /// Selects Schematic symbols `style` (`UQ12`).
    pub fn set_symbol_style(&mut self, style: SymbolStyle, cx: &mut Context<Self>) {
        if self.prefs.symbols == style {
            return;
        }
        self.prefs.symbols = style;
        cx.notify();
    }

    /// Selects the default simulator `engine` (`SQ6`).
    pub fn set_sim_engine(&mut self, engine: EngineChoice, cx: &mut Context<Self>) {
        let next = SimEngineFile::from(engine);
        if self.prefs.simulator.engine == next {
            return;
        }
        self.prefs.simulator.engine = next;
        cx.notify();
    }

    /// Accepts the currently shown choices and emits [`FirstBootEvent::Accept`].
    pub fn accept(&mut self, cx: &mut Context<Self>) {
        cx.emit(FirstBootEvent::Accept(self.prefs.clone()));
    }

    /// Accepts setup and asks [`crate::Shell`] to open a bundled sample.
    pub fn open_sample(&mut self, cx: &mut Context<Self>) {
        cx.emit(FirstBootEvent::OpenSample(self.prefs.clone()));
    }

    /// Chosen user library folder, if any (`PQ4`).
    pub fn parts_dir(&self) -> Option<&PathBuf> {
        self.prefs.parts_dir.as_ref()
    }

    fn choose_parts_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose parts folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(paths)) if !paths.is_empty() => {
                    this.apply_parts_folder(paths[0].clone(), cx);
                }
                Ok(None) | Ok(Some(_)) => {}
                Err(err) => {
                    this.parts_error =
                        Some(format!("Couldn't open the folder picker: {err}").into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_parts_folder(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        match mount_parts_dir(&dir) {
            Ok(summary) => {
                self.prefs.parts_dir = Some(dir);
                self.mounted_part_count = Some(summary.part_count);
                self.parts_error = None;
            }
            Err(err) => {
                self.parts_error = Some(
                    format!(
                        "That folder is not an Omnia library (needs manifest.toml and parts/): {err}"
                    )
                    .into(),
                );
            }
        }
        cx.notify();
    }

    fn clear_parts_folder(&mut self, cx: &mut Context<Self>) {
        self.prefs.parts_dir = None;
        self.mounted_part_count = None;
        self.parts_error = None;
        cx.notify();
    }

    fn toggle_other_engine(&mut self, cx: &mut Context<Self>) {
        let next = self.sim_engine().toggled();
        self.set_sim_engine(next, cx);
    }

    fn activate_own_parts(&mut self, cx: &mut Context<Self>) {
        if self.prefs.parts_dir.is_some() {
            self.clear_parts_folder(cx);
        } else {
            self.choose_parts_folder(cx);
        }
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn cycle_theme(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let current = THEME_OPTIONS
            .iter()
            .position(|&c| c == self.prefs.theme)
            .unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(THEME_OPTIONS.len() as isize) as usize;
        self.set_theme_choice(THEME_OPTIONS[next], cx);
        window.focus(&self.theme_focus[next], cx);
    }

    fn cycle_symbol(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let current = SYMBOL_OPTIONS
            .iter()
            .position(|&s| s == self.prefs.symbols)
            .unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(SYMBOL_OPTIONS.len() as isize) as usize;
        self.set_symbol_style(SYMBOL_OPTIONS[next], cx);
        window.focus(&self.symbol_focus[next], cx);
    }

    fn cycle_sim_engine(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let selected: EngineChoice = self.prefs.simulator.engine.into();
        let current = SIM_ENGINE_OPTIONS
            .iter()
            .position(|&e| e == selected)
            .unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(SIM_ENGINE_OPTIONS.len() as isize) as usize;
        self.set_sim_engine(SIM_ENGINE_OPTIONS[next], cx);
        window.focus(&self.sim_focus[next], cx);
    }

    fn render_theme_card(
        &self,
        index: usize,
        choice: ThemeChoice,
        compact: CompactLayout,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.prefs.theme == choice;
        let (selector, title, subtitle, preview_theme) = match choice {
            ThemeChoice::Graphite => (
                "first-boot-theme-graphite",
                "Graphite",
                "Dark, high contrast",
                Some(&GRAPHITE),
            ),
            ThemeChoice::Gray => (
                "first-boot-theme-gray",
                "Gray",
                "Soft light gray",
                Some(&GRAY),
            ),
            ThemeChoice::System => (
                "first-boot-theme-system",
                "Match system",
                match_system_subtitle(),
                None,
            ),
        };
        let handle = self.theme_focus[index].clone();
        let view_select = cx.entity();
        let view_left = cx.entity();
        let view_right = cx.entity();
        let card_height = if compact.h {
            60.0
        } else if compact.w {
            92.0
        } else {
            104.0
        };
        let card_pad = if compact.w || compact.h { 8.0 } else { 12.0 };
        let card_gap = if compact.w || compact.h { 8.0 } else { 12.0 };

        let card = selectable_card(
            CardSpec {
                selector,
                aria_label: title,
                selected,
                focus_handle: &handle,
                active,
            },
            move |_, cx| {
                view_select.update(cx, |this, cx| this.set_theme_choice(choice, cx));
            },
            window,
            cx,
        )
        .on_action(move |_: &NavLeft, window, cx| {
            view_left.update(cx, |this, cx| this.cycle_theme(-1, window, cx));
        })
        .on_action(move |_: &NavRight, window, cx| {
            view_right.update(cx, |this, cx| this.cycle_theme(1, window, cx));
        })
        .flex_1()
        .min_w_0()
        .h(px(card_height))
        .p(px(card_pad))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(card_gap));

        if let Some(preview_theme) = preview_theme {
            card.child(render_theme_thumbnail(
                preview_theme,
                compact.w || compact.h,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.0))
                    .child(radio_dot(selected, active))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.0))
                            .text_color(theme::color(active.text_primary))
                            .child(title),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(theme::color(active.text_secondary))
                            .child(subtitle),
                    ),
            )
        } else {
            card.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(radio_dot(selected, active))
                            .child(
                                div()
                                    .font_family("Inter")
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.0))
                                    .text_color(theme::color(active.text_primary))
                                    .child(title),
                            ),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(theme::color(active.text_secondary))
                            .child(subtitle),
                    ),
            )
        }
    }

    fn render_symbol_card(
        &self,
        index: usize,
        style: SymbolStyle,
        compact: CompactLayout,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.prefs.symbols == style;
        let (selector, title, subtitle) = match style {
            SymbolStyle::Ieee => (
                "first-boot-symbols-ieee",
                "IEEE \u{b7} ANSI",
                "US style, zigzag resistors",
            ),
            SymbolStyle::Iec => (
                "first-boot-symbols-iec",
                "IEC 60617",
                "European style, box resistors",
            ),
        };
        let handle = self.symbol_focus[index].clone();
        let view_select = cx.entity();
        let view_left = cx.entity();
        let view_right = cx.entity();
        let card_height = if compact.h {
            50.0
        } else if compact.w {
            82.0
        } else {
            92.0
        };
        let card_pad = if compact.w || compact.h { 8.0 } else { 12.0 };
        let card_gap = if compact.w || compact.h { 10.0 } else { 14.0 };

        selectable_card(
            CardSpec {
                selector,
                aria_label: title,
                selected,
                focus_handle: &handle,
                active,
            },
            move |_, cx| {
                view_select.update(cx, |this, cx| this.set_symbol_style(style, cx));
            },
            window,
            cx,
        )
        .on_action(move |_: &NavLeft, window, cx| {
            view_left.update(cx, |this, cx| this.cycle_symbol(-1, window, cx));
        })
        .on_action(move |_: &NavRight, window, cx| {
            view_right.update(cx, |this, cx| this.cycle_symbol(1, window, cx));
        })
        .flex_1()
        .min_w_0()
        .h(px(card_height))
        .p(px(card_pad))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(card_gap))
        .child(render_symbol_thumbnail(style, active, compact))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(radio_dot(selected, active))
                        .child(
                            div()
                                .font_family("Inter")
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(13.0))
                                .text_color(theme::color(active.text_primary))
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .font_family("Inter")
                        .text_size(px(11.5))
                        .text_color(theme::color(active.text_secondary))
                        .child(subtitle),
                ),
        )
    }

    fn render_simulator_row(
        &self,
        index: usize,
        engine: EngineChoice,
        compact: CompactLayout,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.sim_engine() == engine;
        let (selector, title, tag, status) = match engine {
            EngineChoice::Ngspice => (
                "first-boot-sim-ngspice",
                "ngspice",
                "stable",
                &self.ngspice_status,
            ),
            EngineChoice::RiscPreview => {
                ("first-boot-sim-risc", "RIS-C", "preview", &self.risc_status)
            }
        };
        let meta: SharedString = match (engine, status) {
            (EngineChoice::Ngspice, SelfTestStatus::Running) => {
                "Bundled \u{b7} running self-test on this machine\u{2026}".into()
            }
            (EngineChoice::Ngspice, SelfTestStatus::Passed { elapsed }) => format!(
                "Bundled \u{b7} tested on this machine in {}",
                SelfTestStatus::format_elapsed(*elapsed)
            )
            .into(),
            (EngineChoice::Ngspice, SelfTestStatus::Unavailable) => {
                "Bundled ngspice not available in this build".into()
            }
            (EngineChoice::Ngspice, SelfTestStatus::Failed(reason)) => {
                format!("Bundled \u{b7} self-test failed: {reason}").into()
            }
            (EngineChoice::RiscPreview, SelfTestStatus::Running) => {
                "Omnia's own SPICE engine, written in Rust \u{b7} testing\u{2026}".into()
            }
            (EngineChoice::RiscPreview, SelfTestStatus::Passed { elapsed }) => format!(
                "Omnia's own SPICE engine, written in Rust \u{b7} verified in {}",
                SelfTestStatus::format_elapsed(*elapsed)
            )
            .into(),
            (EngineChoice::RiscPreview, SelfTestStatus::Unavailable) => {
                "Omnia's own SPICE engine, written in Rust \u{b7} unavailable".into()
            }
            (EngineChoice::RiscPreview, SelfTestStatus::Failed(reason)) => format!(
                "Omnia's own SPICE engine, written in Rust \u{b7} self-test failed: {reason}"
            )
            .into(),
        };
        let status_dot = match status {
            SelfTestStatus::Passed { .. } => active.accent_mint,
            SelfTestStatus::Running | SelfTestStatus::Unavailable | SelfTestStatus::Failed(_) => {
                active.text_secondary
            }
        };
        let status_label = match status {
            SelfTestStatus::Running => None,
            SelfTestStatus::Passed { .. } => None,
            SelfTestStatus::Unavailable => Some("unavailable"),
            SelfTestStatus::Failed(_) => Some("failed"),
        };

        let handle = self.sim_focus[index].clone();
        let view_select = cx.entity();
        let view_left = cx.entity();
        let view_right = cx.entity();
        let row_py = if compact.h { 2.0 } else { 10.0 };

        selectable_card(
            CardSpec {
                selector,
                aria_label: title,
                selected,
                focus_handle: &handle,
                active,
            },
            move |_, cx| {
                view_select.update(cx, |this, cx| this.set_sim_engine(engine, cx));
            },
            window,
            cx,
        )
        .on_action(move |_: &NavLeft, window, cx| {
            view_left.update(cx, |this, cx| this.cycle_sim_engine(-1, window, cx));
        })
        .on_action(move |_: &NavRight, window, cx| {
            view_right.update(cx, |this, cx| this.cycle_sim_engine(1, window, cx));
        })
        .tab_stop(true)
        .w_full()
        .px(px(14.0))
        .py(px(row_py))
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
                .gap(px(12.0))
                .flex_1()
                .min_w_0()
                .child(radio_dot(selected, active))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(if compact.h { 0.0 } else { 2.0 }))
                        .child(
                            div()
                                .font_family("Inter")
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(13.0))
                                .text_color(theme::color(active.text_primary))
                                .child(title),
                        )
                        .child(
                            div()
                                .font_family("Inter")
                                .text_size(px(11.5))
                                .text_color(theme::color(active.text_secondary))
                                .child(meta),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(8.0))
                .when_some(status_label, |row, label| {
                    row.child(status_pill(label, active))
                })
                .child(status_pill(tag, active))
                .child(
                    div()
                        .size(px(8.0))
                        .rounded_full()
                        .bg(theme::color(status_dot)),
                ),
        )
    }

    /// The first-boot hero: globe-O wordmark, tagline, large bleeding mark, three feature
    /// rows, and the version / local-only footer.
    fn render_hero(
        &self,
        hero_width: f32,
        compact_h: bool,
        active: &'static Theme,
    ) -> Stateful<Div> {
        let pad_x = if hero_width < 420.0 { 24.0 } else { 44.0 };
        let pad_top = if compact_h { 36.0 } else { 56.0 };
        let pad_bottom = if compact_h { 16.0 } else { 24.0 };
        let wordmark_h = if hero_width < 420.0 {
            HERO_WORDMARK_HEIGHT * 0.75
        } else {
            HERO_WORDMARK_HEIGHT
        };
        let version_label: SharedString =
            format!("v{} \u{b7} first run", env!("CARGO_PKG_VERSION")).into();
        let mark_size = if compact_h { 420.0 } else { 760.0 };

        div()
            .id("first-boot-hero")
            .debug_selector(|| "first-boot-hero".to_owned())
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(hero_width))
            .h_full()
            .overflow_hidden()
            .rounded(px(HERO_RADIUS))
            .bg(theme::color(active.bg_panel))
            .border_1()
            .border_color(theme::color(active.rule))
            .child(
                div()
                    .absolute()
                    .left(px(if compact_h { -40.0 } else { -80.0 }))
                    .bottom(px(if compact_h { -80.0 } else { -160.0 }))
                    .child(BrandMark::new(active.rule).size(px(mark_size))),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .size_full()
                    .pt(px(pad_top))
                    .pb(px(pad_bottom))
                    .px(px(pad_x))
                    .child(
                        div()
                            .id("first-boot-wordmark")
                            .debug_selector(|| "first-boot-wordmark".to_owned())
                            .role(Role::Image)
                            .aria_label("Omnia")
                            .pt(px(3.0))
                            .child(Wordmark::new(px(wordmark_h), active.text_primary)),
                    )
                    .child(
                        div()
                            .id("first-boot-tagline")
                            .debug_selector(|| "first-boot-tagline".to_owned())
                            .pt(px(if compact_h { 10.0 } else { 16.0 }))
                            .font_family(fonts::BRAND)
                            .text_size(px(if compact_h { 15.0 } else { 17.0 }))
                            .text_color(theme::color(active.text_secondary))
                            .child("Capture, simulate and measure circuits."),
                    )
                    .child(div().flex_1().min_h(px(8.0)))
                    .child(
                        div()
                            .id("first-boot-features")
                            .debug_selector(|| "first-boot-features".to_owned())
                            .child(render_feature_rows(compact_h, active)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .pt(px(if compact_h { 12.0 } else { 20.0 }))
                            .child(
                                div()
                                    .font_family(fonts::MONO)
                                    .text_size(px(11.0))
                                    .text_color(theme::color(active.text_secondary))
                                    .child(version_label),
                            )
                            .child(
                                div()
                                    .font_family("Inter")
                                    .text_size(px(11.5))
                                    .text_color(theme::color(active.text_secondary))
                                    .child("Local \u{b7} nothing leaves this machine"),
                            ),
                    ),
            )
    }

    fn render_setup(
        &self,
        setup_width: f32,
        compact_h: bool,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let compact = CompactLayout {
            w: setup_width < 660.0,
            h: compact_h,
        };
        let section_gap = if compact_h { 4.0 } else { 20.0 };
        let header_gap = if compact_h { 2.0 } else { 10.0 };
        let basics_subtitle: SharedString = format!(
            "{} built-in symbols \u{b7} ships with the app",
            self.builtin_symbol_count
        )
        .into();
        let own_parts_meta: SharedString = if let Some(dir) = self.prefs.parts_dir.as_ref() {
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| dir.display().to_string());
            match self.mounted_part_count {
                Some(count) => {
                    format!("{name} \u{b7} {count} parts mounted for the inspector").into()
                }
                None => name.into(),
            }
        } else if let Some(err) = self.parts_error.clone() {
            err
        } else {
            "Choose an unpacked library folder. The place picker still lists built-in symbols."
                .into()
        };
        let own_parts_on = self.prefs.parts_dir.is_some();

        let appearance_cards = div()
            .id("first-boot-appearance-group")
            .role(Role::RadioGroup)
            .aria_label("Appearance")
            .flex()
            .flex_row()
            .w_full()
            .gap(px(if compact.w { 8.0 } else { 12.0 }))
            .child(self.render_theme_card(0, ThemeChoice::Graphite, compact, active, window, cx))
            .child(self.render_theme_card(1, ThemeChoice::Gray, compact, active, window, cx))
            .child(self.render_theme_card(2, ThemeChoice::System, compact, active, window, cx));

        let symbol_cards = div()
            .id("first-boot-symbols-group")
            .role(Role::RadioGroup)
            .aria_label("Schematic symbols")
            .flex()
            .flex_row()
            .w_full()
            .gap(px(if compact.w { 8.0 } else { 12.0 }))
            .child(self.render_symbol_card(0, SymbolStyle::Ieee, compact, active, window, cx))
            .child(self.render_symbol_card(1, SymbolStyle::Iec, compact, active, window, cx));

        let own_parts_view = cx.entity();
        let own_parts_toggle = cx.entity();
        let libraries_card = div()
            .id("first-boot-libraries")
            .debug_selector(|| "first-boot-libraries".to_owned())
            .flex()
            .flex_col()
            .w_full()
            .rounded(px(12.0))
            .bg(theme::color(active.bg_panel))
            .border_1()
            .border_color(theme::color(active.rule))
            .child(library_row(LibraryRowSpec {
                selector: "first-boot-lib-basics",
                icon: "components",
                name: "Omnia basics",
                meta: basics_subtitle,
                status: "installed",
                on: true,
                locked: true,
                focus: None,
                active,
                compact_h,
            }))
            .child(library_divider(active))
            .child(
                library_row(LibraryRowSpec {
                    selector: "first-boot-lib-own",
                    icon: "folder-open",
                    name: "Your own parts",
                    meta: own_parts_meta,
                    status: if own_parts_on {
                        "folder set"
                    } else {
                        "choose folder\u{2026}"
                    },
                    on: own_parts_on,
                    locked: false,
                    focus: Some(self.own_parts_focus.clone()),
                    active,
                    compact_h,
                })
                .role(Role::Button)
                .aria_label("Your own parts")
                .aria_toggled(if own_parts_on {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .focus_visible(|style| {
                    style
                        .border_1()
                        .border_color(theme::color(active.focus_ring))
                })
                .cursor_pointer()
                .on_action({
                    let view = own_parts_view.clone();
                    move |_: &NavConfirm, _, cx| {
                        cx.stop_propagation();
                        view.update(cx, |this, cx| this.activate_own_parts(cx));
                    }
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    own_parts_view.update(cx, |this, cx| this.activate_own_parts(cx));
                })
                .on_key_down({
                    let view = own_parts_toggle;
                    move |event: &KeyDownEvent, _, cx| {
                        if !event.is_held
                            && !event.keystroke.modifiers.modified()
                            && (event.keystroke.key == "space" || event.keystroke.key == "enter")
                        {
                            cx.stop_propagation();
                            view.update(cx, |this, cx| this.activate_own_parts(cx));
                        }
                    }
                }),
            );

        let other_engine = cx.entity();
        let simulator_card = div()
            .id("first-boot-simulator")
            .debug_selector(|| "first-boot-simulator".to_owned())
            .role(Role::RadioGroup)
            .aria_label("Simulator")
            .flex()
            .flex_col()
            .w_full()
            .rounded(px(12.0))
            .bg(theme::color(active.bg_panel))
            .border_1()
            .border_color(theme::color(active.rule))
            .overflow_hidden()
            .child(self.render_simulator_row(0, EngineChoice::Ngspice, compact, active, window, cx))
            .child(library_divider(active))
            .child(self.render_simulator_row(
                1,
                EngineChoice::RiscPreview,
                compact,
                active,
                window,
                cx,
            ));

        let open_sample = TextButton::new("first-boot-open-sample", "Open a sample")
            .variant(ButtonVariant::Plain)
            .height(px(36.0))
            .padding_x(px(16.0))
            .focus_handle(&self.sample_focus)
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_sample(cx);
            }));

        let start_designing = TextButton::new("first-boot-start", "Start designing")
            .variant(ButtonVariant::Primary)
            .height(px(36.0))
            .padding_x(px(18.0))
            .shortcut("\u{21b5}")
            .focus_handle(&self.start_focus)
            .on_click(cx.listener(|this, _, _, cx| {
                this.accept(cx);
            }));

        div()
            .id("first-boot-setup")
            .debug_selector(|| "first-boot-setup".to_owned())
            .flex()
            .flex_col()
            .flex_none()
            .w(px(setup_width))
            .h_full()
            .pt(px(if compact_h { 16.0 } else { 40.0 }))
            .pb(px(if compact_h { 6.0 } else { 14.0 }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(if compact_h { 2.0 } else { 4.0 }))
                    .pb(px(if compact_h { 6.0 } else { 22.0 }))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(if compact_h { 24.0 } else { 30.0 }))
                            .text_color(theme::color(active.text_primary))
                            .child("Set up Omnia"),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(13.0))
                            // UQ1: text on bg_backdrop uses text_primary in both themes.
                            .text_color(theme::color(active.text_primary))
                            .child("Appearance, symbols and the simulator can be changed later in Settings."),
                    ),
            )
            .child(
                div()
                    .id("first-boot-body")
                    .debug_selector(|| "first-boot-body".to_owned())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll_handle)
                    .gap(px(section_gap))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(header_gap))
                            .child(section_header(
                                "1",
                                "Appearance",
                                Some("defaults to Graphite"),
                                active,
                            ))
                            .child(appearance_cards),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(header_gap))
                            .child(section_header(
                                "2",
                                "Schematic symbols",
                                Some("stored for new sheets"),
                                active,
                            ))
                            .child(symbol_cards),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(header_gap))
                            .child(section_header("3", "Part libraries", None, active))
                            .child(libraries_card),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(header_gap))
                            .child(simulator_section_header(
                                other_engine,
                                &self.other_engine_focus,
                                active,
                            ))
                            .child(simulator_card),
                    ),
            )
            .child(
                div()
                    .id("first-boot-footer")
                    .debug_selector(|| "first-boot-footer".to_owned())
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .pt(px(if compact_h { 10.0 } else { 18.0 }))
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(12.0))
                            // UQ1: text on bg_backdrop uses text_primary in both themes.
                            .text_color(theme::color(active.text_primary))
                            .child("Press Enter to accept these defaults."),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .gap(px(10.0))
                            .child(open_sample)
                            .child(start_designing),
                    ),
            )
    }
}

impl Focusable for FirstBootScreen {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FirstBootScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let viewport = window.viewport_size();
        let inset = if cfg!(target_os = "linux") {
            f32::from(window.client_inset().unwrap_or_default()) * 2.0
        } else {
            0.0
        };
        let total_width = (f32::from(viewport.width) - inset).max(0.0);
        let total_height = (f32::from(viewport.height) - inset).max(0.0);
        let (hero_width, gap, setup_width) = layout_widths(total_width);
        let compact_h = total_height < 760.0;

        div()
            .id("first-boot-screen")
            .debug_selector(|| "first-boot-screen".to_owned())
            .track_focus(&self.focus_handle)
            .tab_stop(false)
            .key_context(KeyContext::FirstBoot.as_str())
            .relative()
            .size_full()
            .bg(theme::color(active.bg_backdrop))
            .text_color(theme::color(active.text_primary))
            .on_action(cx.listener(|this, _: &NavConfirm, _, cx| {
                this.accept(cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .size_full()
                    .p(px(HERO_INSET))
                    .gap(px(gap))
                    .child(self.render_hero(hero_width, compact_h, active))
                    .child(self.render_setup(setup_width, compact_h, active, window, cx)),
            )
            .child(render_frameless_window_bar(active, window))
    }
}

/// Computes `(hero_width, gap, setup_width)` for `total_width`: exact `UK9` geometry at
/// `1440 px` (`588`, `40`, `760`, placing Setup at `x = 640`), scaling down cleanly to the `UK1`
/// minimum width of `960 px` with no overlap.
fn layout_widths(total_width: f32) -> (f32, f32, f32) {
    if total_width >= 1440.0 {
        let extra = total_width - 1440.0;
        let setup = (SETUP_WIDTH + extra).max(SETUP_WIDTH);
        (HERO_WIDTH, SETUP_GAP, setup)
    } else if total_width >= 1200.0 {
        let gap = 32.0;
        let right_margin = 32.0;
        let avail = (total_width - HERO_INSET - gap - right_margin).max(0.0);
        let hero = (avail * 0.42).clamp(360.0, HERO_WIDTH);
        let setup = (avail - hero).max(0.0);
        (hero, gap, setup)
    } else {
        let gap = 24.0;
        let right_margin = 20.0;
        let avail = (total_width - HERO_INSET - gap - right_margin).max(0.0);
        let hero = (avail * 0.34).clamp(260.0, 420.0);
        let setup = (avail - hero).max(0.0);
        (hero, gap, setup)
    }
}

/// Top frameless window drag strip and right-hand window controls (`UD1`, `UK9`).
///
/// Mirrors `chrome::title_bar` without a menu bar or title-bar logo tile: native hit-test regions
/// on Windows, client-decorated controls on Linux, and omitted right-hand buttons on macOS where
/// AppKit draws native traffic lights at `(12, 11)`.
fn render_frameless_window_bar(active: &'static Theme, window: &Window) -> Stateful<Div> {
    let controls = title_bar::draws_window_controls(window);
    let mut bar = div()
        .id("first-boot-window-bar")
        .debug_selector(|| "first-boot-window-bar".to_owned())
        .role(Role::TitleBar)
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(TITLE_BAR_HEIGHT))
        .flex()
        .flex_row()
        .items_center()
        .child(title_bar::drag_area(div().flex_1().h_full(), window));

    if controls {
        for control in WindowControl::ALL {
            bar = bar.child(frameless_window_control(control, active));
        }
        bar = bar.child(div().w(px(WINDOW_CONTROL_MARGIN)).flex_none());
    }
    bar
}

fn frameless_window_control(control: WindowControl, active: &'static Theme) -> Stateful<Div> {
    let selector = control.selector();
    let (icon, label, area) = match control {
        WindowControl::Minimize => ("minus", "Minimize", WindowControlArea::Min),
        WindowControl::Maximize => ("square", "Maximize", WindowControlArea::Max),
        WindowControl::Close => ("x", "Close", WindowControlArea::Close),
    };
    let element = div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(WINDOW_CONTROL_PITCH))
        .h(px(TITLE_BAR_HEIGHT))
        .hover(|style| style.bg(theme::color(active.bg_raised)))
        .child(
            Icon::new(icon)
                .size(px(WINDOW_CONTROL_ICON))
                .color(active.text_primary),
        );

    if cfg!(target_os = "linux") {
        element.on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            match control {
                WindowControl::Minimize => window.minimize_window(),
                WindowControl::Maximize => window.zoom_window(),
                WindowControl::Close => window.dispatch_action(Box::new(Quit), cx),
            }
        })
    } else {
        element.window_control_area(area)
    }
}

fn section_header(
    number: &'static str,
    title: &'static str,
    hint: Option<&'static str>,
    active: &'static Theme,
) -> Div {
    div()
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
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(22.0))
                        .rounded_full()
                        .bg(theme::color(active.bg_raised))
                        .font_family("Source Code Pro")
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(11.0))
                        .text_color(theme::color(active.text_primary))
                        .child(number),
                )
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.5))
                        .text_color(theme::color(active.text_primary))
                        .child(title),
                ),
        )
        .when_some(hint, |row, hint| {
            row.child(
                div()
                    .font_family("Inter")
                    .text_size(px(11.5))
                    // UQ1: text directly on bg_backdrop uses text_primary.
                    .text_color(theme::color(active.text_primary))
                    .child(hint),
            )
        })
}

fn status_pill(label: &'static str, active: &'static Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .px(px(10.0))
        .h(px(24.0))
        .rounded(px(6.0))
        .bg(theme::color(active.bg_raised))
        .border_1()
        .border_color(theme::color(active.rule))
        .font_family("Source Code Pro")
        .text_size(px(11.0))
        .text_color(theme::color(active.text_secondary))
        .child(label)
}

fn radio_dot(selected: bool, active: &'static Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(16.0))
        .rounded_full()
        .border_2()
        .border_color(theme::color(if selected {
            active.text_primary
        } else {
            active.text_secondary
        }))
        .when(selected, |dot| {
            dot.child(
                div()
                    .size(px(7.0))
                    .rounded_full()
                    .bg(theme::color(active.text_primary)),
            )
        })
}

type SelectHandler = Rc<dyn Fn(&mut Window, &mut App)>;

struct CardSpec<'a> {
    selector: &'static str,
    aria_label: &'static str,
    selected: bool,
    focus_handle: &'a FocusHandle,
    active: &'static Theme,
}

/// Interactive selectable radio card wired without mouse-down focus (`UG15`, `UG16`, `UQ14`):
/// pointer clicks select without stealing GPUI focus, while `Tab` focuses the card, `Space` or
/// arrow keys select it, and `Enter` bubbles to accept First boot.
fn selectable_card(
    spec: CardSpec<'_>,
    on_select: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let selector = spec.selector;
    let active = spec.active;
    let pressed = window.use_keyed_state(
        gpui::ElementId::NamedChild(Arc::new(selector.into()), "fb-press".into()),
        cx,
        |_, _| None::<MouseDownEvent>,
    );
    let down = pressed.clone();
    let up = pressed.clone();
    let out = pressed;
    let handler: SelectHandler = Rc::new(on_select);
    let on_up = handler.clone();
    let on_space = handler;

    no_pointer_focus(
        div()
            .id(selector)
            .debug_selector(move || selector.to_owned())
            .role(Role::RadioButton)
            .aria_label(spec.aria_label)
            .aria_toggled(if spec.selected {
                Toggled::True
            } else {
                Toggled::False
            })
            .track_focus(spec.focus_handle)
            .tab_stop(true)
            .cursor_pointer()
            .rounded(px(12.0))
            .bg(theme::color(active.bg_panel))
            .border_2()
            .border_color(theme::color(if spec.selected {
                active.text_primary
            } else {
                active.rule
            }))
            .hover(|style| style.bg(theme::color(active.bg_raised)))
            .focus_visible(|style| style.border_color(theme::color(active.focus_ring))),
    )
    .on_mouse_down(MouseButton::Left, move |event, _, cx| {
        down.update(cx, |state, _| *state = Some(event.clone()));
    })
    .on_mouse_up(MouseButton::Left, move |_, window, cx| {
        if up.update(cx, |state, _| state.take()).is_some() {
            on_up(window, cx);
        }
    })
    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
        out.update(cx, |state, _| *state = None);
    })
    .on_key_down(move |event: &KeyDownEvent, window, cx| {
        let stroke = &event.keystroke;
        if !event.is_held && !stroke.modifiers.modified() && stroke.key == "space" {
            cx.stop_propagation();
            on_space(window, cx);
        }
    })
}

/// Live miniature workspace thumbnail rendered strictly in `preview_theme` tokens (`UD15`,
/// `UINV1`).
fn render_theme_thumbnail(preview_theme: &'static Theme, compact: bool) -> Div {
    let width = if compact { 60.0 } else { 88.0 };
    let height = if compact { 48.0 } else { 64.0 };
    let ink = theme::color(preview_theme.stage_ink);
    let trace = theme::color(preview_theme.probe_a);

    div()
        .flex()
        .flex_none()
        .flex_col()
        .w(px(width))
        .h(px(height))
        .rounded(px(8.0))
        .p(px(4.0))
        .gap(px(3.0))
        .bg(theme::color(preview_theme.bg_backdrop))
        .border_1()
        .border_color(theme::color(preview_theme.rule))
        .child(
            div()
                .w_full()
                .h(px(5.0))
                .rounded(px(2.0))
                .bg(theme::color(preview_theme.bg_panel)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h_0()
                .gap(px(3.0))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .h_full()
                        .rounded(px(4.0))
                        .bg(theme::color(preview_theme.stage_paper))
                        .overflow_hidden()
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, _| {
                                    let w = f32::from(bounds.size.width);
                                    let h = f32::from(bounds.size.height);
                                    if w < 12.0 || h < 12.0 {
                                        return;
                                    }
                                    let x0 = f32::from(bounds.origin.x);
                                    let y0 = f32::from(bounds.origin.y);
                                    let mut p = PathBuilder::stroke(px(1.0));
                                    let ym = y0 + h * 0.56;
                                    let yb = y0 + h * 0.80;
                                    // Miniature wire loop and capacitor plates.
                                    p.move_to(point(px(x0 + w * 0.12), px(ym)));
                                    p.line_to(point(px(x0 + w * 0.30), px(ym)));
                                    p.move_to(point(px(x0 + w * 0.30), px(ym - 4.0)));
                                    p.line_to(point(px(x0 + w * 0.30), px(ym + 4.0)));
                                    p.move_to(point(px(x0 + w * 0.36), px(ym - 4.0)));
                                    p.line_to(point(px(x0 + w * 0.36), px(ym + 4.0)));
                                    p.move_to(point(px(x0 + w * 0.36), px(ym)));
                                    p.line_to(point(px(x0 + w * 0.52), px(ym)));
                                    p.move_to(point(px(x0 + w * 0.12), px(ym)));
                                    p.line_to(point(px(x0 + w * 0.12), px(yb)));
                                    p.line_to(point(px(x0 + w * 0.78), px(yb)));
                                    if let Ok(path) = p.build() {
                                        window.paint_path(path, ink);
                                    }
                                },
                            )
                            .size_full(),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(4.0))
                                .right(px(4.0))
                                .w(px(if compact { 20.0 } else { 28.0 }))
                                .h(px(if compact { 14.0 } else { 20.0 }))
                                .rounded(px(3.0))
                                .bg(theme::color(preview_theme.instrument_screen))
                                .child(
                                    canvas(
                                        |_, _, _| {},
                                        move |bounds, _, window, _| {
                                            let w = f32::from(bounds.size.width);
                                            let h = f32::from(bounds.size.height);
                                            if w < 8.0 || h < 6.0 {
                                                return;
                                            }
                                            let x0 = f32::from(bounds.origin.x) + 2.0;
                                            let y0 = f32::from(bounds.origin.y);
                                            let span = (w - 4.0).max(2.0);
                                            let mid = y0 + h * 0.5;
                                            let amp = h * 0.28;
                                            let mut p = PathBuilder::stroke(px(1.2));
                                            let steps = 12usize;
                                            for i in 0..=steps {
                                                let t = i as f32 / steps as f32;
                                                let x = x0 + t * span;
                                                let y = mid
                                                    - (t * std::f32::consts::TAU * 1.5).sin() * amp;
                                                if i == 0 {
                                                    p.move_to(point(px(x), px(y)));
                                                } else {
                                                    p.line_to(point(px(x), px(y)));
                                                }
                                            }
                                            if let Ok(path) = p.build() {
                                                window.paint_path(path, trace);
                                            }
                                        },
                                    )
                                    .size_full(),
                                ),
                        ),
                )
                .child(
                    div()
                        .w(px(6.0))
                        .h_full()
                        .rounded(px(2.0))
                        .bg(theme::color(preview_theme.bg_panel)),
                ),
        )
}

/// Miniature IEEE or IEC resistor + capacitor glyph preview drawn on `stage/paper` using
/// `stage/ink` (`UD15`, `UINV1`).
fn render_symbol_thumbnail(
    style: SymbolStyle,
    active: &'static Theme,
    compact: CompactLayout,
) -> Div {
    let width = if compact.w {
        92.0
    } else if compact.h {
        104.0
    } else {
        124.0
    };
    let height = if compact.h {
        46.0
    } else if compact.w {
        54.0
    } else {
        64.0
    };
    let ink = theme::color(active.stage_ink);

    div()
        .flex()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .rounded(px(8.0))
        .bg(theme::color(active.stage_paper))
        .border_1()
        .border_color(theme::color(active.rule))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let w = f32::from(bounds.size.width);
                    let h = f32::from(bounds.size.height);
                    if w < 24.0 || h < 16.0 {
                        return;
                    }
                    let x0 = f32::from(bounds.origin.x);
                    let ym = f32::from(bounds.origin.y) + h * 0.5;
                    let mut p = PathBuilder::stroke(px(1.5));

                    // Left half: resistor (IEEE zigzag or IEC rectangular box).
                    let r_left = x0 + w * 0.08;
                    let r_body_l = x0 + w * 0.17;
                    let r_body_r = x0 + w * 0.43;
                    let r_right = x0 + w * 0.52;
                    p.move_to(point(px(r_left), px(ym)));
                    p.line_to(point(px(r_body_l), px(ym)));
                    match style {
                        SymbolStyle::Ieee => {
                            let peaks = 6usize;
                            let step = (r_body_r - r_body_l) / peaks as f32;
                            let amp = h * 0.14;
                            for i in 0..peaks {
                                let px_mid = r_body_l + (i as f32 + 0.5) * step;
                                let dy = if i % 2 == 0 { -amp } else { amp };
                                p.line_to(point(px(px_mid), px(ym + dy)));
                            }
                            p.line_to(point(px(r_body_r), px(ym)));
                        }
                        SymbolStyle::Iec => {
                            let half_h = h * 0.12;
                            p.move_to(point(px(r_body_l), px(ym - half_h)));
                            p.line_to(point(px(r_body_r), px(ym - half_h)));
                            p.line_to(point(px(r_body_r), px(ym + half_h)));
                            p.line_to(point(px(r_body_l), px(ym + half_h)));
                            p.line_to(point(px(r_body_l), px(ym - half_h)));
                        }
                    }
                    p.move_to(point(px(r_body_r), px(ym)));
                    p.line_to(point(px(r_right), px(ym)));

                    // Right half: capacitor (IEEE curved second plate vs IEC parallel plates).
                    let c_left = x0 + w * 0.60;
                    let c_p1 = x0 + w * 0.72;
                    let c_p2 = x0 + w * 0.79;
                    let c_right = x0 + w * 0.92;
                    let plate_h = h * 0.20;
                    p.move_to(point(px(c_left), px(ym)));
                    p.line_to(point(px(c_p1), px(ym)));
                    p.move_to(point(px(c_p1), px(ym - plate_h)));
                    p.line_to(point(px(c_p1), px(ym + plate_h)));

                    match style {
                        SymbolStyle::Ieee => {
                            let segments = 8usize;
                            let curve_depth = (c_p2 - c_p1) * 0.45;
                            for i in 0..=segments {
                                let t = i as f32 / segments as f32;
                                let u = t * 2.0 - 1.0;
                                let x = c_p2 + curve_depth * (1.0 - u * u);
                                let y = ym + u * plate_h;
                                if i == 0 {
                                    p.move_to(point(px(x), px(y)));
                                } else {
                                    p.line_to(point(px(x), px(y)));
                                }
                            }
                            p.move_to(point(px(c_p2 + curve_depth), px(ym)));
                            p.line_to(point(px(c_right), px(ym)));
                        }
                        SymbolStyle::Iec => {
                            p.move_to(point(px(c_p2), px(ym - plate_h)));
                            p.line_to(point(px(c_p2), px(ym + plate_h)));
                            p.move_to(point(px(c_p2), px(ym)));
                            p.line_to(point(px(c_right), px(ym)));
                        }
                    }

                    if let Ok(path) = p.build() {
                        window.paint_path(path, ink);
                    }
                },
            )
            .size_full(),
        )
}

/// Subtle decorative woven-rings motif in the hero panel spacer, using only `active.rule`
/// (`UINV1`). Collapses cleanly when the window is short (`UK1` 600 px height).
fn match_system_subtitle() -> &'static str {
    if cfg!(target_os = "windows") {
        "Graphite at night, Gray by day, following Windows."
    } else if cfg!(target_os = "macos") {
        "Graphite at night, Gray by day, following macOS."
    } else {
        "Graphite at night, Gray by day, following the system."
    }
}

fn render_feature_rows(compact_h: bool, active: &'static Theme) -> Div {
    let rows = [
        (
            "route",
            "Draw with real symbols",
            "IEEE symbols, wires that snap to pins, live ERC.",
        ),
        (
            "device-desktop-analytics",
            "Simulate as you draw",
            "Transient, AC and DC runs with virtual instruments on the sheet.",
        ),
        (
            "gauge",
            "Measure against the model",
            "Read voltages and waveforms with the sheet instruments.",
        ),
    ];
    let mut col = div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(if compact_h { 10.0 } else { 16.0 }));
    for (icon, title, body) in rows {
        col = col.child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(if compact_h { 32.0 } else { 40.0 }))
                        .rounded(px(10.0))
                        .bg(theme::color(active.bg_raised))
                        .child(
                            Icon::new(icon)
                                .size(px(if compact_h { 16.0 } else { 20.0 }))
                                .color(active.text_primary),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family("Inter")
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(if compact_h { 13.0 } else { 15.0 }))
                                .text_color(theme::color(active.text_primary))
                                .child(title),
                        )
                        .child(
                            div()
                                .font_family("Inter")
                                .text_size(px(if compact_h { 11.5 } else { 13.0 }))
                                .text_color(theme::color(active.text_secondary))
                                .child(body),
                        ),
                ),
        );
    }
    col
}

fn library_divider(active: &'static Theme) -> Div {
    div().w_full().h(px(1.0)).bg(theme::color(active.rule))
}

fn toggle_switch(on: bool, locked: bool, active: &'static Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .w(px(36.0))
        .h(px(20.0))
        .rounded(px(10.0))
        .px(px(2.0))
        .when(on, |this| this.justify_end())
        .bg(theme::color(if on {
            active.text_primary
        } else {
            active.bg_raised
        }))
        .opacity(if locked { 0.5 } else { 1.0 })
        .child(div().size(px(16.0)).rounded_full().bg(theme::color(if on {
            active.bg_panel
        } else {
            active.text_secondary
        })))
}

struct LibraryRowSpec {
    selector: &'static str,
    icon: &'static str,
    name: &'static str,
    meta: SharedString,
    status: &'static str,
    on: bool,
    locked: bool,
    focus: Option<FocusHandle>,
    active: &'static Theme,
    compact_h: bool,
}

fn library_row(spec: LibraryRowSpec) -> Stateful<Div> {
    let selector = spec.selector;
    let mut row = div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .w_full()
        .px(px(14.0))
        .py(px(if spec.compact_h { 4.0 } else { 10.0 }));
    if let Some(handle) = spec.focus {
        row = row.track_focus(&handle).tab_stop(true);
    }
    row.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .flex_1()
            .min_w_0()
            .child(
                Icon::new(spec.icon)
                    .size(px(18.0))
                    .color(spec.active.text_secondary),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .min_w_0()
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.0))
                            .text_color(theme::color(spec.active.text_primary))
                            .child(spec.name),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(theme::color(spec.active.text_secondary))
                            .child(spec.meta),
                    ),
            ),
    )
    .child(
        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .font_family(fonts::MONO)
                    .text_size(px(11.0))
                    .text_color(theme::color(spec.active.text_secondary))
                    .child(spec.status),
            )
            .child(toggle_switch(spec.on, spec.locked, spec.active)),
    )
}

fn simulator_section_header(
    view: gpui::Entity<FirstBootScreen>,
    focus: &FocusHandle,
    active: &'static Theme,
) -> Div {
    let click = view.clone();
    let key = view;
    section_header("4", "Simulator", None, active).child(
        div()
            .id("first-boot-other-engine")
            .debug_selector(|| "first-boot-other-engine".to_owned())
            .track_focus(focus)
            .tab_stop(true)
            .role(Role::Button)
            .aria_label("Use another SPICE engine")
            .focus_visible(|style| {
                style
                    .border_1()
                    .border_color(theme::color(active.focus_ring))
            })
            .cursor_pointer()
            .on_action({
                let view = click.clone();
                move |_: &NavConfirm, _, cx| {
                    cx.stop_propagation();
                    view.update(cx, |this, cx| this.toggle_other_engine(cx));
                }
            })
            .font_family("Inter")
            .text_size(px(11.5))
            .text_color(theme::color(active.text_primary))
            .child("Use another SPICE engine\u{2026}")
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                click.update(cx, |this, cx| this.toggle_other_engine(cx));
            })
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if !event.is_held
                    && !event.keystroke.modifiers.modified()
                    && (event.keystroke.key == "space" || event.keystroke.key == "enter")
                {
                    cx.stop_propagation();
                    key.update(cx, |this, cx| this.toggle_other_engine(cx));
                }
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PrefsPath, RecentFilesPath, RecoveryDir, WindowStatePath,
        actions::{ACTIONS, ScreenKind},
        key_target::{KeyTarget, KeyTargetRouter},
        persist::{Prefs, RecentFiles, SymbolStyle},
        shell::Screen,
        theme::{ActiveTheme, ThemeChoice},
        toast::ToastKind,
    };
    use gpui::{Modifiers, TestAppContext, VisualTestContext, px, size};
    use omnia_doc::Doc;
    use omnia_theme::{GRAPHITE, GRAY};
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("omnia-u3-5-{label}-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn isolate_dirs(cx: &mut TestAppContext, dir: &TestDir) -> PathBuf {
        let prefs_path = dir.file("prefs.ron");
        cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(RecentFilesPath(dir.file("recent.ron")));
            cx.set_global(WindowStatePath(dir.file("window.ron")));
            cx.set_global(RecoveryDir(dir.file("recovery")));
            cx.set_global(RecentFiles::default());
        });
        prefs_path
    }

    fn open_isolated_app(
        cx: &mut TestAppContext,
        dir: &TestDir,
        home: bool,
        paths: Vec<PathBuf>,
    ) -> (PathBuf, gpui::Entity<crate::Shell>, VisualTestContext) {
        let prefs_path = isolate_dirs(cx, dir);
        let (win, shell) = cx.update(|cx| {
            let win = crate::open_app(cx, None, home, paths).expect("open_app");
            let shell = win.entity(cx).expect("shell entity");
            (win, shell)
        });
        let mut vcx = VisualTestContext::from_window(win.into(), cx);
        vcx.simulate_resize(size(px(1440.0), px(900.0)));
        vcx.update(|window, _| window.activate_window());
        vcx.run_until_parked();
        (prefs_path, shell, vcx)
    }

    fn click_selector(vcx: &mut VisualTestContext, selector: &'static str) {
        let bounds = vcx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not drawn"));
        vcx.simulate_click(bounds.center(), Modifiers::none());
        vcx.run_until_parked();
    }

    fn keys(vcx: &mut VisualTestContext, strokes: &str) {
        vcx.simulate_keystrokes(strokes);
        vcx.run_until_parked();
    }

    /// `UTC-first-boot` (`UD15`, `UD10`): launching without `prefs.ron` shows First boot; pressing
    /// `Enter` writes `prefs.ron` with defaults and opens Home.
    #[gpui::test]
    fn utc_first_boot_missing_prefs_enter_writes_defaults_and_opens_home(cx: &mut TestAppContext) {
        let dir = TestDir::new("utc_first_boot");
        let (prefs_path, shell, mut vcx) = open_isolated_app(cx, &dir, false, Vec::new());

        assert!(vcx.debug_bounds("first-boot-screen").is_some());
        assert!(vcx.debug_bounds("home-screen").is_none());
        assert!(
            !prefs_path.exists(),
            "prefs.ron must not exist before Enter"
        );

        vcx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(matches!(shell.screen(), Screen::FirstBoot(_)));
            assert!(shell.workspace().is_none());
            let state = shell.workspace_entity().read(cx).command_state().unwrap();
            assert_eq!(state.read(cx).screen, ScreenKind::FirstBoot);
            assert_eq!(cx.global::<ActiveTheme>().choice, ThemeChoice::Graphite);
        });

        keys(&mut vcx, "enter");

        assert!(
            prefs_path.is_file(),
            "Enter on First boot must write prefs.ron"
        );
        let saved = Prefs::load(&prefs_path).expect("valid prefs.ron");
        assert_eq!(saved, Prefs::default());

        assert!(vcx.debug_bounds("first-boot-screen").is_none());
        assert!(vcx.debug_bounds("home-screen").is_some());
        vcx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(matches!(shell.screen(), Screen::Home(_)));
            assert!(shell.first_boot().is_none());
            let state = shell.workspace_entity().read(cx).command_state().unwrap();
            assert_eq!(state.read(cx).screen, ScreenKind::Home);
            assert_eq!(cx.global::<ActiveTheme>().theme, &GRAPHITE);
        });
    }

    /// `U3.5` done-when (`UD15`, `UD13`, `UQ12`, `UQ14`): choosing `Gray` before `Enter`
    /// live-previews `Gray` without stealing focus, writes `Gray` (and chosen `IEC` symbols) to
    /// `prefs.ron`, renders the next screen (`Home`) and any subsequently opened `Workspace`
    /// (`StatusBar`, `Readouts`, and `SheetCanvas`) in `Gray`, and subsequent launches open directly
    /// on `Home` in `Gray`.
    #[gpui::test]
    fn u3_5_choosing_gray_before_enter_writes_gray_and_renders_home_in_gray(
        cx: &mut TestAppContext,
    ) {
        let dir = TestDir::new("gray_before_enter");
        let (prefs_path, shell, mut vcx) = open_isolated_app(cx, &dir, false, Vec::new());

        let fb_focus = vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().clone();
            let focus = fb.read(cx).focus_handle(cx);
            assert!(focus.is_focused(window), "FirstBootScreen focused at start");
            focus
        });

        // Clicking Gray updates ActiveTheme live without stealing focus or writing prefs.ron yet.
        click_selector(&mut vcx, "first-boot-theme-gray");
        assert!(!prefs_path.exists());
        vcx.update(|window, cx| {
            assert!(
                fb_focus.is_focused(window),
                "UQ14: clicking Gray card must not steal GPUI focus"
            );
            let active = cx.global::<ActiveTheme>();
            assert_eq!(active.choice, ThemeChoice::Gray);
            assert_eq!(active.theme, &GRAY);
            let fb = shell.read(cx).first_boot().unwrap();
            assert_eq!(fb.read(cx).theme_choice(), ThemeChoice::Gray);
        });

        // Selecting IEC stores SymbolStyle::Iec in Prefs (UQ12).
        click_selector(&mut vcx, "first-boot-symbols-iec");
        vcx.update(|_, cx| {
            let fb = shell.read(cx).first_boot().unwrap();
            assert_eq!(fb.read(cx).symbol_style(), SymbolStyle::Iec);
        });

        // Pressing Enter accepts Gray + IEC, writes prefs.ron, and renders Home in Gray.
        let home_renders_before = vcx.update(|_, cx| shell.read(cx).home().read(cx).render_count());
        keys(&mut vcx, "enter");

        let saved = Prefs::load(&prefs_path).expect("saved prefs.ron");
        assert_eq!(saved.theme, ThemeChoice::Gray);
        assert_eq!(saved.symbols, SymbolStyle::Iec);
        assert!(vcx.debug_bounds("home-screen").is_some());
        vcx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(matches!(shell.screen(), Screen::Home(_)));
            assert!(shell.home().read(cx).render_count() > home_renders_before);
            let active = cx.global::<ActiveTheme>();
            assert_eq!(active.choice, ThemeChoice::Gray);
            assert_eq!(active.theme, &GRAY);
            let state = shell.workspace_entity().read(cx).command_state().unwrap();
            assert_eq!(state.read(cx).theme, ThemeChoice::Gray);
        });

        // Opening a document into the Workspace after First boot must also render StatusBar,
        // Readouts, and the sheet overlay in Gray (not stale launch Graphite).
        keys(&mut vcx, "ctrl-n");
        vcx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(matches!(shell.screen(), Screen::Workspace(_)));
            let ws = shell.workspace_entity().read(cx);
            assert_eq!(ws.status_bar().unwrap().read(cx).theme(), &GRAY);
            assert_eq!(ws.readouts().unwrap().read(cx).theme(), &GRAY);
            let overlay = ws
                .active_document()
                .unwrap()
                .read(cx)
                .canvas()
                .read(cx)
                .overlay()
                .unwrap();
            assert_eq!(overlay.read(cx).theme(), &GRAY);
        });

        // Simulated restart with the written prefs.ron opens directly on Home in Gray.
        let mut restart_cx = TestAppContext::single();
        let (_, restart_shell, mut restart_vcx) =
            open_isolated_app(&mut restart_cx, &dir, false, Vec::new());
        assert!(restart_vcx.debug_bounds("first-boot-screen").is_none());
        assert!(restart_vcx.debug_bounds("home-screen").is_some());
        restart_vcx.update(|_, cx| {
            assert!(matches!(restart_shell.read(cx).screen(), Screen::Home(_)));
            let active = cx.global::<ActiveTheme>();
            assert_eq!(active.choice, ThemeChoice::Gray);
            assert_eq!(active.theme, &GRAY);
            assert_eq!(cx.global::<Prefs>().symbols, SymbolStyle::Iec);
        });
    }

    /// `UD15`, `UQ9`, `SQ6`, `S4.3`: `"Open a sample"` opens a bundled example, section 3
    /// lists the built-in symbol set, section 4 defaults to `ngspice` and runs the off-UI-thread
    /// `STC-lin-01` self-test (`RIS-C` passes in `< 500 ms`; `ngspice` passes when bundled or
    /// reports `Unavailable` cleanly), and clicking `"Start designing"` writes `prefs.ron`
    /// (including `Match system` and chosen simulator) and opens Home.
    #[gpui::test]
    fn u3_5_start_button_system_theme_disabled_sample_and_reserved_rows(cx: &mut TestAppContext) {
        let dir = TestDir::new("start_and_reserved");
        let (prefs_path, shell, mut vcx) = open_isolated_app(cx, &dir, false, Vec::new());

        assert!(vcx.debug_bounds("first-boot-libraries").is_some());
        assert!(vcx.debug_bounds("first-boot-lib-basics").is_some());
        assert!(vcx.debug_bounds("first-boot-lib-kicad").is_none());
        assert!(vcx.debug_bounds("first-boot-lib-own").is_some());
        assert!(vcx.debug_bounds("first-boot-features").is_some());
        assert!(vcx.debug_bounds("first-boot-simulator").is_some());
        assert!(vcx.debug_bounds("first-boot-sim-ngspice").is_some());
        assert!(vcx.debug_bounds("first-boot-sim-risc").is_some());
        assert!(vcx.debug_bounds("first-boot-other-engine").is_some());
        assert!(vcx.debug_bounds("first-boot-open-sample").is_some());
        assert!(vcx.debug_bounds("first-boot-start").is_some());

        vcx.update(|_, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert_eq!(fb.builtin_symbol_count(), SymbolLibrary::builtin().len());
            assert!(fb.builtin_symbol_count() > 0);
            assert_eq!(fb.sim_engine(), EngineChoice::Ngspice);
            match fb.risc_status() {
                SelfTestStatus::Passed { elapsed } => {
                    assert!(
                        *elapsed < std::time::Duration::from_millis(500),
                        "RIS-C self-test took {elapsed:?}"
                    );
                }
                other => panic!("expected RIS-C self-test to pass, got {other:?}"),
            }
            match fb.ngspice_status() {
                SelfTestStatus::Passed { elapsed } => {
                    assert!(
                        *elapsed < std::time::Duration::from_millis(500),
                        "ngspice self-test took {elapsed:?}"
                    );
                }
                SelfTestStatus::Unavailable => {}
                other => panic!("unexpected ngspice self-test status: {other:?}"),
            }
        });

        // Choosing Match system and RIS-C, then clicking "Start designing" persists both and opens Home.
        click_selector(&mut vcx, "first-boot-theme-system");
        click_selector(&mut vcx, "first-boot-sim-risc");
        click_selector(&mut vcx, "first-boot-start");

        let saved = Prefs::load(&prefs_path).expect("saved prefs.ron");
        assert_eq!(saved.theme, ThemeChoice::System);
        assert_eq!(saved.simulator.engine, SimEngineFile::RiscPreview);
        assert!(vcx.debug_bounds("home-screen").is_some());
        vcx.update(|_, cx| {
            let ws = shell.read(cx).workspace_entity().read(cx);
            assert_eq!(
                ws.sim_controller().unwrap().read(cx).engine(),
                EngineChoice::RiscPreview
            );
        });
    }

    /// `UD3`, `UQ14`, `UINV12`: First boot reuses the `Shell`-hosted `KeyTargetRouter` outside any
    /// `Workspace` (no second router), supports `Tab`/`Shift+Tab`, `Left`/`Right` cycling and
    /// `Space` selection on radio cards, ensures `Enter` never reverts a pointer selection when an
    /// unselected card still holds keyboard focus, supports keyboard activation of `"Start
    /// designing"`, and writes no `prefs.ron` on close or `Ctrl+Q`.
    #[gpui::test]
    fn u3_5_keyboard_navigation_reuses_shell_key_target_router(cx: &mut TestAppContext) {
        let dir = TestDir::new("keyboard_router");
        let (prefs_path, shell, mut vcx) = open_isolated_app(cx, &dir, false, Vec::new());

        vcx.update(|window, cx| {
            let shell = shell.read(cx);
            let router = KeyTargetRouter::for_window(window, cx).expect("Shell router installed");
            assert_eq!(&router, shell.router());
            assert_eq!(router.read(cx).target(), KeyTarget::Sheet);
        });

        // Tab reaches Graphite; Right cycles to Gray (live preview) and then Match system; Left
        // returns to Gray.
        keys(&mut vcx, "tab");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.theme_focus[0].is_focused(window));
        });
        keys(&mut vcx, "right");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.theme_focus[1].is_focused(window));
            assert_eq!(fb.theme_choice(), ThemeChoice::Gray);
            assert_eq!(cx.global::<ActiveTheme>().theme, &GRAY);
        });
        keys(&mut vcx, "right");
        vcx.update(|_, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert_eq!(fb.theme_choice(), ThemeChoice::System);
        });
        keys(&mut vcx, "left");
        vcx.update(|_, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert_eq!(fb.theme_choice(), ThemeChoice::Gray);
        });

        // Tab forward from Gray -> Match system -> IEEE -> IEC, then Shift+Tab back to IEEE and
        // forward to IEC again; Space on a focused option selects without leaving First boot.
        keys(&mut vcx, "tab");
        keys(&mut vcx, "tab");
        keys(&mut vcx, "tab");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.symbol_focus[1].is_focused(window));
            assert_eq!(fb.symbol_style(), SymbolStyle::Ieee);
        });
        keys(&mut vcx, "shift-tab");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.symbol_focus[0].is_focused(window));
        });
        keys(&mut vcx, "tab");
        keys(&mut vcx, "space");
        assert!(vcx.debug_bounds("first-boot-screen").is_some());
        assert!(!prefs_path.exists());
        vcx.update(|_, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert_eq!(fb.symbol_style(), SymbolStyle::Iec);
        });

        // Pointer selection while another card holds keyboard focus must NOT be reverted by Enter
        // (regression check for UD15 + UQ14): focus Graphite with Tab, click Gray, then press Enter.
        let pointer_dir = TestDir::new("pointer_after_tab_focus");
        let mut pointer_cx = TestAppContext::single();
        let (pointer_prefs, pointer_shell, mut pointer_vcx) =
            open_isolated_app(&mut pointer_cx, &pointer_dir, false, Vec::new());
        keys(&mut pointer_vcx, "tab");
        pointer_vcx.update(|window, cx| {
            let fb = pointer_shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.theme_focus[0].is_focused(window));
        });
        click_selector(&mut pointer_vcx, "first-boot-theme-gray");
        pointer_vcx.update(|window, cx| {
            let fb = pointer_shell.read(cx).first_boot().unwrap().read(cx);
            // Pointer click keeps GPUI focus on Graphite (UQ14) while changing theme to Gray.
            assert!(fb.theme_focus[0].is_focused(window));
            assert_eq!(fb.theme_choice(), ThemeChoice::Gray);
        });
        keys(&mut pointer_vcx, "enter");
        assert!(pointer_vcx.debug_bounds("first-boot-screen").is_none());
        assert!(pointer_vcx.debug_bounds("home-screen").is_some());
        let pointer_saved = Prefs::load(&pointer_prefs).expect("saved prefs.ron");
        assert_eq!(pointer_saved.theme, ThemeChoice::Gray);

        // Tabbing past IEC reaches Your own parts, then "Use another SPICE engine" (the
        // section header sits above the rows), then the Simulator radio rows, "Open a sample"
        // and "Start designing".
        keys(&mut vcx, "tab");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.own_parts_focus.is_focused(window));
        });
        keys(&mut vcx, "tab");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.other_engine_focus.is_focused(window));
        });
        keys(&mut vcx, "tab");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.sim_focus[0].is_focused(window));
            assert_eq!(fb.sim_engine(), EngineChoice::Ngspice);
        });
        keys(&mut vcx, "right");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.sim_focus[1].is_focused(window));
            assert_eq!(fb.sim_engine(), EngineChoice::RiscPreview);
        });
        keys(&mut vcx, "left");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.sim_focus[0].is_focused(window));
            assert_eq!(fb.sim_engine(), EngineChoice::Ngspice);
        });
        keys(&mut vcx, "tab");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.sim_focus[1].is_focused(window));
        });
        keys(&mut vcx, "space");
        vcx.update(|_, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert_eq!(fb.sim_engine(), EngineChoice::RiscPreview);
        });
        keys(&mut vcx, "tab");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.sample_focus.is_focused(window));
        });
        keys(&mut vcx, "tab");
        vcx.update(|window, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(fb.start_focus.is_focused(window));
        });
        keys(&mut vcx, "space");
        let saved = Prefs::load(&prefs_path).expect("saved prefs.ron");
        assert_eq!(saved.theme, ThemeChoice::Gray);
        assert_eq!(saved.symbols, SymbolStyle::Iec);
        assert_eq!(saved.simulator.engine, SimEngineFile::RiscPreview);
        assert!(vcx.debug_bounds("home-screen").is_some());

        // Closing the window while on FirstBoot after previewing Gray must not write prefs.ron.
        let close_dir = TestDir::new("close_without_accept");
        let mut close_cx = TestAppContext::single();
        let (close_prefs, _, mut close_vcx) =
            open_isolated_app(&mut close_cx, &close_dir, false, Vec::new());
        click_selector(&mut close_vcx, "first-boot-theme-gray");
        assert!(close_vcx.simulate_close());
        close_vcx.run_until_parked();
        assert!(
            !close_prefs.exists(),
            "closing FirstBoot without accepting must not write prefs.ron"
        );

        // Ctrl+Q on FirstBoot closes the window cleanly without writing prefs.ron.
        let quit_dir = TestDir::new("quit_without_accept");
        let mut quit_cx = TestAppContext::single();
        let (quit_prefs, _, mut quit_vcx) =
            open_isolated_app(&mut quit_cx, &quit_dir, false, Vec::new());
        click_selector(&mut quit_vcx, "first-boot-theme-gray");
        keys(&mut quit_vcx, "ctrl-q");
        assert!(quit_cx.windows().is_empty());
        assert!(
            !quit_prefs.exists(),
            "Ctrl+Q on FirstBoot must not write prefs.ron"
        );
    }

    /// `UINV5`, `UD1`, `UD3`: on `FirstBoot`, no menu bar is mounted and disabled shell/workspace
    /// actions do nothing (`Ctrl+N`, `Ctrl+O`, `Ctrl+,`, `F1`, `F10`, `Alt+F`, `Ctrl+S`, `Ctrl+1`,
    /// `Ctrl+Shift+H`).
    #[gpui::test]
    fn u3_5_uinv5_first_boot_gates_disabled_actions_and_omits_menu_bar(cx: &mut TestAppContext) {
        let dir = TestDir::new("uinv5");
        let (prefs_path, shell, mut vcx) = open_isolated_app(cx, &dir, false, Vec::new());

        assert!(vcx.debug_bounds("title-bar").is_none());
        assert!(vcx.debug_bounds("menu-bar").is_none());
        assert!(vcx.debug_bounds("first-boot-window-bar").is_some());

        vcx.update(|_, cx| {
            let state = *shell
                .read(cx)
                .workspace_entity()
                .read(cx)
                .command_state()
                .unwrap()
                .read(cx);
            assert_eq!(state.screen, ScreenKind::FirstBoot);
            for spec in ACTIONS {
                let enabled = (spec.enabled)(&state);
                let expected = matches!(spec.id, "file.quit" | "view.fullscreen");
                assert_eq!(
                    enabled, expected,
                    "UINV5: action {} enabled mismatch on FirstBoot",
                    spec.id
                );
            }
        });

        for stroke in [
            "ctrl-n",
            "ctrl-o",
            "ctrl-s",
            "ctrl-w",
            "ctrl-,",
            "f1",
            "f10",
            "alt-f",
            "ctrl-1",
            "ctrl-shift-h",
        ] {
            keys(&mut vcx, stroke);
            assert!(
                vcx.debug_bounds("first-boot-screen").is_some(),
                "UINV5: {stroke} must not leave FirstBoot"
            );
            vcx.update(|_, cx| {
                let shell = shell.read(cx);
                assert!(
                    !shell.modal_layer().read(cx).is_open(),
                    "UINV5: {stroke} must not open a modal on FirstBoot"
                );
                assert!(
                    shell.workspace_entity().read(cx).documents().is_empty(),
                    "UINV5: {stroke} must not open documents on FirstBoot"
                );
            });
        }
        assert!(!prefs_path.exists());
    }

    /// `UK9`, `UK1`, `UD1`, `UD10`, `UD15`: verifies exact `UK9` bounds at 1440x900, non-overlapping
    /// responsive layout at `UK1` minimum 960x600, window-controls presence by platform, and
    /// startup routing for CLI paths, `--home`, and unreadable `prefs.ron`.
    #[gpui::test]
    fn u3_5_uk9_bounds_small_window_and_startup_routing(cx: &mut TestAppContext) {
        let dir = TestDir::new("bounds_and_routing");
        let (_, _, mut vcx) = open_isolated_app(cx, &dir, false, Vec::new());

        let hero = vcx.debug_bounds("first-boot-hero").expect("hero bounds");
        let setup = vcx.debug_bounds("first-boot-setup").expect("setup bounds");
        let body = vcx.debug_bounds("first-boot-body").expect("body bounds");
        let footer = vcx
            .debug_bounds("first-boot-footer")
            .expect("footer bounds");

        // UK9 at 1440x900: Hero 588 wide at (12, 12); Setup at x = 640, 760 wide.
        assert!((f32::from(hero.origin.x) - HERO_INSET).abs() <= 0.5);
        assert!((f32::from(hero.origin.y) - HERO_INSET).abs() <= 0.5);
        assert!((f32::from(hero.size.width) - HERO_WIDTH).abs() <= 0.5);
        assert!((f32::from(setup.origin.x) - SETUP_X).abs() <= 0.5);
        assert!((f32::from(setup.size.width) - SETUP_WIDTH).abs() <= 0.5);
        assert!(hero.right() < setup.left());
        assert!(body.bottom() <= footer.top());

        // Platform window controls guard (UD1, UK9).
        let draws_controls = vcx.update(|window, _| title_bar::draws_window_controls(window));
        for control in WindowControl::ALL {
            assert_eq!(
                vcx.debug_bounds(control.selector()).is_some(),
                draws_controls,
                "window control {} visibility must match draws_window_controls",
                control.selector()
            );
        }

        // UK1 minimum 960x600: all major regions fit inside the viewport with zero overlap.
        vcx.simulate_resize(size(px(960.0), px(600.0)));
        vcx.run_until_parked();
        let hero_s = vcx.debug_bounds("first-boot-hero").expect("hero at 960");
        let setup_s = vcx.debug_bounds("first-boot-setup").expect("setup at 960");
        let body_s = vcx.debug_bounds("first-boot-body").expect("body at 960");
        let footer_s = vcx
            .debug_bounds("first-boot-footer")
            .expect("footer at 960");
        let sample_s = vcx
            .debug_bounds("first-boot-open-sample")
            .expect("sample btn at 960");
        let start_s = vcx
            .debug_bounds("first-boot-start")
            .expect("start btn at 960");
        let libs_s = vcx
            .debug_bounds("first-boot-libraries")
            .expect("libraries row at 960");
        let sim_s = vcx
            .debug_bounds("first-boot-simulator")
            .expect("simulator row at 960");
        assert!(hero_s.right() < setup_s.left());
        assert!(setup_s.right() <= px(960.0));
        assert!(footer_s.bottom() <= px(600.0));
        assert!(body_s.bottom() <= footer_s.top());
        assert!(libs_s.bottom() < sim_s.top());
        assert!(
            sim_s.bottom() <= body_s.bottom(),
            "simulator row (section 4) must remain visible without scrolling at 960x600: sim={:?} body={:?}",
            sim_s,
            body_s
        );
        assert!(sample_s.right() < start_s.left());

        // UD15: missing prefs.ron with CLI file paths skips FirstBoot and opens Workspace.
        let cli_dir = TestDir::new("cli_paths");
        let sample_path = cli_dir.file("circuit.omnia");
        let mut doc_bytes = Vec::new();
        Doc::new().save(&mut doc_bytes).expect("save doc");
        fs::write(&sample_path, doc_bytes).expect("write .omnia");
        let mut cli_cx = TestAppContext::single();
        let (cli_prefs, cli_shell, mut cli_vcx) =
            open_isolated_app(&mut cli_cx, &cli_dir, false, vec![sample_path]);
        assert!(cli_vcx.debug_bounds("first-boot-screen").is_none());
        assert!(!cli_prefs.exists());
        cli_vcx.update(|_, cx| {
            assert!(matches!(cli_shell.read(cx).screen(), Screen::Workspace(_)));
        });

        // UD15: missing prefs.ron with `--home` opens Home directly.
        let home_dir = TestDir::new("force_home");
        let mut home_cx = TestAppContext::single();
        let (home_prefs, home_shell, mut home_vcx) =
            open_isolated_app(&mut home_cx, &home_dir, true, Vec::new());
        assert!(home_vcx.debug_bounds("home-screen").is_some());
        assert!(home_vcx.debug_bounds("first-boot-screen").is_none());
        assert!(!home_prefs.exists());
        home_vcx.update(|_, cx| {
            assert!(matches!(home_shell.read(cx).screen(), Screen::Home(_)));
        });

        // UD10: unreadable prefs.ron opens Home (not FirstBoot) with warning toast and leaves the
        // file untouched on disk.
        let corrupt_dir = TestDir::new("corrupt_prefs");
        let corrupt_path = corrupt_dir.file("prefs.ron");
        fs::write(&corrupt_path, "not valid ron (((").expect("write corrupt prefs");
        let mut corrupt_cx = TestAppContext::single();
        let (_, corrupt_shell, mut corrupt_vcx) =
            open_isolated_app(&mut corrupt_cx, &corrupt_dir, false, Vec::new());
        assert!(corrupt_vcx.debug_bounds("home-screen").is_some());
        assert!(corrupt_vcx.debug_bounds("first-boot-screen").is_none());
        corrupt_vcx.update(|_, cx| {
            let ws = corrupt_shell.read(cx).workspace_entity().read(cx);
            let toasts = ws.toast_layer().unwrap().read(cx).toasts();
            assert_eq!(toasts.len(), 1);
            assert_eq!(toasts[0].kind, ToastKind::Warning);
        });
        assert_eq!(
            fs::read_to_string(&corrupt_path).unwrap(),
            "not valid ron ((("
        );
    }

    /// `S4.3`, `D8`: without `SelfTestOverride`, `FirstBootScreen::new` initializes both engine
    /// statuses to `SelfTestStatus::Running` synchronously before background work parks.
    #[gpui::test]
    fn s4_3_d8_initial_selftest_status_is_running_before_parked(cx: &mut TestAppContext) {
        let dir = TestDir::new("d8_running_before_parked");
        isolate_dirs(cx, &dir);
        let (win, shell) = cx.update(|cx| {
            assert!(cx.try_global::<SelfTestOverride>().is_none());
            let win = crate::open_app(cx, None, false, Vec::new()).expect("open_app");
            let shell = win.entity(cx).expect("shell entity");
            (win, shell)
        });
        cx.update(|cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert_eq!(fb.ngspice_status(), &SelfTestStatus::Running);
            assert_eq!(fb.risc_status(), &SelfTestStatus::Running);
        });
        let mut vcx = VisualTestContext::from_window(win.into(), cx);
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            let fb = shell.read(cx).first_boot().unwrap().read(cx);
            assert!(matches!(fb.risc_status(), SelfTestStatus::Passed { .. }));
            assert!(matches!(
                fb.ngspice_status(),
                SelfTestStatus::Passed { .. } | SelfTestStatus::Unavailable
            ));
        });
    }

    /// `PQ4`: choosing a valid unpacked library folder remembers it in `prefs.ron` on accept,
    /// and an invalid folder is refused without storing a path.
    #[gpui::test]
    fn first_boot_parts_folder_is_validated_and_persisted(cx: &mut TestAppContext) {
        let dir = TestDir::new("parts_folder");
        let pack = dir.0.join("user-lib");
        fs::create_dir_all(pack.join("parts/opamps")).expect("pack dirs");
        let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let part_toml =
            fs::read_to_string(workspace_root.join("library/parts/opamps/opamp-generic.toml"))
                .unwrap()
                .replace(
                    "file = \"models/opamps/opamp-generic.lib\"",
                    "file = \"model.lib\"",
                );
        let model_lib =
            fs::read_to_string(workspace_root.join("library/models/opamps/opamp-generic.lib"))
                .unwrap();
        fs::write(
            pack.join("manifest.toml"),
            "schema = 1\nid = \"unpacked\"\nname = \"Unpacked\"\nversion = \"1.0.0\"\n",
        )
        .unwrap();
        fs::write(pack.join("parts/opamps/opamp-generic.toml"), part_toml).unwrap();
        fs::write(pack.join("model.lib"), model_lib).unwrap();

        let (prefs_path, shell, mut vcx) = open_isolated_app(cx, &dir, false, Vec::new());
        vcx.update(|_, cx| {
            shell
                .read(cx)
                .first_boot()
                .unwrap()
                .clone()
                .update(cx, |fb, cx| {
                    fb.apply_parts_folder(dir.0.join("not-a-library"), cx);
                    assert!(fb.parts_dir().is_none());
                    assert!(fb.parts_error.is_some());
                    fb.apply_parts_folder(pack.clone(), cx);
                    assert_eq!(fb.parts_dir(), Some(&pack));
                    assert_eq!(fb.mounted_part_count, Some(1));
                });
        });
        keys(&mut vcx, "enter");
        let saved = Prefs::load(&prefs_path).expect("saved prefs.ron");
        assert_eq!(saved.parts_dir.as_deref(), Some(pack.as_path()));
    }

    /// Enter and Space on the focused parts and engine controls must run those controls,
    /// not accept first boot (`NavConfirm` otherwise writes `prefs.ron`).
    #[gpui::test]
    fn first_boot_enter_and_space_activate_focused_parts_and_engine_controls(
        cx: &mut TestAppContext,
    ) {
        let dir = TestDir::new("enter_controls");
        let (prefs_path, shell, mut vcx) = open_isolated_app(cx, &dir, false, Vec::new());

        vcx.update(|window, cx| {
            let handle = shell
                .read(cx)
                .first_boot()
                .unwrap()
                .read(cx)
                .own_parts_focus
                .clone();
            window.focus(&handle, cx);
        });
        keys(&mut vcx, "enter");
        assert!(!prefs_path.exists());
        assert!(vcx.debug_bounds("first-boot-screen").is_some());
        assert!(cx.did_prompt_for_paths());

        let space_dir = TestDir::new("space_parts");
        let mut space_cx = TestAppContext::single();
        let (space_prefs, space_shell, mut space_vcx) =
            open_isolated_app(&mut space_cx, &space_dir, false, Vec::new());
        space_vcx.update(|window, cx| {
            let handle = space_shell
                .read(cx)
                .first_boot()
                .unwrap()
                .read(cx)
                .own_parts_focus
                .clone();
            window.focus(&handle, cx);
        });
        keys(&mut space_vcx, "space");
        assert!(!space_prefs.exists());
        assert!(space_vcx.debug_bounds("first-boot-screen").is_some());
        assert!(space_cx.did_prompt_for_paths());

        let engine_dir = TestDir::new("enter_engine");
        let mut engine_cx = TestAppContext::single();
        let (engine_prefs, engine_shell, mut engine_vcx) =
            open_isolated_app(&mut engine_cx, &engine_dir, false, Vec::new());
        engine_vcx.update(|window, cx| {
            let handle = engine_shell
                .read(cx)
                .first_boot()
                .unwrap()
                .read(cx)
                .other_engine_focus
                .clone();
            window.focus(&handle, cx);
        });
        keys(&mut engine_vcx, "enter");
        assert!(!engine_prefs.exists());
        assert!(engine_vcx.debug_bounds("first-boot-screen").is_some());
        engine_vcx.update(|_, cx| {
            let fb = engine_shell.read(cx).first_boot().unwrap().read(cx);
            assert_eq!(fb.sim_engine(), EngineChoice::RiscPreview);
        });
        keys(&mut engine_vcx, "space");
        assert!(!engine_prefs.exists());
        engine_vcx.update(|_, cx| {
            let fb = engine_shell.read(cx).first_boot().unwrap().read(cx);
            assert_eq!(fb.sim_engine(), EngineChoice::Ngspice);
        });
    }

    /// Bundled examples exist, so `"Open a sample"` accepts setup and opens the first one.
    #[gpui::test]
    fn first_boot_open_sample_opens_bundled_example(cx: &mut TestAppContext) {
        let dir = TestDir::new("open_sample");
        let (prefs_path, shell, mut vcx) = open_isolated_app(cx, &dir, false, Vec::new());
        click_selector(&mut vcx, "first-boot-open-sample");
        assert!(prefs_path.is_file());
        vcx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(matches!(shell.screen(), Screen::Workspace(_)));
            assert!(!shell.workspace_entity().read(cx).documents().is_empty());
        });
    }
}
