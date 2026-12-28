//! The Design Toolbox: two stacked panels (UD24, UK17).
//!
//! The top panel has a header with a close button, one pane and the Hierarchy / Visibility /
//! Project tabs on its bottom edge. The bottom panel is the Inspector, which stays on every tab,
//! collapses to its header and is resized by a splitter in the 6 px between the panels.
//!
//! [`ToolboxPanel`] is the Toolbox [`super::StubPanel`]'s content; the dock keeps
//! `dock-toolbox`, `KeyContext::Panel` and UK11's sizing. The active [`ToolboxTab`], the
//! Inspector's height and whether it is collapsed belong to this window's panel (UQ25) and are
//! not written anywhere. Only the active pane is mounted, and a collapsed Inspector mounts no
//! body, so what is hidden renders 0 times and exposes no focus stop (UINV15).
//!
//! Tabs activate on release from their own mouse-down and mouse-up handlers, and from Enter or
//! Space when focused, and never move GPUI focus on a pointer press (UG15, UG16, UQ14). The one
//! exception is Hidden focus (UD22): hiding a pane that holds GPUI focus moves focus to the newly
//! selected tab, and collapsing an Inspector that holds it commits valid drafts, drops invalid
//! ones and moves focus to the collapse button. Changing tabs never touches the Inspector.

use super::{
    INSPECTOR_COLLAPSE_BELOW, INSPECTOR_DEFAULT_HEIGHT, INSPECTOR_MAX_FRACTION,
    INSPECTOR_MIN_HEIGHT, PANEL_RADIUS, TOOLBOX_PANEL_GAP, TOOLBOX_TOP_MIN_HEIGHT,
    hierarchy::HierarchyPane,
    inspector::{INSPECTOR_HEADER_HEIGHT, InspectorToggle, PartInspector, render_header},
    project::{ProjectPane, ProjectView},
    visibility::VisibilityPane,
};
use crate::{
    actions::ToggleToolbox,
    chrome::tab_order,
    keymap,
    theme::{self, ThemeObserver},
    widgets::{
        button::{ClickHandler, FOCUS_RING_WIDTH, IconButton, activation},
        splitter::{Splitter, SplitterDragEvent},
    },
};
use gpui::{
    AnyElement, AnyView, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement,
    Render, Role, SharedString, StyleRefinement, Window, canvas, div, prelude::*, px, relative,
};
use omnia_theme::Theme;
use std::{cell::Cell, rc::Rc};

/// Header height of both panels, with the 1 px `rule` below (UK17).
pub const TOOLBOX_HEADER_HEIGHT: f32 = 34.0;
/// Size of a header's icon button (UK17).
pub const TOOLBOX_HEADER_BUTTON: f32 = 24.0;
/// Corner radius of a header's icon button (chosen: the mockup's).
pub const TOOLBOX_HEADER_BUTTON_RADIUS: f32 = 6.0;
/// Icon size in a header button (chosen: the mockup's).
pub const TOOLBOX_HEADER_ICON: f32 = 14.0;
/// Height of the bottom tab bar (UK17).
pub const TOOLBOX_TABS_HEIGHT: f32 = 30.0;
/// Height of a tab (UK17).
pub const TOOLBOX_TAB_HEIGHT: f32 = 26.0;
/// Space between two tabs' drawn fills (UK17). Their click areas touch (UINV20).
pub const TOOLBOX_TAB_GAP: f32 = 4.0;
/// Side padding of a tab's label (UK17).
pub const TOOLBOX_TAB_PADDING: f32 = 7.0;
/// Height of the pill a hovered inactive tab draws (UK17).
pub const TOOLBOX_TAB_PILL_HEIGHT: f32 = 20.0;
/// Corner radius of a tab's fill (chosen: the mockup's).
pub const TOOLBOX_TAB_RADIUS: f32 = 7.0;
/// Horizontal inset of the Visibility pane (UD22, unchanged). The trees set their own.
const VISIBILITY_INSET: f32 = 16.0;

/// Tab order inside the Toolbox: header, pane, bottom tabs, Inspector (UD24, UINV12).
const CLOSE_TAB_INDEX: isize = 0;
const PANE_TAB_GROUP: isize = 10;
const TABS_TAB_INDEX: isize = 20;
const INSPECTOR_TAB_GROUP: isize = 30;

/// The Toolbox's tabs in display order (UD24). Window state, default Hierarchy (UQ25).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ToolboxTab {
    #[default]
    Hierarchy,
    Visibility,
    Project,
}

impl ToolboxTab {
    pub const ALL: [Self; 3] = [Self::Hierarchy, Self::Visibility, Self::Project];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Hierarchy => "Hierarchy",
            Self::Visibility => "Visibility",
            Self::Project => "Project",
        }
    }

    /// The tab's `debug_selector` and element id (UD22 Selectors).
    pub const fn selector(self) -> &'static str {
        match self {
            Self::Hierarchy => "toolbox-tab-hierarchy",
            Self::Visibility => "toolbox-tab-visibility",
            Self::Project => "toolbox-tab-project",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// What the Toolbox tells the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolboxEvent {
    /// The active tab changed; the workspace feeds the tree now shown (UD22).
    TabChanged(ToolboxTab),
    /// The Inspector expanded or collapsed; the workspace turns its feed on or off (UB5, UD24).
    InspectorToggled(bool),
    /// The Inspector splitter's drag started or ended (mcp-plan.md 11.6.2 `WorkspaceDrag`).
    SplitterDragging(bool),
}

