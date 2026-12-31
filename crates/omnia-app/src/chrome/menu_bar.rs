//! The drawn menu bar (UD2, UD3, UK2, UQ11, UQ14).
//!
//! There is no native menu bar on Windows or Linux at the pinned GPUI (UG1) and no native popup
//! on Windows (UG2), so `MenuBar` draws the nine top-level menus and opens each as an anchored
//! popover in a `deferred` layer under its label, inside this cached view (US2: popovers stay in
//! `MenuBar`, not `ModalLayer`). Every item comes from the action registry
//! ([`crate::actions::menu_actions`]); Place > Part mirrors the part picker through
//! [`part_menu`] and [`in_use_entries`]. Enabled and checked states are read from
//! [`CommandState`] while a menu is open; a disabled item is drawn muted, skipped by the arrow
//! keys, and does nothing (UINV5). Shortcut text is the action's last binding in the current
//! context ([`Window::bindings_for_action`]) formatted with `Keystroke::unparse` (UQ11).
//!
//! The menu bar never takes GPUI focus (UQ14). F10 ([`FocusMenuBar`]) and Alt+letter
//! ([`OpenMenu`]) make it the window's key target through the `Shell` root's
//! [`KeyTargetRouter`]; the arrows, Enter, Esc, Tab and Shift+Tab then reach it as `Nav*`
//! actions, whichever control holds focus. There is no bare-Alt activation (WK3). Opening,
//! moving and hovering notify `MenuBar` only. A press outside the open menu closes it; one that
//! lands below the bar is consumed, so the sheet never takes focus from it.

use crate::actions::{
    ActionSpec, CommandState, FocusMenuBar, MenuPlace, PlacePart, TopMenu, menu_actions,
    place_part_enabled,
};
use crate::key_target::{KeyTarget, KeyTargetRouter, Nav};
use crate::keymap::{self, NavCancel, NavConfirm, NavDown, NavLeft, NavRight, OpenMenu};
use crate::parts::picker::{in_use_entries, part_menu};
use crate::theme::{self, ThemeObserver};
use crate::widgets::{
    Icon, Popover,
    button::no_pointer_focus,
    popover::{POPOVER_WINDOW_MARGIN, keep_in_view, scrolled_out},
};
use gpui::{
    Bounds, Context, Div, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent, MouseButton,
    OperatingSystem, Pixels, Render, Role, ScrollHandle, SharedString, Subscription, Toggled,
    WeakEntity, Window, canvas, div, point, prelude::*, px, relative,
};
use omnia_doc::{Doc, SymbolId};
use omnia_symbols::SymbolLibrary;
use std::{cell::RefCell, rc::Rc, sync::Arc};

/// Horizontal padding of a menu label's hit box: labels are their width plus 20 apart (UK2).
pub const MENU_LABEL_PADDING: f32 = 10.0;
/// Menu label text size (UK2: Inter 13).
pub const MENU_LABEL_TEXT_SIZE: f32 = 13.0;
/// Height of one menu row (chosen).
pub const MENU_ROW_HEIGHT: f32 = 26.0;
/// Minimum width of a menu panel (chosen).
pub const MENU_PANEL_MIN_WIDTH: f32 = 220.0;
/// `deferred` priority of the top-level panel; each submenu level draws one above.
pub const MENU_PANEL_PRIORITY: usize = 2;
/// Padding inside a menu panel.
const MENU_PANEL_PADDING: f32 = 4.0;
/// Top-level menus shown on the Home screen (`UK2`, `UD2`, `UD15`): editor-only menus are omitted.
pub const HOME_MENUS: &[TopMenu] = &[TopMenu::File, TopMenu::Help];

/// One entry of a drawn menu, built from the registry when the menu opens.
#[derive(Clone)]
pub enum MenuEntry {
    /// A registry action; label, binding and enabled state come from its [`ActionSpec`].
    Action(&'static ActionSpec),
    /// Place > Part: a symbol row that dispatches [`PlacePart`] (U4.2's list).
    Part {
        symbol: SymbolId,
        /// The catalog part to place, or `None` for the symbol's default.
        source: Option<Arc<str>>,
        label: SharedString,
    },
    /// A submenu; disabled when it has no rows (UD2: empty categories are disabled).
    Submenu {
        id: SharedString,
        label: SharedString,
        entries: Vec<MenuEntry>,
    },
    /// A rule between registry groups.
    Separator,
}

impl MenuEntry {
    /// Whether the entry can be highlighted and activated in `state` (UD2, UINV5).
    pub fn enabled(&self, state: &CommandState) -> bool {
        match self {
            Self::Action(spec) => (spec.enabled)(state),
            Self::Part { .. } => place_part_enabled(state),
            Self::Submenu { entries, .. } => entries.iter().any(|e| !matches!(e, Self::Separator)),
            Self::Separator => false,
        }
    }

    /// The entry's label (empty for a separator).
    pub fn label(&self) -> SharedString {
        match self {
            Self::Action(spec) => spec.label.into(),
            Self::Part { label, .. } | Self::Submenu { label, .. } => label.clone(),
            Self::Separator => SharedString::default(),
        }
    }

    /// The debug selector and element id of the entry's row.
    pub fn row_id(&self) -> String {
        match self {
            Self::Action(spec) => format!("menu-item-{}", spec.id),
            // Catalog parts can share a symbol, so a row that names its part is known by the part.
            Self::Part {
                source: Some(source),
                ..
            } => format!("menu-part-{source}"),
            Self::Part { symbol, .. } => format!("menu-part-{}", symbol.0),
            Self::Submenu { id, .. } => format!("menu-sub-{id}"),
            Self::Separator => String::new(),
        }
    }
}

/// The entries of `menu`, built from the registry (UD2, UD3) and, for Place, the part library
/// and the document's parts (U4.2).
pub fn menu_entries(
    menu: TopMenu,
    library: &SymbolLibrary,
    in_use: &[crate::parts::picker::InUseEntry],
) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    if menu == TopMenu::Place {
        let mut part = Vec::new();
        for group in part_menu(library) {
            part.push(MenuEntry::Submenu {
                id: format!("part-{}", group.category.id).into(),
                label: group.category.label.into(),
                entries: group
                    .entries
                    .iter()
                    .map(|entry| MenuEntry::Part {
                        symbol: entry.symbol,
                        source: None,
                        label: entry.label.into(),
                    })
                    .collect(),
            });
        }
        part.push(MenuEntry::Separator);
        part.push(MenuEntry::Submenu {
            id: "part-in-use".into(),
            label: "In use".into(),
            entries: in_use
                .iter()
                .map(|entry| MenuEntry::Part {
                    symbol: entry.symbol,
                    source: entry.source.clone(),
                    label: format!("{} \u{b7} {}", entry.label, entry.count).into(),
                })
                .collect(),
        });
        entries.push(MenuEntry::Submenu {
            id: "part".into(),
            label: "Part".into(),
            entries: part,
        });
        entries.push(MenuEntry::Separator);
    }
    let mut last_group = None;
    for spec in menu_actions(menu) {
        let group = match spec.menu {
            MenuPlace::At { group, .. } | MenuPlace::Submenu { group, .. } => group,
            MenuPlace::None => continue,
        };
        if last_group.is_some_and(|last| last != group) {
            entries.push(MenuEntry::Separator);
        }
        last_group = Some(group);
        match spec.menu {
            MenuPlace::Submenu { submenu, .. } => {
                let id: SharedString = submenu.to_lowercase().into();
                let existing = entries.iter_mut().find_map(|entry| match entry {
                    MenuEntry::Submenu {
                        id: entry_id,
                        entries,
                        ..
                    } if *entry_id == id => Some(entries),
                    _ => None,
                });
                match existing {
                    Some(children) => children.push(MenuEntry::Action(spec)),
                    None => entries.push(MenuEntry::Submenu {
                        id,
                        label: submenu.into(),
                        entries: vec![MenuEntry::Action(spec)],
                    }),
                }
            }
            _ => {
                entries.push(MenuEntry::Action(spec));
                // File > Open Recent ▸ follows Open; it lists nothing until U2.6.
                if spec.id == "file.open" {
                    entries.push(MenuEntry::Submenu {
                        id: "open-recent".into(),
                        label: "Open Recent".into(),
                        entries: Vec::new(),
                    });
                }
            }
        }
    }
    entries
}

/// The entries at `path` below `root` (each index selects a submenu), or `None`.
fn entries_at<'a>(root: &'a [MenuEntry], path: &[usize]) -> Option<&'a [MenuEntry]> {
    let mut entries = root;
    for &index in path {
        match entries.get(index)? {
            MenuEntry::Submenu { entries: next, .. } => entries = next,
            _ => return None,
        }
    }
    Some(entries)
}

/// The next enabled row from `current` in `entries`, wrapping; `None` if none is enabled.
fn step(
    entries: &[MenuEntry],
    current: Option<usize>,
    forward: bool,
    state: &CommandState,
) -> Option<usize> {
    let len = entries.len();
    if len == 0 {
        return None;
    }
    let start = match (current, forward) {
        (Some(row), true) => row + 1,
        (Some(row), false) => row + len - 1,
        (None, true) => 0,
        (None, false) => len - 1,
    };
    (0..len)
        .map(|offset| {
            if forward {
                (start + offset) % len
            } else {
                (start + len - offset) % len
            }
        })
        .find(|&row| entries[row].enabled(state))
}

/// The open menu: which top-level menu, its entries, and the highlighted row at each open
/// level (`levels[k]` is the row in the submenu opened from `levels[k - 1]`).
struct OpenState {
    menu: usize,
    entries: Rc<Vec<MenuEntry>>,
    levels: Vec<Option<usize>>,
}

