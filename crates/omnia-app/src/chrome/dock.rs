//! The floating wire and drafting dock over the bottom of the sheet (`UK4`, locked 2026-12-07 on
//! `Screens · 0.1`): a `498x44` dark capsule, radius 13, centred 14 px above the sheet's bottom
//! edge, with three clusters separated by hairlines.
//!
//! - Every button comes from [`DOCK_ITEMS`] in the registry (`UD3`, roadmap rule 15). A button
//!   with an action dispatches that registry action from the focused element, as a menu item
//!   does, so `Workspace` handles the dock, the menus and the keys alike (`UINV14`: the handlers
//!   call `SheetCanvas` public methods). A button without one is drawn disabled until the canvas
//!   has the method (roadmap rule 14).
//! - It is its own cached view and a direct child of `Workspace` (`UG19`). Hover and presses
//!   notify only this view; buttons activate from mouse-down/up element state without moving
//!   focus (`UG15`, `UG16`, `UQ14`), so pointer work in the dock never repaints the sheet
//!   (`UB3`, `UINV2`).
//! - It is notified only when a value it draws flips: the enabled set (from [`CommandState`]),
//!   the active tool ([`DraftingDock::set_tool`]), or the theme.
//! - The capsule is dark in both themes, drawn with the `rail/*` tokens (`UINV1`); the active
//!   tool is a high-contrast monochrome keycap.

use crate::{
    actions::{self, CommandState, DOCK_ITEMS, DockItem, DockTool},
    keymap,
    theme::{self, ThemeObserver},
    widgets::{Icon, Tooltip, button, tooltip::TOOLTIP_DELAY},
};
use gpui::{
    BoxShadow, Context, ElementId, Entity, IntoElement, Render, Role, SharedString, Subscription,
    Toggled, Window, div, point, prelude::*, px,
};
use std::rc::Rc;

/// Dock size (`UK4`).
pub const DOCK_WIDTH: f32 = 498.0;
pub const DOCK_HEIGHT: f32 = 44.0;
/// Dock corner radius (`UK4`).
pub const DOCK_RADIUS: f32 = 13.0;
/// Gap between the dock and the sheet's bottom edge (`UK4`).
pub const DOCK_BOTTOM_GAP: f32 = 14.0;
/// Button size inside the dock (chosen: 12 buttons, two hairlines and padding fit 498).
pub const DOCK_ITEM_WIDTH: f32 = 35.0;
pub const DOCK_ITEM_HEIGHT: f32 = 32.0;
/// Button corner radius: the keycap (chosen).
pub const DOCK_ITEM_RADIUS: f32 = 8.0;
/// Gap between buttons of one cluster (chosen).
pub const DOCK_ITEM_GAP: f32 = 3.0;
/// Space each side of a cluster hairline (chosen).
pub const DOCK_DIVIDER_MARGIN: f32 = 8.0;
/// Icon size (`UK3`'s toolbar icon).
pub const DOCK_ICON_SIZE: f32 = 18.0;

/// The dock's debug selector for `item`: `dock-<key>`.
pub fn item_selector(item: &DockItem) -> String {
    format!("dock-{}", item.key)
}

/// What a dock button shows, projected from the registry and [`CommandState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shown {
    /// Bit `i` set: `DOCK_ITEMS[i]` is enabled.
    enabled: u16,
}

impl Shown {
    fn from_state(state: &CommandState) -> Self {
        let mut enabled = 0;
        for (index, item) in DOCK_ITEMS.iter().enumerate() {
            let on = item
                .action
                .and_then(actions::action_spec)
                .is_some_and(|spec| (spec.enabled)(state));
            if on {
                enabled |= 1 << index;
            }
        }
        Self { enabled }
    }

    fn is_enabled(self, index: usize) -> bool {
        self.enabled & (1 << index) != 0
    }
}

/// The floating drafting dock view (`UK4`).
pub struct DraftingDock {
    shown: Shown,
    tool: Option<DockTool>,
    /// Registry label, shortcut and action of each item, built once.
    items: Vec<DockEntry>,
    renders: u64,
    theme_observer: ThemeObserver,
    _state_subscription: Subscription,
}

