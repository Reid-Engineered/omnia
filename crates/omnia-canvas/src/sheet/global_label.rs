//! KiCad-style global label flag geometry and zero-allocation rendering (`INV6`, `INV7`, `B10`).
//!
//! Renders all five KiCad global label shapes (`Input`, `Output`, `Bidirectional`, `TriState`,
//! `Passive`) in all four cardinal orientations (`Right`, `Down`, `Left`, `Up`) using only
//! `Window::paint_quad` for the rectangular body/borders and cached `Window::paint_svg` cap masks
//! from [`super::symbols::Masks`] — no vector-path tessellation and no warm-frame allocations.

use crate::camera::Camera;
use crate::sheet::SheetPaintScope;
use crate::sheet::symbols::{Masks, Shape};
use gpui::{App, Bounds, Hsla, Pixels, Point, Window, fill, point, px, size};
use omnia_doc::{GlobalLabelScale, GlobalLabelShape, Orient, Pt};

/// Logical flag height at 100% zoom.
pub(crate) const BASE_FLAG_HEIGHT_PX: f64 = 20.0;
/// Horizontal padding on each side of the text inside the rectangular body at 100% zoom.
pub(crate) const BASE_PAD_X_PX: f64 = 6.0;
/// Minimum inner text width at 100% zoom so 1-char labels (e.g. `A`) keep legible proportions.
const BASE_MIN_TEXT_W_PX: f64 = 14.0;
/// Border stroke thickness at 100% zoom (matches K5 1.5 px stroke weight).
const BASE_STROKE_PX: f64 = 1.5;
/// Connection-point dot size at 100% zoom.
const BASE_ANCHOR_DOT_PX: f64 = 3.0;
/// Conservative average glyph advance at 100% zoom for fallback sizing before shaping.
const FALLBACK_CHAR_W_PX: f64 = 7.6;
/// Fallback ascent at 100% zoom (13 px Inter Medium).
pub(crate) const FALLBACK_ASCENT_PX: f64 = 10.5;
/// Fallback descent at 100% zoom (13 px Inter Medium).
pub(crate) const FALLBACK_DESCENT_PX: f64 = 3.0;

#[inline]
fn char_advance_factor(ch: char) -> f64 {
    match ch {
        'W' | 'M' | 'm' | '@' | '%' | '#' | '&' => 1.0,
        'w' => 0.85,
        'i' | 'l' | 'I' | '1' | '.' | ',' | ':' | ';' | '|' | '!' | '\'' => 0.36,
        'A'..='Z' => 0.74,
        c if !c.is_ascii() => 1.1,
        _ => FALLBACK_CHAR_W_PX / super::text::NET_LABEL_PX,
    }
}

/// Cardinal direction in which the global label flag extends away from its connection anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlobalLabelDir {
    /// Anchor on the left, flag extends `+X` (wire enters from left).
    Right,
    /// Anchor on the top, flag extends `+Y` (wire enters from top).
    Down,
    /// Anchor on the right, flag extends `-X` (wire enters from right).
    Left,
    /// Anchor on the bottom, flag extends `-Y` (wire enters from bottom).
    Up,
}

impl GlobalLabelDir {
    /// Maps an [`Orient`] to the flag's cardinal extension direction.
    #[inline]
    pub(crate) fn from_orient(orient: Orient) -> Self {
        let u = orient.apply(Pt { x: 1, y: 0 });
        if u.x > 0 {
            Self::Right
        } else if u.x < 0 {
            Self::Left
        } else if u.y > 0 {
            Self::Down
        } else {
            Self::Up
        }
    }
}

/// Cap style at one end of a global label flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CapStyle {
    Flat,
    Point,
    Notch,
}

#[inline]
const fn shape_caps(shape: GlobalLabelShape) -> (CapStyle, CapStyle) {
    match shape {
        GlobalLabelShape::Input => (CapStyle::Point, CapStyle::Flat),
        GlobalLabelShape::Output => (CapStyle::Flat, CapStyle::Point),
        GlobalLabelShape::Bidirectional => (CapStyle::Point, CapStyle::Point),
        GlobalLabelShape::TriState => (CapStyle::Point, CapStyle::Notch),
        GlobalLabelShape::Passive => (CapStyle::Flat, CapStyle::Flat),
    }
}

