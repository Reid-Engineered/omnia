//! Headless keyboard-reach, tab-order, focus-restoration, and accessibility tests (`U4.5`: `UINV12`,
//! `UINV3`, `UQ14`, `UD20`, `UG8`, `UG9`, `UQ6`; `U7.1`: the Toolbox tabs and pane, `UD22`,
//! `UINV15`; `U7.2`: the Visibility checkboxes; `U7.3`: the Project rows; `U8.5`: the Agent dock,
//! `UD25`).

use gpui::{
    Action, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable as _, IntoElement,
    Modifiers, ParentElement as _, Pixels, Point, Render, Styled as _, TestAppContext,
    VisualTestContext, Window, div, point, prelude::*, px, size,
};
use omnia_app::{
    Shell, Workspace,
    actions::{
        ACTIONS, About, AcSweepAnalysis, AskBeforeAgentEdits, BrowseComponents, CanvasEdits,
        CloseTab, CommandState, Copy, CreateComponent, Cut, CycleSimEngine, DcOpAnalysis,
        DcSweepAnalysis, Delete, InstrumentKind, KeyContext, MirrorHorizontal, MirrorVertical,
        NewDocument, NewProject, NextTab, Open, OpenRecent, Paste, PauseSimulation,
        PlaceGlobalLabel, PlaceGround, PlaceNetLabel, PlacePart, PlaceWire, Preferences,
        PreviousTab, Print, Quit, Redo, ReportsUnavailable, Rotate, RunSimulation, Save, SaveAs,
        ScreenKind, SelectAll, SelectTool, SetTheme, ShowHome, ShowShortcuts, SimState,
        StopSimulation, ToggleAgent, ToggleFullScreen, ToggleInstrument, ToggleResults,
        ToggleSpreadsheet, ToggleToolbox, ToolbarGroup, TopMenu, TransientAnalysis, Undo, ZoomArea,
        ZoomFit, ZoomIn, ZoomOut, action_spec, toolbar_actions,
    },
    chrome::{
        menu_bar::{MenuBar, MenuBarMode},
        toolbar::{PLACE_CATEGORIES, action_selector},
    },
    dialogs::{ErrorDialog, UnsavedDialog, UnsavedItem},
    files::{ErrorAction, FileError, FileErrorReport},
    instruments::strip::item_selector,
    key_target::{KeyTarget, KeyTargetRouter},
    keymap,
    panels::{Panel, toolbox::ToolboxTab},
    parts::picker::{PickerPopover, part_menu},
    shell::Screen,
    theme::{ActiveTheme, ThemeChoice},
};
use omnia_doc::{Doc, Pt};
use omnia_parts::Catalog;
use omnia_symbols::SymbolLibrary;
use std::{cell::RefCell, collections::HashSet, path::PathBuf, rc::Rc};

const SHEET_POINT: Point<Pixels> = point(px(700.0), px(500.0));

struct ShellFixture {
    shell: Entity<Shell>,
    workspace: Entity<Workspace>,
    canvas: Entity<omnia_canvas::SheetCanvas>,
}

fn open_shell(cx: &mut TestAppContext) -> (ShellFixture, &mut VisualTestContext) {
    cx.update(|cx| {
        ActiveTheme::install(cx);
        let bindings = keymap::default_bindings();
        assert!(keymap::conflicts(&bindings).is_empty(), "UINV4");
        cx.bind_keys(bindings);
    });
    let (shell, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| Workspace::new(None).with_sheet(cx));
        Shell::new(workspace, window, cx)
    });
    cx.simulate_resize(size(px(1440.0), px(900.0)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let fixture = cx.update(|_, cx| {
        let workspace = shell.read(cx).workspace().expect("workspace").clone();
        let canvas = workspace.read(cx).canvas().expect("canvas").clone();
        ShellFixture {
            shell: shell.clone(),
            workspace,
            canvas,
        }
    });
    (fixture, cx)
}

impl ShellFixture {
    fn focused(&self, handle: &FocusHandle, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, _| handle.is_focused(window))
    }

    fn sheet_focused(&self, cx: &mut VisualTestContext) -> bool {
        let handle = cx.update(|_, cx| {
            self.workspace
                .read(cx)
                .canvas()
                .unwrap_or(&self.canvas)
                .read(cx)
                .focus_handle()
                .clone()
        });
        self.focused(&handle, cx)
    }

    fn sheet_paints(&self, cx: &mut VisualTestContext) -> u64 {
        cx.update(|_, cx| {
            self.workspace
                .read(cx)
                .canvas()
                .unwrap_or(&self.canvas)
                .read(cx)
                .render_count()
        })
    }

    fn router_target(&self, cx: &mut VisualTestContext) -> KeyTarget {
        cx.update(|_, cx| self.shell.read(cx).router().read(cx).target())
    }
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn click_on(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

// S3.2: exercise the real placement path before testing a strip press that opens a frame.
fn place_symbol(cx: &mut VisualTestContext, kind: InstrumentKind, at: Point<Pixels>) {
    click_on(cx, &item_selector(kind));
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    press(cx, "escape");
    cx.simulate_mouse_move(SHEET_POINT, None, Modifiers::none());
    cx.run_until_parked();
}

fn move_to(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).center();
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
}

fn keyboard_modality(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.last_input_was_keyboard())
}

fn to_mouse(h: &ShellFixture, cx: &mut VisualTestContext) {
    let switches = u64::from(keyboard_modality(cx));
    let before = h.sheet_paints(cx);
    cx.simulate_mouse_move(SHEET_POINT, None, Modifiers::none());
    cx.run_until_parked();
    let paints = h.sheet_paints(cx) - before;
    assert!(!keyboard_modality(cx));
    assert!(
        paints <= switches,
        "to_mouse: {paints} paints for {switches} modality switches"
    );
}

