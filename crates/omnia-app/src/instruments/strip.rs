//! The instruments strip right of the sheet (UK4): one button per registry instrument, a
//! divider, then the probe.
//!
//! A cached view (UD4): hovering a button notifies only this view, never the sheet (UINV2).
//! A press dispatches the instrument's registry action ([`ToggleInstrument`]) from the focused
//! element, as a menu item does, so `Workspace` handles the strip, Window > Instruments and any
//! binding alike. Buttons activate without moving GPUI focus (UQ14).

use crate::{
    actions::{self, ActionSpec, InstrumentKind, ToggleInstrument},
    chrome::tab_order,
    theme::{self, ThemeObserver},
    widgets::IconButton,
};
use gpui::{
    App, Context, ElementId, FocusHandle, IntoElement, Render, Role, Window, div, prelude::*, px,
};

/// Strip width (UK4).
pub const STRIP_WIDTH: f32 = 52.0;
/// Strip corner radius (UK4).
pub const STRIP_RADIUS: f32 = 10.0;
/// Item size (UK4).
pub const STRIP_ITEM_SIZE: f32 = 36.0;
/// Item corner radius (UK4).
pub const STRIP_ITEM_RADIUS: f32 = 8.0;
/// Item pitch (UK4).
pub const STRIP_ITEM_PITCH: f32 = 44.0;
/// Icon size (UK4).
pub const STRIP_ICON_SIZE: f32 = 20.0;
/// First item's offset from the strip's top and left edges (mockup, "Instruments").
pub const STRIP_PADDING_TOP: f32 = 10.0;
/// Item inset from the strip's left edge (mockup: (52 - 36) / 2).
pub const STRIP_ITEM_INSET: f32 = 8.0;
/// The "placed" dot (UK4).
pub const PLACED_DOT_SIZE: f32 = 6.0;
/// The divider before the probe: 24x1 (mockup).
pub const DIVIDER_WIDTH: f32 = 24.0;
/// The divider's inset from the strip's left edge (mockup).
pub const DIVIDER_INSET: f32 = 14.0;
/// The divider's offset below the last instrument's 44 px slot (mockup).
pub const DIVIDER_GAP: f32 = 2.0;
/// The probe's offset below the divider's top edge (mockup: the divider 2 and the probe 10
/// below the last slot).
pub const PROBE_GAP: f32 = 8.0;

/// The strip's selector for an instrument button.
pub fn item_selector(kind: InstrumentKind) -> String {
    format!(
        "strip-{}",
        spec_for(kind).id.trim_start_matches("window.instrument.")
    )
}

pub(crate) fn spec_for(kind: InstrumentKind) -> &'static ActionSpec {
    actions::instrument_actions()
        .into_iter()
        .find(|spec| (spec.build)().partial_eq(&ToggleInstrument { kind }))
        .expect("every instrument is registered")
}

/// The strip view. The placed set marks instruments already on the sheet (UK4's dot); U4.1
/// feeds it.
pub struct InstrumentStrip {
    items: Vec<(InstrumentKind, &'static ActionSpec)>,
    placed: Vec<InstrumentKind>,
    item_focus: Vec<FocusHandle>,
    renders: u64,
    theme_observer: ThemeObserver,
}

impl Default for InstrumentStrip {
    fn default() -> Self {
        Self::new()
    }
}

impl InstrumentStrip {
    pub fn new() -> Self {
        let items = InstrumentKind::ALL
            .into_iter()
            .map(|kind| (kind, spec_for(kind)))
            .collect();
        Self {
            theme_observer: ThemeObserver::default(),
            items,
            placed: Vec::new(),
            item_focus: Vec::new(),
            renders: 0,
        }
    }

    fn ensure_focus(&mut self, cx: &mut Context<Self>) {
        if self.item_focus.len() == self.items.len() {
            return;
        }
        self.item_focus = (0..self.items.len())
            .map(|index| {
                cx.focus_handle()
                    .tab_index(tab_order::INSTRUMENT_STRIP_BASE + index as isize)
                    .tab_stop(true)
            })
            .collect();
    }

