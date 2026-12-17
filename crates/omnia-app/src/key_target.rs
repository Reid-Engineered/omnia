//! The `KeyTarget` router (UD3, UQ14).
//!
//! Menus, popovers and instrument frames never take GPUI focus from a pointer, from F10 or
//! Alt+letter, or when they close: `Window::focus` refreshes the window and so repaints every
//! cached view, the sheet included (UG15). Instead the window root (`Shell`) hosts one
//! [`KeyTargetRouter`], which records which overlay receives the navigation keys. The keys are
//! bound once in `Shell` to the `Nav*` actions ([`crate::keymap`]); [`KeyTargetRouter::attach`]
//! registers, on the root element:
//!
//! - a `capture_action` listener for every `Nav*` action. The capture phase runs root first,
//!   before any focused control's `on_action`: while a menu or popover is the key target, the
//!   router hands every `Nav*` key to it and stops propagation so a Tab-focused toolbar button
//!   cannot swallow keys meant for the open menu or popover and GPUI focus never moves; while a
//!   floating instrument frame is the key target, the router intercepts only [`Nav::Cancel`]
//!   (`Esc`) and lets `Tab`/`Shift+Tab` (`UINV12`), `Enter`, and arrows reach focused controls
//!   through GPUI focus. An instrument that opted into SD4 navigation is offered `Esc` here and
//!   the arrows in the bubble phase, after any focused control;
//! - an `on_action` (bubble) listener for every `Nav*` action, which runs only when capture did
//!   not intercept the action and nothing deeper handled it. `NavCancel` calls the sheet's cancel
//!   hook (`SheetCanvas::cancel`) and `NavNext`/`NavPrev` move focus (`UINV12`). Every other key
//!   propagates, so a focused control's own key-down listener (`Enter` on a Tab-focused button)
//!   still sees it.
//!
//! The router is a plain entity, not a view: changing the key target notifies nothing, so it
//! never re-renders the root or the sheet (UINV2). It is registered per window, so widgets that
//! open overlays and the text field, which yields navigation keys while a menu or popover overlay is
//! the key target, find it with [`KeyTargetRouter::for_window`] without being handed it. `Home` and
//! `FirstBoot` reuse the same router outside any `Workspace` (U3.4, U3.5).

use crate::keymap::{NavCancel, NavConfirm, NavDown, NavLeft, NavNext, NavPrev, NavRight, NavUp};
use gpui::{
    Action, AnyWeakEntity, App, AppContext as _, Div, Entity, FocusHandle, Global,
    InteractiveElement as _, WeakEntity, WeakFocusHandle, Window, WindowId,
};
use std::{collections::HashMap, rc::Rc};

/// Identifies one popover that can be the key target (the part picker, the analysis picker).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PopoverId(pub &'static str);

/// Identifies one floating instrument frame that can be the key target (U4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InstrumentId(pub u32);

/// What receives the navigation keys (UQ14). GPUI focus is not part of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyTarget {
    /// No overlay is open; keys follow GPUI focus (the sheet or a Tab-focused control).
    Sheet,
    /// The menu bar, armed by F10 or with a menu open.
    Menu,
    /// An open popover.
    Popover(PopoverId),
    /// A floating instrument frame (U4.1).
    Instrument(InstrumentId),
}

/// A navigation key, as the key target receives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Cancel,
    Next,
    Prev,
}

/// Receives the navigation keys while its overlay is the key target.
pub type NavHandler = Rc<dyn Fn(Nav, &mut Window, &mut App)>;
type InstrumentNavigation = Rc<dyn Fn(Nav, &mut Window, &mut App) -> bool>;
type SheetHook = Rc<dyn Fn(&mut Window, &mut App)>;

struct Layer {
    target: KeyTarget,
    /// The view that opened the overlay. A layer whose owner was dropped without closing is
    /// dead: it is skipped and pruned, so it can never swallow navigation keys.
    owner: AnyWeakEntity,
    handler: NavHandler,
}

impl Layer {
    fn live(&self) -> bool {
        self.owner.upgrade().is_some()
    }
}

/// The `Shell`-hosted router of UD3. Overlays stack: the most recently opened one is the key
/// target, and closing it returns the key target to the one below (finally [`KeyTarget::Sheet`]).
pub struct KeyTargetRouter {
    layers: Vec<Layer>,
    sheet_cancel: Option<SheetHook>,
    sheet_focus: Option<WeakFocusHandle>,
    routed: u64,
    instrument_navigation: HashMap<KeyTarget, InstrumentNavigation>,
}

