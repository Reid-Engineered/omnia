//! The 36 px title and menu bar row (UD1, UK2, US1).
//!
//! One client-drawn row holds the bare globe mark, the [`MenuBar`] (its own cached view, UD4), the
//! centred title and the window controls. There is no system title bar above it:
//!
//! - Windows: the window is opened with `TitlebarOptions { appears_transparent: true }`
//!   ([`window_options`]); the empty part of the row is `WindowControlArea::Drag` and the three
//!   controls are `Min`, `Max` and `Close`, so the system handles dragging, double-click
//!   maximise and snap layouts (UG5).
//! - Linux: [`window_options`] requests `WindowDecorations::Client`. US1 (UH1, 2026-11-29)
//!   confirmed it on KDE Plasma Wayland. The row drags with `start_window_move` (double-click
//!   zooms), the controls call `minimize_window`, `zoom_window` and the close path, and
//!   [`window_frame`] gives the window edge a 6 px resize border through `set_client_inset` and
//!   `start_window_resize`, with no added shadow. If the compositor answers
//!   `Decorations::Server`, the row keeps the menus and title but hides its controls and drags
//!   nothing: the system title bar above does that.
//!
//! The title mirrors into `set_window_title` so the task switcher shows it (UD1). Colours come
//! from theme tokens only (UINV1).

use super::menu_bar::MenuBar;
use crate::actions::ShowHome;
use crate::keymap;
use crate::theme::{self, ThemeObserver};
use crate::widgets::{BrandMark, Icon, Tooltip, button, tooltip::TOOLTIP_DELAY};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, Decorations, Div, Element, ElementId, Entity,
    GlobalElementId, Hsla, InspectorElementId, IntoElement, LayoutId, MouseButton, Pixels, Point,
    Position, Render, ResizeEdge, Role, SharedString, Size, Stateful, Style, StyleRefinement,
    TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowDecorations, WindowOptions,
    div, point, prelude::*, px, relative, size,
};
use std::{cell::RefCell, rc::Rc};

/// Height of the title and menu bar row (UK2).
pub const TITLE_BAR_HEIGHT: f32 = 36.0;
/// Logo slot size (UK2: 22x22); the bare globe mark is centred in it.
pub const LOGO_SIZE: f32 = 22.0;
/// Logo tile origin x on Windows/Linux (UK2: (12, 7)).
pub const LOGO_X: f32 = 12.0;
/// Logo tile origin y (UK2: (12, 7)).
pub const LOGO_Y: f32 = 7.0;
/// Native macOS traffic-light origin (x, y) centring the buttons inside [`TITLE_BAR_HEIGHT`].
pub const MACOS_TRAFFIC_LIGHT_X: f32 = 12.0;
pub const MACOS_TRAFFIC_LIGHT_Y: f32 = 11.0;
/// Left inset reserved for native macOS traffic lights when the window is not full screen.
pub const MACOS_TRAFFIC_LIGHT_INSET: f32 = 78.0;
/// Corner radius of the pre-0.1 logo tile (UQ6); the 0.1 mark has no tile (UK2).
pub const LOGO_RADIUS: f32 = 6.0;
/// Where the menu bar's first hit box starts: the first label's text sits at x = 48 (UK2),
/// inside a box padded by half the 20 px label spacing.
pub const MENU_BAR_X: f32 = 38.0;
/// Space before the menu bar's hit box in the bare Home row: the first label's text sits 16 px
/// from the main column's left edge (UK8 Option B, chosen).
pub const BARE_MENU_INSET: f32 = 6.0;
/// Window-control icon size (UK2: 16 px).
pub const WINDOW_CONTROL_ICON: f32 = 16.0;
/// Window-control pitch: icon centres are 30 apart (UK2); each control's hit box is that wide.
pub const WINDOW_CONTROL_PITCH: f32 = 30.0;
/// Space between the close control's hit box and the right edge (chosen).
pub const WINDOW_CONTROL_MARGIN: f32 = 8.0;
/// Title text size (UK2: Inter 12.5).
pub const TITLE_TEXT_SIZE: f32 = 12.5;
/// Minimum horizontal gap between the window title and adjacent menu labels or window controls.
pub const TITLE_GAP: f32 = 12.0;
/// Resize border on Linux client decorations (UD1, US1).
pub const RESIZE_INSET: f32 = 6.0;
/// Default window size (UK1).
pub const DEFAULT_WINDOW_SIZE: Size<Pixels> = Size {
    width: px(1440.0),
    height: px(900.0),
};
/// Minimum window size (UK1).
pub const MIN_WINDOW_SIZE: Size<Pixels> = Size {
    width: px(960.0),
    height: px(600.0),
};

