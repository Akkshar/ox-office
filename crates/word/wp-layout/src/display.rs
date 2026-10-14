//! Display lists for pages, plus caret placement, hit testing and selection geometry.

use std::sync::Arc;

use ox_display::{DisplayPage, GlyphRun, Item, PosGlyph};
use wp_model::{Align, Document};

use crate::lines::{Line, LineEnd, place_line};
use crate::page::{PageItem, ParaLay};
use crate::plan::{GKind, LABEL, PGlyph, SegKind};
use crate::{Engine, lay_at, para_at};

/// A caret position: a body paragraph (by block index) and a byte offset in its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DocPos {
    pub block: usize,
    pub offset: usize,
}

/// Caret geometry in page points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Caret {
    pub page: usize,
    pub x: f32,
    pub y: f32,
    pub h: f32,
}

struct LineCtx<'a> {
    lay: &'a ParaLay,
    glyphs: Arc<Vec<PGlyph>>,
    line: Line,
    line_no: usize,
    x: f32,
    y: f32,
}

impl Engine {
    fn glyphs_for(
        &mut self,
        doc: &Document,
        block: u32,
        nested: Option<&[u32]>,
    ) -> Option<Arc<Vec<PGlyph>>> {
        let key = (block, nested.map(Box::from));
        if let Some(g) = self.shapes.get(&key) {
            return Some(g.clone());
        }
        let p = para_at(doc, block, nested)?;
        let lay = lay_at(&self.blocks, block, nested)?;
        let g = Arc::new(crate::plan::shape(
            &lay.plan,
            &p.text,
            &self.shapers,
            &self.fonts,
        ));
        if self.shapes.len() > 4096 {
            self.shapes.clear();
        }
        self.shapes.insert(key, g.clone());
        Some(g)
    }