/// Every window's router, so overlays and text fields find theirs without plumbing.
#[derive(Default)]
struct Routers(HashMap<WindowId, WeakEntity<KeyTargetRouter>>);

impl Global for Routers {}

impl KeyTargetRouter {
    /// Creates this window's router and registers it; the window root then calls
    /// [`Self::attach`] on its element. Installing again replaces the window's router.
    pub fn install(window: &mut Window, cx: &mut App) -> Entity<Self> {
        let router = cx.new(|_| Self {
            layers: Vec::new(),
            sheet_cancel: None,
            sheet_focus: None,
            routed: 0,
            instrument_navigation: HashMap::new(),
        });
        let id = window.window_handle().window_id();
        let routers = cx.default_global::<Routers>();
        routers.0.retain(|_, weak| weak.upgrade().is_some());
        routers.0.insert(id, router.downgrade());
        router
    }

    /// This window's router, if its root installed one.
    pub fn for_window(window: &Window, cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<Routers>()?
            .0
            .get(&window.window_handle().window_id())?
            .upgrade()
    }

    /// Whether a menu or popover overlay is this window's key target.
    /// A focused text field reads this to yield its navigation keys (UD3); floating instrument
    /// frames intercept only [`Nav::Cancel`] and do not take text-field editing keys.
    pub fn overlay_active(window: &Window, cx: &App) -> bool {
        Self::for_window(window, cx).is_some_and(|router| {
            matches!(
                router.read(cx).target(),
                KeyTarget::Menu | KeyTarget::Popover(_)
            )
        })
    }

    /// The current key target: the topmost overlay whose owner is alive, else the sheet.
    pub fn target(&self) -> KeyTarget {
        self.layers
            .iter()
            .rev()
            .find(|layer| layer.live())
            .map_or(KeyTarget::Sheet, |layer| layer.target)
    }

    /// Whether `target` is open (anywhere in the stack) with a live owner.
    pub fn is_open(&self, target: KeyTarget) -> bool {
        self.layers
            .iter()
            .any(|layer| layer.target == target && layer.live())
    }

    /// Drops every layer whose owner no longer exists, then returns the topmost live handler
    /// when it intercepts `nav`. Floating instrument frames intercept only [`Nav::Cancel`]
    /// (`Esc`) so `Tab`/`Shift+Tab` (`UINV12`), `Enter`, and arrows reach focused controls.
    fn top_live_for(&mut self, nav: Nav) -> Option<NavHandler> {
        self.layers.retain(Layer::live);
        let layer = self.layers.last()?;
        if matches!(layer.target, KeyTarget::Instrument(_)) && nav != Nav::Cancel {
            return None;
        }
        Some(layer.handler.clone())
    }

    /// Opt an instrument into navigation without changing focus or Tab traversal (SD4).
    pub fn set_instrument_navigation(&mut self, target: KeyTarget, handler: InstrumentNavigation) {
        self.instrument_navigation.insert(target, handler);
    }

    /// How many `Nav*` actions the router handed to an overlay (tests).
    pub fn routed_count(&self) -> u64 {
        self.routed
    }

    /// Makes `target` the key target, receiving the navigation keys through `handler` for as
    /// long as `owner` (the view that opened it) exists. An overlay that is already open moves
    /// to the top with its new handler.
    pub fn open(
        &mut self,
        target: KeyTarget,
        owner: impl Into<AnyWeakEntity>,
        handler: NavHandler,
    ) {
        debug_assert_ne!(target, KeyTarget::Sheet, "the sheet is the empty stack");
        if target == KeyTarget::Sheet {
            return;
        }
        self.layers.retain(|layer| layer.target != target);
        self.layers.push(Layer {
            target,
            owner: owner.into(),
            handler,
        });
    }

    /// Removes `target`; the key target returns to the overlay below it, or the sheet. Returns
    /// whether it was open.
    pub fn close(&mut self, target: KeyTarget) -> bool {
        let before = self.layers.len();
        self.layers.retain(|layer| layer.target != target);
        self.layers.len() != before
    }