/// The Toolbox dock's content (UD24).
pub struct ToolboxPanel {
    tab: ToolboxTab,
    tab_focus: [FocusHandle; 3],
    /// What a click on each tab does, made once: the Toolbox redraws with every pane it holds.
    tab_handlers: [ClickHandler; 3],
    close_focus: FocusHandle,
    inspector: Entity<PartInspector>,
    inspector_toggle: InspectorToggle,
    /// What the user chose; `None` until they do, when the dock's height decides (UK17).
    inspector_choice: Option<bool>,
    starts_collapsed: bool,
    /// The Inspector's chosen height with its header (UK17).
    inspector_height: f32,
    /// The dock's laid-out height, for the splitter's limits.
    dock_height: Rc<Cell<f32>>,
    hierarchy: Entity<HierarchyPane>,
    project: Entity<ProjectPane>,
    visibility: Entity<VisibilityPane>,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl EventEmitter<ToolboxEvent> for ToolboxPanel {}

impl ToolboxPanel {
    /// A Toolbox on Hierarchy (UQ25) with `inspector` in its bottom panel.
    pub fn new(inspector: Entity<PartInspector>, cx: &mut Context<Self>) -> Self {
        let tab_focus = ToolboxTab::ALL.map(|tab| {
            cx.focus_handle()
                .tab_index(TABS_TAB_INDEX + tab.index() as isize)
                .tab_stop(true)
        });
        let toolbox = cx.entity().downgrade();
        let tab_handlers = ToolboxTab::ALL.map(|tab| -> ClickHandler {
            let toolbox = toolbox.clone();
            Rc::new(move |_, window, cx| {
                let _ = toolbox.update(cx, |toolbox, cx| toolbox.set_tab(tab, Some(window), cx));
            })
        });
        let on_toggle: ClickHandler = Rc::new(move |_, window, cx| {
            let _ = toolbox.update(cx, |toolbox, cx| {
                let expanded = toolbox.inspector_expanded();
                toolbox.set_inspector_expanded(!expanded, Some(window), cx);
            });
        });
        let inspector_toggle = InspectorToggle {
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            on_toggle,
        };
        inspector.update(cx, |inspector, _| {
            inspector.set_toggle(inspector_toggle.clone())
        });
        Self {
            tab: ToolboxTab::default(),
            tab_focus,
            tab_handlers,
            close_focus: cx.focus_handle().tab_index(CLOSE_TAB_INDEX).tab_stop(true),
            inspector,
            inspector_toggle,
            inspector_choice: None,
            starts_collapsed: false,
            inspector_height: INSPECTOR_DEFAULT_HEIGHT,
            dock_height: Rc::new(Cell::new(0.0)),
            hierarchy: cx.new(HierarchyPane::new),
            project: cx.new(ProjectPane::new),
            visibility: cx.new(VisibilityPane::new),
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

    /// The focus handle of the header's close button (a UINV12 stop).
    pub fn close_focus(&self) -> &FocusHandle {
        &self.close_focus
    }

    /// The focus handle of the Inspector's collapse button (a UINV12 stop).
    pub fn collapse_focus(&self) -> &FocusHandle {
        &self.inspector_toggle.focus
    }

    /// The bottom panel's body.
    pub fn inspector(&self) -> &Entity<PartInspector> {
        &self.inspector
    }

    /// The Hierarchy pane (U8.3).
    pub fn hierarchy_pane(&self) -> &Entity<HierarchyPane> {
        &self.hierarchy
    }

    /// The Project pane (U7.3).
    pub fn project_pane(&self) -> &Entity<ProjectPane> {
        &self.project
    }

    /// Hands the Project tree the cached project view (UD22); it repaints only if the view
    /// changed.
    pub fn set_project_view(&mut self, view: ProjectView, cx: &mut Context<Self>) {
        self.project.update(cx, |tree, cx| tree.set_view(view, cx));
    }

    /// The Visibility pane (U7.2).
    pub fn visibility_pane(&self) -> &Entity<VisibilityPane> {
        &self.visibility
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    /// Whether GPUI focus is anywhere in the Toolbox.
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.close_focus.is_focused(window)
            || self.tab_focus.iter().any(|focus| focus.is_focused(window))
            || self.pane_holds_focus(window, cx)
            || self.inspector_toggle.focus.is_focused(window)
            || self.inspector.read(cx).holds_focus(window, cx)
    }

    /// Whether GPUI focus is inside the active pane.
    fn pane_holds_focus(&self, window: &Window, cx: &App) -> bool {
        match self.tab {
            ToolboxTab::Hierarchy => self.hierarchy.read(cx).holds_focus(window, cx),
            ToolboxTab::Visibility => self.visibility.read(cx).holds_focus(window, cx),
            ToolboxTab::Project => self.project.read(cx).holds_focus(window, cx),
        }
    }

    /// Shows `tab`. When the pane being hidden holds GPUI focus, focus moves to the newly
    /// selected tab (UD22 Hidden focus); otherwise focus is left alone, the Inspector's drafts
    /// included (UD24). Selecting the active tab changes nothing.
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
        self.tab = tab;
        if held && let Some(window) = window {
            window.focus(&self.tab_focus[tab.index()], cx);
        }
        cx.emit(ToolboxEvent::TabChanged(tab));
        cx.notify();
    }

    /// The dock just opened `height` high: an Inspector the user has not yet expanded or
    /// collapsed starts collapsed in a short dock (UK17).
    pub fn dock_opened(&mut self, height: f32, cx: &mut Context<Self>) {
        let collapsed = height < INSPECTOR_COLLAPSE_BELOW;
        if self.starts_collapsed != collapsed {
            self.starts_collapsed = collapsed;
            cx.notify();
        }
    }

    /// Whether the Inspector shows its body, the only state in which it is fed (UB5, UD24).
    pub fn inspector_expanded(&self) -> bool {
        self.inspector_choice.unwrap_or(!self.starts_collapsed)
    }

    /// The Inspector's chosen height with its header.
    pub fn inspector_height(&self) -> f32 {
        self.inspector_height
    }

    /// Expands or collapses the Inspector. Collapsing takes the close-Toolbox path: valid drafts
    /// are committed and invalid ones dropped (UD12, UINV16), and focus held by the body moves
    /// to the collapse button (UD22 Hidden focus).
    pub fn set_inspector_expanded(
        &mut self,
        expanded: bool,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let changed = self.inspector_expanded() != expanded;
        self.inspector_choice = Some(expanded);
        if !changed {
            return;
        }
        if !expanded {
            let held = window
                .as_deref()
                .is_some_and(|window| self.inspector.read(cx).holds_focus(window, cx));
            self.inspector.update(cx, |inspector, cx| {
                inspector.flush_and_discard_invalid_drafts(window.as_deref_mut(), cx)
            });
            if held && let Some(window) = window {
                window.focus(&self.inspector_toggle.focus, cx);
            }
        }
        cx.emit(ToolboxEvent::InspectorToggled(expanded));
        cx.notify();
    }

    /// An Inspector splitter drag by `delta` (positive moves it down, so the Inspector
    /// shrinks), from the drawn height, clamped to UK17. A drag that cannot move the splitter
    /// leaves the chosen height alone (UD12).
    pub fn drag_inspector(&mut self, delta: f32, cx: &mut Context<Self>) {
        let dock = self.dock_height.get();
        let room = (dock * INSPECTOR_MAX_FRACTION)
            .min(dock - TOOLBOX_PANEL_GAP - TOOLBOX_TOP_MIN_HEIGHT)
            .max(INSPECTOR_MIN_HEIGHT);
        let drawn = self.inspector_height.clamp(INSPECTOR_MIN_HEIGHT, room);
        let height = (drawn - delta).clamp(INSPECTOR_MIN_HEIGHT, room);
        if height != drawn {
            self.inspector_height = height;
            cx.notify();
        }
    }

    fn render_top_header(&self, active: &'static Theme) -> impl IntoElement {
        panel_header("toolbox-header", "Design Toolbox", active).child(
            header_button("toolbox-close", "x", &self.close_focus)
                .aria_label("Close Design Toolbox")
                .tooltip_with_shortcut(
                    "Close",
                    keymap::shortcut_label(super::Panel::Toolbox.action_id())
                        .map(SharedString::from),
                )
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleToolbox), cx)),
        )
    }

    fn render_tab(
        &self,
        tab: ToolboxTab,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = tab == self.tab;
        let id = tab.selector();
        let focus = &self.tab_focus[tab.index()];
        let ring = focus.is_focused(window) && window.last_input_was_keyboard();
        let handler = self.tab_handlers[tab.index()].clone();
        let label = div()
            .truncate()
            .font_family(crate::fonts::UI)
            .font_weight(if selected {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_size(px(12.0))
            // UQ1/UD20: Gray `text/secondary` on `bg/inset` is 4.43:1, so both take
            // `text/primary`; weight and the joined shape mark the active tab.
            .text_color(theme::color(active.text_primary))
            .child(tab.label());
        let fill = div()
            .debug_selector(move || format!("{id}-fill"))
            .relative()
            .min_w_0()
            .px(px(TOOLBOX_TAB_PADDING))
            .flex()
            .items_center()
            .map(|fill| {
                if selected {
                    // Joins the panel above: no top edge, square top corners.
                    fill.h(px(TOOLBOX_TAB_HEIGHT))
                        .rounded_b(px(TOOLBOX_TAB_RADIUS))
                        .bg(theme::color(active.bg_panel))
                } else {
                    fill.h(px(TOOLBOX_TAB_PILL_HEIGHT))
                        .mt(px((TOOLBOX_TAB_HEIGHT - TOOLBOX_TAB_PILL_HEIGHT) / 2.0))
                        .rounded(px(TOOLBOX_TAB_RADIUS))
                        .group_hover(id, |style| style.bg(theme::color(active.bg_card)))
                }
            })
            .child(label)
            .when(ring, |fill| {
                fill.child(focus_ring(TOOLBOX_TAB_RADIUS, active))
            });
        let base = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .group(id)
            .track_focus(focus)
            .role(Role::Tab)
            .aria_label(SharedString::from(tab.label()))
            .aria_selected(selected)
            .min_w_0()
            .h_full()
            .px(px(TOOLBOX_TAB_GAP / 2.0))
            .flex()
            .items_start()
            .cursor_pointer()
            .child(fill);
        activation(base, &id.into(), Some(handler), window, cx).into_any_element()
    }

    fn render_tabs(
        &self,
        active: &'static Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tabs: Vec<_> = ToolboxTab::ALL
            .into_iter()
            .map(|tab| self.render_tab(tab, active, window, cx))
            .collect();
        div()
            .id("toolbox-tabs")
            .debug_selector(|| "toolbox-tabs".to_owned())
            .role(Role::TabList)
            .aria_label("Toolbox tabs")
            .relative()
            .flex_none()
            .h(px(TOOLBOX_TABS_HEIGHT))
            .px(px(TOOLBOX_TAB_GAP / 2.0))
            .flex()
            .flex_row()
            // GPUI clips children to a rectangle, so the bar rounds its own corners.
            .rounded_b(px(PANEL_RADIUS))
            .bg(theme::color(active.bg_inset))
            // The rule is a child under the tabs, not a border: GPUI paints borders over
            // children, which would cut the active tab off from the panel it joins.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(1.0))
                    .bg(theme::color(active.rule)),
            )
            .children(tabs)
    }

    fn render_pane(&self) -> impl IntoElement {
        let pane: AnyView = match self.tab {
            ToolboxTab::Hierarchy => self.hierarchy.clone().into(),
            ToolboxTab::Visibility => self.visibility.clone().into(),
            ToolboxTab::Project => self.project.clone().into(),
        };
        let label: SharedString = self.tab.label().into();
        div()
            .id("toolbox-pane")
            .debug_selector(|| "toolbox-pane".to_owned())
            .role(Role::TabPanel)
            .aria_label(label)
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when(self.tab == ToolboxTab::Visibility, |pane| {
                pane.px(px(VISIBILITY_INSET)).pt(px(8.0))
            })
            .child(
                div()
                    .tab_group()
                    .tab_index(PANE_TAB_GROUP)
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(pane.cached(StyleRefinement::default().flex_1().min_h_0().w_full())),
            )
    }

    /// The splitter in the gap and the Inspector's body, or the plain gap and its header.
    fn render_inspector(
        &self,
        active: &'static Theme,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement) {
        // The tab groups have no element id, so a group itself never becomes a focusable
        // element (UINV12).
        let panel = panel_frame(active)
            .debug_selector(|| "toolbox-inspector".to_owned())
            .tab_group()
            .tab_index(INSPECTOR_TAB_GROUP);
        if !self.inspector_expanded() {
            let gap = div().flex_none().h(px(TOOLBOX_PANEL_GAP));
            let header = render_header(None, false, &self.inspector_toggle, active);
            return (
                gap.into_any_element(),
                panel
                    .flex_none()
                    .h(px(INSPECTOR_HEADER_HEIGHT))
                    .child(header)
                    .into_any_element(),
            );
        }
        let splitter = Splitter::horizontal("splitter-inspector")
            .aria_label("Inspector splitter")
            .on_drag_start(cx.listener(|_, _, _, cx| cx.emit(ToolboxEvent::SplitterDragging(true))))
            .on_drag(cx.listener(|this, event: &SplitterDragEvent, _, cx| {
                this.drag_inspector(f32::from(event.delta), cx);
            }))
            .on_drag_end(cx.listener(|_, _, _, cx| cx.emit(ToolboxEvent::SplitterDragging(false))));
        (
            splitter.into_any_element(),
            panel
                .h(px(self.inspector_height))
                .max_h(relative(INSPECTOR_MAX_FRACTION))
                .min_h(px(INSPECTOR_MIN_HEIGHT))
                // In a short dock the Inspector gives way first, down to its minimum; only then
                // does the upper panel go under `TOOLBOX_TOP_MIN_HEIGHT`.
                .flex_shrink(1.0e6)
                .child(
                    AnyView::from(self.inspector.clone())
                        .cached(StyleRefinement::default().size_full()),
                )
                .into_any_element(),
        )
    }
}

