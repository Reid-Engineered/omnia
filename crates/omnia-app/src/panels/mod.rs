//! The Toolbox and bottom docks (UD12, UK11): layout arithmetic and the stub panels.
//!
//! The Toolbox dock sits left of the sheet; Spreadsheet and Results share the bottom dock, side
//! by side when both are open. [`DockLayout`] holds what the user chose (which docks are open
//! and their sizes) and [`DockLayout::resolve`] turns it into what is drawn for a given body:
//! sizes are clamped to the UK11 limits, a dock shrinks toward its minimum before the sheet goes
//! below [`SHEET_MIN_WIDTH`] x [`SHEET_MIN_HEIGHT`], and a dock that would still push it below
//! collapses. Giving way never changes what the user chose, so a larger window shows it again.
//! Splitter drags change the chosen size through [`DockLayout::drag_toolbox`] and
//! [`DockLayout::drag_bottom`], clamped the same way.
//!
//! The panels are stubs until their owning tasks fill them: each is its own cached view (UD4).
//! The Toolbox holds [`toolbox::ToolboxPanel`] (UD24), which draws its own two panels, the lower
//! one [`inspector::PartInspector`]; Results holds the simulation results panel.

pub mod hierarchy;
pub mod inspector;
pub mod project;
pub mod project_files;
mod reveal;
pub mod toolbox;
pub mod visibility;

use crate::{
    actions::KeyContext,
    theme::{self, ThemeObserver},
    widgets::splitter::SPLITTER_HIT_SIZE,
};
use gpui::{
    Context, FontWeight, IntoElement, Render, Role, SharedString, Window, div, prelude::*, px,
};

/// Toolbox dock default width (UK11).
pub const TOOLBOX_DEFAULT_WIDTH: f32 = 260.0;
/// Toolbox dock minimum width (UK11).
pub const TOOLBOX_MIN_WIDTH: f32 = 200.0;
/// Toolbox dock maximum width (UK11).
pub const TOOLBOX_MAX_WIDTH: f32 = 480.0;
/// Bottom dock default height (UK11).
pub const BOTTOM_DEFAULT_HEIGHT: f32 = 240.0;
/// Bottom dock minimum height (UK11).
pub const BOTTOM_MIN_HEIGHT: f32 = 120.0;
/// Bottom dock maximum height as a fraction of the body (UK11).
pub const BOTTOM_MAX_FRACTION: f32 = 0.6;
/// The sheet area never goes below this width (UK11).
pub const SHEET_MIN_WIDTH: f32 = 320.0;
/// The sheet area never goes below this height (UK11).
pub const SHEET_MIN_HEIGHT: f32 = 240.0;
/// Gap between Spreadsheet and Results when both are open (chosen: the 6 px of UK4's gaps).
pub const BOTTOM_PANEL_GAP: f32 = 6.0;
/// Gap between the Toolbox's two panels, the Inspector splitter's hit area (UK17).
pub const TOOLBOX_PANEL_GAP: f32 = SPLITTER_HIT_SIZE;
/// The Inspector's default height with its header (UK17).
pub const INSPECTOR_DEFAULT_HEIGHT: f32 = 208.0;
/// The Inspector's minimum height while expanded (UK17).
pub const INSPECTOR_MIN_HEIGHT: f32 = 120.0;
/// The Inspector's maximum height as a fraction of the Toolbox dock (UK17).
pub const INSPECTOR_MAX_FRACTION: f32 = 0.6;
/// Height the Toolbox's upper panel keeps while the Inspector can give way, down to its minimum
/// (chosen: header, search field, two rows and tabs).
pub const TOOLBOX_TOP_MIN_HEIGHT: f32 = 160.0;
/// A Toolbox dock lower than this opens with the Inspector collapsed (UK17).
pub const INSPECTOR_COLLAPSE_BELOW: f32 = 480.0;
/// Panel corner radius (chosen: the sheet's radius, UK4).
pub const PANEL_RADIUS: f32 = 10.0;

