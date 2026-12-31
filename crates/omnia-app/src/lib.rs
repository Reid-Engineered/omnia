pub mod actions;
pub mod agent_activity;
pub mod agent_host;
pub mod agent_ipc;
pub mod approval;
pub mod assets;
pub mod chrome;
pub mod dialogs;
pub mod document;
pub mod files;
pub mod first_boot;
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
pub mod sim;
pub mod status_bar;
pub mod theme;
pub mod toast;
pub mod widgets;
pub mod workspace;

pub use agent_host::AgentHost;
pub use files::{ErrorAction, FileError, FileErrorReport};
pub use first_boot::FirstBootScreen;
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

/// Font family names of the four bundled SIL OFL 1.1 faces (UK7, UD17).
pub mod fonts {
    /// UI chrome (Inter 400/500/600).
    pub const UI: &str = "Inter";
    /// Values, shortcuts, paths, readouts and counts (Source Code Pro 400/500/600).
    pub const MONO: &str = "Source Code Pro";
    /// View, panel and drawer headers (Chakra Petch 500/600).
    pub const HEADER: &str = "Chakra Petch";
    /// Brand moments: the Setup tagline and first-run welcome (Asimovian).
    pub const BRAND: &str = "Asimovian";
}

/// Registers every bundled face (UK7, UD17) in a single font-table rebuild: Inter, Source Code
/// Pro, Chakra Petch headers, and Asimovian, then warms the four Frame-1 Workspace chrome faces
/// (`Inter` 400/500/600 and `Source Code Pro` 400) asynchronously on GPUI's background executor so
/// `cosmic-text` font-match discovery overlaps `Window::new` setup instead of blocking first draw
/// (`UB1`).
pub fn load_fonts(cx: &App) -> gpui::Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(include_bytes!("../../../vendor/fonts/inter/Inter-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../../vendor/fonts/inter/Inter-Medium.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../../../vendor/fonts/inter/Inter-SemiBold.ttf").as_slice()),
        Cow::Borrowed(
            include_bytes!("../../../vendor/fonts/source-code-pro/SourceCodePro-Regular.ttf")
                .as_slice(),
        ),
        Cow::Borrowed(
            include_bytes!("../../../vendor/fonts/source-code-pro/SourceCodePro-Medium.ttf")
                .as_slice(),
        ),
        Cow::Borrowed(
            include_bytes!("../../../vendor/fonts/source-code-pro/SourceCodePro-Semibold.ttf")
                .as_slice(),
        ),
        Cow::Borrowed(
            include_bytes!("../../../vendor/fonts/chakra-petch/ChakraPetch-Medium.ttf").as_slice(),
        ),
        Cow::Borrowed(
            include_bytes!("../../../vendor/fonts/chakra-petch/ChakraPetch-SemiBold.ttf")
                .as_slice(),
        ),
        Cow::Borrowed(
            include_bytes!("../../../vendor/asimovian/fonts/ttf/Asimovian-Regular.ttf").as_slice(),
        ),
    ])?;
    prewarm_chrome_fonts(cx);
    Ok(())
}

/// Prewarms the four font faces rendered on Frame 1 of `Workspace` one face at a time on the
/// background executor (`UB1`). Warming one face per `prewarm_fonts` call releases the text
/// system write lock between faces so main-thread layout is never stalled waiting on unrelated
/// faces.
fn prewarm_chrome_fonts(cx: &App) {
    let text_system = cx.text_system().clone();
    cx.background_executor()
        .spawn(async move {
            for (family, weight) in [
                (fonts::UI, gpui::FontWeight::NORMAL),
                (fonts::UI, gpui::FontWeight::MEDIUM),
                (fonts::UI, gpui::FontWeight::SEMIBOLD),
                (fonts::MONO, gpui::FontWeight::NORMAL),
            ] {
                text_system.prewarm_fonts(&[gpui::Font {
                    family: family.into(),
                    weight,
                    ..Default::default()
                }]);
            }
        })
        .detach();
}

/// Registers the 0.1 header and brand faces (UK7, UD17): Chakra Petch Medium and SemiBold, and
/// Asimovian Regular.
pub fn load_brand_fonts(cx: &App) -> gpui::Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(
            include_bytes!("../../../vendor/fonts/chakra-petch/ChakraPetch-Medium.ttf").as_slice(),
        ),
        Cow::Borrowed(
            include_bytes!("../../../vendor/fonts/chakra-petch/ChakraPetch-SemiBold.ttf")
                .as_slice(),
        ),
        Cow::Borrowed(
            include_bytes!("../../../vendor/asimovian/fonts/ttf/Asimovian-Regular.ttf").as_slice(),
        ),
    ])
}