    /// Focus handle for instrument strip item `kind`, once rendered (`UINV12`).
    pub fn item_focus(&self, kind: InstrumentKind) -> Option<&FocusHandle> {
        let index = self.items.iter().position(|(k, _)| *k == kind)?;
        self.item_focus.get(index)
    }

    /// Shows or hides the placed dot for `kind`; notifies only on a change.
    pub fn set_placed(&mut self, kind: InstrumentKind, placed: bool, cx: &mut Context<Self>) {
        let has = self.placed.contains(&kind);
        if has == placed {
            return;
        }
        if placed {
            self.placed.push(kind);
        } else {
            self.placed.retain(|k| *k != kind);
        }
        cx.notify();
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn item(
        &self,
        index: usize,
        kind: InstrumentKind,
        spec: &'static ActionSpec,
        cx: &App,
    ) -> impl IntoElement {
        let active = theme::theme(cx);
        let placed = self.placed.contains(&kind);
        div()
            .relative()
            .flex_none()
            .size(px(STRIP_ITEM_SIZE))
            .child(
                IconButton::new(
                    ElementId::Name(item_selector(kind).into()),
                    spec.icon.unwrap_or_default(),
                )
                .size(px(STRIP_ITEM_SIZE))
                .radius(px(STRIP_ITEM_RADIUS))
                .icon_size(px(STRIP_ICON_SIZE))
                .toggled(placed)
                .aria_label(spec.label)
                .tooltip(spec.label)
                .focus_handle(&self.item_focus[index])
                .tab_index(tab_order::INSTRUMENT_STRIP_BASE + index as isize)
                .on_click(move |_, window, cx| {
                    window.dispatch_action(Box::new(ToggleInstrument { kind }), cx);
                }),
            )
            .when(placed, |item| {
                item.child(
                    div()
                        .absolute()
                        .top(px(2.0))
                        .left(px(29.0))
                        .size(px(PLACED_DOT_SIZE))
                        .rounded_full()
                        .bg(theme::color(active.text_primary)),
                )
            })
    }
}

impl Render for InstrumentStrip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.ensure_focus(cx);
        let active = self.theme_observer.theme(cx);
        let mut column = div()
            .id("instruments-strip")
            .debug_selector(|| "instruments-strip".to_owned())
            .role(Role::Toolbar)
            .aria_label("Instruments")
            .size_full()
            .flex()
            .flex_col()
            .items_start()
            .pt(px(STRIP_PADDING_TOP))
            .pl(px(STRIP_ITEM_INSET))
            .overflow_y_scroll()
            .rounded(px(STRIP_RADIUS))
            .bg(theme::color(active.bg_panel));
        for (index, &(kind, spec)) in self.items.iter().enumerate() {
            let item = self.item(index, kind, spec, cx);
            column = if kind == InstrumentKind::Probe {
                column
                    .child(
                        div()
                            .id("strip-divider")
                            .debug_selector(|| "strip-divider".to_owned())
                            .flex_none()
                            .ml(px(DIVIDER_INSET - STRIP_ITEM_INSET))
                            .mt(px(DIVIDER_GAP))
                            .w(px(DIVIDER_WIDTH))
                            .h(px(1.0))
                            .bg(theme::color(active.rule)),
                    )
                    .child(div().flex_none().mt(px(PROBE_GAP - 1.0)).child(item))
            } else {
                column.child(
                    div()
                        .flex_none()
                        .mb(px(STRIP_ITEM_PITCH - STRIP_ITEM_SIZE))
                        .child(item),
                )
            };
        }
        column
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uk4_strip_lists_every_instrument_with_the_probe_last() {
        let strip = InstrumentStrip::new();
        let kinds: Vec<_> = strip.items.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds.len(), InstrumentKind::ALL.len());
        assert_eq!(kinds.last(), Some(&InstrumentKind::Probe));
        for (kind, spec) in &strip.items {
            assert!(spec.icon.is_some(), "{kind:?} has an icon");
            assert!(item_selector(*kind).starts_with("strip-"));
        }
    }
}
