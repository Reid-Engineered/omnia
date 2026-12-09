//! The bare Omnia globe mark (UK2, UK8, UK9, UQ6): no background tile, drawn in foreground ink.

use crate::{assets::OMNIA_MARK_PATH, theme};
use gpui::{App, IntoElement, Pixels, RenderOnce, SharedString, Window, prelude::*, svg};

/// The Omnia globe mark in a square box of `size` (22 in the title bar, where the drawn mark is
/// 20x19.4 with a 1.35 stroke; the stroke scales with the box), tinted `text/primary` (UQ6).
#[derive(Clone, Copy, Debug, IntoElement)]
pub struct OmniaMark {
    size: Pixels,
}

impl OmniaMark {
    pub fn new(size: Pixels) -> Self {
        Self { size }
    }
}

impl RenderOnce for OmniaMark {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        svg()
            .path(SharedString::new_static(OMNIA_MARK_PATH))
            .size(self.size)
            .flex_none()
            .text_color(theme::color(theme::theme(cx).text_primary))
    }
}