/// One of the Toolbox's two panels (UK17).
fn panel_frame(active: &'static Theme) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(PANEL_RADIUS))
        .bg(theme::color(active.bg_panel))
}

/// A panel header: the title, then what the caller adds at its right, over a 1 px `rule`
/// (UK17, UK7).
pub(super) fn panel_header(
    selector: &'static str,
    title: &'static str,
    active: &'static Theme,
) -> gpui::Div {
    div()
        .debug_selector(move || selector.to_owned())
        .flex_none()
        .h(px(TOOLBOX_HEADER_HEIGHT))
        .pl(px(12.0))
        .pr(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .border_b_1()
        .border_color(theme::color(active.rule))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(crate::fonts::HEADER)
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(14.0))
                .text_color(theme::color(active.text_primary))
                .child(title),
        )
}

/// A header's 24x24 icon button (UK17).
pub(super) fn header_button(
    id: &'static str,
    icon: &'static str,
    focus: &FocusHandle,
) -> IconButton {
    IconButton::new(id, icon)
        .size(px(TOOLBOX_HEADER_BUTTON))
        .radius(px(TOOLBOX_HEADER_BUTTON_RADIUS))
        .icon_size(px(TOOLBOX_HEADER_ICON))
        .focus_handle(focus)
}

/// The keyboard focus ring, drawn over a relative parent's edge without taking space (UD20).
pub(super) fn focus_ring(radius: f32, active: &'static Theme) -> gpui::Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .border(px(FOCUS_RING_WIDTH))
        .border_color(theme::color(active.focus_ring))
}