/// Conservative unshaped text width estimate in logical px, accounting for wide glyphs (`W`, `M`,
/// uppercase runs) so Fit and pre-shape fallbacks do not clip long scaled labels.
#[inline]
pub(crate) fn estimate_text_width_px(text: &str, zoom: f64) -> f64 {
    let base_w: f64 = text
        .chars()
        .map(|ch| char_advance_factor(ch) * super::text::NET_LABEL_PX)
        .sum();
    (base_w * zoom).max(BASE_MIN_TEXT_W_PX * zoom)
}

/// Computed screen-space geometry of one global label flag (in logical px).
#[derive(Clone, Copy, Debug)]
pub(crate) struct GlobalLabelLayout {
    pub(crate) anchor: Point<f64>,
    pub(crate) dir: GlobalLabelDir,
    pub(crate) shape: GlobalLabelShape,
    /// Flag height (`h`) in logical px; caps have depth `h * 0.5`.
    pub(crate) flag_h: f64,
    /// Rectangular text-body region `(left, top, right, bottom)` in logical px.
    pub(crate) body: (f64, f64, f64, f64),
    /// Outer bounding box enclosing body + both caps `(left, top, right, bottom)` in logical px.
    pub(crate) outer: (f64, f64, f64, f64),
    /// Logical `(left_x, baseline_y)` where the text glyphs start.
    pub(crate) text_origin: (f64, f64),
    /// Stroke thickness in logical px.
    pub(crate) stroke: f64,
}

impl GlobalLabelLayout {
    /// Computes screen-space layout from world anchor, text metrics `(width, ascent, descent)`,
    /// camera zoom, shape, orientation, and per-label [`GlobalLabelScale`].
    pub(crate) fn compute(
        at: Pt,
        (text_width, text_ascent, text_descent): (f64, f64, f64),
        shape: GlobalLabelShape,
        orient: Orient,
        scale: GlobalLabelScale,
        camera: &Camera,
    ) -> Self {
        let zoom = camera.zoom() * scale.factor();
        let anchor = camera.world_to_screen(at);
        let dir = GlobalLabelDir::from_orient(orient);
        let flag_h = BASE_FLAG_HEIGHT_PX * zoom;
        let half_h = flag_h * 0.5;
        let pad = BASE_PAD_X_PX * zoom;
        let content_w = text_width.max(BASE_MIN_TEXT_W_PX * zoom);
        let body_w = (pad + content_w + pad).max(flag_h);
        let (anchor_cap, far_cap) = shape_caps(shape);
        let anchor_depth = if anchor_cap == CapStyle::Flat {
            0.0
        } else {
            half_h
        };
        let far_depth = if far_cap == CapStyle::Flat {
            0.0
        } else {
            half_h
        };
        let stroke = (BASE_STROKE_PX * zoom).max(1.0);

        let (body, outer) = match dir {
            GlobalLabelDir::Right => {
                let bl = anchor.x + anchor_depth;
                let br = bl + body_w;
                let bt = anchor.y - half_h;
                let bb = anchor.y + half_h;
                ((bl, bt, br, bb), (anchor.x, bt, br + far_depth, bb))
            }
            GlobalLabelDir::Left => {
                let br = anchor.x - anchor_depth;
                let bl = br - body_w;
                let bt = anchor.y - half_h;
                let bb = anchor.y + half_h;
                ((bl, bt, br, bb), (bl - far_depth, bt, anchor.x, bb))
            }
            GlobalLabelDir::Down => {
                let bl = anchor.x - body_w * 0.5;
                let br = anchor.x + body_w * 0.5;
                let bt = anchor.y + anchor_depth;
                let bb = bt + flag_h;
                ((bl, bt, br, bb), (bl, anchor.y, br, bb + far_depth))
            }
            GlobalLabelDir::Up => {
                let bl = anchor.x - body_w * 0.5;
                let br = anchor.x + body_w * 0.5;
                let bb = anchor.y - anchor_depth;
                let bt = bb - flag_h;
                ((bl, bt, br, bb), (bl, bt - far_depth, br, anchor.y))
            }
        };

        let body_cx = (body.0 + body.2) * 0.5;
        let body_cy = (body.1 + body.3) * 0.5;
        let text_left = body_cx - text_width * 0.5;
        let baseline_y = body_cy + (text_ascent - text_descent) * 0.5;

        Self {
            anchor,
            dir,
            shape,
            flag_h,
            body,
            outer,
            text_origin: (text_left, baseline_y),
            stroke,
        }
    }

