//! The workspace screen (UD4, UD12, UK2 to UK6, UK11): title and menu bar, toolbar, the sheet
//! with the instruments strip, the Toolbox and bottom docks, the tab row and the status bar.
//!
//! Every region is its own entity embedded with `.cached(..)` (UD4, D7): a hover, a menu, a
//! `CommandState` flip or a status update notifies only its own view, and when `Workspace`
//! itself re-renders for a layout change, each unchanged child replays its previous frame (G6).
//! `Workspace` is notified only by a dock toggle or a splitter drag (and, from U2.2, a tab
//! switch). A dock change resizes the sheet, which repaints it at most once per frame (UB3).

use crate::{
    actions::{
        self, CommandState, InstrumentKind, ScreenKind, ToggleInstrument, ToggleResults,
        ToggleSpreadsheet, ToggleToolbox, ZoomFit, ZoomIn, ZoomOut,
    },
    chrome::{
        MenuBar, TitleBar, Toolbar,
        tab_strip::{TAB_ROW_HEIGHT, TabInfo, TabStrip},
        title_bar::TITLE_BAR_HEIGHT,
        toolbar::TOOLBAR_HEIGHT,
    },
    instruments::{InstrumentStrip, strip::STRIP_WIDTH},
    panels::{BOTTOM_PANEL_GAP, DockLayout, Panel, ResolvedDocks, StubPanel},
    readout::{READOUTS_WIDTH, Readouts},
    status_bar::{STATUS_BAR_HEIGHT, StatusBar},
    theme,
    widgets::splitter::{Splitter, SplitterDragEvent},
};
use gpui::{
    App, Bounds, Context, Entity, FontWeight, StyleRefinement, Window, div, prelude::*, px,
};
use omnia_canvas::{Camera, OverlayView, SheetCanvas, tool::Tool};
use omnia_doc::{Doc, Pt};
use omnia_symbols::SymbolLibrary;
use std::{num::NonZeroU64, rc::Rc};

/// The sheet's offset below the toolbar (UK4).
pub const SHEET_TOP_GAP: f32 = 6.0;
/// The sheet's left edge and the strip's right edge inset from the window (UK4).
pub const EDGE_INSET: f32 = 8.0;
/// Space between the sheet and the strip (UK4).
pub const STRIP_GAP: f32 = 6.0;
/// The sheet's corner radius (UK4).
pub const SHEET_RADIUS: f32 = 10.0;
/// The tab row's offset below the sheet (UK5).
pub const TAB_ROW_GAP: f32 = 8.0;
/// Space between the tab row and the status bar (mockup: tabs at 818 + 32, status bar at 860).
pub const STATUS_GAP: f32 = 10.0;
/// The first document's name (UK14).
pub const FIRST_UNTITLED: &str = "Untitled 1";

/// The region the docks and the sheet share for a window of `viewport` logical pixels: right
/// of the window's left inset, left of the strip, between the toolbar and the tab row.
pub fn dock_area(viewport: (f32, f32)) -> (f32, f32) {
    let width = viewport.0 - EDGE_INSET - STRIP_GAP - STRIP_WIDTH - EDGE_INSET;
    let height = viewport.1
        - TITLE_BAR_HEIGHT
        - TOOLBAR_HEIGHT
        - SHEET_TOP_GAP
        - TAB_ROW_GAP
        - TAB_ROW_HEIGHT
        - STATUS_GAP
        - STATUS_BAR_HEIGHT;
    (width.max(0.0), height.max(0.0))
}

/// Instruments with a sheet symbol, placed by the strip, Window > Instruments and
/// [`ToggleInstrument`] (S3.2). The others have no symbol yet; floating frames arrive with U4.1.
pub const SHEET_INSTRUMENTS: [(InstrumentKind, &str, &str); 3] = [
    (
        InstrumentKind::Oscilloscope,
        "Instrument-Omnia-XSC",
        "window.instrument.oscilloscope",
    ),
    (
        InstrumentKind::Multimeter,
        "Instrument-Omnia-XMM",
        "window.instrument.multimeter",
    ),
    (
        InstrumentKind::BodePlotter,
        "Instrument-Omnia-XBP",
        "window.instrument.bode_plotter",
    ),
];