/// The application name shown in the title (UD1).
pub const APP_NAME: &str = "Omnia";

/// The title text for a document: `<file name> — Omnia`, with the modified dot after the file
/// name while modified; `Omnia` with no document (Home, First boot) (UD1).
pub fn window_title(document: Option<&str>, modified: bool) -> String {
    match document {
        None => APP_NAME.to_owned(),
        Some(name) if modified => format!("{name} \u{2022} \u{2014} {APP_NAME}"),
        Some(name) => format!("{name} \u{2014} {APP_NAME}"),
    }
}

/// Window options for the client-drawn chrome (UD1, UK1): a transparent system title bar on
/// Windows and macOS (with native traffic lights positioned inside the 36 px row), client
/// decorations requested on Linux, and the UK1 minimum size.
pub fn window_options(bounds: Bounds<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(APP_NAME.into()),
            appears_transparent: true,
            traffic_light_position: cfg!(target_os = "macos")
                .then_some(point(px(MACOS_TRAFFIC_LIGHT_X), px(MACOS_TRAFFIC_LIGHT_Y))),
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_min_size: Some(MIN_WINDOW_SIZE),
        ..Default::default()
    }
}

/// Left inset before the logo tile: reserves room for the native traffic lights on windowed macOS,
/// and stays at [`LOGO_X`] on Windows, Linux, and macOS full screen (where traffic lights hide).
pub fn logo_x(window: &Window) -> f32 {
    if cfg!(target_os = "macos") && !window.is_fullscreen() {
        MACOS_TRAFFIC_LIGHT_INSET
    } else {
        LOGO_X
    }
}

/// Whether this window draws its own right-hand controls: never on macOS (AppKit draws native
/// traffic lights on the left), always on Windows, and on Linux only when the compositor granted
/// client decorations (the `Decorations::Server` fallback guard, US1).
pub fn draws_window_controls(window: &Window) -> bool {
    if cfg!(target_os = "macos") {
        false
    } else if cfg!(target_os = "linux") {
        matches!(window.window_decorations(), Decorations::Client { .. })
    } else {
        true
    }
}

/// Makes `area` the row's drag area (UD1, UG5): a native drag region on Windows,
/// `start_window_move` (double-click zooms) under Linux client decorations, nothing under the
/// `Decorations::Server` fallback.
pub fn drag_area(area: Div, window: &Window) -> Div {
    if cfg!(target_os = "linux") {
        if draws_window_controls(window) {
            area.on_mouse_down(MouseButton::Left, |event, window, _| {
                if event.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            })
        } else {
            area
        }
    } else {
        area.window_control_area(WindowControlArea::Drag)
    }
}

