//! An open document: layout state plus rendering of the visible pages.
//!
//! M0 spike formatting: every paragraph uses Calibri 11 with Word's default spacing (1.16
//! multiple, 8pt after) on A4. Real style resolution comes in M1.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use ox_display::{Canvas, GlyphCache, SUBPIXEL_BINS};
use ox_fonts::FontFace;
use ox_text::{ShapedGlyph, Shaper};
use rayon::prelude::*;
use wp_layout::{PageSetup, Pagination, ParaFormat, ParaLines, break_paragraph, paginate};
use wp_model::Document;

/// Paragraphs laid out before the first frame; the rest is laid out on a background thread.
pub const FIRST_CHUNK: usize = 64;
const GAP_PX: f32 = 16.0;
const PT_TO_DIP: f32 = 96.0 / 72.0;
const MAX_SHAPED_PARAS: usize = 4096;

pub const BG: u32 = 0xe7e7e7;
const PAGE: u32 = 0xffffff;
const SHADOW: u32 = 0xcccccc;
const TEXT: u32 = 0x1f1f1f;

/// What layout needs, shareable with the background thread.
#[derive(Clone)]
pub struct LayoutInput {
    pub doc: Arc<Document>,
    pub shaper: Arc<Shaper>,
    pub face: FontFace,
    pub fmt: ParaFormat,
    pub setup: PageSetup,
}

impl LayoutInput {
    /// Phase 1 (per-paragraph line breaking) for a range of paragraphs, in parallel.
    pub fn break_lines(&self, range: Range<usize>) -> Vec<ParaLines> {
        let scale = self.fmt.size_pt / f32::from(self.face.metrics.units_per_em);
        let width = self.setup.content_width();
        self.doc.body[range]
            .par_iter()
            .map_init(
                || (self.shaper.session(), Vec::new()),
                |(session, glyphs), para| {
                    glyphs.clear();
                    session.shape(&para.text, glyphs);
                    break_paragraph(&para.text, glyphs, scale, width)
                },
            )
            .collect()
    }
}

pub struct DocState {
    pub input: LayoutInput,
    paras: Vec<ParaLines>,
    pub pagination: Pagination,
    glyphs: GlyphCache,
    /// Shaped glyphs of recently drawn paragraphs. Never kept for the whole document.
    shaped: HashMap<u32, Vec<ShapedGlyph>>,
}

impl DocState {
    pub fn new(input: LayoutInput) -> Self {
        let first = input.break_lines(0..FIRST_CHUNK.min(input.doc.body.len()));
        let glyphs = GlyphCache::new(input.face.clone());
        let mut state = DocState {
            input,
            paras: first,
            pagination: Pagination::default(),
            glyphs,
            shaped: HashMap::new(),
        };
        state.repaginate();
        state
    }

    pub fn laid_out(&self) -> usize {
        self.paras.len()
    }

    pub fn append(&mut self, more: Vec<ParaLines>) {
        self.paras.extend(more);
        self.repaginate();
    }

    fn repaginate(&mut self) {
        let i = &self.input;
        self.pagination = paginate(&self.paras, &i.fmt, &i.face.metrics, &i.setup);
    }

    pub fn glyph_cache_len(&self) -> usize {
        self.glyphs.len()
    }

    fn page_px(&self, scale: f32) -> (f32, f32, f32) {
        let s = &self.input.setup;
        (
            s.width_pt * PT_TO_DIP * scale,
            s.height_pt * PT_TO_DIP * scale,
            GAP_PX * scale,
        )
    }

    /// Total scrollable height in device pixels.
    pub fn height_px(&self, scale: f32) -> f32 {
        let (_, ph, gap) = self.page_px(scale);
        gap + self.pagination.page_count() as f32 * (ph + gap)
    }

    pub fn page_top_px(&self, page: usize, scale: f32) -> f32 {
        let (_, ph, gap) = self.page_px(scale);
        gap + page as f32 * (ph + gap)
    }

    /// Draws the pages visible at `scroll_y`. `scale` is the window's DPI scale factor.
    pub fn render(&mut self, canvas: &mut Canvas<'_>, scroll_y: f32, scale: f32) {
        canvas.clear(BG);
        let (pw, ph, gap) = self.page_px(scale);
        let left = ((canvas.width as f32 - pw) / 2.0).max(gap);
        let px_per_pt = PT_TO_DIP * scale;
        let size_px = self.input.fmt.size_pt * px_per_pt;
        let font_scale = size_px / f32::from(self.input.face.metrics.units_per_em);
        let text_left = left + self.input.setup.margin_left_pt * px_per_pt;

        if self.shaped.len() > MAX_SHAPED_PARAS {
            self.shaped.clear();
        }
        let first_page = ((scroll_y - gap) / (ph + gap)).floor().max(0.0) as usize;
        for page in first_page..self.pagination.page_count() {
            let top = self.page_top_px(page, scale) - scroll_y;
            if top > canvas.height as f32 {
                break;
            }
            canvas.fill_rect(left + scale, top + 2.0 * scale, pw, ph, SHADOW);
            canvas.fill_rect(left, top, pw, ph, PAGE);

            for placed in self.pagination.page_lines(page) {
                let baseline = (top + placed.baseline_pt * px_per_pt).round() as i32;
                if baseline < -(size_px as i32) || baseline > canvas.height as i32 + size_px as i32
                {
                    continue;
                }
                let lines = &self.paras[placed.para as usize];
                let line = placed.line as usize;
                let start = if line == 0 {
                    0
                } else {
                    lines.glyph_ends[line - 1] as usize
                };
                let Some(&end) = lines.glyph_ends.get(line) else {
                    continue;
                };
                let input = &self.input;
                let glyphs = self.shaped.entry(placed.para).or_insert_with(|| {
                    let mut out = Vec::new();
                    input
                        .shaper
                        .session()
                        .shape(&input.doc.body[placed.para as usize].text, &mut out);
                    out
                });
                let mut x = text_left;
                for g in &glyphs[start..end as usize] {
                    let gx = x + g.x_offset as f32 * font_scale;
                    let ix = gx.floor();
                    let bin = (((gx - ix) * f32::from(SUBPIXEL_BINS)) as u8).min(SUBPIXEL_BINS - 1);
                    let gy = baseline - (g.y_offset as f32 * font_scale).round() as i32;
                    let raster = self.glyphs.get(g.id, size_px, bin);
                    canvas.draw_glyph(raster, ix as i32, gy, TEXT);
                    x += g.advance as f32 * font_scale;
                }
            }
        }
    }
}
