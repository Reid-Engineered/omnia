//! `Place > Part > In use` with more parts than the smallest window has room for (UK1, UINV12).

use gpui::{
    AppContext as _, Bounds, Entity, Keystroke, Modifiers, Pixels, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px, size,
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

/// Turns the wheel far enough over `list` to reach its end.
fn wheel_to_end(cx: &mut VisualTestContext, list: &'static str) {
    let position = row(cx, list).center();
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.0), px(-5000.0))),
        ..Default::default()
    });
    settle(cx);
}

/// Lets the window draw, and passes the frame that shows it.
fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

/// Keys that all arrive before the next frame, then that frame.
fn keys_in_one_frame(cx: &mut VisualTestContext, keys: [&'static str; 2]) {
    cx.update(|window, cx| {
        for key in keys {
            window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
        }
    });
    settle(cx);
}

#[track_caller]
fn row(cx: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"))
}

/// The list stays inside the window, and the row is drawn wholly inside the list.
#[track_caller]
fn assert_row_visible(cx: &mut VisualTestContext, list: &'static str, id: &'static str) {
    let panel = row(cx, list);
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
    let second = entries[1].source.clone().unwrap();
    let last = entries.last().unwrap().source.clone().unwrap();
    // `debug_bounds` takes only static names.
    let row_id = |source: &str| &*Box::leak(format!("menu-part-{source}").into_boxed_str());
    let (first_row, last_row) = (row_id(&first), row_id(&last));
    let second_row = row_id(&second);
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
    settle(cx);
    cx.update(|window, cx| {
        let doc = cx.new(|_| doc);
        let workspace = shell.read(cx).workspace().unwrap().clone();
        workspace.update(cx, |workspace, cx| {
            let opened = workspace.open_doc(doc, None, "Crowded".into(), window, cx);
            opened.unwrap();
        });
    });
    settle(cx);
    assert_eq!(placed(&shell, cx).len(), count);

    // Place > Part > In use, opened on its first row.
    cx.simulate_keystrokes("alt-p enter up enter");
    settle(cx);
    assert_row_visible(cx, PANEL, first_row);

    // Up wraps to the last row and down wraps back; each scrolls into view.
    cx.simulate_keystrokes("up");
    settle(cx);
    assert_row_visible(cx, PANEL, last_row);
    cx.simulate_keystrokes("down");
    settle(cx);
    assert_row_visible(cx, PANEL, first_row);

    // The highlight stays in view when the window shrinks.
    cx.simulate_keystrokes("up");
    cx.simulate_resize(size(px(960.0), px(720.0)));
    settle(cx);
    let at = row(cx, last_row);
    assert!(
        at.bottom() > px(WINDOW_HEIGHT),
        "{at:?} needs the taller window"
    );
    cx.simulate_resize(size(px(960.0), px(WINDOW_HEIGHT)));
    settle(cx);
    assert_row_visible(cx, PANEL, last_row);
    cx.simulate_keystrokes("down");
    settle(cx);

    // Enter never places a row the wheel has hidden: it shows the row again.
    wheel_to_end(cx, PANEL);
    assert_row_visible(cx, PANEL, last_row);
    keys_in_one_frame(cx, ["enter", "enter"]);
    assert_row_visible(cx, PANEL, first_row);
    wheel_to_end(cx, PANEL);
    keys_in_one_frame(cx, ["down", "enter"]);
    assert_row_visible(cx, PANEL, second_row);
    cx.simulate_keystrokes("up");
    settle(cx);
    assert_row_visible(cx, PANEL, first_row);

    // The wheel reaches the last row too, and a click on it arms that part.
    wheel_to_end(cx, PANEL);
    assert_row_visible(cx, PANEL, last_row);
    let at = row(cx, last_row).center();
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
    assert!(cx.debug_bounds(PANEL).is_none(), "the menu closes");
    cx.simulate_click(point(px(580.0), px(390.0)), Modifiers::none());
    settle(cx);
    let after = placed(&shell, cx);
    assert_eq!(after.len(), count + 1);
    assert_eq!(after.last(), Some(&last));

    // The toolbar's "In use" list treats Enter the same way, then places the row it shows.
    let list = "picker-rows";
    let picker_row = &*Box::leak(format!("picker-in-use-{first}").into_boxed_str());
    cx.simulate_keystrokes("escape");
    let at = row(cx, "toolbar-in-use").center();
    cx.simulate_click(at, Modifiers::none());
    cx.simulate_keystrokes("down");
    settle(cx);
    assert_row_visible(cx, list, picker_row);
    cx.simulate_keystrokes("up");
    settle(cx);
    cx.simulate_resize(size(px(960.0), px(460.0)));
    settle(cx);
    let last_picker_row = &*Box::leak(format!("picker-in-use-{last}").into_boxed_str());
    assert_row_visible(cx, list, last_picker_row);
    cx.simulate_resize(size(px(960.0), px(WINDOW_HEIGHT)));
    cx.simulate_keystrokes("down");
    settle(cx);
    assert_row_visible(cx, list, picker_row);
    wheel_to_end(cx, list);
    assert!(row(cx, picker_row).bottom() < row(cx, list).top());
    keys_in_one_frame(cx, ["enter", "enter"]);
    assert_row_visible(cx, list, picker_row);
    wheel_to_end(cx, list);
    keys_in_one_frame(cx, ["down", "enter"]);
    assert!(cx.debug_bounds(list).is_some(), "nothing hidden is chosen");
    cx.simulate_keystrokes("up");
    settle(cx);
    assert_row_visible(cx, list, picker_row);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(cx.debug_bounds(list).is_none(), "the popover closes");
    cx.simulate_click(point(px(580.0), px(450.0)), Modifiers::none());
    settle(cx);
    let after = placed(&shell, cx);
    assert_eq!(after.len(), count + 2);
    assert_eq!(after.last(), Some(&first));
}