    /// Returns `true` if `outer` intersects `viewport` (logical px).
    #[inline]
    pub(crate) fn intersects_viewport(&self, viewport: Bounds<Pixels>) -> bool {
        let vl = f64::from(viewport.left());
        let vr = f64::from(viewport.right());
        let vt = f64::from(viewport.top());
        let vb = f64::from(viewport.bottom());
        self.outer.2 >= vl && self.outer.0 <= vr && self.outer.3 >= vt && self.outer.1 <= vb
    }

    /// Returns `true` if `screen_pos` (logical px) lies inside the flag's outer bounds
    /// (with `pad_px` hit margin).
    #[inline]
    pub(crate) fn contains_screen_point(&self, screen_pos: Point<f64>, pad_px: f64) -> bool {
        screen_pos.x >= self.outer.0 - pad_px
            && screen_pos.x <= self.outer.2 + pad_px
            && screen_pos.y >= self.outer.1 - pad_px
            && screen_pos.y <= self.outer.3 + pad_px
    }

    /// Screen-space center of the outer bounds.
    #[inline]
    pub(crate) fn center(&self) -> Point<f64> {
        Point {
            x: (self.outer.0 + self.outer.2) * 0.5,
            y: (self.outer.1 + self.outer.3) * 0.5,
        }
    }
}

/// Colour and rendering parameters for [`paint_global_label_flag`].
#[derive(Clone, Copy)]
pub(crate) struct FlagPaintStyle {
    pub(crate) fill: Hsla,
    pub(crate) stroke: Hsla,
    pub(crate) scale_factor: f32,
    pub(crate) draw_anchor_dot: bool,
}

#[inline]
fn rect_bounds(left: f64, top: f64, right: f64, bottom: f64) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(left as f32), px(top as f32)),
        size: size(
            px((right - left).max(0.0) as f32),
            px((bottom - top).max(0.0) as f32),
        ),
    }
}

#[inline]
fn emit_sprite(
    shape: Shape<'_>,
    sf: f32,
    color: Hsla,
    window: &mut Window,
    cx: &App,
    scope: &impl SheetPaintScope,
) {
    let (bounds, transform) = shape.sprite(sf);
    let key = shape.mask.key.clone();
    scope.gpui(|| {
        if let Err(error) =
            window.paint_svg(bounds, key, Some(&shape.mask.svg), transform, color, cx)
        {
            eprintln!("global label cap mask: {error}");
        }
    });
}

