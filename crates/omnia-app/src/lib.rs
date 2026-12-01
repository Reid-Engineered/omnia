pub mod actions;
pub mod assets;
pub mod chrome;
pub mod document;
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

pub use shell::Shell;
pub use workspace::Workspace;

use gpui::{App, AppContext as _, WindowHandle};
use std::{borrow::Cow, num::NonZeroU64};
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
    ActiveTheme::install(cx);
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
        let workspace = cx.new(|cx| Workspace::new(frames).with_sheet(cx));
        cx.new(|cx| Shell::new(workspace, window, cx))
    })?;
    cx.activate(true);
    Ok(window)
}
