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
        self, CommandState, InstrumentKind, NewDocument, NextTab, PreviousTab, ScreenKind,
        ToggleInstrument, ToggleResults, ToggleSpreadsheet, ToggleToolbox, ZoomFit, ZoomIn,
        ZoomOut,
    },
    chrome::{
        MenuBar, TitleBar, Toolbar,
        tab_strip::{TAB_ROW_HEIGHT, TabInfo, TabStrip, TabStripEvent},
        title_bar::TITLE_BAR_HEIGHT,
        toolbar::TOOLBAR_HEIGHT,
    },
    document::{DocState, Document, DocumentEvent},
    instruments::{InstrumentStrip, strip::STRIP_WIDTH},
    key_target::KeyTargetRouter,
    panels::{BOTTOM_PANEL_GAP, DockLayout, Panel, ResolvedDocks, StubPanel},
    readout::{READOUTS_WIDTH, Readouts},
    status_bar::{STATUS_BAR_HEIGHT, StatusBar},
    theme,
    widgets::splitter::{Splitter, SplitterDragEvent},
};
use gpui::{
    App, Context, Entity, FontWeight, SharedString, StyleRefinement, Subscription, Window, div,
    prelude::*, px,
};
use omnia_canvas::{SheetCanvas, tool::Tool};
use omnia_doc::Doc;
use omnia_symbols::SymbolLibrary;
use std::{num::NonZeroU64, path::PathBuf, sync::Arc};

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
    documents: Vec<Entity<Document>>,
    active: Option<usize>,
    next_untitled: u32,
    library: Arc<SymbolLibrary>,
    state: Entity<CommandState>,
    title_bar: Entity<TitleBar>,
    menu_bar: Entity<MenuBar>,
    toolbar: Entity<Toolbar>,
    canvas: Option<Entity<SheetCanvas>>,
    strip: Entity<InstrumentStrip>,
    tab_strip: Entity<TabStrip>,
    panels: [Entity<StubPanel>; 3],
    status_bar: Entity<StatusBar>,
    readouts: Entity<Readouts>,
    docks: DockLayout,
    /// The dock area at the last render, for splitter drags between renders.
    area: (f32, f32),
    /// Cached `(part_count, net_count)` of the active document (U2.1; U1.8 wires to `StatusBar`).
    active_counts: (usize, usize),
    doc_subscriptions: Vec<Subscription>,
    tab_strip_subscription: Option<Subscription>,
    window_subscriptions_bound: bool,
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
        let library = SymbolLibrary::builtin();
        let doc = cx.new(|cx| Document::untitled(1, theme, cx));
        let canvas = doc.read(cx).canvas().clone();
        let tab_info = doc.read(cx).tab_info(cx);
        let counts = doc.read(cx).counts(cx);
        let state = cx.new(|_| CommandState {
            screen: ScreenKind::Workspace,
            has_document: true,
            tab_count: 1,
            untitled: true,
            ..CommandState::default()
        });
        let menu_bar = cx.new(|cx| MenuBar::new(state.clone(), library.clone(), cx));
        let title_bar = cx.new(|_| TitleBar::new(menu_bar.clone()));
        let toolbar = cx.new(|cx| Toolbar::new(state.clone(), cx));
        let strip = cx.new(|_| InstrumentStrip::new());
        let tab_strip = cx.new(|_| TabStrip::new(vec![tab_info]));
        let panels = Panel::ALL.map(|panel| cx.new(|_| StubPanel::new(panel)));
        let status_bar = cx.new(|_| StatusBar::new(theme));
        let readouts = cx.new(|cx| Readouts::new(&canvas, theme, cx));
        let doc_sub = cx.subscribe(&doc, |this, emitter, event: &DocumentEvent, cx| {
            this.on_document_event(&emitter, event, None, cx);
        });
        self.sheet = Some(Sheet {
            documents: vec![doc],
            active: Some(0),
            next_untitled: 2,
            library,
            state,
            title_bar,
            menu_bar,
            toolbar,
            canvas: Some(canvas),
            strip,
            tab_strip,
            panels,
            status_bar,
            readouts,
            docks: DockLayout::default(),
            area: (0.0, 0.0),
            active_counts: counts,
            doc_subscriptions: vec![doc_sub],
            tab_strip_subscription: None,
            window_subscriptions_bound: false,
        });
        self
    }

    /// Shows the document name in the drawn and the window title (UD1); `Shell` calls this
    /// once the window exists.
    pub fn show_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bind_window_subscriptions(window, cx);
        self.sync_active_ui(Some(window), cx);
    }

    fn bind_window_subscriptions(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        if sheet.window_subscriptions_bound {
            return;
        }
        let docs = sheet.documents.clone();
        sheet.doc_subscriptions = docs
            .iter()
            .map(|doc| {
                cx.subscribe_in(
                    doc,
                    window,
                    |this, emitter, event: &DocumentEvent, window, cx| {
                        this.on_document_event(emitter, event, Some(window), cx);
                    },
                )
            })
            .collect();
        sheet.tab_strip_subscription = Some(cx.subscribe_in(
            &sheet.tab_strip,
            window,
            |this, _, event: &TabStripEvent, window, cx| {
                let TabStripEvent::Activate(index) = *event;
                this.activate(index, window, cx);
            },
        ));
        sheet.window_subscriptions_bound = true;
    }

    /// Opens a new untitled document in a new tab and activates it (UD7, UK14).
    pub fn new_document(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Document>> {
        let Some(sheet) = &mut self.sheet else {
            return None;
        };
        let state = *sheet.state.read(cx);
        if !actions::action_spec("file.new").is_some_and(|spec| (spec.enabled)(&state)) {
            return None;
        }
        let n = sheet.next_untitled;
        sheet.next_untitled = n.saturating_add(1);
        let theme = theme::theme(cx);
        let doc = cx.new(|cx| Document::untitled(n, theme, cx));
        self.add_document(doc.clone(), window, cx);
        Some(doc)
    }

    /// Wraps `doc` in a new tab and activates it.
    pub fn open_doc(
        &mut self,
        doc: Entity<Doc>,
        path: Option<PathBuf>,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Document>> {
        self.sheet.as_ref()?;
        let theme = theme::theme(cx);
        let document = cx.new(|cx| Document::from_doc(doc, path, name, theme, cx));
        self.add_document(document.clone(), window, cx);
        Some(document)
    }

    fn add_document(
        &mut self,
        document: Entity<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bind_window_subscriptions(window, cx);
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let sub = cx.subscribe_in(
            &document,
            window,
            |this, emitter, event: &DocumentEvent, window, cx| {
                this.on_document_event(emitter, event, Some(window), cx);
            },
        );
        sheet.documents.push(document);
        sheet.doc_subscriptions.push(sub);
        let index = sheet.documents.len() - 1;
        self.activate(index, window, cx);
    }

    /// Activates tab `index`, preserving each document's canvas, camera, selection, tool state
    /// and undo history (UD4, UINV8).
    pub fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.bind_window_subscriptions(window, cx);
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        if index >= sheet.documents.len() || sheet.active == Some(index) {
            return;
        }
        let old_canvas = sheet.canvas.clone();
        sheet.active = Some(index);
        let new_canvas = sheet.documents[index].read(cx).canvas().clone();
        sheet.canvas = Some(new_canvas.clone());
        // U1.8: the status views follow the incoming canvas instead of being rebuilt
        // (StatusBar resets message/hint; Readouts replaces its status subscription).
        sheet
            .status_bar
            .update(cx, |bar, cx| bar.follow(cx));
        sheet
            .readouts
            .update(cx, |readouts, cx| readouts.follow(&new_canvas, cx));

        if let Some(router) = KeyTargetRouter::for_window(window, cx) {
            let weak = new_canvas.downgrade();
            router.update(cx, |router, _| {
                router.set_sheet_cancel(move |window, cx| {
                    let _ = weak.update(cx, |canvas, cx| canvas.cancel(window, cx));
                });
            });
        }

        let should_focus = old_canvas
            .as_ref()
            .is_some_and(|old| old.read(cx).focus_handle().contains_focused(window, cx))
            || window.focused(cx).is_none();
        if should_focus {
            let focus = new_canvas.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        }

        self.sync_active_ui(Some(window), cx);
        cx.notify();
    }

    /// Activates the next tab, wrapping around (Window > Next Tab, Ctrl+Tab).
    pub fn next_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !actions::action_spec("window.next_tab").is_some_and(|spec| (spec.enabled)(&state)) {
            return;
        }
        let len = sheet.documents.len();
        if len <= 1 {
            return;
        }
        let next = sheet.active.map_or(0, |active| (active + 1) % len);
        self.activate(next, window, cx);
    }

    /// Activates the previous tab, wrapping around (Window > Previous Tab, Ctrl+Shift+Tab).
    pub fn previous_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let state = *sheet.state.read(cx);
        if !actions::action_spec("window.previous_tab").is_some_and(|spec| (spec.enabled)(&state)) {
            return;
        }
        let len = sheet.documents.len();
        if len <= 1 {
            return;
        }
        let prev = sheet
            .active
            .map_or(0, |active| if active == 0 { len - 1 } else { active - 1 });
        self.activate(prev, window, cx);
    }

    fn on_document_event(
        &mut self,
        emitter: &Entity<Document>,
        event: &DocumentEvent,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let Some(index) = sheet.documents.iter().position(|doc| doc == emitter) else {
            return;
        };
        let is_active = sheet.active == Some(index);
        let tab_info = emitter.read(cx).tab_info(cx);
        sheet
            .tab_strip
            .update(cx, |strip, cx| strip.set_tab(index, tab_info, cx));
        if !is_active {
            return;
        }
        let follow_parts = matches!(
            event,
            DocumentEvent::Changed
                | DocumentEvent::Loaded
                | DocumentEvent::Saved
                | DocumentEvent::Renamed
        );
        self.sync_active_metadata(window, follow_parts, cx);
    }

    fn sync_active_ui(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let tabs: Vec<TabInfo> = sheet
            .documents
            .iter()
            .map(|doc| doc.read(cx).tab_info(cx))
            .collect();
        let active = sheet.active.unwrap_or(0);
        sheet
            .tab_strip
            .update(cx, |strip, cx| strip.set_tabs(tabs, active, cx));
        self.sync_active_metadata(window, true, cx);
    }

    fn sync_active_metadata(
        &mut self,
        window: Option<&mut Window>,
        follow_parts: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        let tab_count = sheet.documents.len();
        let active_doc = sheet
            .active
            .and_then(|index| sheet.documents.get(index))
            .cloned();
        let snapshot = active_doc.as_ref().map(|doc| {
            let d = doc.read(cx);
            (
                d.state() == DocState::Loading,
                d.is_modified(cx),
                d.is_untitled(),
                d.can_undo(cx),
                d.can_redo(cx),
                d.has_selection(cx),
                d.counts(cx),
                d.name().clone(),
                d.doc().clone(),
            )
        });
        sheet.state.update(cx, |state, cx| {
            let mut next = *state;
            next.has_document = snapshot.is_some();
            next.tab_count = tab_count;
            if let Some((loading, modified, untitled, can_undo, can_redo, has_selection, _, _, _)) =
                &snapshot
            {
                next.loading = *loading;
                next.modified = *modified;
                next.untitled = *untitled;
                next.can_undo = *can_undo;
                next.can_redo = *can_redo;
                next.has_selection = *has_selection;
            } else {
                next.loading = false;
                next.modified = false;
                next.untitled = false;
                next.can_undo = false;
                next.can_redo = false;
                next.has_selection = false;
            }
            if *state != next {
                *state = next;
                cx.notify();
            }
        });
        if let Some((_, modified, _, _, _, _, counts, name, doc_entity)) = snapshot {
            sheet.active_counts = counts;
            // U1.8 wires U2.2's counts into the readouts (UD18).
            sheet
                .readouts
                .update(cx, |readouts, cx| readouts.set_counts(counts, cx));
            if let Some(window) = window {
                sheet.title_bar.update(cx, |bar, cx| {
                    bar.set_document(Some(name.as_ref()), modified, window, cx)
                });
            }
            if follow_parts {
                let library = sheet.library.clone();
                let picker = sheet.toolbar.read(cx).picker().clone();
                let menu_bar = sheet.menu_bar.clone();
                // Lease Doc via update so its &Doc borrow stays independent of cx for follow_document.
                doc_entity.update(cx, |doc_ref, cx| {
                    picker.update(cx, |picker, cx| {
                        picker.follow_document(doc_ref, &library, cx);
                    });
                    menu_bar.update(cx, |bar, cx| {
                        bar.follow_document(doc_ref, cx);
                    });
                });
            }
        } else {
            sheet.active_counts = (0, 0);
            sheet
                .readouts
                .update(cx, |readouts, cx| readouts.set_counts((0, 0), cx));
            if let Some(window) = window {
                sheet
                    .title_bar
                    .update(cx, |bar, cx| bar.set_document(None, false, window, cx));
            }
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
        self.sheet.as_ref().and_then(|sheet| sheet.canvas.as_ref())
    }

    pub fn documents(&self) -> &[Entity<Document>] {
        self.sheet
            .as_ref()
            .map_or(&[], |sheet| sheet.documents.as_slice())
    }

    pub fn active_index(&self) -> Option<usize> {
        self.sheet.as_ref().and_then(|sheet| sheet.active)
    }

    pub fn active_document(&self) -> Option<&Entity<Document>> {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.active.and_then(|index| sheet.documents.get(index)))
    }

    /// Cached `(part_count, net_count)` of the active document (U2.1; U1.8 wires to `StatusBar`).
    pub fn active_counts(&self) -> Option<(usize, usize)> {
        self.sheet
            .as_ref()
            .and_then(|sheet| sheet.active.map(|_| sheet.active_counts))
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
        if self.sheet.is_none() {
            return root
                .bg(theme::color(active.stage_paper))
                .text_color(theme::color(active.stage_ink))
                .child(Self::text_only());
        }
        self.bind_window_subscriptions(window, cx);
        let sheet = self.sheet.as_mut().expect("checked above");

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
            .when_some(sheet.canvas.clone(), |area, canvas| {
                area.child(canvas.cached(StyleRefinement::default().size_full()))
            });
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
            .on_action(cx.listener(|this, _: &NewDocument, window, cx| {
                this.new_document(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                this.next_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.previous_tab(window, cx);
            }))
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
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, size};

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

    fn place_symbol_cmd(name: &str, designator: &str, x: i32) -> omnia_doc::Command {
        let lib = SymbolLibrary::builtin();
        let symbol = lib.by_name(name).unwrap();
        lib.place_command(
            symbol,
            omnia_doc::Pt {
                x: x * omnia_doc::GRID_NM,
                y: 0,
            },
            omnia_doc::Orient::default(),
            designator.into(),
            "1k".into(),
        )
    }

    fn doc_at(h: &H, index: usize, cx: &mut VisualTestContext) -> Entity<Document> {
        cx.update(|_, cx| h.workspace.read(cx).documents()[index].clone())
    }

    fn active_title(h: &H, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .title_bar()
                .unwrap()
                .read(cx)
                .title()
                .to_string()
        })
    }

    #[gpui::test]
    fn utc_new_creates_sequential_untitled_tabs_and_activates_them(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 1);
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2014} Omnia");

        keys(cx, "ctrl-n ctrl-n");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 3);
            assert_eq!(ws.active_index(), Some(2));
            let strip = ws.tab_strip().unwrap().read(cx);
            assert_eq!(strip.active(), 2);
            assert_eq!(
                strip
                    .tabs()
                    .iter()
                    .map(|t| (t.title.as_ref(), t.modified))
                    .collect::<Vec<_>>(),
                vec![
                    ("Untitled 1", false),
                    ("Untitled 2", false),
                    ("Untitled 3", false),
                ]
            );
            let state = ws.command_state().unwrap().read(cx);
            assert_eq!(state.tab_count, 3);
            assert!(state.has_document);
            assert!(!state.modified);
            assert!(state.untitled);
        });
        assert_eq!(active_title(&h, cx), "Untitled 3 \u{2014} Omnia");
        assert!(cx.debug_bounds("tab-0-modified").is_none());
        assert!(cx.debug_bounds("tab-1-modified").is_none());
        assert!(cx.debug_bounds("tab-2-modified").is_none());
        assert!(cx.debug_bounds("tab-2").is_some());

        // Clicking "+" creates Untitled 4 and activates it.
        click_on(cx, "tab-new");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 4);
            assert_eq!(ws.active_index(), Some(3));
            assert_eq!(
                ws.active_document().unwrap().read(cx).name().as_ref(),
                "Untitled 4"
            );
        });
        assert_eq!(active_title(&h, cx), "Untitled 4 \u{2014} Omnia");
    }

    #[gpui::test]
    fn next_and_previous_tab_gate_on_count_and_wrap(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        // With one tab, NextTab and PreviousTab are disabled (UINV5) and do nothing.
        keys(cx, "ctrl-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        keys(cx, "ctrl-shift-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );

        keys(cx, "ctrl-n ctrl-n");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(2)
        );
        keys(cx, "ctrl-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        keys(cx, "ctrl-shift-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(2)
        );
        keys(cx, "ctrl-shift-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(1)
        );

        // Clicking tab 0 activates it without stealing focus from the sheet.
        click_on(cx, "tab-0");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        assert!(cx.update(|window, cx| {
            h.workspace
                .read(cx)
                .canvas()
                .unwrap()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        }));

        // Window > Next Tab and Window > Previous Tab in the menu bar match Ctrl+Tab.
        keys(cx, "alt-w enter");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(1)
        );
        keys(cx, "alt-w down enter");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
    }

    #[gpui::test]
    fn utc_tabs_preserves_camera_selection_undo_and_cursor_across_switches(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let doc_a = doc_at(&h, 0, cx);
        let canvas_a = cx.update(|_, cx| doc_a.read(cx).canvas().clone());
        let entity_a = cx.update(|_, cx| doc_a.read(cx).doc().clone());
        let overlay_a = cx.update(|_, cx| canvas_a.read(cx).overlay().unwrap());

        // Populate A with two parts and undo one so undo and redo depths are non-zero.
        let mut r1_id = None;
        cx.update(|_, cx| {
            entity_a.update(cx, |doc, cx| {
                let ch = doc
                    .apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                r1_id = ch.added.first().copied();
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R2", 6))
                    .unwrap();
                doc.undo().unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        // Select R1 in A, pan via middle-drag, and zoom via scroll wheel.
        cx.update(|_, cx| {
            overlay_a.update(cx, |o, cx| o.set_selection(r1_id, cx));
        });
        cx.simulate_mouse_down(SHEET_POINT, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_move(
            point(SHEET_POINT.x + px(48.0), SHEET_POINT.y - px(32.0)),
            MouseButton::Middle,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(SHEET_POINT.x + px(48.0), SHEET_POINT.y - px(32.0)),
            MouseButton::Middle,
            Modifiers::none(),
        );
        cx.simulate_event(gpui::ScrollEvent {
            position: SHEET_POINT,
            delta: gpui::ScrollDelta::Lines(point(0.0, 6.0)),
            ..Default::default()
        });
        cx.run_until_parked();

        let (zoom_a, origin_a, sel_a, cursor_a, can_undo_a, can_redo_a) = cx.update(|_, cx| {
            let cam = canvas_a.read(cx).camera();
            let d = entity_a.read(cx);
            (
                cam.zoom(),
                cam.world_to_screen(omnia_doc::Pt::ZERO),
                overlay_a.read(cx).selection().to_vec(),
                d.history_cursor(),
                d.can_undo(),
                d.can_redo(),
            )
        });
        assert!(zoom_a > 1.0);
        assert_eq!(sel_a.len(), 1);
        assert!(can_undo_a && can_redo_a);

        // Open B (starts fresh at 100%, empty selection, cursor 0).
        keys(cx, "ctrl-n");
        let doc_b = doc_at(&h, 1, cx);
        let canvas_b = cx.update(|_, cx| doc_b.read(cx).canvas().clone());
        let entity_b = cx.update(|_, cx| doc_b.read(cx).doc().clone());
        let (zoom_b, origin_b, cursor_b) = cx.update(|_, cx| {
            let cam = canvas_b.read(cx).camera();
            (
                cam.zoom(),
                cam.world_to_screen(omnia_doc::Pt::ZERO),
                entity_b.read(cx).history_cursor(),
            )
        });
        assert_eq!(zoom_b, 1.0);
        assert_ne!(origin_b, origin_a);

        // Switch back to A, then switch between A and B ten times.
        click_on(cx, "tab-0");
        assert!(
            (f64::from(cx.update(|_, cx| {
                h.workspace
                    .read(cx)
                    .readouts()
                    .unwrap()
                    .read(cx)
                    .status()
                    .zoom
            })) - zoom_a)
                .abs()
                < 1e-4,
            "Readouts follows A's zoom on switch (U1.8 follow)"
        );
        for _ in 0..10 {
            keys(cx, "ctrl-tab");
            assert_eq!(
                cx.update(|_, cx| h.workspace.read(cx).active_index()),
                Some(1)
            );
            assert_eq!(
                cx.update(|_, cx| h
                    .workspace
                    .read(cx)
                    .readouts()
                    .unwrap()
                    .read(cx)
                    .status()
                    .zoom),
                zoom_b as f32
            );
            keys(cx, "ctrl-shift-tab");
            assert_eq!(
                cx.update(|_, cx| h.workspace.read(cx).active_index()),
                Some(0)
            );
        }

        cx.update(|_, cx| {
            let cam = canvas_a.read(cx).camera();
            let d = entity_a.read(cx);
            assert_eq!(cam.zoom(), zoom_a);
            assert_eq!(cam.world_to_screen(omnia_doc::Pt::ZERO), origin_a);
            assert_eq!(overlay_a.read(cx).selection(), sel_a.as_slice());
            assert_eq!(d.history_cursor(), cursor_a);
            assert_eq!(d.can_undo(), can_undo_a);
            assert_eq!(d.can_redo(), can_redo_a);

            let cam_b = canvas_b.read(cx).camera();
            let db = entity_b.read(cx);
            assert_eq!(cam_b.zoom(), zoom_b);
            assert_eq!(cam_b.world_to_screen(omnia_doc::Pt::ZERO), origin_b);
            assert!(
                canvas_b
                    .read(cx)
                    .overlay()
                    .unwrap()
                    .read(cx)
                    .selection()
                    .is_empty()
            );
            assert_eq!(db.history_cursor(), cursor_b);
            assert!(!db.can_undo());
            assert!(!db.can_redo());
        });

        // Esc routes to the active tab's SheetCanvas (`set_sheet_cancel` updated on switch).
        click_on(cx, "tab-1");
        click_on(cx, &item_selector(InstrumentKind::Oscilloscope));
        assert!(matches!(
            cx.update(|_, cx| canvas_b.read(cx).tool(cx)),
            Tool::Place(_)
        ));
        keys(cx, "escape");
        assert_eq!(cx.update(|_, cx| canvas_b.read(cx).tool(cx)), Tool::Select);
    }

    #[gpui::test]
    fn uinv6_modified_dot_title_command_state_and_part_picker_sync_in_same_frame(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let doc_a = doc_at(&h, 0, cx);
        let entity_a = cx.update(|_, cx| doc_a.read(cx).doc().clone());

        // Add one resistor to A: tab dot, title dot, CommandState, PartPicker, MenuBar and
        // active_counts all update in the same frame.
        cx.update(|_, cx| {
            entity_a.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("tab-0-modified").is_some());
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2022} \u{2014} Omnia");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert!(ws.command_state().unwrap().read(cx).modified);
            assert!(ws.command_state().unwrap().read(cx).can_undo);
            assert_eq!(ws.active_counts(), Some((1, 2)));
            let picker = ws.toolbar().unwrap().read(cx).picker().read(cx);
            assert_eq!(picker.in_use_total(), 1);
            assert_eq!(picker.in_use()[0].label, "Resistor");
            assert_eq!(picker.in_use()[0].count, 1);
        });

        // Open Place > Part > In use and confirm MenuBar follows A.
        let resistor_id = SymbolLibrary::builtin()
            .by_name("Resistor-IEEE-Standard")
            .unwrap();
        keys(cx, "alt-p");
        assert!(cx.debug_bounds("menu-sub-part").is_some());
        keys(cx, "right");
        assert!(cx.debug_bounds("menu-sub-part-in-use").is_some());
        keys(cx, "up right");
        let _ = bounds(cx, &format!("menu-part-{}", resistor_id.0));
        keys(cx, "escape escape escape");

        // Mark A saved: dot disappears from tab, title and CommandState in the same frame.
        cx.update(|_, cx| doc_a.update(cx, |d, cx| d.mark_saved(cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-0-modified").is_none());
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2014} Omnia");
        assert!(!cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .command_state()
                .unwrap()
                .read(cx)
                .modified
        }));

        // Open B (0 parts): PartPicker, counts and title follow B; A keeps its state.
        keys(cx, "ctrl-n");
        let doc_b = doc_at(&h, 1, cx);
        let entity_b = cx.update(|_, cx| doc_b.read(cx).doc().clone());
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.active_counts(), Some((0, 0)));
            assert_eq!(
                ws.toolbar()
                    .unwrap()
                    .read(cx)
                    .picker()
                    .read(cx)
                    .in_use_total(),
                0
            );
            assert!(!ws.command_state().unwrap().read(cx).modified);
        });
        assert_eq!(active_title(&h, cx), "Untitled 2 \u{2014} Omnia");

        // Edit A while B is active: tab-0 shows its dot, while B remains unmodified and active.
        cx.update(|_, cx| {
            entity_a.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Capacitor-IEEE-NonPolarized", "C1", 6))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-0-modified").is_some());
        assert!(cx.debug_bounds("tab-1-modified").is_none());
        assert_eq!(active_title(&h, cx), "Untitled 2 \u{2014} Omnia");
        assert!(!cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .command_state()
                .unwrap()
                .read(cx)
                .modified
        }));

        // Switch back to A: TitleBar, CommandState, PartPicker and counts reflect A (2 parts, 4 nets).
        click_on(cx, "tab-0");
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2022} \u{2014} Omnia");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert!(ws.command_state().unwrap().read(cx).modified);
            assert_eq!(ws.active_counts(), Some((2, 4)));
            assert_eq!(
                ws.toolbar()
                    .unwrap()
                    .read(cx)
                    .picker()
                    .read(cx)
                    .in_use_total(),
                2
            );
            // Undo back to R1 (the save point) clears modified in the same frame.
            entity_a.update(cx, |doc, cx| {
                doc.undo().unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-0-modified").is_none());
        assert_eq!(active_title(&h, cx), "Untitled 1 \u{2014} Omnia");
        assert!(!cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .command_state()
                .unwrap()
                .read(cx)
                .modified
        }));
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_counts()),
            Some((1, 2))
        );
        let _ = entity_b;
    }

    #[gpui::test]
    fn uinv2_tab_hover_active_click_and_doc_events_do_not_paint_the_sheet(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        keys(cx, "ctrl-n");
        let (paints, switches) = to_mouse(&h, cx);
        assert!(paints <= switches);
        let active_canvas = cx.update(|_, cx| h.workspace.read(cx).canvas().unwrap().clone());
        let doc_0 = doc_at(&h, 0, cx);
        let inactive_canvas = cx.update(|_, cx| doc_0.read(cx).canvas().clone());
        let before_active = cx.update(|_, cx| active_canvas.read(cx).render_count());
        let before_inactive = cx.update(|_, cx| inactive_canvas.read(cx).render_count());

        for selector in ["tab-0", "tab-1", "tab-new"] {
            move_to(cx, selector);
            assert_eq!(to_mouse(&h, cx), (0, 0));
        }
        // Clicking the already-active tab (tab-1) paints nothing.
        click_on(cx, "tab-1");
        assert_eq!(
            cx.update(|_, cx| active_canvas.read(cx).render_count()),
            before_active
        );
        assert_eq!(
            cx.update(|_, cx| inactive_canvas.read(cx).render_count()),
            before_inactive
        );

        // Editing the active document via Doc updates chrome without painting SheetView.
        let active_doc = cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .active_document()
                .unwrap()
                .read(cx)
                .doc()
                .clone()
        });
        cx.update(|_, cx| {
            active_doc.update(cx, |doc, cx| {
                doc.apply(place_symbol_cmd("Resistor-IEEE-Standard", "R1", 0))
                    .unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| active_canvas.read(cx).render_count()),
            before_active,
            "DocumentEvent chrome updates never paint SheetView"
        );

        // Switching to an inactive tab paints the incoming sheet at most once and the outgoing
        // sheet 0 times.
        let before_outgoing = cx.update(|_, cx| active_canvas.read(cx).render_count());
        let before_incoming = cx.update(|_, cx| inactive_canvas.read(cx).render_count());
        click_on(cx, "tab-0");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        let outgoing_paints =
            cx.update(|_, cx| active_canvas.read(cx).render_count()) - before_outgoing;
        let incoming_paints =
            cx.update(|_, cx| inactive_canvas.read(cx).render_count()) - before_incoming;
        assert_eq!(outgoing_paints, 0, "outgoing sheet never paints on switch");
        assert!(
            incoming_paints <= 1,
            "incoming sheet paints at most once on switch (got {incoming_paints})"
        );
    }

    #[gpui::test]
    fn uq14_tab_switch_preserves_chrome_focus_and_focuses_sheet_when_unfocused(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        keys(cx, "ctrl-n");
        let doc_0 = doc_at(&h, 0, cx);
        let doc_1 = doc_at(&h, 1, cx);
        let canvas_0 = cx.update(|_, cx| doc_0.read(cx).canvas().clone());
        let canvas_1 = cx.update(|_, cx| doc_1.read(cx).canvas().clone());

        // (a) Switching tabs while focus is on a chrome control leaves focus unchanged.
        let chrome_focus = cx.update(|window, cx| {
            let focus = h
                .workspace
                .read(cx)
                .toolbar()
                .unwrap()
                .read(cx)
                .picker()
                .read(cx)
                .trigger_focus(crate::parts::picker::PickerPopover::Category(0))
                .clone();
            window.focus(&focus, cx);
            focus
        });
        cx.run_until_parked();
        assert!(cx.update(|window, _| chrome_focus.is_focused(window)));
        assert!(!cx.update(|window, cx| canvas_1.read(cx).focus_handle().is_focused(window)));

        click_on(cx, "tab-0");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        assert!(
            cx.update(|window, _| chrome_focus.is_focused(window)),
            "pointer tab switch preserves focus outside the sheet"
        );
        assert!(!cx.update(|window, cx| canvas_0.read(cx).focus_handle().is_focused(window)));

        keys(cx, "ctrl-tab");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(1)
        );
        assert!(
            cx.update(|window, _| chrome_focus.is_focused(window)),
            "keyboard tab switch preserves focus outside the sheet"
        );

        // (b) Switching tabs when nothing is focused focuses the incoming sheet.
        cx.update(|window, cx| window.blur(cx));
        cx.run_until_parked();
        assert!(cx.update(|window, cx| window.focused(cx).is_none()));

        click_on(cx, "tab-0");
        assert_eq!(
            cx.update(|_, cx| h.workspace.read(cx).active_index()),
            Some(0)
        );
        assert!(
            cx.update(|window, cx| canvas_0.read(cx).focus_handle().is_focused(window)),
            "tab switch focuses incoming sheet when nothing was focused"
        );
    }

    #[derive(Clone, Debug)]
    enum TabOp {
        Switch(usize),
        Next,
        Prev,
        Pan(i8, i8),
        Zoom(i8),
        Select(u8),
        SetTool(u8),
        Apply,
        Undo,
        Redo,
    }

    fn op_strategy() -> proptest::strategy::BoxedStrategy<TabOp> {
        use proptest::prelude::*;
        prop_oneof![
            (0usize..3).prop_map(TabOp::Switch),
            Just(TabOp::Next),
            Just(TabOp::Prev),
            (-40i8..=40, -40i8..=40).prop_map(|(dx, dy)| TabOp::Pan(dx, dy)),
            (-3i8..=3)
                .prop_filter("non-zero zoom", |z| *z != 0)
                .prop_map(TabOp::Zoom),
            (0u8..4).prop_map(TabOp::Select),
            (0u8..3).prop_map(TabOp::SetTool),
            Just(TabOp::Apply),
            Just(TabOp::Undo),
            Just(TabOp::Redo),
        ]
        .boxed()
    }

    #[derive(Clone, Debug)]
    struct DocOracle {
        zoom: f64,
        origin: gpui::Point<f64>,
        selection: Vec<omnia_doc::ItemId>,
        tool: Tool,
        cursor: u64,
        can_undo: bool,
        can_redo: bool,
        modified: bool,
    }

    fn snapshot_doc(doc: &Entity<Document>, cx: &App) -> DocOracle {
        let d = doc.read(cx);
        let canvas = d.canvas().read(cx);
        let cam = canvas.camera();
        let overlay = canvas.overlay().unwrap();
        let raw_doc = d.doc().read(cx);
        DocOracle {
            zoom: cam.zoom(),
            origin: cam.world_to_screen(omnia_doc::Pt::ZERO),
            selection: overlay.read(cx).selection().to_vec(),
            tool: canvas.tool(cx),
            cursor: raw_doc.history_cursor(),
            can_undo: raw_doc.can_undo(),
            can_redo: raw_doc.can_redo(),
            modified: d.is_modified(cx),
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(32))]
        #[test]
        fn uinv8_random_tab_switches_preserve_every_documents_state(
            ops in proptest::collection::vec(op_strategy(), 1..25)
        ) {
            let mut app = TestAppContext::single();
            let (h, cx) = open(&mut app);
            keys(cx, "ctrl-n ctrl-n");
            assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 3);

            let docs: Vec<Entity<Document>> =
                cx.update(|_, cx| h.workspace.read(cx).documents().to_vec());
            // Seed each tab with 3 distinct parts so selection & undo/redo are meaningful.
            let mut items_by_doc: Vec<Vec<omnia_doc::ItemId>> = vec![Vec::new(); 3];
            cx.update(|_, cx| {
                for (i, doc) in docs.iter().enumerate() {
                    let raw = doc.read(cx).doc().clone();
                    raw.update(cx, |d, cx| {
                        for k in 0..3 {
                            let des = format!("R{}_{}", i + 1, k + 1);
                            let ch = d
                                .apply(place_symbol_cmd("Resistor-IEEE-Standard", &des, k * 8))
                                .unwrap();
                            items_by_doc[i].push(ch.added[0]);
                        }
                        cx.notify();
                    });
                    doc.update(cx, |d, cx| d.mark_saved(cx));
                }
            });
            cx.run_until_parked();

            let mut oracle: Vec<DocOracle> =
                cx.update(|_, cx| docs.iter().map(|d| snapshot_doc(d, cx)).collect());
            let mut active = 2usize;
            let mut next_part_x = 30i32;

            for op in ops {
                match op {
                    TabOp::Switch(target) => {
                        let sel = tab_selector(target);
                        click_on(cx, &sel);
                        active = target;
                    }
                    TabOp::Next => {
                        keys(cx, "ctrl-tab");
                        active = (active + 1) % 3;
                    }
                    TabOp::Prev => {
                        keys(cx, "ctrl-shift-tab");
                        active = if active == 0 { 2 } else { active - 1 };
                    }
                    TabOp::Pan(dx, dy) => {
                        if dx != 0 || dy != 0 {
                            cx.simulate_mouse_down(SHEET_POINT, MouseButton::Middle, Modifiers::none());
                            let to = point(
                                SHEET_POINT.x + px(f32::from(dx)),
                                SHEET_POINT.y + px(f32::from(dy)),
                            );
                            cx.simulate_mouse_move(to, MouseButton::Middle, Modifiers::none());
                            cx.simulate_mouse_up(to, MouseButton::Middle, Modifiers::none());
                            cx.run_until_parked();
                        }
                        oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                    }
                    TabOp::Zoom(notches) => {
                        cx.simulate_event(gpui::ScrollEvent {
                            position: SHEET_POINT,
                            delta: gpui::ScrollDelta::Lines(point(0.0, f32::from(notches) * 3.0)),
                            ..Default::default()
                        });
                        cx.run_until_parked();
                        oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                    }
                    TabOp::Select(mask) => {
                        let items: Vec<_> = items_by_doc[active]
                            .iter()
                            .enumerate()
                            .filter(|(idx, _)| (mask >> idx) & 1 == 1)
                            .map(|(_, item)| *item)
                            .collect();
                        cx.update(|_, cx| {
                            let overlay = docs[active].read(cx).canvas().read(cx).overlay().unwrap();
                            overlay.update(cx, |o, cx| o.set_selection(items, cx));
                        });
                        cx.run_until_parked();
                        oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                    }
                    TabOp::SetTool(kind) => {
                        let tool = match kind % 3 {
                            0 => Tool::Select,
                            1 => Tool::Wire,
                            _ => Tool::Place(
                                SymbolLibrary::builtin()
                                    .by_name("Resistor-IEEE-Standard")
                                    .unwrap(),
                            ),
                        };
                        cx.update(|_, cx| {
                            let canvas = docs[active].read(cx).canvas().clone();
                            canvas.update(cx, |c, cx| c.set_tool(tool, cx));
                        });
                        cx.run_until_parked();
                        oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                    }
                    TabOp::Apply => {
                        next_part_x += 8;
                        let x = next_part_x;
                        cx.update(|_, cx| {
                            let raw = docs[active].read(cx).doc().clone();
                            raw.update(cx, |d, cx| {
                                let des = format!("RX_{x}");
                                let ch = d
                                    .apply(place_symbol_cmd("Capacitor-IEEE-NonPolarized", &des, x))
                                    .unwrap();
                                items_by_doc[active].push(ch.added[0]);
                                cx.notify();
                            });
                        });
                        cx.run_until_parked();
                        oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                    }
                    TabOp::Undo => {
                        cx.update(|_, cx| {
                            let raw = docs[active].read(cx).doc().clone();
                            raw.update(cx, |d, cx| {
                                if d.undo().is_some() {
                                    cx.notify();
                                }
                            });
                        });
                        cx.run_until_parked();
                        oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                    }
                    TabOp::Redo => {
                        cx.update(|_, cx| {
                            let raw = docs[active].read(cx).doc().clone();
                            raw.update(cx, |d, cx| {
                                if d.redo().is_some() {
                                    cx.notify();
                                }
                            });
                        });
                        cx.run_until_parked();
                        oracle[active] = cx.update(|_, cx| snapshot_doc(&docs[active], cx));
                    }
                }

                // Every document (active and inactive) must match its oracle after every step.
                cx.update(|_, cx| {
                    let ws = h.workspace.read(cx);
                    assert_eq!(ws.active_index(), Some(active));
                    for (i, doc) in docs.iter().enumerate() {
                        let actual = snapshot_doc(doc, cx);
                        assert_eq!(actual.zoom, oracle[i].zoom, "tab {i} zoom");
                        assert_eq!(actual.origin, oracle[i].origin, "tab {i} origin");
                        assert_eq!(actual.selection, oracle[i].selection, "tab {i} selection");
                        assert_eq!(actual.tool, oracle[i].tool, "tab {i} tool");
                        assert_eq!(actual.cursor, oracle[i].cursor, "tab {i} cursor");
                        assert_eq!(actual.can_undo, oracle[i].can_undo, "tab {i} can_undo");
                        assert_eq!(actual.can_redo, oracle[i].can_redo, "tab {i} can_redo");
                        assert_eq!(actual.modified, oracle[i].modified, "tab {i} modified");
                    }
                    let state = ws.command_state().unwrap().read(cx);
                    assert_eq!(state.modified, oracle[active].modified);
                    assert_eq!(state.can_undo, oracle[active].can_undo);
                    assert_eq!(state.can_redo, oracle[active].can_redo);
                    assert_eq!(
                        ws.active_counts(),
                        Some(docs[active].read(cx).counts(cx))
                    );
                    assert_eq!(
                        ws.toolbar().unwrap().read(cx).picker().read(cx).in_use_total(),
                        docs[active].read(cx).part_count(cx)
                    );
                    let strip = ws.tab_strip().unwrap().read(cx);
                    assert_eq!(strip.active(), active);
                    for (i, tab) in strip.tabs().iter().enumerate() {
                        assert_eq!(tab.modified, oracle[i].modified);
                    }
                    let expected_title = crate::chrome::title_bar::window_title(
                        Some(docs[active].read(cx).name().as_ref()),
                        oracle[active].modified,
                    );
                    assert_eq!(ws.title_bar().unwrap().read(cx).title().as_ref(), expected_title);
                });
            }

            app.quit();
        }
    }
}