    fn line_ctx(&mut self, doc: &Document, page: usize, item: usize) -> Option<LineCtx<'_>> {
        let PageItem::Line {
            block,
            nested,
            line,
            x,
            y,
        } = self.pages.get(page)?.items.get(item)?.clone()
        else {
            return None;
        };
        let glyphs = self.glyphs_for(doc, block, nested.as_deref())?;
        let lay = lay_at(&self.blocks, block, nested.as_deref())?;
        let l = *lay.layout.lines.get(line as usize)?;
        Some(LineCtx {
            lay,
            glyphs,
            line: l,
            line_no: line as usize,
            x,
            y,
        })
    }

    pub fn page_size(&self, page: usize) -> (f32, f32) {
        self.pages
            .get(page)
            .map_or((595.3, 841.9), |p| (p.width, p.height))
    }

    /// The display list of one page.
    pub fn page_display(&mut self, doc: &Document, page: usize) -> DisplayPage {
        let Some(pg) = self.pages.get(page) else {
            return DisplayPage::default();
        };
        let mut out = DisplayPage {
            width: pg.width,
            height: pg.height,
            items: Vec::new(),
        };
        let n = pg.items.len();
        for i in 0..n {
            match &self.pages[page].items[i] {
                PageItem::Rect { x, y, w, h, color } => out.items.push(Item::Rect {
                    x: *x,
                    y: *y,
                    w: *w,
                    h: *h,
                    color: *color,
                }),
                PageItem::Line { block, nested, .. } => {
                    let (block, nested) = (*block, nested.clone());
                    let Some(text) =
                        para_at(doc, block, nested.as_deref()).map(|p| p.text.as_str())
                    else {
                        continue;
                    };
                    let Some(ctx) = self.line_ctx(doc, page, i) else {
                        continue;
                    };
                    emit_line(&ctx, text, &mut out.items);
                }
            }
        }
        out
    }

    /// Lines of a body block in `line_order`.
    fn block_line_range(&self, block: usize) -> std::ops::Range<usize> {
        let (s, c) = self.block_lines.get(block).copied().unwrap_or((0, 0));
        s as usize..(s + c) as usize
    }

    fn line_for(&self, pos: DocPos) -> Option<usize> {
        let range = self.block_line_range(pos.block);
        let mut best = None;
        for li in range {
            let (page, item) = self.line_order[li];
            if let PageItem::Line {
                block,
                nested,
                line,
                ..
            } = &self.pages[page as usize].items[item as usize]
            {
                let lay = lay_at(&self.blocks, *block, nested.as_deref())?;
                if lay.layout.lines[*line as usize].byte_start as usize <= pos.offset
                    || best.is_none()
                {
                    best = Some(li);
                }
            }
        }
        best
    }

    /// Where to draw the caret for `pos`.
    pub fn caret(&mut self, doc: &Document, pos: DocPos) -> Option<Caret> {
        let li = self.line_for(pos)?;
        let (page, item) = self.line_order[li];
        let ctx = self.line_ctx(doc, page as usize, item as usize)?;
        let x = offset_x(&ctx, pos.offset);
        Some(Caret {
            page: page as usize,
            x: ctx.x + x,
            y: ctx.y,
            h: ctx.line.height,
        })
    }

    /// The editable position nearest to (x, y) on `page` (page points).
    pub fn hit(&mut self, doc: &Document, page: usize, x: f32, y: f32) -> Option<DocPos> {
        let pg = self.pages.get(page)?;
        let mut best: Option<(f32, usize)> = None;
        for (i, it) in pg.items.iter().enumerate() {
            if let PageItem::Line {
                nested: None,
                block,
                line,
                y: ly,
                ..
            } = it
            {
                let lay = lay_at(&self.blocks, *block, None)?;
                let h = lay.layout.lines[*line as usize].height;
                let d = if y < *ly {
                    *ly - y
                } else if y > ly + h {
                    y - ly - h
                } else {
                    0.0
                };
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, i));
                }
            }
        }
        let (_, item) = best?;
        self.hit_line(doc, page, item, x)
    }

    fn hit_line(&mut self, doc: &Document, page: usize, item: usize, x: f32) -> Option<DocPos> {
        let block = match &self.pages[page].items[item] {
            PageItem::Line { block, .. } => *block as usize,
            PageItem::Rect { .. } => return None,
        };
        let text_len = para_at(doc, block as u32, None)?.text.len();
        let next_start = self.next_line_start(page, item);
        let ctx = self.line_ctx(doc, page, item)?;
        let local = x - ctx.x;
        let pos = place_line(&ctx.lay.plan, &ctx.glyphs, &ctx.line, ctx.line_no);
        let lg = &ctx.glyphs[ctx.line.start as usize..ctx.line.end as usize];
        for (k, g) in lg.iter().enumerate() {
            if g.cluster == LABEL {
                continue;
            }
            let (gx, adv) = pos[k];
            if local < gx + adv / 2.0 || matches!(g.kind, GKind::LineBreak | GKind::PageBreak) {
                return Some(DocPos {
                    block,
                    offset: g.cluster as usize,
                });
            }
        }
        Some(DocPos {
            block,
            offset: line_end_offset(&ctx, text_len, next_start),
        })
    }

    fn next_line_start(&self, page: usize, item: usize) -> Option<usize> {
        let PageItem::Line {
            block,
            nested,
            line,
            ..
        } = &self.pages[page].items[item]
        else {
            return None;
        };
        let lay = lay_at(&self.blocks, *block, nested.as_deref())?;
        lay.layout
            .lines
            .get(*line as usize + 1)
            .map(|l| l.byte_start as usize)
    }

    /// The position on the line above/below `pos` closest to `goal_x` (page points).
    pub fn vertical(
        &mut self,
        doc: &Document,
        pos: DocPos,
        down: bool,
        goal_x: f32,
    ) -> Option<DocPos> {
        let li = self.line_for(pos)?;
        let target = if down { li + 1 } else { li.checked_sub(1)? };
        let &(page, item) = self.line_order.get(target)?;
        self.hit_line(doc, page as usize, item as usize, goal_x)
    }

    /// Start or end of the line containing `pos`.
    pub fn line_edge(&mut self, doc: &Document, pos: DocPos, end: bool) -> DocPos {
        let Some(li) = self.line_for(pos) else {
            return pos;
        };
        let (page, item) = self.line_order[li];
        let text_len = para_at(doc, pos.block as u32, None).map_or(0, |p| p.text.len());
        let next_start = self.next_line_start(page as usize, item as usize);
        let Some(ctx) = self.line_ctx(doc, page as usize, item as usize) else {
            return pos;
        };
        let offset = if end {
            line_end_offset(&ctx, text_len, next_start)
        } else {
            ctx.line.byte_start as usize
        };
        DocPos {
            block: pos.block,
            offset: offset.min(text_len),
        }
    }

    /// Highlight rectangles (page, x, y, w, h) for the selection between `a` and `b`.
    pub fn selection_rects(
        &mut self,
        doc: &Document,
        a: DocPos,
        b: DocPos,
    ) -> Vec<(usize, f32, f32, f32, f32)> {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let (Some(la), Some(lb)) = (self.line_for(a), self.line_for(b)) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for li in la..=lb {
            let (page, item) = self.line_order[li];
            let Some(ctx) = self.line_ctx(doc, page as usize, item as usize) else {
                continue;
            };
            let start = if li == la {
                offset_x(&ctx, a.offset)
            } else {
                line_start_x(&ctx)
            };
            let mut end = if li == lb {
                offset_x(&ctx, b.offset)
            } else {
                line_full_end_x(&ctx)
            };
            if li != lb && ctx.line.end_kind != LineEnd::Wrap {
                end += 4.0; // show the selected paragraph mark / break
            }
            if end > start {
                out.push((
                    page as usize,
                    ctx.x + start,
                    ctx.y,
                    end - start,
                    ctx.line.height,
                ));
            }
        }
        out
    }

    /// Every body line as (block, byte offset of its first character), in reading order.
    pub fn body_line_starts(&self) -> Vec<(usize, usize)> {
        self.line_order
            .iter()
            .filter_map(
                |&(page, item)| match &self.pages[page as usize].items[item as usize] {
                    PageItem::Line {
                        block,
                        nested: None,
                        line,
                        ..
                    } => lay_at(&self.blocks, *block, None).map(|l| {
                        (
                            *block as usize,
                            l.layout.lines[*line as usize].byte_start as usize,
                        )
                    }),
                    _ => None,
                },
            )
            .collect()
    }

    /// The page and y (page points) where body block `block` starts, for scrolling.
    pub fn block_location(&self, block: usize) -> Option<(usize, f32)> {
        let li = self.block_line_range(block).next()?;
        let (page, item) = self.line_order[li];
        match &self.pages[page as usize].items[item as usize] {
            PageItem::Line { y, .. } => Some((page as usize, *y)),
            PageItem::Rect { .. } => None,
        }
    }
}

