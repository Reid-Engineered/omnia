//! The window root (UD4, UD3, UQ14): the active screen and the `ModalLayer` slot.
//!
//! `Shell` hosts the window's [`KeyTargetRouter`] and the menu bar's F10 and Alt+letter
//! actions on its root element, so they resolve from any focused control. It focuses the sheet
//! when the window opens: a toolbar or menu command dispatches from the focused element, and
//! with nothing focused GPUI dispatches on the root node only, above the root view's own
//! element (UG18). `Esc` with the sheet the key target reaches `SheetCanvas::cancel` through the
//! router.
//!
//! `Shell` holds the screen, a modal opening or closing (in its own [`ModalLayer`] view) and
//! the theme. The screen is embedded uncached: at the pinned GPUI a cached view that misses its
//! cache re-renders every cached view inside it, and a notify marks every ancestor view dirty
//! (UG19), so a cached `Workspace` would repaint the sheet whenever any chrome view inside it
//! changed. Uncached, `Workspace` renders with the root on each drawn frame and its cached
//! children, the sheet among them, replay unless they changed themselves (D7, G6).

use crate::{
    actions::KeyContext, chrome::MenuBar, chrome::title_bar, key_target::KeyTargetRouter, theme,
    workspace::Workspace,
};
use gpui::{
    AnyView, Context, Entity, IntoElement, Render, Role, StyleRefinement, Window, deferred, div,
    prelude::*,
};

/// Paint priority of the modal layer over every other deferred layer (menus, popovers).
pub const MODAL_PRIORITY: usize = 100;

/// The screen `Shell` shows. `Home` and `FirstBoot` arrive with U3.4 and U3.5 and reuse the
/// router outside any `Workspace`.
pub enum Screen {
    Workspace(Entity<Workspace>),
}

/// The window root (UD4).
pub struct Shell {
    router: Entity<KeyTargetRouter>,
    screen: Screen,
    modal: Entity<ModalLayer>,
    renders: u64,
}

impl Shell {
    /// Installs the window's router, makes `workspace` the screen and focuses its sheet.
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let router = KeyTargetRouter::install(window, cx);
        let canvas = workspace.read(cx).canvas().cloned();
        if let Some(canvas) = &canvas {
            let sheet = canvas.downgrade();
            router.update(cx, |router, _| {
                router.set_sheet_cancel(move |window, cx| {
                    let _ = sheet.update(cx, |canvas, cx| canvas.cancel(window, cx));
                });
            });
            let focus = canvas.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        }
        workspace.update(cx, |workspace, cx| workspace.show_title(window, cx));
        Self {
            router,
            screen: Screen::Workspace(workspace),
            modal: cx.new(|_| ModalLayer::default()),
            renders: 0,
        }
    }

    pub fn router(&self) -> &Entity<KeyTargetRouter> {
        &self.router
    }

    pub fn workspace(&self) -> Option<&Entity<Workspace>> {
        match &self.screen {
            Screen::Workspace(workspace) => Some(workspace),
        }
    }

    pub fn modal_layer(&self) -> &Entity<ModalLayer> {
        &self.modal
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = theme::theme(cx);
        let mut root =
            KeyTargetRouter::attach(&self.router, div().key_context(KeyContext::Shell.as_str()));
        let screen = match &self.screen {
            Screen::Workspace(workspace) => {
                if let Some(menu_bar) = workspace.read(cx).menu_bar() {
                    root = MenuBar::attach_actions(menu_bar, root);
                }
                workspace.clone().into()
            }
        };
        let screen: AnyView = screen;
        title_bar::window_frame(
            root.relative()
                .size_full()
                .bg(theme::color(active.bg_backdrop)),
            window,
        )
        // Uncached on purpose (UG19): see the module docs.
        .child(screen)
        .child(
            self.modal.clone().cached(
                StyleRefinement::default()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            ),
        )
    }
}

/// The modal slot (UD5): empty, or one dialog over a scrim that blocks the input beneath
/// (UINV13, U2.4). Its own view, so opening or closing a dialog notifies only this layer.
#[derive(Default)]
pub struct ModalLayer {
    dialog: Option<AnyView>,
    renders: u64,
}