type TabStops = Vec<(&'static str, FocusHandle)>;

fn collect_expected_tab_stops(
    h: &ShellFixture,
    cx: &mut VisualTestContext,
) -> (TabStops, TabStops) {
    cx.update(|_, cx| {
        let ws = h.workspace.read(cx);
        let state = *ws.command_state().expect("state").read(cx);
        let menu = ws.menu_bar().expect("menu bar").read(cx);
        let toolbar = ws.toolbar().expect("toolbar").read(cx);
        let picker = toolbar.picker().read(cx);
        let layer = ws.instrument_layer().expect("instrument layer").read(cx);
        let strip = ws.instrument_strip().expect("instrument strip").read(cx);
        let tabs = ws.tab_strip().expect("tab strip").read(cx);
        let status = ws.status_bar().expect("status bar").read(cx);

        let mut enabled = Vec::new();
        let mut disabled = Vec::new();

        // 1. Menu bar (`UINV12`).
        enabled.push(("menu-bar", menu.focus_handle().clone()));

        // 2. Toolbar (`UINV12`, UD23): row 1, then row 2, each left to right.
        let group_stops = |group, enabled: &mut TabStops, disabled: &mut TabStops| {
            for spec in toolbar_actions(group) {
                let handle = toolbar
                    .action_focus(spec.id)
                    .expect("toolbar focus handle")
                    .clone();
                let stops = if (spec.enabled)(&state) {
                    &mut *enabled
                } else {
                    &mut *disabled
                };
                stops.push((spec.id, handle));
            }
        };
        for group in [
            ToolbarGroup::File,
            ToolbarGroup::Edit,
            ToolbarGroup::Zoom,
            ToolbarGroup::Panels,
        ] {
            group_stops(group, &mut enabled, &mut disabled);
        }
        enabled.push(("toolbar-analysis", toolbar.analysis_focus().clone()));
        group_stops(ToolbarGroup::Sim, &mut enabled, &mut disabled);
        for (index, category) in PLACE_CATEGORIES.iter().enumerate() {
            let handle = picker.trigger_focus(PickerPopover::Category(index)).clone();
            if picker.category(index).is_empty() {
                disabled.push((category.id, handle));
            } else {
                enabled.push((category.id, handle));
            }
        }
        let in_use_handle = picker.trigger_focus(PickerPopover::InUse).clone();
        if picker.in_use_total() > 0 {
            enabled.push(("toolbar-in-use", in_use_handle));
        } else {
            disabled.push(("toolbar-in-use", in_use_handle));
        }
        for group in [
            ToolbarGroup::Component,
            ToolbarGroup::Draw,
            ToolbarGroup::Orient,
        ] {
            group_stops(group, &mut enabled, &mut disabled);
        }

        // 3. Sheet (`UINV12`): read the currently active document's canvas, not an older tab's.
        enabled.push((
            "sheet",
            ws.canvas()
                .expect("active canvas")
                .read(cx)
                .focus_handle()
                .clone(),
        ));

        // 4. Floating instrument frames in z-order (`UINV12`).
        // Multimeter was raised over Oscilloscope, so z-order is Oscilloscope then Multimeter.
        for kind in [InstrumentKind::Oscilloscope, InstrumentKind::Multimeter] {
            if let Some(frame) = layer.frame_focus(kind, cx) {
                enabled.push(("instrument-frame", frame));
            }
            if let Some(close) = layer.close_button_focus(kind, cx) {
                enabled.push(("instrument-close", close));
            }
        }

        // 5. Docked instrument strip (`UINV12`).
        for (kind, _, _) in omnia_app::workspace::SHEET_INSTRUMENTS {
            let handle = strip.item_focus(kind).expect("strip item focus").clone();
            enabled.push(("instrument-strip-item", handle));
        }

        // 6. Tabs and "+" (`UINV12`).
        for index in 0..ws.documents().len() {
            enabled.push(("tab", tabs.tab_focus(index).expect("tab focus").clone()));
        }
        enabled.push(("tab-new", tabs.new_tab_focus().expect("new tab").clone()));

        // 7. Status bar (`UINV12`).
        enabled.push((
            "status-bar",
            status.focus_handle().expect("status focus").clone(),
        ));
        // 7b. ERC indicator inside the status bar (`UINV12`, U6.2).
        enabled.push((
            "status-erc",
            ws.erc_bar()
                .expect("ERC indicator")
                .read(cx)
                .focus_handle()
                .expect("ERC focus")
                .clone(),
        ));

        (enabled, disabled)
    })
}

fn tab_until(cx: &mut VisualTestContext, h: &ShellFixture, target: &FocusHandle, max_steps: usize) {
    for _ in 0..max_steps {
        if h.focused(target, cx) {
            return;
        }
        press(cx, "tab");
    }
    panic!("failed to reach target focus handle within {max_steps} Tab presses");
}

#[gpui::test]
fn uinv12_tab_and_shift_tab_cycle_workspace_in_order(cx: &mut TestAppContext) {
    let (h, cx) = open_shell(cx);
    assert!(h.sheet_focused(cx), "sheet starts focused");

    // Open a second tab and two floating instruments; raise Multimeter so z-order is
    // [Oscilloscope, Multimeter].
    cx.update(|window, cx| {
        h.workspace.update(cx, |ws, cx| {
            let _ = ws.new_document(window, cx);
            let layer = ws.instrument_layer().expect("layer").clone();
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Multimeter, window, cx);
                layer.open(InstrumentKind::Oscilloscope, window, cx);
                layer.open(InstrumentKind::Multimeter, window, cx);
            });
        });
    });
    cx.run_until_parked();

    let (expected, disabled) = collect_expected_tab_stops(&h, cx);
    let sheet_pos = expected
        .iter()
        .position(|(name, _)| *name == "sheet")
        .expect("sheet in expected stops");

    // Step forward around the entire cycle and wrap back cleanly (`UINV12`, `UG8`).
    let total = expected.len();
    for step in 1..=(total + 2) {
        press(cx, "tab");
        let (expected_name, expected_handle) = &expected[(sheet_pos + step) % total];
        let actual_name = cx.update(|window, _| {
            expected
                .iter()
                .find(|(_, handle)| handle.is_focused(window))
                .map(|(name, _)| *name)
        });
        assert!(
            h.focused(expected_handle, cx),
            "Tab step {step}: expected {expected_name}, got {actual_name:?}"
        );
        for (disabled_name, disabled_handle) in &disabled {
            assert!(
                !h.focused(disabled_handle, cx),
                "Tab step {step}: landed on disabled stop {disabled_name}"
            );
        }
    }

    // Current focus is `(sheet_pos + total + 2) % total`; Shift+Tab walks backwards in exact order.
    let mut cursor = (sheet_pos + total + 2) % total;
    for step in 1..=(total + 2) {
        press(cx, "shift-tab");
        cursor = (cursor + total - 1) % total;
        let (expected_name, expected_handle) = &expected[cursor];
        let actual_name = cx.update(|window, _| {
            expected
                .iter()
                .find(|(_, handle)| handle.is_focused(window))
                .map(|(name, _)| *name)
        });
        assert!(
            h.focused(expected_handle, cx),
            "Shift+Tab step {step}: expected {expected_name}, got {actual_name:?}"
        );
    }

    // Close the instrument key target back to Sheet (UD3 / UINV12), then drive TabStrip controls
    // strictly via Tab + Enter / Space.
    press(cx, "escape");
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    let sheet_handle = expected[sheet_pos].1.clone();
    tab_until(cx, &h, &sheet_handle, total + 1);

    // Activate new-tab and panel toggle strictly via Tab + Enter / Space.
    let (tab_new, toggle_toolbox) = cx.update(|_, cx| {
        let ws = h.workspace.read(cx);
        let tabs = ws.tab_strip().unwrap().read(cx);
        let toolbar = ws.toolbar().unwrap().read(cx);
        (
            tabs.new_tab_focus().unwrap().clone(),
            toolbar.action_focus("view.toolbox").unwrap().clone(),
        )
    });
    tab_until(cx, &h, &tab_new, total + 1);
    press(cx, "enter");
    assert_eq!(
        cx.update(|_, cx| h.workspace.read(cx).documents().len()),
        3,
        "Enter on focused tab-new creates a new tab"
    );
    tab_until(cx, &h, &toggle_toolbox, total + 4);
    press(cx, "space");
    assert!(
        cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .docks()
                .unwrap()
                .is_open(Panel::Toolbox)
        }),
        "Space on focused panel toggle opens Toolbox"
    );

    // Enabling edit.undo / simulate.run puts them into the Tab cycle at their UD/UINV12 positions.
    cx.update(|_, cx| {
        let state = h.workspace.read(cx).command_state().unwrap().clone();
        state.update(cx, |s, cx| {
            s.can_undo = true;
            s.canvas_edits = CanvasEdits::workspace();
            s.sim = SimState::Idle;
            cx.notify();
        });
    });
    cx.run_until_parked();
    let (undo_focus, run_focus) = cx.update(|_, cx| {
        let tb = h.workspace.read(cx).toolbar().unwrap().read(cx);
        (
            tb.action_focus("edit.undo").unwrap().clone(),
            tb.action_focus("simulate.run").unwrap().clone(),
        )
    });
    tab_until(cx, &h, &undo_focus, total + 8);
    assert!(h.focused(&undo_focus, cx));
    tab_until(cx, &h, &run_focus, total + 8);
    assert!(h.focused(&run_focus, cx));
}

/// `UINV12`, `UD24`, `UINV15` (U8.2): with the Toolbox open, Tab goes from the toolbar to the
/// close button, the search field, the tree, the bottom tabs, the Inspector's collapse button and
/// its fields, then to the sheet; Shift+Tab walks back. A collapsed Inspector leaves only its
/// button.
#[gpui::test]
fn uinv12_toolbox_header_pane_tabs_then_inspector_between_toolbar_and_sheet(
    cx: &mut TestAppContext,
) {
    let (h, cx) = open_shell(cx);
    cx.update(|_, cx| {
        h.workspace
            .update(cx, |ws, cx| ws.toggle_panel(Panel::Toolbox, cx))
    });
    cx.run_until_parked();
    let (toolbox, inspector, analysis) = cx.update(|_, cx| {
        let ws = h.workspace.read(cx);
        (
            ws.toolbox().expect("toolbox").clone(),
            ws.inspector().expect("inspector").clone(),
            ws.toolbar()
                .expect("toolbar")
                .read(cx)
                .analysis_focus()
                .clone(),
        )
    });
    let stops = cx.update(|_, cx| {
        let toolbox = toolbox.read(cx);
        let hierarchy = toolbox.hierarchy_pane().read(cx);
        vec![
            toolbox.close_focus().clone(),
            hierarchy.search_field().read(cx).focus_handle(cx),
            hierarchy.tree_focus().clone(),
            toolbox.tab_focus(ToolboxTab::Hierarchy).clone(),
            toolbox.tab_focus(ToolboxTab::Visibility).clone(),
            toolbox.tab_focus(ToolboxTab::Project).clone(),
            toolbox.collapse_focus().clone(),
        ]
    });
    let in_inspector = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| inspector.read(cx).holds_focus(window, cx))
    };

    // 1. An empty Inspector has only its button: toolbar, the seven stops, then the sheet. The
    // toolbar's own stops are the enabled ones, in order, and nothing comes between them and the
    // Toolbox.
    let (expected, _) = collect_expected_tab_stops(&h, cx);
    let first = expected
        .iter()
        .position(|(_, handle)| *handle == analysis)
        .expect("analysis stop");
    let sheet = expected
        .iter()
        .position(|(name, _)| *name == "sheet")
        .expect("sheet stop");
    cx.update(|window, cx| window.focus(&analysis, cx));
    cx.run_until_parked();
    for (name, stop) in &expected[first + 1..sheet] {
        press(cx, "tab");
        assert!(h.focused(stop, cx), "toolbar stop {name}");
    }
    press(cx, "tab");
    assert!(
        h.focused(&stops[0], cx),
        "Tab from the last toolbar stop reaches the close button"
    );
    for (n, stop) in stops.iter().enumerate().skip(1) {
        press(cx, "tab");
        assert!(h.focused(stop, cx), "stop {n}");
    }
    press(cx, "tab");
    assert!(h.sheet_focused(cx), "then the sheet");
    for (n, stop) in stops.iter().enumerate().rev() {
        press(cx, "shift-tab");
        assert!(h.focused(stop, cx), "stop {n} backwards");
    }

    // 2. With a part shown, Tab after the collapse button enters the Inspector's fields, which
    // come before the sheet.
    let (doc, overlay) = cx.update(|_, cx| {
        let ws = h.workspace.read(cx);
        let document = ws.active_document().unwrap().read(cx);
        (
            document.doc().clone(),
            h.canvas.read(cx).overlay().expect("overlay"),
        )
    });
    cx.update(|_, cx| {
        let part = doc.update(cx, |doc, cx| {
            let command = Catalog::builtin()
                .place_command_with_value(
                    "omnia:resistor",
                    Pt::ZERO,
                    omnia_doc::Orient::IDENTITY,
                    "R1".into(),
                    Some("10k"),
                )
                .expect("part places");
            let change = doc.apply(command).expect("part applies");
            cx.notify();
            change.added[0]
        });
        overlay.update(cx, |overlay, cx| overlay.set_selection(vec![part], cx));
    });
    cx.run_until_parked();
    let collapse = &stops[6];
    cx.update(|window, cx| window.focus(collapse, cx));
    cx.run_until_parked();
    press(cx, "tab");
    assert!(in_inspector(cx), "the first field follows the button");
    press(cx, "shift-tab");
    assert!(h.focused(collapse, cx));

    // 3. Collapsed, the fields are no stops (UINV15).
    press(cx, "enter");
    assert!(h.focused(collapse, cx), "the button keeps focus");
    press(cx, "tab");
    assert!(h.sheet_focused(cx), "UINV15: no field is a stop");
    press(cx, "shift-tab");
    assert!(h.focused(collapse, cx));
    assert!(!in_inspector(cx));
}

