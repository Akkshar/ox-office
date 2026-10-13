//! Display lists, glyph rasterisation, and the CPU and PDF backends.
//!
//! Layout produces a [`DisplayPage`] per page in points. The CPU backend ([`Canvas`]) and the PDF
//! backend ([`pdf::export`]) both consume it, so on-screen and exported output match.

use std::collections::HashMap;
use std::ops::Range;

use ox_fonts::{FaceId, FontDb};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{GlyphId, MetadataProvider};
use tiny_skia::{FillRule, Mask, PathBuilder, Transform};

pub mod pdf;

// ---------------------------------------------------------------- display list

/// A glyph positioned relative to its run's origin, in points (y grows down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PosGlyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone)]
pub struct GlyphRun {
    pub face: FaceId,
    pub size: f32,
    pub color: u32,
    pub x: f32,
    pub baseline: f32,
    pub glyphs: Vec<PosGlyph>,
    /// The source text of the run, and each glyph's byte range in it (for PDF text extraction).
    pub text: String,
    pub ranges: Vec<Range<usize>>,
}

#[derive(Debug, Clone)]
pub enum Item {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: u32,
    },
    Glyphs(GlyphRun),
    /// A picture identified by `key` (the document's relationship id).
    Image {
        key: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
}

#[derive(Debug, Clone, Default)]
pub struct DisplayPage {
    pub width: f32,
    pub height: f32,
    pub items: Vec<Item>,
}

// ---------------------------------------------------------------- glyph rasterisation

/// Horizontal subpixel positions per pixel. Glyphs are rasterised at x offsets of 0, ¼, ½ and ¾.
pub const SUBPIXEL_BINS: u8 = 4;
const MAX_CACHED_GLYPHS: usize = 50_000;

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

/// Rasterises and caches glyphs, keyed by face, glyph, pixel size and subpixel bin.
#[derive(Default)]
pub struct GlyphCache {
    map: HashMap<(FaceId, u32, u32, u8), GlyphRaster>,
}

impl GlyphCache {
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(
        &mut self,
        db: &FontDb,
        face: FaceId,
        glyph: u32,
        size_px: f32,
        bin: u8,
    ) -> &GlyphRaster {
        if self.map.len() > MAX_CACHED_GLYPHS {
            self.map.clear();
        }
        self.map
            .entry((face, glyph, size_px.to_bits(), bin))
            .or_insert_with(|| rasterize(db.face(face), glyph, size_px, bin))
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

fn rasterize(face: &ox_fonts::FontFace, glyph: u32, size_px: f32, bin: u8) -> GlyphRaster {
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
    if w > 4096 || h > 4096 {
        return GlyphRaster::default();
    }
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

// ---------------------------------------------------------------- CPU backend

/// A decoded image as `0x00RRGGBB` pixels plus 8-bit alpha.
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
    pub alpha: Vec<u8>,
}

/// Supplies images scaled to a device-pixel size (the app caches decoded and scaled bitmaps).
pub trait ImageProvider {
    fn bitmap(&mut self, key: &str, width: u32, height: u32) -> Option<&Bitmap>;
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

    fn clip(&self, x: f32, y: f32, w: f32, h: f32) -> (usize, usize, usize, usize) {
        let x0 = x.round().clamp(0.0, self.width as f32) as usize;
        let x1 = (x + w).round().clamp(0.0, self.width as f32) as usize;
        let y0 = y.round().clamp(0.0, self.height as f32) as usize;
        let y1 = (y + h).round().clamp(0.0, self.height as f32) as usize;
        (x0, x1, y0, y1)
    }

    /// Fills a rect given in device pixels; it is clipped to the canvas.
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        let (x0, x1, y0, y1) = self.clip(x, y, w, h);
        if x0 >= x1 {
            return;
        }
        let stride = self.width as usize;
        for row in y0..y1 {
            self.pixels[row * stride + x0..row * stride + x1].fill(color);
        }
    }

    /// Blends a translucent rect (e.g. a selection highlight).
    pub fn blend_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32, alpha: u8) {
        let (x0, x1, y0, y1) = self.clip(x, y, w, h);
        if x0 >= x1 {
            return;
        }
        let stride = self.width as usize;
        for row in y0..y1 {
            for p in &mut self.pixels[row * stride + x0..row * stride + x1] {
                *p = blend(*p, color, u32::from(alpha));
            }
        }
    }

