//! Display lists for pages, plus caret placement, hit testing and selection geometry.

use std::sync::Arc;

use ox_display::{DisplayPage, GlyphRun, Item, PosGlyph};
use wp_model::{Align, Document};

use crate::lines::{Line, LineEnd, place_line};
use crate::page::{PageItem, ParaLay};
use crate::plan::{GKind, LABEL, PGlyph, SegKind};
use crate::{Engine, StoryLay, lay_at, para_at, para_in, story_blocks};

/// A caret position: an editable paragraph — a body paragraph (by block index) or a paragraph
/// in a cell of a body-level table (`cell` = row, column, paragraph index) — and a byte offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DocPos {
    pub block: usize,
    pub cell: Option<(usize, usize, usize)>,
    pub offset: usize,
}

impl DocPos {
    fn path(&self) -> Option<[u32; 3]> {
        self.cell.map(|(r, c, p)| [r as u32, c as u32, p as u32])
    }

    fn from_item(block: u32, nested: Option<&[u32]>, offset: usize) -> Self {
        let cell = nested.and_then(|n| match n {
            [r, c, p] => Some((*r as usize, *c as usize, *p as usize)),
            _ => None,
        });
        DocPos {
            block: block as usize,
            cell,
            offset,
        }
    }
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
        let total = self.pages.len() as u32;
        for i in 0..n {
            match self.pages[page].items[i].clone() {
                PageItem::Rect { x, y, w, h, color } => {
                    out.items.push(Item::Rect { x, y, w, h, color })
                }
                PageItem::Story {
                    story,
                    x,
                    y,
                    page: number,
                } => {
                    let Some(st) = self.stories.get(story as usize) else {
                        continue;
                    };
                    if st.page_fields {
                        let (key, width, note) = (st.key.clone(), st.width, st.this_note.clone());
                        let fresh = self.lay_story(doc, key, width, note, Some((number, total)));
                        self.emit_story(doc, &fresh, x, y, &mut out.items);
                    } else {
                        let st = &self.stories[story as usize];
                        self.emit_story(doc, st, x, y, &mut out.items);
                    }
                }
                PageItem::Line { block, nested, .. } => {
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

    /// Draws a story's lines and rectangles with its top-left at (dx, dy).
    fn emit_story(&self, doc: &Document, st: &StoryLay, dx: f32, dy: f32, out: &mut Vec<Item>) {
        let blocks = story_blocks(doc, &st.key);
        let mut shaped: std::collections::HashMap<crate::ParaKey, Arc<Vec<PGlyph>>> =
            Default::default();
        for it in &st.items {
            match it {
                PageItem::Rect { x, y, w, h, color } => out.push(Item::Rect {
                    x: dx + x,
                    y: dy + y,
                    w: *w,
                    h: *h,
                    color: *color,
                }),
                PageItem::Line {
                    block,
                    nested,
                    line,
                    x,
                    y,
                } => {
                    let (Some(p), Some(lay)) = (
                        para_in(blocks, *block, nested.as_deref()),
                        lay_at(&st.blocks, *block, nested.as_deref()),
                    ) else {
                        continue;
                    };
                    let Some(&l) = lay.layout.lines.get(*line as usize) else {
                        continue;
                    };
                    let glyphs = shaped
                        .entry((*block, nested.clone()))
                        .or_insert_with(|| {
                            Arc::new(crate::plan::shape(
                                &lay.plan,
                                &p.text,
                                &self.shapers,
                                &self.fonts,
                            ))
                        })
                        .clone();
                    let ctx = LineCtx {
                        lay,
                        glyphs,
                        line: l,
                        line_no: *line as usize,
                        x: dx + x,
                        y: dy + y,
                    };
                    emit_line(&ctx, &p.text, out);
                }
                PageItem::Story { .. } => {}
            }
        }
    }

    /// Lines of a body block in `line_order`.
    fn block_line_range(&self, block: usize) -> std::ops::Range<usize> {
        let (s, c) = self.block_lines.get(block).copied().unwrap_or((0, 0));
        s as usize..(s + c) as usize
    }

    /// Whether a page line belongs to an editable paragraph (body, or a body-level table cell).
    fn editable_item(&self, block: u32, nested: Option<&[u32]>) -> bool {
        match nested {
            None => true,
            Some(n) => {
                n.len() == 3
                    && matches!(self.blocks.get(block as usize), Some(crate::page::BlockLay::Table(t)) if t.editable)
            }
        }
    }

    fn line_for(&self, pos: DocPos) -> Option<usize> {
        let range = self.block_line_range(pos.block);
        let want = pos.path();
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
                if nested.as_deref() != want.as_ref().map(|w| &w[..]) {
                    continue;
                }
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
                nested,
                block,
                line,
                y: ly,
                x: lx,
            } = it
            {
                if !self.editable_item(*block, nested.as_deref()) {
                    continue;
                }
                let lay = lay_at(&self.blocks, *block, nested.as_deref())?;
                // Prefer lines whose container spans the x position (table cells side by side).
                let in_column = x >= *lx - 2.0 && x <= *lx + lay.width + 2.0;
                let h = lay.layout.lines[*line as usize].height;
                let d = if y < *ly {
                    *ly - y
                } else if y > ly + h {
                    y - ly - h
                } else {
                    0.0
                };
                let d = if in_column { d } else { d + 10_000.0 };
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, i));
                }
            }
        }
        let (_, item) = best?;
        self.hit_line(doc, page, item, x)
    }

    fn hit_line(&mut self, doc: &Document, page: usize, item: usize, x: f32) -> Option<DocPos> {
        let (block, nested) = match &self.pages[page].items[item] {
            PageItem::Line { block, nested, .. } => (*block, nested.clone()),
            _ => return None,
        };
        let text_len = para_at(doc, block, nested.as_deref())?.text.len();
        let at = |offset: usize| DocPos::from_item(block, nested.as_deref(), offset);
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
                return Some(at(g.cluster as usize));
            }
        }
        Some(at(line_end_offset(&ctx, text_len, next_start)))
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
        let path = pos.path();
        let text_len = para_at(doc, pos.block as u32, path.as_ref().map(|p| &p[..]))
            .map_or(0, |p| p.text.len());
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
            offset: offset.min(text_len),
            ..pos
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
            _ => None,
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

    // Text drawn for an object (note or page number) at byte `c`, if any.
    let alt = |c: u32| -> Option<&str> {
        if c == LABEL
            || !text
                .get(c as usize..)
                .is_some_and(|t| t.starts_with('\u{fffc}'))
        {
            return None;
        }
        plan.segs.iter().find_map(|s| match &s.kind {
            SegKind::Alt(a) if !s.label && s.start == c => Some(a.as_str()),
            _ => None,
        })
    };
    let mut k = 0;
    while k < lg.len() {
        let g = lg[k];
        let galt = alt(g.cluster);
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
            && match galt {
                Some(_) => lg[e].cluster == g.cluster,
                None => alt(lg[e].cluster).is_none(),
            }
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
        let run_text = if let Some(a) = galt {
            a.to_owned()
        } else if g.cluster == LABEL {
            src.to_owned()
        } else {
            src[lo..hi].to_owned()
        };
        let ranges = (k..e)
            .map(|i| {
                if g.cluster == LABEL || galt.is_some() {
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