/// Applies the window frame to the window root (`Shell`): on Linux with client decorations, a
/// 6 px resize border with no shadow (`set_client_inset`, `start_window_resize`); nothing on
/// Windows, nothing when maximised, nothing under the `Decorations::Server` fallback (UD1,
/// US1).
pub fn window_frame(root: Div, window: &mut Window) -> Div {
    if !cfg!(target_os = "linux") {
        return root;
    }
    let inset = if draws_window_controls(window) && !window.is_maximized() {
        px(RESIZE_INSET)
    } else {
        px(0.0)
    };
    if window.client_inset().unwrap_or_default() != inset {
        window.set_client_inset(inset);
    }
    if inset == px(0.0) {
        return root;
    }
    // A capture handler on the padded root wins over children at the edges and corners.
    root.p(inset)
        .capture_any_mouse_down(move |event, window, cx| {
            if event.button == MouseButton::Left
                && let Some(edge) = resize_edge(event.position, window.viewport_size(), inset)
            {
                cx.stop_propagation();
                window.start_window_resize(edge);
            }
        })
}

/// The resize edge under `position` for a border `inset` wide, if any.
pub fn resize_edge(
    position: Point<Pixels>,
    viewport: Size<Pixels>,
    inset: Pixels,
) -> Option<ResizeEdge> {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let axis = |value: Pixels, limit: Pixels| {
        if value < inset {
            Less
        } else if value >= limit - inset {
            Greater
        } else {
            Equal
        }
    };
    match (
        axis(position.x, viewport.width),
        axis(position.y, viewport.height),
    ) {
        (Less, Less) => Some(ResizeEdge::TopLeft),
        (Equal, Less) => Some(ResizeEdge::Top),
        (Greater, Less) => Some(ResizeEdge::TopRight),
        (Less, Equal) => Some(ResizeEdge::Left),
        (Equal, Equal) => None,
        (Greater, Equal) => Some(ResizeEdge::Right),
        (Less, Greater) => Some(ResizeEdge::BottomLeft),
        (Equal, Greater) => Some(ResizeEdge::Bottom),
        (Greater, Greater) => Some(ResizeEdge::BottomRight),
    }
}

/// One of the three window controls (UK2, UD1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowControl {
    Minimize,
    Maximize,
    Close,
}

impl WindowControl {
    /// Left to right (UK2: minus, square, x).
    pub const ALL: [Self; 3] = [Self::Minimize, Self::Maximize, Self::Close];

    const fn icon(self) -> &'static str {
        match self {
            Self::Minimize => "minus",
            Self::Maximize => "square",
            Self::Close => "x",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Minimize => "Minimize",
            Self::Maximize => "Maximize",
            Self::Close => "Close",
        }
    }

    /// Debug selector of the control's hit box.
    pub const fn selector(self) -> &'static str {
        match self {
            Self::Minimize => "window-minimize",
            Self::Maximize => "window-maximize",
            Self::Close => "window-close",
        }
    }

    const fn area(self) -> WindowControlArea {
        match self {
            Self::Minimize => WindowControlArea::Min,
            Self::Maximize => WindowControlArea::Max,
            Self::Close => WindowControlArea::Close,
        }
    }
}