    pub fn outline(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        self.fill_rect(x, y, w, 1.0, color);
        self.fill_rect(x, y + h - 1.0, w, 1.0, color);
        self.fill_rect(x, y, 1.0, h, color);
        self.fill_rect(x + w - 1.0, y, 1.0, h, color);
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

    /// Draws a bitmap with its top-left at (x, y) device pixels.
    pub fn draw_bitmap(&mut self, b: &Bitmap, x: i32, y: i32) {
        let (cw, ch) = (self.width as i32, self.height as i32);
        let col0 = (-x).max(0);
        let col1 = (cw - x).min(b.width as i32);
        let row0 = (-y).max(0);
        let row1 = (ch - y).min(b.height as i32);
        if col0 >= col1 || row0 >= row1 {
            return;
        }
        let stride = self.width as usize;
        for row in row0..row1 {
            for col in col0..col1 {
                let i = row as usize * b.width as usize + col as usize;
                let a = u32::from(b.alpha[i]);
                if a == 0 {
                    continue;
                }
                let d = &mut self.pixels[(y + row) as usize * stride + (x + col) as usize];
                *d = if a == 255 {
                    b.pixels[i]
                } else {
                    blend(*d, b.pixels[i], a)
                };
            }
        }
    }

    /// Draws a display page whose top-left corner is at (`ox`, `oy`) device pixels, at `scale`
    /// device pixels per point.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_page(
        &mut self,
        page: &DisplayPage,
        ox: f32,
        oy: f32,
        scale: f32,
        db: &FontDb,
        glyphs: &mut GlyphCache,
        images: &mut dyn ImageProvider,
    ) {
        for item in &page.items {
            match item {
                Item::Rect { x, y, w, h, color } => {
                    // Keep hairlines (borders, underlines) at least one pixel thick.
                    let (pw, ph) = ((w * scale).max(1.0), (h * scale).max(1.0));
                    self.fill_rect(ox + x * scale, oy + y * scale, pw, ph, *color);
                }
                Item::Glyphs(run) => {
                    let size_px = run.size * scale;
                    let baseline = oy + run.baseline * scale;
                    if baseline + size_px < 0.0 || baseline - 2.0 * size_px > self.height as f32 {
                        continue;
                    }
                    for g in &run.glyphs {
                        let gx = ox + (run.x + g.x) * scale;
                        let ix = gx.floor();
                        let bin =
                            (((gx - ix) * f32::from(SUBPIXEL_BINS)) as u8).min(SUBPIXEL_BINS - 1);
                        let gy = (baseline + g.y * scale).round() as i32;
                        let raster = glyphs.get(db, run.face, g.id, size_px, bin);
                        self.draw_glyph(raster, ix as i32, gy, run.color);
                    }
                }
                Item::Image { key, x, y, w, h } => {
                    let (pw, ph) = (
                        (w * scale).round().max(1.0) as u32,
                        (h * scale).round().max(1.0) as u32,
                    );
                    let (px, py) = (
                        (ox + x * scale).round() as i32,
                        (oy + y * scale).round() as i32,
                    );
                    if py > self.height as i32 || py + ph as i32 <= 0 {
                        continue;
                    }
                    match images.bitmap(key, pw, ph) {
                        Some(b) => self.draw_bitmap(b, px, py),
                        None => {
                            self.fill_rect(px as f32, py as f32, pw as f32, ph as f32, 0xf0f0f0);
                            self.outline(px as f32, py as f32, pw as f32, ph as f32, 0xa0a0a0);
                        }
                    }
                }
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
        let mut db = FontDb::system();
        if !db.has_family("calibri") {
            return;
        }
        let face = db.resolve(
            "Calibri",
            ox_fonts::FaceKey {
                bold: false,
                italic: false,
            },
        );
        let gid = db.face(face).skrifa().charmap().map('H').unwrap().to_u32();
        let mut cache = GlyphCache::default();
        let g = cache.get(&db, face, gid, 20.0, 0);
        assert!(g.width > 5 && g.height > 10);
        assert!(g.top < 0, "glyph sits above the baseline");
        assert!(g.coverage.contains(&255));
    }

    #[test]
    fn exports_a_pdf_with_text_rect_and_image() {
        let mut db = FontDb::system();
        if !db.has_family("calibri") {
            return;
        }
        let face = db.resolve(
            "Calibri",
            ox_fonts::FaceKey {
                bold: false,
                italic: false,
            },
        );
        let gid = db.face(face).skrifa().charmap().map('A').unwrap().to_u32();
        let page = DisplayPage {
            width: 200.0,
            height: 100.0,
            items: vec![
                Item::Rect {
                    x: 10.0,
                    y: 10.0,
                    w: 50.0,
                    h: 1.0,
                    color: 0xff0000,
                },
                Item::Glyphs(GlyphRun {
                    face,
                    size: 12.0,
                    color: 0,
                    x: 10.0,
                    baseline: 40.0,
                    glyphs: vec![
                        PosGlyph {
                            id: gid,
                            x: 0.0,
                            y: 0.0,
                        },
                        PosGlyph {
                            id: gid,
                            x: 8.0,
                            y: 0.0,
                        },
                    ],
                    text: "AA".into(),
                    ranges: vec![0..1, 1..2],
                }),
                Item::Image {
                    key: "missing".into(),
                    x: 0.0,
                    y: 0.0,
                    w: 10.0,
                    h: 10.0,
                },
            ],
        };
        let pdf = pdf::export([page], &db, &mut |_| None).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
    }
}