/// The logical size Home and First boot are laid out for, in place of the window's. The golden
/// suite sets it, because its window must be larger than the image it takes (U9.5).
#[doc(hidden)]
pub struct ScreenSizeOverride(pub gpui::Size<gpui::Pixels>);

impl gpui::Global for ScreenSizeOverride {}

/// Width and height a whole-window screen has to fill: the window without the shadow that Linux
/// client decorations draw around it.
pub(crate) fn screen_size(window: &gpui::Window, cx: &App) -> (f32, f32) {
    if let Some(ScreenSizeOverride(size)) = cx.try_global() {
        return (f32::from(size.width), f32::from(size.height));
    }
    let viewport = window.viewport_size();
    let inset = if cfg!(target_os = "linux") {
        f32::from(window.client_inset().unwrap_or_default()) * 2.0
    } else {
        0.0
    };
    (
        (f32::from(viewport.width) - inset).max(0.0),
        (f32::from(viewport.height) - inset).max(0.0),
    )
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

/// Opens the main window per `UD15`: on First boot when `prefs.ron` is missing and neither
/// `--home` nor file `paths` were passed; on Home when `home` is set or `paths` is empty with
/// an existing `prefs.ron`; and on the workspace opening `paths` when files were passed without
/// `--home`.
pub fn open_app(
    cx: &mut App,
    frames: Option<NonZeroU64>,
    home: bool,
    paths: Vec<PathBuf>,
) -> gpui::Result<WindowHandle<Shell>> {
    open_shell_window(cx, frames, OpenMode::App { force_home: home }, paths)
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
    open_shell_window(cx, frames, OpenMode::Workspace, paths)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenMode {
    App { force_home: bool },
    Workspace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaunchTarget {
    FirstBoot,
    Home,
    Workspace,
}

struct PrefsInstallOutcome {
    missing: bool,
    warning: Option<(SharedString, SharedString)>,
}

struct GlobalAgentIpc(Option<agent_ipc::AgentIpcHandle>);
impl gpui::Global for GlobalAgentIpc {}

fn open_shell_window(
    cx: &mut App,
    frames: Option<NonZeroU64>,
    mode: OpenMode,
    paths: Vec<PathBuf>,
) -> gpui::Result<WindowHandle<Shell>> {
    let had_active_theme = cx.has_global::<ActiveTheme>();
    install_recent_files(cx);
    let projects_warning = install_projects(cx);
    install_window_state_path(cx);
    install_recovery_dir(cx);
    let prefs_outcome = install_prefs(cx);
    if !had_active_theme {
        let choice = cx
            .try_global::<persist::Prefs>()
            .map_or(theme::ThemeChoice::default(), |prefs| prefs.theme);
        cx.set_global(ActiveTheme::new(choice));
    }
    let target = match mode {
        OpenMode::Workspace => LaunchTarget::Workspace,
        OpenMode::App { force_home } => {
            if force_home {
                LaunchTarget::Home
            } else if !paths.is_empty() {
                LaunchTarget::Workspace
            } else if prefs_outcome.missing {
                LaunchTarget::FirstBoot
            } else {
                LaunchTarget::Home
            }
        }
    };
    cx.bind_keys(keymap::default_bindings());
    load_fonts(cx)?;
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
    let bounds = chrome::title_bar::default_window_bounds(cx);
    let mut agent_workspace = None;
    let mut agent_shell = None;
    let window = cx.open_window(chrome::title_bar::window_options(bounds), |window, cx| {
        let workspace = match target {
            LaunchTarget::FirstBoot | LaunchTarget::Home => {
                if paths.is_empty() {
                    cx.new(|cx| Workspace::new(None).with_empty_sheet(cx))
                } else {
                    cx.new(|cx| Workspace::new(None).with_paths(paths, cx))
                }
            }
            LaunchTarget::Workspace => {
                if paths.is_empty() {
                    cx.new(|cx| Workspace::new(frames).with_sheet(cx))
                } else {
                    cx.new(|cx| Workspace::new(frames).with_paths(paths, cx))
                }
            }
        };
        agent_workspace = Some(workspace.clone());
        for (title, detail) in prefs_outcome.warning.into_iter().chain(projects_warning) {
            workspace.update(cx, |ws, cx| {
                ws.push_toast(toast::ToastKind::Warning, title, Some(detail), cx);
            });
        }
        let shell = match target {
            LaunchTarget::FirstBoot => {
                cx.new(|cx| Shell::new_on_first_boot(workspace, frames, window, cx))
            }
            LaunchTarget::Home => cx.new(|cx| Shell::new_on_home(workspace, frames, window, cx)),
            LaunchTarget::Workspace => cx.new(|cx| Shell::new(workspace, window, cx)),
        };
        // UD15: the release's example circuits are Home's `Examples` and first-run starters.
        let home = shell.read(cx).home().clone();
        home.update(cx, |home, cx| {
            home.set_templates(home::bundled_examples(), cx)
        });
        agent_shell = Some(shell.clone());
        shell
    })?;
    if frames.is_none()
        && let (Some(ws), Some(shell)) = (agent_workspace, agent_shell)
        && !cx.has_global::<GlobalAgentIpc>()
    {
        let host = cx.new(|_| {
            agent_host::AgentHost::new(
                window.into(),
                ws.downgrade(),
                approval::app_policy(omnia_agent::Roots::empty()),
            )
        });
        host.update(cx, |host, cx| {
            host.set_shell(shell.downgrade(), cx);
        });
        match agent_ipc::start_default(host, cx) {
            Ok(handle) => {
                cx.set_global(GlobalAgentIpc(Some(handle)));
                cx.on_app_quit(|cx| {
                    if cx.has_global::<GlobalAgentIpc>()
                        && let Some(mut handle) = cx.global_mut::<GlobalAgentIpc>().0.take()
                    {
                        handle.shutdown_with_cx(cx);
                    }
                    async {}
                })
                .detach();
            }
            Err(err) => {
                eprintln!("omnia-app: local agent channel disabled: {err}");
            }
        }
    }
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

/// Loads the saved project folders (`UD26`); reads only `projects.ron`, never the folders (`UB1`).
/// Returns the toast for a file that could not be read.
fn install_projects(cx: &mut App) -> Option<(SharedString, SharedString)> {
    if cx.has_global::<persist::ProjectList>() {
        return None;
    }
    if !cx.has_global::<persist::ProjectsPath>()
        && let Some(dirs) = persist::Dirs::from_env()
    {
        cx.set_global(persist::ProjectsPath(dirs.projects_path()));
    }
    let outcome = cx
        .try_global::<persist::ProjectsPath>()
        .map(|path| persist::ProjectList::load_or_default(&path.0));
    let warning = outcome
        .as_ref()
        .and_then(|outcome| outcome.error())
        .map(|err| {
            (
                "Saved projects unreadable; starting with none.".into(),
                format!("{err}. The file is kept as projects.ron.bad when you add a project.")
                    .into(),
            )
        });
    cx.set_global(outcome.map(|o| o.into_value()).unwrap_or_default());
    if warning.is_some() {
        home::project_list::keep_unreadable_projects(cx);
    }
    cx.on_app_quit(|cx| {
        home::project_list::flush_projects(cx);
        async {}
    })
    .detach();
    warning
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

fn install_prefs(cx: &mut App) -> PrefsInstallOutcome {
    let prefs_path = cx
        .try_global::<PrefsPath>()
        .map(|p| p.0.clone())
        .or_else(|| persist::Dirs::from_env().map(|d| d.prefs_path()));
    let Some(path) = prefs_path else {
        let had_prefs = cx.has_global::<persist::Prefs>();
        if !had_prefs {
            cx.set_global(persist::Prefs::default());
        }
        return PrefsInstallOutcome {
            missing: !had_prefs,
            warning: None,
        };
    };
    if !cx.has_global::<PrefsPath>() {
        cx.set_global(PrefsPath(path.clone()));
    }
    match persist::Prefs::load_or_default(&path) {
        persist::LoadOutcome::Loaded(prefs) => {
            cx.set_global(prefs);
            PrefsInstallOutcome {
                missing: false,
                warning: None,
            }
        }
        persist::LoadOutcome::Missing(prefs) => {
            cx.set_global(prefs);
            PrefsInstallOutcome {
                missing: true,
                warning: None,
            }
        }
        persist::LoadOutcome::Unreadable { fallback, error } => {
            cx.set_global(fallback);
            PrefsInstallOutcome {
                missing: false,
                warning: Some((
                    "Preferences file unreadable; using defaults.".into(),
                    error.to_string().into(),
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn u1_10_load_fonts_registers_and_prewarms_chrome_faces(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            load_fonts(cx).expect("load bundled fonts");
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let ts = cx.text_system();
            for (family, weight) in [
                (fonts::UI, gpui::FontWeight::NORMAL),
                (fonts::UI, gpui::FontWeight::MEDIUM),
                (fonts::UI, gpui::FontWeight::SEMIBOLD),
                (fonts::MONO, gpui::FontWeight::NORMAL),
                (fonts::HEADER, gpui::FontWeight::SEMIBOLD),
                (fonts::BRAND, gpui::FontWeight::NORMAL),
            ] {
                let _id = ts.resolve_font(&gpui::Font {
                    family: family.into(),
                    weight,
                    ..Default::default()
                });
            }
        });
    }
}