struct DockEntry {
    item: &'static DockItem,
    selector: SharedString,
    label: SharedString,
    shortcut: Option<SharedString>,
    icon: &'static str,
}

impl DraftingDock {
    pub fn new(state: Entity<CommandState>, cx: &mut Context<Self>) -> Self {
        let shown = Shown::from_state(state.read(cx));
        let subscription = cx.observe(&state, |this, entity, cx| {
            let next = Shown::from_state(entity.read(cx));
            if next != this.shown {
                this.shown = next;
                cx.notify();
            }
        });
        let items = DOCK_ITEMS
            .iter()
            .map(|item| {
                let spec = item.action.and_then(actions::action_spec);
                DockEntry {
                    item,
                    selector: item_selector(item).into(),
                    label: spec.map_or(item.label, |spec| spec.label).into(),
                    shortcut: item
                        .action
                        .and_then(keymap::shortcut_label)
                        .map(SharedString::from),
                    icon: spec.and_then(|spec| spec.icon).unwrap_or(item.icon),
                }
            })
            .collect();
        Self {
            shown,
            tool: Some(DockTool::Select),
            items,
            renders: 0,
            theme_observer: ThemeObserver::default(),
            _state_subscription: subscription,
        }
    }

    /// The tool drawn as active; notifies only on a change.
    pub fn set_tool(&mut self, tool: Option<DockTool>, cx: &mut Context<Self>) {
        if self.tool != tool {
            self.tool = tool;
            cx.notify();
        }
    }

    /// The tool drawn as active.
    pub fn tool(&self) -> Option<DockTool> {
        self.tool
    }

    /// Whether `DOCK_ITEMS[index]` is drawn enabled.
    pub fn item_enabled(&self, index: usize) -> bool {
        self.shown.is_enabled(index)
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn button(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_theme = theme::theme(cx);
        let entry = &self.items[index];
        let enabled = self.shown.is_enabled(index);
        let on = enabled && entry.item.tool.is_some() && entry.item.tool == self.tool;
        let selector = entry.selector.clone();
        let id = ElementId::Name(entry.selector.clone());
        let base = div()
            .id(id.clone())
            .debug_selector(move || selector.to_string())
            .role(Role::Button)
            .aria_label(entry.label.clone())
            .when_some(entry.shortcut.clone(), |this, keys| {
                this.aria_keyshortcuts(keys)
            })
            .when(entry.item.tool.is_some(), |this| {
                this.aria_toggled(if on { Toggled::True } else { Toggled::False })
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(DOCK_ITEM_WIDTH))
            .h(px(DOCK_ITEM_HEIGHT))
            .rounded(px(DOCK_ITEM_RADIUS))
            // The dock is reached by its keys and menus; its buttons are no tab stops (UINV12).
            .tab_stop(false)
            .when(on, |this| {
                this.bg(theme::color(active_theme.rail_icon_active))
            })
            .tooltip_show_delay(TOOLTIP_DELAY)
            .tooltip(if enabled {
                Tooltip::builder(entry.label.clone(), entry.shortcut.clone())
            } else {
                Tooltip::builder(
                    SharedString::from(format!("{} \u{b7} not available yet", entry.label)),
                    None::<SharedString>,
                )
            });
        let icon_color = if on {
            active_theme.rail_bg
        } else {
            active_theme.rail_icon
        };
        let handler: Option<button::ClickHandler> =
            (enabled && entry.item.action.is_some()).then(|| {
                let action_id = entry.item.action.expect("checked");
                Rc::new(
                    move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                        if let Some(spec) = actions::action_spec(action_id) {
                            window.dispatch_action((spec.build)(), cx);
                        }
                    },
                ) as button::ClickHandler
            });
        let base = if enabled {
            // The active keycap keeps its fill on hover: `rail/bg` ink on `rail/active` would
            // drop below 3:1 (UINV11).
            base.cursor_pointer().when(!on, |this| {
                this.hover(|style| style.bg(theme::color(active_theme.rail_active)))
            })
        } else {
            base.cursor_default()
                .opacity(0.45)
                .aria_description("unavailable")
        };
        button::activation(base, &id, handler, window, cx).child(
            Icon::new(entry.icon)
                .size(px(DOCK_ICON_SIZE))
                .color(icon_color),
        )
    }
}

impl Render for DraftingDock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let active = self.theme_observer.theme(cx);
        let mut row = div()
            .id("drafting-dock")
            .debug_selector(|| "drafting-dock".to_owned())
            .role(Role::Toolbar)
            .aria_label("Wire and drafting tools")
            .occlude()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .w(px(DOCK_WIDTH))
            .h(px(DOCK_HEIGHT))
            .rounded(px(DOCK_RADIUS))
            .bg(theme::color(active.rail_bg))
            .border_1()
            .border_color(theme::color(active.rail_active))
            .shadow(vec![BoxShadow {
                color: theme::color(active.shadow),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(24.0),
                spread_radius: px(0.0),
                inset: false,
            }]);
        let mut cluster = None;
        for index in 0..self.items.len() {
            let this_cluster = self.items[index].item.cluster;
            match cluster {
                Some(previous) if previous != this_cluster => {
                    row = row.child(
                        div()
                            .id(("dock-divider", this_cluster as usize))
                            .debug_selector(move || format!("dock-divider-{this_cluster}"))
                            .flex_none()
                            .mx(px(DOCK_DIVIDER_MARGIN))
                            .w(px(1.0))
                            .h(px(20.0))
                            .bg(theme::color(active.rail_active)),
                    );
                }
                Some(_) => row = row.child(div().flex_none().w(px(DOCK_ITEM_GAP))),
                None => {}
            }
            cluster = Some(this_cluster);
            row = row.child(self.button(index, window, cx));
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        actions::InstrumentKind,
        shell::test_support::*,
        theme::{self as app_theme, ThemeChoice},
    };
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use omnia_canvas::tool::Tool;

