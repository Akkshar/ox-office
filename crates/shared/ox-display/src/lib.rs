//! Display lists, glyph rasterisation and atlas packing, plus CPU and PDF backends.
//!
//! M0: a glyph rasteriser and cache (skrifa outlines filled by tiny-skia) and a CPU [`Canvas`]
//! that blends glyph coverage and fills rects into a `0RGB` u32 framebuffer. The serialisable
//! display list and PDF backend come in M1.

use std::collections::HashMap;

use ox_fonts::FontFace;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{GlyphId, MetadataProvider};
use tiny_skia::{FillRule, Mask, PathBuilder, Transform};

/// Horizontal subpixel positions per pixel. Glyphs are rasterised at x offsets of 0, ¼, ½ and ¾.
pub const SUBPIXEL_BINS: u8 = 4;

/// A rasterised glyph: an 8-bit coverage mask positioned relative to the pen origin on the
/// baseline (y grows down).
#[derive(Debug, Default)]
pub struct GlyphRaster {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub coverage: Vec<u8>,
}

/// Rasterises and caches glyphs of one face. Keyed by glyph, pixel size and subpixel bin.
pub struct GlyphCache {
    face: FontFace,
    map: HashMap<(u32, u32, u8), GlyphRaster>,
}

impl GlyphCache {
    pub fn new(face: FontFace) -> Self {
        GlyphCache {
            face,
            map: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&mut self, glyph: u32, size_px: f32, bin: u8) -> &GlyphRaster {
        let face = &self.face;
        self.map
            .entry((glyph, size_px.to_bits(), bin))
            .or_insert_with(|| rasterize(face, glyph, size_px, bin))
    }
}

/// Builds a tiny-skia path from skrifa's y-up outline, flipping to y-down.
struct PathPen(PathBuilder);

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, -y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, -y);
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.0.quad_to(cx0, -cy0, x, -y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.0.cubic_to(cx0, -cy0, cx1, -cy1, x, -y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

fn rasterize(face: &FontFace, glyph: u32, size_px: f32, bin: u8) -> GlyphRaster {
    let font = face.skrifa();
    let Some(outline) = font.outline_glyphs().get(GlyphId::new(glyph)) else {
        return GlyphRaster::default();
    };
    let mut pen = PathPen(PathBuilder::new());
    let settings = DrawSettings::unhinted(Size::new(size_px), LocationRef::default());
    if outline.draw(settings, &mut pen).is_err() {
        return GlyphRaster::default();
    }
    let Some(path) = pen.0.finish() else {
        return GlyphRaster::default(); // e.g. space
    };
    let offset = f32::from(bin) / f32::from(SUBPIXEL_BINS);
    let b = path.bounds();
    let (x0, y0) = (
        (b.left() + offset).floor() as i32 - 1,
        b.top().floor() as i32 - 1,
    );
    let (x1, y1) = (
        (b.right() + offset).ceil() as i32 + 1,
        b.bottom().ceil() as i32 + 1,
    );
    let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let Some(mut mask) = Mask::new(w, h) else {
        return GlyphRaster::default();
    };
    let transform = Transform::from_translate(offset - x0 as f32, -y0 as f32);
    mask.fill_path(&path, FillRule::Winding, true, transform);
    GlyphRaster {
        left: x0,
        top: y0,
        width: w,
        height: h,
        coverage: mask.take(),
    }
}

/// A CPU framebuffer of `0x00RRGGBB` pixels.
pub struct Canvas<'a> {
    pub pixels: &'a mut [u32],
    pub width: u32,
    pub height: u32,
}

impl Canvas<'_> {
    pub fn clear(&mut self, color: u32) {
        self.pixels.fill(color);
    }

    /// Fills a rect given in device pixels; it is clipped to the canvas.
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        let x0 = x.round().clamp(0.0, self.width as f32) as usize;
        let x1 = (x + w).round().clamp(0.0, self.width as f32) as usize;
        let y0 = y.round().clamp(0.0, self.height as f32) as usize;
        let y1 = (y + h).round().clamp(0.0, self.height as f32) as usize;
        if x0 >= x1 {
            return;
        }
        let stride = self.width as usize;
        for row in y0..y1 {
            self.pixels[row * stride + x0..row * stride + x1].fill(color);
        }
    }

    /// Blends a glyph's coverage in `color` with its pen origin at integer pixel (x, y).
    pub fn draw_glyph(&mut self, g: &GlyphRaster, x: i32, y: i32, color: u32) {
        let (gx, gy) = (x + g.left, y + g.top);
        let (cw, ch) = (self.width as i32, self.height as i32);
        let col0 = (-gx).max(0);
        let col1 = (cw - gx).min(g.width as i32);
        let row0 = (-gy).max(0);
        let row1 = (ch - gy).min(g.height as i32);
        if col0 >= col1 || row0 >= row1 {
            return;
        }
        let stride = self.width as usize;
        for row in row0..row1 {
            let src = &g.coverage[(row as usize) * g.width as usize..][..g.width as usize];
            let dst_row = (gy + row) as usize * stride;
            for col in col0..col1 {
                let a = u32::from(src[col as usize]);
                if a == 0 {
                    continue;
                }
                let d = &mut self.pixels[dst_row + (gx + col) as usize];
                *d = if a == 255 { color } else { blend(*d, color, a) };
            }
        }
    }
}

#[inline]
fn blend(dst: u32, src: u32, a: u32) -> u32 {
    let inv = 255 - a;
    let ch = |shift: u32| {
        ((((dst >> shift) & 0xff) * inv + ((src >> shift) & 0xff) * a + 127) / 255) << shift
    };
    ch(16) | ch(8) | ch(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_endpoints() {
        assert_eq!(blend(0xffffff, 0x000000, 0), 0xffffff);
        assert_eq!(blend(0xffffff, 0x000000, 255), 0x000000);
        assert_eq!(blend(0xffffff, 0x000000, 128), 0x7f7f7f);
    }

    #[test]
    fn rasterizes_a_visible_glyph() {
        let Ok(face) = FontFace::system("calibri.ttf") else {
            return;
        };
        let gid = face.skrifa().charmap().map('H').unwrap().to_u32();
        let mut cache = GlyphCache::new(face);
        let g = cache.get(gid, 20.0, 0);
        assert!(g.width > 5 && g.height > 10);
        assert!(g.top < 0, "glyph sits above the baseline");
        assert!(g.coverage.contains(&255));
    }
}
