//! The Design Toolbox: header, Inspector / Project / Visibility tab bar and one pane (UD22,
//! UK15, direction A).
//!
//! [`ToolboxPanel`] is the Toolbox [`super::StubPanel`]'s content; the dock keeps
//! `dock-toolbox`, `KeyContext::Panel`, `PANEL_RADIUS` and UK11's sizing. The active
//! [`ToolboxTab`] belongs to this window's panel and defaults to Inspector (UQ25); it is not
//! written anywhere. Only the active pane is mounted, so a hidden pane renders 0 times and
//! exposes no focus stop (UINV15).
//!
//! Tabs activate on release from their own mouse-down and mouse-up handlers, and from Enter or
//! Space when focused, and never move GPUI focus on a pointer press (UG15, UG16, UQ14). The one
//! exception is Hidden focus (UD22): switching away from a pane that holds GPUI focus takes the
//! close-Toolbox path (`flush_and_discard_invalid_drafts`) and moves focus to the newly selected
//! tab, so no hidden control keeps focus. That focus move is the window refresh UG15 and UQ14
//! allow.
//!
//! The Project pane is [`super::project::ProjectPane`] (U7.3). The Visibility pane shows a quiet
//! empty state until U7.2 builds it.

use super::{
    inspector::PartInspector,
    project::{ProjectPane, ProjectView},
};
use crate::{
    chrome::tab_order,
    keymap,
    theme::{self, ThemeObserver},
    widgets::button::{ClickHandler, activation},
};
use gpui::{
    AnyView, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, Render,
    Role, SharedString, StyleRefinement, Window, div, prelude::*, px,
};
use omnia_theme::Theme;
use std::rc::Rc;

/// Horizontal inset of the header, tab bar and pane at every width (UK15).
pub const TOOLBOX_INSET: f32 = 16.0;
/// Header height; the divider sits at this y (UK15).
pub const TOOLBOX_HEADER_HEIGHT: f32 = 44.0;
/// Top of the tab bar (UK15).
pub const TOOLBOX_TABS_TOP: f32 = 56.0;
/// Tab bar height (UK15).
pub const TOOLBOX_TABS_HEIGHT: f32 = 28.0;
/// Tab bar corner radius (UK15).
pub const TOOLBOX_TABS_RADIUS: f32 = 8.0;
/// Inset of the raised active pill inside the tab bar (UK15).
pub const TOOLBOX_PILL_INSET: f32 = 3.0;
/// Active pill corner radius (UK15).
pub const TOOLBOX_PILL_RADIUS: f32 = 6.0;
/// Top of the mounted pane (UK15).
pub const TOOLBOX_PANE_TOP: f32 = 96.0;
/// Shortcut chip height (UK15).
pub const TOOLBOX_CHIP_HEIGHT: f32 = 20.0;
/// Shortcut chip corner radius (UK15).
pub const TOOLBOX_CHIP_RADIUS: f32 = 5.0;
/// Bottom padding under the pane (chosen: the inset, so the pane's footer clears the dock's
/// rounded corner).
pub const TOOLBOX_PANE_BOTTOM: f32 = 16.0;

/// The pane group's index inside the Toolbox tab group: after the three tabs (UINV12).
const PANE_TAB_GROUP: isize = 10;

/// The Toolbox's tabs (UD22). Window state, default Inspector (UQ25).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ToolboxTab {
    #[default]
    Inspector,
    Project,
    Visibility,
}

impl ToolboxTab {
    pub const ALL: [Self; 3] = [Self::Inspector, Self::Project, Self::Visibility];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Inspector => "Inspector",
            Self::Project => "Project",
            Self::Visibility => "Visibility",
        }
    }

    /// The tab's `debug_selector` and element id (UD22 Selectors).
    pub const fn selector(self) -> &'static str {
        match self {
            Self::Inspector => "toolbox-tab-inspector",
            Self::Project => "toolbox-tab-project",
            Self::Visibility => "toolbox-tab-visibility",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// What the Toolbox tells the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolboxEvent {
    /// The active tab changed; the workspace turns the Inspector feed on or off (UB5, UD22).
    TabChanged(ToolboxTab),
}

/// A pane whose owning task has not built it yet: a quiet empty state with no focus stop
/// (U7.2). Its own view, so tests can count its renders (UINV15).
pub struct PendingPane {
    tab: ToolboxTab,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl PendingPane {
    fn new(tab: ToolboxTab) -> Self {
        Self {
            tab,
            renders: 0,
            theme_observer: ThemeObserver::default(),
        }
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    const fn hint(&self) -> &'static str {
        match self.tab {
            ToolboxTab::Visibility => "Layer visibility will be set here.",
            ToolboxTab::Inspector | ToolboxTab::Project => "",
        }
    }
}

impl Render for PendingPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .child(
                div()
                    .font_family(crate::fonts::UI)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(12.0))
                    .text_color(theme::color(active.text_primary))
                    .child("Nothing here yet"),
            )
            .child(
                div()
                    .font_family(crate::fonts::UI)
                    .text_size(px(11.0))
                    // UQ1/UD20: `text/secondary` on `bg/panel` keeps 4.5:1 in both themes.
                    .text_color(theme::color(active.text_secondary))
                    .child(self.hint()),
            )
    }
}