    /// Removes every [`KeyTarget::Instrument`] layer without closing the floating frames
    /// themselves (called when a modal dialog opens or the screen switches to Home, `UD3`,
    /// `UINV12`). Returns whether any instrument layer was removed.
    pub fn close_instruments(&mut self) -> bool {
        let before = self.layers.len();
        self.layers
            .retain(|layer| !matches!(layer.target, KeyTarget::Instrument(_)));
        self.layers.len() != before
    }

    /// The action `NavCancel` runs with the sheet as the key target (`SheetCanvas::cancel`,
    /// T5.2; a no-op until then).
    pub fn set_sheet_cancel(&mut self, hook: impl Fn(&mut Window, &mut App) + 'static) {
        self.sheet_cancel = Some(Rc::new(hook));
    }

    /// Records the active schematic sheet's (or active screen root's) focus handle for this window.
    pub fn set_sheet_focus(&mut self, handle: &FocusHandle) {
        self.sheet_focus = Some(handle.downgrade());
    }

    /// Clears the registered return-focus handle (for windows with no live sheet target).
    pub fn clear_sheet_focus(&mut self) {
        self.sheet_focus = None;
    }

    /// Registers `handle` on the router installed for `window`, if any.
    pub fn set_sheet_focus_for_window(window: &Window, handle: &FocusHandle, cx: &mut App) {
        if let Some(router) = Self::for_window(window, cx) {
            router.update(cx, |this, _| this.set_sheet_focus(handle));
        }
    }

    /// The active schematic sheet's focus handle, if still live.
    pub fn sheet_focus(&self) -> Option<FocusHandle> {
        self.sheet_focus.as_ref().and_then(WeakFocusHandle::upgrade)
    }

    /// Moves GPUI focus back to the registered return target if it is live and not already
    /// focused; returns whether focus actually moved.
    pub fn focus_sheet(window: &mut Window, cx: &mut App) -> bool {
        let Some(handle) =
            Self::for_window(window, cx).and_then(|router| router.read(cx).sheet_focus())
        else {
            return false;
        };
        if !handle.is_focused(window) {
            window.focus(&handle, cx);
            return true;
        }
        false
    }

    /// Registers the router's capture and bubble listeners for every `Nav*` action on the
    /// window root element (`Shell`, or a test root standing in for it).
    pub fn attach(router: &Entity<Self>, root: Div) -> Div {
        let router = router.downgrade();
        let root = route::<NavUp>(root, &router, Nav::Up);
        let root = route::<NavDown>(root, &router, Nav::Down);
        let root = route::<NavLeft>(root, &router, Nav::Left);
        let root = route::<NavRight>(root, &router, Nav::Right);
        let root = route::<NavConfirm>(root, &router, Nav::Confirm);
        let root = route::<NavCancel>(root, &router, Nav::Cancel);
        let root = route::<NavNext>(root, &router, Nav::Next);
        route::<NavPrev>(root, &router, Nav::Prev)
    }
}

fn route<A: Action>(root: Div, router: &WeakEntity<KeyTargetRouter>, nav: Nav) -> Div {
    let capture = router.clone();
    let bubble = router.clone();
    root.capture_action(move |_: &A, window, cx| {
        let Some(router) = capture.upgrade() else {
            return;
        };
        // An opted-in instrument sees `Esc` first, to cancel a gesture in progress (SD4).
        if nav == Nav::Cancel && offer_instrument(&router, nav, window, cx) {
            cx.stop_propagation();
            return;
        }
        // Dead layers (an overlay view dropped without closing) are pruned first, so the next
        // live layer, or the sheet and focus path, receives this very key.
        let handler = router.update(cx, |router, _| {
            let handler = router.top_live_for(nav);
            if handler.is_some() {
                router.routed += 1;
            }
            handler
        });
        if let Some(handler) = handler {
            // The overlay wins over anything focused deeper; GPUI focus does not move.
            cx.stop_propagation();
            handler(nav, window, cx);
        }
    })
    .on_action(move |_: &A, window, cx| match nav {
        Nav::Cancel => {
            let hook = bubble
                .upgrade()
                .and_then(|router| router.read(cx).sheet_cancel.clone());
            if let Some(hook) = hook {
                hook(window, cx);
            }
            cx.propagate();
        }
        // Keyboard traversal is the one key-driven focus move (UINV12, UQ14).
        Nav::Next => window.focus_next(cx),
        Nav::Prev => window.focus_prev(cx),
        // Nothing deeper handled the arrow: an opted-in instrument may take it (SD4).
        Nav::Up | Nav::Down | Nav::Left | Nav::Right => {
            let taken = bubble
                .upgrade()
                .is_some_and(|router| offer_instrument(&router, nav, window, cx));
            if !taken {
                cx.propagate();
            }
        }
        // Let the focused control's key-down listener see the key (Enter on a button).
        Nav::Confirm => cx.propagate(),
    })
}