fn line_start_x(ctx: &LineCtx<'_>) -> f32 {
    let pos = place_line(&ctx.lay.plan, &ctx.glyphs, &ctx.line, ctx.line_no);
    let lg = &ctx.glyphs[ctx.line.start as usize..ctx.line.end as usize];
    lg.iter()
        .position(|g| g.cluster != LABEL)
        .map_or_else(|| empty_line_x(ctx), |k| pos[k].0)
}

fn line_full_end_x(ctx: &LineCtx<'_>) -> f32 {
    let pos = place_line(&ctx.lay.plan, &ctx.glyphs, &ctx.line, ctx.line_no);
    pos.last()
        .map_or_else(|| empty_line_x(ctx), |(x, adv)| x + adv)
}

fn empty_line_x(ctx: &LineCtx<'_>) -> f32 {
    let g = &ctx.lay.plan.geom;
    let x0 = g.line_x0(ctx.line_no);
    let avail = g.line_right() - x0;
    x0 + match g.align {
        Align::Center => avail / 2.0,
        Align::Right => avail,
        _ => 0.0,
    }
}

/// x (container-relative) of the caret before byte `offset` on this line.
fn offset_x(ctx: &LineCtx<'_>, offset: usize) -> f32 {
    let pos = place_line(&ctx.lay.plan, &ctx.glyphs, &ctx.line, ctx.line_no);
    let lg = &ctx.glyphs[ctx.line.start as usize..ctx.line.end as usize];
    let mut last_end = None;
    for (k, g) in lg.iter().enumerate() {
        if g.cluster == LABEL {
            continue;
        }
        if g.cluster as usize >= offset {
            return pos[k].0;
        }
        last_end = Some(if matches!(g.kind, GKind::LineBreak | GKind::PageBreak) {
            pos[k].0
        } else {
            pos[k].0 + pos[k].1
        });
    }
    last_end.unwrap_or_else(|| empty_line_x(ctx))
}

/// The offset of a line's end: after its last character (before a break character).
fn line_end_offset(ctx: &LineCtx<'_>, text_len: usize, next_start: Option<usize>) -> usize {
    let lg = &ctx.glyphs[ctx.line.start as usize..ctx.line.end as usize];
    match ctx.line.end_kind {
        LineEnd::Para => text_len,
        LineEnd::Forced | LineEnd::Page => lg
            .iter()
            .rev()
            .find(|g| g.cluster != LABEL)
            .map_or(ctx.line.byte_start as usize, |g| g.cluster as usize),
        // Stop before a trailing space so the caret stays on this line.
        LineEnd::Wrap => {
            let end = next_start.unwrap_or(text_len);
            match lg.last() {
                Some(g) if g.kind == GKind::Space && g.cluster != LABEL => g.cluster as usize,
                _ => end,
            }
        }
    }
}

