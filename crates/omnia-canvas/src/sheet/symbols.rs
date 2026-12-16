//! D4/G4/K11: one alpha-mask sprite per symbol, with placement in a device-space matrix.

use std::sync::{Arc, OnceLock};

use crate::{camera::Camera, snap_px::device_rect};
use gpui::{Bounds, Pixels, SharedString, TransformationMatrix};
use omnia_doc::{Orient, Part, Pt, SymbolId};
use omnia_symbols::{SymbolDef, SymbolLibrary};

pub(super) const SYMBOL_STROKE_NM: f64 = 254_000.0;
// Bound the atlas raster at high zoom. The instance matrix maps it to its true size.
const MAX_BUCKET: u32 = 40; // 2^(40/4) = 1024 device pixels (2048 mask texels).
const DOT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><circle cx="4" cy="4" r="4"/></svg>"#;
// WK11: right-bulging bridge centered on the crossing. The centerline leaves and rejoins
// the vertical wire with vertical tangents so there is no notch at either join; stroke
// thickness is 6.4/32 = 1/5 of the radius, matching K5's 254,000 nm wire stroke at
// HOP_RADIUS_NM = 1,270,000 nm. Outer radius fills the 64-unit box on the right.
const HOP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><path d="M32 0C32 20 60.8 18 60.8 32C60.8 46 32 44 32 64" fill="none" stroke="currentColor" stroke-width="6.4" stroke-linecap="butt" stroke-linejoin="round"/></svg>"#;

#[derive(Debug)]
pub(crate) struct Mask {
    pub(crate) key: SharedString,
    pub(crate) svg: Vec<u8>,
    side: u32,
}

#[derive(Debug)]
pub(crate) struct Masks {
    library: std::sync::Arc<SymbolLibrary>,
    symbols: Vec<Mask>,
    dot: Mask,
    hops: Vec<Mask>,
    /// WK11: highlight hops, `[stroke multiple - 2][bucket]`, for strokes 2x..=`MAX_HOP_STROKE`x.
    hop_strokes: Vec<Vec<Mask>>,
}

/// WK11: the widest highlight hop stroke, as a multiple of the wire stroke.
const MAX_HOP_STROKE: u32 = 8;

/// A highlight hop: the same centreline as `HOP`, stroked `multiple` times thicker, in a box
/// padded by a quarter on every side so the thick stroke is never clipped. The centre stays at
/// (32, 32), so the shape's logical side is 96/64 of the hop diameter.
fn hop_stroked_svg(multiple: u32) -> Vec<u8> {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-16 -16 96 96"><path d="M32 0C32 20 60.8 18 60.8 32C60.8 46 32 44 32 64" fill="none" stroke="currentColor" stroke-width="{}" stroke-linecap="butt" stroke-linejoin="round"/></svg>"#,
        6.4 * f64::from(multiple)
    )
    .into_bytes()
}

impl Masks {
    /// Returns the process-wide immutable symbol mask table (`UB10`, `B10`).
    ///
    /// Mask SVGs depend only on the static [`SymbolLibrary::builtin`] definitions, so the table is
    /// bounded by the built-in library and intentionally retained for the lifetime of the process
    /// rather than regenerated on each document open.
    pub(crate) fn shared() -> Arc<Self> {
        static SHARED: OnceLock<Arc<Masks>> = OnceLock::new();
        Arc::clone(SHARED.get_or_init(|| Arc::new(Self::new())))
    }

    pub(crate) fn new() -> Self {
        let library = SymbolLibrary::builtin();
        let symbols = library
            .iter()
            .flat_map(|def| {
                (0..=MAX_BUCKET).map(move |bucket| {
                    let side = (2f64.powf(f64::from(bucket) / 4.0).floor() as u32).max(1);
                    let art = def.art;
                    let stroke = (SYMBOL_STROKE_NM / world_side(def)).max(1.0 / f64::from(side));
                    let mut svg = Vec::new();
                    art.write_svg((stroke * f64::from(art.view_box_size)) as f32, &mut svg);
                    Mask {
                        key: format!("omnia-sheet-symbol-{}-{bucket}", def.id.raw()).into(),
                        svg,
                        side,
                    }
                })
            })
            .collect();
        let hops = (0..=MAX_BUCKET)
            .map(|bucket| {
                let side = (2f64.powf(f64::from(bucket) / 4.0).floor() as u32).max(1);
                Mask {
                    key: format!("omnia-sheet-hop-{bucket}").into(),
                    svg: HOP.to_vec(),
                    side,
                }
            })
            .collect();
        let hop_strokes = (2..=MAX_HOP_STROKE)
            .map(|multiple| {
                let svg = hop_stroked_svg(multiple);
                (0..=MAX_BUCKET)
                    .map(|bucket| {
                        let side = (2f64.powf(f64::from(bucket) / 4.0).floor() as u32).max(1);
                        Mask {
                            key: format!("omnia-sheet-hop-x{multiple}-{bucket}").into(),
                            svg: svg.clone(),
                            side,
                        }
                    })
                    .collect()
            })
            .collect();
        Self {
            library,
            symbols,
            dot: Mask {
                key: "omnia-sheet-junction".into(),
                svg: DOT.to_vec(),
                side: 16,
            },
            hops,
            hop_strokes,
        }
    }

    pub(crate) fn symbol_def(&self, symbol: SymbolId) -> Option<&SymbolDef> {
        (symbol.index() < self.library.len()).then(|| self.library.get(symbol))
    }