    fn dock(h: &H, cx: &mut VisualTestContext) -> Entity<DraftingDock> {
        cx.update(|_, cx| h.workspace.read(cx).drafting_dock().unwrap().clone())
    }

    fn sheet_paints(h: &H, cx: &mut VisualTestContext) -> u64 {
        cx.update(|_, cx| {
            h.canvas
                .read(cx)
                .overlay()
                .expect("a mounted gesture owner")
                .read(cx)
                .sheet_paint_count(cx)
        })
    }

    fn index_of(key: &str) -> usize {
        DOCK_ITEMS.iter().position(|item| item.key == key).unwrap()
    }

    /// UK4: a 498x44 capsule centred on the sheet, 14 px above its bottom edge, with its
    /// buttons in three clusters split by two hairlines; the same at 125% and 150% (UB8).
    #[gpui::test]
    fn uk4_dock_is_centred_above_the_sheet_bottom_at_every_scale(cx: &mut TestAppContext) {
        let (_h, cx) = open(cx);
        for scale in [1.0_f32, 1.25, 1.5] {
            cx.simulate_scale_factor_change(scale);
            cx.run_until_parked();
            let sheet = rect(bounds(cx, "sheet-area"));
            let dock = rect(bounds(cx, "drafting-dock"));
            // Within one device pixel: layout snaps to the device grid (498 x 1.25 = 622.5).
            let device_px = 1.0 / scale;
            assert!(
                (dock.2 - DOCK_WIDTH).abs() <= device_px,
                "{scale}: {dock:?}"
            );
            assert!(
                (dock.3 - DOCK_HEIGHT).abs() <= device_px,
                "{scale}: {dock:?}"
            );
            let sheet_centre = sheet.0 + sheet.2 / 2.0;
            assert!(
                (dock.0 + dock.2 / 2.0 - sheet_centre).abs() <= device_px,
                "{scale}"
            );
            assert!(
                (sheet.1 + sheet.3 - (dock.1 + dock.3) - DOCK_BOTTOM_GAP).abs() <= device_px,
                "{scale}"
            );
            for item in DOCK_ITEMS {
                let b = rect(bounds(cx, &item_selector(item)));
                assert!(
                    b.0 >= dock.0 && b.0 + b.2 <= dock.0 + dock.2,
                    "{}",
                    item.key
                );
            }
            assert!(cx.debug_bounds("dock-divider-1").is_some());
            assert!(cx.debug_bounds("dock-divider-2").is_some());
        }
    }