/// The Toolbox dock's content (UD22).
pub struct ToolboxPanel {
    tab: ToolboxTab,
    tab_focus: [FocusHandle; 3],
    inspector: Entity<PartInspector>,
    project: Entity<ProjectPane>,
    visibility: Entity<PendingPane>,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<ToolboxEvent> for ToolboxPanel {}

impl ToolboxPanel {
    /// A Toolbox on Inspector (UQ25) with `inspector` as its Inspector pane.
    pub fn new(inspector: Entity<PartInspector>, cx: &mut Context<Self>) -> Self {
        let tab_focus = ToolboxTab::ALL.map(|tab| {
            cx.focus_handle()
                .tab_index(tab.index() as isize)
                .tab_stop(true)
        });
        Self {
            tab: ToolboxTab::default(),
            tab_focus,
            inspector,
            project: cx.new(ProjectPane::new),
            visibility: cx.new(|_| PendingPane::new(ToolboxTab::Visibility)),
            renders: 0,
            theme_observer: ThemeObserver::default(),
        }
    }

    /// The active tab.
    pub fn tab(&self) -> ToolboxTab {
        self.tab
    }

    /// The focus handle of `tab`'s tab (a UINV12 stop).
    pub fn tab_focus(&self, tab: ToolboxTab) -> &FocusHandle {
        &self.tab_focus[tab.index()]
    }

    /// The Inspector pane.
    pub fn inspector(&self) -> &Entity<PartInspector> {
        &self.inspector
    }

    /// The Project pane (U7.3).
    pub fn project_pane(&self) -> &Entity<ProjectPane> {
        &self.project
    }

    /// Hands the Project pane the cached project view (UD22); it repaints only if it changed.
    pub fn set_project_view(&mut self, view: ProjectView, cx: &mut Context<Self>) {
        self.project
            .update(cx, |project, cx| project.set_view(view, cx));
    }

    /// The Visibility pane until U7.2 builds it.
    pub fn visibility_pane(&self) -> &Entity<PendingPane> {
        &self.visibility
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Whether GPUI focus is on a Toolbox tab or inside the active pane.
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.tab_focus.iter().any(|focus| focus.is_focused(window))
            || self.pane_holds_focus(window, cx)
    }

    /// Whether GPUI focus is inside the active pane.
    fn pane_holds_focus(&self, window: &Window, cx: &App) -> bool {
        match self.tab {
            ToolboxTab::Inspector => self.inspector.read(cx).holds_focus(window, cx),
            ToolboxTab::Project => self.project.read(cx).holds_focus(window, cx),
            // The pending Visibility pane has no focus stop.
            ToolboxTab::Visibility => false,
        }
    }

    /// Shows `tab`. Leaving Inspector takes the close-Toolbox path: valid drafts are committed
    /// and invalid ones dropped with the document unchanged (UD12, UINV16). When the pane being
    /// hidden holds GPUI focus, focus moves to the newly selected tab (UD22 Hidden focus);
    /// otherwise focus is left alone. Selecting the active tab changes nothing.
    pub fn set_tab(
        &mut self,
        tab: ToolboxTab,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if tab == self.tab {
            return;
        }
        let held = window
            .as_deref()
            .is_some_and(|window| self.pane_holds_focus(window, cx));
        let mut window = window;
        if self.tab == ToolboxTab::Inspector {
            let win = window.as_deref_mut();
            self.inspector.update(cx, |inspector, cx| {
                inspector.flush_and_discard_invalid_drafts(win, cx)
            });
        }
        self.tab = tab;
        if held && let Some(window) = window {
            window.focus(&self.tab_focus[tab.index()], cx);
        }
        cx.emit(ToolboxEvent::TabChanged(tab));
        cx.notify();
    }

    fn render_header(&self, active: &'static Theme) -> impl IntoElement {
        // UQ11: the chip shows the live `view.toolbox` binding; no binding, no chip.
        let chip = keymap::shortcut_label(super::Panel::Toolbox.action_id()).map(|label| {
            div()
                .flex_none()
                .h(px(TOOLBOX_CHIP_HEIGHT))
                .px(px(7.0))
                .flex()
                .items_center()
                .rounded(px(TOOLBOX_CHIP_RADIUS))
                .bg(theme::color(active.bg_inset))
                .font_family(crate::fonts::MONO)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(11.0))
                // UQ1/UD20: Gray `text/secondary` on `bg/inset` is 4.43:1; use `text/primary`.
                .text_color(theme::color(active.text_primary))
                .child(label)
        });
        div()
            .debug_selector(|| "toolbox-header".to_owned())
            .flex_none()
            .h(px(TOOLBOX_HEADER_HEIGHT))
            .px(px(TOOLBOX_INSET))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                // UK7, UK15: the Toolbox header in Chakra Petch SemiBold 15.
                div()
                    .font_family(crate::fonts::HEADER)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.0))
                    .text_color(theme::color(active.text_primary))
                    .child("Toolbox"),
            )
            .children(chip)
    }

    fn render_tab(
        &self,
        tab: ToolboxTab,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = tab == self.tab;
        let id = tab.selector();
        let fill = if selected {
            active.bg_raised
        } else {
            active.bg_inset
        };
        let toolbox = cx.entity().downgrade();
        let handler: ClickHandler = Rc::new(move |_, window, cx| {
            let _ = toolbox.update(cx, |toolbox, cx| toolbox.set_tab(tab, Some(window), cx));
        });
        let base = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .track_focus(&self.tab_focus[tab.index()])
            .role(Role::Tab)
            .aria_label(SharedString::from(tab.label()))
            .aria_selected(selected)
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(TOOLBOX_PILL_RADIUS))
            .bg(theme::color(fill))
            // The focus ring replaces this same-coloured border when the tab has keyboard
            // focus (UD20).
            .border_2()
            .border_color(theme::color(fill))
            .focus_visible(|style| style.border_color(theme::color(active.focus_ring)))
            .cursor_pointer()
            .font_family(crate::fonts::UI)
            .font_weight(if selected {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_size(px(12.0))
            // UQ1/UD20: UK15's `text/secondary` for an unselected label is 4.43:1 on Gray's
            // `bg/inset`; both labels take `text/primary`, and weight and the raised pill mark
            // the selected tab.
            .text_color(theme::color(active.text_primary))
            .child(tab.label());
        activation(base, &id.into(), Some(handler), window, cx)
    }

    fn pane(&self) -> AnyView {
        match self.tab {
            ToolboxTab::Inspector => self.inspector.clone().into(),
            ToolboxTab::Project => self.project.clone().into(),
            ToolboxTab::Visibility => self.visibility.clone().into(),
        }
    }
}

