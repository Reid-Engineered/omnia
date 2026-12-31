//! `Place > Part > In use` with more parts than the smallest window has room for (UK1, UINV12).

use gpui::{
    AppContext as _, Bounds, Entity, Modifiers, Pixels, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext, point, px, size,
};
use omnia_app::{Shell, Workspace, keymap, parts::picker::in_use_entries, theme::ActiveTheme};
use omnia_doc::{Doc, Orient, PIN_LATTICE_NM, Pt};
use omnia_parts::{Catalog, PartQuery};
use omnia_symbols::SymbolLibrary;
use std::sync::Arc;

const WINDOW_HEIGHT: f32 = 600.0;
const PANEL: &str = "menu-sub-part-in-use-panel";

/// One of every named catalog part drawn with the Zener symbol, placed in a grid. The symbol's
/// default part is left out: its row goes by the symbol, not the part.
fn crowded_sheet() -> Doc {
    let catalog = Catalog::builtin();
    let symbol = catalog.resolve("omnia:bzx55c10v").unwrap().embedded.symbol;
    let parts = catalog.search(&PartQuery {
        symbol: Some(symbol),
        ..Default::default()
    });
    let mut doc = Doc::new();
    let named = parts
        .iter()
        .filter(|part| catalog.is_symbol_default(&part.source_id, symbol) == Some(false));
    for (index, part) in named.enumerate() {
        let index = i32::try_from(index).unwrap();
        let at = Pt {
            x: (index % 8) * 32 * PIN_LATTICE_NM,
            y: -(1 + index / 8) * 32 * PIN_LATTICE_NM,
        };
        let name = format!("D{index}").into();
        let command = catalog.place_command(&part.source_id, at, Orient::IDENTITY, name);
        doc.apply(command.unwrap()).unwrap();
    }
    doc
}

fn placed(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<Arc<str>> {
    cx.update(|_, cx| {
        let workspace = shell.read(cx).workspace().unwrap().read(cx);
        let doc = workspace.active_document().unwrap().read(cx).doc().read(cx);
        doc.parts()
            .map(|(id, _)| {
                let def = doc.part_def(doc.part_def_id(id).unwrap()).unwrap();
                def.source_id.clone()
            })
            .collect()
    })
}

#[track_caller]
fn row(cx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"))
}

/// The panel stays inside the window, and the row is drawn wholly inside the panel.
#[track_caller]
fn assert_row_visible(cx: &mut VisualTestContext, id: &'static str) {
    let panel = row(cx, PANEL);
    assert!(panel.top() >= px(0.0) && panel.bottom() <= px(WINDOW_HEIGHT));
    let row = row(cx, id);
    assert!(
        row.top() >= panel.top() && row.bottom() <= panel.bottom(),
        "{id} at {row:?} is outside {panel:?}"
    );
}

#[gpui::test]
fn uinv12_a_long_in_use_menu_scrolls_and_places_its_last_row(cx: &mut TestAppContext) {
    let doc = crowded_sheet();
    let entries = in_use_entries(&doc, &SymbolLibrary::builtin());
    let count = entries.len();
    let first = entries[0].source.clone().unwrap();
    let last = entries.last().unwrap().source.clone().unwrap();
    // `debug_bounds` takes only static names.
    let row_id = |source: &str| &*Box::leak(format!("menu-part-{source}").into_boxed_str());
    let (first_row, last_row) = (row_id(&first), row_id(&last));
    assert!(count > 24, "{count} rows would fit without scrolling");

    cx.update(|cx| {
        ActiveTheme::install(cx);
        cx.bind_keys(keymap::default_bindings());
    });
    let (shell, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
        Shell::new(workspace, window, cx)
    });
    cx.simulate_resize(size(px(960.0), px(WINDOW_HEIGHT)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let doc = cx.new(|_| doc);
        let workspace = shell.read(cx).workspace().unwrap().clone();
        workspace.update(cx, |workspace, cx| {
            let opened = workspace.open_doc(doc, None, "Crowded".into(), window, cx);
            opened.unwrap();
        });
    });
    cx.run_until_parked();
    assert_eq!(placed(&shell, cx).len(), count);

    // Place > Part > In use, opened on its first row.
    cx.simulate_keystrokes("alt-p enter up enter");
    cx.run_until_parked();
    assert_row_visible(cx, first_row);

    // Up wraps to the last row and down wraps back; each scrolls into view.
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    assert_row_visible(cx, last_row);
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_row_visible(cx, first_row);

    // The wheel reaches the last row too, and a click on it arms that part.
    let panel = row(cx, PANEL);
    cx.simulate_event(ScrollEvent {
        position: panel.center(),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-5000.0))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert_row_visible(cx, last_row);
    let at = row(cx, last_row).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds(PANEL).is_none(), "the menu closes");
    cx.simulate_click(point(px(580.0), px(390.0)), Modifiers::none());
    cx.run_until_parked();
    let after = placed(&shell, cx);
    assert_eq!(after.len(), count + 1);
    assert_eq!(after.last(), Some(&last));
}