/// One of the three dockable panels (UD12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Panel {
    Toolbox,
    Spreadsheet,
    Results,
}

impl Panel {
    pub const ALL: [Self; 3] = [Self::Toolbox, Self::Spreadsheet, Self::Results];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Toolbox => "Toolbox",
            Self::Spreadsheet => "Spreadsheet",
            Self::Results => "Results",
        }
    }

    /// The panel's `debug_bounds` selector and element id.
    pub const fn selector(self) -> &'static str {
        match self {
            Self::Toolbox => "dock-toolbox",
            Self::Spreadsheet => "dock-spreadsheet",
            Self::Results => "dock-results",
        }
    }

    /// The registry id of the action that toggles it (Ctrl+1, 2, 3).
    pub const fn action_id(self) -> &'static str {
        match self {
            Self::Toolbox => "view.toolbox",
            Self::Spreadsheet => "view.spreadsheet",
            Self::Results => "view.results",
        }
    }
}

/// Which docks are open and their chosen sizes, in logical pixels (UD4: `Workspace` owns it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockLayout {
    pub toolbox: bool,
    pub spreadsheet: bool,
    pub results: bool,
    pub toolbox_width: f32,
    pub bottom_height: f32,
}

impl Default for DockLayout {
    /// Every dock closed, at its UK11 default size (UK4 draws the sheet with no dock open).
    fn default() -> Self {
        Self {
            toolbox: false,
            spreadsheet: false,
            results: false,
            toolbox_width: TOOLBOX_DEFAULT_WIDTH,
            bottom_height: BOTTOM_DEFAULT_HEIGHT,
        }
    }
}

/// What is drawn: the Toolbox width and the bottom dock height, `None` when closed or collapsed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedDocks {
    pub toolbox: Option<f32>,
    pub bottom: Option<f32>,
}

impl ResolvedDocks {
    /// The sheet area left inside `area` (the docks' region) by these docks.
    pub fn sheet_size(&self, area: (f32, f32)) -> (f32, f32) {
        let width = area.0 - self.toolbox.map_or(0.0, |w| w + SPLITTER_HIT_SIZE);
        let height = area.1 - self.bottom.map_or(0.0, |h| h + SPLITTER_HIT_SIZE);
        (width, height)
    }
}

/// The largest Toolbox width that keeps the sheet at least [`SHEET_MIN_WIDTH`] wide.
fn toolbox_room(area_width: f32) -> f32 {
    (area_width - SPLITTER_HIT_SIZE - SHEET_MIN_WIDTH).min(TOOLBOX_MAX_WIDTH)
}

/// The largest bottom dock height within UK11's 60% that keeps the sheet [`SHEET_MIN_HEIGHT`].
fn bottom_room(area_height: f32) -> f32 {
    (area_height - SPLITTER_HIT_SIZE - SHEET_MIN_HEIGHT).min(area_height * BOTTOM_MAX_FRACTION)
}

impl DockLayout {
    pub fn is_open(&self, panel: Panel) -> bool {
        match panel {
            Panel::Toolbox => self.toolbox,
            Panel::Spreadsheet => self.spreadsheet,
            Panel::Results => self.results,
        }
    }

    /// Opens a closed panel or closes an open one (Ctrl+1, 2, 3; instant, UK12).
    pub fn toggle(&mut self, panel: Panel) {
        let open = match panel {
            Panel::Toolbox => &mut self.toolbox,
            Panel::Spreadsheet => &mut self.spreadsheet,
            Panel::Results => &mut self.results,
        };
        *open = !*open;
    }

    pub fn bottom_open(&self) -> bool {
        self.spreadsheet || self.results
    }

