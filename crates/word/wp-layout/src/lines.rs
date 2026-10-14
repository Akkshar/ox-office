//! Line breaking and line placement.
//!
//! x coordinates are in points from the container's left edge (the page margin for body text,
//! the cell's inner edge for table cells).

use ox_fonts::{FaceId, FontDb};
use wp_model::{Align, LineSpacing, TabKind};

use crate::plan::{GKind, LABEL, PGlyph, ParaGeom, ParaPlan, SegKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnd {
    /// Wrapped at a break opportunity.
    Wrap,
    /// Ended by a line break character.
    Forced,
    /// Ended by a page break.
    Page,
    /// Last line of the paragraph.
    Para,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    /// Glyph range in the paragraph's shaped glyphs.
    pub start: u32,
    pub end: u32,
    /// Byte offset of the first character on the line.
    pub byte_start: u32,
    pub height: f32,
    /// Baseline offset from the top of the line.
    pub baseline: f32,
    pub end_kind: LineEnd,
}

/// Line skeletons of a paragraph (no glyphs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParaLayout {
    pub lines: Vec<Line>,
    pub space_before: f32,
    pub space_after: f32,
}

impl ParaLayout {
    pub fn lines_height(&self) -> f32 {
        self.lines.iter().map(|l| l.height).sum()
    }
}

pub(crate) fn ascent_descent(fonts: &FontDb, face: FaceId, size: f32) -> (f32, f32) {
    let m = &fonts.face(face).metrics;
    let upem = f32::from(m.units_per_em.max(1));
    let (a, d) = if m.win_ascent + m.win_descent > 0 {
        (f32::from(m.win_ascent), f32::from(m.win_descent))
    } else {
        (
            f32::from(m.hhea_ascender),
            -f32::from(m.hhea_descender) + f32::from(m.hhea_line_gap),
        )
    };
    (a / upem * size, d / upem * size)
}

impl ParaGeom {
    pub fn line_x0(&self, line_no: usize) -> f32 {
        self.ind_left + if line_no == 0 { self.ind_first } else { 0.0 }
    }

    pub fn line_right(&self) -> f32 {
        self.width - self.ind_right
    }

    /// The next tab stop strictly after `x`.
    pub fn next_tab(&self, x: f32) -> (f32, TabKind) {
        let custom = self
            .tabs
            .iter()
            .filter(|t| !matches!(t.kind, TabKind::Clear | TabKind::Bar) && t.pos_pt > x + 0.01)
            .map(|t| (t.pos_pt, t.kind))
            .next();
        // A hanging indent acts as an implicit tab stop.
        let hanging = (self.ind_first < 0.0 && self.ind_left > x + 0.01)
            .then_some((self.ind_left, TabKind::Left));
        match (custom, hanging) {
            (Some(c), Some(h)) => {
                if h.0 < c.0 {
                    h
                } else {
                    c
                }
            }
            (Some(c), None) => c,
            (None, Some(h)) => h,
            (None, None) => {
                let d = self.default_tab.max(1.0);
                ((((x + 0.01) / d).floor() + 1.0) * d, TabKind::Left)
            }
        }
    }
}