#[gpui::test]
fn uinv12_esc_returns_focus_and_key_target(cx: &mut TestAppContext) {
    let (h, cx) = open_shell(cx);

    let (menu_entity, menu_focus) = cx.update(|_, cx| {
        let menu = h.workspace.read(cx).menu_bar().unwrap().clone();
        let focus = menu.read(cx).focus_handle().clone();
        (menu, focus)
    });

    // 1. Menu bar: Tab onto it, Enter opens File, first Esc closes menu keeping focus on bar,
    // second Esc returns focus to the sheet.
    tab_until(cx, &h, &menu_focus, 80);
    assert!(h.focused(&menu_focus, cx));
    press(cx, "enter");
    assert_eq!(
        cx.update(|_, cx| menu_entity.read(cx).mode()),
        MenuBarMode::Open(TopMenu::File)
    );
    assert_eq!(h.router_target(cx), KeyTarget::Menu);

    press(cx, "escape");
    assert_eq!(
        cx.update(|_, cx| menu_entity.read(cx).mode()),
        MenuBarMode::Closed
    );
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    assert!(h.focused(&menu_focus, cx));

    press(cx, "escape");
    assert!(
        h.sheet_focused(cx),
        "Esc on closed focused menu bar returns focus to sheet"
    );

    // 2. Floating instrument frame: Tab into frame, Esc releases key target AND returns focus.
    let (layer, frame_focus, close_focus) = cx.update(|window, cx| {
        let layer = h.workspace.read(cx).instrument_layer().unwrap().clone();
        layer.update(cx, |layer, cx| {
            layer.open(InstrumentKind::Oscilloscope, window, cx)
        });
        let frame = layer
            .read(cx)
            .frame_focus(InstrumentKind::Oscilloscope, cx)
            .unwrap();
        let close = layer
            .read(cx)
            .close_button_focus(InstrumentKind::Oscilloscope, cx)
            .unwrap();
        (layer, frame, close)
    });
    cx.run_until_parked();
    assert!(matches!(h.router_target(cx), KeyTarget::Instrument(_)));

    tab_until(cx, &h, &frame_focus, 10);
    assert!(h.focused(&frame_focus, cx));
    press(cx, "escape");
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    assert!(
        h.sheet_focused(cx),
        "Esc from keyboard-focused FloatingFrame returns focus to sheet"
    );

    // Tab onto the frame's close button; Esc returns focus to the sheet even when key target is Sheet.
    tab_until(cx, &h, &close_focus, 10);
    assert!(h.focused(&close_focus, cx));
    press(cx, "escape");
    assert!(
        h.sheet_focused(cx),
        "Esc on focused close button returns focus to sheet"
    );

    // Tab onto the close button and activate with Enter -> frame closes and focus returns to sheet.
    tab_until(cx, &h, &close_focus, 10);
    press(cx, "enter");
    assert!(
        !cx.update(|_, cx| layer.read(cx).is_open(InstrumentKind::Oscilloscope)),
        "Enter on frame close button closes frame"
    );
    assert!(
        h.sheet_focused(cx),
        "closing frame from keyboard returns focus to sheet"
    );

    // 3. Modal dialogs: Preferences, Shortcuts (Tab scroll <-> close), About (Tab scroll <-> close).
    cx.update(|window, cx| {
        h.shell
            .update(cx, |s, cx| s.open_preferences_dialog(window, cx));
    });
    cx.run_until_parked();
    assert!(cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));
    assert!(!h.sheet_focused(cx));
    press(cx, "escape");
    assert!(!cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));
    assert!(
        h.sheet_focused(cx),
        "Esc from Preferences returns focus to sheet"
    );

    for open_dialog in [
        Shell::open_shortcuts_dialog as fn(&mut Shell, &mut Window, &mut Context<Shell>),
        Shell::open_about_dialog as fn(&mut Shell, &mut Window, &mut Context<Shell>),
    ] {
        cx.update(|window, cx| {
            h.shell
                .update(cx, |shell, cx| open_dialog(shell, window, cx));
        });
        cx.run_until_parked();
        let initial = cx.update(|window, cx| window.focused(cx));
        press(cx, "tab");
        let after_tab = cx.update(|window, cx| window.focused(cx));
        assert_ne!(
            initial, after_tab,
            "Tab inside Shortcuts/About dialog must move focus from scroll list to Close button"
        );
        press(cx, "shift-tab");
        let after_back = cx.update(|window, cx| window.focused(cx));
        assert_eq!(initial, after_back);
        press(cx, "escape");
        assert!(!cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));
        assert!(h.sheet_focused(cx));
    }
}

#[gpui::test]
fn uq14_pointer_activation_keeps_focus_and_zero_shell_paints(cx: &mut TestAppContext) {
    let (h, cx) = open_shell(cx);
    to_mouse(&h, cx);
    assert!(h.sheet_focused(cx));

    // Menu click + hover + Esc (`UTC-menu-mouse`, `UQ14`, `UQ15`).
    let paints_before = h.sheet_paints(cx);
    click_on(cx, "menu-file");
    assert_eq!(h.router_target(cx), KeyTarget::Menu);
    assert!(h.sheet_focused(cx));
    move_to(cx, "menu-view");
    assert_eq!(h.sheet_paints(cx), paints_before);
    assert!(h.sheet_focused(cx));

    let before_esc = h.sheet_paints(cx);
    press(cx, "escape");
    let esc_paints = h.sheet_paints(cx) - before_esc;
    assert!(esc_paints <= 1, "at most one UG17 modality paint on Esc");
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    assert!(h.sheet_focused(cx));

    // Return cleanly to mouse modality before next pointer check.
    to_mouse(&h, cx);

    // Analysis picker by pointer + Esc.
    let paints_before = h.sheet_paints(cx);
    click_on(cx, "toolbar-analysis");
    assert!(matches!(h.router_target(cx), KeyTarget::Popover(_)));
    assert!(h.sheet_focused(cx));
    assert_eq!(h.sheet_paints(cx), paints_before);
    let before_esc = h.sheet_paints(cx);
    press(cx, "escape");
    assert!(h.sheet_paints(cx) - before_esc <= 1);
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    assert!(h.sheet_focused(cx));

    to_mouse(&h, cx);

    place_symbol(cx, InstrumentKind::Multimeter, SHEET_POINT);
    // Instrument strip + frame click + Esc (`UTC-instrument`).
    let paints_before = h.sheet_paints(cx);
    click_on(cx, &item_selector(InstrumentKind::Multimeter));
    assert!(matches!(h.router_target(cx), KeyTarget::Instrument(_)));
    assert!(h.sheet_focused(cx));
    click_on(cx, "instrument-frame-multimeter");
    assert!(h.sheet_focused(cx));
    assert_eq!(h.sheet_paints(cx), paints_before);
    let before_esc = h.sheet_paints(cx);
    press(cx, "escape");
    assert!(h.sheet_paints(cx) - before_esc <= 1);
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    assert!(h.sheet_focused(cx));

    to_mouse(&h, cx);

    // Chrome buttons & status bar pointer clicks never steal GPUI focus from the sheet.
    click_on(cx, "tab-new");
    click_on(cx, &action_selector(Panel::Toolbox.action_id()));
    click_on(cx, "status-bar");
    assert!(
        h.sheet_focused(cx),
        "pointer chrome activation keeps focus on sheet"
    );
}

// ---- UINV3 spy root exercising every registry action from keyboard alone ----

struct SpyRoot {
    state: Entity<CommandState>,
    menu: Entity<MenuBar>,
    router: Entity<KeyTargetRouter>,
    sheet_focus: FocusHandle,
    executed: Rc<RefCell<HashSet<&'static str>>>,
}

fn record_dispatched(action: &dyn Action, executed: &Rc<RefCell<HashSet<&'static str>>>) {
    let mut set = executed.borrow_mut();
    for spec in ACTIONS {
        if (spec.build)().partial_eq(action) {
            set.insert(spec.id);
        }
    }
}

fn on_spy<A: Action>(root: gpui::Div, log: &Rc<RefCell<HashSet<&'static str>>>) -> gpui::Div {
    let log = log.clone();
    root.on_action(move |action: &A, _, _| record_dispatched(action, &log))
}

impl SpyRoot {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Self, Rc<RefCell<HashSet<&'static str>>>) {
        let router = KeyTargetRouter::install(window, cx);
        let sheet_focus = cx.focus_handle().tab_index(3_000).tab_stop(true);
        router.update(cx, |r, _| r.set_sheet_focus(&sheet_focus));
        window.focus(&sheet_focus, cx);

        let state = cx.new(|_| CommandState {
            screen: ScreenKind::Workspace,
            has_document: true,
            loading: false,
            tab_count: 2,
            modified: true,
            untitled: false,
            can_undo: true,
            can_redo: true,
            has_selection: true,
            has_clip: true,
            canvas_edits: CanvasEdits::workspace(),
            toolbox: false,
            spreadsheet: false,
            results: false,
            full_screen: false,
            sim: SimState::Idle,
            theme: ThemeChoice::Graphite,
            ..CommandState::default()
        });
        let library = SymbolLibrary::builtin();
        let menu = cx.new(|cx| {
            let mut m = MenuBar::new(state.clone(), library.clone(), cx);
            let mut doc = Doc::new();
            if let Some(entry) = part_menu(&library)
                .into_iter()
                .flat_map(|group| group.entries)
                .next()
                && let Ok(cmd) = Catalog::builtin().place_symbol(
                    entry.symbol,
                    Pt::ZERO,
                    omnia_doc::Orient::IDENTITY,
                    "R1".into(),
                    None,
                )
            {
                let _ = doc.apply(cmd);
            }
            m.follow_document(&doc, cx);
            m
        });
        let executed = Rc::new(RefCell::new(HashSet::new()));
        let root = Self {
            state,
            menu,
            router,
            sheet_focus,
            executed: executed.clone(),
        };
        (root, executed)
    }
}