/// Which keys and labels are live: armed by F10 (a label highlighted, no panel), or open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuBarMode {
    Closed,
    Armed(TopMenu),
    Open(TopMenu),
}

/// The menu bar view (UD2). Embed with `.cached(..)` (UD4); `TitleBar` does.
pub struct MenuBar {
    state: Entity<CommandState>,
    library: Arc<SymbolLibrary>,
    menus: &'static [TopMenu],
    in_use: Vec<crate::parts::picker::InUseEntry>,
    armed: Option<usize>,
    open: Option<OpenState>,
    /// Opened by keyboard: access letters are underlined (UD2).
    keyboard: bool,
    focus: FocusHandle,
    router: Option<WeakEntity<KeyTargetRouter>>,
    /// The labels row's bounds and each open panel's, recorded at prepaint, for click-outside.
    bar_bounds: Rc<RefCell<Bounds<Pixels>>>,
    panel_bounds: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    /// The open part list's scroll position; a list taller than the window scrolls.
    part_scroll: ScrollHandle,
    /// The keyboard moved the highlight last, so the part list keeps it in view as the window
    /// changes size. The pointer and the wheel let go of it.
    part_follows: bool,
    /// A key moved to, or asked for, a row outside the list's view. Enter chooses nothing until
    /// the next frame shows it.
    part_revealing: bool,
    activations: u64,
    renders: u64,
    _state_subscription: Subscription,
    theme_observer: ThemeObserver,
}

impl MenuBar {
    /// Creates the menu bar over the per-window `state` and the part `library`.
    pub fn new(
        state: Entity<CommandState>,
        library: Arc<SymbolLibrary>,
        cx: &mut Context<Self>,
    ) -> Self {
        // Enabled and checked states are drawn only in an open panel.
        let subscription = cx.observe(&state, |this, _, cx| {
            if this.open.is_some() {
                cx.notify();
            }
        });
        Self {
            theme_observer: ThemeObserver::default(),
            state,
            library,
            menus: &TopMenu::ALL,
            in_use: Vec::new(),
            armed: None,
            open: None,
            keyboard: false,
            focus: cx
                .focus_handle()
                .tab_index(super::tab_order::MENU_BAR)
                .tab_stop(true),
            router: None,
            bar_bounds: Rc::new(RefCell::new(Bounds::default())),
            panel_bounds: Rc::new(RefCell::new(Vec::new())),
            part_scroll: ScrollHandle::new(),
            part_follows: false,
            part_revealing: false,
            activations: 0,
            renders: 0,
            _state_subscription: subscription,
        }
    }

    /// Restricts this bar to `menus` (e.g. [`HOME_MENUS`] on Home).
    pub fn with_menus(mut self, menus: &'static [TopMenu]) -> Self {
        assert!(!menus.is_empty(), "MenuBar requires at least one top menu");
        self.menus = menus;
        self
    }

    /// Top-level menus shown by this bar.
    pub fn menus(&self) -> &'static [TopMenu] {
        self.menus
    }

    /// Shared bounds of the rendered top-level menu labels (`menu-bar-labels`), recorded at
    /// prepaint so `TitleBar` can keep the window title clear of the menus at narrow widths.
    pub(crate) fn labels_bounds(&self) -> Rc<RefCell<Bounds<Pixels>>> {
        self.bar_bounds.clone()
    }

    /// Focus handle at the `MENU_BAR` tab stop (`UINV12`).
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Registers the `Shell` root's handlers for F10 ([`FocusMenuBar`]) and Alt+letter
    /// ([`OpenMenu`]). They run from any focused control, since `Shell` is on every focus
    /// path, and move no focus.
    pub fn attach_actions(menu_bar: &Entity<Self>, root: Div) -> Div {
        let f10 = menu_bar.downgrade();
        let alt = menu_bar.downgrade();
        root.on_action(move |_: &FocusMenuBar, window, cx| {
            let _ = f10.update(cx, |bar, cx| bar.focus_menu_bar(window, cx));
        })
        .on_action(move |action: &OpenMenu, window, cx| {
            let _ = alt.update(cx, |bar, cx| bar.open_by_keyboard(action.menu, window, cx));
        })
    }

    /// Whether the bar is closed, armed or open, and on which menu.
    pub fn mode(&self) -> MenuBarMode {
        match (&self.open, self.armed) {
            (Some(open), _) => MenuBarMode::Open(self.menus[open.menu]),
            (None, Some(index)) => MenuBarMode::Armed(self.menus[index]),
            (None, None) => MenuBarMode::Closed,
        }
    }

    /// The highlighted row at each open level.
    pub fn highlighted(&self) -> Vec<Option<usize>> {
        self.open
            .as_ref()
            .map(|open| open.levels.clone())
            .unwrap_or_default()
    }

    /// How many items this bar has activated (tests).
    pub fn activation_count(&self) -> u64 {
        self.activations
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Recomputes Place > Part > In use from the active document; notifies only while the
    /// Place menu is open and the list changed.
    pub fn follow_document(&mut self, doc: &Doc, cx: &mut Context<Self>) {
        let entries = in_use_entries(doc, &self.library);
        if entries != self.in_use {
            self.in_use = entries;
            if let Some(open) = &mut self.open
                && self.menus[open.menu] == TopMenu::Place
            {
                open.entries = Rc::new(menu_entries(TopMenu::Place, &self.library, &self.in_use));
                open.levels.truncate(1);
                open.levels[0] = None;
                self.part_scroll = ScrollHandle::new();
                cx.notify();
            }
        }
    }

    fn take_key_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.router.is_some() {
            return;
        }
        if let Some(router) = KeyTargetRouter::for_window(window, cx) {
            let bar = cx.weak_entity();
            router.update(cx, |router, _| {
                router.open(
                    KeyTarget::Menu,
                    bar.clone(),
                    Rc::new(move |nav, window, cx| {
                        let _ = bar.update(cx, |bar, cx| bar.nav(nav, window, cx));
                    }),
                )
            });
            self.router = Some(router.downgrade());
        }
    }

    /// Closes everything and returns the key target to where it was.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        let changed = self.open.is_some() || self.armed.is_some();
        self.open = None;
        self.armed = None;
        self.keyboard = false;
        self.panel_bounds.borrow_mut().clear();
        if let Some(router) = self.router.take().and_then(|router| router.upgrade()) {
            router.update(cx, |router, _| router.close(KeyTarget::Menu));
        }
        if changed {
            cx.notify();
        }
    }

    fn open_menu(&mut self, index: usize, first: Option<bool>, cx: &mut Context<Self>) {
        let entries = Rc::new(menu_entries(self.menus[index], &self.library, &self.in_use));
        let state = *self.state.read(cx);
        let highlight = first.and_then(|forward| step(&entries, None, forward, &state));
        self.armed = None;
        self.open = Some(OpenState {
            menu: index,
            entries,
            levels: vec![highlight],
        });
        self.part_scroll = ScrollHandle::new();
        self.panel_bounds.borrow_mut().clear();
        cx.notify();
    }

    fn arm_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.take_key_target(window, cx);
        self.keyboard = true;
        self.armed = Some(index);
        cx.notify();
    }

    /// F10: arms the bar on the first menu without opening it or moving focus; F10 again
    /// closes it (UD2, UQ14).
    pub fn focus_menu_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_some() || self.armed.is_some() {
            self.close(cx);
            return;
        }
        self.arm_menu(0, window, cx);
    }

    /// Alt+letter: opens `menu` with its first enabled item highlighted (UD2).
    /// Ignored when `menu` is not present in this bar (for example editor-only menus on Home).
    pub fn open_by_keyboard(&mut self, menu: TopMenu, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.menus.iter().position(|m| *m == menu) else {
            return;
        };
        self.take_key_target(window, cx);
        self.keyboard = true;
        self.open_menu(index, Some(true), cx);
    }

    /// A press on label `index`: opens it, or closes it if it is the open one.
    fn press_label(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|open| open.menu == index) {
            self.close(cx);
            return;
        }
        self.take_key_target(window, cx);
        self.keyboard = false;
        self.open_menu(index, None, cx);
    }

    /// Hovering label `index` while a menu is open switches to it (UTC-menu-mouse).
    fn hover_label(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|open| open.menu != index) {
            let keyboard = self.keyboard;
            self.open_menu(index, keyboard.then_some(true), cx);
        }
    }

    /// Hovering row `row` at `level` highlights it and opens it if it is a submenu.
    fn hover_row(&mut self, level: usize, row: usize, cx: &mut Context<Self>) {
        let state = *self.state.read(cx);
        let Some(open) = &mut self.open else {
            return;
        };
        // A callback from a stale submenu frame can name a level that has since closed.
        if level >= open.levels.len() {
            return;
        }
        let path: Vec<usize> = open.levels[..level]
            .iter()
            .map(|row| row.unwrap_or(usize::MAX))
            .collect();
        let Some(entries) = entries_at(&open.entries, &path) else {
            return;
        };
        let Some(entry) = entries.get(row) else {
            return;
        };
        let enabled = entry.enabled(&state);
        let mut levels = open.levels[..=level].to_vec();
        levels[level] = enabled.then_some(row);
        if enabled && matches!(entry, MenuEntry::Submenu { .. }) {
            levels.push(None);
        }
        if levels != open.levels {
            // Another row of the same list keeps its scroll position; another list starts at its top.
            if levels.len() != open.levels.len() || levels[..level] != open.levels[..level] {
                self.part_scroll = ScrollHandle::new();
            }
            open.levels = levels;
            self.part_follows = false;
            cx.notify();
        }
    }

    /// Activates the highlighted row at the deepest level: opens a submenu, or runs an
    /// enabled action and closes the menu (UINV5: `enabled` is re-checked first).
    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = *self.state.read(cx);
        let Some(open) = &mut self.open else {
            return;
        };
        let depth = open.levels.len() - 1;
        let Some(row) = open.levels[depth] else {
            return;
        };
        let path: Vec<usize> = open.levels[..depth].iter().flatten().copied().collect();
        let Some(entry) = entries_at(&open.entries, &path).and_then(|entries| entries.get(row))
        else {
            return;
        };
        if !entry.enabled(&state) {
            return;
        }
        let action: Box<dyn gpui::Action> = match entry {
            MenuEntry::Submenu { entries, .. } => {
                let first = step(entries, None, true, &state);
                open.levels.push(first);
                self.part_scroll = ScrollHandle::new();
                cx.notify();
                return;
            }
            MenuEntry::Action(spec) => (spec.build)(),
            MenuEntry::Part { symbol, source, .. } => Box::new(PlacePart {
                symbol: *symbol,
                source: source.clone(),
            }),
            MenuEntry::Separator => return,
        };
        self.activations += 1;
        self.close(cx);
        window.dispatch_action(action, cx);
    }

    /// Brings the highlighted part row into view, and holds Enter until the next frame shows it.
    fn reveal_part(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.part_follows = true;
        self.part_revealing = true;
        cx.on_next_frame(window, |this, _, _| this.part_revealing = false);
        cx.notify();
    }

    /// A navigation key while the menu bar is the key target (UD2, UD3, UQ14).
    fn nav(&mut self, nav: Nav, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.menus.len();
        if let Some(armed) = self.armed {
            match nav {
                Nav::Left | Nav::Prev => self.armed = Some((armed + count - 1) % count),
                Nav::Right | Nav::Next => self.armed = Some((armed + 1) % count),
                Nav::Down | Nav::Confirm => self.open_menu(armed, Some(true), cx),
                Nav::Up => self.open_menu(armed, Some(false), cx),
                Nav::Cancel => return self.close(cx),
            }
            cx.notify();
            return;
        }
        let state = *self.state.read(cx);
        let Some(open) = &mut self.open else {
            return;
        };
        let depth = open.levels.len() - 1;
        let path: Vec<usize> = open.levels[..depth].iter().flatten().copied().collect();
        let entries = open.entries.clone();
        let Some(level_entries) = entries_at(&entries, &path) else {
            return;
        };
        match nav {
            Nav::Up | Nav::Down | Nav::Next | Nav::Prev => {
                let forward = matches!(nav, Nav::Down | Nav::Next);
                open.levels[depth] = step(level_entries, open.levels[depth], forward, &state);
                self.part_follows = true;
                if open.levels[depth].is_some_and(|row| scrolled_out(&self.part_scroll, row)) {
                    self.reveal_part(window, cx);
                }
                cx.notify();
            }
            Nav::Right => {
                let submenu = open.levels[depth]
                    .and_then(|row| level_entries.get(row))
                    .filter(|entry| entry.enabled(&state));
                if let Some(MenuEntry::Submenu { entries, .. }) = submenu {
                    let first = step(entries, None, true, &state);
                    open.levels.push(first);
                    self.part_scroll = ScrollHandle::new();
                    cx.notify();
                } else {
                    let next = (open.menu + 1) % count;
                    self.open_menu(next, Some(true), cx);
                }
            }
            Nav::Left => {
                if depth > 0 {
                    open.levels.pop();
                    self.part_scroll = ScrollHandle::new();
                    cx.notify();
                } else {
                    let previous = (open.menu + count - 1) % count;
                    self.open_menu(previous, Some(true), cx);
                }
            }
            Nav::Confirm => {
                // Enter acts on a row the user can see; a hidden one is shown first.
                if self.part_revealing {
                    return;
                }
                if open.levels[depth].is_some_and(|row| scrolled_out(&self.part_scroll, row)) {
                    self.reveal_part(window, cx);
                } else {
                    self.activate(window, cx);
                }
            }
            Nav::Cancel => {
                // Esc closes one level; from the top level it closes the menu and returns the
                // key target to where it was (UD2, UINV12).
                if depth > 0 {
                    open.levels.pop();
                    self.part_scroll = ScrollHandle::new();
                    cx.notify();
                } else {
                    self.close(cx);
                }
            }
        }
    }

    /// The click-outside rule: a press outside the labels and every open panel closes the
    /// menu; one below the bar is consumed so nothing under it (the sheet) takes focus.
    fn press_outside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none() && self.armed.is_none() {
            return;
        }
        let position = window.mouse_position();
        if self
            .panel_bounds
            .borrow()
            .iter()
            .any(|bounds| bounds.contains(&position))
        {
            return;
        }
        let bar = *self.bar_bounds.borrow();
        self.close(cx);
        if position.y >= bar.bottom() {
            cx.stop_propagation();
        }
    }
}