/// Breaks shaped glyphs into lines (greedy, at spaces and tabs, Word-style hanging spaces).
pub fn break_lines(
    plan: &ParaPlan,
    glyphs: &[PGlyph],
    text_len: usize,
    fonts: &FontDb,
) -> ParaLayout {
    let g = &plan.geom;
    let n = glyphs.len();
    let mut lines = Vec::new();
    let mut i = 0usize;
    let mut line_no = 0usize;
    loop {
        let x0 = g.line_x0(line_no);
        let limit = g.line_right();
        let mut x = x0;
        let start = i;
        let mut brk: Option<usize> = None;
        let mut end_kind = LineEnd::Para;
        let mut j = i;
        while j < n {
            let gl = &glyphs[j];
            match gl.kind {
                GKind::LineBreak => {
                    j += 1;
                    end_kind = LineEnd::Forced;
                    break;
                }
                GKind::PageBreak => {
                    j += 1;
                    end_kind = LineEnd::Page;
                    break;
                }
                GKind::Space => {
                    x += gl.adv;
                    brk = Some(j + 1);
                    j += 1;
                }
                GKind::Tab => {
                    let (pos, kind) = g.next_tab(x);
                    // Right/center/decimal stops align the text that follows (up to the next tab).
                    let following: f32 = glyphs[j + 1..]
                        .iter()
                        .take_while(|x| {
                            !matches!(x.kind, GKind::Tab | GKind::LineBreak | GKind::PageBreak)
                        })
                        .map(|x| x.adv)
                        .sum();
                    let target = match kind {
                        TabKind::Right | TabKind::Decimal => pos - following,
                        TabKind::Center => pos - following / 2.0,
                        _ => pos,
                    };
                    x = x.max(target);
                    brk = Some(j + 1);
                    j += 1;
                }
                GKind::Text | GKind::Object(_) => {
                    let object = matches!(gl.kind, GKind::Object(_));
                    // Inline pictures are break opportunities on both sides.
                    if object && j > start {
                        brk = Some(j);
                    }
                    if x + gl.adv > limit + 0.01 && j > start {
                        let mut b = brk.filter(|&b| b > start).unwrap_or(j);
                        // Don't split a cluster (e.g. a base letter and its combining mark).
                        while b > start + 1 && glyphs[b].cluster == glyphs[b - 1].cluster {
                            b -= 1;
                        }
                        j = b.max(start + 1);
                        end_kind = LineEnd::Wrap;
                        break;
                    }
                    x += gl.adv;
                    j += 1;
                    if object {
                        brk = Some(j);
                    }
                }
            }
        }
        let byte_start = glyphs[start..j]
            .iter()
            .find(|gl| gl.cluster != LABEL)
            .map_or_else(
                || {
                    if start < n {
                        first_cluster_after(glyphs, start, text_len)
                    } else {
                        text_len as u32
                    }
                },
                |gl| gl.cluster,
            );
        let (height, baseline) = line_metrics(plan, &glyphs[start..j], fonts);
        lines.push(Line {
            start: start as u32,
            end: j as u32,
            byte_start,
            height,
            baseline,
            end_kind,
        });
        i = j;
        line_no += 1;
        if i >= n {
            // A trailing line or page break leaves an empty last line for the paragraph mark.
            if matches!(end_kind, LineEnd::Forced | LineEnd::Page) {
                let (height, baseline) = line_metrics(plan, &[], fonts);
                lines.push(Line {
                    start: n as u32,
                    end: n as u32,
                    byte_start: text_len as u32,
                    height,
                    baseline,
                    end_kind: LineEnd::Para,
                });
            }
            break;
        }
    }
    let p = &plan.props;
    let auto = |v: Option<bool>| v == Some(true);
    ParaLayout {
        lines,
        space_before: if auto(p.before_auto) {
            14.0
        } else {
            p.space_before.unwrap_or(0.0)
        },
        space_after: if auto(p.after_auto) {
            14.0
        } else {
            p.space_after.unwrap_or(0.0)
        },
    }
}

fn first_cluster_after(glyphs: &[PGlyph], from: usize, text_len: usize) -> u32 {
    glyphs[from..]
        .iter()
        .find(|g| g.cluster != LABEL)
        .map_or(text_len as u32, |g| g.cluster)
}

/// Line height and baseline from the tallest content and the paragraph's line spacing rule.
fn line_metrics(plan: &ParaPlan, glyphs: &[PGlyph], fonts: &FontDb) -> (f32, f32) {
    // Text and inline objects are measured separately: the line-spacing multiple applies to
    // text only, while a picture just needs to fit above the baseline (as in Word).
    let mut asc: f32 = 0.0;
    let mut desc: f32 = 0.0;
    let mut object_h: f32 = 0.0;
    let mut any_text = false;
    for gl in glyphs {
        if matches!(gl.kind, GKind::LineBreak | GKind::PageBreak) {
            continue;
        }
        if let GKind::Object(si) = gl.kind {
            if let SegKind::Object { h, .. } = plan.segs[si as usize].kind {
                object_h = object_h.max(h);
            }
            continue;
        }
        let st = &plan.styles[gl.style as usize];
        let (a, d) = ascent_descent(fonts, gl.face, st.size);
        let lift = -st.shift;
        asc = asc.max(a + lift.max(0.0));
        desc = desc.max(d - lift.min(0.0));
        any_text = true;
    }
    if !any_text {
        let st = &plan.styles[plan.mark_style as usize];
        (asc, desc) = ascent_descent(fonts, st.face, st.size);
    }
    let natural = asc + desc;
    let h = match plan.props.line.unwrap_or(LineSpacing::Auto(1.0)) {
        LineSpacing::Auto(m) => (natural * m.max(0.06)).max(object_h + desc),
        LineSpacing::Exact(v) => v,
        LineSpacing::AtLeast(v) => natural.max(v).max(object_h + desc),
    };
    (h, (h - desc).max(0.0))
}