impl Render for SpyRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .size_full()
            .key_context(KeyContext::Shell.as_str())
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .key_context(KeyContext::Workspace.as_str())
                    .child(
                        div()
                            .h(px(36.0))
                            .w_full()
                            .flex_none()
                            .child(self.menu.clone()),
                    )
                    .child(
                        div()
                            .id("spy-sheet")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .key_context(KeyContext::Sheet.as_str())
                            .track_focus(&self.sheet_focus),
                    ),
            );

        root = on_spy::<NewDocument>(root, &self.executed);
        root = on_spy::<NewProject>(root, &self.executed);
        root = on_spy::<Open>(root, &self.executed);
        root = on_spy::<OpenRecent>(root, &self.executed);
        root = on_spy::<Save>(root, &self.executed);
        root = on_spy::<SaveAs>(root, &self.executed);
        root = on_spy::<Print>(root, &self.executed);
        root = on_spy::<CloseTab>(root, &self.executed);
        root = on_spy::<ShowHome>(root, &self.executed);
        root = on_spy::<Preferences>(root, &self.executed);
        root = on_spy::<Quit>(root, &self.executed);
        root = on_spy::<Undo>(root, &self.executed);
        root = on_spy::<Redo>(root, &self.executed);
        root = on_spy::<Cut>(root, &self.executed);
        root = on_spy::<Copy>(root, &self.executed);
        root = on_spy::<Paste>(root, &self.executed);
        root = on_spy::<Delete>(root, &self.executed);
        root = on_spy::<SelectAll>(root, &self.executed);
        root = on_spy::<Rotate>(root, &self.executed);
        root = on_spy::<MirrorHorizontal>(root, &self.executed);
        root = on_spy::<MirrorVertical>(root, &self.executed);
        root = on_spy::<ZoomIn>(root, &self.executed);
        root = on_spy::<ZoomOut>(root, &self.executed);
        root = on_spy::<ZoomArea>(root, &self.executed);
        root = on_spy::<ZoomFit>(root, &self.executed);
        root = on_spy::<ToggleFullScreen>(root, &self.executed);
        root = on_spy::<SetTheme>(root, &self.executed);
        root = on_spy::<ToggleToolbox>(root, &self.executed);
        root = on_spy::<ToggleSpreadsheet>(root, &self.executed);
        root = on_spy::<ToggleResults>(root, &self.executed);
        root = on_spy::<ToggleAgent>(root, &self.executed);
        root = on_spy::<PlaceWire>(root, &self.executed);
        root = on_spy::<SelectTool>(root, &self.executed);
        root = on_spy::<PlaceNetLabel>(root, &self.executed);
        root = on_spy::<PlaceGlobalLabel>(root, &self.executed);
        root = on_spy::<PlaceGround>(root, &self.executed);
        root = on_spy::<BrowseComponents>(root, &self.executed);
        root = on_spy::<PlacePart>(root, &self.executed);
        root = on_spy::<TransientAnalysis>(root, &self.executed);
        root = on_spy::<AcSweepAnalysis>(root, &self.executed);
        root = on_spy::<DcSweepAnalysis>(root, &self.executed);
        root = on_spy::<DcOpAnalysis>(root, &self.executed);
        root = on_spy::<CycleSimEngine>(root, &self.executed);
        root = on_spy::<RunSimulation>(root, &self.executed);
        root = on_spy::<PauseSimulation>(root, &self.executed);
        root = on_spy::<StopSimulation>(root, &self.executed);
        root = on_spy::<CreateComponent>(root, &self.executed);
        root = on_spy::<AskBeforeAgentEdits>(root, &self.executed);
        root = on_spy::<ReportsUnavailable>(root, &self.executed);
        root = on_spy::<ToggleInstrument>(root, &self.executed);
        root = on_spy::<NextTab>(root, &self.executed);
        root = on_spy::<PreviousTab>(root, &self.executed);
        root = on_spy::<ShowShortcuts>(root, &self.executed);
        root = on_spy::<About>(root, &self.executed);

        let root = MenuBar::attach_actions(&self.menu, root);
        KeyTargetRouter::attach(&self.router, root)
    }
}

fn reopen_menu_path(cx: &mut VisualTestContext, menu_idx: usize, path_steps: &[usize]) {
    // Open top-level menu `menu_idx` via F10 + Right * menu_idx + Down (all keyboard).
    press(cx, "f10");
    for _ in 0..menu_idx {
        press(cx, "right");
    }
    press(cx, "down");
    for &steps in path_steps {
        for _ in 0..steps {
            press(cx, "down");
        }
        press(cx, "enter");
    }
}

fn walk_menu_level(
    cx: &mut VisualTestContext,
    menu: &Entity<MenuBar>,
    menu_idx: usize,
    prefix: &mut Vec<usize>,
) {
    reopen_menu_path(cx, menu_idx, prefix);
    let Some(first) = cx.update(|_, cx| menu.read(cx).highlighted().last().copied().flatten())
    else {
        // Empty submenu (e.g. Open Recent): close back out cleanly with Esc.
        for _ in 0..=prefix.len() {
            press(cx, "escape");
        }
        return;
    };

    let mut visited = Vec::new();
    let mut step_idx = 0usize;
    loop {
        let cur = cx.update(|_, cx| menu.read(cx).highlighted().last().copied().flatten());
        let Some(row) = cur else {
            break;
        };
        if step_idx > 0 && row == first {
            break;
        }
        visited.push(step_idx);
        press(cx, "down");
        step_idx += 1;
        if step_idx > 64 {
            panic!("menu level did not wrap cleanly");
        }
    }
    for _ in 0..=prefix.len() {
        press(cx, "escape");
    }

    for steps in visited {
        reopen_menu_path(cx, menu_idx, prefix);
        for _ in 0..steps {
            press(cx, "down");
        }
        let depth_before = cx.update(|_, cx| menu.read(cx).highlighted().len());
        let act_before = cx.update(|_, cx| menu.read(cx).activation_count());
        press(cx, "enter");
        let mode_after = cx.update(|_, cx| menu.read(cx).mode());
        let depth_after = cx.update(|_, cx| menu.read(cx).highlighted().len());
        let act_after = cx.update(|_, cx| menu.read(cx).activation_count());

        if mode_after != MenuBarMode::Closed && depth_after == depth_before + 1 {
            // Opened a submenu: close out and recurse cleanly by path.
            for _ in 0..depth_after {
                press(cx, "escape");
            }
            prefix.push(steps);
            walk_menu_level(cx, menu, menu_idx, prefix);
            prefix.pop();
        } else {
            assert_eq!(
                act_after,
                act_before + 1,
                "Enter on enabled leaf menu row must activate it"
            );
            assert_eq!(mode_after, MenuBarMode::Closed);
        }
    }
}

