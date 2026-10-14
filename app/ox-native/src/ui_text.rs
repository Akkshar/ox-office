//! Text for the app's own chrome (status bar), drawn with the same glyph pipeline as documents.

use ox_display::{Canvas, GlyphCache, SUBPIXEL_BINS};
use ox_fonts::{FaceId, FaceKey, FontDb};
use ox_text::{ShapedGlyph, Shaper};

pub struct UiFont {
    face: FaceId,
    shaper: Shaper,
    upem: f32,
}

impl UiFont {
    pub fn new(fonts: &mut FontDb) -> Self {
        Self::styled(fonts, false, false)
    }

    pub fn styled(fonts: &mut FontDb, bold: bool, italic: bool) -> Self {
        let face = fonts.resolve("Segoe UI", FaceKey { bold, italic });
        let f = fonts.face(face);
        UiFont {
            face,
            shaper: Shaper::word_defaults(f),
            upem: f32::from(f.metrics.units_per_em),
        }
    }

    /// Width in pixels of `text` at `size_px`.
    pub fn measure(&self, text: &str, size_px: f32) -> f32 {
        let mut glyphs: Vec<ShapedGlyph> = Vec::new();
        self.shaper.session().shape(text, &mut glyphs);
        glyphs.iter().map(|g| g.advance as f32).sum::<f32>() * size_px / self.upem
    }

    /// Draws `text` with its baseline at (x, y) in device pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        canvas: &mut Canvas<'_>,
        fonts: &FontDb,
        cache: &mut GlyphCache,
        text: &str,
        x: f32,
        y: f32,
        size_px: f32,
        color: u32,
    ) {
        let mut glyphs: Vec<ShapedGlyph> = Vec::new();
        self.shaper.session().shape(text, &mut glyphs);
        let scale = size_px / self.upem;
        let mut pen = x;
        for g in &glyphs {
            let gx = pen + g.x_offset as f32 * scale;
            let ix = gx.floor();
            let bin = (((gx - ix) * f32::from(SUBPIXEL_BINS)) as u8).min(SUBPIXEL_BINS - 1);
            let raster = cache.get(fonts, self.face, g.id, size_px, bin);
            canvas.draw_glyph(raster, ix as i32, y.round() as i32, color);
            pen += g.advance as f32 * scale;
        }
    }
}