/// Appends the display items for one line.
fn emit_line(ctx: &LineCtx<'_>, text: &str, items: &mut Vec<Item>) {
    let plan = &ctx.lay.plan;
    let pos = place_line(plan, &ctx.glyphs, &ctx.line, ctx.line_no);
    let lg = &ctx.glyphs[ctx.line.start as usize..ctx.line.end as usize];
    let baseline = ctx.y + ctx.line.baseline;
    let mut highlights = Vec::new();
    let mut runs: Vec<Item> = Vec::new();
    let mut decorations = Vec::new();

    let mut k = 0;
    while k < lg.len() {
        let g = lg[k];
        if let GKind::Object(si) = g.kind {
            if let SegKind::Object { w, h, image } = &plan.segs[si as usize].kind {
                let (x, y) = (ctx.x + pos[k].0, baseline - h);
                runs.push(Item::Image {
                    key: image.clone().unwrap_or_default(),
                    x,
                    y,
                    w: *w,
                    h: *h,
                });
            }
            k += 1;
            continue;
        }
        if !matches!(g.kind, GKind::Text | GKind::Space) {
            k += 1;
            continue;
        }
        // A run of glyphs sharing face and style.
        let mut e = k + 1;
        while e < lg.len()
            && matches!(lg[e].kind, GKind::Text | GKind::Space)
            && lg[e].face == g.face
            && lg[e].style == g.style
            && (lg[e].cluster == LABEL) == (g.cluster == LABEL)
        {
            e += 1;
        }
        let style = &plan.styles[g.style as usize];
        let x0 = ctx.x + pos[k].0;
        let x1 = ctx.x + pos[e - 1].0 + pos[e - 1].1;
        let src: &str = if g.cluster == LABEL {
            &plan.label
        } else {
            text
        };
        let clusters: Vec<usize> = (k..e)
            .map(|i| {
                if g.cluster == LABEL {
                    0
                } else {
                    lg[i].cluster as usize
                }
            })
            .collect();
        let lo = clusters.iter().copied().min().unwrap_or(0).min(src.len());
        let hi = clusters
            .iter()
            .map(|&c| {
                c + src
                    .get(c..)
                    .and_then(|s| s.chars().next())
                    .map_or(0, char::len_utf8)
            })
            .max()
            .unwrap_or(lo)
            .clamp(lo, src.len());
        let run_text = if g.cluster == LABEL {
            src.to_owned()
        } else {
            src[lo..hi].to_owned()
        };
        let ranges = (k..e)
            .map(|i| {
                if g.cluster == LABEL {
                    0..run_text.len()
                } else {
                    let c = lg[i].cluster as usize;
                    let len = src
                        .get(c..)
                        .and_then(|s| s.chars().next())
                        .map_or(0, char::len_utf8);
                    (c - lo)..(c - lo + len).min(run_text.len())
                }
            })
            .collect();
        let glyphs = (k..e)
            .map(|i| PosGlyph {
                id: lg[i].id,
                x: pos[i].0 - pos[k].0 + lg[i].dx,
                y: lg[i].dy,
            })
            .collect::<Vec<_>>();
        if let Some(color) = style.highlight {
            // Highlight covers the text height, not the whole (possibly spaced-out) line.
            let top = (baseline + style.shift - style.size * 0.95).max(ctx.y);
            let h = (style.size * 1.25).min(ctx.y + ctx.line.height - top);
            highlights.push(Item::Rect {
                x: x0,
                y: top,
                w: x1 - x0,
                h,
                color,
            });
        }
        let base = baseline + style.shift;
        if style.underline {
            decorations.push(Item::Rect {
                x: x0,
                y: base + style.size * 0.12,
                w: x1 - x0,
                h: (style.size * 0.06).max(0.5),
                color: style.color,
            });
        }
        if style.strike {
            decorations.push(Item::Rect {
                x: x0,
                y: base - style.size * 0.3,
                w: x1 - x0,
                h: (style.size * 0.06).max(0.5),
                color: style.color,
            });
        }
        runs.push(Item::Glyphs(GlyphRun {
            face: g.face,
            size: style.size,
            color: style.color,
            x: x0,
            baseline: base,
            glyphs,
            text: run_text,
            ranges,
        }));
        k = e;
    }
    items.extend(highlights);
    items.extend(runs);
    items.extend(decorations);
}