pub struct Workspace {
    frames_remaining: Option<NonZeroU64>,
    sheet: Option<Sheet>,
    renders: u64,
}

/// The workspace's views, each a separately cached entity (UD4, D7).
struct Sheet {
    state: Entity<CommandState>,
    title_bar: Entity<TitleBar>,
    menu_bar: Entity<MenuBar>,
    toolbar: Entity<Toolbar>,
    canvas: Entity<SheetCanvas>,
    strip: Entity<InstrumentStrip>,
    tab_strip: Entity<TabStrip>,
    panels: [Entity<StubPanel>; 3],
    status_bar: Entity<StatusBar>,
    readouts: Entity<Readouts>,
    docks: DockLayout,
    /// The dock area at the last render, for splitter drags between renders.
    area: (f32, f32),
}

impl Workspace {
    /// The text-only workspace (the T0.2 font check renders this one).
    pub fn new(frames_remaining: Option<NonZeroU64>) -> Self {
        Self {
            frames_remaining,
            sheet: None,
            renders: 0,
        }
    }

    /// Adds the full workspace around one untitled document: the sheet starting at 100%
    /// centred on the sheet origin, with pan and zoom (T1.5), the chrome, the strip, the docks
    /// (closed) and the status bar.
    pub fn with_sheet(mut self, cx: &mut Context<Self>) -> Self {
        let theme = theme::theme(cx);
        let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
        let doc = cx.new(|_| Doc::new());
        let overlay = cx.new(|cx| OverlayView::new(doc.clone(), camera.clone(), theme, cx));
        let canvas = cx.new(|cx| {
            let mut canvas = SheetCanvas::new(camera, theme, cx);
            canvas.set_doc(Some(doc), cx);
            canvas.set_overlay(Some(overlay), cx);
            canvas.set_place_provider(
                Some(Rc::new(|request| {
                    omnia_parts::Catalog::builtin()
                        .place_symbol(
                            request.symbol,
                            request.at,
                            request.orient,
                            request.designator,
                            None,
                        )
                        .ok()
                })),
                cx,
            );
            canvas
        });
        let state = cx.new(|_| CommandState {
            screen: ScreenKind::Workspace,
            has_document: true,
            tab_count: 1,
            untitled: true,
            ..CommandState::default()
        });
        let menu_bar = cx.new(|cx| MenuBar::new(state.clone(), SymbolLibrary::builtin(), cx));
        let title_bar = cx.new(|_| TitleBar::new(menu_bar.clone()));
        let toolbar = cx.new(|cx| Toolbar::new(state.clone(), cx));
        let strip = cx.new(|_| InstrumentStrip::new());
        let tab_strip = cx.new(|_| {
            TabStrip::new(vec![TabInfo {
                title: FIRST_UNTITLED.into(),
                modified: false,
            }])
        });
        let panels = Panel::ALL.map(|panel| cx.new(|_| StubPanel::new(panel)));
        let status_bar = cx.new(|_| StatusBar::new(theme));
        let readouts = cx.new(|cx| Readouts::new(&canvas, theme, cx));
        self.sheet = Some(Sheet {
            state,
            title_bar,
            menu_bar,
            toolbar,
            canvas,
            strip,
            tab_strip,
            panels,
            status_bar,
            readouts,
            docks: DockLayout::default(),
            area: (0.0, 0.0),
        });
        self
    }

    /// Shows the document name in the drawn and the window title (UD1); `Shell` calls this
    /// once the window exists.
    pub fn show_title(&self, window: &mut Window, cx: &mut App) {
        if let Some(sheet) = &self.sheet {
            sheet.title_bar.update(cx, |bar, cx| {
                bar.set_document(Some(FIRST_UNTITLED), false, window, cx)
            });
        }
    }