#[gpui::test]
fn uinv3_every_registry_action_executes_from_keyboard_alone(cx: &mut TestAppContext) {
    cx.update(|cx| {
        ActiveTheme::install(cx);
        cx.bind_keys(keymap::default_bindings());
    });
    let executed_holder = Rc::new(RefCell::new(None));
    let holder_ref = executed_holder.clone();
    let (spy, cx) = cx.add_window_view(move |window, cx| {
        let (root, executed) = SpyRoot::new(window, cx);
        *holder_ref.borrow_mut() = Some(executed);
        root
    });
    cx.simulate_resize(size(px(1440.0), px(900.0)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();

    let (menu, state, executed) = cx.update(|_, cx| {
        let s = spy.read(cx);
        (
            s.menu.clone(),
            s.state.clone(),
            executed_holder.borrow().as_ref().unwrap().clone(),
        )
    });

    // 1. Traverse all menus with SimState::Idle from keyboard alone.
    for menu_idx in 0..TopMenu::ALL.len() {
        let mut prefix = Vec::new();
        walk_menu_level(cx, &menu, menu_idx, &mut prefix);
    }

    // 2. Flip to SimState::Running and traverse Simulate menu (`Pause` & `Stop`).
    cx.update(|_, cx| {
        state.update(cx, |s, cx| {
            s.sim = SimState::Running;
            cx.notify();
        });
    });
    cx.run_until_parked();
    let sim_idx = TopMenu::ALL
        .iter()
        .position(|m| *m == TopMenu::Simulate)
        .expect("Simulate menu");
    let mut prefix = Vec::new();
    walk_menu_level(cx, &menu, sim_idx, &mut prefix);

    // Turn agent auto-approve on and traverse Tools again: Ask Before Agent Edits is enabled only
    // then (A4.6), and until then the walk above must have skipped it (UINV5).
    assert!(
        !executed.borrow().contains("tools.ask_before_agent_edits"),
        "UINV5: Ask Before Agent Edits ran while auto-approve was off"
    );
    cx.update(|_, cx| {
        state.update(cx, |s, cx| {
            s.agent_auto_approve = true;
            cx.notify();
        });
    });
    cx.run_until_parked();
    let tools_idx = TopMenu::ALL
        .iter()
        .position(|m| *m == TopMenu::Tools)
        .expect("Tools menu");
    let mut prefix = Vec::new();
    walk_menu_level(cx, &menu, tools_idx, &mut prefix);

    // Restore SimState::Idle so bound shortcuts cover Run as well.
    let idle_state = CommandState {
        sim: SimState::Idle,
        ..cx.update(|_, cx| *state.read(cx))
    };
    let running_state = CommandState {
        sim: SimState::Running,
        ..idle_state
    };
    let mut non_enableable = Vec::new();
    let executed_menu = executed.borrow().clone();
    for spec in ACTIONS {
        let can_enable = (spec.enabled)(&idle_state) || (spec.enabled)(&running_state);
        if can_enable {
            assert!(
                executed_menu.contains(spec.id),
                "UINV3: registry action {} was not executed by keyboard-only menu traversal",
                spec.id
            );
        } else {
            non_enableable.push(spec.id);
        }
    }
    assert_eq!(
        non_enableable,
        ["file.print", "reports.unavailable"],
        "unexpected permanently disabled actions in ACTIONS"
    );

    // 3. Clear executed log and verify every action in ACTIONS with a binding also executes via shortcut!
    executed.borrow_mut().clear();
    cx.update(|_, cx| {
        state.update(cx, |s, cx| {
            *s = idle_state;
            cx.notify();
        });
    });
    cx.run_until_parked();
    for spec in ACTIONS {
        for binding in spec.bindings {
            executed.borrow_mut().clear();
            press(cx, binding.keys);
            assert!(
                executed.borrow().contains(spec.id),
                "UINV3: bound shortcut {:?} for {} did not execute",
                binding.keys,
                spec.id
            );
        }
    }
}

#[gpui::test]
fn ud20_ug9_chrome_ids_roles_unavailable_and_focus_ring_token(cx: &mut TestAppContext) {
    let (h, cx) = open_shell(cx);

    // Open a floating instrument so frame ids/bounds exist as well.
    cx.update(|window, cx| {
        let layer = h.workspace.read(cx).instrument_layer().unwrap().clone();
        layer.update(cx, |layer, cx| {
            layer.open(InstrumentKind::Multimeter, window, cx)
        });
    });
    cx.run_until_parked();

    // Every chrome control exposes its expected element id/debug_selector (`UG9`).
    let mut expected_ids = vec![
        "title-bar",
        "window-title",
        "menu-bar",
        "menu-bar-labels",
        "toolbar",
        "toolbar-group-file",
        "toolbar-group-edit",
        "toolbar-group-zoom",
        "toolbar-group-panels",
        "toolbar-group-draw",
        "toolbar-group-orient",
        "toolbar-place-strip",
        "toolbar-in-use",
        "toolbar-analysis",
        "toolbar-run-controls",
        "toolbar-time-pill",
        "instruments-strip",
        "tab-strip",
        "tab-list",
        "tab-0",
        "tab-new",
        "status-bar",
        "status-message",
        "status-hint",
        "status-erc",
        "instrument-frame-multimeter",
        "instrument-frame-multimeter-header",
        "instrument-frame-multimeter-title",
        "instrument-frame-multimeter-close",
    ];
    for menu in TopMenu::ALL {
        expected_ids.push(Box::leak(
            format!("menu-{}", menu.label().to_lowercase()).into_boxed_str(),
        ));
    }
    for (kind, _, _) in omnia_app::workspace::SHEET_INSTRUMENTS {
        expected_ids.push(Box::leak(item_selector(kind).into_boxed_str()));
    }
    for spec in ACTIONS {
        if !matches!(spec.toolbar, omnia_app::actions::ToolbarPlace::None) {
            expected_ids.push(Box::leak(format!("toolbar-{}", spec.id).into_boxed_str()));
        }
    }
    for id in expected_ids {
        assert!(
            cx.debug_bounds(id).is_some(),
            "missing chrome control debug_bounds / ElementId: {id}"
        );
    }

    // Zero layout shift (both outer and inner child bounds) when keyboard-focused with 2 px
    // focus ring (`UD20`, `UK2`, `UK5`, `UK6`), plus `sheet-focus-ring` visibility toggle.
    to_mouse(&h, cx);
    assert!(
        cx.debug_bounds("sheet-focus-ring").is_none(),
        "sheet focus ring must stay hidden under mouse modality"
    );

    let ring_checks: Vec<(&str, FocusHandle, &[&str])> = cx.update(|_, cx| {
        let ws = h.workspace.read(cx);
        let menu = ws.menu_bar().unwrap().read(cx);
        let tb = ws.toolbar().unwrap().read(cx);
        let layer = ws.instrument_layer().unwrap().read(cx);
        let tabs = ws.tab_strip().unwrap().read(cx);
        let status = ws.status_bar().unwrap().read(cx);
        vec![
            (
                "menu-bar-labels",
                menu.focus_handle().clone(),
                &["menu-file"][..],
            ),
            (
                "toolbar-analysis",
                tb.analysis_focus().clone(),
                &["toolbar-analysis-label"][..],
            ),
            (
                "instrument-frame-multimeter",
                layer.frame_focus(InstrumentKind::Multimeter, cx).unwrap(),
                &[
                    "instrument-frame-multimeter-header",
                    "instrument-frame-multimeter-close",
                ][..],
            ),
            (
                "tab-0",
                tabs.tab_focus(0).unwrap().clone(),
                &["tab-0-label"][..],
            ),
            ("tab-new", tabs.new_tab_focus().unwrap().clone(), &[][..]),
            (
                "toolbar-view.toolbox",
                tb.action_focus("view.toolbox").unwrap().clone(),
                &[][..],
            ),
            (
                "status-bar",
                status.focus_handle().unwrap().clone(),
                &["status-message", "status-erc"][..],
            ),
        ]
    });
    type ChildBounds<'a> = Vec<(&'a str, Bounds<Pixels>)>;
    let idle_bounds: Vec<(Bounds<Pixels>, ChildBounds<'_>)> = ring_checks
        .iter()
        .map(|(id, _, children)| {
            (
                bounds(cx, id),
                children
                    .iter()
                    .map(|child| (*child, bounds(cx, child)))
                    .collect(),
            )
        })
        .collect();
    for ((id, handle, _), (expected_bounds, expected_children)) in
        ring_checks.iter().zip(idle_bounds.iter())
    {
        tab_until(cx, &h, handle, 80);
        assert!(keyboard_modality(cx));
        assert!(h.focused(handle, cx));
        assert_eq!(
            bounds(cx, id),
            *expected_bounds,
            "focus ring on {id} shifted layout bounds"
        );
        for (child_id, expected_child_bounds) in expected_children {
            assert_eq!(
                bounds(cx, child_id),
                *expected_child_bounds,
                "focus ring on {id} shifted inner child {child_id}"
            );
        }
    }
    let sheet_handle = cx.update(|_, cx| h.canvas.read(cx).focus_handle().clone());
    tab_until(cx, &h, &sheet_handle, 80);
    assert!(
        cx.debug_bounds("sheet-focus-ring").is_some(),
        "sheet focus ring must render when sheet has keyboard focus"
    );

    // Verify `toolbar-in-use` zero layout shift when enabled too.
    let symbol = part_menu(&SymbolLibrary::builtin())
        .into_iter()
        .flat_map(|group| group.entries)
        .next()
        .expect("part")
        .symbol;
    cx.update(|window, cx| {
        h.workspace
            .update(cx, |ws, cx| ws.place_part(symbol, window, cx));
    });
    cx.run_until_parked();
    cx.simulate_click(SHEET_POINT, Modifiers::none());
    cx.run_until_parked();
    press(cx, "escape");
    let in_use_handle = cx.update(|_, cx| {
        h.workspace
            .read(cx)
            .toolbar()
            .unwrap()
            .read(cx)
            .picker()
            .read(cx)
            .trigger_focus(PickerPopover::InUse)
            .clone()
    });
    let in_use_idle = (
        bounds(cx, "toolbar-in-use"),
        bounds(cx, "toolbar-in-use-label"),
    );
    tab_until(cx, &h, &in_use_handle, 80);
    assert_eq!(bounds(cx, "toolbar-in-use"), in_use_idle.0);
    assert_eq!(bounds(cx, "toolbar-in-use-label"), in_use_idle.1);
    press(cx, "ctrl-z");

    // Theme `focus_ring` token is visible (`alpha > 0`) in Graphite and Gray (`UQ6`).
    let themes = cx.update(|_, cx| {
        [
            omnia_app::theme::theme(cx).focus_ring,
            omnia_theme::GRAPHITE.focus_ring,
            omnia_theme::GRAY.focus_ring,
        ]
    });
    for ring in themes {
        assert!(ring.a > 0.0, "focus_ring theme token must be visible");
    }

    // `toolbar-file.print` (`enabled: never`) and disabled controls never accept focus during Tab.
    let disabled_handles = cx.update(|_, cx| {
        let tb = h.workspace.read(cx).toolbar().unwrap().read(cx);
        vec![
            tb.action_focus("file.print").unwrap().clone(),
            tb.action_focus("edit.undo").unwrap().clone(),
            tb.action_focus("simulate.pause").unwrap().clone(),
            tb.action_focus("simulate.stop").unwrap().clone(),
        ]
    });
    for _ in 0..40 {
        press(cx, "tab");
        for handle in &disabled_handles {
            assert!(!h.focused(handle, cx));
        }
    }

    // Dialog chrome controls (`UnsavedDialog`, `ErrorDialog`) also expose their IDs.
    let (unsaved, dcx) = cx.add_window_view(|_, cx| {
        ActiveTheme::install(cx);
        UnsavedDialog::multiple(
            vec![
                UnsavedItem {
                    name: "a.omnia".into(),
                    path: Some(PathBuf::from("/tmp/a.omnia")),
                },
                UnsavedItem {
                    name: "b.omnia".into(),
                    path: None,
                },
            ],
            cx,
        )
    });
    dcx.run_until_parked();
    for id in [
        "dialog-unsaved",
        "dialog-unsaved-title",
        "dialog-unsaved-body",
        "dialog-unsaved-list",
        "dialog-unsaved-item-0",
        "dialog-unsaved-item-1",
    ] {
        assert!(dcx.debug_bounds(id).is_some(), "missing {id}");
    }
    let _ = unsaved;

    let (err, ecx) = cx.add_window_view(|_, cx| {
        ActiveTheme::install(cx);
        ErrorDialog::new(
            FileErrorReport {
                title: "Cannot open file".into(),
                path: Some(PathBuf::from("/tmp/bad.omnia")),
                rejected_paths: Vec::new(),
                file_name: "bad.omnia".into(),
                reason: "Unsupported version".into(),
                detail: Some("version: 4".into()),
                error: FileError::Invalid("version: 4".to_owned()),
                actions: vec![ErrorAction::Cancel],
            },
            cx,
        )
    });
    ecx.run_until_parked();
    for id in [
        "dialog-error",
        "dialog-error-title",
        "dialog-error-file",
        "dialog-error-reason",
        "dialog-error-detail",
    ] {
        assert!(ecx.debug_bounds(id).is_some(), "missing {id}");
    }
    let _ = err;
    assert!(
        !action_spec("tools.create_component")
            .unwrap()
            .label
            .is_empty()
    );
}

#[gpui::test]
fn u4_5_instrument_key_target_allows_enter_and_arrows_on_focused_chrome(cx: &mut TestAppContext) {
    let (h, cx) = open_shell(cx);

    place_symbol(cx, InstrumentKind::Multimeter, SHEET_POINT);
    place_symbol(cx, InstrumentKind::BodePlotter, point(px(940.0), px(360.0)));
    // Open Multimeter from the strip with Enter -> `KeyTarget::Instrument(_)` is active.
    let meter_strip = cx.update(|_, cx| {
        h.workspace
            .read(cx)
            .instrument_strip()
            .unwrap()
            .read(cx)
            .item_focus(InstrumentKind::Multimeter)
            .unwrap()
            .clone()
    });
    tab_until(cx, &h, &meter_strip, 80);
    press(cx, "enter");
    assert!(matches!(h.router_target(cx), KeyTarget::Instrument(_)));

    // Without pressing Esc, Enter activates another strip item, `tab-new`, and a frame close button.
    let (bode_strip, tab_new, menu_focus, menu_entity, layer) = cx.update(|_, cx| {
        let ws = h.workspace.read(cx);
        let strip = ws.instrument_strip().unwrap().read(cx);
        let tabs = ws.tab_strip().unwrap().read(cx);
        let menu = ws.menu_bar().unwrap().clone();
        let menu_focus = menu.read(cx).focus_handle().clone();
        (
            strip
                .item_focus(InstrumentKind::BodePlotter)
                .unwrap()
                .clone(),
            tabs.new_tab_focus().unwrap().clone(),
            menu_focus,
            menu,
            ws.instrument_layer().unwrap().clone(),
        )
    });
    tab_until(cx, &h, &bode_strip, 80);
    press(cx, "enter");
    assert!(cx.update(|_, cx| layer.read(cx).is_open(InstrumentKind::BodePlotter)));

    tab_until(cx, &h, &tab_new, 80);
    press(cx, "enter");
    assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 2);

    // With BodePlotter still the key target, Down on focused menu bar opens File, and Left on
    // closed focused menu bar arms Help cleanly once the menu closes.
    assert!(matches!(h.router_target(cx), KeyTarget::Instrument(_)));

    tab_until(cx, &h, &menu_focus, 80);
    press(cx, "down");
    assert_eq!(
        cx.update(|_, cx| menu_entity.read(cx).mode()),
        MenuBarMode::Open(TopMenu::File)
    );
    press(cx, "escape");
    assert_eq!(
        cx.update(|_, cx| menu_entity.read(cx).mode()),
        MenuBarMode::Closed
    );
    press(cx, "left");
    assert_eq!(
        cx.update(|_, cx| menu_entity.read(cx).mode()),
        MenuBarMode::Armed(TopMenu::Help)
    );
    press(cx, "escape");
    assert_eq!(
        cx.update(|_, cx| menu_entity.read(cx).mode()),
        MenuBarMode::Closed
    );

    // Still with BodePlotter as key target, Tab onto its close button and activate with Enter.
    assert!(matches!(h.router_target(cx), KeyTarget::Instrument(_)));
    let bode_close = cx.update(|_, cx| {
        layer
            .read(cx)
            .close_button_focus(InstrumentKind::BodePlotter, cx)
            .unwrap()
    });
    tab_until(cx, &h, &bode_close, 80);
    press(cx, "enter");
    assert!(!cx.update(|_, cx| layer.read(cx).is_open(InstrumentKind::BodePlotter)));
}

#[gpui::test]
fn u4_5_home_and_empty_workspace_esc_keep_keyboard_alive(cx: &mut TestAppContext) {
    // 1. Transition from Workspace -> Home: Home menu bar is first Tab stop, Esc returns focus to
    //    `HomeScreen` (never hidden canvas), and F10 / Ctrl+, / Tab keep working.
    let (h, cx) = open_shell(cx);
    press(cx, "ctrl-shift-h");
    assert!(cx.update(|_, cx| matches!(h.shell.read(cx).screen(), Screen::Home(_))));
    let (home_focus, home_menu_focus) = cx.update(|_, cx| {
        let home = h.shell.read(cx).home().read(cx);
        (
            home.focus_handle(cx),
            home.menu_bar().read(cx).focus_handle().clone(),
        )
    });
    assert!(h.focused(&home_focus, cx));
    press(cx, "tab");
    assert!(
        h.focused(&home_menu_focus, cx),
        "Home MenuBar must be the first Tab stop on Home"
    );
    press(cx, "escape");
    assert!(
        h.focused(&home_focus, cx),
        "Esc on Home MenuBar must return focus to HomeScreen, not hidden canvas"
    );
    assert!(!h.sheet_focused(cx));

    press(cx, "f10");
    assert_eq!(
        cx.update(|_, cx| h.shell.read(cx).home().read(cx).menu_bar().read(cx).mode()),
        MenuBarMode::Armed(TopMenu::File)
    );
    press(cx, "escape");
    press(cx, "ctrl-,");
    assert!(cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));
    press(cx, "escape");
    assert!(!cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));
    press(cx, "tab");
    assert!(h.focused(&home_menu_focus, cx));

    // Close the last tab from Workspace -> transitions to Home; Home MenuBar + Esc still works.
    press(cx, "ctrl-n");
    assert!(cx.update(|_, cx| matches!(h.shell.read(cx).screen(), Screen::Workspace(_))));
    while cx.update(|_, cx| !h.workspace.read(cx).documents().is_empty()) {
        press(cx, "ctrl-w");
    }
    assert!(cx.update(|_, cx| matches!(h.shell.read(cx).screen(), Screen::Home(_))));
    let (home_focus, home_menu_focus) = cx.update(|_, cx| {
        let home = h.shell.read(cx).home().read(cx);
        (
            home.focus_handle(cx),
            home.menu_bar().read(cx).focus_handle().clone(),
        )
    });
    tab_until(cx, &h, &home_menu_focus, 30);
    press(cx, "escape");
    assert!(h.focused(&home_focus, cx));
    press(cx, "f10");
    assert_eq!(
        cx.update(|_, cx| h.shell.read(cx).home().read(cx).menu_bar().read(cx).mode()),
        MenuBarMode::Armed(TopMenu::File)
    );

    // 2. Cold-start Home (`Shell::new_on_home`): Esc on focused Home menu bar returns to HomeScreen.
    let (cold_shell, cold_cx) = cx.add_window_view(|window, cx| {
        let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
        Shell::new_on_home(ws, None, window, cx)
    });
    cold_cx.simulate_resize(size(px(1440.0), px(900.0)));
    cold_cx.update(|window, _| window.activate_window());
    cold_cx.run_until_parked();
    let (cold_home_focus, cold_menu_focus, cold_home_menu) = cold_cx.update(|_, cx| {
        let home = cold_shell.read(cx).home().read(cx);
        (
            home.focus_handle(cx),
            home.menu_bar().read(cx).focus_handle().clone(),
            home.menu_bar().clone(),
        )
    });
    press(cold_cx, "tab");
    assert!(cold_cx.update(|window, _| cold_menu_focus.is_focused(window)));
    press(cold_cx, "escape");
    assert!(cold_cx.update(|window, _| cold_home_focus.is_focused(window)));
    press(cold_cx, "f10");
    assert_eq!(
        cold_cx.update(|_, cx| cold_home_menu.read(cx).mode()),
        MenuBarMode::Armed(TopMenu::File)
    );
    press(cold_cx, "escape");
    press(cold_cx, "ctrl-,");
    assert!(cold_cx.update(|_, cx| cold_shell.read(cx).modal_layer().read(cx).is_open()));
    press(cold_cx, "escape");
    assert!(!cold_cx.update(|_, cx| cold_shell.read(cx).modal_layer().read(cx).is_open()));

    // 3. Empty workspace (no active canvas): Esc from menu bar returns focus to workspace root.
    let (empty_shell, empty_cx) = cx.add_window_view(|window, cx| {
        let ws = cx.new(|cx| Workspace::new(None).with_empty_sheet(cx));
        Shell::new(ws, window, cx)
    });
    empty_cx.simulate_resize(size(px(1440.0), px(900.0)));
    empty_cx.update(|window, _| window.activate_window());
    empty_cx.run_until_parked();
    let (ws_focus, ws_menu_focus) = empty_cx.update(|_, cx| {
        let ws = empty_shell.read(cx).workspace().unwrap().read(cx);
        (
            ws.focus_handle().unwrap().clone(),
            ws.menu_bar().unwrap().read(cx).focus_handle().clone(),
        )
    });
    press(empty_cx, "tab");
    assert!(empty_cx.update(|window, _| ws_menu_focus.is_focused(window)));
    press(empty_cx, "escape");
    assert!(empty_cx.update(|window, _| ws_focus.is_focused(window)));
}