    pub(crate) fn symbol_at(
        &self,
        symbol: SymbolId,
        at: Pt,
        orient: Orient,
        camera: &Camera,
        sf: f32,
    ) -> Option<Shape<'_>> {
        let def = self.symbol_def(symbol)?;
        let side = world_side(def) * camera.scale();
        let mid = Pt {
            x: def.bounds.min.x.midpoint(def.bounds.max.x),
            y: def.bounds.min.y.midpoint(def.bounds.max.y),
        };
        let offset = orient.apply(mid);
        let anchor = camera.world_to_screen(at);
        let x = (anchor.x + f64::from(offset.x) * camera.scale()) * f64::from(sf);
        let y = (anchor.y + f64::from(offset.y) * camera.scale()) * f64::from(sf);
        let device_side = side * f64::from(sf);
        let bucket = ((device_side.log2() * 4.0).floor() as u32).min(MAX_BUCKET);
        let mask = &self.symbols[symbol.index() * (MAX_BUCKET + 1) as usize + bucket as usize];
        Some(Shape {
            x,
            y,
            logical_side: side,
            orient,
            mask,
        })
    }

    pub(super) fn symbol(&self, part: &Part, camera: &Camera, sf: f32) -> Option<Shape<'_>> {
        self.symbol_at(part.symbol, part.at, part.orient, camera, sf)
    }

    pub(crate) fn dot(&self, x: f64, y: f64, diameter: f64, sf: f32) -> Shape<'_> {
        Shape {
            x: x * f64::from(sf),
            y: y * f64::from(sf),
            logical_side: diameter,
            orient: Orient::IDENTITY,
            mask: &self.dot,
        }
    }

    /// WK11: a highlight hop whose arc is about `stroke_ratio` times the wire stroke, so a
    /// highlighted bridge matches the width of the highlighted straight pieces around it.
    pub(crate) fn hop_stroked(
        &self,
        x: f64,
        y: f64,
        diameter: f64,
        sf: f32,
        stroke_ratio: f64,
    ) -> Shape<'_> {
        let multiple = stroke_ratio.round().clamp(1.0, f64::from(MAX_HOP_STROKE)) as u32;
        if multiple <= 1 {
            return self.hop(x, y, diameter, sf);
        }
        let side = diameter * 96.0 / 64.0;
        let device_side = (side * f64::from(sf)).max(1.0);
        let bucket = ((device_side.log2() * 4.0).floor() as i32).clamp(0, MAX_BUCKET as i32) as u32;
        Shape {
            x: x * f64::from(sf),
            y: y * f64::from(sf),
            logical_side: side,
            orient: Orient::IDENTITY,
            mask: &self.hop_strokes[(multiple - 2) as usize][bucket as usize],
        }
    }

    /// WK11: right-bulging semicircular hop mask centered on a wire crossing.
    pub(crate) fn hop(&self, x: f64, y: f64, diameter: f64, sf: f32) -> Shape<'_> {
        let device_side = (diameter * f64::from(sf)).max(1.0);
        let bucket = ((device_side.log2() * 4.0).floor() as i32).clamp(0, MAX_BUCKET as i32) as u32;
        Shape {
            x: x * f64::from(sf),
            y: y * f64::from(sf),
            logical_side: diameter,
            orient: Orient::IDENTITY,
            mask: &self.hops[bucket as usize],
        }
    }
}

fn world_side(def: &SymbolDef) -> f64 {
    f64::from(def.bounds.max.x - def.bounds.min.x)
}

pub(crate) struct Shape<'a> {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) logical_side: f64,
    orient: Orient,
    pub(crate) mask: &'a Mask,
}

impl Shape<'_> {
    pub(crate) fn sprite(&self, sf: f32) -> (Bounds<Pixels>, TransformationMatrix) {
        let raster = self.mask.side;
        let half = f64::from(raster) / 2.0;
        let left = (self.x - half).round();
        let top = (self.y - half).round();
        let bounds = device_rect(left, top, raster, raster, sf);
        let ratio = (self.logical_side * f64::from(sf) / f64::from(raster)) as f32;
        let u = self.orient.apply(Pt { x: 1, y: 0 });
        let v = self.orient.apply(Pt { x: 0, y: 1 });
        let [[a, b], [c, d]] = [
            [u.x as f32 * ratio, v.x as f32 * ratio],
            [u.y as f32 * ratio, v.y as f32 * ratio],
        ];
        let (cx, cy) = ((left + half) as f32, (top + half) as f32);
        (
            bounds,
            TransformationMatrix {
                rotation_scale: [[a, b], [c, d]],
                translation: [
                    self.x as f32 - a * cx - b * cy,
                    self.y as f32 - c * cx - d * cy,
                ],
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_masks_match_fresh_masks_and_reuse_allocation() {
        let shared_a = Masks::shared();
        let shared_b = Masks::shared();
        assert!(Arc::ptr_eq(&shared_a, &shared_b));

        let fresh = Masks::new();
        assert_eq!(shared_a.symbols.len(), fresh.symbols.len());
        for (a, b) in shared_a.symbols.iter().zip(fresh.symbols.iter()) {
            assert_eq!(a.key, b.key);
            assert_eq!(a.svg, b.svg);
            assert_eq!(a.side, b.side);
        }
        assert_eq!(shared_a.dot.key, fresh.dot.key);
        assert_eq!(shared_a.dot.svg, fresh.dot.svg);
        assert_eq!(shared_a.dot.side, fresh.dot.side);
        assert_eq!(shared_a.hops.len(), fresh.hops.len());
        for (a, b) in shared_a.hops.iter().zip(fresh.hops.iter()) {
            assert_eq!(a.key, b.key);
            assert_eq!(a.svg, b.svg);
            assert_eq!(a.side, b.side);
        }
    }
}