    fn place_instrument(&self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(symbol) = omnia_symbols::SymbolLibrary::builtin().by_name(name) else {
            return;
        };
        let Some(canvas) = self.canvas() else {
            return;
        };
        let sheet_focus = canvas.read(cx).focus_handle().clone();
        if let Some(overlay) = canvas.read(cx).overlay() {
            overlay.update(cx, |overlay, cx| {
                overlay.set_tool(Tool::Place(symbol), cx);
                // The tool needs `Sheet`'s keys. Focus moves (one sheet repaint) only when it
                // is outside the sheet (UQ14).
                if !sheet_focus.contains_focused(window, cx) {
                    window.focus(overlay.focus_handle(), cx);
                }
            });
        }
    }

    fn toggle_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        sheet.docks.toggle(panel);
        let open = sheet.docks.is_open(panel);
        sheet
            .tab_strip
            .update(cx, |strip, cx| strip.set_panel_open(panel, open, cx));
        let docks = sheet.docks;
        sheet.state.update(cx, |state, cx| {
            state.toolbox = docks.toolbox;
            state.spreadsheet = docks.spreadsheet;
            state.results = docks.results;
            cx.notify();
        });
        cx.notify();
    }

    fn drag_splitter(&mut self, panel: Panel, delta: f32, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let changed = match panel {
            Panel::Toolbox => sheet.docks.drag_toolbox(delta, sheet.area),
            Panel::Spreadsheet | Panel::Results => sheet.docks.drag_bottom(delta, sheet.area),
        };
        if changed {
            cx.notify();
        }
    }

    fn zoom(&self, steps: i32, window: &mut Window, cx: &mut App) {
        if let Some(canvas) = self.canvas() {
            canvas.update(cx, |canvas, cx| canvas.zoom_step(steps, window, cx));
        }
    }

    pub fn canvas(&self) -> Option<&Entity<SheetCanvas>> {
        self.sheet.as_ref().map(|sheet| &sheet.canvas)
    }

    pub fn status_bar(&self) -> Option<&Entity<StatusBar>> {
        self.sheet.as_ref().map(|sheet| &sheet.status_bar)
    }

    pub fn readouts(&self) -> Option<&Entity<Readouts>> {
        self.sheet.as_ref().map(|sheet| &sheet.readouts)
    }

    pub fn menu_bar(&self) -> Option<&Entity<MenuBar>> {
        self.sheet.as_ref().map(|sheet| &sheet.menu_bar)
    }

    pub fn title_bar(&self) -> Option<&Entity<TitleBar>> {
        self.sheet.as_ref().map(|sheet| &sheet.title_bar)
    }

    pub fn toolbar(&self) -> Option<&Entity<Toolbar>> {
        self.sheet.as_ref().map(|sheet| &sheet.toolbar)
    }

    pub fn instrument_strip(&self) -> Option<&Entity<InstrumentStrip>> {
        self.sheet.as_ref().map(|sheet| &sheet.strip)
    }

    pub fn tab_strip(&self) -> Option<&Entity<TabStrip>> {
        self.sheet.as_ref().map(|sheet| &sheet.tab_strip)
    }

    pub fn panel(&self, panel: Panel) -> Option<&Entity<StubPanel>> {
        self.sheet
            .as_ref()
            .map(|sheet| &sheet.panels[panel as usize])
    }

    pub fn command_state(&self) -> Option<&Entity<CommandState>> {
        self.sheet.as_ref().map(|sheet| &sheet.state)
    }

    /// The chosen dock layout.
    pub fn docks(&self) -> Option<DockLayout> {
        self.sheet.as_ref().map(|sheet| sheet.docks)
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn text_only() -> gpui::Div {
        div()
            .p_4()
            .gap_2()
            .flex()
            .flex_col()
            .child(
                div()
                    .font_family("Inter")
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(17.0))
                    .child("Omnia — Inter SemiBold 17 px"),
            )
            .child(
                div()
                    .font_family("Source Code Pro")
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(13.0))
                    .child("grid 2.54  zoom 100% — Source Code Pro Medium 13 px"),
            )
    }
}