#[gpui::test]
fn u4_5_disabling_focused_control_or_closing_focused_tab_keeps_keyboard_alive(
    cx: &mut TestAppContext,
) {
    let (h, cx) = open_shell(cx);

    // 1. Disabling a focused toolbar button (`edit.undo`) keeps Tab, Shift+Tab, F10, Ctrl+N alive.
    cx.update(|_, cx| {
        let state = h.workspace.read(cx).command_state().unwrap().clone();
        state.update(cx, |s, cx| {
            s.can_undo = true;
            s.canvas_edits = CanvasEdits::workspace();
            cx.notify();
        });
    });
    cx.run_until_parked();
    let (undo_focus, menu_entity) = cx.update(|_, cx| {
        let ws = h.workspace.read(cx);
        (
            ws.toolbar()
                .unwrap()
                .read(cx)
                .action_focus("edit.undo")
                .unwrap()
                .clone(),
            ws.menu_bar().unwrap().clone(),
        )
    });
    tab_until(cx, &h, &undo_focus, 80);
    assert!(h.focused(&undo_focus, cx));

    cx.update(|_, cx| {
        let state = h.workspace.read(cx).command_state().unwrap().clone();
        state.update(cx, |s, cx| {
            s.can_undo = false;
            cx.notify();
        });
    });
    cx.run_until_parked();

    press(cx, "tab");
    assert!(!h.focused(&undo_focus, cx));
    press(cx, "shift-tab");
    assert!(
        !h.focused(&undo_focus, cx),
        "disabled button must stay skipped"
    );
    press(cx, "f10");
    assert_eq!(
        cx.update(|_, cx| menu_entity.read(cx).mode()),
        MenuBarMode::Armed(TopMenu::File)
    );
    press(cx, "escape");
    press(cx, "ctrl-n");
    assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 2);

    // 2. Same check for `toolbar-in-use`: focus it while enabled, then undo the part placement
    //    so it becomes disabled while focused; Tab still works, and Redo restores it as a stop.
    let symbol = part_menu(&SymbolLibrary::builtin())
        .into_iter()
        .flat_map(|group| group.entries)
        .next()
        .unwrap()
        .symbol;
    cx.update(|window, cx| {
        h.workspace.update(cx, |ws, cx| {
            ws.activate(0, window, cx);
            ws.place_part(symbol, window, cx);
        });
    });
    cx.run_until_parked();
    cx.simulate_click(SHEET_POINT, Modifiers::none());
    cx.run_until_parked();
    press(cx, "escape");
    let in_use_focus = cx.update(|_, cx| {
        h.workspace
            .read(cx)
            .toolbar()
            .unwrap()
            .read(cx)
            .picker()
            .read(cx)
            .trigger_focus(PickerPopover::InUse)
            .clone()
    });
    tab_until(cx, &h, &in_use_focus, 80);
    assert!(h.focused(&in_use_focus, cx));
    press(cx, "ctrl-z");
    press(cx, "tab");
    assert!(!h.focused(&in_use_focus, cx));
    press(cx, "ctrl-y");
    tab_until(cx, &h, &in_use_focus, 80);
    assert!(h.focused(&in_use_focus, cx));
    press(cx, "ctrl-z");
    press(cx, "tab");

    // 3. Closing the focused tab keeps keyboard alive (both focused-active and focused-inactive).
    let tab1_focus = cx.update(|_, cx| {
        h.workspace
            .read(cx)
            .tab_strip()
            .unwrap()
            .read(cx)
            .tab_focus(1)
            .unwrap()
            .clone()
    });
    cx.update(|window, cx| {
        h.workspace.update(cx, |ws, cx| ws.activate(1, window, cx));
    });
    cx.run_until_parked();
    tab_until(cx, &h, &tab1_focus, 80);
    press(cx, "ctrl-w");
    assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 1);
    let tab0_focus = cx.update(|_, cx| {
        h.workspace
            .read(cx)
            .tab_strip()
            .unwrap()
            .read(cx)
            .tab_focus(0)
            .unwrap()
            .clone()
    });
    assert!(
        h.focused(&tab0_focus, cx),
        "closing focused tab must move focus to remaining active tab"
    );
    press(cx, "f10");
    assert_eq!(
        cx.update(|_, cx| menu_entity.read(cx).mode()),
        MenuBarMode::Armed(TopMenu::File)
    );
    press(cx, "escape");
    press(cx, "ctrl-n");
    assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 2);

    // Focus tab-1 while tab-0 is active and press Ctrl+W (closes tab-0) -> tab-1 keeps focus.
    let tab1_focus = cx.update(|_, cx| {
        h.workspace
            .read(cx)
            .tab_strip()
            .unwrap()
            .read(cx)
            .tab_focus(1)
            .unwrap()
            .clone()
    });
    cx.update(|window, cx| {
        h.workspace.update(cx, |ws, cx| ws.activate(0, window, cx));
    });
    cx.run_until_parked();
    tab_until(cx, &h, &tab1_focus, 80);
    press(cx, "ctrl-w");
    assert_eq!(cx.update(|_, cx| h.workspace.read(cx).documents().len()), 1);
    assert!(
        h.focused(&tab1_focus, cx),
        "document-keyed tab focus handle survives earlier tab closing"
    );
    press(cx, "tab");
    press(cx, "f10");
    assert_eq!(
        cx.update(|_, cx| menu_entity.read(cx).mode()),
        MenuBarMode::Armed(TopMenu::File)
    );
}