/// x position and effective advance of each glyph of a line (alignment, justification and tab
/// widths applied).
pub fn place_line(
    plan: &ParaPlan,
    glyphs: &[PGlyph],
    line: &Line,
    line_no: usize,
) -> Vec<(f32, f32)> {
    let g = &plan.geom;
    let lg = &glyphs[line.start as usize..line.end as usize];
    // Content end: drop trailing spaces and break characters.
    let content_end = lg
        .iter()
        .rposition(|x| !matches!(x.kind, GKind::Space | GKind::LineBreak | GKind::PageBreak))
        .map_or(0, |i| i + 1);

    // First pass: natural positions with tab advances resolved.
    let mut advs: Vec<f32> = lg.iter().map(|x| x.adv).collect();
    let x0 = g.line_x0(line_no);
    let mut x = x0;
    for k in 0..lg.len() {
        if lg[k].kind == GKind::Tab {
            let (pos, kind) = g.next_tab(x);
            let following: f32 = {
                let stop = (k + 1..content_end.max(k + 1))
                    .find(|&m| lg[m].kind == GKind::Tab)
                    .unwrap_or(content_end);
                lg[(k + 1).min(stop)..stop].iter().map(|x| x.adv).sum()
            };
            let target = match kind {
                TabKind::Right | TabKind::Decimal => pos - following,
                TabKind::Center => pos - following / 2.0,
                _ => pos,
            };
            advs[k] = (target - x).max(0.0);
        }
        x += advs[k];
    }
    let width: f32 = advs[..content_end].iter().sum();
    let avail = g.line_right() - x0;
    let free = (avail - width).max(0.0);
    let justify = g.align == Align::Justify && line.end_kind == LineEnd::Wrap;
    let spaces = if justify {
        // Only spaces after the last tab stretch (as in Word).
        let after_tab = lg[..content_end]
            .iter()
            .rposition(|x| x.kind == GKind::Tab)
            .map_or(0, |i| i + 1);
        lg[after_tab..content_end]
            .iter()
            .filter(|x| x.kind == GKind::Space)
            .count()
    } else {
        0
    };
    let (offset, extra) = match g.align {
        Align::Center => (free / 2.0, 0.0),
        Align::Right => (free, 0.0),
        Align::Justify if spaces > 0 => (0.0, free / spaces as f32),
        _ => (0.0, 0.0),
    };
    let after_tab = lg[..content_end]
        .iter()
        .rposition(|x| x.kind == GKind::Tab)
        .map_or(0, |i| i + 1);
    let mut out = Vec::with_capacity(lg.len());
    let mut x = x0 + offset;
    for k in 0..lg.len() {
        let mut adv = advs[k];
        if extra > 0.0 && k >= after_tab && k < content_end && lg[k].kind == GKind::Space {
            adv += extra;
        }
        out.push((x, adv));
        x += adv;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geom(tabs: Vec<wp_model::TabStop>, ind_left: f32, ind_first: f32) -> ParaGeom {
        ParaGeom {
            width: 400.0,
            ind_left,
            ind_right: 0.0,
            ind_first,
            align: Align::Left,
            tabs,
            default_tab: 36.0,
        }
    }

    #[test]
    fn default_and_custom_tab_stops() {
        let g = geom(vec![], 0.0, 0.0);
        assert_eq!(g.next_tab(0.0).0, 36.0);
        assert_eq!(g.next_tab(36.0).0, 72.0);
        assert_eq!(g.next_tab(40.0).0, 72.0);
        let g = geom(
            vec![wp_model::TabStop {
                pos_pt: 100.0,
                kind: TabKind::Right,
            }],
            0.0,
            0.0,
        );
        assert_eq!(g.next_tab(10.0), (100.0, TabKind::Right));
        assert_eq!(g.next_tab(150.0).0, 180.0);
    }

    #[test]
    fn hanging_indent_is_a_tab_stop() {
        // List style: left 36, hanging 18 -> label at 18, text at 36.
        let g = geom(vec![], 36.0, -18.0);
        assert_eq!(g.line_x0(0), 18.0);
        assert_eq!(g.next_tab(25.0), (36.0, TabKind::Left));
    }
}