fn splitter(panel: Panel, cx: &mut Context<Workspace>) -> Splitter {
    let (id, label) = match panel {
        Panel::Toolbox => ("splitter-toolbox", "Toolbox splitter"),
        Panel::Spreadsheet | Panel::Results => ("splitter-bottom", "Bottom dock splitter"),
    };
    let splitter = match panel {
        Panel::Toolbox => Splitter::vertical(id),
        Panel::Spreadsheet | Panel::Results => Splitter::horizontal(id),
    };
    splitter.aria_label(label).on_drag(cx.listener(
        move |this, event: &SplitterDragEvent, _, cx| {
            this.drag_splitter(panel, f32::from(event.delta), cx);
        },
    ))
}

fn cached_panel(panel: &Entity<StubPanel>) -> impl IntoElement {
    panel
        .clone()
        .cached(StyleRefinement::default().flex_1().min_w_0().h_full())
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = theme::theme(cx);
        if let Some(remaining) = self.frames_remaining {
            self.frames_remaining = NonZeroU64::new(remaining.get() - 1);
            if self.frames_remaining.is_some() {
                window.request_animation_frame();
            } else {
                // At this pin next-frame callbacks run before the following draw, so the
                // final render has been presented before we quit. No timer estimates.
                window.on_next_frame(|_, cx| cx.quit());
            }
        }
        let root = div()
            .size_full()
            .bg(theme::color(active.bg_backdrop))
            .text_color(theme::color(active.text_primary))
            .flex()
            .flex_col();
        let Some(sheet) = &mut self.sheet else {
            return root
                .bg(theme::color(active.stage_paper))
                .text_color(theme::color(active.stage_ink))
                .child(Self::text_only());
        };

        let viewport = window.viewport_size();
        let inset = if cfg!(target_os = "linux") {
            f32::from(window.client_inset().unwrap_or_default()) * 2.0
        } else {
            0.0
        };
        sheet.area = dock_area((
            f32::from(viewport.width) - inset,
            f32::from(viewport.height) - inset,
        ));
        let ResolvedDocks { toolbox, bottom } = sheet.docks.resolve(sheet.area);

        let sheet_area = div()
            .id("sheet-area")
            .debug_selector(|| "sheet-area".to_owned())
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded(px(SHEET_RADIUS))
            .overflow_hidden()
            .child(
                sheet
                    .canvas
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            );
        let top = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .w_full()
            .when_some(toolbox, |row, width| {
                row.child(
                    div()
                        .flex_none()
                        .w(px(width))
                        .h_full()
                        .child(cached_panel(&sheet.panels[Panel::Toolbox as usize])),
                )
                .child(splitter(Panel::Toolbox, cx))
            })
            .child(sheet_area);
        let docks = sheet.docks;
        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(top)
            .when_some(bottom, |column, height| {
                column.child(splitter(Panel::Spreadsheet, cx)).child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_none()
                        .gap(px(BOTTOM_PANEL_GAP))
                        .w_full()
                        .h(px(height))
                        .when(docks.spreadsheet, |row| {
                            row.child(cached_panel(&sheet.panels[Panel::Spreadsheet as usize]))
                        })
                        .when(docks.results, |row| {
                            row.child(cached_panel(&sheet.panels[Panel::Results as usize]))
                        }),
                )
            });
        let body = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .w_full()
            .mt(px(SHEET_TOP_GAP))
            .px(px(EDGE_INSET))
            .gap(px(STRIP_GAP))
            .child(left)
            .child(
                sheet.strip.clone().cached(
                    StyleRefinement::default()
                        .w(px(STRIP_WIDTH))
                        .h_full()
                        .flex_none(),
                ),
            );

        root.key_context(actions::KeyContext::Workspace.as_str())
            .on_action(cx.listener(|this, action: &ToggleInstrument, window, cx| {
                let Some(&(_, name, _)) = SHEET_INSTRUMENTS
                    .iter()
                    .find(|entry| entry.0 == action.kind)
                else {
                    return;
                };
                this.place_instrument(name, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleToolbox, _, cx| {
                this.toggle_panel(Panel::Toolbox, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSpreadsheet, _, cx| {
                this.toggle_panel(Panel::Spreadsheet, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleResults, _, cx| {
                this.toggle_panel(Panel::Results, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| this.zoom(1, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| this.zoom(-1, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomFit, window, cx| {
                if let Some(canvas) = this.canvas() {
                    canvas.update(cx, |canvas, cx| canvas.fit_sheet(window, cx));
                }
            }))
            .child(
                sheet.title_bar.clone().cached(
                    StyleRefinement::default()
                        .w_full()
                        .h(px(TITLE_BAR_HEIGHT))
                        .flex_none(),
                ),
            )
            .child(
                sheet.toolbar.clone().cached(
                    StyleRefinement::default()
                        .w_full()
                        .h(px(TOOLBAR_HEIGHT))
                        .flex_none(),
                ),
            )
            .child(body)
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .h(px(TAB_ROW_HEIGHT))
                    .mt(px(TAB_ROW_GAP))
                    .mb(px(STATUS_GAP))
                    .px(px(EDGE_INSET))
                    .child(
                        sheet
                            .tab_strip
                            .clone()
                            .cached(StyleRefinement::default().size_full()),
                    ),
            )
            // UD18/US3: the static StatusBar and the dynamic Readouts are sibling
            // `.cached()` views in the bottom row, never nested: a status update then
            // re-renders only Readouts (mark_view_dirty walks ancestor views).
            .child(
                div()
                    .flex()
                    .flex_row()
                    .w_full()
                    .h(px(STATUS_BAR_HEIGHT))
                    .flex_none()
                    .bg(theme::color(active.bg_panel))
                    .border_t_1()
                    .border_color(theme::color(active.rule))
                    .child(
                        sheet
                            .status_bar
                            .clone()
                            .cached(StyleRefinement::default().flex_1().min_w_0().h_full()),
                    )
                    .child(
                        sheet.readouts.clone().cached(
                            StyleRefinement::default()
                                .w(px(READOUTS_WIDTH))
                                .h_full()
                                .flex_none(),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chrome::tab_strip::{
            NEW_TAB_SIZE, TAB_EXTRA_WIDTH, TAB_GAP, tab_selector, toggle_selector,
        },
        instruments::strip::{
            DIVIDER_INSET, DIVIDER_WIDTH, STRIP_ITEM_INSET, STRIP_ITEM_PITCH, STRIP_ITEM_SIZE,
            STRIP_PADDING_TOP, item_selector,
        },
        panels::{BOTTOM_DEFAULT_HEIGHT, SHEET_MIN_HEIGHT, SHEET_MIN_WIDTH, TOOLBOX_DEFAULT_WIDTH},
        shell::test_support::*,
        widgets::splitter::SPLITTER_HIT_SIZE,
    };
    use gpui::{Modifiers, MouseButton, TestAppContext, point, size};

    /// The sheet at 1440x900 with no dock open (UK4): x = 8, y = 92 (6 below the 36 + 50 of
    /// title bar and toolbar), 6 left of the 52 px strip that ends 8 from the right edge, and
    /// 8 above the tab row, which ends 10 above the 40 px status bar.
    const SHEET: (f32, f32, f32, f32) = (8.0, 92.0, 1366.0, 718.0);

    #[gpui::test]
    fn uk4_sheet_area_and_instruments_strip_at_1440x900(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        assert_eq!(rect(bounds(cx, "sheet-area")), SHEET);
        assert_eq!(dock_area((1440.0, 900.0)), (SHEET.2, SHEET.3));
        let strip = rect(bounds(cx, "instruments-strip"));
        assert_eq!(strip, (1380.0, 92.0, STRIP_WIDTH, 718.0), "strip");
        assert_eq!(strip.0 - (SHEET.0 + SHEET.2), STRIP_GAP, "6 from the sheet");
        assert_eq!(
            1440.0 - (strip.0 + strip.2),
            EDGE_INSET,
            "8 from the right edge"
        );

        // Items 36x36 every 44 from 10 below the strip's top; a divider, then the probe.
        let instruments: Vec<_> = InstrumentKind::ALL
            .into_iter()
            .filter(|kind| *kind != InstrumentKind::Probe)
            .collect();
        for (index, kind) in instruments.iter().enumerate() {
            let item = rect(bounds(cx, &item_selector(*kind)));
            let y = strip.1 + STRIP_PADDING_TOP + STRIP_ITEM_PITCH * index as f32;
            assert_eq!(
                item,
                (
                    strip.0 + STRIP_ITEM_INSET,
                    y,
                    STRIP_ITEM_SIZE,
                    STRIP_ITEM_SIZE
                ),
                "{kind:?}"
            );
        }
        let slots_end = strip.1 + STRIP_PADDING_TOP + STRIP_ITEM_PITCH * instruments.len() as f32;
        assert_eq!(
            rect(bounds(cx, "strip-divider")),
            (strip.0 + DIVIDER_INSET, slots_end + 2.0, DIVIDER_WIDTH, 1.0),
            "divider (mockup: 2 below the last slot)"
        );
        assert_eq!(
            rect(bounds(cx, &item_selector(InstrumentKind::Probe))),
            (
                strip.0 + STRIP_ITEM_INSET,
                slots_end + 10.0,
                STRIP_ITEM_SIZE,
                STRIP_ITEM_SIZE
            ),
            "probe (mockup: 10 below the last slot)"
        );
    }

    /// UK6 status slots (U1.8): message at x = 14, hint at x = 220, ERC ending at the
    /// readouts at 1440x900; at the 960 minimum the hint shrinks and ERC stays in the bar.
    #[gpui::test]
    fn uk6_status_slots_at_1440x900_and_at_minimum_width(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        let message = rect(bounds(cx, "status-message"));
        let hint = rect(bounds(cx, "status-hint"));
        let erc = rect(bounds(cx, "status-erc"));
        assert_eq!(message.0, 14.0, "message at x = 14 (UK6)");
        assert_eq!(hint.0, 220.0, "hint at x = 220 (UK6)");
        assert!(
            (740.0..=800.0).contains(&erc.0) && erc.0 + erc.2 <= 840.0,
            "ERC ends at the readouts, got {erc:?}"
        );

        cx.simulate_resize(size(px(960.0), px(600.0)));
        cx.run_until_parked();
        let erc = rect(bounds(cx, "status-erc"));
        assert!(
            erc.0 >= 220.0 && erc.0 + erc.2 <= 360.0,
            "ERC stays inside the 360 px bar at minimum width, got {erc:?}"
        );
    }

    #[gpui::test]
    fn uk5_tab_row_at_1440x900(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        let row = rect(bounds(cx, "tab-strip"));
        assert_eq!(
            row,
            (8.0, 818.0, 1424.0, TAB_ROW_HEIGHT),
            "8 below the sheet"
        );
        assert_eq!(row.1 - (SHEET.1 + SHEET.3), TAB_ROW_GAP);
        assert_eq!(900.0 - STATUS_BAR_HEIGHT - (row.1 + row.3), STATUS_GAP);

        let tab = rect(bounds(cx, &tab_selector(0)));
        let label = rect(bounds(cx, "tab-0-label"));
        assert_eq!((tab.0, tab.1, tab.3), (8.0, 818.0, TAB_ROW_HEIGHT));
        assert_eq!(tab.2, label.2 + TAB_EXTRA_WIDTH, "tab = label + 32 (UK5)");
        assert_eq!(
            label.0 - tab.0,
            14.0,
            "label 14 from the tab's edge (mockup)"
        );
        assert!(
            cx.debug_bounds("tab-0-modified").is_none(),
            "untitled, not modified"
        );
        let plus = rect(bounds(cx, "tab-new"));
        assert_eq!(
            plus,
            (tab.0 + tab.2 + TAB_GAP, 818.0, NEW_TAB_SIZE, NEW_TAB_SIZE),
            "\"+\" 32x32, 6 after the tab"
        );

        // Toggles right-aligned at the row's end, 6 apart, 32 high.
        let mut right = row.0 + row.2;
        for panel in Panel::ALL.into_iter().rev() {
            let toggle = rect(bounds(cx, toggle_selector(panel)));
            assert_eq!(toggle.0 + toggle.2, right, "{panel:?} right edge");
            assert_eq!((toggle.1, toggle.3), (818.0, TAB_ROW_HEIGHT), "{panel:?}");
            right = toggle.0 - TAB_GAP;
        }
        assert_eq!(
            1440.0 - (row.0 + row.2),
            EDGE_INSET,
            "toggles end 8 from the edge"
        );
    }

    #[gpui::test]
    fn uk5_a_modified_tab_is_12_wider_with_its_dot(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let plain = rect(bounds(cx, "tab-0"));
        let strip = cx.update(|_, cx| h.workspace.read(cx).tab_strip().unwrap().clone());
        cx.update(|_, cx| {
            strip.update(cx, |strip, cx| {
                let tabs = vec![TabInfo {
                    title: FIRST_UNTITLED.into(),
                    modified: true,
                }];
                strip.set_tabs(tabs, 0, cx);
            })
        });
        cx.run_until_parked();
        let modified = rect(bounds(cx, "tab-0"));
        let dot = rect(bounds(cx, "tab-0-modified"));
        assert_eq!(
            modified.2,
            plain.2 + 12.0,
            "UK5: + 12 with the modified dot"
        );
        assert_eq!((dot.2, dot.3), (6.0, 6.0), "6 px dot");
        assert_eq!(
            modified.0 + modified.2 - (dot.0 + dot.2),
            12.0,
            "12 from the edge"
        );
    }

    #[gpui::test]
    fn uk11_docks_at_1440x900(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        keys(cx, "ctrl-1 ctrl-2 ctrl-3");
        let top = SHEET.3 - BOTTOM_DEFAULT_HEIGHT - SPLITTER_HIT_SIZE;
        assert_eq!(
            rect(bounds(cx, "dock-toolbox")),
            (8.0, 92.0, TOOLBOX_DEFAULT_WIDTH, top),
            "Toolbox left of the sheet, 260 wide"
        );
        assert_eq!(
            rect(bounds(cx, "splitter-toolbox")),
            (268.0, 92.0, SPLITTER_HIT_SIZE, top),
            "6 px splitter hit area"
        );
        assert_eq!(
            rect(bounds(cx, "sheet-area")),
            (
                274.0,
                92.0,
                SHEET.2 - TOOLBOX_DEFAULT_WIDTH - SPLITTER_HIT_SIZE,
                top
            )
        );
        assert_eq!(
            rect(bounds(cx, "splitter-bottom")),
            (8.0, 92.0 + top, SHEET.2, SPLITTER_HIT_SIZE)
        );
        let bottom_y = 92.0 + top + SPLITTER_HIT_SIZE;
        let half = (SHEET.2 - crate::panels::BOTTOM_PANEL_GAP) / 2.0;
        assert_eq!(
            rect(bounds(cx, "dock-spreadsheet")),
            (8.0, bottom_y, half, BOTTOM_DEFAULT_HEIGHT),
            "Spreadsheet and Results side by side, 240 high"
        );
        assert_eq!(
            rect(bounds(cx, "dock-results")),
            (8.0 + half + 6.0, bottom_y, half, BOTTOM_DEFAULT_HEIGHT)
        );
        // The strip and the tab row do not move.
        assert_eq!(rect(bounds(cx, "instruments-strip")).1, 92.0);
        assert_eq!(rect(bounds(cx, "tab-strip")).1, 818.0);

        // At the minimum window size the bottom dock gives way so the sheet keeps 240.
        cx.simulate_resize(size(px(960.0), px(600.0)));
        cx.run_until_parked();
        let sheet = rect(bounds(cx, "sheet-area"));
        assert!(
            sheet.2 >= SHEET_MIN_WIDTH && sheet.3 >= SHEET_MIN_HEIGHT,
            "{sheet:?}"
        );
        assert_eq!(
            sheet.3, SHEET_MIN_HEIGHT,
            "the bottom dock shrank to keep 240"
        );
        assert_eq!(rect(bounds(cx, "dock-toolbox")).2, TOOLBOX_DEFAULT_WIDTH);
    }

    #[gpui::test]
    fn utc_dock_toggles_draw_next_frame_and_a_splitter_drag_paints_at_most_once_per_frame(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        // Ctrl+1 is the first key in a fresh, mouse-modality window: one modality switch.
        let (mut modality_paints, mut modality_switches) = to_keyboard(&h, cx);
        for (key, panel) in [
            ("ctrl-1", Panel::Toolbox),
            ("ctrl-2", Panel::Spreadsheet),
            ("ctrl-3", Panel::Results),
        ] {
            assert!(cx.debug_bounds(panel.selector()).is_none());
            let before = h.sheet_paints(cx);
            keys(cx, key);
            assert!(
                cx.debug_bounds(panel.selector()).is_some(),
                "{key}: {panel:?} drawn in the next frame"
            );
            let paints = h.sheet_paints(cx) - before;
            assert!(paints <= 1, "{key}: {paints} sheet paints for one frame");
            let sheet = rect(bounds(cx, "sheet-area"));
            assert!(sheet.2 >= SHEET_MIN_WIDTH && sheet.3 >= SHEET_MIN_HEIGHT);
        }

        // Drag the bottom splitter 100 px up over 20 frames.
        let splitter = bounds(cx, "splitter-bottom").center();
        let (paints, switches) = to_mouse(&h, cx);
        modality_paints += paints;
        modality_switches += switches;
        assert_eq!(switches, 1);
        let dock_before = rect(bounds(cx, "dock-spreadsheet")).3;
        // Already in mouse modality: hovering the splitter and pressing it change no viewport,
        // so each is measured on its own and paints the sheet 0 times.
        assert!(!keyboard_modality(cx));
        let before = h.sheet_paints(cx);
        cx.simulate_mouse_move(splitter, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            h.sheet_paints(cx),
            before,
            "moving onto the splitter: 0 sheet paints"
        );
        let before = h.sheet_paints(cx);
        cx.simulate_mouse_down(splitter, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            h.sheet_paints(cx),
            before,
            "pressing the splitter: 0 sheet paints"
        );
        let mut at = splitter;
        for frame in 0..20 {
            let before = h.sheet_paints(cx);
            at = point(at.x, at.y - px(5.0));
            cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            let paints = h.sheet_paints(cx) - before;
            assert!(paints <= 1, "frame {frame}: {paints} sheet paints");
            let sheet = rect(bounds(cx, "sheet-area"));
            assert!(
                sheet.2 >= SHEET_MIN_WIDTH && sheet.3 >= SHEET_MIN_HEIGHT,
                "frame {frame}: sheet {sheet:?}"
            );
        }
        let before = h.sheet_paints(cx);
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            h.sheet_paints(cx),
            before,
            "releasing the splitter: 0 sheet paints"
        );
        assert!(!keyboard_modality(cx), "no modality switch during the drag");
        assert_eq!(
            rect(bounds(cx, "dock-spreadsheet")).3,
            dock_before + 100.0,
            "the bottom dock followed the drag"
        );
        assert!(h.sheet_focused(cx), "the drag moved no focus");
        assert!(modality_paints <= modality_switches);
    }
}
