//! Word layout: style resolution, numbering, paragraph line layout, pagination, tables, floats,
//! notes, fields.
//!
//! M0 spike: one font and size for every paragraph, greedy line breaking at spaces, and simple
//! pagination. It already follows ADR-003's two phases:
//! 1. [`break_paragraph`] runs per paragraph, is independent and parallelisable, and keeps only
//!    line skeletons;
//! 2. [`paginate`] is a cheap sequential pass over the skeletons.
//!
//! Glyphs are re-shaped on demand for visible paragraphs instead of being kept for the whole
//! document.

use ox_fonts::FaceMetrics;
use ox_text::ShapedGlyph;

/// Paragraph formatting used by the spike (normally resolved from styles).
#[derive(Debug, Clone, Copy)]
pub struct ParaFormat {
    pub size_pt: f32,
    /// `w:spacing w:lineRule="auto"`: a multiple of single line height (240 = 1.0).
    pub line_multiple: f32,
    pub space_after_pt: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct PageSetup {
    pub width_pt: f32,
    pub height_pt: f32,
    pub margin_top_pt: f32,
    pub margin_bottom_pt: f32,
    pub margin_left_pt: f32,
    pub margin_right_pt: f32,
}

impl PageSetup {
    /// A4 with 1-inch margins (Word's default for this locale).
    pub const A4: PageSetup = PageSetup {
        width_pt: 595.3,
        height_pt: 841.9,
        margin_top_pt: 72.0,
        margin_bottom_pt: 72.0,
        margin_left_pt: 72.0,
        margin_right_pt: 72.0,
    };

    pub fn content_width(&self) -> f32 {
        self.width_pt - self.margin_left_pt - self.margin_right_pt
    }

    pub fn content_height(&self) -> f32 {
        self.height_pt - self.margin_top_pt - self.margin_bottom_pt
    }
}

/// Line skeletons for one paragraph: where each line ends, by glyph index and by text byte.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParaLines {
    /// Glyph index one past the last glyph of each line.
    pub glyph_ends: Vec<u32>,
    /// UTF-8 byte offset where each line starts.
    pub byte_starts: Vec<u32>,
}

impl ParaLines {
    pub fn line_count(&self) -> usize {
        self.glyph_ends.len().max(1) // an empty paragraph still takes one line
    }
}

/// Greedy line breaking. Breaks after spaces; trailing spaces hang past the margin as in Word.
/// A word wider than the line is broken between glyphs.
///
/// `scale` converts font units to points (`size_pt / units_per_em`).
pub fn break_paragraph(text: &str, glyphs: &[ShapedGlyph], scale: f32, width_pt: f32) -> ParaLines {
    let bytes = text.as_bytes();
    let mut lines = ParaLines::default();
    if glyphs.is_empty() {
        return lines;
    }
    let mut line_start = 0usize;
    let mut x = 0.0f32;
    let mut last_break: Option<usize> = None;
    lines.byte_starts.push(glyphs[0].cluster);

    let mut i = 0;
    while i < glyphs.len() {
        let g = glyphs[i];
        let adv = g.advance as f32 * scale;
        if bytes.get(g.cluster as usize) == Some(&b' ') {
            x += adv;
            last_break = Some(i + 1);
            i += 1;
            continue;
        }
        if x + adv > width_pt && i > line_start {
            let brk = last_break.filter(|&b| b > line_start).unwrap_or(i);
            lines.glyph_ends.push(brk as u32);
            lines.byte_starts.push(glyphs[brk].cluster);
            line_start = brk;
            last_break = None;
            x = glyphs[brk..i]
                .iter()
                .map(|g| g.advance as f32 * scale)
                .sum();
            continue; // re-measure glyph i on the new line
        }
        x += adv;
        i += 1;
    }
    lines.glyph_ends.push(glyphs.len() as u32);
    lines
}

/// Single line height in points: (usWinAscent + usWinDescent) scaled to the font size.
///
/// This is the starting hypothesis; `docs/behaviour/line-height.md` will pin down Word's rule.
pub fn single_line_height(m: &FaceMetrics, size_pt: f32) -> f32 {
    f32::from(m.win_ascent + m.win_descent) / f32::from(m.units_per_em) * size_pt
}