    /// The docks drawn in `area` (`width`, `height`: the region the docks and the sheet share).
    /// A dock gives way to its minimum before the sheet goes below 320x240, and collapses when
    /// even its minimum would (UD12, UK11).
    pub fn resolve(&self, area: (f32, f32)) -> ResolvedDocks {
        let toolbox = self.toolbox.then(|| {
            let room = toolbox_room(area.0);
            (room >= TOOLBOX_MIN_WIDTH).then(|| {
                self.toolbox_width
                    .clamp(TOOLBOX_MIN_WIDTH, TOOLBOX_MAX_WIDTH)
                    .min(room)
            })
        });
        let bottom = self.bottom_open().then(|| {
            let room = bottom_room(area.1);
            (room >= BOTTOM_MIN_HEIGHT).then(|| {
                self.bottom_height
                    .clamp(BOTTOM_MIN_HEIGHT, area.1 * BOTTOM_MAX_FRACTION)
                    .min(room)
            })
        });
        ResolvedDocks {
            toolbox: toolbox.flatten(),
            bottom: bottom.flatten(),
        }
    }

    /// A Toolbox splitter drag by `delta` (positive widens), from the drawn width, clamped to
    /// UK11 and the sheet's minimum. Returns whether the width changed; a drag that cannot
    /// move the splitter leaves the chosen width alone.
    pub fn drag_toolbox(&mut self, delta: f32, area: (f32, f32)) -> bool {
        let Some(drawn) = self.resolve(area).toolbox else {
            return false;
        };
        let room = toolbox_room(area.0);
        let width = (drawn + delta).clamp(TOOLBOX_MIN_WIDTH, room.max(TOOLBOX_MIN_WIDTH));
        let changed = width != drawn;
        if changed {
            self.toolbox_width = width;
        }
        changed
    }

    /// A bottom splitter drag by `delta` (positive moves the splitter down, so the dock
    /// shrinks), from the drawn height, clamped to UK11 and the sheet's minimum. Returns whether
    /// the height changed; a drag that cannot move the splitter leaves the chosen height alone.
    pub fn drag_bottom(&mut self, delta: f32, area: (f32, f32)) -> bool {
        let Some(drawn) = self.resolve(area).bottom else {
            return false;
        };
        let room = bottom_room(area.1);
        let height = (drawn - delta).clamp(BOTTOM_MIN_HEIGHT, room.max(BOTTOM_MIN_HEIGHT));
        let changed = height != drawn;
        if changed {
            self.bottom_height = height;
        }
        changed
    }
}

