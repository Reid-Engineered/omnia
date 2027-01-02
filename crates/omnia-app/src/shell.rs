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
    actions::{
        About, AskBeforeAgentEdits, CommandState, KeyContext, NewProject, Preferences, Quit,
        ScreenKind, SetTheme, ShowShortcuts, action_spec,
    },
    agent_host::AgentHost,
    approval::{AGENT_DIALOG_MARGIN_PX, AGENT_SHEET_TOP_OFFSET_PX, AgentApprovalDialog},
    chrome::{MenuBar, tab_order, title_bar},
    dialogs::{
        AboutDialog, AboutDialogEvent, ErrorDialog, ErrorDialogEvent, NewProjectDialog,
        NewProjectDialogEvent, PreferencesDialog, PreferencesDialogEvent, ShortcutsDialog,
        ShortcutsDialogEvent, UnsavedChoice, UnsavedDialog, UnsavedDialogEvent,
        new_project::default_location,
    },
    files::{ErrorAction, FileError, FileErrorReport},
    first_boot::{FirstBootEvent, FirstBootScreen},
    home::{HomeEvent, HomeScreen, project_list},
    key_target::KeyTargetRouter,
    keymap::NavCancel,
    persist::{PersistError, Prefs, ProjectList},
    recovery::{RecoveryAction, RecoveryDialog, RecoveryDialogEvent, RecoveryEntry},
    theme::{self, ActiveTheme, ThemeChoice, ThemeObserver},
    toast::ToastKind,
    workspace::{PrefsPath, Workspace, WorkspaceEvent},
};
use gpui::{
    AnyView, App, Context, Entity, FocusHandle, Focusable as _, Global, InteractiveElement as _,
    IntoElement, MouseButton, PathPromptOptions, Render, Role, StyleRefinement, Subscription, Task,
    WeakEntity, Window, deferred, div, prelude::*, px,
};
use omnia_canvas::tool::ToolState;
use std::{
    num::NonZeroU64,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// Paint priority of the modal layer over every other deferred layer (menus, popovers).
pub const MODAL_PRIORITY: usize = 100;

/// App-scoped coordinator serializing all `prefs.ron` writes across windows and tracking which
/// preference revision reached disk so an older background write never overwrites a newer change
/// or a close/Quit flush (`UD10`, `UD14`).
#[derive(Default)]
struct PrefsSaver {
    io_lock: Arc<Mutex<()>>,
    latest_rev: Arc<AtomicU64>,
    saved_rev: Arc<AtomicU64>,
    worker_done_rev: u64,
    task: Option<Task<()>>,
    toast_target: Option<WeakEntity<Workspace>>,
}

impl Global for PrefsSaver {}

pub(crate) fn write_prefs_revision_locked_with(
    rev: u64,
    path: &Path,
    snapshot: &Prefs,
    io_lock: &Mutex<()>,
    latest_rev: &AtomicU64,
    saved_rev: &AtomicU64,
    save: impl FnOnce(&Path, &Prefs) -> Result<(), PersistError>,
) -> Result<bool, PersistError> {
    let _guard = io_lock.lock().unwrap_or_else(|e| e.into_inner());
    if rev < latest_rev.load(Ordering::Acquire) || rev <= saved_rev.load(Ordering::Acquire) {
        return Ok(false);
    }
    save(path, snapshot)?;
    saved_rev.fetch_max(rev, Ordering::AcqRel);
    Ok(true)
}

pub(crate) fn write_prefs_revision_locked(
    rev: u64,
    path: &Path,
    snapshot: &Prefs,
    io_lock: &Mutex<()>,
    latest_rev: &AtomicU64,
    saved_rev: &AtomicU64,
) -> Result<bool, PersistError> {
    write_prefs_revision_locked_with(
        rev,
        path,
        snapshot,
        io_lock,
        latest_rev,
        saved_rev,
        |p, s| s.save(p),
    )
}

#[cfg(test)]
pub(crate) fn prefs_saver_handles(
    cx: &mut App,
) -> (Arc<Mutex<()>>, Arc<AtomicU64>, Arc<AtomicU64>) {
    let saver = cx.default_global::<PrefsSaver>();
    (
        Arc::clone(&saver.io_lock),
        Arc::clone(&saver.latest_rev),
        Arc::clone(&saver.saved_rev),
    )
}

/// Synchronously flushes the latest scheduled `Prefs` revision to `PrefsPath` when any change
/// has not yet reached disk, while leaving absent or unreadable `prefs.ron` files untouched when
/// no save is pending (`UD10`, `UD14`).
pub(crate) fn flush_pending_prefs_save(cx: &mut App) {
    let Some((io_lock, latest_rev, saved_rev)) = cx.try_global::<PrefsSaver>().map(|saver| {
        (
            Arc::clone(&saver.io_lock),
            Arc::clone(&saver.latest_rev),
            Arc::clone(&saver.saved_rev),
        )
    }) else {
        return;
    };
    let latest = latest_rev.load(Ordering::Acquire);
    if latest == 0 || saved_rev.load(Ordering::Acquire) >= latest {
        return;
    }
    if let (Some(path), Some(prefs)) = (
        cx.try_global::<PrefsPath>().map(|p| p.0.clone()),
        cx.try_global::<Prefs>().cloned(),
    ) {
        let _ =
            write_prefs_revision_locked(latest, &path, &prefs, &io_lock, &latest_rev, &saved_rev);
    }
}

pub(crate) fn schedule_prefs_save_app(ws: Entity<Workspace>, cx: &mut App) {
    let needs_spawn = {
        let saver = cx.default_global::<PrefsSaver>();
        saver.latest_rev.fetch_add(1, Ordering::AcqRel);
        saver.toast_target = Some(ws.downgrade());
        saver.task.is_none()
    };
    if !needs_spawn {
        return;
    }
    let task = cx.spawn(async move |cx| {
        loop {
            let job = cx.update(|cx| {
                let (latest, saved, worker_done_rev, io_lock, latest_rev, saved_rev) = {
                    let saver = cx.try_global::<PrefsSaver>()?;
                    (
                        saver.latest_rev.load(Ordering::Acquire),
                        saver.saved_rev.load(Ordering::Acquire),
                        saver.worker_done_rev,
                        Arc::clone(&saver.io_lock),
                        Arc::clone(&saver.latest_rev),
                        Arc::clone(&saver.saved_rev),
                    )
                };
                if saved >= latest || worker_done_rev >= latest {
                    cx.global_mut::<PrefsSaver>().task = None;
                    return None;
                }
                let path = cx.try_global::<PrefsPath>().map(|p| p.0.clone());
                let snapshot = cx.try_global::<Prefs>().cloned();
                match (path, snapshot) {
                    (Some(path), Some(snapshot)) => {
                        Some((latest, path, snapshot, io_lock, latest_rev, saved_rev))
                    }
                    _ => {
                        let saver = cx.global_mut::<PrefsSaver>();
                        saver.worker_done_rev = saver.worker_done_rev.max(latest);
                        saver.task = None;
                        None
                    }
                }
            });
            let Some((rev, path, snapshot, io_lock, latest_rev, saved_rev)) = job else {
                break;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    write_prefs_revision_locked(
                        rev,
                        &path,
                        &snapshot,
                        &io_lock,
                        &latest_rev,
                        &saved_rev,
                    )
                })
                .await;
            cx.update(|cx| {
                let toast_target = if cx.has_global::<PrefsSaver>() {
                    let saver = cx.global_mut::<PrefsSaver>();
                    saver.worker_done_rev = saver.worker_done_rev.max(rev);
                    saver.toast_target.clone()
                } else {
                    None
                };
                if let Err(err) = result
                    && let Some(target) = toast_target
                {
                    let _ = target.update(cx, |ws, cx| {
                        ws.push_toast(
                            ToastKind::Warning,
                            "Could not save preferences.",
                            Some(err.to_string().into()),
                            cx,
                        );
                    });
                }
            });
        }
    });
    cx.global_mut::<PrefsSaver>().task = Some(task);
}

/// The screen `Shell` shows. `FirstBoot` and `Home` reuse the `Shell`-hosted router outside any
/// `Workspace` (`U3.4`, `U3.5`, `UD15`).
pub enum Screen {
    FirstBoot(Entity<FirstBootScreen>),
    Home(Entity<HomeScreen>),
    Workspace(Entity<Workspace>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartScreen {
    FirstBoot,
    Home,
    Workspace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModalKind {
    Error(u64),
    FolderPickerError,
    NewProject,
    CloseDirty,
    QuitDirty,
    RecoveryOffer { restored: bool },
    Preferences,
    ComponentWizard,
    ComponentBrowser,
    Shortcuts,
    About,
    AgentApproval,
}

/// The window root (UD4).
pub struct Shell {
    router: Entity<KeyTargetRouter>,
    workspace: Entity<Workspace>,
    home: Entity<HomeScreen>,
    first_boot: Option<Entity<FirstBootScreen>>,
    screen: Screen,
    frames_remaining: Option<NonZeroU64>,
    modal: Entity<ModalLayer>,
    modal_kind: Option<ModalKind>,
    recovery_dialog: Option<Entity<RecoveryDialog>>,
    approval_dialog: Option<Entity<AgentApprovalDialog>>,
    agent_host: Option<WeakEntity<AgentHost>>,
    _agent_host_subscription: Option<Subscription>,
    _workspace_subscription: Subscription,
    _home_subscription: Subscription,
    _first_boot_subscription: Option<Subscription>,
    theme_observer: ThemeObserver,
    _appearance_subscription: Subscription,
    _modal_subscriptions: Vec<Subscription>,
    renders: u64,
}

impl Shell {
    fn build(
        workspace: Entity<Workspace>,
        start: StartScreen,
        frames_remaining: Option<NonZeroU64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let router = KeyTargetRouter::install(window, cx);
        // UD13: `System` follows this window. The workspace takes the theme here as well,
        // since its observation of the global is not yet active when built with the window.
        theme::follow_appearance(window.appearance(), cx);
        let appearance_subscription = cx.observe_window_appearance(window, |_, window, cx| {
            theme::follow_appearance(window.appearance(), cx);
        });
        workspace.update(cx, |ws, cx| ws.apply_theme(cx));
        let (command_state, toast_layer) = {
            let ws = workspace.read(cx);
            (ws.command_state().cloned(), ws.toast_layer().cloned())
        };
        let command_state = command_state.unwrap_or_else(|| cx.new(|_| CommandState::default()));
        if let Some(active_theme) = cx.try_global::<ActiveTheme>().copied() {
            command_state.update(cx, |state, _| {
                state.theme = active_theme.choice;
            });
        }
        // Defer Home's disk scans until Home is actually entered (`UB1`: workspace and first-boot
        // launches pay no Home startup I/O; `apply_home_state` immediately refreshes on entry).
        let home = cx.new(|cx| HomeScreen::new_deferred(command_state, toast_layer, cx));

        let shell_weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            shell_weak
                .update(cx, |shell, cx| shell.handle_window_should_close(window, cx))
                .unwrap_or(true)
        });

        let workspace_subscription = cx.subscribe_in(
            &workspace,
            window,
            |shell, ws, event: &WorkspaceEvent, window, cx| {
                shell.on_workspace_event(ws, event, window, cx);
            },
        );
        let home_subscription =
            cx.subscribe_in(&home, window, |shell, _, event: &HomeEvent, window, cx| {
                shell.on_home_event(event, window, cx);
            });
        let modal = cx.new(|_| ModalLayer::default());

        let (first_boot, first_boot_subscription, initial_screen) = match start {
            StartScreen::FirstBoot => {
                let initial_prefs = cx.try_global::<Prefs>().cloned().unwrap_or_default();
                let fb = cx.new(|cx| FirstBootScreen::new(initial_prefs, cx));
                let sub = cx.subscribe_in(
                    &fb,
                    window,
                    |shell, _, event: &FirstBootEvent, window, cx| {
                        shell.on_first_boot_event(event, window, cx);
                    },
                );
                (Some(fb.clone()), Some(sub), Screen::FirstBoot(fb))
            }
            StartScreen::Home => (None, None, Screen::Home(home.clone())),
            StartScreen::Workspace => (None, None, Screen::Workspace(workspace.clone())),
        };

        let mut shell = Self {
            router,
            workspace: workspace.clone(),
            home: home.clone(),
            first_boot,
            screen: initial_screen,
            frames_remaining: matches!(start, StartScreen::FirstBoot | StartScreen::Home)
                .then_some(frames_remaining)
                .flatten(),
            modal,
            modal_kind: None,
            recovery_dialog: None,
            approval_dialog: None,
            agent_host: None,
            _agent_host_subscription: None,
            _workspace_subscription: workspace_subscription,
            _home_subscription: home_subscription,
            _first_boot_subscription: first_boot_subscription,
            theme_observer: ThemeObserver::default(),
            _appearance_subscription: appearance_subscription,
            _modal_subscriptions: Vec::new(),
            renders: 0,
        };

        match start {
            StartScreen::FirstBoot => {
                shell.apply_first_boot_state(window, cx);
            }
            StartScreen::Home => {
                shell.apply_home_state(window, cx);
                workspace.update(cx, |ws, cx| {
                    ws.open_pending_paths_in_background(window, cx);
                });
            }
            StartScreen::Workspace => {
                shell.apply_workspace_focus(&workspace, window, cx);
                workspace.update(cx, |workspace, cx| workspace.show_title(window, cx));
                shell.open_pending_recovery_if_any(&workspace, window, cx);
            }
        }
        shell
    }

    /// Installs the window's router, makes `workspace` the screen, wires close/quit and modal
    /// handlers, and focuses its sheet.
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(workspace, StartScreen::Workspace, None, window, cx)
    }

    /// Installs the window's router and opens on [`Screen::Home`] while keeping `workspace` ready
    /// for opening/creating documents (`UD15`, `U3.4`).
    pub fn new_on_home(
        workspace: Entity<Workspace>,
        frames_remaining: Option<NonZeroU64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(workspace, StartScreen::Home, frames_remaining, window, cx)
    }