/// A line placed on a page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedLine {
    pub para: u32,
    pub line: u32,
    pub page: u32,
    /// Baseline y from the top of the page, in points.
    pub baseline_pt: f32,
}

#[derive(Debug, Default)]
pub struct Pagination {
    pub lines: Vec<PlacedLine>,
    /// Index into `lines` of each page's first line.
    pub page_starts: Vec<u32>,
}

impl Pagination {
    pub fn page_count(&self) -> usize {
        self.page_starts.len()
    }

    pub fn page_lines(&self, page: usize) -> &[PlacedLine] {
        let start = self.page_starts[page] as usize;
        let end = self
            .page_starts
            .get(page + 1)
            .map_or(self.lines.len(), |&e| e as usize);
        &self.lines[start..end]
    }
}

/// Places every line on pages. Space after a paragraph is dropped at the bottom of a page.
pub fn paginate(
    paras: &[ParaLines],
    fmt: &ParaFormat,
    metrics: &FaceMetrics,
    setup: &PageSetup,
) -> Pagination {
    let line_h = single_line_height(metrics, fmt.size_pt) * fmt.line_multiple;
    let ascent = f32::from(metrics.win_ascent) / f32::from(metrics.units_per_em) * fmt.size_pt;
    let bottom = setup.content_height();
    let mut out = Pagination {
        lines: Vec::new(),
        page_starts: vec![0],
    };
    let mut page = 0u32;
    let mut y = 0.0f32;
    for (p, para) in paras.iter().enumerate() {
        for line in 0..para.line_count() {
            if y + line_h > bottom && y > 0.0 {
                page += 1;
                y = 0.0;
                out.page_starts.push(out.lines.len() as u32);
            }
            out.lines.push(PlacedLine {
                para: p as u32,
                line: line as u32,
                page,
                baseline_pt: setup.margin_top_pt + y + ascent,
            });
            y += line_h;
        }
        y += fmt.space_after_pt;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyphs(text: &str, advance: i32) -> Vec<ShapedGlyph> {
        text.bytes()
            .enumerate()
            .map(|(i, _)| ShapedGlyph {
                id: 1,
                cluster: i as u32,
                advance,
                x_offset: 0,
                y_offset: 0,
            })
            .collect()
    }

    #[test]
    fn breaks_after_spaces_and_hangs_trailing_space() {
        // Each glyph is 1pt wide; width 9 fits "aaaa bbbb" (9) but not "aaaa bbbb c".
        let text = "aaaa bbbb cccc";
        let lines = break_paragraph(text, &glyphs(text, 1), 1.0, 9.0);
        assert_eq!(lines.byte_starts, vec![0, 10]);
        assert_eq!(lines.glyph_ends, vec![10, 14]);
    }

    #[test]
    fn breaks_overlong_word_between_glyphs() {
        let text = "abcdefghij";
        let lines = break_paragraph(text, &glyphs(text, 1), 1.0, 4.0);
        assert_eq!(lines.byte_starts, vec![0, 4, 8]);
    }

    #[test]
    fn paginates_and_drops_space_after_at_page_bottom() {
        let m = FaceMetrics {
            units_per_em: 1000,
            win_ascent: 800,
            win_descent: 200,
            hhea_ascender: 0,
            hhea_descender: 0,
            hhea_line_gap: 0,
            typo_ascender: 0,
            typo_descender: 0,
            typo_line_gap: 0,
        };
        let fmt = ParaFormat {
            size_pt: 10.0,
            line_multiple: 1.0,
            space_after_pt: 5.0,
        };
        let setup = PageSetup {
            height_pt: 30.0 + 2.0,
            margin_top_pt: 1.0,
            margin_bottom_pt: 1.0,
            ..PageSetup::A4
        };
        // 3 single-line paragraphs, 10pt lines + 5pt after; the content height is 30pt.
        let paras = vec![
            ParaLines {
                glyph_ends: vec![1],
                byte_starts: vec![0]
            };
            3
        ];
        let p = paginate(&paras, &fmt, &m, &setup);
        assert_eq!(p.page_count(), 2); // 10 + 5 + 10 = 25, then the third line would end at 35
        assert_eq!(p.page_lines(1)[0].para, 2);
    }
}