/// The title and menu bar row (UD1, UK2). Embed with `.cached(..)` at full width and
/// [`TITLE_BAR_HEIGHT`] (UD4); the menu bar inside is cached again, so opening menus and hover
/// notify only [`MenuBar`].
pub struct TitleBar {
    menu_bar: Entity<MenuBar>,
    title: SharedString,
    /// Home (UK8 Option B): the row sits above the main sheet beside the unified sidebar, so it
    /// draws no logo slot, no centred title text and no traffic-light inset, and fills with
    /// `bg/panel`.
    bare: bool,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl TitleBar {
    /// Creates the row around `menu_bar` with the title `Omnia`.
    pub fn new(menu_bar: Entity<MenuBar>) -> Self {
        Self {
            theme_observer: ThemeObserver::default(),
            menu_bar,
            title: APP_NAME.into(),
            bare: false,
            renders: 0,
        }
    }

    /// The Home variant of the row (UK8 Option B): no logo slot, no centred title text and no
    /// traffic-light inset, on `bg/panel`, with the menus starting [`BARE_MENU_INSET`] from the
    /// row's left edge.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    /// Whether this is the Home variant ([`Self::bare`]).
    pub fn is_bare(&self) -> bool {
        self.bare
    }

    /// The menu bar view (the `Shell` root attaches its F10 and Alt+letter actions).
    pub fn menu_bar(&self) -> &Entity<MenuBar> {
        &self.menu_bar
    }

    /// The drawn title.
    pub fn title(&self) -> &SharedString {
        &self.title
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Shows `document` (or no document) in the drawn title and the window title (UD1).
    /// Notifies only when the text changes.
    pub fn set_document(
        &mut self,
        document: Option<&str>,
        modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = window_title(document, modified);
        if *self.title != title {
            window.set_window_title(&title);
            self.title = title.into();
            cx.notify();
        }
    }
}

fn window_control(control: WindowControl, cx: &App) -> Stateful<Div> {
    let active = theme::theme(cx);
    let selector = control.selector();
    let element = div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .role(Role::Button)
        .aria_label(control.label())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(WINDOW_CONTROL_PITCH))
        .h(px(TITLE_BAR_HEIGHT))
        .hover(|style| style.bg(theme::color(active.bg_raised)))
        .child(
            Icon::new(control.icon())
                .size(px(WINDOW_CONTROL_ICON))
                .color(active.text_secondary),
        );
    if cfg!(target_os = "linux") {
        // Client decorations: the controls ask the compositor (UG5). Close goes through the
        // close path (`UD7`, `U2.4`).
        element.on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            match control {
                WindowControl::Minimize => window.minimize_window(),
                WindowControl::Maximize => window.zoom_window(),
                WindowControl::Close => window.dispatch_action(Box::new(crate::actions::Quit), cx),
            }
        })
    } else {
        // Native hit-test codes: the system runs minimise, maximise and close (UG5).
        element.window_control_area(control.area())
    }
}

impl Render for TitleBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let controls = draws_window_controls(window);
        let row = div()
            .id("title-bar")
            .debug_selector(|| "title-bar".to_owned())
            .role(Role::TitleBar)
            .aria_label("Title bar")
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(TITLE_BAR_HEIGHT))
            .bg(theme::color(if self.bare {
                active.bg_panel
            } else {
                active.bg_backdrop
            }));
        let mut row = if self.bare {
            row.child(div().w(px(BARE_MENU_INSET)).flex_none())
        } else {
            let logo_id = ElementId::Name("title-logo".into());
            let home_shortcut = keymap::shortcut_label("file.home").map(SharedString::from);
            // UK2 (0.1): the bare globe mark, 20x19.4 in foreground ink with no tile, centred in
            // the 22x22 logo slot; clicking it returns to Home (`ShowHome`) without moving GPUI
            // focus (`UQ14`, `UG15`, `UG16`, `UINV12`).
            let logo = div()
                .id(logo_id.clone())
                .debug_selector(|| "title-logo".to_owned())
                .role(Role::Button)
                .aria_label("Home")
                .when_some(home_shortcut.clone(), |this, keys| {
                    this.aria_keyshortcuts(keys)
                })
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(LOGO_SIZE))
                .rounded(px(LOGO_RADIUS))
                .tab_stop(false)
                .cursor_pointer()
                .hover(|style| style.bg(theme::color(active.bg_raised)))
                .tooltip_show_delay(TOOLTIP_DELAY)
                .tooltip(Tooltip::builder("Home", home_shortcut))
                .child(BrandMark::new(active.text_primary));
            let logo = button::activation(
                logo,
                &logo_id,
                Some(Rc::new(|_, window, cx| {
                    window.dispatch_action(Box::new(ShowHome), cx);
                })),
                window,
                cx,
            );
            row.child(div().w(px(logo_x(window))).flex_none())
                .child(logo)
                .child(div().w(px(MENU_BAR_X - LOGO_X - LOGO_SIZE)).flex_none())
        };
        row = row
            // The menu bar fills the middle; its space after the labels is the drag area.
            .child(
                self.menu_bar.clone().cached(
                    StyleRefinement::default()
                        .flex_1()
                        .min_w_0()
                        .h(px(TITLE_BAR_HEIGHT)),
                ),
            );
        if controls {
            for control in WindowControl::ALL {
                row = row.child(window_control(control, cx));
            }
            row = row.child(div().w(px(WINDOW_CONTROL_MARGIN)).flex_none());
        }
        if self.bare {
            return row;
        }
        let controls_width = if controls {
            WindowControl::ALL.len() as f32 * WINDOW_CONTROL_PITCH + WINDOW_CONTROL_MARGIN
        } else {
            0.0
        };
        let labels_bounds = self.menu_bar.read(cx).labels_bounds();
        // The title centres on the whole row when space permits, and otherwise clamps to the
        // remaining band beside the menu labels without overlapping menus or right controls;
        // it registers no hit box, so presses on it drag the window.
        row.child(TitleSlot {
            labels_bounds,
            right_inset: controls_width,
            title: self.title.clone(),
            // UQ1/UD20: Gray `text/secondary` on `bg/backdrop` is 4.25:1 (< 4.5:1), so use
            // `text/primary`.
            text_color: theme::color(active.text_primary),
        })
    }
}

