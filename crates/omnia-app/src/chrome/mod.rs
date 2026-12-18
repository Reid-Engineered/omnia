//! Window chrome views (U1.5, U1.6, U1.7).

pub mod dock;
pub mod menu_bar;
pub mod tab_strip;
pub mod title_bar;
pub mod toolbar;

pub use dock::DraftingDock;
pub use menu_bar::MenuBar;
pub use tab_strip::TabStrip;
pub use title_bar::TitleBar;
pub use toolbar::Toolbar;

/// Window-wide `tab_index` stops in `UINV12` order (`menu bar, toolbar, the open Toolbox,
/// sheet, instrument frames, strip, tabs, toggles, status bar`).
pub mod tab_order {
    /// Menu bar labels row (`UINV12` stop 1).
    pub const MENU_BAR: isize = 1_000;
    /// File toolbar group (`UINV12` stop 2).
    pub const TOOLBAR_FILE: isize = 2_000;
    /// Edit toolbar group (`UINV12` stop 2).
    pub const TOOLBAR_EDIT: isize = 2_100;
    /// Zoom toolbar group (`UINV12` stop 2).
    pub const TOOLBAR_ZOOM: isize = 2_200;
    /// Place category strip (`UINV12` stop 2).
    pub const TOOLBAR_PLACE_STRIP: isize = 2_300;
    /// In-use component dropdown trigger (`UINV12` stop 2).
    pub const TOOLBAR_IN_USE: isize = 2_400;
    /// Analysis selector trigger (`UINV12` stop 2).
    pub const TOOLBAR_ANALYSIS: isize = 2_500;
    /// Simulation toolbar group (`UINV12` stop 2).
    pub const TOOLBAR_SIM: isize = 2_600;
    /// The open Toolbox dock's tab group: its tabs, then the active pane's stops (`UINV12`,
    /// `UD22`). Between the toolbar and the sheet, its place on screen.
    pub const TOOLBOX_BASE: isize = 2_700;
    /// Active schematic sheet (`UINV12` stop 3).
    pub const SHEET: isize = 3_000;
    /// Base `tab_index` for floating instrument frames (`UINV12` stop 4).
    pub const INSTRUMENT_FRAME_BASE: isize = 4_000;
    /// Base `tab_index` for docked instrument strip icons (`UINV12` stop 5).
    pub const INSTRUMENT_STRIP_BASE: isize = 5_000;
    /// Base `tab_index` for sheet tabs (`UINV12` stop 6).
    pub const TAB_BASE: isize = 60_000;
    /// New-tab trigger at the end of the tab list (`UINV12` stop 6).
    pub const TAB_NEW: isize = 69_999;
    /// Base `tab_index` for panel visibility toggles (`UINV12` stop 7).
    pub const PANEL_TOGGLE_BASE: isize = 70_000;
    /// Status bar at the bottom of the workspace (`UINV12` stop 8).
    pub const STATUS_BAR: isize = 80_000;
    /// ERC indicator inside the status bar, opening the issues popover (`UINV12` stop 8,
    /// U6.2).
    pub const STATUS_ERC: isize = 80_100;

    /// Sets [`SHEET`] tab order and tab-stop reachability on the sheet's focus handle.
    pub fn configure_sheet_focus(handle: &gpui::FocusHandle) {
        let _ = handle.clone().tab_index(SHEET).tab_stop(true);
    }
}
