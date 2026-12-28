//! Keeps the row that has keyboard focus in view inside a scrolling Toolbox pane or Inspector
//! (UINV12: a focus stop the user cannot see is not visible focus).

use gpui::{
    Div, ElementId, EntityId, IntoElement, Pixels, ScrollHandle, Stateful, Window, canvas, div,
    point, prelude::*, px,
};
use std::{cell::RefCell, rc::Rc};

/// The row last brought into view and the geometry it was brought into view for.
struct Shown<K> {
    key: K,
    /// The row's top in the scrolled content, which scrolling does not change.
    top: Pixels,
    height: Pixels,
    view_height: Pixels,
}

/// A scrolling area that brings its focused row, keyed by `K`, into view: when the row takes
/// focus, and again when the row or the area changes size or place. Scrolling away from it is
/// left alone.
pub(super) struct Reveal<K> {
    scroll: ScrollHandle,
    shown: Rc<RefCell<Option<Shown<K>>>>,
}

impl<K: Clone + PartialEq + 'static> Reveal<K> {
    pub fn new() -> Self {
        Self {
            scroll: ScrollHandle::new(),
            shown: Rc::default(),
        }
    }

    /// Forgets the row last shown, so the next one to hold focus is brought into view even if
    /// it is the same. Called whenever no row holds focus and before focus is set again.
    pub fn reset(&self) {
        self.shown.replace(None);
    }

    /// How far the area is scrolled: 0 at its top, negative below.
    pub fn offset(&self) -> Pixels {
        self.scroll.offset().y
    }

    /// A vertical scrolling column for the rows.
    pub fn area(&self, id: impl Into<ElementId>) -> Stateful<Div> {
        div()
            .id(id)
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
    }

    /// `row`, brought into view while `held` returns its key. `view` is the entity drawing it.
    pub fn row(
        &self,
        row: impl IntoElement,
        view: EntityId,
        held: impl Fn(&Window) -> Option<K> + 'static,
    ) -> Div {
        let (scroll, shown) = (self.scroll.clone(), self.shown.clone());
        let marker = canvas(
            move |bounds, window, cx| {
                let Some(key) = held(window) else {
                    return;
                };
                let area = scroll.bounds();
                let next = Shown {
                    key,
                    top: bounds.top() - area.top() - scroll.offset().y,
                    height: bounds.size.height,
                    view_height: area.size.height,
                };
                let near = |a: Pixels, b: Pixels| (a - b).abs() < px(0.5);
                if shown.borrow().as_ref().is_some_and(|last| {
                    last.key == next.key
                        && near(last.top, next.top)
                        && near(last.height, next.height)
                        && near(last.view_height, next.view_height)
                }) {
                    return;
                }
                shown.replace(Some(next));
                let below = (bounds.bottom() - area.bottom()).max(Pixels::ZERO);
                // A row taller than the area shows its top.
                let by = below.min(bounds.top() - area.top());
                if by != Pixels::ZERO {
                    // This frame is already laid out: scroll the next one.
                    let scroll = scroll.clone();
                    cx.defer(move |cx| {
                        let offset = scroll.offset();
                        scroll.set_offset(point(offset.x, offset.y - by));
                        cx.notify(view);
                    });
                }
            },
            |_, _, _, _| {},
        );
        div()
            .relative()
            .flex_none()
            .w_full()
            .child(row)
            .child(marker.absolute().inset_0())
    }
}