#[gpui::test]
fn u4_5_multi_frame_esc_from_lower_frame_returns_focus_to_sheet(cx: &mut TestAppContext) {
    let (h, cx) = open_shell(cx);
    let (layer, scope_frame, scope_close) = cx.update(|window, cx| {
        let layer = h.workspace.read(cx).instrument_layer().unwrap().clone();
        layer.update(cx, |layer, cx| {
            layer.open(InstrumentKind::Oscilloscope, window, cx);
            layer.open(InstrumentKind::Multimeter, window, cx);
        });
        (
            layer.clone(),
            layer
                .read(cx)
                .frame_focus(InstrumentKind::Oscilloscope, cx)
                .unwrap(),
            layer
                .read(cx)
                .close_button_focus(InstrumentKind::Oscilloscope, cx)
                .unwrap(),
        )
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| layer.read(cx).top_kind()),
        Some(InstrumentKind::Multimeter)
    );

    // Focus lower frame (Oscilloscope) while Multimeter owns key target; single Esc returns both
    // key target and focus to sheet.
    tab_until(cx, &h, &scope_frame, 20);
    assert!(h.focused(&scope_frame, cx));
    press(cx, "escape");
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    assert!(h.sheet_focused(cx));

    // Reopen/raise Multimeter and focus Oscilloscope's close button; single Esc still works.
    cx.update(|window, cx| {
        layer.update(cx, |layer, cx| {
            layer.open(InstrumentKind::Multimeter, window, cx);
        });
    });
    cx.run_until_parked();
    tab_until(cx, &h, &scope_close, 20);
    assert!(h.focused(&scope_close, cx));
    press(cx, "escape");
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    assert!(h.sheet_focused(cx));
}

#[gpui::test]
fn u4_5_open_instrument_frame_releases_key_target_for_dialogs_and_home_search(
    cx: &mut TestAppContext,
) {
    let (h, cx) = open_shell(cx);
    let layer = cx.update(|window, cx| {
        let layer = h.workspace.read(cx).instrument_layer().unwrap().clone();
        layer.update(cx, |layer, cx| {
            layer.open(InstrumentKind::FunctionGenerator, window, cx);
        });
        layer
    });
    cx.run_until_parked();
    assert!(matches!(h.router_target(cx), KeyTarget::Instrument(_)));
    assert!(cx.update(|_, cx| layer.read(cx).is_open(InstrumentKind::FunctionGenerator)));

    // 1. Opening Preferences while an instrument frame is open clears the instrument key target
    // while keeping the frame open, so a single Esc closes Preferences immediately.
    press(cx, "ctrl-,");
    assert!(cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    assert!(cx.update(|_, cx| layer.read(cx).is_open(InstrumentKind::FunctionGenerator)));
    press(cx, "escape");
    assert!(!cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));
    assert!(h.sheet_focused(cx));
    assert!(cx.update(|_, cx| layer.read(cx).is_open(InstrumentKind::FunctionGenerator)));

    // 2. Re-raise the frame, open Preferences, Tab to the threshold TextField, and edit with
    // Left/Right arrows without losing focus, then close on the first Esc.
    cx.update(|window, cx| {
        layer.update(cx, |layer, cx| {
            layer.open(InstrumentKind::FunctionGenerator, window, cx);
        });
    });
    cx.run_until_parked();
    assert!(matches!(h.router_target(cx), KeyTarget::Instrument(_)));

    press(cx, "ctrl-,");
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    // Close wraps to the three theme cards, the two symbol options, Autosave (General), then
    // Follow attached wires and the threshold field (Wiring): eight presses (UD14).
    for _ in 0..8 {
        press(cx, "tab");
    }
    let field_focus = cx.update(|window, cx| window.focused(cx));
    assert!(field_focus.is_some());

    press(cx, "ctrl-a");
    press(cx, "1");
    press(cx, "2");
    press(cx, "left");
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        field_focus,
        "Left inside threshold TextField must not move dialog focus"
    );
    press(cx, "3");
    press(cx, "right");
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        field_focus,
        "Right inside threshold TextField must not move dialog focus"
    );
    assert_eq!(
        cx.update(|_, cx| cx
            .global::<omnia_app::persist::Prefs>()
            .wiring
            .follow_pin_threshold),
        132
    );

    press(cx, "escape");
    assert!(!cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));
    assert!(h.sheet_focused(cx));
    assert!(cx.update(|_, cx| layer.read(cx).is_open(InstrumentKind::FunctionGenerator)));

    // 3. Re-raise the frame and switch to Home: key target returns to Sheet while keeping the
    // workspace frame open, and Home search editing keys work normally.
    cx.update(|window, cx| {
        layer.update(cx, |layer, cx| {
            layer.open(InstrumentKind::FunctionGenerator, window, cx);
        });
    });
    cx.run_until_parked();
    assert!(matches!(h.router_target(cx), KeyTarget::Instrument(_)));

    cx.update(|window, cx| {
        h.shell.update(cx, |shell, cx| shell.show_home(window, cx));
    });
    cx.run_until_parked();
    assert_eq!(h.router_target(cx), KeyTarget::Sheet);
    assert!(cx.update(|_, cx| layer.read(cx).is_open(InstrumentKind::FunctionGenerator)));

    let search = cx.update(|window, cx| {
        let search = h.shell.read(cx).home().read(cx).search_field().clone();
        let handle = search.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        search
    });
    cx.run_until_parked();
    press(cx, "a b left c");
    assert_eq!(cx.update(|_, cx| search.read(cx).text().to_owned()), "acb");
}

#[gpui::test]
fn u4_5_switching_to_home_under_open_modal_restores_home_focus(cx: &mut TestAppContext) {
    let (h, cx) = open_shell(cx);
    press(cx, "ctrl-,");
    assert!(cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));

    cx.update(|window, cx| {
        h.shell.update(cx, |shell, cx| shell.show_home(window, cx));
    });
    cx.run_until_parked();
    assert!(cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));

    press(cx, "escape");
    assert!(!cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));
    assert!(cx.update(|window, cx| {
        matches!(h.shell.read(cx).screen(), Screen::Home(_))
            && h.shell
                .read(cx)
                .home()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }));

    // Keyboard shortcuts continue working on Home after closing the modal.
    press(cx, "ctrl-n");
    assert!(cx.update(|_, cx| matches!(h.shell.read(cx).screen(), Screen::Workspace(_))));
    assert!(h.sheet_focused(cx));
}