impl Render for ToolboxPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let measured = self.dock_height.clone();
        let (gap, inspector) = self.render_inspector(active, cx);
        div()
            .tab_group()
            .tab_index(tab_order::TOOLBOX_BASE)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                canvas(
                    move |bounds, _, _| measured.set(f32::from(bounds.size.height)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                panel_frame(active)
                    .debug_selector(|| "toolbox-panel".to_owned())
                    .flex_grow(1.0)
                    .flex_shrink(1.0)
                    .flex_basis(px(TOOLBOX_TOP_MIN_HEIGHT))
                    .min_h_0()
                    .child(self.render_top_header(active))
                    .child(self.render_pane())
                    .child(self.render_tabs(active, window, cx)),
            )
            .child(gap)
            .child(inspector)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UINV1/UD20 with UQ1's substitutions: every text pair the Toolbox draws keeps 4.5:1 in
    /// both themes.
    #[test]
    fn uk17_toolbox_text_pairs_meet_contrast_in_both_themes() {
        use crate::theme::contrast_ratio;
        for (name, t) in [
            ("Graphite", &omnia_theme::GRAPHITE),
            ("Gray", &omnia_theme::GRAY),
        ] {
            for (pair, fg, bg) in [
                ("header on panel", t.text_primary, t.bg_panel),
                ("active tab on panel", t.text_primary, t.bg_panel),
                ("tab on inset", t.text_primary, t.bg_inset),
                ("hovered tab on card", t.text_primary, t.bg_card),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(ratio >= 4.5, "{name} {pair}: {ratio:.2}");
            }
        }
    }

    #[test]
    fn ud24_the_default_tab_is_hierarchy() {
        assert_eq!(ToolboxTab::default(), ToolboxTab::Hierarchy);
        let selectors: Vec<_> = ToolboxTab::ALL.iter().map(|tab| tab.selector()).collect();
        assert_eq!(
            selectors,
            [
                "toolbox-tab-hierarchy",
                "toolbox-tab-visibility",
                "toolbox-tab-project"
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

    fn inspector_holds_focus(fx: &Fx, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| fx.inspector.read(cx).holds_focus(window, cx))
    }

    fn expanded(fx: &Fx, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| fx.toolbox.read(cx).inspector_expanded())
    }

    /// The focused inspector control's selector: a parameter's row, the designator, the value or
    /// a reset button.
    fn focused_control(fx: &Fx, cx: &mut VisualTestContext) -> &'static str {
        // R1's and C1's controls, in every state these tests put them in.
        const PARAMS: [&str; 2] = ["resistance", "capacitance"];
        let focused = cx.update(|window, cx| window.focused(cx)).expect("focus");
        let field = |slot: FieldSlot, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let field = fx.inspector.read(cx).field(&slot)?;
                Some(field.read(cx).focus_handle(cx))
            }) == Some(focused.clone())
        };
        if field(FieldSlot::Designator, cx) {
            return "inspector-designator";
        }
        for name in PARAMS {
            if field(FieldSlot::Param(name.into()), cx) {
                return if name == "resistance" {
                    "inspector-param-resistance"
                } else {
                    "inspector-param-capacitance"
                };
            }
        }
        for selector in ["inspector-reset-resistance", "inspector-reset-capacitance"] {
            if cx.debug_bounds(selector).is_some() {
                return selector;
            }
        }
        panic!("an unidentified inspector control has focus");
    }

    fn in_view(area: &str, row: &str, cx: &mut VisualTestContext) -> bool {
        let (area, row) = (bounds(cx, area), bounds(cx, row));
        row.top() >= area.top() && row.bottom() <= area.bottom()
    }

    fn scroll_to_top(area: &str, cx: &mut VisualTestContext) {
        let at = bounds(cx, area).center();
        cx.simulate_event(gpui::ScrollEvent {
            position: at,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(2000.0))),
            ..Default::default()
        });
        cx.run_until_parked();
    }

    fn collapse_focused(fx: &Fx, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| fx.toolbox.read(cx).collapse_focus().is_focused(window))
    }

    fn focus(handle: &FocusHandle, cx: &mut VisualTestContext) {
        let handle = handle.clone();
        cx.update(|window, cx| window.focus(&handle, cx));
        cx.run_until_parked();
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

    /// UTC-toolbox-tabs (UD24, UD22, UINV15, UINV2, UB3, UQ14, UG15).
    #[gpui::test]
    fn utc_toolbox_tabs(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place_r1(&fx, cx);
        select(&fx, &[ItemId::Part(r1)], cx);

        // Ctrl+1: the dock opens on Hierarchy with the Inspector expanded below.
        toggle_toolbox(&h, cx);
        assert_eq!(tab(&fx, cx), ToolboxTab::Hierarchy);
        assert!(expanded(&fx, cx));
        for selector in [
            "dock-toolbox",
            "toolbox-panel",
            "toolbox-header",
            "toolbox-close",
            "toolbox-tabs",
            "toolbox-tab-hierarchy",
            "toolbox-tab-visibility",
            "toolbox-tab-project",
            "toolbox-pane",
            "hierarchy-tree",
            "hierarchy-sheet",
            "splitter-inspector",
            "toolbox-inspector",
            "inspector-header",
            "inspector-header-designator",
            "inspector-collapse",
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

        // UK17 geometry at the 260 default width.
        let dock = rect(bounds(cx, "dock-toolbox"));
        let top = rect(bounds(cx, "toolbox-panel"));
        let header = rect(bounds(cx, "toolbox-header"));
        let pane = rect(bounds(cx, "toolbox-pane"));
        let tabs = rect(bounds(cx, "toolbox-tabs"));
        let bottom = rect(bounds(cx, "toolbox-inspector"));
        assert_eq!(dock.2, crate::panels::TOOLBOX_DEFAULT_WIDTH);
        assert_eq!((top.0, top.1, top.2), (dock.0, dock.1, dock.2));
        assert_eq!((header.1, header.3), (dock.1, TOOLBOX_HEADER_HEIGHT));
        assert_eq!(pane.1, header.1 + header.3);
        assert_eq!((tabs.1, tabs.3), (pane.1 + pane.3, TOOLBOX_TABS_HEIGHT));
        assert_eq!(
            tabs.1 + tabs.3,
            top.1 + top.3,
            "the tabs are the bottom edge"
        );
        assert_eq!(bottom.1, top.1 + top.3 + TOOLBOX_PANEL_GAP);
        assert_eq!(bottom.3, INSPECTOR_DEFAULT_HEIGHT);
        assert_eq!(bottom.1 + bottom.3, dock.1 + dock.3);

        // Pointer: hover across the header and tabs, then click Visibility and Project. Focus
        // stays on the sheet and `SheetView` paints 0 times (UINV2, UQ14).
        to_mouse(&h, cx);
        assert!(h.sheet_focused(cx));
        let before = h.sheet_paints(cx);
        for selector in [
            "toolbox-header",
            "toolbox-close",
            "toolbox-tab-hierarchy",
            "toolbox-tab-visibility",
            "toolbox-tab-project",
        ] {
            move_to(cx, selector);
        }
        assert_eq!(h.sheet_paints(cx) - before, 0, "header and tab hover");

        let (inspector_before, _, _) = pane_renders(&fx, cx);
        let hierarchy_renders = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| fx.toolbox.read(cx).hierarchy_pane().read(cx).render_count())
        };
        let hierarchy_before = hierarchy_renders(cx);
        click_on(cx, "toolbox-tab-visibility");
        assert_eq!(tab(&fx, cx), ToolboxTab::Visibility);
        assert!(h.sheet_focused(cx), "a pointer tab switch moves no focus");
        let (_, project1, visibility1) = pane_renders(&fx, cx);
        assert!(visibility1 > 0, "the pane shows");
        assert_eq!(project1, 0, "UINV15: hidden Project");

        click_on(cx, "toolbox-tab-project");
        assert_eq!(tab(&fx, cx), ToolboxTab::Project);
        assert!(h.sheet_focused(cx));
        let (inspector_after, project2, visibility2) = pane_renders(&fx, cx);
        assert!(project2 > 0);
        assert_eq!(visibility2, visibility1, "UINV15: hidden Visibility");
        assert_eq!(
            hierarchy_renders(cx),
            hierarchy_before,
            "UINV15: hidden Hierarchy"
        );
        // GPUI redraws a cached view's nested views with it, so each switch redraws the
        // Inspector once; it is not fed and its drafts stay (UTC-inspector-panel).
        assert!(inspector_after - inspector_before <= 2);
        assert_eq!(
            h.sheet_paints(cx) - before,
            0,
            "UINV2: pointer tab switches with focus outside the pane"
        );

        // Ctrl+1 twice closes both panels and reopens them on Project (UQ25: window state).
        let close = cx.update(|_, cx| fx.toolbox.read(cx).close_focus().clone());
        focus(&close, cx);
        toggle_toolbox(&h, cx);
        assert!(cx.debug_bounds("toolbox-panel").is_none());
        assert!(cx.debug_bounds("toolbox-inspector").is_none());
        assert!(
            h.sheet_focused(cx),
            "closing the focused Toolbox returns focus to the sheet"
        );
        toggle_toolbox(&h, cx);
        assert_eq!(tab(&fx, cx), ToolboxTab::Project);
        assert!(cx.debug_bounds("hierarchy-tree").is_none(), "UINV15");

        // The header's close button closes the dock the same way.
        to_mouse(&h, cx);
        click_on(cx, "toolbox-close");
        assert!(cx.debug_bounds("dock-toolbox").is_none());
        assert!(h.sheet_focused(cx));
    }

    /// UINV20, UK17: beside the active tab, a hovered tab draws a separate pill at least 2 px
    /// away, in another colour and shape, and the tabs' click areas touch; also at the narrowest
    /// dock, where all three labels must stay inside the bar.
    #[gpui::test]
    fn uinv20_hovered_tab_stays_clear_of_the_active_one(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        for width in [
            crate::panels::TOOLBOX_DEFAULT_WIDTH,
            crate::panels::TOOLBOX_MIN_WIDTH,
        ] {
            let at = bounds(cx, "splitter-toolbox").center();
            let drawn = rect(bounds(cx, "dock-toolbox")).2;
            let to = gpui::point(at.x - px(drawn - width), at.y);
            cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(to, gpui::MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(to, gpui::MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            assert_eq!(rect(bounds(cx, "dock-toolbox")).2, width);
            let bar = rect(bounds(cx, "toolbox-tabs"));
            for active in ToolboxTab::ALL {
                click_on(cx, active.selector());
                for hovered in ToolboxTab::ALL {
                    if hovered.index().abs_diff(active.index()) != 1 {
                        continue;
                    }
                    move_to(cx, hovered.selector());
                    let fill = |tab: ToolboxTab, cx: &mut VisualTestContext| {
                        bounds(cx, &format!("{}-fill", tab.selector()))
                    };
                    let (a, b) = (fill(active, cx), fill(hovered, cx));
                    let (left, right) = if a.left() < b.left() { (a, b) } else { (b, a) };
                    assert!(
                        right.left() - left.right() >= px(2.0),
                        "{active:?} and {hovered:?} at {width}: {left:?} {right:?}"
                    );
                    assert_eq!(rect(a).3, TOOLBOX_TAB_HEIGHT);
                    assert_eq!(rect(b).3, TOOLBOX_TAB_PILL_HEIGHT);
                    // What is painted there: the pill in `bg/card`, the active tab in
                    // `bg/panel`.
                    let theme = cx.update(|_, cx| crate::theme::theme(cx));
                    for (bounds, colour) in [(a, theme.bg_panel), (b, theme.bg_card)] {
                        assert!(paints(bounds, colour, cx), "{active:?} {hovered:?}");
                    }
                }
            }
            let areas = ToolboxTab::ALL.map(|tab| rect(bounds(cx, tab.selector())));
            assert_eq!(areas[0].0 + areas[0].2, areas[1].0, "no click gap");
            assert_eq!(areas[1].0 + areas[1].2, areas[2].0, "no click gap");
            assert!(areas[0].0 >= bar.0 && areas[2].0 + areas[2].2 <= bar.0 + bar.2);
        }
    }

    /// Whether the last frame painted a quad of `colour` over exactly `bounds`.
    fn paints(
        bounds: gpui::Bounds<gpui::Pixels>,
        colour: omnia_theme::Rgba,
        cx: &mut VisualTestContext,
    ) -> bool {
        cx.update(|window, _| {
            let scale = window.scale_factor();
            let want = rect(bounds);
            window.rendered_scene().quads.iter().any(|quad| {
                let near = |a: f32, b: f32| (a - b * scale).abs() <= 1.0;
                near(quad.bounds.origin.x.as_f32(), want.0)
                    && near(quad.bounds.origin.y.as_f32(), want.1)
                    && near(quad.bounds.size.width.as_f32(), want.2)
                    && near(quad.bounds.size.height.as_f32(), want.3)
                    && quad.background == theme::color(colour).into()
            })
        })
    }

    /// UTC-inspector-panel (UD24, UD12, UD22 Hidden focus, UINV15, UINV16, UB3).
    #[gpui::test]
    fn utc_inspector_panel(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place_r1(&fx, cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        let slot = FieldSlot::Param("resistance".into());
        let field = cx
            .update(|_, cx| fx.inspector.read(cx).field(&slot))
            .expect("R1's resistance is shown");
        let field_focus = cx.update(|_, cx| field.read(cx).focus_handle(cx));
        focus(&field_focus, cx);
        cx.update(|window, cx| field.update(cx, |field, cx| field.set_text("4.7k", window, cx)));
        cx.run_until_parked();
        let rev = revision(&fx, cx);

        // The tab switch leaves the draft and its focus alone.
        let before = h.sheet_paints(cx);
        click_on(cx, "toolbox-tab-visibility");
        assert_eq!(tab(&fx, cx), ToolboxTab::Visibility);
        assert_eq!(h.sheet_paints(cx) - before, 0, "UINV2");
        assert_eq!(revision(&fx, cx), rev, "no commit");
        assert_eq!(cx.update(|_, cx| field.read(cx).text().to_owned()), "4.7k");
        assert!(cx.update(|window, _| field_focus.is_focused(window)));

        // Collapsing commits it as one undo step and moves focus to the collapse button.
        click_on(cx, "inspector-collapse");
        assert!(!expanded(&fx, cx));
        assert_eq!(revision(&fx, cx), rev + 1, "one commit");
        assert_eq!(resistance(&fx, r1, cx), "4.7k");
        assert!(collapse_focused(&fx, cx));
        assert!(cx.debug_bounds("inspector").is_none(), "UINV15");
        assert!(cx.debug_bounds("splitter-inspector").is_none());
        let dock = rect(bounds(cx, "dock-toolbox"));
        let panel = rect(bounds(cx, "toolbox-inspector"));
        assert_eq!(panel.3, INSPECTOR_HEADER_HEIGHT);
        assert_eq!(panel.1 + panel.3, dock.1 + dock.3);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();
        assert_eq!(resistance(&fx, r1, cx), "10k", "one undo step");

        // Double-clicking another part expands the panel and focuses its primary field; the tab
        // above does not change.
        let at = Pt::new(8 * 5_080_000, 0).expect("a grid point");
        let c1 = cx.update(|_, cx| {
            fx.doc.update(cx, |doc, cx| {
                let command = Catalog::builtin()
                    .place_command_with_value(
                        "omnia:capacitor",
                        at,
                        Orient::IDENTITY,
                        "C1".into(),
                        Some("1u"),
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
        let at = cx.update(|_, cx| h.canvas.read(cx).camera().world_to_pixels(at));
        double_click(at, cx);
        assert!(expanded(&fx, cx));
        assert_eq!(tab(&fx, cx), ToolboxTab::Visibility);
        let (mode, primary) = cx.update(|_, cx| {
            let inspector = fx.inspector.read(cx);
            (
                inspector.mode(),
                inspector.field(&FieldSlot::Param("capacitance".into())),
            )
        });
        assert_eq!(mode, crate::panels::inspector::InspectorMode::Part(c1));
        let primary = primary.expect("C1's capacitance is shown");
        assert!(cx.update(|window, cx| primary.read(cx).focus_handle(cx).is_focused(window)));
        let body = bounds(cx, "inspector");
        let row = bounds(cx, "inspector-param-capacitance");
        assert!(
            row.top() >= body.top() && row.bottom() <= body.bottom(),
            "the primary field is in view at the default height: {row:?} in {body:?}"
        );

        // So is every control Tab reaches, in both directions.
        to_keyboard(&h, cx);
        for key in ["tab", "shift-tab"] {
            let mut seen = vec![];
            while inspector_holds_focus(&fx, cx) || seen.is_empty() {
                if inspector_holds_focus(&fx, cx) {
                    let control = focused_control(&fx, cx);
                    assert!(in_view("inspector", control, cx), "{key}: {control}");
                    seen.push(control);
                    assert!(seen.len() < 20, "{seen:?}");
                }
                keys(cx, key);
            }
            if key == "shift-tab" {
                assert!(seen.contains(&"inspector-designator"), "{seen:?}");
            }
            assert!(seen.contains(&"inspector-param-capacitance"), "{seen:?}");
        }
    }

    /// Double-clicks R1 (placed at the origin) and returns its resistance field's focus handle.
    fn inspect_r1(h: &H, fx: &Fx, cx: &mut VisualTestContext) -> FocusHandle {
        let at = cx.update(|_, cx| h.canvas.read(cx).camera().world_to_pixels(Pt::ZERO));
        double_click(at, cx);
        let slot = FieldSlot::Param("resistance".into());
        cx.update(|_, cx| {
            let field = fx.inspector.read(cx).field(&slot).expect("resistance");
            field.read(cx).focus_handle(cx)
        })
    }

    /// UD12, UINV12: the focused field is brought into view again after a collapse, a shrink or
    /// an inline error, and the user can scroll away from it.
    #[gpui::test]
    fn ud12_the_focused_field_stays_in_view(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        place_r1(&fx, cx);
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        inspect_r1(&h, &fx, cx);
        let row = "inspector-param-resistance";
        assert!(in_view("inspector", row, cx));

        scroll_to_top("inspector", cx);
        assert!(!in_view("inspector", row, cx), "scrolling away is kept");
        click_on(cx, "inspector-collapse");
        inspect_r1(&h, &fx, cx);
        assert!(in_view("inspector", row, cx), "after a collapse");
        scroll_to_top("inspector", cx);
        inspect_r1(&h, &fx, cx);
        assert!(in_view("inspector", row, cx), "double-clicked again");

        cx.update(|_, cx| {
            fx.toolbox
                .update(cx, |toolbox, cx| toolbox.drag_inspector(1000.0, cx))
        });
        cx.run_until_parked();
        assert_eq!(
            rect(bounds(cx, "toolbox-inspector")).3,
            INSPECTOR_MIN_HEIGHT
        );
        assert!(in_view("inspector", row, cx), "after a shrink");

        cx.update(|_, cx| {
            fx.toolbox.update(cx, |toolbox, cx| {
                toolbox.drag_inspector(INSPECTOR_MIN_HEIGHT - INSPECTOR_DEFAULT_HEIGHT, cx)
            })
        });
        cx.run_until_parked();
        keys(cx, "ctrl-a");
        cx.simulate_input("nonsense");
        keys(cx, "enter");
        assert!(
            in_view("inspector", "inspector-param-resistance-error", cx),
            "the inline error"
        );
    }

    /// UINV12: activating another design while an Inspector field has focus moves focus to the
    /// incoming sheet, so shortcuts keep working; from a tree, focus stays on the tree.
    #[gpui::test]
    fn uinv12_activating_a_design_never_loses_focus(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place_r1(&fx, cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.new_document(window, cx)));
        cx.run_until_parked();
        click_on(cx, "tab-0");
        toggle_toolbox(&h, cx);
        for (tab, row) in [
            ("toolbox-tab-hierarchy", "hierarchy-design-3"),
            ("toolbox-tab-project", "project-design-2"),
            ("toolbox-tab-project", "tab-1"),
        ] {
            click_on(cx, tab);
            let field = inspect_r1(&h, &fx, cx);
            assert!(cx.update(|window, _| field.is_focused(window)));
            click_on(cx, row);
            let sheet = cx.update(|_, cx| {
                let ws = h.workspace.read(cx);
                assert_eq!(ws.active_index(), Some(1), "{row}");
                ws.canvas().unwrap().read(cx).focus_handle().clone()
            });
            assert!(cx.update(|window, _| sheet.is_focused(window)), "{row}");
            keys(cx, "ctrl-1");
            assert!(cx.debug_bounds("dock-toolbox").is_none(), "Ctrl+1 works");
            keys(cx, "ctrl-1");
            click_on(cx, "tab-0");
        }
        assert_eq!(resistance(&fx, r1, cx), "10k");
    }

    /// UINV12, UD12: closing the active tab while an Inspector field has focus moves focus to the
    /// next sheet; activating another design commits a valid draft once, to its own document, and
    /// never an invalid one.
    #[gpui::test]
    fn uinv12_leaving_a_design_with_a_draft(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place_r1(&fx, cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.new_document(window, cx)));
        cx.run_until_parked();
        click_on(cx, "tab-0");
        toggle_toolbox(&h, cx);
        let other = cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            ws.documents()[1].read(cx).doc().clone()
        });
        for (draft, commits, value) in [("4.7k", 1, "4.7k"), ("nonsense", 0, "4.7k")] {
            inspect_r1(&h, &fx, cx);
            let before = (
                revision(&fx, cx),
                cx.update(|_, cx| other.read(cx).revision()),
            );
            keys(cx, "ctrl-a");
            cx.simulate_input(draft);
            click_on(cx, "hierarchy-design-3");
            assert_eq!(revision(&fx, cx), before.0 + commits, "{draft}");
            assert_eq!(resistance(&fx, r1, cx), value);
            assert_eq!(cx.update(|_, cx| other.read(cx).revision()), before.1);
            click_on(cx, "tab-0");
        }
        inspect_r1(&h, &fx, cx);
        assert!(inspector_holds_focus(&fx, cx));
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                ws.documents()[0]
                    .clone()
                    .update(cx, |document, cx| document.mark_saved(cx));
                ws.close_tab(0, window, cx)
            })
        });
        cx.run_until_parked();
        let (count, sheet) = cx.update(|_, cx| {
            let ws = h.workspace.read(cx);
            let sheet = ws.canvas().unwrap().read(cx).focus_handle().clone();
            (ws.documents().len(), sheet)
        });
        assert_eq!(count, 1);
        assert!(cx.update(|window, _| sheet.is_focused(window)), "close");
    }

    /// UINV12: when the inspected part goes away under a focused field, focus moves to the sheet.
    #[gpui::test]
    fn uinv12_undoing_the_inspected_part_focuses_the_sheet(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        place_r1(&fx, cx);
        toggle_toolbox(&h, cx);
        inspect_r1(&h, &fx, cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();
        let sheet = cx.update(|_, cx| h.canvas.read(cx).focus_handle().clone());
        assert!(cx.update(|window, _| sheet.is_focused(window)));
        keys(cx, "ctrl-1");
        assert!(cx.debug_bounds("dock-toolbox").is_none(), "Ctrl+1 works");
    }

    /// 11.6.2: a dock the window became too small for ends the drag of its splitter.
    #[gpui::test]
    fn resizing_a_dock_away_ends_its_splitter_drag(cx: &mut TestAppContext) {
        for splitter in ["splitter-inspector", "splitter-toolbox"] {
            let (h, cx) = open(cx);
            toggle_toolbox(&h, cx);
            let at = bounds(cx, splitter).center();
            cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::none());
            assert!(cx.update(|_, cx| h.workspace.read(cx).splitter_dragging()));
            cx.simulate_resize(gpui::size(px(500.0), px(600.0)));
            cx.run_until_parked();
            assert!(cx.debug_bounds("dock-toolbox").is_none(), "{splitter}");
            assert!(
                !cx.update(|_, cx| h.workspace.read(cx).splitter_dragging()),
                "{splitter}"
            );
        }
    }

    /// UINV12: a search in use keeps focus and text when its pane becomes short, and the pane
    /// settles.
    #[gpui::test]
    fn uinv12_search_survives_its_pane_becoming_short(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        toggle_toolbox(&h, cx);
        let pane = cx.update(|_, cx| fx.toolbox.read(cx).hierarchy_pane().clone());
        let search = cx.update(|_, cx| pane.read(cx).search_field().read(cx).focus_handle(cx));
        focus(&search, cx);
        cx.simulate_input("unt");
        cx.simulate_resize(gpui::size(px(960.0), px(600.0)));
        keys(cx, "ctrl-2");
        assert!(
            rect(bounds(cx, "toolbox-pane")).3 < 96.0,
            "the pane is short"
        );
        assert!(cx.update(|window, _| search.is_focused(window)));
        cx.simulate_input("i");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| pane.read(cx).query().to_owned()), "unti");
        let renders = cx.update(|_, cx| pane.read(cx).render_count());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| pane.read(cx).render_count()), renders);
    }

    /// UINV12, UK11, UK17: in the shortest docks every control of the upper panel can be reached
    /// and is in view when it has focus, and the Inspector gives way first.
    #[gpui::test]
    fn uinv12_short_docks_keep_focused_controls_in_view(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                for n in 0..12 {
                    let doc = cx.new(|_| Doc::new());
                    let path = format!("/omnia-u82/p/d{n}.omnia").into();
                    ws.open_doc(doc, Some(path), format!("d{n}").into(), window, cx);
                }
            })
        });
        cx.run_until_parked();
        toggle_toolbox(&h, cx);
        for (width, height, spreadsheet) in [
            (1280.0, 720.0, false),
            (1280.0, 720.0, true),
            (960.0, 600.0, false),
            (960.0, 600.0, true),
        ] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.update(|_, cx| {
                h.workspace.update(cx, |ws, cx| {
                    let open = ws.command_state().unwrap().read(cx).spreadsheet;
                    if open != spreadsheet {
                        ws.toggle_panel(Panel::Spreadsheet, cx);
                    }
                })
            });
            cx.run_until_parked();
            let case = format!("{width}x{height}, spreadsheet {spreadsheet}");
            let dock = rect(bounds(cx, "dock-toolbox"));
            let top = rect(bounds(cx, "toolbox-panel"));
            let bottom = rect(bounds(cx, "toolbox-inspector"));
            assert!(
                (bottom.1 + bottom.3 - dock.1 - dock.3).abs() < 0.5,
                "{case}"
            );
            assert!(bottom.3 >= INSPECTOR_MIN_HEIGHT, "{case}: {bottom:?}");
            assert!(
                top.3 >= TOOLBOX_TOP_MIN_HEIGHT - 0.5 || bottom.3 <= INSPECTOR_MIN_HEIGHT + 0.5,
                "{case}: the Inspector gives way first"
            );
            to_keyboard(&h, cx);
            for (tab, prefix) in [
                (ToolboxTab::Hierarchy, "hierarchy"),
                (ToolboxTab::Project, "project"),
            ] {
                cx.update(|_, cx| {
                    fx.toolbox
                        .update(cx, |toolbox, cx| toolbox.set_tab(tab, None, cx))
                });
                cx.run_until_parked();
                let hierarchy = tab == ToolboxTab::Hierarchy;
                let (search, tree) = cx.update(|_, cx| {
                    let toolbox = fx.toolbox.read(cx);
                    let (hierarchy_pane, project_pane) = (
                        toolbox.hierarchy_pane().read(cx),
                        toolbox.project_pane().read(cx),
                    );
                    if hierarchy {
                        (
                            hierarchy_pane.search_field().read(cx).focus_handle(cx),
                            hierarchy_pane.tree_focus().clone(),
                        )
                    } else {
                        (
                            project_pane.search_field().read(cx).focus_handle(cx),
                            project_pane.tree_focus().clone(),
                        )
                    }
                });
                focus(&search, cx);
                assert!(
                    in_view("toolbox-pane", &format!("{prefix}-search"), cx),
                    "{case}: {prefix} search"
                );
                // Entering the tree shows the cursor, and so does every step up and down.
                keys(cx, "tab");
                assert!(cx.update(|window, _| tree.is_focused(window)));
                for key in ["", "up", "up", "up", "down", "down"] {
                    if !key.is_empty() {
                        keys(cx, key);
                    }
                    let row = cx.update(|_, cx| {
                        let toolbox = fx.toolbox.read(cx);
                        if hierarchy {
                            let pane = toolbox.hierarchy_pane().read(cx);
                            let at = pane.cursor_index().unwrap();
                            match pane.row(at).unwrap().key {
                                crate::panels::hierarchy::RowKey::Design(_) => {
                                    format!("hierarchy-design-{at}")
                                }
                                _ => "hierarchy-sheet".to_owned(),
                            }
                        } else {
                            let pane = toolbox.project_pane().read(cx);
                            let at = pane.cursor_index().unwrap();
                            match pane.visible_rows()[at].key {
                                crate::panels::project::RowKey::Group(_) => {
                                    format!("project-group-{at}")
                                }
                                crate::panels::project::RowKey::Design(_) => {
                                    format!("project-design-{at}")
                                }
                                crate::panels::project::RowKey::Closed(_) => {
                                    format!("project-closed-{at}")
                                }
                            }
                        }
                    });
                    let area = format!("{prefix}-scroll");
                    assert!(in_view(&area, &row, cx), "{case}: {row} after {key:?}");
                }
            }
            cx.update(|_, cx| {
                fx.toolbox.update(cx, |toolbox, cx| {
                    toolbox.set_tab(ToolboxTab::Visibility, None, cx)
                })
            });
            cx.run_until_parked();
            let close = cx.update(|_, cx| fx.toolbox.read(cx).close_focus().clone());
            focus(&close, cx);
            for selector in std::iter::once("visibility-restore-all").chain(
                crate::panels::visibility::Layer::ALL
                    .into_iter()
                    .map(|layer| layer.selector()),
            ) {
                keys(cx, "tab");
                assert!(in_view("toolbox-pane", selector, cx), "{case}: {selector}");
            }
        }
    }

    /// UD24: activating a design from the focused tree keeps its row in view.
    #[gpui::test]
    fn ud24_activation_keeps_the_cursor_in_view(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        cx.update(|window, cx| {
            h.workspace.update(cx, |ws, cx| {
                for _ in 0..30 {
                    ws.new_document(window, cx);
                }
            })
        });
        cx.run_until_parked();
        toggle_toolbox(&h, cx);
        let tree = cx.update(|_, cx| {
            fx.toolbox
                .read(cx)
                .hierarchy_pane()
                .read(cx)
                .tree_focus()
                .clone()
        });
        focus(&tree, cx);
        assert!(in_view("hierarchy-scroll", "hierarchy-sheet", cx));
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.activate(0, window, cx)));
        cx.run_until_parked();
        assert!(cx.update(|window, _| tree.is_focused(window)));
        assert!(in_view("hierarchy-scroll", "hierarchy-sheet", cx));
    }

    /// mcp-plan.md 11.6.2: a toggle that leaves the dragged splitter in place does not end its
    /// drag; one that removes it does.
    #[gpui::test]
    fn unrelated_toggles_keep_the_splitter_drag_guard(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        toggle_toolbox(&h, cx);
        let dragging = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| h.workspace.read(cx).splitter_dragging())
        };
        let press = |splitter: &str, cx: &mut VisualTestContext| {
            let at = bounds(cx, splitter).center();
            cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::none());
            at
        };
        let set_expanded = |expanded: bool, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                fx.toolbox.update(cx, |toolbox, cx| {
                    toolbox.set_inspector_expanded(expanded, Some(window), cx)
                })
            });
            cx.run_until_parked();
        };

        press("splitter-inspector", cx);
        keys(cx, "ctrl-2");
        assert!(dragging(cx), "Spreadsheet leaves the Inspector's splitter");
        set_expanded(false, cx);
        assert!(!dragging(cx), "collapsing removes it");
        let at = bounds(cx, "sheet-area").center();
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::none());

        let at = press("splitter-toolbox", cx);
        assert!(dragging(cx));
        set_expanded(true, cx);
        assert!(dragging(cx), "the Inspector leaves the Toolbox's splitter");
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::none());
        assert!(!dragging(cx));
    }

    /// UD22 Tabs, UG15, UQ14: Enter and Space activate the focused tab, focus stays on it, and
    /// each focus move paints the sheet at most once.
    #[gpui::test]
    fn ud22_keyboard_tab_activation_keeps_focus_on_the_tab(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        toggle_toolbox(&h, cx);
        let handle = |tab: ToolboxTab, cx: &mut VisualTestContext| {
            cx.update(|_, cx| fx.toolbox.read(cx).tab_focus(tab).clone())
        };
        let first = handle(ToolboxTab::Hierarchy, cx);
        focus(&first, cx);
        let before = h.sheet_paints(cx);
        for (tab, key) in [
            (ToolboxTab::Visibility, "enter"),
            (ToolboxTab::Project, "space"),
        ] {
            keys(cx, "tab");
            keys(cx, key);
            assert_eq!(cx.update(|_, cx| fx.toolbox.read(cx).tab()), tab);
            let focus = handle(tab, cx);
            assert!(cx.update(|window, _| focus.is_focused(window)), "{tab:?}");
        }
        let paints = h.sheet_paints(cx) - before;
        assert!(paints <= 2, "{paints} sheet paints for 2 focus moves");
    }

    /// UK17, UB3: the Inspector's splitter keeps the panel between 120 and 60% of the dock,
    /// reports its drag (mcp-plan.md 11.6.2), paints `SheetView` 0 times and the Inspector at
    /// most once per frame; a collapse and a tab switch keep the chosen height.
    #[gpui::test]
    fn uk17_inspector_splitter_clamps_and_never_paints_the_sheet(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        let dock = rect(bounds(cx, "dock-toolbox")).3;
        let height = |cx: &mut VisualTestContext| rect(bounds(cx, "toolbox-inspector")).3;
        let dragging = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| h.workspace.read(cx).splitter_dragging())
        };
        let sheet_before = h.sheet_paints(cx);

        let mut at = bounds(cx, "splitter-inspector").center();
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::none());
        assert!(dragging(cx));
        for _ in 0..4 {
            let before = (
                height(cx),
                cx.update(|_, cx| fx.toolbox.read(cx).render_count()),
            );
            let inspector_before = pane_renders(&fx, cx).0;
            at.y -= px(10.0);
            cx.simulate_mouse_move(at, gpui::MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            assert_eq!(height(cx), before.0 + 10.0);
            assert_eq!(
                cx.update(|_, cx| fx.toolbox.read(cx).render_count()),
                before.1 + 1,
                "one Toolbox frame per move"
            );
            assert!(pane_renders(&fx, cx).0 - inspector_before <= 1);
        }
        at.y -= px(dock);
        cx.simulate_mouse_move(at, gpui::MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!((height(cx) - dock * INSPECTOR_MAX_FRACTION).abs() <= 1.0);
        at.y += px(2.0 * dock);
        cx.simulate_mouse_move(at, gpui::MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(height(cx), INSPECTOR_MIN_HEIGHT);
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::none());
        assert!(!dragging(cx));

        click_on(cx, "toolbox-tab-project");
        assert_eq!(height(cx), INSPECTOR_MIN_HEIGHT);
        click_on(cx, "inspector-collapse");
        assert_eq!(height(cx), INSPECTOR_HEADER_HEIGHT);
        click_on(cx, "inspector-collapse");
        assert_eq!(height(cx), INSPECTOR_MIN_HEIGHT);
        assert_eq!(h.sheet_paints(cx) - sheet_before, 0, "UB3");
    }

    /// UK17: a dock under 480 high opens with the Inspector collapsed and not fed (UB5); once
    /// the user expands it, it stays expanded for the window.
    #[gpui::test]
    fn uk17_a_short_dock_starts_with_the_inspector_collapsed(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        cx.simulate_resize(gpui::size(px(960.0), px(600.0)));
        cx.run_until_parked();
        toggle_toolbox(&h, cx);
        assert!(rect(bounds(cx, "dock-toolbox")).3 < INSPECTOR_COLLAPSE_BELOW);
        assert!(!expanded(&fx, cx));
        assert_eq!(pane_renders(&fx, cx).0, 0, "UINV15");
        assert_eq!(
            rect(bounds(cx, "toolbox-inspector")).3,
            INSPECTOR_HEADER_HEIGHT
        );
        to_mouse(&h, cx);
        click_on(cx, "inspector-collapse");
        assert!(expanded(&fx, cx));
        assert!(cx.debug_bounds("inspector").is_some());
        toggle_toolbox(&h, cx);
        toggle_toolbox(&h, cx);
        assert!(expanded(&fx, cx), "the user's choice stands");
    }

    /// UTC-toolbox-activate (UD24, UD22, UD12, UINV15, UINV16).
    #[gpui::test]
    fn utc_toolbox_activate(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let fx = fixture(&h, cx);
        let r1 = place_r1(&fx, cx);
        toggle_toolbox(&h, cx);
        to_mouse(&h, cx);
        click_on(cx, "toolbox-tab-project");
        click_on(cx, "inspector-collapse");
        assert_eq!(tab(&fx, cx), ToolboxTab::Project);

        // A click selects R1 without expanding the Inspector, which is not fed (UB5).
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
        assert!(!expanded(&fx, cx), "a click does not expand the Inspector");
        assert_eq!(events.get(), 0, "the inspector is not fed");
        assert_eq!(pane_renders(&fx, cx).0, inspector_before, "UINV15");

        // The double-click expands the Inspector and focuses the primary field (UD12, UD24).
        double_click(r1_at, cx);
        assert!(expanded(&fx, cx));
        assert_eq!(tab(&fx, cx), ToolboxTab::Project, "UD24: no tab switch");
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

        // A focused body with no draft: collapsing moves focus to the button and is the one
        // counted window refresh (UG15, UQ14); the document is unchanged (UINV16).
        let rev = revision(&fx, cx);
        let before = h.sheet_paints(cx);
        click_on(cx, "inspector-collapse");
        let paints = h.sheet_paints(cx) - before;
        assert!(
            paints <= 1,
            "hidden-focus refresh painted the sheet {paints} times"
        );
        assert!(collapse_focused(&fx, cx));
        assert_eq!(revision(&fx, cx), rev, "UINV16: no draft, no change");
        click_on(cx, "inspector-collapse");

        // A valid draft commits once as one undo step when collapsing hides the focused field.
        let rev_before_valid = revision(&fx, cx);
        cx.update(|window, cx| {
            window.focus(&field.read(cx).focus_handle(cx), cx);
            field.update(cx, |field, cx| field.set_text("4.7k", window, cx));
        });
        cx.run_until_parked();
        assert_eq!(resistance(&fx, r1, cx), "10k", "not committed yet");
        click_on(cx, "inspector-collapse");
        assert!(!expanded(&fx, cx));
        assert_eq!(
            revision(&fx, cx),
            rev_before_valid + 1,
            "valid draft committed once"
        );
        assert_eq!(resistance(&fx, r1, cx), "4.7k", "valid draft committed");
        assert!(collapse_focused(&fx, cx), "focus on the collapse button");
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
        // expanding again on the same unchanged part shows the canonical text again.
        click_on(cx, "inspector-collapse");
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
        click_on(cx, "inspector-collapse");
        assert_eq!(
            revision(&fx, cx),
            rev,
            "invalid draft leaves the document alone"
        );
        assert_eq!(resistance(&fx, r1, cx), "4.7k");
        assert!(collapse_focused(&fx, cx));
        assert!(!inspector_holds_focus(&fx, cx));
        assert!(
            !cx.update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window)),
            "UINV15"
        );
        assert_eq!(
            pane_renders(&fx, cx).0,
            inspector_renders,
            "UINV15: collapsed Inspector renders 0 times after dropping invalid draft"
        );

        // Expanding again on the same unchanged part restores canonical text and no error.
        click_on(cx, "inspector-collapse");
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

    /// UD22 regression: hiding the Inspector (collapsing it or closing the Toolbox) commits valid drafts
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

        // 2. With that errored field plus a valid padded draft on Designator, collapsing
        // commits Designator once and drops the invalid resistance draft and its error.
        cx.update(|window, cx| {
            des_field.update(cx, |field, cx| field.set_text(" R2 ", window, cx));
        });
        cx.run_until_parked();
        click_on(cx, "inspector-collapse");
        assert!(!expanded(&fx, cx));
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

        // Expanding again restores canonical text for both fields with no error.
        click_on(cx, "inspector-collapse");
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

        // 4. Dropping an already-errored invalid draft while focus is outside the Inspector
        // paints the sheet 0 times (UINV2), renders the collapsed Inspector 0 times (UINV15), and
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
        click_on(cx, "inspector-collapse");
        assert!(!expanded(&fx, cx));
        assert_eq!(revision(&fx, cx), rev);
        assert_eq!(
            h.sheet_paints(cx) - sheet_before,
            0,
            "UINV2: dropping an errored draft on a pointer collapse with the sheet focused paints 0 times"
        );
        assert_eq!(
            pane_renders(&fx, cx).0,
            inspector_before,
            "UINV15: collapsed Inspector renders 0 times after clearing error"
        );
        click_on(cx, "inspector-collapse");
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

    /// UINV15, UINV12 and UB5: a collapsed Inspector renders 0 times, is not fed, and exposes
    /// only its collapse button; the hidden panes expose no stop.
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
        click_on(cx, "inspector-collapse");

        // Selection moves and edits while hidden render the inspector 0 times.
        let (inspector_before, _, visibility_before) = pane_renders(&fx, cx);
        select(&fx, &[], cx);
        select(&fx, &[ItemId::Part(r1)], cx);
        cx.update(|window, cx| h.workspace.update(cx, |ws, cx| ws.undo(window, cx)));
        cx.run_until_parked();
        let (inspector_after, _, visibility_after) = pane_renders(&fx, cx);
        assert_eq!(
            inspector_after, inspector_before,
            "a collapsed Inspector renders 0 times"
        );
        assert_eq!(
            visibility_after, visibility_before,
            "hidden Visibility renders 0 times"
        );
        assert!(cx.debug_bounds("inspector").is_none());

        // The stops, forward and back: close, search, the tree, the three tabs, the collapse
        // button, then the sheet.
        to_keyboard(&h, cx);
        let stops = cx.update(|_, cx| {
            let toolbox = fx.toolbox.read(cx);
            let pane = toolbox.project_pane().read(cx);
            vec![
                toolbox.close_focus().clone(),
                pane.search_field().read(cx).focus_handle(cx),
                pane.tree_focus().clone(),
                toolbox.tab_focus(ToolboxTab::Hierarchy).clone(),
                toolbox.tab_focus(ToolboxTab::Visibility).clone(),
                toolbox.tab_focus(ToolboxTab::Project).clone(),
                toolbox.collapse_focus().clone(),
            ]
        });
        let focused = |handle: &FocusHandle, cx: &mut VisualTestContext| {
            cx.update(|window, _| handle.is_focused(window))
        };
        focus(&stops[0], cx);
        for (n, stop) in stops.iter().enumerate().skip(1) {
            keys(cx, "tab");
            assert!(focused(stop, cx), "stop {n}");
        }
        keys(cx, "tab");
        assert!(
            h.sheet_focused(cx),
            "the collapsed Inspector has no more stops"
        );
        for (n, stop) in stops.iter().enumerate().rev() {
            keys(cx, "shift-tab");
            assert!(focused(stop, cx), "stop {n} backwards");
        }

        // Expanding by keyboard keeps focus on the button and syncs the active document.
        focus(&stops[6], cx);
        keys(cx, "enter");
        assert!(expanded(&fx, cx));
        assert!(collapse_focused(&fx, cx));
        assert!(cx.debug_bounds("inspector").is_some());
        assert_eq!(
            cx.update(|_, cx| fx.inspector.read(cx).document_id()),
            Some(fx.document.entity_id())
        );
    }

    /// The Toolbox is the dock's content: `dock-toolbox` and `Panel::Toolbox` are unchanged.
    #[gpui::test]
    fn ud24_toolbox_is_the_toolbox_dock_content(cx: &mut TestAppContext) {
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