/// Where a row sits in the open menu: its level and index, whether it is highlighted, and the
/// submenu panel open from it, if any.
struct RowSlot {
    level: usize,
    row: usize,
    highlighted: bool,
    submenu: Option<Popover>,
}

fn current_os() -> OperatingSystem {
    match std::env::consts::OS {
        "linux" => OperatingSystem::Linux,
        "macos" => OperatingSystem::Mac,
        _ => OperatingSystem::Windows,
    }
}

/// Shortcut text for `spec`: its last binding in the current context (UD2, UQ11).
fn shortcut_text(spec: &ActionSpec, window: &Window) -> Option<String> {
    let action = (spec.build)();
    let stack = window.context_stack();
    let bindings = if stack.is_empty() {
        window.bindings_for_action(action.as_ref())
    } else {
        let mut combined = gpui::KeyContext::default();
        for ctx in &stack {
            combined.extend(ctx);
        }
        window.bindings_for_action_in_context(action.as_ref(), combined)
    };
    bindings
        .last()
        .map(|binding| keymap::format_keybinding(binding, current_os()))
}

impl MenuBar {
    fn label(
        &self,
        index: usize,
        menu: TopMenu,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = theme::theme(cx);
        let selector = format!("menu-{}", menu.label().to_lowercase());
        let lit = self.armed == Some(index) || self.open.as_ref().is_some_and(|o| o.menu == index);
        let label = menu.label();
        let (first, rest) = label.split_at(1);
        let text = div()
            .flex()
            .flex_row()
            .font_family("Inter")
            .text_size(px(MENU_LABEL_TEXT_SIZE))
            // UQ1/UD20: Gray `text/secondary` on `bg/backdrop` is 4.25:1 (< 4.5:1), so top-level
            // menu labels use `text/primary` whether unlit or lit.
            .text_color(theme::color(active.text_primary))
            .child(
                div()
                    .when(self.keyboard, |this| this.underline())
                    .child(first.to_owned()),
            )
            .child(rest.to_owned());
        let open_here = self.open.as_ref().is_some_and(|open| open.menu == index);
        let mut wrapper = div().relative().flex_none().child(
            no_pointer_focus(div().id(SharedString::from(selector.clone())))
                .debug_selector(move || selector)
                .role(Role::MenuItem)
                .aria_label(label)
                .aria_expanded(open_here)
                .flex()
                .items_center()
                .h(px(super::title_bar::TITLE_BAR_HEIGHT))
                .px(px(MENU_LABEL_PADDING))
                .rounded(px(6.0))
                .when(lit, |this| this.bg(theme::color(active.bg_raised)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.press_label(index, window, cx);
                    }),
                )
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    this.hover_label(index, cx);
                }))
                .child(text),
        );
        if let Some(open) = self.open.as_ref().filter(|open| open.menu == index) {
            let entries = open.entries.clone();
            // The panel hangs from the label's bottom-left corner.
            wrapper = wrapper.child(div().absolute().left_0().top(relative(1.0)).child(
                self.panel(
                    format!("menu-{}-panel", menu.label().to_lowercase()),
                    menu.label().into(),
                    &entries,
                    0,
                    window,
                    cx,
                ),
            ));
        }
        wrapper
    }

    fn panel(
        &self,
        id: String,
        label: SharedString,
        entries: &[MenuEntry],
        level: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Popover {
        let state = *self.state.read(cx);
        let bounds = self.panel_bounds.clone();
        {
            let mut recorded = bounds.borrow_mut();
            if recorded.len() <= level {
                recorded.resize(level + 1, Bounds::default());
            }
        }
        let mut panel = Popover::new(SharedString::from(id))
            .role(Role::Menu)
            .aria_label(label)
            .padding(px(MENU_PANEL_PADDING))
            .min_width(px(MENU_PANEL_MIN_WIDTH))
            .priority(MENU_PANEL_PRIORITY + level)
            .child(
                canvas(
                    move |area, _, _| {
                        if let Some(slot) = bounds.borrow_mut().get_mut(level) {
                            *slot = area;
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        if level > 0 {
            panel = panel.offset(point(px(2.0), px(0.0)));
        }
        let highlight = self
            .open
            .as_ref()
            .and_then(|open| open.levels.get(level).copied().flatten());
        let open_child = self
            .open
            .as_ref()
            .filter(|open| open.levels.len() > level + 1)
            .and(highlight);
        // A part list grows with the document. It opens no submenu, so it can scroll and clip.
        let scrolls = !entries.is_empty()
            && entries
                .iter()
                .all(|entry| matches!(entry, MenuEntry::Part { .. }));
        let mut rows = Vec::with_capacity(entries.len());
        for (row, entry) in entries.iter().enumerate() {
            let submenu = match entry {
                MenuEntry::Submenu { entries, .. } if open_child == Some(row) => Some(self.panel(
                    format!("{}-panel", entry.row_id()),
                    entry.label(),
                    entries,
                    level + 1,
                    window,
                    cx,
                )),
                _ => None,
            };
            let slot = RowSlot {
                level,
                row,
                highlighted: highlight == Some(row),
                submenu,
            };
            rows.push(self.row(entry, slot, &state, window, cx));
        }
        if !scrolls {
            return panel.children(rows);
        }
        let list_max = window.viewport_size().height
            - px(2.0 * (POPOVER_WINDOW_MARGIN + MENU_PANEL_PADDING + 1.0));
        if let Some(row) = highlight.filter(|_| self.part_follows) {
            keep_in_view(&self.part_scroll, row, list_max);
        }
        panel.child(
            div()
                .id("menu-part-list")
                .flex()
                .flex_col()
                .max_h(list_max)
                .overflow_y_scroll()
                .track_scroll(&self.part_scroll)
                .on_scroll(cx.listener(|this, _, _, _| this.part_follows = false))
                .children(rows),
        )
    }

    fn row(
        &self,
        entry: &MenuEntry,
        slot: RowSlot,
        state: &CommandState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let RowSlot {
            level,
            row,
            highlighted,
            submenu,
        } = slot;
        let active = theme::theme(cx);
        if matches!(entry, MenuEntry::Separator) {
            return div()
                .my(px(4.0))
                .mx(px(6.0))
                .h(px(1.0))
                .bg(theme::color(active.rule))
                .into_any_element();
        }
        let enabled = entry.enabled(state);
        let checked = matches!(entry, MenuEntry::Action(spec) if (spec.checked)(state));
        let text = if enabled {
            active.text_primary
        } else {
            // UQ1/UD20: `text/muted` on `bg/card` fails 4.5:1; step up to `text/secondary`.
            active.text_secondary
        };
        let shortcut = match entry {
            MenuEntry::Action(spec) => shortcut_text(spec, window),
            _ => None,
        };
        let trailing = match entry {
            MenuEntry::Action(_) => shortcut.clone().map(|shortcut| {
                div()
                    .font_family("Source Code Pro")
                    .text_size(px(11.0))
                    .text_color(theme::color(active.text_secondary))
                    .child(shortcut)
                    .into_any_element()
            }),
            MenuEntry::Submenu { .. } => Some(
                Icon::new("chevron-right")
                    .size(px(14.0))
                    .color(active.text_secondary)
                    .into_any_element(),
            ),
            _ => None,
        };
        let selector = entry.row_id();
        let debug = selector.clone();
        let is_submenu = matches!(entry, MenuEntry::Submenu { .. });
        let submenu_open = submenu.is_some();
        div()
            .id(SharedString::from(selector))
            .debug_selector(move || debug)
            .role(Role::MenuItem)
            .aria_label(entry.label())
            .when_some(shortcut, |this, keys| this.aria_keyshortcuts(keys))
            .when(checked, |this| this.aria_toggled(Toggled::True))
            .when(is_submenu, |this| this.aria_expanded(submenu_open))
            .when(!enabled, |this| this.aria_description("unavailable"))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(24.0))
            .flex_none()
            .h(px(MENU_ROW_HEIGHT))
            .px(px(10.0))
            .rounded(px(6.0))
            .when(highlighted, |this| this.bg(theme::color(active.bg_raised)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(14.0)).when(checked, |this| {
                        this.child(Icon::new("check").size(px(14.0)).color(active.text_primary))
                    }))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::NORMAL)
                            .text_size(px(MENU_LABEL_TEXT_SIZE))
                            .text_color(theme::color(text))
                            .child(entry.label()),
                    ),
            )
            .children(trailing)
            // An open submenu hangs from the row's top-right corner.
            .when_some(submenu, |this, submenu| {
                this.child(
                    div()
                        .absolute()
                        .top(px(-4.0))
                        .left(relative(1.0))
                        .child(submenu),
                )
            })
            .on_mouse_move(cx.listener(move |this, _, _, cx| this.hover_row(level, row, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.hover_row(level, row, cx);
                    this.activate(window, cx);
                }),
            )
            .into_any_element()
    }
}