/// UINV12, UD24 (U8.2): on Project, the search field and the tree are one stop each between the
/// close button and the bottom tabs, however many rows there are; arrows move inside the tree;
/// and on another tab the pane is not mounted and exposes no stop.
#[gpui::test]
fn uinv12_project_tree_is_one_stop(cx: &mut TestAppContext) {
    let (h, cx) = open_shell(cx);
    // Two saved designs in one folder beside the untitled one: Unsaved, then `p` (a, b).
    cx.update(|window, cx| {
        h.workspace.update(cx, |ws, cx| {
            for name in ["a", "b"] {
                let doc = cx.new(|_| Doc::new());
                ws.open_doc(
                    doc,
                    Some(PathBuf::from(format!("/omnia-u73/p/{name}.omnia"))),
                    name.into(),
                    window,
                    cx,
                );
            }
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        h.workspace
            .update(cx, |ws, cx| ws.toggle_panel(Panel::Toolbox, cx))
    });
    cx.run_until_parked();
    to_mouse(&h, cx);
    click_on(cx, "toolbox-tab-project");
    let (toolbox, project) = cx.update(|_, cx| {
        let toolbox = h.workspace.read(cx).toolbox().unwrap().clone();
        let project = toolbox.read(cx).project_pane().clone();
        (toolbox, project)
    });
    let labels = |cx: &mut VisualTestContext| -> Vec<String> {
        cx.update(|_, cx| {
            project
                .read(cx)
                .visible_rows()
                .iter()
                .map(|row| row.label.to_string())
                .collect()
        })
    };
    assert_eq!(labels(cx), ["Unsaved", "Untitled 1", "p", "a", "b"]);
    let (close, search, tree, first_tab) = cx.update(|_, cx| {
        let (toolbox, project) = (toolbox.read(cx), project.read(cx));
        (
            toolbox.close_focus().clone(),
            project.search_field().read(cx).focus_handle(cx),
            project.tree_focus().clone(),
            toolbox.tab_focus(ToolboxTab::Hierarchy).clone(),
        )
    });
    cx.update(|window, cx| window.focus(&close, cx));
    cx.run_until_parked();
    for stop in [&search, &tree, &first_tab] {
        press(cx, "tab");
        assert!(h.focused(stop, cx));
    }
    press(cx, "shift-tab");
    assert!(h.focused(&tree, cx));

    // The cursor starts on the active design `b`; Up twice reaches `p`, which Left collapses.
    press(cx, "up");
    press(cx, "up");
    press(cx, "left");
    assert_eq!(labels(cx), ["Unsaved", "Untitled 1", "p"]);
    assert!(h.focused(&tree, cx), "focus stays on the tree");
    press(cx, "right");
    assert_eq!(labels(cx).len(), 5);

    // Hidden: on Visibility the Project tree is not mounted and no stop remains.
    click_on(cx, "toolbox-tab-visibility");
    assert!(cx.debug_bounds("project-tree").is_none());
    let renders = cx.update(|_, cx| project.read(cx).render_count());
    cx.update(|window, cx| window.focus(&close, cx));
    cx.run_until_parked();
    for _ in 0..12 {
        press(cx, "tab");
        assert!(
            !h.focused(&search, cx) && !h.focused(&tree, cx),
            "UINV15: Project exposes no stop while hidden"
        );
    }
    assert_eq!(cx.update(|_, cx| project.read(cx).render_count()), renders);
}

/// UINV12, UD22, UINV15 (U7.2): on Visibility, Restore all and the five layer checkboxes are
/// stops in display order between the close button and the bottom tabs, Space toggles the focused
/// checkbox, and on another tab the pane is not mounted and exposes no stop.
#[gpui::test]
fn uinv12_visibility_checkboxes_are_stops(cx: &mut TestAppContext) {
    use omnia_app::panels::visibility::Layer;
    let (h, cx) = open_shell(cx);
    cx.update(|_, cx| {
        h.workspace
            .update(cx, |ws, cx| ws.toggle_panel(Panel::Toolbox, cx))
    });
    cx.run_until_parked();
    to_mouse(&h, cx);
    click_on(cx, "toolbox-tab-visibility");
    let (toolbox, pane) = cx.update(|_, cx| {
        let toolbox = h.workspace.read(cx).toolbox().unwrap().clone();
        let pane = toolbox.read(cx).visibility_pane().clone();
        (toolbox, pane)
    });
    let (close, first_tab) = cx.update(|_, cx| {
        let toolbox = toolbox.read(cx);
        (
            toolbox.close_focus().clone(),
            toolbox.tab_focus(ToolboxTab::Hierarchy).clone(),
        )
    });
    cx.update(|window, cx| window.focus(&close, cx));
    cx.run_until_parked();

    let mut stops = vec![cx.update(|_, cx| pane.read(cx).restore_focus().clone())];
    for layer in Layer::ALL {
        stops.push(cx.update(|_, cx| pane.read(cx).layer_focus(layer).clone()));
    }
    for (n, stop) in stops.iter().enumerate() {
        press(cx, "tab");
        assert!(
            h.focused(stop, cx),
            "stop {n} follows the close button in order"
        );
    }
    press(cx, "tab");
    assert!(
        h.focused(&first_tab, cx),
        "the tabs follow the last checkbox"
    );
    press(cx, "shift-tab");
    assert!(h.focused(&stops[5], cx));

    // Space toggles the focused checkbox (the Grid layer) and focus stays on it.
    press(cx, "space");
    assert!(!cx.update(|_, cx| pane.read(cx).layers().grid));
    assert!(h.focused(&stops[5], cx));
    press(cx, "space");
    assert!(cx.update(|_, cx| pane.read(cx).layers().grid));

    // Hidden: on Hierarchy the pane is not mounted and no stop remains.
    click_on(cx, "toolbox-tab-hierarchy");
    assert!(cx.debug_bounds("visibility-count").is_none());
    let renders = cx.update(|_, cx| pane.read(cx).render_count());
    cx.update(|window, cx| window.focus(&close, cx));
    cx.run_until_parked();
    for _ in 0..12 {
        press(cx, "tab");
        assert!(
            stops.iter().all(|stop| !h.focused(stop, cx)),
            "UINV15: Visibility exposes no stop while hidden"
        );
    }
    assert_eq!(cx.update(|_, cx| pane.read(cx).render_count()), renders);
}

/// `UINV12`, `UD25` (U8.5): with no agent the dock's stops are its close and copy buttons, after
/// the floating frames and before the strip. Closing it, or giving way to the Toolbox, hands the
/// focus it held to the sheet; so does a Toolbox that gives way to it.
#[gpui::test]
fn uinv12_agent_dock_stops_between_frames_and_strip(cx: &mut TestAppContext) {
    let (h, cx) = open_shell(cx);
    let dir = tempfile::tempdir().expect("temp dir");
    let program = format!("omnia{}", std::env::consts::EXE_SUFFIX);
    std::fs::write(dir.path().join(program), b"").expect("program");
    let agent = cx.update(|window, cx| {
        let ws = h.workspace.read(cx);
        let agent = ws.agent_panel().expect("agent").clone();
        let layer = ws.instrument_layer().expect("layer").clone();
        agent.update(cx, |agent, _| {
            agent.set_app_exe(dir.path().join("omnia-app"))
        });
        layer.update(cx, |layer, cx| {
            layer.open(InstrumentKind::Oscilloscope, window, cx)
        });
        agent
    });
    press(cx, "ctrl-4");
    let (frame_close, close, copy, strip) = cx.update(|_, cx| {
        let ws = h.workspace.read(cx);
        let (first, _, _) = omnia_app::workspace::SHEET_INSTRUMENTS[0];
        (
            ws.instrument_layer()
                .unwrap()
                .read(cx)
                .close_button_focus(InstrumentKind::Oscilloscope, cx)
                .expect("frame close"),
            agent.read(cx).close_focus().clone(),
            agent.read(cx).copy_focus().clone(),
            ws.instrument_strip()
                .unwrap()
                .read(cx)
                .item_focus(first)
                .expect("strip item")
                .clone(),
        )
    });
    cx.update(|window, cx| window.focus(&frame_close, cx));
    cx.run_until_parked();
    for (name, stop) in [("close", &close), ("copy", &copy), ("strip", &strip)] {
        press(cx, "tab");
        assert!(h.focused(stop, cx), "Tab reaches {name}");
    }
    for (name, stop) in [("copy", &copy), ("close", &close), ("frame", &frame_close)] {
        press(cx, "shift-tab");
        assert!(h.focused(stop, cx), "Shift+Tab reaches {name}");
    }

    // The close button closes the dock and the keyboard stays alive.
    press(cx, "tab enter");
    assert!(cx.debug_bounds("dock-agent").is_none());
    assert!(h.sheet_focused(cx), "closing hands focus to the sheet");

    // At the minimum window the docks take turns, and so does the focus they hold.
    cx.simulate_resize(size(px(960.0), px(600.0)));
    press(cx, "ctrl-4");
    cx.update(|window, cx| window.focus(&copy, cx));
    press(cx, "ctrl-1");
    assert!(cx.debug_bounds("dock-agent").is_none());
    assert!(h.sheet_focused(cx), "the Agent dock gave way");
    let tab = cx.update(|window, cx| {
        let toolbox = h.workspace.read(cx).toolbox().unwrap().read(cx);
        let tab = toolbox.tab_focus(ToolboxTab::Project).clone();
        window.focus(&tab, cx);
        tab
    });
    cx.run_until_parked();
    assert!(h.focused(&tab, cx));
    press(cx, "ctrl-4");
    assert!(cx.debug_bounds("dock-toolbox").is_none());
    assert!(h.sheet_focused(cx), "the Toolbox gave way");
}
