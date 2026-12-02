pub mod actions;
pub mod assets;
pub mod chrome;
pub mod dialogs;
pub mod document;
pub mod files;
pub mod home;
pub mod instruments;
pub mod key_target;
pub mod keymap;
pub mod panels;
pub mod parts;
pub mod persist;
pub mod readout;
pub mod recovery;
pub mod shell;
pub mod status_bar;
pub mod theme;
pub mod toast;
pub mod widgets;
pub mod workspace;

pub use files::{ErrorAction, FileError, FileErrorReport};
pub use home::HomeScreen;
pub use recovery::{
    RECOVERY_LOCK_EXTENSION, RecoveryDir, RecoveryEntry, RecoveryMeta, RecoveryOrigin,
    is_recovery_id_locked, recovery_lock_path, try_lock_recovery_id,
};
pub use shell::Shell;
pub use workspace::{PrefsPath, RecentFilesPath, WindowStatePath, Workspace, WorkspaceEvent};

use gpui::{App, AppContext as _, SharedString, WindowHandle};
use std::{borrow::Cow, num::NonZeroU64, path::PathBuf};
use theme::ActiveTheme;

pub fn load_fonts(cx: &App) -> gpui::Result<()> {
    load_fonts_with(cx, Cow::Borrowed)
}

#[doc(hidden)]
pub fn load_fonts_with(
    cx: &App,
    mut transform: impl FnMut(&'static [u8]) -> Cow<'static, [u8]>,
) -> gpui::Result<()> {
    cx.text_system().add_fonts(vec![
        transform(include_bytes!("../../../vendor/fonts/inter/Inter-Regular.ttf").as_slice()),
        transform(include_bytes!("../../../vendor/fonts/inter/Inter-Medium.ttf").as_slice()),
        transform(include_bytes!("../../../vendor/fonts/inter/Inter-SemiBold.ttf").as_slice()),
        transform(
            include_bytes!("../../../vendor/fonts/source-code-pro/SourceCodePro-Regular.ttf")
                .as_slice(),
        ),
        transform(
            include_bytes!("../../../vendor/fonts/source-code-pro/SourceCodePro-Medium.ttf")
                .as_slice(),
        ),
        transform(
            include_bytes!("../../../vendor/fonts/source-code-pro/SourceCodePro-Semibold.ttf")
                .as_slice(),
        ),
    ])
}

/// Builds the GPUI application with the embedded Tabler icon assets attached (UD17, UG14).
pub fn application() -> gpui::Application {
    gpui_platform::application().with_assets(assets::Assets)
}

/// Opens the main window per `UD15`: on Home when `home` is set or `paths` is empty, and on
/// the workspace opening `paths` when files were passed without `--home`.
pub fn open_app(
    cx: &mut App,
    frames: Option<NonZeroU64>,
    home: bool,
    paths: Vec<PathBuf>,
) -> gpui::Result<WindowHandle<Shell>> {
    open_shell_window(cx, frames, home || paths.is_empty(), paths)
}

/// Opens the main window: `Shell` over a `Workspace` with one untitled document, at UK1's
/// default size, with the shell's keymap (UD3). The canvas's standalone keymap is not bound
/// beside it (UINV4; `omnia_canvas::keymap`): Esc reaches `SheetCanvas::cancel` through the
/// `KeyTarget` router, and the canvas's other keys arrive as registry actions (U5.1).
pub fn open_workspace(
    cx: &mut App,
    frames: Option<NonZeroU64>,
) -> gpui::Result<WindowHandle<Shell>> {
    open_workspace_with_paths(cx, frames, Vec::new())
}

/// Opens the main window on `Workspace` with optional CLI file `paths` (`UD7`, `UD15`, section 10).
///
/// When `paths` is empty, opens one untitled document (`"Untitled 1"`). When `paths` is non-empty,
/// opens each path in a loading tab without creating a stray untitled document.
pub fn open_workspace_with_paths(
    cx: &mut App,
    frames: Option<NonZeroU64>,
    paths: Vec<PathBuf>,
) -> gpui::Result<WindowHandle<Shell>> {
    open_shell_window(cx, frames, false, paths)
}

fn open_shell_window(
    cx: &mut App,
    frames: Option<NonZeroU64>,
    start_on_home: bool,
    paths: Vec<PathBuf>,
) -> gpui::Result<WindowHandle<Shell>> {
    ActiveTheme::install(cx);
    install_recent_files(cx);
    install_window_state_path(cx);
    install_recovery_dir(cx);
    let prefs_warning = install_prefs(cx);
    cx.bind_keys(keymap::default_bindings());
    load_fonts(cx)?;
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
    let bounds = chrome::title_bar::default_window_bounds(cx);
    let window = cx.open_window(chrome::title_bar::window_options(bounds), |window, cx| {
        let workspace = if start_on_home {
            if paths.is_empty() {
                cx.new(|cx| Workspace::new(None).with_empty_sheet(cx))
            } else {
                cx.new(|cx| Workspace::new(None).with_paths(paths, cx))
            }
        } else if paths.is_empty() {
            cx.new(|cx| Workspace::new(frames).with_sheet(cx))
        } else {
            cx.new(|cx| Workspace::new(frames).with_paths(paths, cx))
        };
        if let Some((title, detail)) = prefs_warning {
            workspace.update(cx, |ws, cx| {
                ws.push_toast(toast::ToastKind::Warning, title, Some(detail), cx);
            });
        }
        if start_on_home {
            cx.new(|cx| Shell::new_on_home(workspace, frames, window, cx))
        } else {
            cx.new(|cx| Shell::new(workspace, window, cx))
        }
    })?;
    cx.activate(true);
    Ok(window)
}

fn install_recent_files(cx: &mut App) {
    if let Some(dirs) = persist::Dirs::from_env() {
        let recent_path = dirs.recent_path();
        if !cx.has_global::<persist::RecentFiles>() {
            let recent = persist::RecentFiles::load_or_default(&recent_path).into_value();
            cx.set_global(recent);
        }
        if !cx.has_global::<RecentFilesPath>() {
            cx.set_global(RecentFilesPath(recent_path));
        }
    } else if !cx.has_global::<persist::RecentFiles>() {
        cx.set_global(persist::RecentFiles::default());
    }
}

fn install_window_state_path(cx: &mut App) {
    if !cx.has_global::<WindowStatePath>()
        && let Some(dirs) = persist::Dirs::from_env()
    {
        cx.set_global(WindowStatePath(dirs.window_path()));
    }
}

fn install_recovery_dir(cx: &mut App) {
    if !cx.has_global::<RecoveryDir>()
        && let Some(dirs) = persist::Dirs::from_env()
    {
        cx.set_global(RecoveryDir(dirs.recovery_dir()));
    }
}

fn install_prefs(cx: &mut App) -> Option<(SharedString, SharedString)> {
    let prefs_path = cx
        .try_global::<PrefsPath>()
        .map(|p| p.0.clone())
        .or_else(|| persist::Dirs::from_env().map(|d| d.prefs_path()));
    let Some(path) = prefs_path else {
        if !cx.has_global::<persist::Prefs>() {
            cx.set_global(persist::Prefs::default());
        }
        return None;
    };
    if !cx.has_global::<PrefsPath>() {
        cx.set_global(PrefsPath(path.clone()));
    }
    match persist::Prefs::load_or_default(&path) {
        persist::LoadOutcome::Loaded(prefs) | persist::LoadOutcome::Missing(prefs) => {
            cx.set_global(prefs);
            None
        }
        persist::LoadOutcome::Unreadable { fallback, error } => {
            cx.set_global(fallback);
            Some((
                "Preferences file unreadable; using defaults.".into(),
                error.to_string().into(),
            ))
        }
    }
}