    /// UK4, UD3, UINV14: dock buttons dispatch registry actions that switch the canvas tool
    /// through `SheetCanvas`; the dock shows the active tool, follows the V and W keys, and
    /// pointer work in it moves no focus and paints the sheet 0 times (UB3, UINV2, UG15).
    #[gpui::test]
    fn uk4_dock_tools_follow_clicks_and_keys_without_sheet_paints(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dock_view = dock(&h, cx);
        // Establish mouse modality over the dock first (UQ15).
        let over = bounds(cx, "drafting-dock").center();
        cx.simulate_mouse_move(over, None, Modifiers::none());
        cx.run_until_parked();
        let focused_before = h.sheet_focused(cx);
        let paints_before = sheet_paints(&h, cx);
        let renders_before = cx.update(|_, cx| dock_view.read(cx).render_count());

        click_on(cx, "dock-wire");
        assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Wire);
        assert_eq!(
            cx.update(|_, cx| dock_view.read(cx).tool()),
            Some(DockTool::Wire)
        );
        click_on(cx, "dock-select");
        assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Select);
        assert_eq!(
            cx.update(|_, cx| dock_view.read(cx).tool()),
            Some(DockTool::Select)
        );
        // Hovering every button notifies only the dock.
        for item in DOCK_ITEMS {
            move_to(cx, &item_selector(item));
        }
        assert_eq!(
            sheet_paints(&h, cx),
            paints_before,
            "UB3: dock work paints the sheet"
        );
        assert_eq!(
            h.sheet_focused(cx),
            focused_before,
            "UG15: dock presses move no focus"
        );
        assert!(cx.update(|_, cx| dock_view.read(cx).render_count()) > renders_before);

        // The keys reach the same registry actions, and the dock follows them.
        click_on(cx, "dock-wire");
        keys(cx, "v");
        assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Select);
        assert_eq!(
            cx.update(|_, cx| dock_view.read(cx).tool()),
            Some(DockTool::Select)
        );
        keys(cx, "w");
        assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Wire);
        assert_eq!(
            cx.update(|_, cx| dock_view.read(cx).tool()),
            Some(DockTool::Wire)
        );
        keys(cx, "escape");
        assert_eq!(
            cx.update(|_, cx| dock_view.read(cx).tool()),
            Some(DockTool::Select)
        );
    }

    /// UK4, roadmap rule 14: the probe opens through the registry; tools without a canvas
    /// method are drawn disabled and do nothing.
    #[gpui::test]
    fn uk4_dock_probe_opens_and_unavailable_tools_are_disabled(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dock_view = dock(&h, cx);
        for key in [
            "junction",
            "ground",
            "place-part",
            "text",
            "pan",
            "snap-grid",
        ] {
            assert!(
                !cx.update(|_, cx| dock_view.read(cx).item_enabled(index_of(key))),
                "{key}"
            );
            click_on(cx, &format!("dock-{key}"));
            assert_eq!(cx.update(|_, cx| h.canvas.read(cx).tool(cx)), Tool::Select);
        }
        for key in ["select", "wire", "rotate", "mirror", "probe"] {
            assert!(
                cx.update(|_, cx| dock_view.read(cx).item_enabled(index_of(key))),
                "{key}"
            );
        }
        click_on(cx, "dock-probe");
        let layer = cx.update(|_, cx| h.workspace.read(cx).instrument_layer().unwrap().clone());
        assert!(cx.update(|_, cx| layer.read(cx).is_open(InstrumentKind::Probe)));
    }

    /// UINV1, UD13: the dark capsule follows the theme through tokens; a theme switch
    /// re-renders the dock once.
    #[gpui::test]
    fn uk4_dock_renders_once_per_theme_switch(cx: &mut TestAppContext) {
        let (h, cx) = open(cx);
        let dock_view = dock(&h, cx);
        for choice in [ThemeChoice::Gray, ThemeChoice::Graphite] {
            let before = cx.update(|_, cx| dock_view.read(cx).render_count());
            cx.update(|_, cx| app_theme::set_choice(choice, cx));
            cx.run_until_parked();
            assert_eq!(
                cx.update(|_, cx| dock_view.read(cx).render_count()),
                before + 1
            );
        }
    }
}