    /// Installs the window's router and opens on [`Screen::FirstBoot`] while keeping `home` and
    /// `workspace` ready for after setup finishes (`UD15`, `U3.5`).
    pub fn new_on_first_boot(
        workspace: Entity<Workspace>,
        frames_remaining: Option<NonZeroU64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            workspace,
            StartScreen::FirstBoot,
            frames_remaining,
            window,
            cx,
        )
    }

    fn sync_workspace_router(&self, workspace: &Entity<Workspace>, cx: &mut App) {
        let canvas = workspace.read(cx).canvas().cloned();
        let workspace_focus = workspace.read(cx).focus_handle().cloned();
        if let Some(canvas) = &canvas {
            let canvas_focus = canvas.read(cx).focus_handle().clone();
            tab_order::configure_sheet_focus(&canvas_focus);
            let sheet = canvas.downgrade();
            self.router.update(cx, |router, _| {
                router.set_sheet_cancel(move |window, cx| {
                    let _ = sheet.update(cx, |canvas, cx| canvas.cancel(window, cx));
                });
                router.set_sheet_focus(&canvas_focus);
            });
        } else if let Some(focus) = workspace_focus {
            self.router.update(cx, |router, _| {
                router.set_sheet_cancel(|_, _| {});
                router.set_sheet_focus(&focus);
            });
        } else {
            self.router.update(cx, |router, _| {
                router.set_sheet_cancel(|_, _| {});
                router.clear_sheet_focus();
            });
        }
    }

    fn apply_workspace_focus(
        &self,
        workspace: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.sync_workspace_router(workspace, cx);
        let canvas = workspace.read(cx).canvas().cloned();
        if let Some(canvas) = &canvas {
            let focus = canvas.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        } else if let Some(focus) = workspace.read(cx).focus_handle().cloned() {
            window.focus(&focus, cx);
        }
    }

    fn apply_first_boot_state(&self, window: &mut Window, cx: &mut App) {
        self.workspace
            .update(cx, |ws, cx| ws.set_screen_kind(ScreenKind::FirstBoot, cx));
        let first_boot_focus = self
            .first_boot
            .as_ref()
            .map(|first_boot| first_boot.read(cx).focus_handle(cx));
        self.router.update(cx, |router, _| {
            router.set_sheet_cancel(|_, _| {});
            if let Some(focus) = &first_boot_focus {
                router.set_sheet_focus(focus);
            } else {
                router.clear_sheet_focus();
            }
        });
        window.set_window_title(title_bar::APP_NAME);
        if let Some(focus) = first_boot_focus {
            if !self.modal.read(cx).is_open() {
                window.focus(&focus, cx);
            } else {
                self.modal
                    .update(cx, |modal, _| modal.set_restore_focus(focus));
            }
        }
    }

    fn apply_home_state(&self, window: &mut Window, cx: &mut App) {
        self.workspace
            .update(cx, |ws, cx| ws.set_screen_kind(ScreenKind::Home, cx));
        let home_focus = self.home.read(cx).focus_handle(cx);
        self.router.update(cx, |router, _| {
            router.set_sheet_cancel(|_, _| {});
            router.set_sheet_focus(&home_focus);
        });
        self.home.update(cx, |home, cx| {
            home.refresh(cx);
            home.title_bar()
                .update(cx, |bar, cx| bar.set_document(None, false, window, cx));
        });
        if !self.modal.read(cx).is_open() {
            window.focus(&home_focus, cx);
        } else {
            self.modal
                .update(cx, |modal, _| modal.set_restore_focus(home_focus.clone()));
        }
    }

    pub fn router(&self) -> &Entity<KeyTargetRouter> {
        &self.router
    }

    pub fn home(&self) -> &Entity<HomeScreen> {
        &self.home
    }

    pub fn first_boot(&self) -> Option<&Entity<FirstBootScreen>> {
        self.first_boot.as_ref()
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    pub fn workspace(&self) -> Option<&Entity<Workspace>> {
        match &self.screen {
            Screen::Workspace(workspace) => Some(workspace),
            Screen::FirstBoot(_) | Screen::Home(_) => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn workspace_entity(&self) -> &Entity<Workspace> {
        &self.workspace
    }

    pub fn modal_layer(&self) -> &Entity<ModalLayer> {
        &self.modal
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Switches the active screen to [`Screen::Home`], keeping open documents intact (`UD15`).
    pub fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Workspace::close_overlays(&self.workspace, window, cx);
        self.screen = Screen::Home(self.home.clone());
        self.apply_home_state(window, cx);
        cx.notify();
    }

    /// Switches the active screen to [`Screen::Workspace`].
    pub fn show_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.home.update(cx, |home, cx| home.close_overlays(cx));
        self.screen = Screen::Workspace(self.workspace.clone());
        let ws = self.workspace.clone();
        ws.update(cx, |ws, cx| {
            ws.set_screen_kind(ScreenKind::Workspace, cx);
            ws.sync_active_ui(Some(window), cx);
        });
        if !self.modal.read(cx).is_open() {
            self.apply_workspace_focus(&ws, window, cx);
        } else {
            self.sync_workspace_router(&ws, cx);
            if let Some(target) = self.router.read(cx).sheet_focus() {
                self.modal
                    .update(cx, |modal, _| modal.set_restore_focus(target));
            }
        }
        cx.notify();
    }

    /// `auto_approve` is the host's current flag: the observer only sees later changes, and the
    /// host is mid-update here, so it cannot be read.
    pub(crate) fn attach_agent_host(
        &mut self,
        host: &Entity<AgentHost>,
        auto_approve: bool,
        cx: &mut Context<Self>,
    ) {
        self.agent_host = Some(host.downgrade());
        self.workspace
            .update(cx, |ws, cx| ws.attach_agent_host(host, cx));
        self._agent_host_subscription = Some(cx.observe(host, |shell, host, cx| {
            let on = host.read(cx).any_tier1_auto_approve();
            shell.sync_agent_auto_approve(on, cx);
        }));
        self.sync_agent_auto_approve(auto_approve, cx);
    }

    /// Feeds `CommandState::agent_auto_approve`, notifying only when it changes (UINV5, A4.6).
    fn sync_agent_auto_approve(&self, on: bool, cx: &mut Context<Self>) {
        let Some(state) = self.workspace.read(cx).command_state().cloned() else {
            return;
        };
        if state.read(cx).agent_auto_approve != on {
            state.update(cx, |state, cx| {
                state.agent_auto_approve = on;
                cx.notify();
            });
        }
    }

    /// Tools > Ask Before Agent Edits: every session asks again from its next edit (AQ7, A4.6).
    fn ask_before_agent_edits(&mut self, cx: &mut Context<Self>) {
        if !self.action_enabled("tools.ask_before_agent_edits", cx) {
            return;
        }
        if let Some(host) = self.agent_host.as_ref().and_then(WeakEntity::upgrade) {
            host.update(cx, |host, cx| host.clear_tier1_auto_approve(cx));
        }
    }

    /// Returns `true` when any modal dialog (including [`AgentApprovalDialog`]) is open.
    pub fn has_open_modal(&self, cx: &App) -> bool {
        self.modal.read(cx).is_open()
    }

    /// Returns `true` while the first-boot onboarding screen is active.
    pub fn is_first_boot(&self) -> bool {
        matches!(self.screen, Screen::FirstBoot(_))
    }

    fn schedule_approval_pump(&self, _window: &mut Window, cx: &mut App) {
        let Some(host) = self.agent_host.clone() else {
            return;
        };
        cx.spawn(async move |cx| {
            let _ = host.update(cx, |host, cx| {
                if host.has_pending_approvals() {
                    host.pump_approvals(cx);
                }
            });
        })
        .detach();
    }

    /// Opens `dialog` in the top-right inset of `ModalLayer` (`mcp-plan.md` §11.6.4).
    pub fn open_agent_approval_dialog(
        &mut self,
        ws: &Entity<Workspace>,
        dialog: Entity<AgentApprovalDialog>,
        on_cancel: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prepare_for_modal(ws, window, cx);
        let focus = dialog.read(cx).default_focus().clone();
        self.modal_kind = Some(ModalKind::AgentApproval);
        self.approval_dialog = Some(dialog.clone());
        self._modal_subscriptions.clear();
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog_at(
                dialog.into(),
                focus,
                ModalPlacement::TopRightInset,
                on_cancel,
                window,
                cx,
            );
        });
    }

    pub(crate) fn close_agent_approval_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal_kind == Some(ModalKind::AgentApproval) {
            self.close_modal(window, cx);
        }
    }

    fn defer_agent_approval_for_urgent_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal_kind != Some(ModalKind::AgentApproval) {
            return;
        }
        self.modal_kind = None;
        self.approval_dialog = None;
        self._modal_subscriptions.clear();
        self.modal
            .update(cx, |modal, cx| modal.close_and_restore(window, cx));
        if let Some(host) = self.agent_host.as_ref().and_then(WeakEntity::upgrade) {
            host.update(cx, |host, cx| {
                host.defer_active_approval_for_urgent_modal(cx);
            });
        }
    }

    fn reject_agent_approvals_for_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_kind == Some(ModalKind::AgentApproval) {
            self.modal_kind = None;
            self.approval_dialog = None;
            self._modal_subscriptions.clear();
            self.modal
                .update(cx, |modal, cx| modal.close_and_restore(window, cx));
        }
        if let Some(host) = self.agent_host.as_ref().and_then(WeakEntity::upgrade) {
            host.update(cx, |host, cx| host.reject_all_approvals_for_quit(cx));
        }
    }

    fn handle_window_should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.modal_kind == Some(ModalKind::AgentApproval) {
            self.reject_agent_approvals_for_quit(window, cx);
        }
        if self.modal.read(cx).is_open() {
            return false;
        }
        let ws = self.workspace.clone();
        let dirty = ws.read(cx).dirty_documents(cx);
        if dirty.is_empty() {
            ws.update(cx, |ws, cx| ws.persist_state_on_close(window, cx));
            return true;
        }
        ws.update(cx, |ws, cx| ws.prompt_quit_dirty(&dirty, cx));
        false
    }

    fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.modal_kind = None;
        self.recovery_dialog = None;
        self.approval_dialog = None;
        self._modal_subscriptions.clear();
        self.modal
            .update(cx, |modal, cx| modal.close_and_restore(window, cx));
        self.schedule_approval_pump(window, cx);
    }

    fn prepare_for_modal(&self, ws: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
        Workspace::close_overlays(ws, window, cx);
        self.home.update(cx, |home, cx| home.close_overlays(cx));
        if let Some(canvas) = ws.read(cx).canvas().cloned()
            && matches!(
                canvas.read(cx).tool_state(cx),
                ToolState::Dragging(_) | ToolState::DraggingSegment(_) | ToolState::ZoomingArea(_)
            )
        {
            canvas.update(cx, |canvas, cx| {
                canvas.cancel(window, cx);
            });
        }
    }

    fn open_error_dialog(
        &mut self,
        ws: &Entity<Workspace>,
        error_id: u64,
        report: FileErrorReport,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prepare_for_modal(ws, window, cx);
        let dialog = cx.new(|cx| ErrorDialog::new(report, cx));
        let focus = dialog.read(cx).default_focus().clone();
        let ws_sub = ws.clone();
        let sub = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, event: &ErrorDialogEvent, window, cx| {
                shell.close_modal(window, cx);
                ws_sub.update(cx, |ws, cx| {
                    ws.resolve_file_error(event.action, window, cx);
                });
                shell.drain_next_modal(&ws_sub, window, cx);
            },
        );
        let shell_cancel = cx.weak_entity();
        let ws_cancel = ws.clone();
        self.modal_kind = Some(ModalKind::Error(error_id));
        self._modal_subscriptions = vec![sub];
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog(
                dialog.into(),
                focus,
                move |window, cx| {
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.close_modal(window, cx);
                    });
                    ws_cancel.update(cx, |ws, cx| {
                        ws.resolve_file_error(ErrorAction::Cancel, window, cx);
                    });
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.drain_next_modal(&ws_cancel, window, cx);
                    });
                },
                window,
                cx,
            );
        });
    }

    /// Reports that no folder picker is available (`UD11`, `UG4`). The report belongs to Home, not
    /// to the workspace's queue of file errors.
    fn open_picker_error_dialog(
        &mut self,
        report: FileErrorReport,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = self.workspace.clone();
        if self.modal.read(cx).is_open() {
            ws.update(cx, |ws, cx| {
                ws.push_toast(ToastKind::Warning, report.title, report.detail, cx);
            });
            return;
        }
        self.prepare_for_modal(&ws, window, cx);
        let dialog = cx.new(|cx| ErrorDialog::new(report, cx));
        let focus = dialog.read(cx).default_focus().clone();
        let ws_sub = ws.clone();
        let sub = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, _: &ErrorDialogEvent, window, cx| {
                shell.close_modal(window, cx);
                shell.drain_next_modal(&ws_sub, window, cx);
            },
        );
        let shell_cancel = cx.weak_entity();
        self.modal_kind = Some(ModalKind::FolderPickerError);
        self._modal_subscriptions = vec![sub];
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog(
                dialog.into(),
                focus,
                move |window, cx| {
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.close_modal(window, cx);
                        shell.drain_next_modal(&ws, window, cx);
                    });
                },
                window,
                cx,
            );
        });
    }

    fn drain_next_modal(
        &mut self,
        ws: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_front_workspace_error(ws, window, cx);
        if !self.modal.read(cx).is_open() {
            self.open_pending_recovery_if_any(ws, window, cx);
        }
    }

    fn open_front_workspace_error(
        &mut self,
        ws: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.read(cx).is_open() {
            return;
        }
        let Some((error_id, report)) = ws
            .read(cx)
            .front_file_error()
            .map(|(id, report)| (id, report.clone()))
        else {
            return;
        };
        self.open_error_dialog(ws, error_id, report, window, cx);
    }

    fn resolve_unsaved(
        ws: &Entity<Workspace>,
        kind: ModalKind,
        choice: UnsavedChoice,
        window: &mut Window,
        cx: &mut App,
    ) {
        ws.update(cx, |ws, cx| match kind {
            ModalKind::CloseDirty => ws.resolve_close_dirty(choice, window, cx),
            ModalKind::QuitDirty => ws.resolve_quit(choice, window, cx),
            ModalKind::Error(_)
            | ModalKind::FolderPickerError
            | ModalKind::NewProject
            | ModalKind::RecoveryOffer { .. }
            | ModalKind::ComponentWizard
            | ModalKind::ComponentBrowser
            | ModalKind::Preferences
            | ModalKind::Shortcuts
            | ModalKind::About
            | ModalKind::AgentApproval => {}
        });
    }

    fn open_pending_recovery_if_any(
        &mut self,
        ws: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal.read(cx).is_open() {
            return;
        }
        // UD9: Home already renders recovery cards inline, and First boot completes before Home
        // shows recovery; never open the workspace-only modal RecoveryDialog on either screen.
        if matches!(self.screen, Screen::FirstBoot(_)) {
            return;
        }
        if matches!(self.screen, Screen::Home(_)) {
            self.home.update(cx, |home, cx| home.refresh(cx));
            return;
        }
        let entries = ws.read(cx).pending_recovery().to_vec();
        if !entries.is_empty() {
            self.open_recovery_dialog(ws, entries, window, cx);
        }
    }

    fn open_recovery_dialog(
        &mut self,
        ws: &Entity<Workspace>,
        entries: Vec<RecoveryEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entries.is_empty() {
            return;
        }
        if matches!(self.modal_kind, Some(ModalKind::RecoveryOffer { .. }))
            && let Some(dialog) = &self.recovery_dialog
        {
            let unchanged = dialog.read(cx).entries() == entries;
            if !unchanged {
                dialog.update(cx, |dialog, cx| dialog.set_entries(entries, window, cx));
            }
            return;
        }
        if self.modal.read(cx).is_open() {
            return;
        }
        self.prepare_for_modal(ws, window, cx);
        let dialog = cx.new(|cx| RecoveryDialog::new(entries, cx));
        let focus = dialog.read(cx).default_focus().clone();
        let ws_sub = ws.clone();
        let sub = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, event: &RecoveryDialogEvent, window, cx| {
                shell.handle_recovery_action(&ws_sub, &event.action, window, cx);
            },
        );
        let shell_cancel = cx.weak_entity();
        let ws_cancel = ws.clone();
        self.modal_kind = Some(ModalKind::RecoveryOffer { restored: false });
        self.recovery_dialog = Some(dialog.clone());
        self._modal_subscriptions = vec![sub];
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog(
                dialog.into(),
                focus,
                move |window, cx| {
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.handle_recovery_action(
                            &ws_cancel,
                            &RecoveryAction::Later,
                            window,
                            cx,
                        );
                    });
                },
                window,
                cx,
            );
        });
    }

    fn handle_recovery_action(
        &mut self,
        ws: &Entity<Workspace>,
        action: &RecoveryAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            RecoveryAction::Restore(id) => {
                if let Some(ModalKind::RecoveryOffer { restored }) = &mut self.modal_kind {
                    *restored = true;
                }
                let id = id.clone();
                ws.update(cx, |ws, cx| ws.restore_recovery(&id, window, cx));
            }
            RecoveryAction::Discard(id) => {
                let id = id.clone();
                ws.update(cx, |ws, cx| ws.discard_recovery(&id, cx));
            }
            RecoveryAction::RestoreAll => {
                if let Some(ModalKind::RecoveryOffer { restored }) = &mut self.modal_kind {
                    *restored = true;
                }
                ws.update(cx, |ws, cx| ws.restore_all_recovery(window, cx));
            }
            RecoveryAction::DiscardAll => {
                ws.update(cx, |ws, cx| ws.discard_all_recovery(cx));
            }
            RecoveryAction::Later => {
                ws.update(cx, |ws, cx| ws.dismiss_recovery_offer(cx));
            }
        }
        let remaining = ws.read(cx).pending_recovery().to_vec();
        if remaining.is_empty() {
            if let Some(ModalKind::RecoveryOffer { restored }) = self.modal_kind {
                self.finish_recovery_modal(ws, restored, window, cx);
            }
        } else if let Some(dialog) = &self.recovery_dialog {
            let unchanged = dialog.read(cx).entries() == remaining;
            if !unchanged {
                dialog.update(cx, |dialog, cx| dialog.set_entries(remaining, window, cx));
            }
        }
    }

    fn finish_recovery_modal(
        &mut self,
        ws: &Entity<Workspace>,
        restored: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_modal(window, cx);
        if restored {
            if matches!(self.screen, Screen::Home(_)) {
                let focus = self.home.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            } else if let Some(canvas) = ws.read(cx).canvas().cloned() {
                let focus = canvas.read(cx).focus_handle().clone();
                window.focus(&focus, cx);
            } else if let Some(focus) = ws.read(cx).focus_handle().cloned() {
                window.focus(&focus, cx);
            }
        }
        self.open_front_workspace_error(ws, window, cx);
    }

    fn open_unsaved_dialog(
        &mut self,
        ws: &Entity<Workspace>,
        kind: ModalKind,
        dialog: Entity<UnsavedDialog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prepare_for_modal(ws, window, cx);
        let focus = dialog.read(cx).default_focus().clone();
        let ws_sub = ws.clone();
        let sub = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, event: &UnsavedDialogEvent, window, cx| {
                shell.close_modal(window, cx);
                Self::resolve_unsaved(&ws_sub, kind, event.choice, window, cx);
                shell.drain_next_modal(&ws_sub, window, cx);
            },
        );
        let shell_cancel = cx.weak_entity();
        let ws_cancel = ws.clone();
        self.modal_kind = Some(kind);
        self._modal_subscriptions = vec![sub];
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog(
                dialog.into(),
                focus,
                move |window, cx| {
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.close_modal(window, cx);
                    });
                    Self::resolve_unsaved(&ws_cancel, kind, UnsavedChoice::Cancel, window, cx);
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.drain_next_modal(&ws_cancel, window, cx);
                    });
                },
                window,
                cx,
            );
        });
    }

    fn action_enabled(&self, id: &str, cx: &App) -> bool {
        let Some(spec) = action_spec(id) else {
            return false;
        };
        let state = self
            .workspace
            .read(cx)
            .command_state()
            .map(|s| *s.read(cx))
            .unwrap_or_default();
        (spec.enabled)(&state)
    }

    /// View > Theme and [`SetTheme`] (UD13): switches at once and stores the preference
    /// (UD14).
    fn set_theme_choice(&mut self, choice: ThemeChoice, cx: &mut Context<Self>) {
        if !self.action_enabled("view.theme.graphite", cx) {
            return;
        }
        let mut next = cx.try_global::<Prefs>().cloned().unwrap_or_default();
        if next.theme != choice {
            next.theme = choice;
            let ws = self.workspace.clone();
            self.apply_preferences_change(&ws, next, cx);
        }
        theme::set_choice(choice, cx);
    }

    fn apply_preferences_change(
        &mut self,
        ws: &Entity<Workspace>,
        next: Prefs,
        cx: &mut Context<Self>,
    ) {
        let previous = cx.try_global::<Prefs>().map(|prefs| prefs.theme);
        if previous.unwrap_or_default() != next.theme {
            theme::set_choice(next.theme, cx);
        }
        cx.set_global(next);
        ws.update(cx, |ws, cx| ws.sync_autosave_prefs(cx));
        self.schedule_prefs_save(ws.clone(), cx);
    }

    fn schedule_prefs_save(&mut self, ws: Entity<Workspace>, cx: &mut Context<Self>) {
        schedule_prefs_save_app(ws, cx);
    }

    /// Opens the modal Preferences dialog (`UD14`, `UINV5`, `UINV13`).
    pub fn open_preferences_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.read(cx).is_open() || !self.action_enabled("file.preferences", cx) {
            return;
        }
        let ws = self.workspace.clone();
        self.prepare_for_modal(&ws, window, cx);
        let current = cx.try_global::<Prefs>().cloned().unwrap_or_default();
        let dialog = cx.new(|cx| PreferencesDialog::new(current, window, cx));
        let focus = dialog.read(cx).default_focus().clone();
        let ws_sub = ws.clone();
        let sub = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, event: &PreferencesDialogEvent, window, cx| match event {
                PreferencesDialogEvent::Changed(next) => {
                    shell.apply_preferences_change(&ws_sub, next.clone(), cx);
                }
                PreferencesDialogEvent::Close => {
                    shell.close_modal(window, cx);
                    shell.drain_next_modal(&ws_sub, window, cx);
                }
            },
        );
        let shell_cancel = cx.weak_entity();
        let ws_cancel = ws;
        self.modal_kind = Some(ModalKind::Preferences);
        self._modal_subscriptions = vec![sub];
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog(
                dialog.into(),
                focus,
                move |window, cx| {
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.close_modal(window, cx);
                        shell.drain_next_modal(&ws_cancel, window, cx);
                    });
                },
                window,
                cx,
            );
        });
    }

    /// Opens the modal searchable Component Library Browser (`PD7`, `UD5`, `UINV5`, `UINV13`).
    pub fn open_component_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.read(cx).is_open() || !self.action_enabled("place.browse_components", cx) {
            return;
        }
        let ws = self.workspace.clone();
        self.prepare_for_modal(&ws, window, cx);
        let dialog = cx.new(|cx| crate::dialogs::ComponentBrowserDialog::new(window, cx));
        let focus = dialog.read(cx).default_focus(cx);
        let ws_sub = ws.clone();
        let sub = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, event: &crate::dialogs::ComponentBrowserEvent, window, cx| {
                shell.close_modal(window, cx);
                if let crate::dialogs::ComponentBrowserEvent::Place(source_id) = event {
                    let source = std::sync::Arc::clone(source_id);
                    ws_sub.update(cx, |ws, cx| ws.place_catalog_part(source, window, cx));
                }
                shell.drain_next_modal(&ws_sub, window, cx);
            },
        );
        let shell_cancel = cx.weak_entity();
        let ws_cancel = ws;
        self.modal_kind = Some(ModalKind::ComponentBrowser);
        self._modal_subscriptions = vec![sub];
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog_at(
                dialog.into(),
                focus,
                ModalPlacement::FloatingTop,
                move |window, cx| {
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.close_modal(window, cx);
                        shell.drain_next_modal(&ws_cancel, window, cx);
                    });
                },
                window,
                cx,
            );
        });
    }

    /// Opens the modal component wizard dialog (`UD3`, `UINV5`, `UINV13`).
    fn open_component_wizard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.read(cx).is_open() || !self.action_enabled("tools.create_component", cx) {
            return;
        }
        let ws = self.workspace.clone();
        self.prepare_for_modal(&ws, window, cx);
        let dir = ws
            .read(cx)
            .active_document()
            .and_then(|doc| doc.read(cx).path())
            .and_then(std::path::Path::parent)
            .map(std::path::Path::to_path_buf);
        let dialog = cx.new(|cx| {
            let mut wizard = crate::dialogs::wizard::Wizard::new(cx);
            wizard.set_export_dir(dir);
            wizard
        });
        let focus = dialog.read(cx).default_focus(cx);
        let ws_sub = ws.clone();
        let sub = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, _: &crate::dialogs::wizard::Closed, window, cx| {
                shell.close_modal(window, cx);
                shell.drain_next_modal(&ws_sub, window, cx);
            },
        );
        let wizard_cancel = dialog.downgrade();
        let shell_cancel = cx.weak_entity();
        let ws_cancel = ws;
        self.modal_kind = Some(ModalKind::ComponentWizard);
        self._modal_subscriptions = vec![sub];
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog(
                dialog.into(),
                focus,
                move |window, cx| {
                    if wizard_cancel
                        .upgrade()
                        .is_some_and(|w| w.read(cx).is_busy())
                    {
                        return;
                    }
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.close_modal(window, cx);
                        shell.drain_next_modal(&ws_cancel, window, cx);
                    });
                },
                window,
                cx,
            );
        });
    }

    /// Opens the modal Keyboard Shortcuts reference dialog (`UD3`, `UINV5`, `UINV13`).
    pub fn open_shortcuts_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.read(cx).is_open() || !self.action_enabled("help.shortcuts", cx) {
            return;
        }
        let ws = self.workspace.clone();
        self.prepare_for_modal(&ws, window, cx);
        let dialog = cx.new(ShortcutsDialog::new);
        let focus = dialog.read(cx).default_focus().clone();
        let ws_sub = ws.clone();
        let sub = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, _: &ShortcutsDialogEvent, window, cx| {
                shell.close_modal(window, cx);
                shell.drain_next_modal(&ws_sub, window, cx);
            },
        );
        let shell_cancel = cx.weak_entity();
        let ws_cancel = ws;
        self.modal_kind = Some(ModalKind::Shortcuts);
        self._modal_subscriptions = vec![sub];
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog(
                dialog.into(),
                focus,
                move |window, cx| {
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.close_modal(window, cx);
                        shell.drain_next_modal(&ws_cancel, window, cx);
                    });
                },
                window,
                cx,
            );
        });
    }

    /// Opens the modal About Omnia dialog (`UD5`, `UINV5`, `UINV13`).
    pub fn open_about_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.read(cx).is_open() || !self.action_enabled("help.about", cx) {
            return;
        }
        let ws = self.workspace.clone();
        self.prepare_for_modal(&ws, window, cx);
        let dialog = cx.new(AboutDialog::new);
        let focus = dialog.read(cx).default_focus().clone();
        let ws_sub = ws.clone();
        let sub = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, _: &AboutDialogEvent, window, cx| {
                shell.close_modal(window, cx);
                shell.drain_next_modal(&ws_sub, window, cx);
            },
        );
        let shell_cancel = cx.weak_entity();
        let ws_cancel = ws;
        self.modal_kind = Some(ModalKind::About);
        self._modal_subscriptions = vec![sub];
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog(
                dialog.into(),
                focus,
                move |window, cx| {
                    let _ = shell_cancel.update(cx, |shell, cx| {
                        shell.close_modal(window, cx);
                        shell.drain_next_modal(&ws_cancel, window, cx);
                    });
                },
                window,
                cx,
            );
        });
    }

    fn on_workspace_event(
        &mut self,
        ws: &Entity<Workspace>,
        event: &WorkspaceEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            WorkspaceEvent::FileError(_) => {
                self.defer_agent_approval_for_urgent_modal(window, cx);
                self.open_front_workspace_error(ws, window, cx);
            }
            WorkspaceEvent::FileErrorDismissed(dismissed_id) => {
                if self.modal_kind == Some(ModalKind::Error(*dismissed_id)) {
                    self.close_modal(window, cx);
                    self.drain_next_modal(ws, window, cx);
                }
                if matches!(self.screen, Screen::Home(_)) {
                    self.home.update(cx, |home, cx| home.refresh(cx));
                }
            }
            WorkspaceEvent::CloseDirty(doc) => {
                self.defer_agent_approval_for_urgent_modal(window, cx);
                if self.modal.read(cx).is_open() {
                    ws.update(cx, |ws, _| ws.clear_pending_close_dirty());
                    return;
                }
                let items = ws.read(cx).unsaved_items(std::slice::from_ref(doc), cx);
                let item = items.into_iter().next().unwrap_or_else(|| {
                    let d = doc.read(cx);
                    crate::dialogs::UnsavedItem {
                        name: d.name().clone(),
                        path: d.path().map(std::path::Path::to_path_buf),
                    }
                });
                let dialog = cx.new(|cx| UnsavedDialog::single(item, cx));
                self.open_unsaved_dialog(ws, ModalKind::CloseDirty, dialog, window, cx);
            }
            WorkspaceEvent::CloseDirtyCleared => {
                if self.modal_kind == Some(ModalKind::CloseDirty) {
                    self.close_modal(window, cx);
                    if matches!(self.screen, Screen::Home(_)) {
                        let focus = self.home.read(cx).focus_handle(cx);
                        window.focus(&focus, cx);
                    } else if let Some(canvas) = ws.read(cx).canvas().cloned() {
                        let focus = canvas.read(cx).focus_handle().clone();
                        window.focus(&focus, cx);
                    } else if let Some(focus) = ws.read(cx).focus_handle().cloned() {
                        window.focus(&focus, cx);
                    }
                    self.open_front_workspace_error(ws, window, cx);
                }
            }
            WorkspaceEvent::QuitDirty(items) => {
                if self.modal_kind == Some(ModalKind::AgentApproval) {
                    self.reject_agent_approvals_for_quit(window, cx);
                }
                if self.modal.read(cx).is_open() {
                    ws.update(cx, |ws, _| ws.clear_pending_quit());
                    return;
                }
                let dialog = cx.new(|cx| UnsavedDialog::multiple(items.clone(), cx));
                self.open_unsaved_dialog(ws, ModalKind::QuitDirty, dialog, window, cx);
            }
            WorkspaceEvent::RecoveryOffer(entries) => {
                // UD9: Home displays recovery cards directly; only open the modal RecoveryDialog
                // when on the Workspace screen.
                if matches!(self.screen, Screen::Home(_)) {
                    self.home.update(cx, |home, cx| home.refresh(cx));
                } else if matches!(self.screen, Screen::Workspace(_)) {
                    self.open_recovery_dialog(ws, entries.clone(), window, cx);
                }
            }
            WorkspaceEvent::RecoveryOfferCleared => {
                if let Some(ModalKind::RecoveryOffer { restored }) = self.modal_kind {
                    self.finish_recovery_modal(ws, restored, window, cx);
                }
            }
            WorkspaceEvent::ShowHome => {
                if !matches!(self.screen, Screen::Home(_)) {
                    self.show_home(window, cx);
                }
            }
            WorkspaceEvent::ShowWorkspace => {
                if !matches!(self.screen, Screen::Workspace(_)) {
                    self.show_workspace(window, cx);
                }
            }
            WorkspaceEvent::RecentFilesChanged => {
                if matches!(self.screen, Screen::Home(_)) {
                    self.home.update(cx, |home, cx| home.refresh(cx));
                }
            }
        }
    }

    fn on_first_boot_event(
        &mut self,
        event: &FirstBootEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.screen, Screen::FirstBoot(_)) {
            return;
        }
        match event {
            FirstBootEvent::Accept(prefs) => {
                let prefs = prefs.clone();
                theme::set_choice(prefs.theme, cx);
                let ws = self.workspace.clone();
                self.apply_preferences_change(&ws, prefs, cx);
                self.first_boot = None;
                self._first_boot_subscription = None;
                self.show_home(window, cx);
            }
        }
    }

    /// Asks for a folder with the native picker and saves it as a project (`UD26`, `UG4`).
    fn prompt_for_project_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add Folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(picked) = picked.await else {
                return;
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.on_project_folder_picked(picked, window, cx);
            });
        })
        .detach();
    }

    pub(crate) fn on_project_folder_picked(
        &mut self,
        picked: gpui::Result<Option<Vec<PathBuf>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match picked {
            Ok(folders) => {
                for folder in folders.into_iter().flatten() {
                    self.add_project(folder, cx);
                }
            }
            Err(err) => {
                let error = FileError::PickerUnavailable(err.to_string());
                self.open_picker_error_dialog(FileErrorReport::for_picker(error), window, cx);
            }
        }
    }

    /// Saves `folder` as a project unless it is one already, perhaps under another name. That is
    /// decided in the background, since any of the folders may be on a slow drive (`UB1`).
    fn add_project(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(list) = this.update(cx, |_, cx| cx.default_global::<ProjectList>().clone())
                else {
                    return;
                };
                let (checked, wanted) = (list.clone(), folder.clone());
                let saved = cx
                    .background_executor()
                    .spawn(async move { project_list::find_saved(&checked, &wanted) })
                    .await;
                let done = this.update(cx, |shell, cx| {
                    // Another folder was added or removed meanwhile, so the answer may be wrong.
                    if *cx.default_global::<ProjectList>() != list {
                        return false;
                    }
                    shell.finish_adding_project(folder.clone(), saved, cx);
                    true
                });
                if !matches!(done, Ok(false)) {
                    return;
                }
            }
        })
        .detach();
    }

    fn finish_adding_project(
        &mut self,
        folder: PathBuf,
        saved: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let (kind, title, detail) = if let Some(saved) = saved {
            let detail = saved.display().to_string();
            (ToastKind::Info, "Already a project.", detail)
        } else {
            match cx.default_global::<ProjectList>().add(folder) {
                Ok(_) => return self.projects_changed(cx),
                Err(err) => (
                    ToastKind::Warning,
                    "Could not add the folder.",
                    err.to_string(),
                ),
            }
        };
        self.workspace.update(cx, |ws, cx| {
            ws.push_toast(kind, title, Some(detail.into()), cx);
        });
    }

    /// Opens the New project dialog (`UD26`).
    pub fn open_new_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.read(cx).is_open() || !self.action_enabled("file.new_project", cx) {
            return;
        }
        let ws = self.workspace.clone();
        self.prepare_for_modal(&ws, window, cx);
        // Beside the project added last, if there is one.
        let location = cx
            .try_global::<ProjectList>()
            .and_then(|list| list.entries().last()?.path.parent().map(PathBuf::from))
            .or_else(default_location);
        let dialog = cx.new(|cx| NewProjectDialog::new(location.as_deref(), window, cx));
        let focus = dialog.read(cx).default_focus(cx);
        let sub = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, event: &NewProjectDialogEvent, window, cx| {
                shell.close_modal(window, cx);
                if let NewProjectDialogEvent::Created(folder) = event {
                    shell.on_project_created(folder.clone(), window, cx);
                }
                shell.drain_next_modal(&ws, window, cx);
            },
        );
        let cancelled = dialog.downgrade();
        self.modal_kind = Some(ModalKind::NewProject);
        self._modal_subscriptions = vec![sub];
        self.modal.update(cx, |modal, cx| {
            modal.open_dialog(
                dialog.into(),
                focus,
                move |_, cx| {
                    let _ = cancelled.update(cx, |dialog, cx| dialog.cancel(cx));
                },
                window,
                cx,
            );
        });
    }

    /// Saves the new folder as a project and shows it on Home, where a design started now belongs
    /// to it.
    fn on_project_created(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.screen, Screen::Home(_)) {
            self.show_home(window, cx);
        }
        self.home
            .update(cx, |home, cx| home.clear_filters(window, cx));
        // The button that opened the dialog is not on the project's view.
        self.home.focus_handle(cx).focus(window, cx);
        // Listed before anything slow, so that quitting now does not lose it.
        match cx.default_global::<ProjectList>().add(folder.clone()) {
            Ok(added) => {
                self.projects_changed(cx);
                self.home
                    .update(cx, |home, cx| home.show_saved_project(folder.clone(), cx));
                if added {
                    self.merge_created_project(folder, cx);
                }
            }
            Err(err) => self.workspace.update(cx, |ws, cx| {
                ws.push_toast(
                    ToastKind::Warning,
                    "Could not add the folder.",
                    Some(err.to_string().into()),
                    cx,
                );
            }),
        }
    }

    /// Forgets the created `folder` again if it is a saved project under another name: one whose
    /// folder had gone, created again. Checked in the background, as in [`Self::add_project`].
    fn merge_created_project(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let mut others = cx.default_global::<ProjectList>().clone();
        others.remove(&folder);
        cx.spawn(async move |this, cx| {
            let created = folder.clone();
            let saved = cx
                .background_executor()
                .spawn(async move { project_list::find_saved(&others, &created) })
                .await;
            let Some(saved) = saved else {
                return;
            };
            let _ = this.update(cx, |shell, cx| {
                let list = cx.default_global::<ProjectList>();
                // Either may have been removed meanwhile.
                if !list.contains(&saved) || !list.remove(&folder) {
                    return;
                }
                let shown = shell.home.read(cx).selected_project() == Some(folder.as_path());
                shell.projects_changed(cx);
                if shown {
                    shell
                        .home
                        .update(cx, |home, cx| home.show_saved_project(saved, cx));
                }
            });
        })
        .detach();
    }

    /// Saves the changed [`ProjectList`] and shows it. Home reads it again whenever it is shown.
    fn projects_changed(&mut self, cx: &mut Context<Self>) {
        project_list::save_projects(self.workspace.downgrade(), cx);
        if matches!(self.screen, Screen::Home(_)) {
            self.home.update(cx, |home, cx| home.refresh(cx));
        }
    }

    fn on_home_event(&mut self, event: &HomeEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ws = self.workspace.clone();
        match event {
            HomeEvent::OpenSettings => self.open_preferences_dialog(window, cx),
            HomeEvent::NewDesign => {
                let folder = self.home.read(cx).new_design_folder();
                ws.update(cx, |ws, cx| {
                    ws.new_document_in(folder, window, cx);
                });
            }
            HomeEvent::OpenPrompt => {
                ws.update(cx, |ws, cx| ws.open_prompt(window, cx));
            }
            HomeEvent::OpenPaths(paths) => {
                ws.update(cx, |ws, cx| ws.open_paths(paths.clone(), window, cx));
            }
            HomeEvent::OpenRecent(path) => {
                ws.update(cx, |ws, cx| ws.open_recent_path(path.clone(), window, cx));
            }
            HomeEvent::OpenRecentIndex(index) => {
                ws.update(cx, |ws, cx| ws.open_recent_index(*index, window, cx));
            }
            HomeEvent::RestoreRecovery(entry) => {
                ws.update(cx, |ws, cx| {
                    ws.restore_entry_from_home(entry.clone(), window, cx);
                });
            }
            HomeEvent::DiscardRecovery(entry) => {
                self.home
                    .update(cx, |home, cx| home.remove_recovery_entry(&entry.id, cx));
                ws.update(cx, |ws, cx| {
                    ws.discard_recovery_entry_from_home(entry.clone(), cx);
                });
            }
            HomeEvent::RemoveRecent(path) => {
                ws.update(cx, |ws, cx| ws.remove_recent_path(path, cx));
                self.home.update(cx, |home, cx| home.refresh(cx));
            }
            HomeEvent::NewProject => self.open_new_project_dialog(window, cx),
            HomeEvent::AddFolder => self.prompt_for_project_folder(window, cx),
            HomeEvent::AddProject(path) => {
                // The folder's button goes away once it is saved.
                self.home.focus_handle(cx).focus(window, cx);
                self.add_project(path.clone(), cx);
            }
            HomeEvent::RemoveProject(path) => {
                self.home.focus_handle(cx).focus(window, cx);
                if cx.default_global::<ProjectList>().remove(path) {
                    self.projects_changed(cx);
                }
            }
            HomeEvent::OpenTemplate(tpl) => {
                ws.update(cx, |ws, cx| {
                    ws.open_template(tpl.title.clone(), tpl.bytes, window, cx);
                });
            }
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        if matches!(self.screen, Screen::FirstBoot(_) | Screen::Home(_))
            && let Some(remaining) = self.frames_remaining
        {
            self.frames_remaining = NonZeroU64::new(remaining.get() - 1);
            if self.frames_remaining.is_some() {
                window.request_animation_frame();
            } else {
                window.on_next_frame(|_, cx| cx.quit());
            }
        }
        let active = self.theme_observer.theme(cx);
        let modal_open = self.modal.read(cx).is_open();
        let mut root =
            KeyTargetRouter::attach(&self.router, div().key_context(KeyContext::Shell.as_str()));
        if !modal_open {
            if self.agent_host.is_some() {
                root = root
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.schedule_approval_pump(window, cx)),
                    )
                    .on_mouse_up(
                        MouseButton::Middle,
                        cx.listener(|this, _, window, cx| this.schedule_approval_pump(window, cx)),
                    )
                    .on_key_up(
                        cx.listener(|this, _, window, cx| this.schedule_approval_pump(window, cx)),
                    );
            }
            root = root
                .on_action(cx.listener(|this, _: &Quit, window, cx| {
                    if !this.modal.read(cx).is_open() {
                        this.workspace
                            .update(cx, |ws, cx| ws.request_quit(window, cx));
                    }
                }))
                .on_action(
                    cx.listener(|this, _: &crate::actions::CreateComponent, window, cx| {
                        this.open_component_wizard(window, cx)
                    }),
                )
                .on_action(
                    cx.listener(|this, _: &crate::actions::BrowseComponents, window, cx| {
                        this.open_component_browser(window, cx)
                    }),
                )
                .on_action(cx.listener(|this, _: &NewProject, window, cx| {
                    this.open_new_project_dialog(window, cx);
                }))
                .on_action(cx.listener(|this, _: &Preferences, window, cx| {
                    this.open_preferences_dialog(window, cx);
                }))
                .on_action(cx.listener(|this, _: &AskBeforeAgentEdits, _, cx| {
                    this.ask_before_agent_edits(cx);
                }))
                .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| {
                    this.open_shortcuts_dialog(window, cx);
                }))
                .on_action(cx.listener(|this, _: &About, window, cx| {
                    this.open_about_dialog(window, cx);
                }))
                .on_action(cx.listener(|this, action: &SetTheme, _, cx| {
                    this.set_theme_choice(action.choice, cx);
                }));
        }
        let screen = match &self.screen {
            Screen::FirstBoot(first_boot) => first_boot.clone().into(),
            Screen::Home(home) => {
                if !modal_open {
                    root = MenuBar::attach_actions(home.read(cx).menu_bar(), root);
                }
                home.clone().into()
            }
            Screen::Workspace(workspace) => {
                if !modal_open && let Some(menu_bar) = workspace.read(cx).menu_bar() {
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

type ModalCancel = Rc<dyn Fn(&mut Window, &mut App)>;

/// Where a modal card sits inside [`ModalLayer`]'s window-wide occluding scrim.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModalPlacement {
    #[default]
    Center,
    TopRightInset,
    /// Floating popover-style placement beneath the toolbar with no dark scrim and click-outside
    /// dismissal (matching the ERC issues popover).
    FloatingTop,
}

struct ModalEntry {
    view: AnyView,
    placement: ModalPlacement,
    on_cancel: Option<ModalCancel>,
}

/// The modal slot (UD5): empty, or one dialog over a scrim that blocks the input beneath
/// (UINV13, U2.4). Its own view, so opening or closing a dialog notifies only this layer.
#[derive(Default)]
pub struct ModalLayer {
    dialog: Option<ModalEntry>,
    previous_focus: Option<FocusHandle>,
    theme_observer: ThemeObserver,
    renders: u64,
}

impl ModalLayer {
    /// Shows `dialog`, replacing any open one without moving GPUI focus.
    pub fn open(&mut self, dialog: AnyView, cx: &mut Context<Self>) {
        self.dialog = Some(ModalEntry {
            view: dialog,
            placement: ModalPlacement::Center,
            on_cancel: None,
        });
        cx.notify();
    }

    /// Shows `dialog` centered, captures prior focus if no dialog is open, focuses `focus`, and
    /// installs a scrim Esc fallback `on_cancel` (`UD5`, `UQ14`, `UINV12`, `UINV13`).
    pub fn open_dialog(
        &mut self,
        dialog: AnyView,
        focus: FocusHandle,
        on_cancel: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_dialog_at(dialog, focus, ModalPlacement::Center, on_cancel, window, cx);
    }

    /// Shows `dialog` at `placement` (`Center` or `TopRightInset`), capturing prior focus and
    /// installing `on_cancel` (`UD5`, `UINV12`, `UINV13`, `mcp-plan.md` §11.6.4).
    pub fn open_dialog_at(
        &mut self,
        dialog: AnyView,
        focus: FocusHandle,
        placement: ModalPlacement,
        on_cancel: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog.is_none() {
            self.previous_focus = window.focused(cx);
        }
        self.dialog = Some(ModalEntry {
            view: dialog,
            placement,
            on_cancel: Some(Rc::new(on_cancel)),
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Closes the open dialog; returns whether one was open.
    pub fn close(&mut self, cx: &mut Context<Self>) -> bool {
        self.previous_focus = None;
        let was_open = self.dialog.take().is_some();
        if was_open {
            cx.notify();
        }
        was_open
    }

    /// Closes the open dialog and returns GPUI focus to where it belonged beforehand (`UINV12`).
    pub fn close_and_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let was_open = self.dialog.take().is_some();
        let prev = self.previous_focus.take();
        if was_open {
            if let Some(prev) = prev {
                window.focus(&prev, cx);
            }
            cx.notify();
        }
        was_open
    }

    /// Updates the handle [`Self::close_and_restore`] will focus when the open dialog closes
    /// (e.g. if the screen switched between Workspace and Home beneath an open modal, `UINV12`).
    pub fn set_restore_focus(&mut self, handle: FocusHandle) {
        if self.dialog.is_some() {
            self.previous_focus = Some(handle);
        }
    }

    pub fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    #[cfg(test)]
    pub(crate) fn active_dialog(&self) -> Option<&AnyView> {
        self.dialog.as_ref().map(|entry| &entry.view)
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for ModalLayer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        // Empty, the layer has no hit box and lets every event through.
        div().when_some(self.dialog.as_ref(), |layer, entry| {
            let dialog = entry.view.clone();
            let on_cancel = entry.on_cancel.clone();
            let on_cancel_click = entry.on_cancel.clone();
            let is_floating = entry.placement == ModalPlacement::FloatingTop;
            let scrim = div()
                .id("modal-scrim")
                .debug_selector(|| "modal-scrim".to_owned())
                .role(Role::Dialog)
                .key_context(KeyContext::Dialog.as_str())
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .when(!is_floating, |s| s.bg(theme::color(active.shadow)))
                .on_any_mouse_down(move |_, window, cx| {
                    cx.stop_propagation();
                    if is_floating && let Some(cancel) = &on_cancel_click {
                        cancel(window, cx);
                    }
                })
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_action(move |_: &NavCancel, window, cx| {
                    if let Some(cancel) = &on_cancel {
                        cancel(window, cx);
                    }
                });
            let positioned = match entry.placement {
                ModalPlacement::Center => scrim.flex().items_center().justify_center(),
                ModalPlacement::TopRightInset => scrim
                    .flex()
                    .flex_col()
                    .items_end()
                    .justify_start()
                    .pt(px(AGENT_SHEET_TOP_OFFSET_PX + AGENT_DIALOG_MARGIN_PX))
                    .pr(px(AGENT_DIALOG_MARGIN_PX)),
                ModalPlacement::FloatingTop => scrim
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_start()
                    .pt(px(AGENT_SHEET_TOP_OFFSET_PX + 10.0)),
            };
            layer
                .size_full()
                .child(deferred(positioned.child(dialog)).priority(MODAL_PRIORITY))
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

    /// A point over the sheet with nothing interactive above it, 49.5 below the sheet's centre
    /// (UK16), clear of a part placed at the document's origin.
    pub const SHEET_POINT: Point<Pixels> = Point {
        x: px(700.0),
        y: px(512.0),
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
        chrome::{menu_bar::MenuBarMode, title_bar::WindowControl, toolbar::action_selector},
        instruments::strip::item_selector,
        key_target::KeyTarget,
        panels::Panel,
    };
    use gpui::{Decorations, TestAppContext, Tiling, VisualTestContext, px};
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
        if cfg!(target_os = "linux") {
            let handle = cx.update(|window, _| window.window_handle());
            cx.simulate_window_decorations_change(
                handle,
                Decorations::Client {
                    tiling: Tiling::default(),
                },
            );
            let title_bar = cx.update(|_, cx| h.workspace.read(cx).title_bar().unwrap().clone());
            cx.update(|_, cx| title_bar.update(cx, |_, cx| cx.notify()));
            cx.run_until_parked();
        }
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
        if !cfg!(target_os = "macos") {
            targets.extend(WindowControl::ALL.map(|control| control.selector().to_owned()));
        }
        targets.extend(Panel::ALL.map(|panel| action_selector(panel.action_id())));
        targets.extend(crate::workspace::SHEET_INSTRUMENTS.map(|(kind, _, _)| item_selector(kind)));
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

        // Linux `Decorations::Server` fallback (US1): controls stay hidden; hovering the
        // remaining chrome still paints the sheet zero times.
        if cfg!(target_os = "linux") {
            let handle = cx.update(|window, _| window.window_handle());
            cx.simulate_window_decorations_change(handle, Decorations::Server);
            let title_bar = cx.update(|_, cx| h.workspace.read(cx).title_bar().unwrap().clone());
            cx.update(|_, cx| title_bar.update(cx, |_, cx| cx.notify()));
            cx.run_until_parked();
            for control in WindowControl::ALL {
                assert!(
                    cx.debug_bounds(control.selector()).is_none(),
                    "Linux server decorations must hide {}",
                    control.selector()
                );
            }
            let before = h.sheet_paints(cx);
            for target in ["menu-file", "menu-help", "window-title"] {
                move_to(cx, target);
                assert_eq!(
                    h.sheet_paints(cx),
                    before,
                    "hover over {target} under server decorations: 0 sheet paints"
                );
            }
        }
    }

    #[gpui::test]
    fn panel_toggles_redraw_the_toolbar_and_resize_the_sheet_once(cx: &mut TestAppContext) {
        // A toggle press is a dock change, not a hover: it resizes the sheet, the one shell
        // change that may repaint it, at most once (D7, UINV2, UB3). It moves no focus, and its
        // CommandState flip re-renders the toolbar, which shows it (UD23), and neither the tab
        // strip nor the title bar, which do not.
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
            let toggle = action_selector(panel.action_id());
            move_to(cx, &toggle);
            let before = h.sheet_paints(cx);
            let toolbar_renders = cx.update(|_, cx| toolbar.read(cx).render_count());
            let title_renders = cx.update(|_, cx| title_bar.read(cx).render_count());
            let tab_renders = cx.update(|_, cx| tab_strip.read(cx).render_count());
            click_on(cx, &toggle);
            assert!(
                cx.debug_bounds(panel.selector()).is_some(),
                "{panel:?} drawn in the next frame"
            );
            assert!(cx.update(|_, cx| toolbar.read(cx).render_count()) > toolbar_renders);
            let paints = h.sheet_paints(cx) - before;
            assert!(
                paints <= 1,
                "{panel:?}: {paints} sheet paints for one dock change"
            );
            assert_eq!(
                cx.update(|_, cx| tab_strip.read(cx).render_count()),
                tab_renders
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

    struct TempDir {
        path: std::path::PathBuf,
        protected: Vec<(std::path::PathBuf, std::fs::Permissions)>,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("omnia_u2_4_{tag}_{}_{n}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self {
                path,
                protected: Vec::new(),
            }
        }

        fn file(&self, name: &str) -> std::path::PathBuf {
            self.path.join(name)
        }

        fn restore_on_drop(&mut self, path: std::path::PathBuf, original: std::fs::Permissions) {
            self.protected.push((path, original));
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            for (path, orig) in self.protected.iter().rev() {
                let _ = std::fs::set_permissions(path, orig.clone());
            }
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn place_resistor(designator: &str, x: i32) -> omnia_doc::Command {
        let lib = omnia_symbols::SymbolLibrary::builtin();
        let symbol = lib.by_name("Resistor-IEEE-Standard").unwrap();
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

    fn write_omnia(path: &std::path::Path, parts: usize) -> Vec<u8> {
        let mut doc = omnia_doc::Doc::new();
        for i in 0..parts {
            doc.apply(place_resistor(&format!("R{}", i + 1), (i as i32) * 8))
                .unwrap();
        }
        let mut bytes = Vec::new();
        doc.save(&mut bytes).unwrap();
        std::fs::write(path, &bytes).unwrap();
        bytes
    }

    fn modify_doc(
        doc: &Entity<crate::document::Document>,
        des: &str,
        x: i32,
        cx: &mut VisualTestContext,
    ) {
        let designator = des.to_owned();
        cx.update(|_, cx| {
            let raw = doc.read(cx).doc().clone();
            raw.update(cx, |d, cx| {
                d.apply(place_resistor(&designator, x)).unwrap();
                cx.notify();
            });
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn utc_close_dirty_cancel_dont_save_and_save(cx: &mut TestAppContext) {
        let dir = TempDir::new("utc_close_dirty");
        let path_a = dir.file("a.omnia");
        let original = write_omnia(&path_a, 1);

        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            cx.set_global(crate::persist::RecentFiles::default());
            h.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![path_a.clone()], window, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(h.workspace.read(cx).documents().len(), 2));

        let doc_a = cx.update(|_, cx| h.workspace.read(cx).active_document().unwrap().clone());
        modify_doc(&doc_a, "R2", 16, cx);

        // 1. Ctrl+W -> Cancel: tab stays open and modified, focus returns to sheet.
        keys(cx, "ctrl-w");
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        click_on(cx, "dialog-unsaved-cancel");
        assert!(cx.debug_bounds("dialog-unsaved").is_none());
        let doc_a_focused = cx.update(|window, cx| {
            doc_a
                .read(cx)
                .canvas()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        });
        assert!(doc_a_focused);
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 2);
            assert!(doc_a.read(cx).is_modified(cx));
            assert!(ws.pending_close_dirty().is_none());
        });

        // 2. Ctrl+W -> Don't Save: tab closes, file on disk unchanged.
        keys(cx, "ctrl-w");
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        click_on(cx, "dialog-unsaved-dont-save");
        assert!(cx.debug_bounds("dialog-unsaved").is_none());
        assert_eq!(std::fs::read(&path_a).unwrap(), original);
        cx.update(|_, cx| {
            assert_eq!(h.workspace.read(cx).documents().len(), 1);
        });

        // 3. Reopen, modify, Ctrl+W -> Save: file written and tab closes.
        cx.update(|window, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![path_a.clone()], window, cx));
        });
        cx.run_until_parked();
        let doc_a = cx.update(|_, cx| h.workspace.read(cx).active_document().unwrap().clone());
        modify_doc(&doc_a, "R2", 16, cx);
        keys(cx, "ctrl-w");
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        click_on(cx, "dialog-unsaved-save");
        assert!(cx.debug_bounds("dialog-unsaved").is_none());
        let saved =
            crate::files::load_doc(&path_a, &omnia_symbols::SymbolLibrary::builtin()).unwrap();
        assert_eq!(saved.parts().count(), 2);
        cx.update(|_, cx| {
            assert_eq!(h.workspace.read(cx).documents().len(), 1);
        });

        // 4. Untitled dirty tab: Ctrl+W -> Save -> cancel picker keeps tab open & modified;
        //    Save -> pick path writes file and closes tab.
        let doc_u = cx.update(|_, cx| h.workspace.read(cx).active_document().unwrap().clone());
        modify_doc(&doc_u, "R1", 0, cx);
        keys(cx, "ctrl-w");
        click_on(cx, "dialog-unsaved-save");
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(h.workspace.read(cx).documents().len(), 1);
            assert!(doc_u.read(cx).is_modified(cx));
        });

        let target_u = dir.file("untitled_saved.omnia");
        keys(cx, "ctrl-w");
        click_on(cx, "dialog-unsaved-save");
        assert!(cx.did_prompt_for_new_path());
        let pick = target_u.clone();
        cx.simulate_new_path_selection(move |_| Some(pick));
        cx.run_until_parked();
        assert!(target_u.exists());
        cx.update(|_, cx| assert!(h.workspace.read(cx).documents().is_empty()));
    }

    #[gpui::test]
    fn utc_quit_dirty_save_all_and_cancel_untitled_picker_stops_quit(cx: &mut TestAppContext) {
        let dir = TempDir::new("utc_quit_dirty");
        let titled_path = dir.file("titled.omnia");
        write_omnia(&titled_path, 1);

        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            cx.set_global(crate::persist::RecentFiles::default());
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![titled_path.clone()], window, cx)
            });
        });
        cx.run_until_parked();

        // Both tabs modified: tab 0 is untitled, tab 1 is titled.
        let doc_untitled = cx.update(|_, cx| h.workspace.read(cx).documents()[0].clone());
        let doc_titled = cx.update(|_, cx| h.workspace.read(cx).documents()[1].clone());
        modify_doc(&doc_untitled, "R1", 0, cx);
        modify_doc(&doc_titled, "R2", 16, cx);

        keys(cx, "ctrl-q");
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        assert!(cx.debug_bounds("dialog-unsaved-list").is_some());
        assert!(cx.debug_bounds("dialog-unsaved-item-0").is_some());
        assert!(cx.debug_bounds("dialog-unsaved-item-1").is_some());

        click_on(cx, "dialog-unsaved-save-all");
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();

        // Quit stopped: window open, both tabs open, titled one saved, untitled still modified.
        assert!(!cx.windows().is_empty(), "quit stopped; window stays open");
        let disk =
            crate::files::load_doc(&titled_path, &omnia_symbols::SymbolLibrary::builtin()).unwrap();
        assert_eq!(disk.parts().count(), 2, "titled document saved to disk");
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 2);
            assert!(!doc_titled.read(cx).is_modified(cx));
            assert!(doc_untitled.read(cx).is_modified(cx));
        });
    }

    #[gpui::test]
    fn utc_close_window_returns_false_when_dirty_and_dont_save_closes_and_quits(
        cx: &mut TestAppContext,
    ) {
        let dir = TempDir::new("utc_close_window");
        let recent_path = dir.file("recent.ron");
        let window_path = dir.file("window.ron");

        let (h, cx) = open(cx);
        let closed_count = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let closed_ref = closed_count.clone();
        cx.update(|_, cx| {
            cx.set_global(crate::persist::RecentFiles::default());
            cx.set_global(crate::workspace::RecentFilesPath(recent_path.clone()));
            cx.set_global(crate::workspace::WindowStatePath(window_path.clone()));
            cx.on_window_closed(move |cx, _| {
                if cx.windows().is_empty() {
                    closed_ref.set(closed_ref.get() + 1);
                    cx.quit();
                }
            })
            .detach();
        });

        // Clean window: on_window_should_close returns true and persists state.
        assert!(cx.simulate_close());
        assert!(window_path.exists());
        assert!(recent_path.exists());

        // Modify tab -> on_window_should_close returns false and opens UnsavedDialog.
        let doc = cx.update(|_, cx| h.workspace.read(cx).active_document().unwrap().clone());
        modify_doc(&doc, "R1", 0, cx);
        assert!(!cx.simulate_close());
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        assert!(!cx.windows().is_empty());

        // Don't Save closes the window and triggers quit.
        click_on(cx, "dialog-unsaved-dont-save");
        assert!(cx.windows().is_empty(), "window was removed");
        assert_eq!(closed_count.get(), 1, "last window closed -> quit");
    }

    #[gpui::test]
    fn utc_toast_unreadable_prefs_launches_with_defaults_and_expires_after_8s(
        cx: &mut TestAppContext,
    ) {
        let dir = TempDir::new("utc_toast");
        let prefs_path = dir.file("prefs.ron");
        let recent_path = dir.file("recent.ron");
        let window_path = dir.file("window.ron");
        let bad_prefs = "Prefs(\n    theme: Gray,\n    symbols: Iec,\n    autosave: false,\n    wiring: WiringPrefsFile(\n        follow_on_move: false,\n        follow_pin_threshold: 0,\n        select_mode: Enclosed,\n        delete_wires_with_part: false,\n    ),\n)\n";
        std::fs::write(&prefs_path, bad_prefs).unwrap();

        cx.update(|cx| {
            cx.set_global(crate::workspace::PrefsPath(prefs_path.clone()));
            cx.set_global(crate::workspace::RecentFilesPath(recent_path));
            cx.set_global(crate::workspace::WindowStatePath(window_path));
        });
        let handle = cx
            .update(|cx| crate::open_workspace_with_paths(cx, None, Vec::new()))
            .unwrap();
        let (toast_layer, canvas) = cx.update(|cx| {
            let shell = handle.read(cx).unwrap();
            let ws = shell.workspace().unwrap().clone();
            let toast_layer = ws.read(cx).toast_layer().unwrap().clone();
            let canvas = ws.read(cx).canvas().unwrap().clone();
            assert_eq!(
                cx.global::<crate::persist::Prefs>(),
                &crate::persist::Prefs::default(),
                "defaults in use"
            );
            (toast_layer, canvas)
        });
        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        vcx.run_until_parked();
        // Corrupt file on disk is left untouched (UD10).
        assert_eq!(std::fs::read_to_string(&prefs_path).unwrap(), bad_prefs);

        vcx.update(|_, cx| {
            let layer = toast_layer.read(cx);
            assert_eq!(layer.toasts().len(), 1);
            assert!(layer.has_active_timer(), "timer active while toast shown");
        });
        assert!(vcx.debug_bounds("toast-layer").is_some());

        // Still present just before 8 s.
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(7_999));
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            assert_eq!(toast_layer.read(cx).toasts().len(), 1);
            assert!(toast_layer.read(cx).has_active_timer());
        });

        // Expires after 8 s, no timer remains (UINV9), and SheetView never painted (UINV2).
        let paints_before = vcx.update(|_, cx| canvas.read(cx).render_count());
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(2));
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            let layer = toast_layer.read(cx);
            assert!(layer.toasts().is_empty());
            assert!(!layer.has_active_timer(), "UINV9: no timer after expiry");
            assert_eq!(
                canvas.read(cx).render_count(),
                paints_before,
                "UINV2: toast expiry never paints SheetView"
            );
        });
        assert!(vcx.debug_bounds("toast-layer").is_none());

        // Pushing and dismissing a toast via UI also paints SheetView 0 times.
        let id = vcx.update(|_, cx| {
            toast_layer.update(cx, |layer, cx| {
                layer.push(crate::toast::ToastKind::Info, "Test toast", None, cx)
            })
        });
        vcx.run_until_parked();
        let dismiss_sel: &'static str = Box::leak(format!("toast-dismiss-{id}").into_boxed_str());
        let at = vcx.debug_bounds(dismiss_sel).unwrap().center();
        vcx.simulate_click(at, gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            assert!(toast_layer.read(cx).toasts().is_empty());
            assert!(!toast_layer.read(cx).has_active_timer());
            assert_eq!(
                canvas.read(cx).render_count(),
                paints_before,
                "UINV2: toast push/dismiss never paints SheetView"
            );
        });
    }

    #[gpui::test]
    fn uinv13_dialog_blocks_actions_and_mouse_events_and_esc_restores_focus(
        cx: &mut TestAppContext,
    ) {
        let (h, cx) = open(cx);
        let doc = cx.update(|_, cx| h.workspace.read(cx).active_document().unwrap().clone());
        modify_doc(&doc, "R1", 0, cx);

        // Start instrument placement on the sheet so we can verify dialog Esc never cancels it.
        click_on(cx, &item_selector(InstrumentKind::Oscilloscope));
        assert!(matches!(
            cx.update(|_, cx| h.canvas.read(cx).tool(cx)),
            Tool::Place(_)
        ));
        assert!(h.sheet_focused(cx));

        let cam_before = cx.update(|_, cx| h.canvas.read(cx).camera().zoom());
        let menu_bar = cx.update(|_, cx| h.workspace.read(cx).menu_bar().unwrap().clone());

        // Open UnsavedDialog via Ctrl+W (single-document mode: no multi-doc list).
        keys(cx, "ctrl-w");
        assert!(cx.debug_bounds("modal-scrim").is_some());
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        assert!(cx.debug_bounds("dialog-unsaved-list").is_none());
        assert!(!h.sheet_focused(cx), "focus moved into dialog");

        // Simulated keystrokes outside Dialog context change nothing (Ctrl+S does not prompt).
        keys(cx, "ctrl-n ctrl-w ctrl-s ctrl-q f10 alt-f ctrl-1 r x y w");
        assert!(!cx.did_prompt_for_new_path());
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 1);
            assert!(!ws.pending_quit());
            assert_eq!(menu_bar.read(cx).mode(), MenuBarMode::Closed);
            assert!(!ws.docks().unwrap().toolbox);
            assert!(matches!(h.canvas.read(cx).tool(cx), Tool::Place(_)));
        });
        assert!(!cx.windows().is_empty());
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        assert!(cx.debug_bounds("dialog-unsaved-list").is_none());

        // Closing the window while another modal is open returns false without clobbering it.
        assert!(!cx.simulate_close());
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        assert!(cx.debug_bounds("dialog-unsaved-list").is_none());
        assert!(!cx.update(|_, cx| h.workspace.read(cx).pending_quit()));

        // Mouse clicks beneath the dialog (menu, toolbar, tab, strip, sheet) and on the scrim
        // change nothing.
        for selector in [
            "menu-file",
            "toolbar-file.new",
            "tab-new",
            &item_selector(InstrumentKind::Multimeter),
        ] {
            click_on(cx, selector);
        }
        cx.simulate_click(SHEET_POINT, gpui::Modifiers::none());
        cx.simulate_event(gpui::ScrollEvent {
            position: SHEET_POINT,
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 5.0)),
            ..Default::default()
        });
        cx.simulate_click(gpui::point(px(20.0), px(120.0)), gpui::Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert_eq!(ws.documents().len(), 1);
            assert_eq!(menu_bar.read(cx).mode(), MenuBarMode::Closed);
            assert_eq!(h.canvas.read(cx).camera().zoom(), cam_before);
            assert!(matches!(h.canvas.read(cx).tool(cx), Tool::Place(_)));
        });
        assert!(cx.debug_bounds("dialog-unsaved").is_some());

        // Tab and Shift+Tab cycle strictly within the dialog's 3 button focus handles.
        let mut seen_buttons = std::collections::HashSet::new();
        for _ in 0..4 {
            keys(cx, "tab");
            cx.update(|window, cx| {
                let dialog = h
                    .shell
                    .read(cx)
                    .modal_layer()
                    .read(cx)
                    .active_dialog()
                    .expect("dialog active")
                    .clone()
                    .downcast::<crate::dialogs::UnsavedDialog>()
                    .expect("single UnsavedDialog stays open");
                let handles = dialog.read(cx).button_focus_handles();
                let pos = handles
                    .iter()
                    .position(|handle| handle.is_focused(window))
                    .expect("focus stays on one of the dialog's own buttons");
                seen_buttons.insert(pos);
            });
        }
        assert_eq!(seen_buttons.len(), 3, "Tab cycles all three dialog buttons");
        keys(cx, "shift-tab");
        cx.update(|window, cx| {
            let dialog = h
                .shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .unwrap()
                .clone()
                .downcast::<crate::dialogs::UnsavedDialog>()
                .unwrap();
            assert!(
                dialog
                    .read(cx)
                    .button_focus_handles()
                    .iter()
                    .any(|handle| handle.is_focused(window))
            );
        });

        // Esc dismisses the dialog safely, never cancels sheet placement, and returns focus & key
        // target to the sheet.
        keys(cx, "escape");
        assert!(cx.debug_bounds("modal-scrim").is_none());
        assert!(h.sheet_focused(cx), "Esc returned focus to sheet");
        assert!(matches!(
            cx.update(|_, cx| h.canvas.read(cx).tool(cx)),
            Tool::Place(_)
        ));
        assert_eq!(
            cx.update(|_, cx| h.shell.read(cx).router().read(cx).target()),
            KeyTarget::Sheet
        );

        // Also verify Esc returns focus to a Tab-focused chrome control if it held focus before.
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

        // Open menu first, then open ErrorDialog: opening the dialog closes the menu overlay, and
        // Esc from the dialog returns focus cleanly to `chrome_focus`.
        keys(cx, "alt-f");
        assert_eq!(
            cx.update(|_, cx| menu_bar.read(cx).mode()),
            MenuBarMode::Open(TopMenu::File)
        );
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![std::path::PathBuf::from("bad.txt")], window, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| menu_bar.read(cx).mode()),
            MenuBarMode::Closed,
            "opening dialog closes open menu overlay"
        );
        assert!(cx.debug_bounds("dialog-error").is_some());
        keys(cx, "escape");
        assert!(cx.debug_bounds("dialog-error").is_none());
        assert!(
            cx.update(|window, _| chrome_focus.is_focused(window)),
            "Esc returned focus to prior chrome control"
        );
        assert_eq!(
            cx.update(|_, cx| h.shell.read(cx).router().read(cx).target()),
            KeyTarget::Sheet
        );
    }

    #[gpui::test]
    fn error_dialog_interactive_retry_save_as_remove_recent_and_cancel(cx: &mut TestAppContext) {
        let mut dir = TempDir::new("error_dialog");
        let ro_path = dir.file("ro.omnia");
        write_omnia(&ro_path, 1);

        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            cx.set_global(crate::persist::RecentFiles::default());
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![ro_path.clone()], window, cx)
            });
        });
        cx.run_until_parked();

        // Make ro.omnia read-only, edit it, and attempt Ctrl+S -> ErrorDialog opens.
        let orig_perms = std::fs::metadata(&ro_path).unwrap().permissions();
        let mut ro_perms = orig_perms.clone();
        ro_perms.set_readonly(true);
        std::fs::set_permissions(&ro_path, ro_perms).unwrap();
        dir.restore_on_drop(ro_path.clone(), orig_perms.clone());

        let doc_ro = cx.update(|_, cx| h.workspace.read(cx).active_document().unwrap().clone());
        modify_doc(&doc_ro, "R2", 16, cx);
        keys(cx, "ctrl-s");
        assert!(cx.debug_bounds("dialog-error").is_some());
        assert!(cx.debug_bounds("dialog-error-title").is_some());
        assert!(cx.debug_bounds("dialog-error-file").is_some());
        assert!(cx.debug_bounds("dialog-error-reason").is_some());
        assert!(cx.debug_bounds("dialog-error-detail").is_some());
        assert!(cx.debug_bounds("dialog-error-retry").is_some());
        assert!(cx.debug_bounds("dialog-error-save-as").is_some());
        assert!(cx.debug_bounds("dialog-error-cancel").is_some());

        // 1. Retry: restore original writable permissions, click Retry -> file saved, modal closed.
        std::fs::set_permissions(&ro_path, orig_perms).unwrap();
        click_on(cx, "dialog-error-retry");
        assert!(cx.debug_bounds("dialog-error").is_none());
        let saved =
            crate::files::load_doc(&ro_path, &omnia_symbols::SymbolLibrary::builtin()).unwrap();
        assert_eq!(saved.parts().count(), 2);
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert!(ws.last_file_error().is_none());
            assert!(!doc_ro.read(cx).is_modified(cx));
        });

        // 2. Save As from ErrorDialog: make ro.omnia read-only again, modify, Ctrl+S -> Save As.
        let mut ro_perms = std::fs::metadata(&ro_path).unwrap().permissions();
        ro_perms.set_readonly(true);
        std::fs::set_permissions(&ro_path, ro_perms).unwrap();
        modify_doc(&doc_ro, "R3", 24, cx);
        keys(cx, "ctrl-s");
        assert!(cx.debug_bounds("dialog-error").is_some());

        let alt_path = dir.file("saved_elsewhere.omnia");
        click_on(cx, "dialog-error-save-as");
        assert!(cx.did_prompt_for_new_path());
        let pick = alt_path.clone();
        cx.simulate_new_path_selection(move |_| Some(pick));
        cx.run_until_parked();
        assert!(alt_path.exists());
        assert!(cx.debug_bounds("dialog-error").is_none());
        cx.update(|_, cx| {
            assert!(!doc_ro.read(cx).is_modified(cx));
            assert_eq!(doc_ro.read(cx).name().as_ref(), "saved_elsewhere");
        });

        // 3. Retry after failed Save As checks AlreadyOpen (U2.3 follow-up):
        //    Switch to Untitled 1, try Save As onto read-only `ro.omnia` (fails), open `ro.omnia`
        //    in a new tab, then click Retry on the surfaced ErrorDialog -> refused as AlreadyOpen.
        let doc_u = cx.update(|_, cx| h.workspace.read(cx).documents()[0].clone());
        click_on(cx, "tab-0");
        modify_doc(&doc_u, "R1", 0, cx);
        keys(cx, "ctrl-shift-s");
        assert!(cx.did_prompt_for_new_path());
        let target_ro = ro_path.clone();
        cx.simulate_new_path_selection(move |_| Some(target_ro));
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-error").is_some());

        // Open `ro.omnia` in another tab while the retry error is pending, then resolve Retry.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![ro_path.clone()], window, cx)
            });
        });
        cx.run_until_parked();
        click_on(cx, "dialog-error-retry");
        assert!(cx.debug_bounds("dialog-error").is_some());
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let err = ws.last_file_error().expect("AlreadyOpen error surfaced");
            assert!(matches!(err.error, crate::files::FileError::AlreadyOpen(_)));
            assert_eq!(err.actions, vec![crate::files::ErrorAction::Cancel]);
            assert!(doc_u.read(cx).is_untitled());
        });
        // Cancel button dismisses ErrorDialog cleanly.
        click_on(cx, "dialog-error-cancel");
        assert!(cx.debug_bounds("dialog-error").is_none());

        // 4. Remove from Recent from ErrorDialog.
        let missing_path = dir.file("gone.omnia");
        cx.update(|window, cx| {
            let mut recent = crate::persist::RecentFiles::default();
            recent.record(crate::persist::RecentEntry {
                path: missing_path.clone(),
                opened: std::time::SystemTime::now(),
                center: (0, 0),
                zoom: 1.0,
                parts: 0,
                preview: None,
            });
            cx.set_global(recent);
            h.workspace
                .update(cx, |ws, cx| ws.open_recent_index(0, window, cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("dialog-error").is_some());
        assert!(cx.debug_bounds("dialog-error-remove-recent").is_some());
        click_on(cx, "dialog-error-remove-recent");
        assert!(cx.debug_bounds("dialog-error").is_none());
        cx.update(|_, cx| {
            assert!(cx.global::<crate::persist::RecentFiles>().is_empty());
            assert!(h.workspace.read(cx).last_file_error().is_none());
        });
    }

    #[gpui::test]
    fn unrelated_save_does_not_disrupt_close_after_save_or_save_all(cx: &mut TestAppContext) {
        let dir = TempDir::new("unrelated_save_flow");
        let path_a = dir.file("a.omnia");
        let path_b = dir.file("b.omnia");
        write_omnia(&path_a, 1);
        write_omnia(&path_b, 1);

        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            cx.set_global(crate::persist::RecentFiles::default());
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![path_a.clone(), path_b.clone()], window, cx);
            });
        });
        cx.run_until_parked();

        let (doc_a, doc_b) = cx.update(|_, cx| {
            let docs = h.workspace.read(cx).documents();
            (docs[1].clone(), docs[2].clone())
        });
        modify_doc(&doc_a, "R2", 16, cx);
        modify_doc(&doc_b, "R3", 32, cx);

        // Start a save on `doc_b` first without running background tasks, then start
        // CloseAfterSave on `doc_a`: `doc_b` completes first and must NOT clear `doc_a`'s close.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.activate(2, window, cx);
                ws.save_active(window, cx);
                assert_eq!(doc_b.read(cx).state(), crate::document::DocState::Saving);
                ws.activate(1, window, cx);
                ws.close_tab(1, window, cx);
                ws.resolve_close_dirty(UnsavedChoice::Save, window, cx);
                assert_eq!(doc_a.read(cx).state(), crate::document::DocState::Saving);
            });
        });
        cx.run_until_parked();

        let saved_a =
            crate::files::load_doc(&path_a, &omnia_symbols::SymbolLibrary::builtin()).unwrap();
        let saved_b =
            crate::files::load_doc(&path_b, &omnia_symbols::SymbolLibrary::builtin()).unwrap();
        assert_eq!(saved_a.parts().count(), 2);
        assert_eq!(saved_b.parts().count(), 2);
        cx.update(|_, cx| {
            let docs = h.workspace.read(cx).documents();
            assert!(
                !docs.contains(&doc_a),
                "doc_a closed after its save finished"
            );
            assert!(docs.contains(&doc_b), "doc_b remained open");
            assert!(!doc_b.read(cx).is_modified(cx));
        });

        // Second scenario: during QuitAfterSaveAll on `[doc_b, doc_c]`, start `doc_c`'s save
        // before triggering `Save All` (so `doc_c` finishes while `current_doc == doc_b`).
        let path_c = dir.file("c.omnia");
        write_omnia(&path_c, 1);
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![path_c.clone()], window, cx);
            });
        });
        cx.run_until_parked();
        let doc_c = cx.update(|_, cx| h.workspace.read(cx).documents()[2].clone());
        modify_doc(&doc_b, "R4", 48, cx);
        modify_doc(&doc_c, "R5", 64, cx);

        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.activate(2, window, cx);
                ws.save_active(window, cx);
                assert_eq!(doc_c.read(cx).state(), crate::document::DocState::Saving);
                ws.activate(1, window, cx);
                ws.resolve_quit(UnsavedChoice::Save, window, cx);
            });
        });
        cx.run_until_parked();
        assert!(cx.windows().is_empty(), "Save All waits cleanly and quits");
        assert_eq!(
            crate::files::load_doc(&path_b, &omnia_symbols::SymbolLibrary::builtin())
                .unwrap()
                .parts()
                .count(),
            3
        );
        assert_eq!(
            crate::files::load_doc(&path_c, &omnia_symbols::SymbolLibrary::builtin())
                .unwrap()
                .parts()
                .count(),
            2
        );
    }

    #[gpui::test]
    fn inflight_save_waits_for_quit_save_all_and_dirty_close(cx: &mut TestAppContext) {
        let dir = TempDir::new("inflight_save_close_quit");
        let path_a = dir.file("a.omnia");
        let path_b = dir.file("b.omnia");
        write_omnia(&path_a, 1);
        write_omnia(&path_b, 1);

        // Part (b): Ctrl+S in flight on `doc_a` -> Ctrl+W -> "Save" waits and closes `doc_a`.
        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            cx.set_global(crate::persist::RecentFiles::default());
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![path_a.clone(), path_b.clone()], window, cx);
            });
        });
        cx.run_until_parked();
        let (doc_a, doc_b) = cx.update(|_, cx| {
            let docs = h.workspace.read(cx).documents();
            (docs[1].clone(), docs[2].clone())
        });
        modify_doc(&doc_a, "R2", 16, cx);

        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.activate(1, window, cx);
                ws.save_active(window, cx);
                assert_eq!(doc_a.read(cx).state(), crate::document::DocState::Saving);
                assert!(doc_a.read(cx).is_modified(cx));
                ws.close_tab(1, window, cx);
            });
        });
        cx.refresh().unwrap();
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        let save_pos = bounds(cx, "dialog-unsaved-save").center();
        cx.simulate_click(save_pos, gpui::Modifiers::none());
        cx.run_until_parked();

        assert_eq!(
            crate::files::load_doc(&path_a, &omnia_symbols::SymbolLibrary::builtin())
                .unwrap()
                .parts()
                .count(),
            2
        );
        cx.update(|_, cx| {
            assert!(!h.workspace.read(cx).documents().contains(&doc_a));
            assert!(h.workspace.read(cx).documents().contains(&doc_b));
        });

        // Part (a): Ctrl+S in flight on `doc_b`, plus dirty `doc_c` -> Ctrl+Q -> "Save All"
        // waits for `doc_b`'s in-flight save, saves `doc_c`, and quits.
        let path_c = dir.file("c.omnia");
        write_omnia(&path_c, 1);
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![path_c.clone()], window, cx);
            });
        });
        cx.run_until_parked();
        let doc_c = cx.update(|_, cx| h.workspace.read(cx).documents()[2].clone());
        modify_doc(&doc_b, "R3", 32, cx);
        modify_doc(&doc_c, "R4", 48, cx);

        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.activate(1, window, cx);
                ws.save_active(window, cx);
                assert_eq!(doc_b.read(cx).state(), crate::document::DocState::Saving);
                ws.request_quit(window, cx);
            });
        });
        cx.refresh().unwrap();
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        let save_all_pos = bounds(cx, "dialog-unsaved-save-all").center();
        cx.simulate_click(save_all_pos, gpui::Modifiers::none());
        cx.run_until_parked();

        assert!(
            cx.windows().is_empty(),
            "Save All completed and closed window"
        );
        assert_eq!(
            crate::files::load_doc(&path_b, &omnia_symbols::SymbolLibrary::builtin())
                .unwrap()
                .parts()
                .count(),
            2
        );
        assert_eq!(
            crate::files::load_doc(&path_c, &omnia_symbols::SymbolLibrary::builtin())
                .unwrap()
                .parts()
                .count(),
            2
        );
    }

    #[gpui::test]
    fn queued_file_error_opens_after_open_modal_dismisses(cx: &mut TestAppContext) {
        let mut dir = TempDir::new("queued_error_modal");
        let ro_path = dir.file("ro.omnia");
        write_omnia(&ro_path, 1);

        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            cx.set_global(crate::persist::RecentFiles::default());
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![ro_path.clone()], window, cx);
            });
        });
        cx.run_until_parked();

        let orig_perms = std::fs::metadata(&ro_path).unwrap().permissions();
        let mut ro_perms = orig_perms.clone();
        ro_perms.set_readonly(true);
        std::fs::set_permissions(&ro_path, ro_perms).unwrap();
        dir.restore_on_drop(ro_path.clone(), orig_perms);

        let (doc_untitled, doc_ro) = cx.update(|_, cx| {
            let docs = h.workspace.read(cx).documents();
            (docs[0].clone(), docs[1].clone())
        });
        modify_doc(&doc_untitled, "R1", 0, cx);
        modify_doc(&doc_ro, "R2", 16, cx);

        // Trigger failing background save on `doc_ro`, then immediately open `UnsavedDialog`
        // for `doc_untitled` before the background save reports its error.
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.save_active(window, cx);
                ws.close_tab(0, window, cx);
            });
        });
        cx.run_until_parked();

        // Background error arrived while `UnsavedDialog` was open: must be queued, not clobbered.
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        assert!(cx.debug_bounds("dialog-error").is_none());
        cx.update(|_, cx| {
            assert!(h.workspace.read(cx).last_file_error().is_some());
        });

        // Dismiss `UnsavedDialog` -> queued `ErrorDialog` opens immediately next.
        click_on(cx, "dialog-unsaved-cancel");
        assert!(cx.debug_bounds("dialog-unsaved").is_none());
        assert!(cx.debug_bounds("dialog-error").is_some());

        click_on(cx, "dialog-error-cancel");
        assert!(cx.debug_bounds("dialog-error").is_none());
        cx.update(|_, cx| {
            assert!(h.workspace.read(cx).last_file_error().is_none());
        });
    }

    #[gpui::test]
    fn quit_save_all_succeeds_and_error_aborts_quit_cleanly(cx: &mut TestAppContext) {
        let mut dir = TempDir::new("quit_save_all_modes");
        let path_a = dir.file("a.omnia");
        let path_b = dir.file("b.omnia");
        write_omnia(&path_a, 1);
        write_omnia(&path_b, 1);

        // 1. Failing partway through Save All aborts quit and opens ErrorDialog.
        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            cx.set_global(crate::persist::RecentFiles::default());
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![path_a.clone(), path_b.clone()], window, cx);
            });
        });
        cx.run_until_parked();
        let (doc_a, doc_b) = cx.update(|_, cx| {
            let docs = h.workspace.read(cx).documents();
            (docs[1].clone(), docs[2].clone())
        });
        modify_doc(&doc_a, "R2", 16, cx);
        modify_doc(&doc_b, "R3", 32, cx);

        let orig_b_perms = std::fs::metadata(&path_b).unwrap().permissions();
        let mut ro_b_perms = orig_b_perms.clone();
        ro_b_perms.set_readonly(true);
        std::fs::set_permissions(&path_b, ro_b_perms).unwrap();
        dir.restore_on_drop(path_b.clone(), orig_b_perms.clone());

        keys(cx, "ctrl-q");
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        click_on(cx, "dialog-unsaved-save-all");
        assert!(!cx.windows().is_empty(), "quit aborted on save failure");
        assert!(cx.debug_bounds("dialog-error").is_some());
        assert_eq!(
            crate::files::load_doc(&path_a, &omnia_symbols::SymbolLibrary::builtin())
                .unwrap()
                .parts()
                .count(),
            2,
            "first dirty doc saved cleanly"
        );
        cx.update(|_, cx| {
            assert!(!doc_a.read(cx).is_modified(cx));
            assert!(doc_b.read(cx).is_modified(cx));
            assert_eq!(h.workspace.read(cx).documents().len(), 3);
        });
        click_on(cx, "dialog-error-cancel");
        assert!(cx.debug_bounds("dialog-error").is_none());

        // 2. Restore writable permissions and complete Save All -> saves all and closes window.
        std::fs::set_permissions(&path_b, orig_b_perms).unwrap();
        modify_doc(&doc_a, "R4", 48, cx);
        keys(cx, "ctrl-q");
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        click_on(cx, "dialog-unsaved-save-all");
        assert!(cx.windows().is_empty(), "Save All closed window on success");
        assert_eq!(
            crate::files::load_doc(&path_a, &omnia_symbols::SymbolLibrary::builtin())
                .unwrap()
                .parts()
                .count(),
            3
        );
        assert_eq!(
            crate::files::load_doc(&path_b, &omnia_symbols::SymbolLibrary::builtin())
                .unwrap()
                .parts()
                .count(),
            2
        );
    }

    #[gpui::test]
    fn close_dirty_save_failure_hands_over_to_error_dialog(cx: &mut TestAppContext) {
        let mut dir = TempDir::new("close_dirty_save_error");
        let ro_path = dir.file("ro.omnia");
        write_omnia(&ro_path, 1);

        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            cx.set_global(crate::persist::RecentFiles::default());
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![ro_path.clone()], window, cx);
            });
        });
        cx.run_until_parked();

        let orig_perms = std::fs::metadata(&ro_path).unwrap().permissions();
        let mut ro_perms = orig_perms.clone();
        ro_perms.set_readonly(true);
        std::fs::set_permissions(&ro_path, ro_perms).unwrap();
        dir.restore_on_drop(ro_path.clone(), orig_perms);

        let doc_ro = cx.update(|_, cx| h.workspace.read(cx).active_document().unwrap().clone());
        modify_doc(&doc_ro, "R2", 16, cx);

        keys(cx, "ctrl-w");
        assert!(cx.debug_bounds("dialog-unsaved").is_some());
        click_on(cx, "dialog-unsaved-save");

        assert!(cx.debug_bounds("dialog-unsaved").is_none());
        assert!(cx.debug_bounds("dialog-error").is_some());
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            assert!(ws.documents().contains(&doc_ro), "tab stays open on error");
            assert!(doc_ro.read(cx).is_modified(cx));
            assert!(ws.last_file_error().is_some());
        });

        click_on(cx, "dialog-error-cancel");
        assert!(cx.debug_bounds("dialog-error").is_none());
        let doc_ro_focused = cx.update(|window, cx| {
            doc_ro
                .read(cx)
                .canvas()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        });
        assert!(doc_ro_focused, "focus restored after error dialog cancel");
    }

    #[gpui::test]
    fn queued_multiple_file_errors_show_in_order_and_match_workspace_front(
        cx: &mut TestAppContext,
    ) {
        let dir = TempDir::new("queued_multi_errors");
        let active_error_state = |h: &H, cx: &mut VisualTestContext| -> (u64, String) {
            assert!(cx.debug_bounds("dialog-error").is_some());
            cx.update(|_, cx| {
                let dialog = h
                    .shell
                    .read(cx)
                    .modal_layer()
                    .read(cx)
                    .active_dialog()
                    .expect("error modal active")
                    .clone()
                    .downcast::<crate::dialogs::ErrorDialog>()
                    .expect("ErrorDialog active");
                let shown = dialog.read(cx).report();
                let (id, front) = h
                    .workspace
                    .read(cx)
                    .front_file_error()
                    .expect("workspace front matches active ErrorDialog");
                assert_eq!(shown, front);
                (id, shown.file_name.to_string())
            })
        };

        // Case 1: 2 missing `.omnia` files opened together -> dismissed cleanly via Cancel & Esc.
        let (h2, cx2) = open(cx);
        let m1 = dir.file("missing_one.omnia");
        let m2 = dir.file("missing_two.omnia");
        cx2.update(|window, cx| {
            h2.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![m1, m2], window, cx));
        });
        cx2.run_until_parked();
        let mut seen2 = std::collections::BTreeSet::new();
        let (id2_1, f2_1) = active_error_state(&h2, cx2);
        seen2.insert(f2_1);
        click_on(cx2, "dialog-error-cancel");
        let (id2_2, f2_2) = active_error_state(&h2, cx2);
        assert!(id2_2 > id2_1, "error ids strictly advance in FIFO order");
        seen2.insert(f2_2);
        keys(cx2, "escape");
        assert!(cx2.debug_bounds("dialog-error").is_none());
        assert!(cx2.debug_bounds("modal-scrim").is_none());
        assert_eq!(
            seen2,
            ["missing_one.omnia", "missing_two.omnia"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
        cx2.update(|_, cx| {
            assert!(h2.workspace.read(cx).last_file_error().is_none());
        });

        // Case 2: 3 missing `.omnia` files opened together -> each step matches last_file_error().
        let (h3, cx3) = open(cx);
        let p1 = dir.file("three_1.omnia");
        let p2 = dir.file("three_2.omnia");
        let p3 = dir.file("three_3.omnia");
        cx3.update(|window, cx| {
            h3.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![p1, p2, p3], window, cx));
        });
        cx3.run_until_parked();
        let mut seen3 = std::collections::BTreeSet::new();
        let (id3_1, f3_1) = active_error_state(&h3, cx3);
        seen3.insert(f3_1);
        click_on(cx3, "dialog-error-cancel");
        let (id3_2, f3_2) = active_error_state(&h3, cx3);
        assert!(id3_2 > id3_1);
        seen3.insert(f3_2);
        keys(cx3, "escape");
        let (id3_3, f3_3) = active_error_state(&h3, cx3);
        assert!(id3_3 > id3_2);
        seen3.insert(f3_3);
        click_on(cx3, "dialog-error-cancel");
        assert!(cx3.debug_bounds("dialog-error").is_none());
        assert!(cx3.debug_bounds("modal-scrim").is_none());
        assert_eq!(
            seen3,
            ["three_1.omnia", "three_2.omnia", "three_3.omnia"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
        cx3.update(|_, cx| {
            assert!(h3.workspace.read(cx).last_file_error().is_none());
        });

        // Case 3: programmatic `Workspace::dismiss_file_error(cx)` emits `FileErrorDismissed(id)`
        // and advances `Shell` cleanly to the next queued error without leaving a stale modal.
        let (h4, cx4) = open(cx);
        let d1 = dir.file("prog_1.omnia");
        let d2 = dir.file("prog_2.omnia");
        cx4.update(|window, cx| {
            h4.workspace
                .update(cx, |ws, cx| ws.open_paths(vec![d1, d2], window, cx));
        });
        cx4.run_until_parked();
        let mut seen4 = std::collections::BTreeSet::new();
        let (id4_1, f4_1) = active_error_state(&h4, cx4);
        seen4.insert(f4_1);
        cx4.update(|_, cx| h4.workspace.update(cx, |ws, cx| ws.dismiss_file_error(cx)));
        cx4.run_until_parked();
        let (id4_2, f4_2) = active_error_state(&h4, cx4);
        assert!(id4_2 > id4_1);
        seen4.insert(f4_2);
        cx4.update(|_, cx| h4.workspace.update(cx, |ws, cx| ws.dismiss_file_error(cx)));
        cx4.run_until_parked();
        assert!(cx4.debug_bounds("dialog-error").is_none());
        assert!(cx4.debug_bounds("modal-scrim").is_none());
        assert_eq!(
            seen4,
            ["prog_1.omnia", "prog_2.omnia"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
        cx4.update(|_, cx| {
            assert!(h4.workspace.read(cx).last_file_error().is_none());
        });
    }

    #[gpui::test]
    fn retry_failure_while_second_error_is_queued_acts_on_matching_document(
        cx: &mut TestAppContext,
    ) {
        let mut dir = TempDir::new("retry_while_queued");
        let ro_path = dir.file("ro_first.omnia");
        write_omnia(&ro_path, 1);
        let missing_second = dir.file("missing_second.omnia");

        let (h, cx) = open(cx);
        cx.update(|window, cx| {
            cx.set_global(crate::persist::RecentFiles::default());
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![ro_path.clone()], window, cx);
            });
        });
        cx.run_until_parked();

        let orig_perms = std::fs::metadata(&ro_path).unwrap().permissions();
        let mut ro_perms = orig_perms.clone();
        ro_perms.set_readonly(true);
        std::fs::set_permissions(&ro_path, ro_perms).unwrap();
        dir.restore_on_drop(ro_path.clone(), orig_perms.clone());

        let doc_ro = cx.update(|_, cx| h.workspace.read(cx).active_document().unwrap().clone());
        modify_doc(&doc_ro, "R2", 16, cx);

        // Fail save on `ro_first.omnia` and queue a missing-file open error behind it.
        keys(cx, "ctrl-s");
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.open_paths(vec![missing_second.clone()], window, cx);
            });
        });
        cx.run_until_parked();

        let assert_dialog_matches = |cx: &mut VisualTestContext, expected_name: &str| {
            assert!(cx.debug_bounds("dialog-error").is_some());
            cx.update(|_, cx| {
                let dialog = h
                    .shell
                    .read(cx)
                    .modal_layer()
                    .read(cx)
                    .active_dialog()
                    .expect("error modal open")
                    .clone()
                    .downcast::<crate::dialogs::ErrorDialog>()
                    .expect("ErrorDialog");
                let shown = dialog.read(cx).report();
                let front = h
                    .workspace
                    .read(cx)
                    .last_file_error()
                    .expect("workspace front present");
                assert_eq!(shown, front);
                assert!(
                    shown.file_name.contains(expected_name),
                    "expected {expected_name}, got {}",
                    shown.file_name
                );
            });
        };

        // Error 1 is `ro_first.omnia` while Error 2 (`missing_second.omnia`) is queued behind it.
        assert_dialog_matches(cx, "ro_first.omnia");

        // Retry on Error 1 fails again (still read-only): Error 2 becomes front immediately and
        // matches the rendered dialog, while the new Retry failure queues cleanly behind Error 2.
        click_on(cx, "dialog-error-retry");
        assert_dialog_matches(cx, "missing_second.omnia");

        // Dismiss Error 2 -> Retry's new failure for `ro_first.omnia` is shown and matches front.
        click_on(cx, "dialog-error-cancel");
        assert_dialog_matches(cx, "ro_first.omnia");

        // Restore writable permissions and Retry -> saves the exact matching `ro_first.omnia` doc.
        std::fs::set_permissions(&ro_path, orig_perms).unwrap();
        click_on(cx, "dialog-error-retry");
        assert!(cx.debug_bounds("dialog-error").is_none());
        assert!(cx.debug_bounds("modal-scrim").is_none());
        assert_eq!(
            crate::files::load_doc(&ro_path, &omnia_symbols::SymbolLibrary::builtin())
                .unwrap()
                .parts()
                .count(),
            2
        );
        cx.update(|_, cx| {
            assert!(!doc_ro.read(cx).is_modified(cx));
            assert!(h.workspace.read(cx).last_file_error().is_none());
        });
    }

    #[gpui::test]
    fn utc_wiring_prefs_storage_validation_and_restart_toast(cx: &mut TestAppContext) {
        use crate::{
            dialogs::PreferencesDialog,
            persist::{Prefs, SelectModeFile, SymbolStyle},
            theme::ThemeChoice,
            workspace::PrefsPath,
        };

        let dir = TempDir::new("utc_wiring_prefs");
        let prefs_path = dir.file("prefs.ron");

        let (h, cx) = open(cx);
        cx.update(|_, cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(crate::RecoveryDir(dir.file("recovery")));
            cx.set_global(Prefs::default());
        });

        // Dirty the active document so an autosave timer is armed; toggling autosave off in
        // Preferences must disarm it via `sync_autosave_prefs` (UINV9).
        let doc0 = cx.update(|_, cx| h.workspace.read(cx).active_document().unwrap().clone());
        modify_doc(&doc0, "R1", 0, cx);
        assert!(cx.update(|_, cx| h.workspace.read(cx).has_active_autosave_timer()));

        // Open Preferences with Ctrl+, (UD14).
        keys(cx, "ctrl-,");
        assert!(cx.debug_bounds("dialog-prefs").is_some());
        assert!(cx.debug_bounds("dialog-prefs-threshold-error").is_none());
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("prefs dialog open")
                .clone()
                .downcast::<PreferencesDialog>()
                .expect("PreferencesDialog")
        });

        // Set follow pin threshold to 3 through the TextField (UTC-wiring-prefs).
        cx.update(|window, cx| {
            let field_focus = dialog.read(cx).threshold_field().focus_handle(cx);
            window.focus(&field_focus, cx);
        });
        cx.run_until_parked();
        keys(cx, "ctrl-a");
        keys(cx, "3");
        cx.update(|_, cx| {
            assert_eq!(dialog.read(cx).threshold_error(), None);
            assert_eq!(dialog.read(cx).prefs().wiring.follow_pin_threshold, 3);
            assert_eq!(cx.global::<Prefs>().wiring.follow_pin_threshold, 3);
        });
        assert_eq!(
            Prefs::load(&prefs_path)
                .expect("prefs.ron written")
                .wiring
                .follow_pin_threshold,
            3
        );

        // Invalid threshold 0 is rejected inline without changing global Prefs or prefs.ron.
        keys(cx, "ctrl-a");
        keys(cx, "0");
        assert!(cx.debug_bounds("dialog-prefs-threshold-error").is_some());
        cx.update(|_, cx| {
            assert!(dialog.read(cx).threshold_error().is_some());
            assert_eq!(dialog.read(cx).prefs().wiring.follow_pin_threshold, 3);
            assert_eq!(cx.global::<Prefs>().wiring.follow_pin_threshold, 3);
        });
        assert_eq!(
            Prefs::load(&prefs_path)
                .expect("prefs.ron stays valid")
                .wiring
                .follow_pin_threshold,
            3
        );

        // Non-numeric input is also rejected; restoring "3" clears the inline error.
        keys(cx, "ctrl-a");
        keys(cx, "a");
        assert!(cx.debug_bounds("dialog-prefs-threshold-error").is_some());
        let error_card_bounds = bounds(cx, "dialog-prefs");
        let error_body_bounds = bounds(cx, "dialog-prefs-body");
        let error_autosave_bounds = bounds(cx, "dialog-prefs-autosave");
        let error_close_bounds = bounds(cx, "dialog-prefs-close");
        assert!(
            error_card_bounds.size.height <= gpui::px(580.0),
            "Preferences dialog with inline error ({error_card_bounds:?}) must fit inside UK1 minimum height"
        );
        assert!(
            error_autosave_bounds.bottom() <= error_body_bounds.bottom(),
            "Autosave control ({error_autosave_bounds:?}) must not be clipped by body ({error_body_bounds:?}) when inline error is shown"
        );
        assert!(
            error_body_bounds.bottom() < error_close_bounds.top(),
            "Body ({error_body_bounds:?}) must sit strictly above Close ({error_close_bounds:?})"
        );
        keys(cx, "ctrl-a");
        keys(cx, "3");
        assert!(cx.debug_bounds("dialog-prefs-threshold-error").is_none());

        // Verify layout: Autosave toggle sits strictly inside body and above Close with no clipping.
        let body_bounds = bounds(cx, "dialog-prefs-body");
        let autosave_bounds = bounds(cx, "dialog-prefs-autosave");
        let close_bounds = bounds(cx, "dialog-prefs-close");
        assert!(
            autosave_bounds.bottom() <= body_bounds.bottom(),
            "Autosave control ({autosave_bounds:?}) must fit inside body ({body_bounds:?})"
        );
        assert!(
            autosave_bounds.bottom() < close_bounds.top(),
            "Autosave control ({autosave_bounds:?}) must sit strictly above Close ({close_bounds:?})"
        );

        // Exercise remaining UD14 controls via pointer and keyboard (Enter must toggle once).
        // Each category is brought into view through the sidebar first, as a user would.
        click_on(cx, "dialog-prefs-nav-general");
        click_on(cx, "dialog-prefs-theme-gray");
        click_on(cx, "dialog-prefs-symbols-iec");
        click_on(cx, "dialog-prefs-nav-wiring");
        click_on(cx, "dialog-prefs-select-enclosed");
        click_on(cx, "dialog-prefs-delete-wires");
        click_on(cx, "dialog-prefs-nav-general");
        click_on(cx, "dialog-prefs-autosave");
        cx.update(|window, cx| {
            let field_focus = dialog.read(cx).threshold_field().focus_handle(cx);
            window.focus(&field_focus, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(
                dialog
                    .read(cx)
                    .threshold_field()
                    .focus_handle(cx)
                    .is_focused(window),
                "threshold field must be focused before shift-tab"
            );
        });
        keys(cx, "shift-tab");
        cx.update(|window, cx| {
            assert!(
                !dialog
                    .read(cx)
                    .threshold_field()
                    .focus_handle(cx)
                    .is_focused(window),
                "shift-tab must move focus out of threshold field"
            );
        });
        keys(cx, "enter");

        let saved = Prefs::load(&prefs_path).expect("saved prefs.ron");
        assert_eq!(saved.theme, ThemeChoice::Gray);
        assert_eq!(saved.symbols, SymbolStyle::Iec);
        assert!(
            !saved.wiring.follow_on_move,
            "Enter toggled FollowOnMove once"
        );
        assert_eq!(saved.wiring.follow_pin_threshold, 3);
        assert_eq!(saved.wiring.select_mode, SelectModeFile::Enclosed);
        assert!(saved.wiring.delete_wires_with_part);
        assert!(!saved.autosave);
        assert!(
            !cx.update(|_, cx| h.workspace.read(cx).has_active_autosave_timer()),
            "UINV9: turning autosave off disarms the autosave timer"
        );

        // Esc while threshold TextField is focused dismisses Preferences cleanly and restores focus.
        cx.update(|window, cx| {
            let field_focus = dialog.read(cx).threshold_field().focus_handle(cx);
            window.focus(&field_focus, cx);
        });
        cx.run_until_parked();
        keys(cx, "escape");
        assert!(cx.debug_bounds("dialog-prefs").is_none());
        assert!(cx.debug_bounds("modal-scrim").is_none());

        // Simulated restart with the saved `prefs.ron`: loads threshold 3 and shows "3" in dialog.
        // Isolate every user directory global so host recovery/recent/window files cannot interfere.
        let restart_cx = TestAppContext::single();
        restart_cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(crate::workspace::RecentFilesPath(dir.file("recent.ron")));
            cx.set_global(crate::workspace::WindowStatePath(dir.file("window.ron")));
            cx.set_global(crate::RecoveryDir(dir.file("recovery")));
            cx.set_global(crate::persist::RecentFiles::default());
        });
        let win = restart_cx
            .update(|cx| crate::open_workspace(cx, None))
            .expect("restart workspace");
        let mut restart_v = VisualTestContext::from_window(win.into(), &restart_cx);
        restart_v.run_until_parked();
        restart_v.update(|_, cx| {
            let loaded = cx.global::<Prefs>();
            assert_eq!(loaded.wiring.follow_pin_threshold, 3);
            assert_eq!(loaded.theme, ThemeChoice::Gray);
            assert_eq!(loaded.symbols, SymbolStyle::Iec);
            assert!(!loaded.wiring.follow_on_move);
            assert_eq!(loaded.wiring.select_mode, SelectModeFile::Enclosed);
            assert!(loaded.wiring.delete_wires_with_part);
            assert!(!loaded.autosave);
        });
        keys(&mut restart_v, "ctrl-,");
        restart_cx.update(|cx| {
            let shell = win.read(cx).expect("restart shell");
            let reopened = shell
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("reopened prefs")
                .clone()
                .downcast::<PreferencesDialog>()
                .expect("PreferencesDialog");
            assert_eq!(reopened.read(cx).threshold_field().read(cx).text(), "3");
        });

        // Corrupt `prefs.ron` with threshold 0: rejected on restart with a warning toast, default
        // threshold (8) used in memory, and the file on disk left untouched (UTC-wiring-prefs).
        let zero_ron = saved
            .to_ron_string()
            .unwrap()
            .replace("follow_pin_threshold: 3", "follow_pin_threshold: 0");
        assert!(zero_ron.contains("follow_pin_threshold: 0"));
        std::fs::write(&prefs_path, &zero_ron).unwrap();

        let bad_cx = TestAppContext::single();
        bad_cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(crate::workspace::RecentFilesPath(dir.file("recent.ron")));
            cx.set_global(crate::workspace::WindowStatePath(dir.file("window.ron")));
            cx.set_global(crate::RecoveryDir(dir.file("recovery")));
            cx.set_global(crate::persist::RecentFiles::default());
        });
        let bad_win = bad_cx
            .update(|cx| crate::open_workspace(cx, None))
            .expect("restart with invalid prefs");
        let bad_v = VisualTestContext::from_window(bad_win.into(), &bad_cx);
        bad_v.run_until_parked();
        bad_cx.update(|cx| {
            let loaded = cx.global::<Prefs>();
            assert_eq!(
                loaded.wiring.follow_pin_threshold,
                omnia_doc::prefs::WiringPrefs::default().follow_pin_threshold(),
                "invalid threshold 0 must fall back to WK10 default"
            );
            let ws = bad_win
                .read(cx)
                .expect("bad prefs shell")
                .workspace_entity()
                .read(cx);
            let toasts = ws.toast_layer().unwrap().read(cx).toasts();
            assert_eq!(toasts.len(), 1, "invalid threshold 0 must surface a toast");
            assert_eq!(toasts[0].kind, crate::toast::ToastKind::Warning);
            assert!(toasts[0].title.contains("Preferences file unreadable"));
        });
        assert_eq!(
            std::fs::read_to_string(&prefs_path).unwrap(),
            zero_ron,
            "unreadable/invalid prefs.ron must remain untouched on disk"
        );
    }

    #[gpui::test]
    fn u3_3_shortcuts_and_about_dialogs_work_from_f1_menus_and_home_with_uinv5_uinv13(
        cx: &mut TestAppContext,
    ) {
        use crate::dialogs::{AboutDialog, ShortcutsDialog};
        use std::collections::BTreeSet;

        let (h, cx) = open(cx);
        let sheet_focus = cx.update(|_, cx| h.canvas.read(cx).focus_handle().clone());

        // 1. F1 opens Keyboard Shortcuts whose entries equal the registry's bindings (U3.3).
        keys(cx, "f1");
        assert!(cx.debug_bounds("dialog-shortcuts").is_some());
        let shortcuts_dialog = cx.update(|_, cx| {
            let dialog = h
                .shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("shortcuts dialog open")
                .clone()
                .downcast::<ShortcutsDialog>()
                .expect("ShortcutsDialog");
            let actual: BTreeSet<(&'static str, String)> = dialog
                .read(cx)
                .bindings()
                .into_iter()
                .map(|(id, b)| (id, b.to_owned()))
                .collect();
            let os = match std::env::consts::OS {
                "linux" => gpui::OperatingSystem::Linux,
                "macos" => gpui::OperatingSystem::Mac,
                _ => gpui::OperatingSystem::Windows,
            };
            let expected: BTreeSet<(&'static str, String)> = crate::actions::ACTIONS
                .iter()
                .flat_map(|spec| {
                    spec.bindings.iter().map(move |binding| {
                        let kb = spec.key_binding(binding.keys, binding.context);
                        (spec.id, crate::keymap::format_keybinding(&kb, os))
                    })
                })
                .collect();
            assert_eq!(actual, expected);
            dialog
        });

        // UINV12: Keyboard Shortcuts list is scrollable from the keyboard (Down/PageDown/End/Home)
        // and Tab cycles between the scroll viewport and Close without Enter closing the viewport.
        let shortcuts_max_y =
            cx.update(|_, cx| shortcuts_dialog.read(cx).scroll_handle().max_offset().y);
        assert!(
            shortcuts_max_y > gpui::px(0.0),
            "shortcuts list overflows and must be scrollable"
        );
        keys(cx, "down");
        let after_down = cx.update(|_, cx| shortcuts_dialog.read(cx).scroll_handle().offset().y);
        assert!(
            after_down < gpui::px(0.0),
            "Down must scroll shortcuts list down (got {after_down:?})"
        );
        keys(cx, "pagedown");
        let after_pgdn = cx.update(|_, cx| shortcuts_dialog.read(cx).scroll_handle().offset().y);
        assert!(
            after_pgdn < after_down,
            "PageDown must scroll shortcuts further down ({after_pgdn:?} < {after_down:?})"
        );
        keys(cx, "end");
        let at_end = cx.update(|_, cx| shortcuts_dialog.read(cx).scroll_handle().offset().y);
        assert_eq!(
            at_end, -shortcuts_max_y,
            "End must reach bottom of shortcuts list"
        );
        keys(cx, "home");
        assert_eq!(
            cx.update(|_, cx| shortcuts_dialog.read(cx).scroll_handle().offset().y),
            gpui::px(0.0),
            "Home must return shortcuts list to top"
        );
        keys(cx, "tab");
        keys(cx, "enter");
        assert!(
            cx.debug_bounds("dialog-shortcuts").is_some(),
            "Enter while scroll viewport is focused must not dismiss Shortcuts"
        );

        // UINV13: while Shortcuts is open, Ctrl+, and window close are blocked.
        keys(cx, "ctrl-,");
        assert!(cx.debug_bounds("dialog-shortcuts").is_some());
        assert!(cx.debug_bounds("dialog-prefs").is_none());
        assert!(!cx.simulate_close());
        assert!(cx.debug_bounds("dialog-shortcuts").is_some());

        keys(cx, "escape");
        assert!(cx.debug_bounds("dialog-shortcuts").is_none());
        assert!(cx.update(|window, _| sheet_focus.is_focused(window)));

        // 2. Help > About Omnia opens AboutDialog with version and every THIRD_PARTY.md section.
        click_on(cx, "menu-help");
        click_on(cx, "menu-item-help.about");
        assert!(cx.debug_bounds("dialog-about").is_some());
        assert!(cx.debug_bounds("dialog-about-version").is_some());
        assert!(cx.debug_bounds("dialog-about-notices").is_some());
        let about_dialog = cx.update(|_, cx| {
            let dialog = h
                .shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("about dialog open")
                .clone()
                .downcast::<AboutDialog>()
                .expect("AboutDialog");
            assert_eq!(dialog.read(cx).version(), env!("CARGO_PKG_VERSION"));
            let expected_titles: Vec<&str> = crate::dialogs::about::THIRD_PARTY_RAW
                .lines()
                .filter_map(|line| line.strip_prefix("## ").map(str::trim))
                .collect();
            let actual_titles: Vec<&str> = dialog
                .read(cx)
                .notices()
                .iter()
                .map(|n| n.title.as_str())
                .collect();
            assert_eq!(actual_titles, expected_titles);
            dialog
        });

        // UINV12: About third-party notices pane is also keyboard-scrollable.
        let about_max_y = cx.update(|_, cx| about_dialog.read(cx).scroll_handle().max_offset().y);
        assert!(
            about_max_y > gpui::px(0.0),
            "About notices pane overflows and must be scrollable"
        );
        keys(cx, "down");
        let about_after_down = cx.update(|_, cx| about_dialog.read(cx).scroll_handle().offset().y);
        assert!(about_after_down < gpui::px(0.0));
        keys(cx, "end");
        assert_eq!(
            cx.update(|_, cx| about_dialog.read(cx).scroll_handle().offset().y),
            -about_max_y
        );
        keys(cx, "home");
        assert_eq!(
            cx.update(|_, cx| about_dialog.read(cx).scroll_handle().offset().y),
            gpui::px(0.0)
        );
        keys(cx, "enter");
        assert!(cx.debug_bounds("dialog-about").is_none());
        assert!(cx.update(|window, _| sheet_focus.is_focused(window)));

        // 3. All three dialogs work on Screen::Home too (enabled: not_first_boot).
        keys(cx, "ctrl-shift-h");
        assert!(cx.update(|_, cx| matches!(h.shell.read(cx).screen(), Screen::Home(_))));
        keys(cx, "ctrl-,");
        assert!(cx.debug_bounds("dialog-prefs").is_some());
        keys(cx, "escape");
        assert!(cx.debug_bounds("dialog-prefs").is_none());
        keys(cx, "f1");
        assert!(cx.debug_bounds("dialog-shortcuts").is_some());
        click_on(cx, "dialog-shortcuts-close");
        assert!(cx.debug_bounds("dialog-shortcuts").is_none());

        // 4. UINV5: on FirstBoot, Preferences, ShowShortcuts, and About are disabled no-ops.
        cx.update(|_, cx| {
            let state = h.workspace.read(cx).command_state().unwrap().clone();
            state.update(cx, |s, cx| {
                s.screen = ScreenKind::FirstBoot;
                cx.notify();
            });
        });
        cx.run_until_parked();
        keys(cx, "ctrl-,");
        keys(cx, "f1");
        cx.update(|window, cx| {
            h.shell
                .update(cx, |shell, cx| shell.open_about_dialog(window, cx));
        });
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| h.shell.read(cx).modal_layer().read(cx).is_open()));
    }

    #[gpui::test]
    fn s4_3_prefs_simulator_validation_persistence_and_ub3(cx: &mut TestAppContext) {
        use crate::{
            actions::EngineChoice,
            dialogs::PreferencesDialog,
            persist::{Prefs, SimEngineFile},
            workspace::PrefsPath,
        };
        use omnia_sim::SolverOptions;

        let dir = TempDir::new("s4_3_sim_prefs");
        let prefs_path = dir.file("prefs.ron");

        let (h, cx) = open(cx);
        cx.update(|_, cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(crate::RecoveryDir(dir.file("recovery")));
            cx.set_global(Prefs::default());
        });
        cx.run_until_parked();

        let overlay =
            cx.update(|_, cx| h.canvas.read(cx).overlay().expect("sheet overlay").clone());
        let sheet_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));

        // Open Preferences with Ctrl+, and scroll to the Simulator section.
        keys(cx, "ctrl-,");
        assert!(cx.debug_bounds("dialog-prefs").is_some());
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("prefs dialog open")
                .clone()
                .downcast::<PreferencesDialog>()
                .expect("PreferencesDialog")
        });

        // Scroll Preferences body down so the Simulator section is inside the viewport clip.
        cx.update(|_, cx| {
            dialog.update(cx, |d, cx| {
                let max_y = d.scroll_handle().max_offset().y;
                d.scroll_handle()
                    .set_offset(gpui::point(gpui::px(0.0), -max_y));
                cx.notify();
            });
        });
        cx.run_until_parked();

        // Settle mouse modality before measuring UB3 paints on pointer engine switch.
        click_on(cx, "dialog-prefs-sim-engine-ngspice");
        let paints_before_engine_click = sheet_paints(cx);

        // Select RIS-C preview via the dialog button (`UB3`: 0 SheetView paints).
        click_on(cx, "dialog-prefs-sim-engine-risc");
        assert_eq!(
            sheet_paints(cx),
            paints_before_engine_click,
            "UB3: switching default engine in Preferences must not repaint SheetView"
        );
        cx.update(|_, cx| {
            assert_eq!(
                dialog.read(cx).prefs().simulator.engine,
                SimEngineFile::RiscPreview
            );
            assert_eq!(
                cx.global::<Prefs>().simulator.engine,
                SimEngineFile::RiscPreview
            );
            assert_eq!(
                h.workspace
                    .read(cx)
                    .sim_controller()
                    .unwrap()
                    .read(cx)
                    .engine(),
                EngineChoice::RiscPreview
            );
        });

        // Edit RELTOL, ABSTOL, VNTOL, ITL1 with valid values and verify persistence + SimController sync.
        // Note: `Window::focus` refreshes GPUI (`UQ14`), and switching from mouse to keyboard
        // modality triggers at most 1 `UQ15` paint on the first keystroke; all subsequent edits
        // cause 0 `SheetView` paints (`UB3`).
        let edit_field = |cx: &mut VisualTestContext,
                          field: gpui::Entity<crate::widgets::text_field::TextField>,
                          text: &str| {
            cx.update(|window, cx| {
                let focus = field.focus_handle(cx);
                window.focus(&focus, cx);
            });
            cx.run_until_parked();
            let modality_switches =
                u64::from(!cx.update(|window, _| window.last_input_was_keyboard()));
            let before = sheet_paints(cx);
            keys(cx, "ctrl-a");
            keys(cx, text);
            let paints = sheet_paints(cx) - before;
            assert!(
                paints <= modality_switches,
                "UB3/UQ15: editing solver tolerance `{text}` caused {paints} SheetView paints \
                 for {modality_switches} modality switches"
            );
        };

        let (reltol_f, abstol_f, vntol_f, itl1_f) = cx.update(|_, cx| {
            let d = dialog.read(cx);
            (
                d.reltol_field().clone(),
                d.abstol_field().clone(),
                d.vntol_field().clone(),
                d.itl1_field().clone(),
            )
        });

        edit_field(cx, reltol_f.clone(), "1 e - 4");
        edit_field(cx, abstol_f.clone(), "1 e - 1 3");
        edit_field(cx, vntol_f.clone(), "1 e - 7");
        edit_field(cx, itl1_f.clone(), "2 5 0");

        let expected_opts = SolverOptions {
            reltol: 1e-4,
            abstol: 1e-13,
            vntol: 1e-7,
            itl1: 250,
            ..SolverOptions::INTERACTIVE
        };
        cx.update(|_, cx| {
            assert_eq!(dialog.read(cx).simulator_error(), None);
            assert_eq!(
                cx.global::<Prefs>()
                    .simulator
                    .to_solver_options()
                    .expect("valid opts"),
                expected_opts
            );
            assert_eq!(
                h.workspace
                    .read(cx)
                    .sim_controller()
                    .unwrap()
                    .read(cx)
                    .solver_options(),
                expected_opts
            );
        });
        let saved = Prefs::load(&prefs_path).expect("saved prefs.ron");
        assert_eq!(saved.simulator.engine, SimEngineFile::RiscPreview);
        assert_eq!(saved.simulator.to_solver_options().unwrap(), expected_opts);

        // Invalid inputs (0, NaN, negative, itl1=0) show inline error and do NOT mutate Prefs or disk.
        edit_field(cx, reltol_f.clone(), "0");
        assert!(cx.debug_bounds("dialog-prefs-sim-error").is_some());
        cx.update(|_, cx| {
            assert!(dialog.read(cx).simulator_error().is_some());
            assert_eq!(
                cx.global::<Prefs>().simulator.to_solver_options().unwrap(),
                expected_opts
            );
        });
        assert_eq!(
            Prefs::load(&prefs_path)
                .unwrap()
                .simulator
                .to_solver_options()
                .unwrap(),
            expected_opts
        );

        edit_field(cx, reltol_f.clone(), "n a n");
        assert!(cx.debug_bounds("dialog-prefs-sim-error").is_some());
        edit_field(cx, reltol_f.clone(), "1 e - 4");
        assert!(cx.debug_bounds("dialog-prefs-sim-error").is_none());

        edit_field(cx, itl1_f.clone(), "0");
        assert!(cx.debug_bounds("dialog-prefs-sim-error").is_some());
        edit_field(cx, itl1_f.clone(), "2 5 0");
        assert!(cx.debug_bounds("dialog-prefs-sim-error").is_none());

        // Direct Prefs global updates also trigger 0 SheetView paints (UB3).
        let paints_before_global = sheet_paints(cx);
        cx.update(|_, cx| {
            let mut next = cx.global::<Prefs>().clone();
            next.simulator.engine = SimEngineFile::Ngspice;
            next.simulator.itl1 = 150;
            cx.set_global(next);
        });
        cx.run_until_parked();
        assert_eq!(
            sheet_paints(cx),
            paints_before_global,
            "UB3: 0 SheetView paints on simulator global Prefs update"
        );
        cx.update(|_, cx| {
            let mut next = cx.global::<Prefs>().clone();
            next.simulator.engine = SimEngineFile::RiscPreview;
            next.simulator.itl1 = 250;
            cx.set_global(next);
        });
        cx.run_until_parked();
        assert_eq!(sheet_paints(cx), paints_before_global);

        keys(cx, "escape");
        assert!(cx.debug_bounds("dialog-prefs").is_none());

        // Simulated restart with saved prefs.ron picks up RIS-C preview and custom tolerances.
        let restart_cx = TestAppContext::single();
        restart_cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(crate::workspace::RecentFilesPath(dir.file("recent.ron")));
            cx.set_global(crate::workspace::WindowStatePath(dir.file("window.ron")));
            cx.set_global(crate::RecoveryDir(dir.file("recovery")));
            cx.set_global(crate::persist::RecentFiles::default());
        });
        let win = restart_cx
            .update(|cx| crate::open_workspace(cx, None))
            .expect("restart workspace");
        let mut restart_v = VisualTestContext::from_window(win.into(), &restart_cx);
        restart_v.run_until_parked();
        restart_cx.update(|cx| {
            let shell = win.read(cx).expect("restart shell");
            let ctrl = shell
                .workspace_entity()
                .read(cx)
                .sim_controller()
                .unwrap()
                .read(cx);
            assert_eq!(ctrl.engine(), EngineChoice::RiscPreview);
            assert_eq!(ctrl.solver_options(), expected_opts);
        });
        keys(&mut restart_v, "ctrl-,");
        restart_cx.update(|cx| {
            let shell = win.read(cx).expect("restart shell");
            let reopened = shell
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("reopened prefs")
                .clone()
                .downcast::<PreferencesDialog>()
                .expect("PreferencesDialog");
            let d = reopened.read(cx);
            assert_eq!(d.reltol_field().read(cx).text(), "1e-4");
            assert_eq!(d.abstol_field().read(cx).text(), "1e-13");
            assert_eq!(d.vntol_field().read(cx).text(), "1e-7");
            assert_eq!(d.itl1_field().read(cx).text(), "250");
        });
    }

    #[gpui::test]
    fn k9_rendering_always_draw_sprites_pref_persists_and_syncs_canvas(cx: &mut TestAppContext) {
        use crate::{dialogs::PreferencesDialog, persist::Prefs, workspace::PrefsPath};

        let dir = TempDir::new("k9_sprites_pref");
        let prefs_path = dir.file("prefs.ron");

        let (h, cx) = open(cx);
        cx.update(|_, cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(crate::RecoveryDir(dir.file("recovery")));
            cx.set_global(Prefs::default());
        });
        cx.run_until_parked();

        let overlay =
            cx.update(|_, cx| h.canvas.read(cx).overlay().expect("sheet overlay").clone());
        let sheet_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        cx.update(|_, cx| {
            assert!(!h.canvas.read(cx).always_draw_sprites());
            assert!(!overlay.read(cx).always_draw_sprites());
        });

        keys(cx, "ctrl-,");
        assert!(cx.debug_bounds("dialog-prefs").is_some());
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("prefs dialog open")
                .clone()
                .downcast::<PreferencesDialog>()
                .expect("PreferencesDialog")
        });

        // Scroll to the bottom Rendering section and toggle Always draw symbol sprites.
        cx.update(|_, cx| {
            dialog.update(cx, |d, cx| {
                let max_y = d.scroll_handle().max_offset().y;
                d.scroll_handle()
                    .set_offset(gpui::point(gpui::px(0.0), -max_y));
                cx.notify();
            });
        });
        cx.run_until_parked();

        let body_bounds = bounds(cx, "dialog-prefs-body");
        let toggle_bounds = bounds(cx, "dialog-prefs-always-draw-sprites");
        assert!(
            toggle_bounds.left() >= body_bounds.left()
                && toggle_bounds.right() <= body_bounds.right()
                && toggle_bounds.top() >= body_bounds.top()
                && toggle_bounds.bottom() <= body_bounds.bottom(),
            "toggle ({toggle_bounds:?}) must lie inside dialog-prefs-body ({body_bounds:?})"
        );
        click_on(cx, "dialog-prefs-always-draw-sprites");
        cx.update(|_, cx| {
            assert!(dialog.read(cx).prefs().always_draw_sprites);
            assert!(cx.global::<Prefs>().always_draw_sprites);
            assert!(h.canvas.read(cx).always_draw_sprites());
            assert!(overlay.read(cx).always_draw_sprites());
        });
        assert!(Prefs::load(&prefs_path).unwrap().always_draw_sprites);

        // Changing an unrelated preference preserves UB3 (0 SheetView paints).
        let paints_before = sheet_paints(cx);
        cx.update(|_, cx| {
            let mut next = cx.global::<Prefs>().clone();
            next.simulator.itl1 = 150;
            cx.set_global(next);
        });
        cx.run_until_parked();
        assert_eq!(sheet_paints(cx), paints_before);

        keys(cx, "escape");

        // Restarting with saved prefs.ron restores `always_draw_sprites: true` onto the open canvas.
        let restart_cx = TestAppContext::single();
        restart_cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(crate::workspace::RecentFilesPath(dir.file("recent.ron")));
            cx.set_global(crate::workspace::WindowStatePath(dir.file("window.ron")));
            cx.set_global(crate::RecoveryDir(dir.file("recovery")));
            cx.set_global(crate::persist::RecentFiles::default());
        });
        let win = restart_cx
            .update(|cx| crate::open_workspace(cx, None))
            .expect("restart workspace");
        let restart_v = VisualTestContext::from_window(win.into(), &restart_cx);
        restart_v.run_until_parked();
        restart_cx.update(|cx| {
            let shell = win.read(cx).expect("restart shell");
            let canvas = shell
                .workspace_entity()
                .read(cx)
                .canvas()
                .expect("restart canvas");
            assert!(cx.global::<Prefs>().always_draw_sprites);
            assert!(canvas.read(cx).always_draw_sprites());
            assert!(
                canvas
                    .read(cx)
                    .overlay()
                    .unwrap()
                    .read(cx)
                    .always_draw_sprites()
            );
        });
    }

    /// UINV12, UD14: at the minimum window, keyboard focus on a Preferences control scrolls it
    /// into the visible body before Enter can toggle it, and moving focus back up scrolls back.
    #[gpui::test]
    fn uinv12_prefs_keyboard_focus_scrolls_the_control_into_view(cx: &mut TestAppContext) {
        use crate::{dialogs::PreferencesDialog, persist::Prefs, workspace::PrefsPath};

        let dir = TempDir::new("uinv12_prefs_scroll");
        let (h, cx) = open(cx);
        cx.simulate_resize(gpui::size(gpui::px(960.0), gpui::px(600.0)));
        cx.update(|_, cx| {
            cx.set_global(PrefsPath(dir.file("prefs.ron")));
            cx.set_global(crate::RecoveryDir(dir.file("recovery")));
            cx.set_global(Prefs::default());
        });
        cx.run_until_parked();
        keys(cx, "ctrl-,");
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("prefs dialog open")
                .clone()
                .downcast::<PreferencesDialog>()
                .expect("PreferencesDialog")
        });
        let inside_body = |cx: &mut VisualTestContext, id: &str| {
            let body = bounds(cx, "dialog-prefs-body");
            let control = bounds(cx, id);
            control.top() >= body.top() && control.bottom() <= body.bottom()
        };
        assert!(
            !inside_body(cx, "dialog-prefs-wire-hops"),
            "the fixture starts with the toggle scrolled out of view"
        );

        // The dialog opens on Close; Shift+Tab twice reaches the wire-hop toggle (Close, then
        // part descriptions, then wire hops), the path that used to focus it while clipped.
        keys(cx, "shift-tab shift-tab");
        assert!(
            inside_body(cx, "dialog-prefs-wire-hops"),
            "keyboard focus scrolls the toggle into view"
        );
        keys(cx, "enter");
        cx.update(|_, cx| assert!(dialog.read(cx).prefs().wire_hops));

        // Tab wraps past Close to the first theme button, scrolling the body back to the top.
        keys(cx, "tab tab tab");
        assert!(
            inside_body(cx, "dialog-prefs-theme-graphite"),
            "focus moving up scrolls the body back up"
        );
    }

    #[gpui::test]
    fn wk11_wire_hops_pref_defaults_off_persists_and_repaints_sheet(cx: &mut TestAppContext) {
        use crate::{dialogs::PreferencesDialog, persist::Prefs, workspace::PrefsPath};

        let dir = TempDir::new("wk11_wire_hops_pref");
        let prefs_path = dir.file("prefs.ron");

        let (h, cx) = open(cx);
        cx.update(|_, cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(crate::RecoveryDir(dir.file("recovery")));
            cx.set_global(Prefs::default());
        });
        cx.run_until_parked();

        let overlay =
            cx.update(|_, cx| h.canvas.read(cx).overlay().expect("sheet overlay").clone());
        let sheet_paints =
            |cx: &mut VisualTestContext| cx.update(|_, cx| overlay.read(cx).sheet_paint_count(cx));
        cx.update(|_, cx| {
            assert!(!h.canvas.read(cx).wire_hops());
            assert!(!overlay.read(cx).wire_hops());
        });

        keys(cx, "ctrl-,");
        assert!(cx.debug_bounds("dialog-prefs").is_some());
        let dialog = cx.update(|_, cx| {
            h.shell
                .read(cx)
                .modal_layer()
                .read(cx)
                .active_dialog()
                .expect("prefs dialog open")
                .clone()
                .downcast::<PreferencesDialog>()
                .expect("PreferencesDialog")
        });
        cx.update(|_, cx| {
            dialog.update(cx, |d, cx| {
                let max_y = d.scroll_handle().max_offset().y;
                d.scroll_handle()
                    .set_offset(gpui::point(gpui::px(0.0), -max_y));
                cx.notify();
            });
        });
        cx.run_until_parked();

        let body_bounds = bounds(cx, "dialog-prefs-body");
        let toggle_bounds = bounds(cx, "dialog-prefs-wire-hops");
        assert!(
            toggle_bounds.left() >= body_bounds.left()
                && toggle_bounds.right() <= body_bounds.right()
                && toggle_bounds.top() >= body_bounds.top()
                && toggle_bounds.bottom() <= body_bounds.bottom(),
            "toggle ({toggle_bounds:?}) must lie inside dialog-prefs-body ({body_bounds:?})"
        );
        let paints_before = sheet_paints(cx);
        click_on(cx, "dialog-prefs-wire-hops");
        cx.update(|_, cx| {
            assert!(dialog.read(cx).prefs().wire_hops);
            assert!(cx.global::<Prefs>().wire_hops);
            assert!(h.canvas.read(cx).wire_hops());
            assert!(overlay.read(cx).wire_hops());
        });
        cx.run_until_parked();
        assert!(
            sheet_paints(cx) > paints_before,
            "WK11: enabling wire hops must repaint SheetView"
        );
        assert!(Prefs::load(&prefs_path).unwrap().wire_hops);

        // Changing an unrelated preference preserves UB3 (0 SheetView paints).
        let paints_before = sheet_paints(cx);
        cx.update(|_, cx| {
            let mut next = cx.global::<Prefs>().clone();
            next.simulator.itl1 = 150;
            cx.set_global(next);
        });
        cx.run_until_parked();
        assert_eq!(sheet_paints(cx), paints_before);

        keys(cx, "escape");

        // Restarting with saved prefs.ron restores `wire_hops: true` onto the open canvas.
        let restart_cx = TestAppContext::single();
        restart_cx.update(|cx| {
            cx.set_global(PrefsPath(prefs_path.clone()));
            cx.set_global(crate::workspace::RecentFilesPath(dir.file("recent.ron")));
            cx.set_global(crate::workspace::WindowStatePath(dir.file("window.ron")));
            cx.set_global(crate::RecoveryDir(dir.file("recovery")));
            cx.set_global(crate::persist::RecentFiles::default());
        });
        let win = restart_cx
            .update(|cx| crate::open_workspace(cx, None))
            .expect("restart workspace");
        let restart_v = VisualTestContext::from_window(win.into(), &restart_cx);
        restart_v.run_until_parked();
        restart_cx.update(|cx| {
            let shell = win.read(cx).expect("restart shell");
            let canvas = shell
                .workspace_entity()
                .read(cx)
                .canvas()
                .expect("restart canvas");
            assert!(cx.global::<Prefs>().wire_hops);
            assert!(canvas.read(cx).wire_hops());
            assert!(canvas.read(cx).overlay().unwrap().read(cx).wire_hops());
        });
    }
}