/// Offers `nav` to the key target's opted-in instrument handler; returns whether it took it.
fn offer_instrument(
    router: &Entity<KeyTargetRouter>,
    nav: Nav,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let handler = {
        let router = router.read(cx);
        router.instrument_navigation.get(&router.target()).cloned()
    };
    handler.is_some_and(|handler| handler(nav, window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{actions::KeyContext, keymap};
    use gpui::{
        Context, FocusHandle, IntoElement, KeyDownEvent, ParentElement as _, Render, Styled as _,
        TestAppContext, div,
    };
    use std::cell::RefCell;

    struct Root {
        router: Entity<KeyTargetRouter>,
        button: FocusHandle,
        sheet: FocusHandle,
        /// What the Tab-focused button's own listeners saw.
        button_log: Rc<RefCell<Vec<&'static str>>>,
        renders: u64,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            let log_confirm = self.button_log.clone();
            let log_down = self.button_log.clone();
            let key_log = self.button_log.clone();
            KeyTargetRouter::attach(
                &self.router,
                div().key_context(KeyContext::Shell.as_str()).size_full(),
            )
            .child(
                div()
                    .key_context(KeyContext::Workspace.as_str())
                    .child(
                        div()
                            .id("button")
                            .track_focus(&self.button)
                            .on_action(move |_: &NavConfirm, _, _| {
                                log_confirm.borrow_mut().push("NavConfirm");
                            })
                            .on_action(move |_: &NavDown, _, _| {
                                log_down.borrow_mut().push("NavDown");
                            })
                            .on_key_down(move |event: &KeyDownEvent, _, _| {
                                if event.keystroke.key == "enter" {
                                    key_log.borrow_mut().push("enter key");
                                }
                            }),
                    )
                    .child(
                        div()
                            .id("sheet")
                            .key_context(KeyContext::Sheet.as_str())
                            .track_focus(&self.sheet),
                    ),
            )
        }
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<Root>, &mut gpui::VisualTestContext) {
        cx.update(|cx| cx.bind_keys(keymap::default_bindings()));
        cx.add_window_view(|window, cx| {
            let router = KeyTargetRouter::install(window, cx);
            Root {
                router,
                button: cx.focus_handle().tab_stop(true),
                sheet: cx.focus_handle().tab_stop(true),
                button_log: Rc::new(RefCell::new(Vec::new())),
                renders: 0,
            }
        })
    }

    /// SD4, UQ14: an instrument that opted into arrows gets only the ones no focused control
    /// handled.
    #[gpui::test]
    fn sd4_instrument_arrows_yield_to_a_focused_control(cx: &mut TestAppContext) {
        let (root, cx) = setup(cx);
        let (router, button, sheet, log) = cx.update(|_, cx| {
            let root = root.read(cx);
            (
                root.router.clone(),
                root.button.clone(),
                root.sheet.clone(),
                root.button_log.clone(),
            )
        });
        let received = Rc::new(RefCell::new(Vec::new()));
        let sink = received.clone();
        let target = KeyTarget::Instrument(InstrumentId(0));
        let owner = router.downgrade();
        cx.update(|window, cx| {
            router.update(cx, |router, _| {
                router.open(target, owner, Rc::new(|_, _, _| {}));
                router.set_instrument_navigation(
                    target,
                    Rc::new(move |nav, _, _| {
                        sink.borrow_mut().push(nav);
                        true
                    }),
                );
            });
            window.focus(&button, cx);
        });
        cx.run_until_parked();

        cx.simulate_keystrokes("down");
        assert_eq!(*log.borrow(), ["NavDown"], "the focused control keeps Down");
        assert!(!received.borrow().contains(&Nav::Down));

        cx.update(|window, cx| window.focus(&sheet, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        assert_eq!(*log.borrow(), ["NavDown"]);
        assert!(received.borrow().contains(&Nav::Down));
    }

    #[gpui::test]
    fn overlays_stack_and_return_the_key_target(cx: &mut TestAppContext) {
        let (root, cx) = setup(cx);
        let router = cx.update(|_, cx| root.read(cx).router.clone());
        let noop: NavHandler = Rc::new(|_, _, _| {});
        let picker = KeyTarget::Popover(PopoverId("picker"));
        let owner = router.downgrade();
        cx.update(|window, cx| {
            assert_eq!(
                KeyTargetRouter::for_window(window, cx).as_ref(),
                Some(&router)
            );
            assert!(!KeyTargetRouter::overlay_active(window, cx));
            router.update(cx, |r, _| {
                assert_eq!(r.target(), KeyTarget::Sheet);
                r.open(picker, owner.clone(), noop.clone());
                r.open(KeyTarget::Menu, owner.clone(), noop.clone());
                assert_eq!(r.target(), KeyTarget::Menu);
                // Esc on the menu returns the key target to where it was: the popover.
                assert!(r.close(KeyTarget::Menu));
                assert_eq!(r.target(), picker);
                assert!(!r.close(KeyTarget::Menu));
                // Reopening moves to the top without duplicating.
                r.open(KeyTarget::Menu, owner.clone(), noop.clone());
                r.open(picker, owner.clone(), noop.clone());
                assert_eq!(r.target(), picker);
                assert!(r.close(picker));
                assert_eq!(r.target(), KeyTarget::Menu);
            });
            assert!(KeyTargetRouter::overlay_active(window, cx));
            router.update(cx, |r, _| r.close(KeyTarget::Menu));
            assert!(!KeyTargetRouter::overlay_active(window, cx));
        });
    }

    #[gpui::test]
    fn capture_routes_nav_to_the_overlay_before_a_focused_control(cx: &mut TestAppContext) {
        let (root, cx) = setup(cx);
        let (router, button, log) = cx.update(|_, cx| {
            let root = root.read(cx);
            (
                root.router.clone(),
                root.button.clone(),
                root.button_log.clone(),
            )
        });
        cx.update(|window, cx| window.focus(&button, cx));
        cx.run_until_parked();

        // Key target `Sheet`: the focused button's `on_action` handles Enter.
        cx.simulate_keystrokes("enter");
        assert_eq!(*log.borrow(), ["NavConfirm"]);

        // An open overlay wins: the router hands it Enter, the button sees nothing.
        let received = Rc::new(RefCell::new(Vec::new()));
        let sink = received.clone();
        let owner = router.downgrade();
        cx.update(|_, cx| {
            router.update(cx, |r, _| {
                r.open(
                    KeyTarget::Menu,
                    owner,
                    Rc::new(move |nav, _, _| sink.borrow_mut().push(nav)),
                )
            })
        });
        let renders = cx.update(|_, cx| root.read(cx).renders);
        cx.simulate_keystrokes("enter escape up down left right tab shift-tab");
        assert_eq!(
            *received.borrow(),
            [
                Nav::Confirm,
                Nav::Cancel,
                Nav::Up,
                Nav::Down,
                Nav::Left,
                Nav::Right,
                Nav::Next,
                Nav::Prev
            ]
        );
        assert_eq!(*log.borrow(), ["NavConfirm"], "the button saw nothing");
        cx.update(|window, cx| {
            assert!(button.is_focused(window), "GPUI focus never moved");
            assert_eq!(router.read(cx).routed_count(), 8);
            assert_eq!(root.read(cx).renders, renders, "routing renders nothing");
        });
    }

    #[gpui::test]
    fn sheet_target_cancels_the_sheet_and_lets_keys_reach_focus(cx: &mut TestAppContext) {
        let (root, cx) = setup(cx);
        let (router, sheet) = cx.update(|_, cx| {
            let root = root.read(cx);
            (root.router.clone(), root.sheet.clone())
        });
        let cancels = Rc::new(RefCell::new(0));
        let counter = cancels.clone();
        cx.update(|window, cx| {
            router.update(cx, |r, _| {
                r.set_sheet_cancel(move |_, _| *counter.borrow_mut() += 1)
            });
            window.focus(&sheet, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape escape");
        assert_eq!(*cancels.borrow(), 2, "Esc reaches SheetCanvas::cancel");

        // Tab and Shift+Tab move GPUI focus with the sheet the key target (UINV12).
        cx.simulate_keystrokes("tab");
        cx.update(|window, _| assert!(!sheet.is_focused(window)));
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, _| assert!(sheet.is_focused(window)));
    }

    #[gpui::test]
    fn enter_reaches_a_focused_key_down_listener_with_the_sheet_target(cx: &mut TestAppContext) {
        // A focused control with no `NavConfirm` handler still gets its Enter key-down (the
        // keyboard activation of a Tab-focused chrome button).
        struct Plain {
            router: Entity<KeyTargetRouter>,
            focus: FocusHandle,
            keys: Rc<RefCell<u32>>,
        }
        impl Render for Plain {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let keys = self.keys.clone();
                KeyTargetRouter::attach(&self.router, div().key_context("Shell")).child(
                    div().track_focus(&self.focus).on_key_down(
                        move |event: &KeyDownEvent, _, _| {
                            if event.keystroke.key == "enter" {
                                *keys.borrow_mut() += 1;
                            }
                        },
                    ),
                )
            }
        }
        cx.update(|cx| cx.bind_keys(keymap::default_bindings()));
        let (view, cx) = cx.add_window_view(|window, cx| Plain {
            router: KeyTargetRouter::install(window, cx),
            focus: cx.focus_handle(),
            keys: Rc::new(RefCell::new(0)),
        });
        cx.update(|window, cx| {
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("enter");
        assert_eq!(*cx.update(|_, cx| view.read(cx).keys.clone()).borrow(), 1);
    }

    #[gpui::test]
    fn a_dropped_overlay_never_swallows_navigation(cx: &mut TestAppContext) {
        // Review of pull request 190: an overlay view dropped without calling its close method must not
        // leave a dead layer that keeps swallowing Esc, Tab and the other `Nav*` keys. The
        // next live layer, then the sheet and focus path, receive the same key.
        let (root, cx) = setup(cx);
        let (router, sheet) = cx.update(|_, cx| {
            let root = root.read(cx);
            (root.router.clone(), root.sheet.clone())
        });
        let cancels = Rc::new(RefCell::new(0));
        let counter = cancels.clone();
        cx.update(|window, cx| {
            router.update(cx, |r, _| {
                r.set_sheet_cancel(move |_, _| *counter.borrow_mut() += 1)
            });
            window.focus(&sheet, cx);
        });
        cx.run_until_parked();

        let popover = KeyTarget::Popover(PopoverId("popover"));
        let popover_owner = cx.update(|_, cx| cx.new(|_| ()));
        let menu_owner = cx.update(|_, cx| cx.new(|_| ()));
        let popover_keys = Rc::new(RefCell::new(Vec::new()));
        let menu_keys = Rc::new(RefCell::new(Vec::new()));
        let (popover_sink, menu_sink) = (popover_keys.clone(), menu_keys.clone());
        cx.update(|_, cx| {
            let (popover_weak, menu_weak) = (popover_owner.downgrade(), menu_owner.downgrade());
            router.update(cx, |r, _| {
                r.open(
                    popover,
                    popover_weak,
                    Rc::new(move |nav, _, _| popover_sink.borrow_mut().push(nav)),
                );
                r.open(
                    KeyTarget::Menu,
                    menu_weak,
                    Rc::new(move |nav, _, _| menu_sink.borrow_mut().push(nav)),
                );
            })
        });
        cx.simulate_keystrokes("down");
        assert_eq!(*menu_keys.borrow(), [Nav::Down]);

        // Drop the menu's view without closing it: the popover below gets the next key.
        drop(menu_owner);
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(router.read(cx).target(), popover);
            assert!(KeyTargetRouter::overlay_active(window, cx));
        });
        cx.simulate_keystrokes("escape tab");
        assert_eq!(
            *menu_keys.borrow(),
            [Nav::Down],
            "the dead menu got nothing"
        );
        assert_eq!(*popover_keys.borrow(), [Nav::Cancel, Nav::Next]);

        // Drop the popover's view too: Esc reaches the sheet and Tab moves focus again.
        drop(popover_owner);
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(router.read(cx).target(), KeyTarget::Sheet);
            assert!(!KeyTargetRouter::overlay_active(window, cx));
        });
        cx.simulate_keystrokes("escape");
        assert_eq!(*cancels.borrow(), 1, "Esc reached SheetCanvas::cancel");
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| {
            assert!(!sheet.is_focused(window), "Tab moved focus");
            assert!(!router.read(cx).is_open(KeyTarget::Menu));
            assert!(!router.read(cx).is_open(popover));
        });
        assert_eq!(popover_keys.borrow().len(), 2);
    }

    #[gpui::test]
    fn instrument_target_intercepts_only_cancel_and_focus_sheet_reports_move(
        cx: &mut TestAppContext,
    ) {
        let (root, cx) = setup(cx);
        let (router, button, sheet, log) = cx.update(|_, cx| {
            let root = root.read(cx);
            (
                root.router.clone(),
                root.button.clone(),
                root.sheet.clone(),
                root.button_log.clone(),
            )
        });
        let received = Rc::new(RefCell::new(Vec::new()));
        let sink = received.clone();
        let owner = router.downgrade();
        cx.update(|window, cx| {
            router.update(cx, |r, _| {
                r.set_sheet_focus(&sheet);
                r.open(
                    KeyTarget::Instrument(InstrumentId(0)),
                    owner.clone(),
                    Rc::new(move |nav, _, _| sink.borrow_mut().push(nav)),
                );
            });
            assert!(!KeyTargetRouter::overlay_active(window, cx));
            window.focus(&button, cx);
        });
        cx.run_until_parked();

        // Enter, Down, Tab, Shift+Tab bypass KeyTarget::Instrument and reach focused controls.
        cx.simulate_keystrokes("enter down tab shift-tab");
        assert!(
            received.borrow().is_empty(),
            "Instrument target must only intercept Nav::Cancel"
        );
        assert_eq!(*log.borrow(), ["NavConfirm", "NavDown"]);

        // Esc goes to the instrument handler only, and focus_sheet returns bool accurately.
        cx.simulate_keystrokes("escape");
        assert_eq!(*received.borrow(), [Nav::Cancel]);
        cx.update(|window, cx| {
            assert!(KeyTargetRouter::focus_sheet(window, cx));
            assert!(sheet.is_focused(window));
            assert!(!KeyTargetRouter::focus_sheet(window, cx));

            // Re-open an instrument target and verify close_instruments clears it cleanly.
            router.update(cx, |r, _| {
                r.open(
                    KeyTarget::Instrument(InstrumentId(1)),
                    owner,
                    Rc::new(|_, _, _| {}),
                );
            });
            assert_eq!(
                router.read(cx).target(),
                KeyTarget::Instrument(InstrumentId(1))
            );
            assert!(router.update(cx, |r, _| r.close_instruments()));
            assert_eq!(router.read(cx).target(), KeyTarget::Sheet);
            assert!(!router.update(cx, |r, _| r.close_instruments()));

            router.update(cx, |r, _| r.clear_sheet_focus());
            window.focus(&button, cx);
            assert!(!KeyTargetRouter::focus_sheet(window, cx));
        });
    }
    #[gpui::test]
    fn u6_5_real_escape_after_instrument_click_keeps_sheet_cached(cx: &mut TestAppContext) {
        use crate::{
            actions::InstrumentKind,
            shell::test_support::{bounds, open},
        };
        use gpui::{Modifiers, MouseButton};
        let (host, cx) = open(cx);
        let (layer, overlay) = cx.update(|_, cx| {
            (
                host.workspace.read(cx).instrument_layer().unwrap().clone(),
                host.canvas.read(cx).overlay().unwrap(),
            )
        });
        cx.update(|window, cx| {
            layer.update(cx, |layer, cx| {
                layer.open(InstrumentKind::Multimeter, window, cx)
            })
        });
        cx.run_until_parked();
        let counts = cx.update(|_, cx| {
            (
                overlay.read(cx).sheet_paint_count(cx),
                overlay.read(cx).overlay_paint_count(),
            )
        });
        for _ in 0..3 {
            let at = bounds(cx, "instrument-frame-multimeter-header").center();
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();

            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            cx.update(|window, cx| {
                assert_eq!(
                    KeyTargetRouter::for_window(window, cx)
                        .unwrap()
                        .read(cx)
                        .target(),
                    KeyTarget::Sheet
                );
                assert!(host.canvas.read(cx).focus_handle().is_focused(window));
                assert_eq!(
                    overlay.read(cx).sheet_paint_count(cx),
                    counts.0,
                    "U6.5: real pointer/keyboard switches must replay SheetView"
                );
                // OverlayView's interactive div reads modality for its hover
                // bookkeeping; it may redraw. The independent static sheet above
                // must keep replaying, even on the first native keyboard event.
            });
        }
    }
}