/// A dock panel before its owning task fills it: a titled, empty card (UK11). Its own cached
/// view (UD4), notified by nothing.
pub struct StubPanel {
    panel: Panel,
    content: Option<gpui::AnyView>,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl StubPanel {
    pub fn new(panel: Panel) -> Self {
        Self {
            panel,
            content: None,
            renders: 0,
            theme_observer: ThemeObserver::default(),
        }
    }

    /// Replaces the stub placeholder inside this dock with a live view (`S3.5`),
    /// preserving the outer `dock-*` selector, focus context, and `PANEL_RADIUS` frame.
    pub fn set_content(&mut self, content: impl Into<gpui::AnyView>, cx: &mut Context<Self>) {
        self.content = Some(content.into());
        cx.notify();
    }

    pub fn panel(&self) -> Panel {
        self.panel
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }
}

impl Render for StubPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let selector = self.panel.selector();
        let title: SharedString = self.panel.label().into();
        let base = div()
            .id(selector)
            .debug_selector(move || selector.to_owned())
            .key_context(KeyContext::Panel.as_str())
            .role(Role::Group)
            .aria_label(title.clone())
            .size_full()
            .flex()
            .flex_col();
        // The Toolbox draws two panels of its own, with the backdrop between them (UK17).
        if self.panel == Panel::Toolbox
            && let Some(content) = &self.content
        {
            return base.child(content.clone());
        }
        let base = base
            .rounded(px(PANEL_RADIUS))
            .bg(theme::color(active.bg_panel));
        if let Some(content) = &self.content {
            return base.overflow_hidden().child(content.clone());
        }
        base.gap(px(6.0))
            .p(px(12.0))
            .child(
                // UK7: panel headers in Chakra Petch SemiBold.
                div()
                    .font_family(crate::fonts::HEADER)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(13.5))
                    .text_color(theme::color(active.text_primary))
                    .child(title),
            )
            .child(
                div()
                    .font_family("Inter")
                    .text_size(px(12.0))
                    // UQ1/UD20: `text/muted` on `bg/panel` fails 4.5:1; step up to
                    // `text/secondary` (4.95:1+ in both themes).
                    .text_color(theme::color(active.text_secondary))
                    .child("Nothing here yet"),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The docks' region at 1440x900 (UK4: the sheet is 1366x718 with no dock open).
    const AREA: (f32, f32) = (1366.0, 718.0);

    #[test]
    fn closed_docks_leave_the_whole_area_to_the_sheet() {
        let resolved = DockLayout::default().resolve(AREA);
        assert_eq!(
            resolved,
            ResolvedDocks {
                toolbox: None,
                bottom: None
            }
        );
        assert_eq!(resolved.sheet_size(AREA), AREA);
    }

    #[test]
    fn uk11_open_docks_take_their_default_sizes() {
        let layout = DockLayout {
            toolbox: true,
            spreadsheet: true,
            ..DockLayout::default()
        };
        let resolved = layout.resolve(AREA);
        assert_eq!(resolved.toolbox, Some(TOOLBOX_DEFAULT_WIDTH));
        assert_eq!(resolved.bottom, Some(BOTTOM_DEFAULT_HEIGHT));
        assert_eq!(resolved.sheet_size(AREA), (1100.0, 472.0));
    }

    #[test]
    fn uk11_drags_clamp_to_the_limits() {
        let mut layout = DockLayout {
            toolbox: true,
            results: true,
            ..DockLayout::default()
        };
        assert!(layout.drag_toolbox(1000.0, AREA));
        assert_eq!(layout.resolve(AREA).toolbox, Some(TOOLBOX_MAX_WIDTH));
        assert!(layout.drag_toolbox(-1000.0, AREA));
        assert_eq!(layout.resolve(AREA).toolbox, Some(TOOLBOX_MIN_WIDTH));
        assert!(!layout.drag_toolbox(-1.0, AREA), "already at the minimum");

        // Up widens the bottom dock: at most 60% of the body, at least 120.
        assert!(layout.drag_bottom(-1000.0, AREA));
        assert_eq!(
            layout.resolve(AREA).bottom,
            Some(AREA.1 * BOTTOM_MAX_FRACTION)
        );
        assert!(layout.drag_bottom(1000.0, AREA));
        assert_eq!(layout.resolve(AREA).bottom, Some(BOTTOM_MIN_HEIGHT));
    }

    #[test]
    fn uk11_docks_give_way_then_collapse_before_the_sheet_goes_below_320x240() {
        let layout = DockLayout {
            toolbox: true,
            spreadsheet: true,
            results: true,
            toolbox_width: TOOLBOX_MAX_WIDTH,
            bottom_height: 400.0,
        };
        // Wide and tall enough: the chosen sizes, clamped to UK11.
        for width in (200..=1600).step_by(7) {
            for height in (100..=900).step_by(11) {
                let area = (width as f32, height as f32);
                let resolved = layout.resolve(area);
                let (sheet_w, sheet_h) = resolved.sheet_size(area);
                if let Some(w) = resolved.toolbox {
                    assert!((TOOLBOX_MIN_WIDTH..=TOOLBOX_MAX_WIDTH).contains(&w));
                    assert!(sheet_w >= SHEET_MIN_WIDTH, "{area:?}: sheet {sheet_w} wide");
                } else {
                    // Collapsed only when even the minimum would not fit.
                    assert!(area.0 - SPLITTER_HIT_SIZE - TOOLBOX_MIN_WIDTH < SHEET_MIN_WIDTH);
                }
                if let Some(h) = resolved.bottom {
                    assert!(h >= BOTTOM_MIN_HEIGHT && h <= area.1 * BOTTOM_MAX_FRACTION);
                    assert!(
                        sheet_h >= SHEET_MIN_HEIGHT,
                        "{area:?}: sheet {sheet_h} high"
                    );
                } else {
                    assert!(
                        area.1 - SPLITTER_HIT_SIZE - BOTTOM_MIN_HEIGHT < SHEET_MIN_HEIGHT
                            || area.1 * BOTTOM_MAX_FRACTION < BOTTOM_MIN_HEIGHT
                    );
                }
            }
        }
    }

    /// UD12 at the UK1 minimum: with every dock open both give way no further than they must
    /// and neither collapses; just below what even their minimums need, each collapses.
    #[test]
    fn utc_small_docks_at_the_minimum_window() {
        let layout = DockLayout {
            toolbox: true,
            spreadsheet: true,
            results: true,
            ..DockLayout::default()
        };
        let area = crate::workspace::dock_area((960.0, 600.0));
        let resolved = layout.resolve(area);
        assert_eq!(resolved.toolbox, Some(TOOLBOX_DEFAULT_WIDTH));
        assert_eq!(
            resolved.bottom,
            Some(area.1 - SPLITTER_HIT_SIZE - SHEET_MIN_HEIGHT),
            "the bottom dock gives way so the sheet keeps 240"
        );
        assert!(resolved.sheet_size(area).0 >= SHEET_MIN_WIDTH);
        assert_eq!(resolved.sheet_size(area).1, SHEET_MIN_HEIGHT);

        let narrowest = SHEET_MIN_WIDTH + SPLITTER_HIT_SIZE + TOOLBOX_MIN_WIDTH;
        let shortest = SHEET_MIN_HEIGHT + SPLITTER_HIT_SIZE + BOTTOM_MIN_HEIGHT;
        let fits = layout.resolve((narrowest, shortest));
        assert_eq!(fits.toolbox, Some(TOOLBOX_MIN_WIDTH));
        assert_eq!(fits.bottom, Some(BOTTOM_MIN_HEIGHT));
        let collapsed = layout.resolve((narrowest - 1.0, shortest - 1.0));
        assert_eq!((collapsed.toolbox, collapsed.bottom), (None, None));
    }

    /// A splitter that cannot move in a small window must not overwrite the chosen size
    /// with the size the dock gave way to.
    #[test]
    fn a_drag_that_cannot_move_keeps_the_chosen_sizes() {
        let mut layout = DockLayout {
            toolbox: true,
            results: true,
            toolbox_width: TOOLBOX_MAX_WIDTH,
            ..DockLayout::default()
        };
        let small = (
            SHEET_MIN_WIDTH + SPLITTER_HIT_SIZE + 300.0,
            SHEET_MIN_HEIGHT + SPLITTER_HIT_SIZE + 150.0,
        );
        assert_eq!(layout.resolve(small).toolbox, Some(300.0));
        assert_eq!(layout.resolve(small).bottom, Some(150.0));
        // Both splitters are already as far as the sheet's minimum lets them go.
        for delta in [0.0, 40.0] {
            assert!(!layout.drag_toolbox(delta, small));
            assert!(!layout.drag_bottom(-delta, small));
        }
        assert_eq!(layout.toolbox_width, TOOLBOX_MAX_WIDTH);
        assert_eq!(layout.bottom_height, BOTTOM_DEFAULT_HEIGHT);
        assert_eq!(layout.resolve(AREA).toolbox, Some(TOOLBOX_MAX_WIDTH));
        assert_eq!(layout.resolve(AREA).bottom, Some(BOTTOM_DEFAULT_HEIGHT));
    }

    #[test]
    fn toggles_flip_one_panel() {
        let mut layout = DockLayout::default();
        for panel in Panel::ALL {
            layout.toggle(panel);
            assert!(layout.is_open(panel));
        }
        assert!(layout.bottom_open());
        layout.toggle(Panel::Spreadsheet);
        assert!(layout.bottom_open(), "Results keeps the bottom dock open");
        layout.toggle(Panel::Results);
        assert!(!layout.bottom_open());
    }
}