/// Overlay element that places `window-title` centred on the full title bar when it fits, or
/// clamped and ellipsised inside the free band between `menu-bar-labels` and the right controls.
struct TitleSlot {
    labels_bounds: Rc<RefCell<Bounds<Pixels>>>,
    right_inset: f32,
    title: SharedString,
    text_color: Hsla,
}

impl Element for TitleSlot {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style {
            position: Position::Absolute,
            ..Default::default()
        };
        style.inset.top = px(0.0).into();
        style.inset.left = px(0.0).into();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let labels_right = self.labels_bounds.borrow().right();
        let min_x = if labels_right > bounds.origin.x {
            labels_right + px(TITLE_GAP)
        } else {
            bounds.origin.x + px(TITLE_GAP)
        };
        let max_right = bounds.right() - px(self.right_inset + TITLE_GAP);
        let avail_w = (max_right - min_x).max(px(0.0));
        if avail_w <= px(0.0) {
            return None;
        }
        let mut title_el = div()
            .id("window-title")
            .debug_selector(|| "window-title".to_owned())
            .role(Role::Label)
            .aria_label(self.title.clone())
            .max_w(avail_w)
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .font_family("Inter")
            .text_size(px(TITLE_TEXT_SIZE))
            .text_color(self.text_color)
            .child(self.title.clone())
            .into_any_element();
        let title_size = title_el.layout_as_root(
            size(
                AvailableSpace::MaxContent,
                AvailableSpace::Definite(bounds.size.height),
            ),
            window,
            cx,
        );
        let title_w = title_size.width.min(avail_w);
        let ideal_x = bounds.center().x - title_w / 2.0;
        let max_x = (max_right - title_w).max(min_x);
        let x = ideal_x.clamp(min_x, max_x);
        let y = bounds.origin.y + (bounds.size.height - title_size.height) / 2.0;
        title_el.prepaint_at(point(x, y), window, cx);
        Some(title_el)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(title_el) = prepaint.as_mut() {
            title_el.paint(window, cx);
        }
    }
}

/// The default window bounds (UK1): 1440x900 clamped to 90% of the display, centred.
pub fn default_window_bounds(cx: &App) -> Bounds<Pixels> {
    let display = cx.primary_display().map(|display| display.bounds().size);
    let wanted = DEFAULT_WINDOW_SIZE;
    let clamped = match display {
        Some(display) => size(
            wanted.width.min(display.width * 0.9),
            wanted.height.min(display.height * 0.9),
        ),
        None => wanted,
    };
    Bounds::centered(None, clamped, cx)
}