/// Paints the global label flag's filled interior and crisp outline strictly using `paint_quad`
/// and cached `paint_svg` cap sprites (`INV6`, `INV7`, `B10`).
pub(crate) fn paint_global_label_flag(
    layout: &GlobalLabelLayout,
    style: FlagPaintStyle,
    masks: &Masks,
    window: &mut Window,
    cx: &App,
    scope: &impl SheetPaintScope,
) {
    let (bl, bt, br, bb) = layout.body;
    let h = layout.flag_h;
    let half_h = h * 0.5;
    let t = layout.stroke;
    let sf = style.scale_factor;
    let (anchor_cap, far_cap) = shape_caps(layout.shape);

    // 1. Body fill quad.
    let body_quad = fill(rect_bounds(bl, bt, br, bb), style.fill);
    scope.gpui(|| window.paint_quad(body_quad));

    // 2. Cap fills + strokes + body borders by orientation.
    match layout.dir {
        GlobalLabelDir::Right => {
            let cy = (bt + bb) * 0.5;
            // Left cap (anchor) at join x = bl, pointing left (Orient::IDENTITY).
            match anchor_cap {
                CapStyle::Point => {
                    emit_sprite(
                        masks.cap_point_fill(bl, cy, h, Orient::IDENTITY, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_point_stroke(bl, cy, h, Orient::IDENTITY, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                }
                CapStyle::Flat => {
                    let q = fill(rect_bounds(bl, bt, bl + t, bb), style.stroke);
                    scope.gpui(|| window.paint_quad(q));
                }
                CapStyle::Notch => {}
            }
            // Right cap (far) at join x = br.
            match far_cap {
                CapStyle::Point => {
                    emit_sprite(
                        masks.cap_point_fill(br, cy, h, Orient::ROT_180, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_point_stroke(br, cy, h, Orient::ROT_180, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                }
                CapStyle::Notch => {
                    emit_sprite(
                        masks.cap_notch_fill(br, cy, h, Orient::IDENTITY, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_notch_stroke(br, cy, h, Orient::IDENTITY, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                }
                CapStyle::Flat => {
                    let q = fill(rect_bounds(br - t, bt, br, bb), style.stroke);
                    scope.gpui(|| window.paint_quad(q));
                }
            }
            // Top & bottom body borders.
            let top_q = fill(rect_bounds(bl, bt, br, bt + t), style.stroke);
            let bot_q = fill(rect_bounds(bl, bb - t, br, bb), style.stroke);
            scope.gpui(|| {
                window.paint_quad(top_q);
                window.paint_quad(bot_q);
            });
        }
        GlobalLabelDir::Left => {
            let cy = (bt + bb) * 0.5;
            // Right cap (anchor) at join x = br, pointing right (Orient::ROT_180).
            match anchor_cap {
                CapStyle::Point => {
                    emit_sprite(
                        masks.cap_point_fill(br, cy, h, Orient::ROT_180, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_point_stroke(br, cy, h, Orient::ROT_180, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                }
                CapStyle::Flat => {
                    let q = fill(rect_bounds(br - t, bt, br, bb), style.stroke);
                    scope.gpui(|| window.paint_quad(q));
                }
                CapStyle::Notch => {}
            }
            // Left cap (far) at join x = bl.
            match far_cap {
                CapStyle::Point => {
                    emit_sprite(
                        masks.cap_point_fill(bl, cy, h, Orient::IDENTITY, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_point_stroke(bl, cy, h, Orient::IDENTITY, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                }
                CapStyle::Notch => {
                    emit_sprite(
                        masks.cap_notch_fill(bl, cy, h, Orient::ROT_180, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_notch_stroke(bl, cy, h, Orient::ROT_180, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                }
                CapStyle::Flat => {
                    let q = fill(rect_bounds(bl, bt, bl + t, bb), style.stroke);
                    scope.gpui(|| window.paint_quad(q));
                }
            }
            // Top & bottom body borders.
            let top_q = fill(rect_bounds(bl, bt, br, bt + t), style.stroke);
            let bot_q = fill(rect_bounds(bl, bb - t, br, bb), style.stroke);
            scope.gpui(|| {
                window.paint_quad(top_q);
                window.paint_quad(bot_q);
            });
        }
        GlobalLabelDir::Down => {
            let cx_mid = layout.anchor.x;
            // Left & right side borders of body.
            let left_q = fill(rect_bounds(bl, bt, bl + t, bb), style.stroke);
            let right_q = fill(rect_bounds(br - t, bt, br, bb), style.stroke);
            scope.gpui(|| {
                window.paint_quad(left_q);
                window.paint_quad(right_q);
            });
            // Top edge (anchor side): cap at (cx_mid, bt) pointing UP (Orient::ROT_90).
            match anchor_cap {
                CapStyle::Point => {
                    emit_sprite(
                        masks.cap_point_fill(cx_mid, bt, h, Orient::ROT_90, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_point_stroke(cx_mid, bt, h, Orient::ROT_90, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                    let shoulder_l = fill(
                        rect_bounds(bl, bt, cx_mid - half_h + t, bt + t),
                        style.stroke,
                    );
                    let shoulder_r = fill(
                        rect_bounds(cx_mid + half_h - t, bt, br, bt + t),
                        style.stroke,
                    );
                    scope.gpui(|| {
                        window.paint_quad(shoulder_l);
                        window.paint_quad(shoulder_r);
                    });
                }
                CapStyle::Flat | CapStyle::Notch => {
                    let top_q = fill(rect_bounds(bl, bt, br, bt + t), style.stroke);
                    scope.gpui(|| window.paint_quad(top_q));
                }
            }
            // Bottom edge (far side): cap at (cx_mid, bb) pointing DOWN (Orient::ROT_270 / ROT_90).
            match far_cap {
                CapStyle::Point => {
                    emit_sprite(
                        masks.cap_point_fill(cx_mid, bb, h, Orient::ROT_270, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_point_stroke(cx_mid, bb, h, Orient::ROT_270, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                    let shoulder_l = fill(
                        rect_bounds(bl, bb - t, cx_mid - half_h + t, bb),
                        style.stroke,
                    );
                    let shoulder_r = fill(
                        rect_bounds(cx_mid + half_h - t, bb - t, br, bb),
                        style.stroke,
                    );
                    scope.gpui(|| {
                        window.paint_quad(shoulder_l);
                        window.paint_quad(shoulder_r);
                    });
                }
                CapStyle::Notch => {
                    emit_sprite(
                        masks.cap_notch_fill(cx_mid, bb, h, Orient::ROT_90, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_notch_stroke(cx_mid, bb, h, Orient::ROT_90, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                    let shoulder_l = fill(
                        rect_bounds(bl, bb - t, cx_mid - half_h + t, bb),
                        style.stroke,
                    );
                    let shoulder_r = fill(
                        rect_bounds(cx_mid + half_h - t, bb - t, br, bb),
                        style.stroke,
                    );
                    scope.gpui(|| {
                        window.paint_quad(shoulder_l);
                        window.paint_quad(shoulder_r);
                    });
                }
                CapStyle::Flat => {
                    let bot_q = fill(rect_bounds(bl, bb - t, br, bb), style.stroke);
                    scope.gpui(|| window.paint_quad(bot_q));
                }
            }
        }
        GlobalLabelDir::Up => {
            let cx_mid = layout.anchor.x;
            // Left & right side borders of body.
            let left_q = fill(rect_bounds(bl, bt, bl + t, bb), style.stroke);
            let right_q = fill(rect_bounds(br - t, bt, br, bb), style.stroke);
            scope.gpui(|| {
                window.paint_quad(left_q);
                window.paint_quad(right_q);
            });
            // Bottom edge (anchor side): cap at (cx_mid, bb) pointing DOWN (Orient::ROT_270).
            match anchor_cap {
                CapStyle::Point => {
                    emit_sprite(
                        masks.cap_point_fill(cx_mid, bb, h, Orient::ROT_270, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_point_stroke(cx_mid, bb, h, Orient::ROT_270, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                    let shoulder_l = fill(
                        rect_bounds(bl, bb - t, cx_mid - half_h + t, bb),
                        style.stroke,
                    );
                    let shoulder_r = fill(
                        rect_bounds(cx_mid + half_h - t, bb - t, br, bb),
                        style.stroke,
                    );
                    scope.gpui(|| {
                        window.paint_quad(shoulder_l);
                        window.paint_quad(shoulder_r);
                    });
                }
                CapStyle::Flat | CapStyle::Notch => {
                    let bot_q = fill(rect_bounds(bl, bb - t, br, bb), style.stroke);
                    scope.gpui(|| window.paint_quad(bot_q));
                }
            }
            // Top edge (far side): cap at (cx_mid, bt) pointing UP (Orient::ROT_90 / ROT_270).
            match far_cap {
                CapStyle::Point => {
                    emit_sprite(
                        masks.cap_point_fill(cx_mid, bt, h, Orient::ROT_90, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_point_stroke(cx_mid, bt, h, Orient::ROT_90, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                    let shoulder_l = fill(
                        rect_bounds(bl, bt, cx_mid - half_h + t, bt + t),
                        style.stroke,
                    );
                    let shoulder_r = fill(
                        rect_bounds(cx_mid + half_h - t, bt, br, bt + t),
                        style.stroke,
                    );
                    scope.gpui(|| {
                        window.paint_quad(shoulder_l);
                        window.paint_quad(shoulder_r);
                    });
                }
                CapStyle::Notch => {
                    emit_sprite(
                        masks.cap_notch_fill(cx_mid, bt, h, Orient::ROT_270, sf),
                        sf,
                        style.fill,
                        window,
                        cx,
                        scope,
                    );
                    emit_sprite(
                        masks.cap_notch_stroke(cx_mid, bt, h, Orient::ROT_270, sf),
                        sf,
                        style.stroke,
                        window,
                        cx,
                        scope,
                    );
                    let shoulder_l = fill(
                        rect_bounds(bl, bt, cx_mid - half_h + t, bt + t),
                        style.stroke,
                    );
                    let shoulder_r = fill(
                        rect_bounds(cx_mid + half_h - t, bt, br, bt + t),
                        style.stroke,
                    );
                    scope.gpui(|| {
                        window.paint_quad(shoulder_l);
                        window.paint_quad(shoulder_r);
                    });
                }
                CapStyle::Flat => {
                    let top_q = fill(rect_bounds(bl, bt, br, bt + t), style.stroke);
                    scope.gpui(|| window.paint_quad(top_q));
                }
            }
        }
    }

    // 3. Connection-point dot at anchor (subtle pin terminal cue, like KiCad).
    if style.draw_anchor_dot {
        let dot = (BASE_ANCHOR_DOT_PX * (h / BASE_FLAG_HEIGHT_PX)).max(2.0);
        let half = dot * 0.5;
        let dot_q = fill(
            rect_bounds(
                layout.anchor.x - half,
                layout.anchor.y - half,
                layout.anchor.x + half,
                layout.anchor.y + half,
            ),
            style.stroke,
        );
        scope.gpui(|| window.paint_quad(dot_q));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, size};

    #[test]
    fn layout_covers_all_five_shapes_and_four_orientations() {
        let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let camera = Camera::new(Pt::ZERO, 1.0, viewport);
        let orientations = [
            (Orient::IDENTITY, GlobalLabelDir::Right),
            (Orient::ROT_90, GlobalLabelDir::Down),
            (Orient::ROT_180, GlobalLabelDir::Left),
            (Orient::ROT_270, GlobalLabelDir::Up),
        ];
        let text_w = 64.0;
        let ascent = 10.5;
        let descent = 3.0;

        for shape in GlobalLabelShape::ALL {
            for (orient, expected_dir) in orientations {
                let layout = GlobalLabelLayout::compute(
                    Pt::ZERO,
                    (text_w, ascent, descent),
                    shape,
                    orient,
                    GlobalLabelScale::DEFAULT,
                    &camera,
                );
                assert_eq!(layout.dir, expected_dir);
                assert_eq!(layout.shape, shape);
                assert!(layout.intersects_viewport(viewport));

                let (bl, bt, br, bb) = layout.body;
                let (ol, ot, or, ob) = layout.outer;
                assert!(ol <= bl && br <= or && ot <= bt && bb <= ob);
                assert!(
                    br - bl >= text_w,
                    "shape={shape:?} dir={expected_dir:?}: body width {} < text_w {}",
                    br - bl,
                    text_w
                );
                assert!(
                    bb - bt >= BASE_FLAG_HEIGHT_PX - 0.01,
                    "shape={shape:?} dir={expected_dir:?}: body height {} < {}",
                    bb - bt,
                    BASE_FLAG_HEIGHT_PX
                );

                // Text origin sits inside body rectangle.
                let (tx, ty) = layout.text_origin;
                assert!(tx >= bl && tx + text_w <= br + 0.01);
                assert!(ty - ascent >= bt && ty + descent <= bb + 0.01);

                // Flag extends away from anchor in the expected cardinal direction.
                match expected_dir {
                    GlobalLabelDir::Right => {
                        assert!((ol - layout.anchor.x).abs() < 0.01);
                        assert!(or > layout.anchor.x + text_w);
                    }
                    GlobalLabelDir::Left => {
                        assert!((or - layout.anchor.x).abs() < 0.01);
                        assert!(ol < layout.anchor.x - text_w);
                    }
                    GlobalLabelDir::Down => {
                        assert!((ot - layout.anchor.y).abs() < 0.01);
                        assert!(ob >= layout.anchor.y + BASE_FLAG_HEIGHT_PX - 0.01);
                    }
                    GlobalLabelDir::Up => {
                        assert!((ob - layout.anchor.y).abs() < 0.01);
                        assert!(ot <= layout.anchor.y - BASE_FLAG_HEIGHT_PX + 0.01);
                    }
                }

                // Center is inside hit box; far-away point is outside.
                let c = layout.center();
                assert!(layout.contains_screen_point(c, 0.0));
                assert!(!layout.contains_screen_point(point(c.x + 500.0, c.y + 500.0), 2.0));
            }
        }
    }

    #[test]
    fn layout_scales_proportionally_across_presets() {
        let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(600.0)));
        let camera = Camera::new(Pt::ZERO, 1.0, viewport);
        let base = GlobalLabelLayout::compute(
            Pt::ZERO,
            (64.0, 10.5, 3.0),
            GlobalLabelShape::Bidirectional,
            Orient::IDENTITY,
            GlobalLabelScale::DEFAULT,
            &camera,
        );
        for scale in GlobalLabelScale::PRESETS {
            let f = scale.factor();
            let scaled = GlobalLabelLayout::compute(
                Pt::ZERO,
                (64.0 * f, 10.5 * f, 3.0 * f),
                GlobalLabelShape::Bidirectional,
                Orient::IDENTITY,
                scale,
                &camera,
            );
            assert!(
                (scaled.flag_h - base.flag_h * f).abs() < 1e-6,
                "scale={scale:?}: flag_h {} vs expected {}",
                scaled.flag_h,
                base.flag_h * f
            );
            let base_w = base.outer.2 - base.outer.0;
            let scaled_w = scaled.outer.2 - scaled.outer.0;
            assert!(
                (scaled_w - base_w * f).abs() < 1e-6,
                "scale={scale:?}: outer_w {scaled_w} vs expected {}",
                base_w * f
            );
            // Anchor remains fixed regardless of scale.
            assert!((scaled.outer.0 - base.anchor.x).abs() < 1e-6);
        }
    }
}
