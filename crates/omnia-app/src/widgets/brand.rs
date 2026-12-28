//! The official Omnia brand marks drawn from `brand/` through the asset source (UK2, UK7, UK8,
//! UK9, UG14). All are monochrome and tinted by a theme token (UINV1), never a literal.

use crate::{assets, theme};
use gpui::{App, IntoElement, Pixels, RenderOnce, Window, div, prelude::*, px, svg};
use omnia_theme::Rgba;

/// Bare globe mark size in the title bar (UK2: 20 x 19.4, no tile).
pub const MARK_WIDTH: f32 = 20.0;
/// Bare globe mark height in the title bar (UK2).
pub const MARK_HEIGHT: f32 = 19.4;

/// The bare Omnia globe mark (UK2), drawn in `color` with no background tile.
#[derive(Clone, Debug, IntoElement)]
pub struct BrandMark {
    width: Pixels,
    height: Pixels,
    color: Rgba,
}

impl BrandMark {
    /// The UK2 title-bar mark (20 x 19.4) in `color`.
    pub fn new(color: Rgba) -> Self {
        Self {
            width: px(MARK_WIDTH),
            height: px(MARK_HEIGHT),
            color,
        }
    }

    /// Sets a square size (the compact Home rail).
    pub fn size(mut self, size: Pixels) -> Self {
        self.width = size;
        self.height = size;
        self
    }
}

impl RenderOnce for BrandMark {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        svg()
            .path(assets::BRAND_MARK)
            .w(self.width)
            .h(self.height)
            .flex_none()
            .text_color(theme::color(self.color))
    }
}

/// The thin-line globe behind the First boot hero (UK9 `Setup · verified 0.1`): the mark's curve
/// in `line` with a hairline along it. Decorative, so it has no accessibility role.
#[derive(Clone, Debug, IntoElement)]
pub struct GlobeBackdrop {
    size: Pixels,
    line: Rgba,
    hairline: Rgba,
}

impl GlobeBackdrop {
    /// A square `size` on each side.
    pub fn new(size: Pixels, line: Rgba, hairline: Rgba) -> Self {
        Self {
            size,
            line,
            hairline,
        }
    }
}

impl RenderOnce for GlobeBackdrop {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let layer = |path: &'static str, color: Rgba| {
            svg()
                .path(path)
                .absolute()
                .size_full()
                .text_color(theme::color(color))
        };
        div()
            .relative()
            .flex_none()
            .size(self.size)
            .child(layer(assets::BRAND_GLOBE_LINE, self.line))
            .child(layer(assets::BRAND_GLOBE_HAIRLINE, self.hairline))
    }
}

/// The official globe-O `omnia` wordmark (UK8 sidebar, UK9 hero, first-run welcome), sized by
/// height with the asset's own aspect ratio.
#[derive(Clone, Debug, IntoElement)]
pub struct Wordmark {
    height: Pixels,
    color: Rgba,
}

impl Wordmark {
    pub fn new(height: Pixels, color: Rgba) -> Self {
        Self { height, color }
    }

    /// The drawn width for this height.
    pub fn width(&self) -> Pixels {
        self.height * assets::WORDMARK_ASPECT
    }
}

impl RenderOnce for Wordmark {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let width = self.width();
        svg()
            .path(assets::BRAND_WORDMARK)
            .w(width)
            .h(self.height)
            .flex_none()
            .text_color(theme::color(self.color))
    }
}