impl Render for ToolboxPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let tabs: Vec<_> = ToolboxTab::ALL
            .into_iter()
            .map(|tab| self.render_tab(tab, active, window, cx).into_any_element())
            .collect();
        let pane_label: SharedString = self.tab.label().into();
        // The tab group has no element id, so the group itself never becomes a focusable
        // element; its children's tab indices count from 0 inside `TOOLBOX_BASE` (UINV12).
        div()
            .tab_group()
            .tab_index(tab_order::TOOLBOX_BASE)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::color(active.bg_panel))
            .child(self.render_header(active))
            .child(
                div()
                    .flex_none()
                    .mx(px(TOOLBOX_INSET))
                    .h(px(1.0))
                    .bg(theme::color(active.rule)),
            )
            .child(
                div()
                    .id("toolbox-tabs")
                    .debug_selector(|| "toolbox-tabs".to_owned())
                    .role(Role::TabList)
                    .aria_label("Toolbox tabs")
                    .flex_none()
                    .mt(px(
                        TOOLBOX_TABS_TOP - TOOLBOX_HEADER_HEIGHT - 1.0, // under the divider
                    ))
                    .mx(px(TOOLBOX_INSET))
                    .h(px(TOOLBOX_TABS_HEIGHT))
                    .p(px(TOOLBOX_PILL_INSET))
                    .flex()
                    .flex_row()
                    .rounded(px(TOOLBOX_TABS_RADIUS))
                    .bg(theme::color(active.bg_inset))
                    .children(tabs),
            )
            .child(
                div()
                    .id("toolbox-pane")
                    .debug_selector(|| "toolbox-pane".to_owned())
                    .role(Role::TabPanel)
                    .aria_label(pane_label)
                    .flex_1()
                    .min_h_0()
                    .mt(px(TOOLBOX_PANE_TOP
                        - TOOLBOX_TABS_TOP
                        - TOOLBOX_TABS_HEIGHT))
                    .px(px(TOOLBOX_INSET))
                    .pb(px(TOOLBOX_PANE_BOTTOM))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .tab_group()
                            .tab_index(PANE_TAB_GROUP)
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(
                                self.pane()
                                    .cached(StyleRefinement::default().flex_1().min_h_0().w_full()),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UINV1/UD20 with UQ1's substitutions: every text pair the Toolbox draws keeps 4.5:1 in
    /// both themes.
    #[test]
    fn uk15_toolbox_text_pairs_meet_contrast_in_both_themes() {
        use crate::theme::contrast_ratio;
        for (name, t) in [
            ("Graphite", &omnia_theme::GRAPHITE),
            ("Gray", &omnia_theme::GRAY),
        ] {
            for (pair, fg, bg) in [
                ("header on panel", t.text_primary, t.bg_panel),
                ("chip on inset", t.text_primary, t.bg_inset),
                ("selected tab on raised", t.text_primary, t.bg_raised),
                ("tab on inset", t.text_primary, t.bg_inset),
                ("empty state on panel", t.text_secondary, t.bg_panel),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(ratio >= 4.5, "{name} {pair}: {ratio:.2}");
            }
        }
    }

    #[test]
    fn uq25_the_default_tab_is_inspector() {
        assert_eq!(ToolboxTab::default(), ToolboxTab::Inspector);
        let selectors: Vec<_> = ToolboxTab::ALL.iter().map(|tab| tab.selector()).collect();
        assert_eq!(
            selectors,
            [
                "toolbox-tab-inspector",
                "toolbox-tab-project",
                "toolbox-tab-visibility"
            ]
        );
    }
}

/// GPUI integration tests: the Toolbox inside a real workspace and shell (UD21, headless).
#[cfg(test)]
mod workspace_tests {
    use super::*;
    use crate::{
        document::{Document, DocumentEvent},
        panels::{Panel, inspector::FieldSlot},
        shell::test_support::*,
    };
    use gpui::{Focusable, Modifiers, MouseDownEvent, TestAppContext, VisualTestContext};
    use omnia_canvas::OverlayView;
    use omnia_doc::{Doc, ItemId, Orient, ParamValue, PartId, Pt};
    use omnia_parts::Catalog;
    use std::{cell::Cell, rc::Rc};

    struct Fx {
        document: Entity<Document>,
        doc: Entity<Doc>,
        overlay: Entity<OverlayView>,
        toolbox: Entity<ToolboxPanel>,
        inspector: Entity<PartInspector>,
    }

    fn fixture(h: &H, cx: &mut VisualTestContext) -> Fx {
        cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let document = ws.active_document().unwrap().clone();
            let doc = document.read(cx).doc().clone();
            Fx {
                document,
                doc,
                overlay: h.canvas.read(cx).overlay().unwrap(),
                toolbox: ws.toolbox().unwrap().clone(),
                inspector: ws.inspector().unwrap().clone(),
            }
        })
    }

    /// Places a 10k resistor R1 at the origin.
    fn place_r1(fx: &Fx, cx: &mut VisualTestContext) -> PartId {
        let part = cx.update(|_, cx| {
            fx.doc.update(cx, |doc, cx| {
                let command = Catalog::builtin()
                    .place_command_with_value(
                        "omnia:resistor",
                        Pt::ZERO,
                        Orient::IDENTITY,
                        "R1".into(),
                        Some("10k"),
                    )
                    .expect("part places");
                let change = doc.apply(command).expect("part applies");
                cx.notify();
                match change.added.as_slice() {
                    [ItemId::Part(part)] => *part,
                    other => panic!("one part, got {other:?}"),
                }
            })
        });
        cx.run_until_parked();
        part
    }

    fn select(fx: &Fx, items: &[ItemId], cx: &mut VisualTestContext) {
        let items = items.to_vec();
        cx.update(|_, cx| {
            fx.overlay
                .update(cx, |overlay, cx| overlay.set_selection(items, cx));
        });
        cx.run_until_parked();
    }

    fn tab(fx: &Fx, cx: &mut VisualTestContext) -> ToolboxTab {
        cx.update(|_, cx| fx.toolbox.read(cx).tab())
    }

    fn tab_focused(fx: &Fx, tab: ToolboxTab, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| fx.toolbox.read(cx).tab_focus(tab).is_focused(window))
    }

    fn inspector_holds_focus(fx: &Fx, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| fx.inspector.read(cx).holds_focus(window, cx))
    }

    /// `(inspector, project, visibility)` render counts.
    fn pane_renders(fx: &Fx, cx: &mut VisualTestContext) -> (u64, u64, u64) {
        cx.update(|_, cx| {
            let toolbox = fx.toolbox.read(cx);
            (
                fx.inspector.read(cx).render_count(),
                toolbox.project_pane().read(cx).render_count(),
                toolbox.visibility_pane().read(cx).render_count(),
            )
        })
    }

    fn resistance(fx: &Fx, part: PartId, cx: &mut VisualTestContext) -> String {
        cx.update(
            |_, cx| match fx.doc.read(cx).resolved_param(part, "resistance") {
                Some(ParamValue::Real { raw, .. }) => raw.to_string(),
                other => panic!("resistance {other:?}"),
            },
        )
    }

    fn revision(fx: &Fx, cx: &mut VisualTestContext) -> u64 {
        cx.update(|_, cx| fx.doc.read(cx).revision())
    }

    fn focused_handle(cx: &mut VisualTestContext) -> Option<gpui::FocusHandle> {
        cx.update(|window, cx| window.focused(cx))
    }

    fn double_click(at: gpui::Point<gpui::Pixels>, cx: &mut VisualTestContext) {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                button: gpui::MouseButton::Left,
                position: at,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::none());
        }
        cx.run_until_parked();
    }

    /// Ctrl+1 from keyboard modality; a dock toggle resizes the sheet and paints it at most
    /// once (UB3).
    fn toggle_toolbox(h: &H, cx: &mut VisualTestContext) {
        to_keyboard(h, cx);
        let before = h.sheet_paints(cx);
        keys(cx, "ctrl-1");
        let paints = h.sheet_paints(cx) - before;
        assert!(
            paints <= 1,
            "UB3: a dock toggle painted the sheet {paints} times"
        );
    }

    /// UTC-toolbox-tabs (UD22, UINV15, UINV2, UB3, UQ14, UG15).
    #[gpui::test]
    fn utc_toolbox_tabs(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place_r1(&fx, cx);
        select(&fx, &[ItemId::Part(r1)], cx);

        // Ctrl+1: the dock opens on Inspector, with the UD22 selectors.
        toggle_toolbox(&h, cx);
        assert!(cx.debug_bounds("dock-toolbox").is_some());
        assert_eq!(tab(&fx, cx), ToolboxTab::Inspector);
        for selector in [
            "toolbox-header",
            "toolbox-tabs",
            "toolbox-tab-inspector",
            "toolbox-tab-project",
            "toolbox-tab-visibility",
            "toolbox-pane",
            "inspector",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector} is drawn");
        }
        let (_, project0, visibility0) = pane_renders(&fx, cx);
        assert_eq!(
            (project0, visibility0),
            (0, 0),
            "UINV15: hidden panes never rendered"
        );

        // UK15 geometry at the 260 default width.
        let dock = rect(bounds(cx, "dock-toolbox"));
        let tabs = rect(bounds(cx, "toolbox-tabs"));
        let pane = rect(bounds(cx, "toolbox-pane"));
        assert_eq!(dock.2, crate::panels::TOOLBOX_DEFAULT_WIDTH);
        assert_eq!(
            (tabs.0 - dock.0, tabs.1 - dock.1, tabs.2, tabs.3),
            (16.0, 56.0, 228.0, 28.0)
        );
        assert_eq!(pane.1 - dock.1, TOOLBOX_PANE_TOP);

        // Pointer: hover across the header and tabs, then click Project and Visibility. Focus
        // stays on the sheet and `SheetView` paints 0 times (UINV2, UQ14).
        to_mouse(&h, cx);
        assert!(h.sheet_focused(cx));
        let before = h.sheet_paints(cx);
        for selector in [
            "toolbox-header",
            "toolbox-tab-inspector",
            "toolbox-tab-project",
            "toolbox-tab-visibility",
        ] {
            move_to(cx, selector);
        }
        assert_eq!(h.sheet_paints(cx) - before, 0, "header and tab hover");

        let (inspector_before, _, _) = pane_renders(&fx, cx);
        click_on(cx, "toolbox-tab-project");
        assert_eq!(tab(&fx, cx), ToolboxTab::Project);
        assert!(h.sheet_focused(cx), "a pointer tab switch moves no focus");
        let (inspector_after, project1, visibility1) = pane_renders(&fx, cx);
        assert_eq!(
            inspector_after, inspector_before,
            "UINV15: hidden Inspector"
        );
        assert!(project1 > 0, "the Project pane shows in the next frame");
        assert_eq!(visibility1, 0, "UINV15: hidden Visibility");

        click_on(cx, "toolbox-tab-visibility");
        assert_eq!(tab(&fx, cx), ToolboxTab::Visibility);
        assert!(h.sheet_focused(cx));
        let (inspector_after, project2, visibility2) = pane_renders(&fx, cx);
        assert_eq!(
            inspector_after, inspector_before,
            "UINV15: hidden Inspector"
        );
        assert_eq!(project2, project1, "UINV15: hidden Project");
        assert!(visibility2 > 0);
        assert_eq!(
            h.sheet_paints(cx) - before,
            0,
            "UINV2: pointer tab switches with focus outside the pane"
        );

        // Keyboard: back to Inspector with the pointer, then Tab from the toolbar: Inspector,
        // Project, Visibility, then the active pane's first stop (UINV12).
        click_on(cx, "toolbox-tab-inspector");
        to_keyboard(&h, cx);
        let analysis = cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .toolbar()
                .unwrap()
                .read(cx)
                .analysis_focus()
                .clone()
        });
        cx.update(|window, cx| window.focus(&analysis, cx));
        cx.run_until_parked();
        let mut focus_moves = 0;
        let before = h.sheet_paints(cx);
        for _ in 0..20 {
            if tab_focused(&fx, ToolboxTab::Inspector, cx) {
                break;
            }
            assert!(!h.sheet_focused(cx), "the Toolbox comes before the sheet");
            keys(cx, "tab");
            focus_moves += 1;
        }
        assert!(tab_focused(&fx, ToolboxTab::Inspector, cx));
        keys(cx, "tab");
        assert!(tab_focused(&fx, ToolboxTab::Project, cx));
        keys(cx, "tab");
        assert!(tab_focused(&fx, ToolboxTab::Visibility, cx));
        keys(cx, "tab");
        assert!(
            inspector_holds_focus(&fx, cx),
            "Tab after the last tab enters the active pane"
        );
        focus_moves += 3;

        // Enter on Project activates it and focus stays on its tab.
        keys(cx, "shift-tab shift-tab");
        assert!(tab_focused(&fx, ToolboxTab::Project, cx));
        focus_moves += 2;
        keys(cx, "enter");
        assert_eq!(tab(&fx, cx), ToolboxTab::Project);
        assert!(
            tab_focused(&fx, ToolboxTab::Project, cx),
            "focus stays on the tab"
        );
        // UG15/UQ14: each keyboard focus move refreshes the window once; nothing else paints.
        let paints = h.sheet_paints(cx) - before;
        assert!(
            paints <= focus_moves,
            "{paints} sheet paints for {focus_moves} keyboard focus moves"
        );

        // Ctrl+1 twice closes the dock and reopens it on Project (UQ25: window state).
        toggle_toolbox(&h, cx);
        assert!(cx.debug_bounds("dock-toolbox").is_none());
        assert!(
            h.sheet_focused(cx),
            "closing the focused Toolbox returns focus to the sheet"
        );
        toggle_toolbox(&h, cx);
        assert!(cx.debug_bounds("dock-toolbox").is_some());
        assert_eq!(tab(&fx, cx), ToolboxTab::Project);
        assert!(cx.debug_bounds("inspector").is_none(), "UINV15");
    }

    /// UTC-toolbox-activate (UD22, UD12, UQ26, UINV15, UINV16).
    #[gpui::test]
    fn utc_toolbox_activate(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place_r1(&fx, cx);
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        click_on(cx, "toolbox-tab-project");
        assert_eq!(tab(&fx, cx), ToolboxTab::Project);

        // A click selects R1 without switching tabs, and the inspector is not fed (UQ26, UB5).
        let events = Rc::new(Cell::new(0));
        let seen = events.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&fx.document, move |_, event: &DocumentEvent, _| {
                if matches!(event, DocumentEvent::SelectionTargetChanged(_)) {
                    seen.set(seen.get() + 1);
                }
            })
        });
        let (inspector_before, _, _) = pane_renders(&fx, cx);
        let r1_at = cx.update(|_, cx| h.canvas.read(cx).camera().world_to_pixels(Pt::ZERO));
        cx.simulate_mouse_move(r1_at, None, Modifiers::none());
        cx.simulate_click(r1_at, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| fx.overlay.read(cx).selection().to_vec()),
            vec![ItemId::Part(r1)],
            "the click selects R1"
        );
        assert_eq!(tab(&fx, cx), ToolboxTab::Project, "UQ26: no tab switch");
        assert_eq!(events.get(), 0, "the inspector is not fed");
        assert_eq!(pane_renders(&fx, cx).0, inspector_before, "UINV15");

        // The double-click switches to Inspector and focuses the primary field (UD12).
        double_click(r1_at, cx);
        assert_eq!(tab(&fx, cx), ToolboxTab::Inspector);
        let field = cx
            .update(|_, cx| {
                fx.inspector
                    .read(cx)
                    .field(&FieldSlot::Param("resistance".into()))
            })
            .expect("R1's resistance is shown");
        assert!(
            cx.update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window)),
            "primary focused"
        );

        // A focused pane with no draft: the switch moves focus to the tab and is the one
        // counted window refresh (UG15, UQ14); the document is unchanged (UINV16).
        let rev = revision(&fx, cx);
        let before = h.sheet_paints(cx);
        click_on(cx, "toolbox-tab-visibility");
        let paints = h.sheet_paints(cx) - before;
        assert!(
            paints <= 1,
            "hidden-focus refresh painted the sheet {paints} times"
        );
        assert!(tab_focused(&fx, ToolboxTab::Visibility, cx));
        assert_eq!(revision(&fx, cx), rev, "UINV16: no draft, no change");
        click_on(cx, "toolbox-tab-inspector");

        // A valid draft commits once as one undo step when the switch hides the focused field.
        let rev_before_valid = revision(&fx, cx);
        cx.update(|window, cx| {
            window.focus(&field.read(cx).focus_handle(cx), cx);
            field.update(cx, |field, cx| field.set_text("4.7k", window, cx));
        });
        cx.run_until_parked();
        assert_eq!(resistance(&fx, r1, cx), "10k", "not committed yet");
        click_on(cx, "toolbox-tab-visibility");
        assert_eq!(tab(&fx, cx), ToolboxTab::Visibility);
        assert_eq!(
            revision(&fx, cx),
            rev_before_valid + 1,
            "valid draft committed once"
        );
        assert_eq!(resistance(&fx, r1, cx), "4.7k", "valid draft committed");
        assert!(
            tab_focused(&fx, ToolboxTab::Visibility, cx),
            "focus on the new tab"
        );
        assert!(
            !inspector_holds_focus(&fx, cx),
            "UINV15: no hidden field keeps focus"
        );
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();
        assert_eq!(resistance(&fx, r1, cx), "10k", "one undo step");
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.redo(window, cx)));
        cx.run_until_parked();
        assert_eq!(resistance(&fx, r1, cx), "4.7k");

        // An invalid draft is dropped with the document unchanged; focus still moves, and
        // returning to Inspector on the same unchanged part shows the canonical text again.
        click_on(cx, "toolbox-tab-inspector");
        let slot = FieldSlot::Param("resistance".into());
        let field = cx
            .update(|_, cx| fx.inspector.read(cx).field(&slot))
            .expect("R1's resistance is shown");
        assert_eq!(cx.update(|_, cx| field.read(cx).text().to_owned()), "4.7k");
        cx.update(|window, cx| {
            window.focus(&field.read(cx).focus_handle(cx), cx);
            field.update(cx, |field, cx| field.set_text("not-a-number", window, cx));
        });
        cx.run_until_parked();
        let rev = revision(&fx, cx);
        let inspector_renders = pane_renders(&fx, cx).0;
        click_on(cx, "toolbox-tab-visibility");
        assert_eq!(
            revision(&fx, cx),
            rev,
            "invalid draft leaves the document alone"
        );
        assert_eq!(resistance(&fx, r1, cx), "4.7k");
        assert!(tab_focused(&fx, ToolboxTab::Visibility, cx));
        assert!(!inspector_holds_focus(&fx, cx));
        assert!(
            !cx.update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window)),
            "UINV15"
        );
        assert_eq!(
            pane_renders(&fx, cx).0,
            inspector_renders,
            "UINV15: hidden Inspector renders 0 times after dropping invalid draft"
        );

        // Returning to Inspector on the same unchanged part restores canonical text and no error.
        click_on(cx, "toolbox-tab-inspector");
        let field = cx
            .update(|_, cx| fx.inspector.read(cx).field(&slot))
            .expect("R1's resistance is shown");
        assert_eq!(revision(&fx, cx), rev, "return leaves document unchanged");
        assert_eq!(
            cx.update(|_, cx| field.read(cx).text().to_owned()),
            "4.7k",
            "UD22: canonical text restored on return"
        );
        assert!(
            !cx.update(|_, cx| field.read(cx).is_invalid()),
            "UD22: invalid styling cleared"
        );
        assert!(
            cx.update(|_, cx| fx.inspector.read(cx).error(&slot).is_none()),
            "UD22: inline error cleared"
        );
        assert!(
            cx.debug_bounds("inspector-param-resistance-error")
                .is_none(),
            "UD22: no error banner rendered"
        );
    }

    /// UD22 regression: leaving Inspector (tab switch or closing the Toolbox) commits valid drafts
    /// once and drops invalid drafts so returning on the same unchanged part restores canonical
    /// text with no error, while ordinary blur inside Inspector still keeps the invalid text and
    /// inline error visible.
    #[gpui::test]
    fn ud22_leaving_inspector_drops_invalid_drafts_and_commits_valid_once(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place_r1(&fx, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);

        let res_slot = FieldSlot::Param("resistance".into());
        let des_slot = FieldSlot::Designator;
        let res_field = cx
            .update(|_, cx| fx.inspector.read(cx).field(&res_slot))
            .expect("resistance field");
        let des_field = cx
            .update(|_, cx| fx.inspector.read(cx).field(&des_slot))
            .expect("designator field");

        // 1. Ordinary blur inside Inspector keeps invalid text and shows the inline error.
        let rev = revision(&fx, cx);
        cx.update(|window, cx| {
            window.focus(&res_field.read(cx).focus_handle(cx), cx);
            res_field.update(cx, |field, cx| field.set_text("not-a-number", window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.focus(&des_field.read(cx).focus_handle(cx), cx);
        });
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(revision(&fx, cx), rev, "ordinary blur leaves Doc alone");
        assert_eq!(
            cx.update(|_, cx| res_field.read(cx).text().to_owned()),
            "not-a-number",
            "ordinary blur preserves invalid text"
        );
        assert!(cx.update(|_, cx| res_field.read(cx).is_invalid()));
        assert!(cx.update(|_, cx| fx.inspector.read(cx).error(&res_slot).is_some()));
        assert!(
            cx.debug_bounds("inspector-param-resistance-error")
                .is_some(),
            "ordinary blur renders inline error banner"
        );

        // 2. With that errored field plus a valid padded draft on Designator, switching tabs
        // commits Designator once and drops the invalid resistance draft and its error.
        cx.update(|window, cx| {
            des_field.update(cx, |field, cx| field.set_text(" R2 ", window, cx));
        });
        cx.run_until_parked();
        click_on(cx, "toolbox-tab-visibility");
        assert_eq!(tab(&fx, cx), ToolboxTab::Visibility);
        assert_eq!(
            revision(&fx, cx),
            rev + 1,
            "valid draft committed exactly once"
        );
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).part(r1).unwrap().designator.to_string()),
            "R2"
        );
        assert_eq!(resistance(&fx, r1, cx), "10k");

        // Switching back to Inspector restores canonical text for both fields with no error.
        click_on(cx, "toolbox-tab-inspector");
        assert_eq!(
            cx.update(|_, cx| des_field.read(cx).text().to_owned()),
            "R2",
            "valid padded draft normalized to canonical text"
        );
        assert_eq!(
            cx.update(|_, cx| res_field.read(cx).text().to_owned()),
            "10k",
            "UD22: errored invalid draft restored to canonical text on return"
        );
        assert!(!cx.update(|_, cx| res_field.read(cx).is_invalid()));
        assert!(cx.update(|_, cx| fx.inspector.read(cx).error(&res_slot).is_none()));
        assert!(
            cx.debug_bounds("inspector-param-resistance-error")
                .is_none()
        );

        // One undo step reverts R2 -> R1 (proving blur after flush did not double-commit).
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| fx.doc.read(cx).part(r1).unwrap().designator.to_string()),
            "R1"
        );

        // 3. Closing and reopening the Toolbox with Ctrl+1 on the same unchanged part also drops
        // an invalid draft and restores canonical text.
        let rev = revision(&fx, cx);
        cx.update(|window, cx| {
            window.focus(&res_field.read(cx).focus_handle(cx), cx);
            res_field.update(cx, |field, cx| field.set_text("bad-on-close", window, cx));
        });
        cx.run_until_parked();
        toggle_toolbox(&h, cx);
        assert!(cx.debug_bounds("dock-toolbox").is_none());
        assert_eq!(revision(&fx, cx), rev);
        assert!(h.sheet_focused(cx));
        toggle_toolbox(&h, cx);
        assert!(cx.debug_bounds("dock-toolbox").is_some());
        assert_eq!(revision(&fx, cx), rev);
        assert_eq!(
            cx.update(|_, cx| res_field.read(cx).text().to_owned()),
            "10k",
            "UD22: close-Toolbox path restores canonical text on reopen"
        );
        assert!(!cx.update(|_, cx| res_field.read(cx).is_invalid()));
        assert!(cx.update(|_, cx| fx.inspector.read(cx).error(&res_slot).is_none()));
        assert!(
            cx.debug_bounds("inspector-param-resistance-error")
                .is_none()
        );

        // 4. Dropping an already-errored invalid draft while focus is outside the Inspector pane
        // paints the sheet 0 times (UINV2), renders the hidden Inspector 0 times (UINV15), and
        // restores canonical text when returning on the same unchanged part.
        let rev = revision(&fx, cx);
        cx.update(|window, cx| {
            window.focus(&res_field.read(cx).focus_handle(cx), cx);
            res_field.update(cx, |field, cx| field.set_text("still-invalid", window, cx));
        });
        cx.run_until_parked();
        keys(cx, "enter");
        assert!(cx.update(|_, cx| fx.inspector.read(cx).error(&res_slot).is_some()));
        assert!(
            cx.debug_bounds("inspector-param-resistance-error")
                .is_some()
        );
        cx.update(|window, cx| {
            let _ = crate::key_target::KeyTargetRouter::focus_sheet(window, cx);
        });
        cx.run_until_parked();
        to_mouse(&h, cx);
        assert!(h.sheet_focused(cx));
        let sheet_before = h.sheet_paints(cx);
        let inspector_before = pane_renders(&fx, cx).0;
        click_on(cx, "toolbox-tab-project");
        assert_eq!(tab(&fx, cx), ToolboxTab::Project);
        assert_eq!(revision(&fx, cx), rev);
        assert_eq!(
            h.sheet_paints(cx) - sheet_before,
            0,
            "UINV2: dropping an errored draft on pointer switch with sheet focused paints 0 times"
        );
        assert_eq!(
            pane_renders(&fx, cx).0,
            inspector_before,
            "UINV15: hidden Inspector renders 0 times after clearing error"
        );
        click_on(cx, "toolbox-tab-inspector");
        assert_eq!(revision(&fx, cx), rev);
        assert_eq!(
            cx.update(|_, cx| res_field.read(cx).text().to_owned()),
            "10k",
            "UD22: canonical text restored on return"
        );
        assert!(!cx.update(|_, cx| res_field.read(cx).is_invalid()));
        assert!(cx.update(|_, cx| fx.inspector.read(cx).error(&res_slot).is_none()));
        assert!(
            cx.debug_bounds("inspector-param-resistance-error")
                .is_none()
        );
    }

    /// UINV15 and UB5: a hidden Inspector pane renders 0 times, is not fed, and exposes no
    /// focus stop; Tab walks the three tabs and then leaves the Toolbox.
    #[gpui::test]
    fn uinv15_hidden_panes_render_zero_and_expose_no_stops(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place_r1(&fx, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        toggle_toolbox(&h, cx);
        assert!(
            cx.update(|_, cx| fx.inspector.read(cx).field(&FieldSlot::Designator))
                .is_some()
        );
        to_mouse(&h, cx);
        click_on(cx, "toolbox-tab-project");

        // Selection moves and edits while hidden render the inspector 0 times.
        let (inspector_before, _, visibility_before) = pane_renders(&fx, cx);
        select(&fx, &[], cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();
        let (inspector_after, _, visibility_after) = pane_renders(&fx, cx);
        assert_eq!(
            inspector_after, inspector_before,
            "hidden Inspector renders 0 times"
        );
        assert_eq!(
            visibility_after, visibility_before,
            "hidden Visibility renders 0 times"
        );
        assert!(cx.debug_bounds("inspector").is_none());

        // Tab from the Project tab: Visibility, then the Project pane's stops (its search field
        // and its two rows: `Unsaved` and the one untitled design; U7.3), then the sheet; no
        // inspector control is ever focused.
        to_keyboard(&h, cx);
        let project = cx.update(|_, cx| fx.toolbox.read(cx).tab_focus(ToolboxTab::Project).clone());
        cx.update(|window, cx| window.focus(&project, cx));
        cx.run_until_parked();
        keys(cx, "tab");
        assert!(tab_focused(&fx, ToolboxTab::Visibility, cx));
        let search = cx.update(|_, cx| {
            let pane = fx.toolbox.read(cx).project_pane().read(cx);
            pane.search_field().read(cx).focus_handle(cx)
        });
        keys(cx, "tab");
        assert!(
            cx.update(|window, _| search.is_focused(window)),
            "the Project pane's search field follows the last tab"
        );
        keys(cx, "tab tab");
        assert!(!h.sheet_focused(cx), "the Project rows are stops");
        keys(cx, "tab");
        assert!(h.sheet_focused(cx), "the hidden Inspector has no stop");
        keys(cx, "shift-tab shift-tab shift-tab shift-tab");
        assert!(tab_focused(&fx, ToolboxTab::Visibility, cx));
        assert!(!inspector_holds_focus(&fx, cx));
        assert!(focused_handle(cx).is_some());

        // Switching back to Inspector syncs the active document.
        click_on(cx, "toolbox-tab-inspector");
        assert!(cx.debug_bounds("inspector").is_some());
        assert_eq!(
            cx.update(|_, cx| fx.inspector.read(cx).document_id()),
            Some(fx.document.entity_id())
        );
    }

    /// The Toolbox is the dock's content: `dock-toolbox` and `Panel::Toolbox` are unchanged.
    #[gpui::test]
    fn ud22_toolbox_is_the_toolbox_dock_content(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        cx.update(|_, cx| {
            h.workspace
                .update(cx, |ws, cx| ws.toggle_panel(Panel::Toolbox, cx))
        });
        cx.run_until_parked();
        let dock = rect(bounds(cx, "dock-toolbox"));
        let header = rect(bounds(cx, "toolbox-header"));
        assert_eq!((header.0, header.1), (dock.0, dock.1));
        assert_eq!(header.3, TOOLBOX_HEADER_HEIGHT);
    }
}