impl Render for MenuBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        // One recorded panel per open level; a closed submenu's area no longer counts as inside.
        let open_levels = self.open.as_ref().map_or(0, |open| open.levels.len());
        self.panel_bounds.borrow_mut().truncate(open_levels);
        let active = self.theme_observer.theme(cx);
        let focus_visible = self.focus.is_focused(window) && window.last_input_was_keyboard();
        let bar_bounds = self.bar_bounds.clone();
        let mut labels = no_pointer_focus(div().id("menu-bar-labels"))
            .debug_selector(|| "menu-bar-labels".to_owned())
            .role(Role::Group)
            .aria_label("Menus")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NavConfirm, window, cx| {
                if this.open.is_none() && this.armed.is_none() {
                    cx.stop_propagation();
                    this.open_by_keyboard(this.menus[0], window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NavDown, window, cx| {
                if this.open.is_none() && this.armed.is_none() {
                    cx.stop_propagation();
                    this.open_by_keyboard(this.menus[0], window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NavRight, window, cx| {
                if this.open.is_none() && this.armed.is_none() {
                    cx.stop_propagation();
                    this.focus_menu_bar(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NavLeft, window, cx| {
                if this.open.is_none() && this.armed.is_none() {
                    cx.stop_propagation();
                    this.arm_menu(this.menus.len() - 1, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NavCancel, window, cx| {
                if this.open.is_none()
                    && this.armed.is_none()
                    && this.focus.is_focused(window)
                    && KeyTargetRouter::focus_sheet(window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key.as_str() == "space"
                    && !event.is_held
                    && !event.keystroke.modifiers.modified()
                    && this.open.is_none()
                    && this.armed.is_none()
                {
                    cx.stop_propagation();
                    this.open_by_keyboard(this.menus[0], window, cx);
                }
            }))
            .relative()
            .flex()
            .flex_row()
            .flex_none()
            .h_full()
            .child(
                canvas(
                    move |area, _, _| *bar_bounds.borrow_mut() = area,
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.press_outside(window, cx)));
        for (index, menu) in self.menus.iter().enumerate() {
            labels = labels.child(self.label(index, *menu, window, cx));
        }
        if focus_visible {
            labels = labels.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(6.0))
                    .border_2()
                    .border_color(theme::color(active.focus_ring)),
            );
        }
        let bar = div()
            .id("menu-bar")
            .debug_selector(|| "menu-bar".to_owned())
            .role(Role::MenuBar)
            .aria_label("Menu bar")
            .flex()
            .flex_row()
            .size_full()
            .child(labels);
        bar.child(super::title_bar::drag_area(div().flex_1().h_full(), window))
    }
}

#[cfg(test)]
mod tests {
    //! Headless U1.5 checks against a test root that stands in for `Shell`: it hosts the
    //! `KeyTarget` router and the menu bar's F10/Alt actions, and mounts the title bar, the
    //! toolbar (with the part and analysis pickers), a focused `SheetCanvas` and a text field.
    //!
    //! Sheet paints are `SheetCanvas` renders: each render paints `SheetView` once, and a cached
    //! replay paints nothing. GPUI repaints the sheet once on a switch between mouse and
    //! keyboard input (UG17); per UQ15 every such switch is made by an explicit step (a neutral
    //! mouse move or an unbound key) whose paints are counted as `modality_paints`, and every
    //! measured step after it must cause 0 shell paints.
    use super::*;
    use crate::actions::{CanvasEdits, Save, ScreenKind, ZoomIn};
    use crate::chrome::{
        TitleBar, Toolbar,
        title_bar::{
            LOGO_SIZE, LOGO_X, LOGO_Y, MENU_BAR_X, TITLE_BAR_HEIGHT, WINDOW_CONTROL_MARGIN,
            WINDOW_CONTROL_PITCH, WindowControl, window_title,
        },
        toolbar::{TOOLBAR_HEIGHT, ToolbarPicker},
    };
    use crate::parts::picker::PickerPopover;
    use crate::theme::ActiveTheme;
    use crate::widgets::text_field::{TextField, TextFieldEvent};
    use gpui::{
        Decorations, FocusHandle, Focusable as _, Modifiers, Point, StyleRefinement,
        TestAppContext, Tiling, VisualTestContext, size,
    };
    use omnia_canvas::{Camera, SheetCanvas};
    use omnia_doc::Pt;
    use std::cell::Cell;

    struct TestShell {
        router: Entity<KeyTargetRouter>,
        title_bar: Entity<TitleBar>,
        menu_bar: Entity<MenuBar>,
        toolbar: Entity<Toolbar>,
        canvas: Entity<SheetCanvas>,
        field: Entity<TextField>,
        field_events: Rc<RefCell<Vec<TextFieldEvent>>>,
        zoom_ins: Rc<Cell<u32>>,
        saves: Rc<Cell<u32>>,
    }

    impl Render for TestShell {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let active = theme::theme(cx);
            let zoom_ins = self.zoom_ins.clone();
            let saves = self.saves.clone();
            let canvas = self.canvas.clone();
            let root = KeyTargetRouter::attach(&self.router, div().key_context("Shell"));
            MenuBar::attach_actions(&self.menu_bar, root)
                .size_full()
                .bg(theme::color(active.bg_backdrop))
                .child(
                    div()
                        .key_context("Workspace")
                        .size_full()
                        .flex()
                        .flex_col()
                        .on_action(move |_: &ZoomIn, window, cx| {
                            zoom_ins.set(zoom_ins.get() + 1);
                            canvas.update(cx, |canvas, cx| canvas.zoom_step(1, window, cx));
                        })
                        .on_action(move |_: &Save, _, _| saves.set(saves.get() + 1))
                        .child(
                            self.title_bar.clone().cached(
                                StyleRefinement::default()
                                    .w_full()
                                    .h(px(TITLE_BAR_HEIGHT))
                                    .flex_none(),
                            ),
                        )
                        .child(
                            self.toolbar.clone().cached(
                                StyleRefinement::default()
                                    .w_full()
                                    .h(px(TOOLBAR_HEIGHT))
                                    .flex_none(),
                            ),
                        )
                        .child(
                            div().flex_1().min_h_0().w_full().child(
                                self.canvas
                                    .clone()
                                    .cached(StyleRefinement::default().size_full()),
                            ),
                        )
                        .child(
                            div()
                                .key_context("Dialog")
                                .w(px(240.0))
                                .h(px(30.0))
                                .flex_none()
                                .child(self.field.clone()),
                        ),
                )
        }
    }

    fn ready() -> CommandState {
        CommandState {
            screen: ScreenKind::Workspace,
            has_document: true,
            tab_count: 1,
            modified: true,
            canvas_edits: CanvasEdits::default(),
            ..CommandState::default()
        }
    }

    struct H {
        shell: Entity<TestShell>,
        menu: Entity<MenuBar>,
        toolbar: Entity<Toolbar>,
        canvas: Entity<SheetCanvas>,
        field: Entity<TextField>,
        router: Entity<KeyTargetRouter>,
    }

    impl H {
        fn sheet_paints(&self, cx: &mut VisualTestContext) -> u64 {
            cx.update(|_, cx| self.canvas.read(cx).render_count())
        }
        fn menu_renders(&self, cx: &mut VisualTestContext) -> u64 {
            cx.update(|_, cx| self.menu.read(cx).render_count())
        }
        fn mode(&self, cx: &mut VisualTestContext) -> MenuBarMode {
            cx.update(|_, cx| self.menu.read(cx).mode())
        }
        fn highlighted(&self, cx: &mut VisualTestContext) -> Vec<Option<usize>> {
            cx.update(|_, cx| self.menu.read(cx).highlighted())
        }
        fn sheet_focus(&self, cx: &mut VisualTestContext) -> FocusHandle {
            cx.update(|_, cx| self.canvas.read(cx).focus_handle().clone())
        }
        fn trigger(&self, cx: &mut VisualTestContext, popover: PickerPopover) -> FocusHandle {
            cx.update(|_, cx| {
                let picker = self.toolbar.read(cx).picker().clone();
                picker.read(cx).trigger_focus(popover).clone()
            })
        }
        fn focused(&self, cx: &mut VisualTestContext, handle: &FocusHandle) -> bool {
            cx.update(|window, _| handle.is_focused(window))
        }
        fn zoom_ins(&self, cx: &mut VisualTestContext) -> u32 {
            cx.update(|_, cx| self.shell.read(cx).zoom_ins.get())
        }
    }

    /// GPUI test windows default to [`Decorations::Server`]. On Linux the title bar draws
    /// its own controls only under [`Decorations::Client`], so tests that look up those
    /// controls must set the decoration mode and redraw the cached title bar.
    fn set_linux_decorations(h: &H, cx: &mut VisualTestContext, decorations: Decorations) {
        let handle = cx.update(|window, _| window.window_handle());
        cx.simulate_window_decorations_change(handle, decorations);
        let title_bar = cx.update(|_, cx| h.shell.read(cx).title_bar.clone());
        cx.update(|_, cx| title_bar.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
    }

    fn setup(cx: &mut TestAppContext) -> (H, &mut VisualTestContext) {
        cx.update(|cx| {
            ActiveTheme::install(cx);
            let bindings = keymap::default_bindings();
            assert!(keymap::conflicts(&bindings).is_empty(), "UINV4");
            cx.bind_keys(bindings);
        });
        let (shell, cx) = cx.add_window_view(|window, cx| {
            let router = KeyTargetRouter::install(window, cx);
            let state = cx.new(|_| ready());
            let menu_bar = cx.new(|cx| MenuBar::new(state.clone(), SymbolLibrary::builtin(), cx));
            let title_bar = cx.new(|_| TitleBar::new(menu_bar.clone()));
            let toolbar = cx.new(|cx| Toolbar::new(state.clone(), cx));
            let theme = theme::theme(cx);
            let canvas = cx.new(|cx| {
                SheetCanvas::new(Camera::new(Pt::ZERO, 1.0, Bounds::default()), theme, cx)
            });
            let field = cx.new(|cx| TextField::new("Threshold", "", cx));
            let field_events = Rc::new(RefCell::new(Vec::new()));
            let sink = field_events.clone();
            cx.subscribe(&field, move |_, _, event, _| sink.borrow_mut().push(*event))
                .detach();
            TestShell {
                router,
                title_bar,
                menu_bar,
                toolbar,
                canvas,
                field,
                field_events,
                zoom_ins: Rc::new(Cell::new(0)),
                saves: Rc::new(Cell::new(0)),
            }
        });
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        let h = cx.update(|_, cx| {
            let view = shell.read(cx);
            H {
                shell: shell.clone(),
                menu: view.menu_bar.clone(),
                toolbar: view.toolbar.clone(),
                canvas: view.canvas.clone(),
                field: view.field.clone(),
                router: view.router.clone(),
            }
        });
        let sheet = h.sheet_focus(cx);
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&sheet, cx);
        });
        cx.run_until_parked();
        (h, cx)
    }

    /// A point over the sheet with nothing interactive above it.
    const SHEET_POINT: Point<Pixels> = Point {
        x: px(700.0),
        y: px(500.0),
    };

    fn keyboard_modality(cx: &mut VisualTestContext) -> bool {
        cx.update(|window, _| window.last_input_was_keyboard())
    }

    /// Makes sure the window is in mouse modality with a move over the sheet. Returns
    /// `(modality_paints, modality_switches)` for this step: a switch is credited only when
    /// the window was in keyboard modality, and the step's paints are bounded on their own
    /// (0 without a switch, at most 1 with one; UQ15).
    fn to_mouse(h: &H, cx: &mut VisualTestContext) -> (u64, u64) {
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

    /// Makes sure the window is in keyboard modality with an unbound key; returns
    /// `(modality_paints, modality_switches)` for this step, bounded as in [`to_mouse`].
    fn to_keyboard(h: &H, cx: &mut VisualTestContext) -> (u64, u64) {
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

    fn keys(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    fn center(cx: &mut VisualTestContext, selector: &'static str) -> Point<Pixels> {
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not drawn"))
            .center()
    }

    fn click_on(cx: &mut VisualTestContext, selector: &'static str) {
        let at = center(cx, selector);
        click(cx, at);
    }

    fn move_to(cx: &mut VisualTestContext, selector: &'static str) {
        let at = center(cx, selector);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, at: Point<Pixels>) {
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn utc_menu_keys_f10_right_right_down_enter_runs_zoom_in_once(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx);
        let sheet = h.sheet_focus(cx);
        // A fresh window starts in mouse modality at the pinned GPUI, so F10 is one switch.
        assert!(!keyboard_modality(cx), "fresh window in mouse modality");
        let start = h.sheet_paints(cx);
        let renders = h.menu_renders(cx);
        keys(cx, "f10");
        let modality_switches = 1;
        let modality_paints = h.sheet_paints(cx) - start;
        assert!(modality_paints <= 1, "F10: at most one modality paint");
        assert_eq!(h.mode(cx), MenuBarMode::Armed(TopMenu::File));
        assert!(h.menu_renders(cx) > renders, "MenuBar renders for F10");
        assert_eq!(
            cx.update(|_, cx| h.router.read(cx).target()),
            KeyTarget::Menu
        );

        let after_switch = h.sheet_paints(cx);
        for (key, mode) in [
            ("right", MenuBarMode::Armed(TopMenu::Edit)),
            ("right", MenuBarMode::Armed(TopMenu::View)),
            ("down", MenuBarMode::Open(TopMenu::View)),
        ] {
            let renders = h.menu_renders(cx);
            keys(cx, key);
            assert_eq!(h.mode(cx), mode, "after {key}");
            assert!(h.menu_renders(cx) > renders, "MenuBar renders for {key}");
            assert!(h.focused(cx, &sheet), "GPUI focus stays on the sheet");
        }
        assert_eq!(h.highlighted(cx), [Some(0)], "View > Zoom In highlighted");
        assert!(cx.debug_bounds("menu-view-panel").is_some(), "View opened");
        assert_eq!(
            h.sheet_paints(cx),
            after_switch,
            "menu moves: 0 shell paints"
        );

        keys(cx, "enter");
        assert_eq!(h.zoom_ins(cx), 1, "Zoom In ran once");
        assert_eq!(h.mode(cx), MenuBarMode::Closed);
        assert!(h.focused(cx, &sheet));
        assert_eq!(
            cx.update(|_, cx| h.router.read(cx).target()),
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
    }

    #[gpui::test]
    fn utc_menu_mouse_hover_across_all_nine_labels_then_esc(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx);
        let sheet = h.sheet_focus(cx);
        // Already in mouse modality: this step credits no switch and must paint nothing.
        let (mut modality_paints, mut modality_switches) = to_mouse(&h, cx);
        assert_eq!((modality_paints, modality_switches), (0, 0));
        let before = h.sheet_paints(cx);

        click_on(cx, "menu-file");
        assert_eq!(h.mode(cx), MenuBarMode::Open(TopMenu::File));
        for menu in TopMenu::ALL {
            let (selector, panel): (&'static str, &'static str) = match menu {
                TopMenu::File => ("menu-file", "menu-file-panel"),
                TopMenu::Edit => ("menu-edit", "menu-edit-panel"),
                TopMenu::View => ("menu-view", "menu-view-panel"),
                TopMenu::Place => ("menu-place", "menu-place-panel"),
                TopMenu::Simulate => ("menu-simulate", "menu-simulate-panel"),
                TopMenu::Tools => ("menu-tools", "menu-tools-panel"),
                TopMenu::Reports => ("menu-reports", "menu-reports-panel"),
                TopMenu::Window => ("menu-window", "menu-window-panel"),
                TopMenu::Help => ("menu-help", "menu-help-panel"),
            };
            let renders = h.menu_renders(cx);
            move_to(cx, selector);
            assert_eq!(h.mode(cx), MenuBarMode::Open(menu), "{selector} opens");
            assert!(
                cx.debug_bounds(panel).is_some(),
                "{panel} drawn in the next frame"
            );
            if menu != TopMenu::File {
                assert!(h.menu_renders(cx) > renders);
            }
        }
        assert_eq!(h.sheet_paints(cx), before, "shell-caused sheet paints 0");

        let (paints, switches) = to_keyboard(&h, cx);
        assert_eq!(switches, 1);
        modality_paints += paints;
        modality_switches += switches;
        let before_esc = h.sheet_paints(cx);
        keys(cx, "escape");
        assert_eq!(h.mode(cx), MenuBarMode::Closed);
        assert_eq!(h.sheet_paints(cx), before_esc, "Esc: 0 shell paints");
        assert!(h.focused(cx, &sheet));
        assert!(modality_paints <= modality_switches);

        // A press on the sheet while a menu is open only closes it: the sheet does not take
        // focus from that press while another chrome control holds it (UQ14).
        let sources = h.trigger(cx, PickerPopover::Category(0));
        cx.update(|window, cx| window.focus(&sources, cx));
        cx.run_until_parked();
        to_mouse(&h, cx);
        let before = h.sheet_paints(cx);
        click_on(cx, "menu-edit");
        assert_eq!(h.mode(cx), MenuBarMode::Open(TopMenu::Edit));
        click(cx, SHEET_POINT);
        assert_eq!(h.mode(cx), MenuBarMode::Closed, "click-outside closes");
        assert!(h.focused(cx, &sources), "the sheet did not take focus");
        // A second press on the open label closes it too.
        click_on(cx, "menu-view");
        click_on(cx, "menu-view");
        assert_eq!(h.mode(cx), MenuBarMode::Closed, "second press closes");
        assert_eq!(
            h.sheet_paints(cx),
            before,
            "pointer dismissal: 0 shell paints"
        );
        assert!(h.focused(cx, &sources));
    }

    #[gpui::test]
    fn pointer_activation_of_a_menu_item_runs_it_once(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx);
        to_mouse(&h, cx);
        click_on(cx, "menu-view");
        // The panel hangs from the label's bottom-left corner (UD2).
        let label = cx.debug_bounds("menu-view").unwrap();
        let panel = cx.debug_bounds("menu-view-panel").unwrap();
        assert_eq!(panel.origin.x, label.origin.x);
        assert_eq!(panel.origin.y, label.bottom());
        let row = center(cx, "menu-item-view.zoom_in");
        cx.simulate_mouse_move(row, None, Modifiers::none());
        click(cx, row);
        assert_eq!(h.zoom_ins(cx), 1);
        assert_eq!(h.mode(cx), MenuBarMode::Closed);
        // A disabled item does nothing (UINV5): Edit > Delete without a selection.
        click_on(cx, "menu-edit");
        let delete = center(cx, "menu-item-edit.delete");
        cx.simulate_mouse_move(delete, None, Modifiers::none());
        click(cx, delete);
        assert_eq!(h.mode(cx), MenuBarMode::Open(TopMenu::Edit), "still open");
        assert_eq!(cx.update(|_, cx| h.menu.read(cx).activation_count()), 1);
    }

    #[gpui::test]
    fn esc_and_enter_reach_an_open_menu_over_a_tab_focused_toolbar_control(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = setup(cx);
        let sheet = h.sheet_focus(cx);
        // Esc closes an open menu with the sheet focused.
        keys(cx, "alt-f");
        assert_eq!(h.mode(cx), MenuBarMode::Open(TopMenu::File));
        keys(cx, "escape");
        assert_eq!(h.mode(cx), MenuBarMode::Closed);
        assert!(h.focused(cx, &sheet));

        // A Tab-focused toolbar button: Enter on it alone opens its popover...
        let sources = h.trigger(cx, PickerPopover::Category(0));
        cx.update(|window, cx| window.focus(&sources, cx));
        cx.run_until_parked();
        keys(cx, "enter");
        let picker = cx.update(|_, cx| h.toolbar.read(cx).picker().clone());
        assert_eq!(
            cx.update(|_, cx| picker.read(cx).open_popover()),
            Some(PickerPopover::Category(0))
        );
        keys(cx, "escape");
        assert_eq!(cx.update(|_, cx| picker.read(cx).open_popover()), None);
        // ...but with a menu open, Enter activates the menu's item, not the button.
        keys(cx, "alt-v");
        assert_eq!(h.highlighted(cx), [Some(0)]);
        keys(cx, "enter");
        assert_eq!(h.zoom_ins(cx), 1, "Enter ran View > Zoom In");
        assert_eq!(
            cx.update(|_, cx| picker.read(cx).open_popover()),
            None,
            "the button did not activate"
        );
        // Esc closes an open menu with the toolbar control focused.
        keys(cx, "f10");
        assert_eq!(h.mode(cx), MenuBarMode::Armed(TopMenu::File));
        keys(cx, "escape");
        assert_eq!(h.mode(cx), MenuBarMode::Closed);
        keys(cx, "alt-e down escape");
        assert_eq!(h.mode(cx), MenuBarMode::Closed);
        assert!(h.focused(cx, &sources), "focus never left the button");
        assert_eq!(cx.update(|_, cx| picker.read(cx).open_popover()), None);
    }

    #[gpui::test]
    fn enter_esc_and_arrows_reach_an_open_menu_from_a_focused_text_field(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx);
        let field_focus = cx.update(|_, cx| h.field.read(cx).focus_handle(cx));
        cx.update(|window, cx| window.focus(&field_focus, cx));
        keys(cx, "a b c");
        // UTC-type-r with the key target `Sheet`: the arrows, Enter and Esc edit.
        keys(cx, "left enter escape");
        let events = cx.update(|_, cx| h.shell.read(cx).field_events.borrow().clone());
        assert!(events.ends_with(&[TextFieldEvent::Submit, TextFieldEvent::Cancel]));

        keys(cx, "alt-v");
        assert_eq!(h.mode(cx), MenuBarMode::Open(TopMenu::View));
        let first = h.highlighted(cx);
        keys(cx, "down");
        assert_ne!(h.highlighted(cx), first, "Down reached the menu");
        keys(cx, "up");
        assert_eq!(h.highlighted(cx), first, "Up reached the menu");
        keys(cx, "right");
        assert_eq!(
            h.mode(cx),
            MenuBarMode::Open(TopMenu::Place),
            "Right reached it"
        );
        keys(cx, "left");
        assert_eq!(
            h.mode(cx),
            MenuBarMode::Open(TopMenu::View),
            "Left reached it"
        );
        keys(cx, "enter");
        assert_eq!(h.zoom_ins(cx), 1, "Enter reached the menu");
        keys(cx, "alt-h escape");
        assert_eq!(h.mode(cx), MenuBarMode::Closed, "Esc reached the menu");
        cx.update(|window, cx| {
            let field = h.field.read(cx);
            assert_eq!(field.text(), "abc", "no key edited the field");
            assert!(field_focus.is_focused(window));
            assert_eq!(
                h.shell.read(cx).field_events.borrow().len(),
                events.len(),
                "no Submit or Cancel while the menu held the keys"
            );
        });
    }

    #[gpui::test]
    fn submenus_open_with_right_and_close_one_level_with_left_or_esc(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx);
        keys(cx, "alt-v");
        // View: Zoom In, Zoom Out, Zoom Area, Fit, Full Screen | Toolbox, ... | Theme ▸.
        let entries = menu_entries(TopMenu::View, &SymbolLibrary::builtin(), &[]);
        let theme_row = entries
            .iter()
            .position(|entry| matches!(entry, MenuEntry::Submenu { id, .. } if id == "theme"))
            .expect("View > Theme");
        // Walk down to Theme; disabled rows and separators are skipped.
        for _ in 0..entries.len() {
            if h.highlighted(cx) == [Some(theme_row)] {
                break;
            }
            keys(cx, "down");
        }
        assert_eq!(h.highlighted(cx), [Some(theme_row)]);
        keys(cx, "right");
        assert_eq!(
            h.highlighted(cx),
            [Some(theme_row), Some(0)],
            "Theme opened"
        );
        let parent = cx.debug_bounds("menu-view-panel").unwrap();
        let row = cx.debug_bounds("menu-sub-theme").unwrap();
        let submenu = cx
            .debug_bounds("menu-sub-theme-panel")
            .expect("Theme panel");
        assert!(
            submenu.origin.x >= row.right(),
            "the submenu opens to the right"
        );
        assert!(submenu.origin.x <= parent.right() + px(8.0));
        assert!(submenu.origin.y < row.bottom());
        keys(cx, "escape");
        assert_eq!(h.highlighted(cx), [Some(theme_row)], "Esc closed one level");
        keys(cx, "enter");
        assert_eq!(h.highlighted(cx).len(), 2, "Enter opens a submenu");
        keys(cx, "left");
        assert_eq!(
            h.highlighted(cx),
            [Some(theme_row)],
            "Left closed one level"
        );
        keys(cx, "escape");
        assert_eq!(h.mode(cx), MenuBarMode::Closed);
    }

    #[gpui::test]
    fn alt_letters_open_each_menu_and_bare_alt_opens_nothing(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx);
        for menu in TopMenu::ALL {
            keys(cx, keymap::menu_access_keys(menu));
            assert_eq!(h.mode(cx), MenuBarMode::Open(menu));
            keys(cx, "escape");
        }
        // Alt pressed and released alone (the wiring follow modifier, WK3) does nothing.
        cx.simulate_modifiers_change(Modifiers::alt());
        cx.simulate_modifiers_change(Modifiers::none());
        cx.run_until_parked();
        assert_eq!(h.mode(cx), MenuBarMode::Closed);
    }

    #[gpui::test]
    fn menus_come_from_the_registry_and_skip_disabled_items(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx);
        let library = SymbolLibrary::builtin();
        let state = ready();
        for menu in TopMenu::ALL {
            let entries = menu_entries(menu, &library, &[]);
            // Every registry action of the menu appears exactly once (UINV3, UD2).
            let mut listed = Vec::new();
            fn collect(entries: &[MenuEntry], out: &mut Vec<&'static str>) {
                for entry in entries {
                    match entry {
                        MenuEntry::Action(spec) => out.push(spec.id),
                        MenuEntry::Submenu { entries, .. } => collect(entries, out),
                        _ => {}
                    }
                }
            }
            collect(&entries, &mut listed);
            let mut registry: Vec<_> = menu_actions(menu).iter().map(|spec| spec.id).collect();
            listed.sort_unstable();
            registry.sort_unstable();
            assert_eq!(listed, registry, "{menu:?}");
            // Arrow keys visit only enabled rows.
            let mut row = None;
            for _ in 0..entries.len() * 2 {
                row = step(&entries, row, true, &state);
                if let Some(index) = row {
                    assert!(entries[index].enabled(&state), "{menu:?} row {index}");
                }
            }
        }
        // Edit with no selection: Down never lands on Delete, Cut or Copy.
        keys(cx, "alt-e");
        let entries = menu_entries(TopMenu::Edit, &library, &[]);
        for _ in 0..entries.len() {
            if let Some(row) = h.highlighted(cx)[0]
                && let MenuEntry::Action(spec) = &entries[row]
            {
                assert!(!["edit.delete", "edit.cut", "edit.copy"].contains(&spec.id));
            }
            keys(cx, "down");
        }
        keys(cx, "escape");

        // Shortcut text comes from the live keymap in the current context (UQ11).
        cx.update(|window, _| {
            let save = crate::actions::action_spec("file.save").unwrap();
            assert_eq!(shortcut_text(save, window).as_deref(), Some("Ctrl+S"));
            let zoom = crate::actions::action_spec("view.zoom_in").unwrap();
            assert_eq!(shortcut_text(zoom, window).as_deref(), Some("Ctrl+="));
            let about = crate::actions::action_spec("help.about").unwrap();
            assert_eq!(shortcut_text(about, window), None);
        });
    }

    #[gpui::test]
    fn place_part_mirrors_the_picker_categories_and_in_use_list(_cx: &mut TestAppContext) {
        let library = SymbolLibrary::builtin();
        let mut doc = Doc::new();
        let resistor = library.by_name("Resistor-IEEE-Standard").unwrap();
        doc.apply(library.place_command(
            resistor,
            Pt::ZERO,
            omnia_doc::Orient::IDENTITY,
            "R1".into(),
            "1k".into(),
        ))
        .unwrap();
        let in_use = in_use_entries(&doc, &library);
        let entries = menu_entries(TopMenu::Place, &library, &in_use);
        let MenuEntry::Submenu {
            label,
            entries: part,
            ..
        } = &entries[0]
        else {
            panic!("Place > Part first");
        };
        assert_eq!(label.as_ref(), "Part");
        let groups = part_menu(&library);
        let state = CommandState {
            canvas_edits: CanvasEdits {
                place: true,
                ..CanvasEdits::default()
            },
            ..ready()
        };
        for (group, entry) in groups.iter().zip(part.iter()) {
            let MenuEntry::Submenu { label, entries, .. } = entry else {
                panic!("category submenu");
            };
            assert_eq!(label.as_ref(), group.category.label);
            assert_eq!(
                entry.enabled(&state),
                !group.entries.is_empty(),
                "empty disabled"
            );
            let symbols: Vec<_> = entries
                .iter()
                .map(|e| match e {
                    MenuEntry::Part { symbol, .. } => *symbol,
                    _ => panic!("part rows only"),
                })
                .collect();
            let expected: Vec<_> = group.entries.iter().map(|e| e.symbol).collect();
            assert_eq!(symbols, expected, "{}", group.category.id);
        }
        let MenuEntry::Submenu { entries: used, .. } = part.last().unwrap() else {
            panic!("In use submenu");
        };
        assert_eq!(used.len(), in_use.len());
        // Place rows follow `place_part_enabled`: off until U5.2.
        assert!(!used[0].enabled(&ready()));
        assert!(used[0].enabled(&state));
    }

    #[gpui::test]
    fn pickers_by_pointer_and_keys_keep_focus_and_never_paint_the_sheet(cx: &mut TestAppContext) {
        // U1.5: the part picker and analysis picker, opened and driven by pointer and keys and
        // closed by second press, Esc and click-outside, with GPUI focus on another chrome
        // control: that focus is unchanged and SheetView's shell-caused paints stay 0.
        let (h, cx) = setup(cx);
        let sources = h.trigger(cx, PickerPopover::Category(0));
        cx.update(|window, cx| window.focus(&sources, cx));
        cx.run_until_parked();
        let picker = cx.update(|_, cx| h.toolbar.read(cx).picker().clone());
        let part_open =
            |cx: &mut VisualTestContext| cx.update(|_, cx| picker.read(cx).open_popover());
        let toolbar = h.toolbar.clone();
        let analysis_open =
            |cx: &mut VisualTestContext| cx.update(|_, cx| toolbar.read(cx).open_picker());
        let (mut modality_paints, mut modality_switches) = to_mouse(&h, cx);
        assert_eq!(
            (modality_paints, modality_switches),
            (0, 0),
            "already mouse"
        );
        let before = h.sheet_paints(cx);

        // Pointer: open, hover the rows, second press; open, click-outside onto the sheet.
        let basic = center(cx, "toolbar-place-basic");
        click(cx, basic);
        assert_eq!(part_open(cx), Some(PickerPopover::Category(1)));
        move_to(cx, "picker-place-8");
        click(cx, basic);
        assert_eq!(part_open(cx), None, "second press");
        click(cx, basic);
        click(cx, SHEET_POINT);
        assert_eq!(part_open(cx), None, "click-outside");
        let analysis = center(cx, "toolbar-analysis");
        click(cx, analysis);
        assert_eq!(analysis_open(cx), Some(ToolbarPicker::Analysis));
        click(cx, analysis);
        assert_eq!(analysis_open(cx), None, "second press");
        click(cx, analysis);
        click(cx, SHEET_POINT);
        assert_eq!(analysis_open(cx), None, "click-outside");
        // A chrome button's press and release (Save) runs it without moving focus.
        click_on(cx, "toolbar-file.save");
        assert_eq!(cx.update(|_, cx| h.shell.read(cx).saves.get()), 1);
        assert!(h.focused(cx, &sources), "pointer moved no focus");
        assert_eq!(h.sheet_paints(cx), before, "pointer: 0 shell paints");

        // Keys: open both by pointer, then drive and close them by keyboard.
        click(cx, basic);
        assert_eq!(h.sheet_paints(cx), before, "pointer open: 0 shell paints");
        let (paints, switches) = to_keyboard(&h, cx);
        assert_eq!(switches, 1);
        modality_paints += paints;
        modality_switches += switches;
        let before = h.sheet_paints(cx);
        keys(cx, "down up tab escape");
        assert_eq!(part_open(cx), None, "Esc closes the part picker");
        assert_eq!(
            h.sheet_paints(cx) - before,
            0,
            "part picker keys: 0 shell paints"
        );
        let (paints, switches) = to_mouse(&h, cx);
        assert_eq!(switches, 1);
        modality_paints += paints;
        modality_switches += switches;
        let before_click = h.sheet_paints(cx);
        click(cx, analysis);
        assert_eq!(
            h.sheet_paints(cx),
            before_click,
            "pointer open: 0 shell paints"
        );
        let (paints, switches) = to_keyboard(&h, cx);
        assert_eq!(switches, 1);
        modality_paints += paints;
        modality_switches += switches;
        let before_keys = h.sheet_paints(cx);
        keys(cx, "down enter escape");
        assert_eq!(analysis_open(cx), None, "Esc closes the analysis picker");
        assert!(h.focused(cx, &sources), "keys moved no focus");
        assert_eq!(h.sheet_paints(cx) - before_keys, 0, "keys: 0 shell paints");
        assert!(
            modality_paints <= modality_switches,
            "UQ15: {modality_paints} modality paints for {modality_switches} switches"
        );
    }

    #[gpui::test]
    fn uk2_debug_bounds_of_the_title_and_menu_bar(cx: &mut TestAppContext) {
        let (h, cx) = setup(cx);
        if cfg!(target_os = "linux") {
            set_linux_decorations(
                &h,
                cx,
                Decorations::Client {
                    tiling: Tiling::default(),
                },
            );
        }
        let bar = cx.debug_bounds("title-bar").expect("title bar");
        assert_eq!(bar.origin, Point::default());
        assert_eq!(bar.size.height, px(TITLE_BAR_HEIGHT));
        assert_eq!(bar.size.width, px(1440.0));

        let expected_logo_x = if cfg!(target_os = "macos") {
            crate::chrome::title_bar::MACOS_TRAFFIC_LIGHT_INSET
        } else {
            LOGO_X
        };
        let expected_menu_x = expected_logo_x + (MENU_BAR_X - LOGO_X);

        let logo = cx.debug_bounds("title-logo").expect("logo");
        assert_eq!(logo.origin.x, px(expected_logo_x));
        assert_eq!(logo.origin.y, px(LOGO_Y));
        assert_eq!(logo.size.width, px(LOGO_SIZE));
        assert_eq!(logo.size.height, px(LOGO_SIZE));

        // Labels from x = 48 on Windows/Linux (shifted by the traffic-light inset on macOS),
        // each label's width plus 20 apart.
        let labels = [
            "menu-file",
            "menu-edit",
            "menu-view",
            "menu-place",
            "menu-simulate",
            "menu-tools",
            "menu-reports",
            "menu-window",
            "menu-help",
        ];
        let mut right = px(expected_menu_x);
        for selector in labels {
            let label = cx.debug_bounds(selector).expect(selector);
            assert_eq!(
                label.origin.x, right,
                "{selector} follows the previous label"
            );
            assert_eq!(label.size.height, px(TITLE_BAR_HEIGHT));
            assert!(label.size.width > px(2.0 * MENU_LABEL_PADDING));
            right = label.origin.x + label.size.width;
        }
        assert_eq!(
            cx.debug_bounds("menu-file").unwrap().origin.x + px(MENU_LABEL_PADDING),
            px(expected_menu_x + MENU_LABEL_PADDING)
        );

        // Controls: native traffic lights on macOS (no duplicate right-hand controls);
        // minus, square, x 30 apart from the right edge on Windows/Linux.
        if cfg!(target_os = "macos") {
            for control in WindowControl::ALL {
                assert!(
                    cx.debug_bounds(control.selector()).is_none(),
                    "macOS should not draw duplicate right-hand window control {}",
                    control.selector()
                );
            }
        } else {
            let mut previous: Option<Bounds<Pixels>> = None;
            for control in WindowControl::ALL {
                let bounds = cx.debug_bounds(control.selector()).expect("control");
                assert_eq!(bounds.size.width, px(WINDOW_CONTROL_PITCH));
                assert_eq!(bounds.size.height, px(TITLE_BAR_HEIGHT));
                if let Some(previous) = previous {
                    assert_eq!(
                        bounds.center().x - previous.center().x,
                        px(WINDOW_CONTROL_PITCH)
                    );
                }
                previous = Some(bounds);
            }
            let close = previous.unwrap();
            assert_eq!(close.right(), px(1440.0 - WINDOW_CONTROL_MARGIN));
        }

        // The title is centred on the row.
        let title = cx.debug_bounds("window-title").expect("title");
        assert!((title.center().x - bar.center().x).abs() <= px(1.0));
        assert!((title.center().y - bar.center().y).abs() <= px(1.0));

        // Linux `Decorations::Server` fallback (US1): hide the client controls, keep menus
        // and the title.
        if cfg!(target_os = "linux") {
            set_linux_decorations(&h, cx, Decorations::Server);
            for control in WindowControl::ALL {
                assert!(
                    cx.debug_bounds(control.selector()).is_none(),
                    "Linux server decorations must hide {}",
                    control.selector()
                );
            }
            for selector in labels {
                assert!(
                    cx.debug_bounds(selector).is_some(),
                    "Linux server decorations must keep {selector}"
                );
            }
            assert!(
                cx.debug_bounds("window-title").is_some(),
                "Linux server decorations must keep the title"
            );
            set_linux_decorations(
                &h,
                cx,
                Decorations::Client {
                    tiling: Tiling::default(),
                },
            );
        }

        // The title mirrors the document (UD1).
        assert_eq!(window_title(None, false), "Omnia");
        assert_eq!(window_title(Some("amp"), false), "amp \u{2014} Omnia");
        assert_eq!(
            window_title(Some("amp"), true),
            "amp \u{2022} \u{2014} Omnia"
        );
        let title_bar = cx.update(|_, cx| h.shell.read(cx).title_bar.clone());
        cx.update(|window, cx| {
            title_bar.update(cx, |bar, cx| {
                bar.set_document(Some("amp"), true, window, cx)
            })
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| title_bar.read(cx).title().to_string()),
            "amp \u{2022} \u{2014} Omnia"
        );
    }

    #[gpui::test]
    fn utc_small_title_bar_keeps_title_clear_of_menus_at_960x600(cx: &mut TestAppContext) {
        use crate::chrome::title_bar::{MIN_WINDOW_SIZE, TITLE_GAP, draws_window_controls};
        use gpui::{Decorations, Tiling};

        let (h, cx) = setup(cx);
        cx.simulate_resize(MIN_WINDOW_SIZE);
        cx.run_until_parked();
        let handle = cx.update(|window, _| window.window_handle());
        let title_bar = cx.update(|_, cx| h.shell.read(cx).title_bar.clone());

        // Linux draws controls only under client decorations (US1 `Decorations::Server`
        // fallback guard), so exercise both modes there; other platforms have one mode.
        let modes: &[Option<Decorations>] = if cfg!(target_os = "linux") {
            &[
                Some(Decorations::Server),
                Some(Decorations::Client {
                    tiling: Tiling::default(),
                }),
            ]
        } else {
            &[None]
        };

        for mode in modes {
            if let Some(mode) = mode {
                cx.simulate_window_decorations_change(handle, *mode);
            }
            cx.update(|window, cx| {
                title_bar.update(cx, |bar, cx| bar.set_document(None, false, window, cx))
            });
            cx.run_until_parked();

            let draws = cx.update(|window, _| draws_window_controls(window));
            if let Some(mode) = mode {
                assert_eq!(
                    draws,
                    matches!(mode, Decorations::Client { .. }),
                    "US1: controls are drawn exactly under client decorations ({mode:?})"
                );
            }

            let bar = cx.debug_bounds("title-bar").expect("title bar");
            assert_eq!(bar.size.width, MIN_WINDOW_SIZE.width);
            let labels = cx.debug_bounds("menu-bar-labels").expect("menu labels");
            let min_btn = cx.debug_bounds(WindowControl::Minimize.selector());
            assert_eq!(
                min_btn.is_some(),
                draws,
                "minimize control presence must match draws_window_controls ({mode:?})"
            );
            let right_limit = match min_btn {
                Some(min_btn) => min_btn.origin.x - px(TITLE_GAP),
                None => bar.right() - px(TITLE_GAP),
            };

            // Home title ("Omnia") must stay clear of menu labels and right controls at 960x600.
            let home_title = cx.debug_bounds("window-title").expect("home title");
            assert!(
                home_title.origin.x >= labels.right() + px(TITLE_GAP) - px(0.5),
                "home title {:?} overlaps menu labels {:?} ({mode:?})",
                home_title,
                labels
            );
            assert!(
                home_title.right() <= right_limit + px(0.5),
                "home title {:?} exceeds right limit {:?} ({mode:?})",
                home_title,
                right_limit
            );

            // A long document title must also stay clamped inside the remaining band.
            cx.update(|window, cx| {
                title_bar.update(cx, |bar, cx| {
                    bar.set_document(
                        Some("wien-bridge-oscillator-differential-parity-reference-schematic"),
                        true,
                        window,
                        cx,
                    )
                })
            });
            cx.run_until_parked();

            let long_title = cx.debug_bounds("window-title").expect("long title");
            assert!(
                long_title.origin.x >= labels.right() + px(TITLE_GAP) - px(0.5),
                "long title {:?} overlaps menu labels {:?} ({mode:?})",
                long_title,
                labels
            );
            assert!(
                long_title.right() <= right_limit + px(0.5),
                "long title {:?} exceeds right limit {:?} ({mode:?})",
                long_title,
                right_limit
            );
        }
    }

    #[gpui::test]
    fn macos_fullscreen_updates_cached_title_bar_inset(cx: &mut TestAppContext) {
        use crate::chrome::title_bar::{MACOS_TRAFFIC_LIGHT_INSET, TITLE_GAP};

        let (_h, cx) = setup(cx);
        let windowed_logo_x = if cfg!(target_os = "macos") {
            MACOS_TRAFFIC_LIGHT_INSET
        } else {
            LOGO_X
        };
        let menu_gap = MENU_BAR_X - LOGO_X;

        // Windowed: 78 on macOS, 12 on Windows/Linux.
        assert_eq!(
            cx.debug_bounds("title-logo").expect("logo").origin.x,
            px(windowed_logo_x)
        );
        assert_eq!(
            cx.debug_bounds("menu-file").expect("menu-file").origin.x,
            px(windowed_logo_x + menu_gap)
        );

        // Enter full screen: traffic lights hide on macOS, so logo collapses to 12.
        cx.update(|window, _| window.toggle_fullscreen());
        cx.run_until_parked();
        assert_eq!(
            cx.debug_bounds("title-logo").expect("logo").origin.x,
            px(LOGO_X)
        );
        assert_eq!(
            cx.debug_bounds("menu-file").expect("menu-file").origin.x,
            px(MENU_BAR_X)
        );
        let labels = cx.debug_bounds("menu-bar-labels").expect("menu labels");
        let title = cx.debug_bounds("window-title").expect("title");
        assert!(title.origin.x >= labels.right() + px(TITLE_GAP) - px(0.5));

        // Exit full screen: logo returns to 78 on macOS (12 on Windows/Linux).
        cx.update(|window, _| window.toggle_fullscreen());
        cx.run_until_parked();
        assert_eq!(
            cx.debug_bounds("title-logo").expect("logo").origin.x,
            px(windowed_logo_x)
        );
        assert_eq!(
            cx.debug_bounds("menu-file").expect("menu-file").origin.x,
            px(windowed_logo_x + menu_gap)
        );
    }
}