impl ModalLayer {
    /// Shows `dialog`, replacing any open one.
    pub fn open(&mut self, dialog: AnyView, cx: &mut Context<Self>) {
        self.dialog = Some(dialog);
        cx.notify();
    }

    /// Closes the open dialog; returns whether one was open.
    pub fn close(&mut self, cx: &mut Context<Self>) -> bool {
        let was_open = self.dialog.take().is_some();
        if was_open {
            cx.notify();
        }
        was_open
    }

    pub fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for ModalLayer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = theme::theme(cx);
        // Empty, the layer has no hit box and lets every event through.
        div().when_some(self.dialog.clone(), |layer, dialog| {
            layer.size_full().child(
                deferred(
                    div()
                        .id("modal-scrim")
                        .debug_selector(|| "modal-scrim".to_owned())
                        .role(Role::Dialog)
                        .key_context(KeyContext::Dialog.as_str())
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude()
                        .bg(theme::color(active.shadow))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(dialog),
                )
                .priority(MODAL_PRIORITY),
            )
        })
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! The real `Shell` over a `Workspace` in a headless 1440x900 test window (UD21, UG11).
    //!
    //! Sheet paints are `SheetCanvas` renders: each render paints `SheetView` once, and a
    //! cached replay paints nothing. GPUI repaints the sheet once on a switch between mouse and
    //! keyboard input (UG17); per UQ15 each such switch is an explicit step whose paints are
    //! counted as `modality_paints`, credited only when the modality really changed and bounded
    //! per step (0 without a switch, at most 1 with one), and every measured step after it must
    //! cause 0 shell paints.
    use super::*;
    use crate::{keymap, theme::ActiveTheme};
    use gpui::{Bounds, Modifiers, Pixels, Point, TestAppContext, VisualTestContext, px, size};
    use omnia_canvas::SheetCanvas;

    pub struct H {
        pub shell: Entity<Shell>,
        pub workspace: Entity<Workspace>,
        pub canvas: Entity<SheetCanvas>,
    }

    /// A point over the sheet with nothing interactive above it.
    pub const SHEET_POINT: Point<Pixels> = Point {
        x: px(700.0),
        y: px(500.0),
    };

    pub fn open(cx: &mut TestAppContext) -> (H, &mut VisualTestContext) {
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
        let h = cx.update(|_, cx| {
            let workspace = shell.read(cx).workspace().unwrap().clone();
            let canvas = workspace.read(cx).canvas().unwrap().clone();
            H {
                shell: shell.clone(),
                workspace,
                canvas,
            }
        });
        (h, cx)
    }

    impl H {
        pub fn sheet_paints(&self, cx: &mut VisualTestContext) -> u64 {
            cx.update(|_, cx| self.canvas.read(cx).render_count())
        }
        pub fn sheet_focused(&self, cx: &mut VisualTestContext) -> bool {
            cx.update(|window, cx| self.canvas.read(cx).focus_handle().is_focused(window))
        }
    }

