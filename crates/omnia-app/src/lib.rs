pub mod actions;
pub mod assets;
pub mod chrome;
pub mod document;
pub mod files;
pub mod instruments;
pub mod key_target;
pub mod keymap;
pub mod panels;
pub mod parts;
pub mod persist;
pub mod readout;
pub mod shell;
pub mod status_bar;
pub mod theme;
pub mod widgets;
pub mod workspace;

pub use files::{ErrorAction, FileError, FileErrorReport};
pub use shell::Shell;
pub use workspace::{RecentFilesPath, Workspace, WorkspaceEvent};

use gpui::{App, AppContext as _, WindowHandle};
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

/// Opens the main window with optional CLI file `paths` (`UD7`, `UD15`, section 10).
///
/// When `paths` is empty, opens one untitled document (`"Untitled 1"`). When `paths` is non-empty,
/// opens each path in a loading tab without creating a stray untitled document.
pub fn open_workspace_with_paths(
    cx: &mut App,
    frames: Option<NonZeroU64>,
    paths: Vec<PathBuf>,
) -> gpui::Result<WindowHandle<Shell>> {
    ActiveTheme::install(cx);
    install_recent_files(cx);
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
        let workspace = if paths.is_empty() {
            cx.new(|cx| Workspace::new(frames).with_sheet(cx))
        } else {
            cx.new(|cx| Workspace::new(frames).with_paths(paths, cx))
        };
        cx.new(|cx| Shell::new(workspace, window, cx))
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
