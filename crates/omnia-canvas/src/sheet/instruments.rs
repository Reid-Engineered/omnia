//! SD10 sheet furniture and instrument leads.

use gpui::{App, Bounds, Hsla, PaintQuad, Pixels, Window, fill, point, px, quad};
use omnia_doc::{Doc, ItemId, Part, PartId, Pt, Rect};
use omnia_symbols::{SymbolClass, SymbolDef};
use omnia_theme::Theme;

use super::{Mark, SheetPaintScope, gpui_color, is_hidden, lod, paint_mark, symbols::Masks, wires};
use crate::camera::Camera;

pub(super) struct Frame<'a> {
    pub doc: &'a Doc,
    pub parts: &'a [ItemId],
    pub hidden: &'a [ItemId],
    pub camera: &'a Camera,
    pub theme: &'a Theme,
    pub masks: &'a Masks,
}

pub(super) fn rounded(bounds: Bounds<Pixels>, radius: Pixels, color: Hsla) -> PaintQuad {
    quad(bounds, radius, color, px(0.0), color, Default::default())
}

pub(super) fn paint(
    frame: &Frame<'_>,
    query: &mut Vec<ItemId>,
    window: &mut Window,
    cx: &App,
    scope: &impl SheetPaintScope,
) {
    let sf = window.scale_factor();
    let Some(diameter) = lod::junction_diameter(frame.camera) else {
        return;
    };
    for &item in frame.parts {
        let ItemId::Part(id) = item else { continue };
        let Some(part) = frame.doc.part(id) else {
            continue;
        };
        let Some(def) = frame.masks.symbol_def(part.symbol) else {
            continue;
        };
        if def.class != SymbolClass::Instrument {
            continue;
        }
        if let Some(pins) = frame.doc.pins(id) {
            for (&pin, color) in pins.iter().zip([frame.theme.probe_a, frame.theme.probe_b]) {
                let ink = gpui_color(color);
                let tap = trace_lead(frame, id, pin, query, |segment| {
                    let bounds = segment.bounds(frame.camera, sf, wires::width(frame.camera, sf));
                    scope.gpui(|| window.paint_quad(fill(bounds, ink)));
                });
                if let Some(tap) = tap {
                    let p = frame.camera.world_to_screen(tap);
                    let dot = frame.masks.dot(p.x, p.y, diameter, sf);
                    paint_mark(window, cx, Mark::Sprite(dot), sf, ink, scope);
                }
            }
        }
        let bounds = body_bounds(part, def, frame.camera);
        let radius = px((6.0 * frame.camera.zoom()) as f32);
        let body = gpui_color(frame.theme.stage_instrument_body);
        scope.gpui(|| window.paint_quad(rounded(bounds, radius, body)));
        if let Some(shape) = frame.masks.symbol(part, frame.camera, sf) {
            let ink = gpui_color(frame.theme.stage_ink);
            paint_mark(window, cx, Mark::Sprite(shape), sf, ink, scope);
        }
    }
}

pub(super) fn body_bounds(part: &Part, def: &SymbolDef, camera: &Camera) -> Bounds<Pixels> {
    let side = f64::from(def.bounds.max.x - def.bounds.min.x);
    let local = |x: f64, y: f64| Pt {
        x: def.bounds.min.x + (x * side / 150.0).round() as i32,
        y: def.bounds.min.y + (y * side / 150.0).round() as i32,
    };
    let a = part.orient.apply(local(25.0, 58.0));
    let b = part.orient.apply(local(125.0, 99.0));
    let screen = |x, y| {
        let p = camera.world_to_screen(Pt {
            x: part.at.x + x,
            y: part.at.y + y,
        });
        point(px(p.x as f32), px(p.y as f32))
    };
    Bounds::from_corners(
        screen(a.x.min(b.x), a.y.min(b.y)),
        screen(a.x.max(b.x), a.y.max(b.y)),
    )
}

/// Follow a lead through degree-two wire bends and stop at the first circuit tap.
fn trace_lead(
    frame: &Frame<'_>,
    owner: PartId,
    start: Pt,
    query: &mut Vec<ItemId>,
    mut emit: impl FnMut(wires::Segment),
) -> Option<Pt> {
    let mut at = start;
    let mut previous = None;
    loop {
        frame.doc.query(Rect { min: at, max: at }, query);
        let mut next = None;
        for &item in query.iter().filter(|&&item| !is_hidden(frame.hidden, item)) {
            match item {
                ItemId::Wire(id) if Some(id) != previous => {
                    let Some(wire) = frame.doc.wire(id) else {
                        continue;
                    };
                    let end = if wire.a == at {
                        wire.b
                    } else if wire.b == at {
                        wire.a
                    } else {
                        return (at != start).then_some(at);
                    };
                    if next.replace((id, *wire, end)).is_some() {
                        return (at != start).then_some(at);
                    }
                }
                ItemId::Part(id)
                    if id != owner && frame.doc.pins(id).is_some_and(|p| p.contains(&at)) =>
                {
                    return (at != start).then_some(at);
                }
                ItemId::Part(id)
                    if id == owner
                        && at != start
                        && frame.doc.pins(id).is_some_and(|p| p.contains(&at)) =>
                {
                    return Some(at);
                }
                _ => {}
            }
        }
        let (id, wire, end) = next?;
        emit(wires::Segment::from(wire));
        if end == start {
            return None;
        }
        previous = Some(id);
        at = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::replace_alloc_counter;

    #[test]
    fn b10_warm_instrument_leads_and_body_allocate_nothing() {
        let doc = Doc::load(
            include_bytes!("../../../../tests/golden/sim/wien-instruments.ron").as_slice(),
        )
        .unwrap();
        let (id, part) = doc
            .parts()
            .find(|(_, part)| &*part.designator == "XSC1")
            .unwrap();
        let camera = Camera::new(Pt::ZERO, 1.0, Bounds::default());
        let masks = Masks::new();
        let def = masks.symbol_def(part.symbol).unwrap();
        let items = [ItemId::Part(id)];
        let frame = Frame {
            doc: &doc,
            parts: &items,
            hidden: &[],
            camera: &camera,
            theme: &omnia_theme::GRAPHITE,
            masks: &masks,
        };
        let mut query = Vec::new();
        let mut geometry = || {
            let mut segments = 0;
            let taps = doc
                .pins(id)
                .unwrap()
                .first_chunk::<2>()
                .unwrap()
                .map(|pin| trace_lead(&frame, id, pin, &mut query, |_| segments += 1));
            (taps, segments, body_bounds(part, def, &camera))
        };
        let expected = geometry();
        assert_eq!(
            expected.0,
            [
                Some(Pt {
                    x: 73_660_000,
                    y: 24_130_000
                }),
                Some(Pt {
                    x: 39_370_000,
                    y: 15_240_000
                })
            ]
        );
        assert_eq!(expected.1, 6);
        let previous = replace_alloc_counter(Some(0));
        let actual = geometry();
        let counted = replace_alloc_counter(previous);
        assert_eq!(actual, expected);
        assert_eq!(counted, Some(0));
    }
}