    pub fn keyboard_modality(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, _| window.last_input_was_keyboard())
    }

    /// Puts the window in mouse modality with a move over the sheet; returns
    /// `(modality_paints, modality_switches)` for this step (UQ15).
    pub fn to_mouse(h: &H, cx: &mut VisualTestContext) -> (u64, u64) {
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
        (paints, switches)
    }

    /// Puts the window in keyboard modality with an unbound key; returns
    /// `(modality_paints, modality_switches)` for this step (UQ15).
    pub fn to_keyboard(h: &H, cx: &mut VisualTestContext) -> (u64, u64) {
        let switches = u64::from(!keyboard_modality(cx));
        let before = h.sheet_paints(cx);
        cx.simulate_keystrokes("f19");
        cx.run_until_parked();
        let paints = h.sheet_paints(cx) - before;
        assert!(keyboard_modality(cx));
        assert!(
            paints <= switches,
            "to_keyboard: {paints} paints for {switches} modality switches"
        );
        (paints, switches)
    }

    /// Runs the sheet's view animation (K13) to its end on the test clock. The test platform
    /// presents no animation frames by itself, so each step draws one by notifying the
    /// canvas; call it only after a step's paints have been counted.
    pub fn settle(h: &H, cx: &mut VisualTestContext) {
        for _ in 0..40 {
            if !cx.update(|_, cx| h.canvas.read(cx).is_animating()) {
                return;
            }
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            cx.update(|_, cx| h.canvas.update(cx, |_, cx| cx.notify()));
            cx.run_until_parked();
        }
        panic!("the view animation did not end");
    }

    pub fn keys(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    /// The drawn bounds of `selector`. `debug_bounds` takes a `'static` selector, so the
    /// tests leak the few dynamic ones they look up.
    pub fn bounds(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
        let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not drawn"))
    }

    pub fn move_to(cx: &mut VisualTestContext, selector: &str) {
        let at = bounds(cx, selector).center();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
    }

    pub fn click_on(cx: &mut VisualTestContext, selector: &str) {
        let at = bounds(cx, selector).center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    /// `bounds` as `(x, y, width, height)` in logical pixels.
    pub fn rect(bounds: Bounds<Pixels>) -> (f32, f32, f32, f32) {
        (
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::{
        actions::{InstrumentKind, ToggleInstrument, TopMenu},
        chrome::{menu_bar::MenuBarMode, tab_strip::toggle_selector, title_bar::WindowControl},
        instruments::strip::item_selector,
        key_target::KeyTarget,
        panels::Panel,
    };
    use gpui::{TestAppContext, VisualTestContext, px};
    use omnia_canvas::tool::Tool;

    #[gpui::test]
    fn shell_hosts_the_router_focuses_the_sheet_and_titles_the_window(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        assert!(h.sheet_focused(cx), "UG18: the sheet holds focus at start");
        cx.update(|window, cx| {
            let router = KeyTargetRouter::for_window(window, cx).expect("Shell installs it");
            assert_eq!(&router, h.shell.read(cx).router());
            assert_eq!(router.read(cx).target(), KeyTarget::Sheet);
            let workspace = h.workspace.read(cx);
            let title = workspace.title_bar().unwrap().read(cx).title().clone();
            assert_eq!(title.as_ref(), "Untitled 1 \u{2014} Omnia");
        });
    }

    #[gpui::test]
    fn utc_menu_keys_on_the_real_shell(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let menu = cx.update(|_, cx| h.workspace.read(cx).menu_bar().unwrap().clone());
        let mode = |cx: &mut VisualTestContext| cx.update(|_, cx| menu.read(cx).mode());
        let menu_renders =
            |cx: &mut VisualTestContext| cx.update(|_, cx| menu.read(cx).render_count());
        let zoom =
            |cx: &mut VisualTestContext| cx.update(|_, cx| h.canvas.read(cx).camera().zoom());
        // A fresh window starts in mouse modality at the pinned GPUI, so F10 is one switch.
        assert!(!keyboard_modality(cx), "fresh window in mouse modality");
        let zoom_before = zoom(cx);
        let start = h.sheet_paints(cx);
        let renders = menu_renders(cx);
        keys(cx, "f10");
        // Credit the switch only because the modality really changed (UQ15).
        assert!(keyboard_modality(cx), "F10 switched to keyboard modality");
        let modality_switches = 1;
        let modality_paints = h.sheet_paints(cx) - start;
        assert!(modality_paints <= 1, "F10: at most one modality paint");
        assert_eq!(mode(cx), MenuBarMode::Armed(TopMenu::File));
        assert!(menu_renders(cx) > renders, "MenuBar renders for F10");
        assert_eq!(
            cx.update(|_, cx| h.shell.read(cx).router().read(cx).target()),
            KeyTarget::Menu
        );

        let after_switch = h.sheet_paints(cx);
        for (key, expected) in [
            ("right", MenuBarMode::Armed(TopMenu::Edit)),
            ("right", MenuBarMode::Armed(TopMenu::View)),
            ("down", MenuBarMode::Open(TopMenu::View)),
        ] {
            let renders = menu_renders(cx);
            keys(cx, key);
            assert_eq!(mode(cx), expected, "after {key}");
            assert!(menu_renders(cx) > renders, "MenuBar renders for {key}");
            assert!(h.sheet_focused(cx), "GPUI focus stays on the sheet");
        }
        assert_eq!(cx.update(|_, cx| menu.read(cx).highlighted()), [Some(0)]);
        assert!(cx.debug_bounds("menu-view-panel").is_some(), "View opened");
        assert_eq!(
            h.sheet_paints(cx),
            after_switch,
            "menu moves: 0 shell paints"
        );

        keys(cx, "enter");
        assert_eq!(mode(cx), MenuBarMode::Closed);
        assert!(h.sheet_focused(cx));
        assert_eq!(
            cx.update(|_, cx| h.shell.read(cx).router().read(cx).target()),
            KeyTarget::Sheet,
            "the key target returns to the sheet"
        );
        // SheetView paints once for the zoom, plus at most one modality paint (UQ15).
        assert_eq!(
            h.sheet_paints(cx) - after_switch,
            1,
            "one paint for the zoom"
        );
        assert!(modality_paints <= modality_switches);

        // Zoom In ran exactly once: once its 150 ms animation (K13) ends, one more Zoom In
        // from its binding takes the same step again.
        assert!(
            cx.update(|_, cx| h.canvas.read(cx).is_animating()),
            "View > Zoom In ran"
        );
        settle(&h, cx);
        let once = zoom(cx);
        assert!(once > zoom_before, "View > Zoom In zoomed in");
        keys(cx, "ctrl-=");
        settle(&h, cx);
        let twice = zoom(cx);
        assert!(
            (twice / once - once / zoom_before).abs() < 1e-9,
            "Zoom In ran once: {zoom_before} -> {once} -> {twice}"
        );
    }

    #[gpui::test]
    fn uinv2_chrome_tab_strip_toggle_and_strip_hover_never_paint_the_sheet(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        // Already in mouse modality: this step credits no switch and must paint nothing.
        assert_eq!(to_mouse(&h, cx), (0, 0));
        let (tab_strip, strip) = cx.update(|_, cx| {
            let workspace = h.workspace.read(cx);
            (
                workspace.tab_strip().unwrap().clone(),
                workspace.instrument_strip().unwrap().clone(),
            )
        });
        let before = h.sheet_paints(cx);

        let mut targets: Vec<String> = [
            "menu-file",
            "menu-help",
            "window-title",
            "toolbar-file.new",
            "toolbar-edit.undo",
            "toolbar-view.zoom_in",
            "toolbar-analysis",
            "toolbar-time-pill",
            "tab-0",
            "tab-new",
        ]
        .map(str::to_owned)
        .to_vec();
        targets.extend(WindowControl::ALL.map(|control| control.selector().to_owned()));
        targets.extend(Panel::ALL.map(|panel| toggle_selector(panel).to_owned()));
        targets.extend(InstrumentKind::ALL.map(item_selector));
        let tab_renders = cx.update(|_, cx| tab_strip.read(cx).render_count());
        let strip_renders = cx.update(|_, cx| strip.read(cx).render_count());
        for target in &targets {
            move_to(cx, target);
            assert!(!keyboard_modality(cx));
            assert_eq!(
                h.sheet_paints(cx),
                before,
                "hover over {target}: 0 sheet paints"
            );
            assert_eq!(to_mouse(&h, cx), (0, 0), "back over the sheet");
        }
        assert!(
            cx.update(|_, cx| tab_strip.read(cx).render_count()) > tab_renders,
            "tab-strip hover re-rendered the tab strip"
        );
        assert!(
            cx.update(|_, cx| strip.read(cx).render_count()) > strip_renders,
            "strip hover re-rendered the strip"
        );
        assert!(h.sheet_focused(cx));
    }

    #[gpui::test]
    fn panel_toggles_redraw_the_strip_and_resize_the_sheet_once(cx: &mut TestAppContext) {
        // A toggle press is a dock change, not a hover: it resizes the sheet, the one shell
        // change that may repaint it, at most once (D7, UINV2, UB3). It moves no focus, and its
        // CommandState flip re-renders neither the toolbar nor the title bar, which do not show
        // it.
        let (h, cx) = open(cx);
        assert_eq!(to_mouse(&h, cx), (0, 0));
        let (tab_strip, toolbar, title_bar) = cx.update(|_, cx| {
            let workspace = h.workspace.read(cx);
            (
                workspace.tab_strip().unwrap().clone(),
                workspace.toolbar().unwrap().clone(),
                workspace.title_bar().unwrap().clone(),
            )
        });
        for panel in Panel::ALL {
            move_to(cx, toggle_selector(panel));
            let before = h.sheet_paints(cx);
            let toolbar_renders = cx.update(|_, cx| toolbar.read(cx).render_count());
            let title_renders = cx.update(|_, cx| title_bar.read(cx).render_count());
            let tab_renders = cx.update(|_, cx| tab_strip.read(cx).render_count());
            click_on(cx, toggle_selector(panel));
            assert!(
                cx.debug_bounds(panel.selector()).is_some(),
                "{panel:?} drawn in the next frame"
            );
            assert!(cx.update(|_, cx| tab_strip.read(cx).is_panel_open(panel)));
            assert!(cx.update(|_, cx| tab_strip.read(cx).render_count()) > tab_renders);
            let paints = h.sheet_paints(cx) - before;
            assert!(
                paints <= 1,
                "{panel:?}: {paints} sheet paints for one dock change"
            );
            assert_eq!(
                cx.update(|_, cx| toolbar.read(cx).render_count()),
                toolbar_renders
            );
            assert_eq!(
                cx.update(|_, cx| title_bar.read(cx).render_count()),
                title_renders
            );
            assert!(h.sheet_focused(cx), "a toggle press moves no focus");
        }
        let state = cx.update(|_, cx| *h.workspace.read(cx).command_state().unwrap().read(cx));
        assert!(state.toolbox && state.spreadsheet && state.results);
    }

    #[gpui::test]
    fn the_modal_layer_opens_and_closes_without_painting_the_sheet(cx: &mut TestAppContext) {
        struct Card;
        impl Render for Card {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("test-dialog")
                    .debug_selector(|| "test-dialog".to_owned())
                    .w(px(320.0))
                    .h(px(160.0))
            }
        }
        let (h, cx) = open(cx);
        let layer = cx.update(|_, cx| h.shell.read(cx).modal_layer().clone());
        let (before, renders) = (
            h.sheet_paints(cx),
            cx.update(|_, cx| layer.read(cx).render_count()),
        );
        cx.update(|_, cx| {
            let card = cx.new(|_| Card);
            layer.update(cx, |layer, cx| layer.open(card.into(), cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("modal-scrim").is_some());
        assert_eq!(
            rect(bounds(cx, "test-dialog")),
            (560.0, 370.0, 320.0, 160.0),
            "the dialog is centred"
        );
        cx.update(|_, cx| layer.update(cx, |layer, cx| assert!(layer.close(cx))));
        cx.run_until_parked();
        assert!(cx.debug_bounds("modal-scrim").is_none());
        assert_eq!(
            h.sheet_paints(cx),
            before,
            "the sheet replays under the modal layer"
        );
        assert_eq!(
            cx.update(|_, cx| layer.read(cx).render_count()) - renders,
            2
        );
    }

    #[gpui::test]
    fn a_strip_press_places_the_instrument_and_esc_cancels_it_on_the_sheet(
        cx: &mut TestAppContext,
    ) {
        // S3.2's placement through the strip and `ToggleInstrument`; Esc reaches
        // `SheetCanvas::cancel` through the router (UQ14).
        let (h, cx) = open(cx);
        let tool = |cx: &mut VisualTestContext| cx.update(|_, cx| h.canvas.read(cx).tool(cx));
        click_on(cx, &item_selector(InstrumentKind::Oscilloscope));
        assert!(
            matches!(tool(cx), Tool::Place(_)),
            "the strip started placement"
        );
        assert!(h.sheet_focused(cx), "focus was already in the sheet");
        keys(cx, "escape");
        assert_eq!(tool(cx), Tool::Select, "Esc cancelled placement");

        // The same action from Window > Instruments or a binding places it too.
        cx.update(|window, cx| {
            window.dispatch_action(
                Box::new(ToggleInstrument {
                    kind: InstrumentKind::Multimeter,
                }),
                cx,
            )
        });
        cx.run_until_parked();
        assert!(matches!(tool(cx), Tool::Place(_)));
    }
}
