//! Word layout: styles, numbering, line breaking, tables, pagination, display lists, caret and
//! hit testing.
//!
//! Pipeline (ADR-003's two phases):
//! 1. plan (main thread): resolve styles, list labels and fonts per paragraph;
//! 2. shape + break lines (parallel): keep only line skeletons;
//! 3. measure tables, then paginate (cheap, sequential).
//!
//! Edits call [`Engine::splice`], which re-plans only the changed body blocks (plus paragraphs
//! whose list label changed) and repaginates.

use std::collections::HashMap;
use std::sync::Arc;

use ox_fonts::FontDb;
use ox_text::ShaperCache;
use rayon::prelude::*;
use wp_model::{Block, Document, Paragraph};

mod display;
pub mod lines;
pub mod page;
pub mod plan;
pub mod style;

pub use display::{Caret, DocPos};
pub use page::{Page, PageItem};

use page::{
    BlockLay, CellLay, ParaLay, RowLay, TableLay, block_sections, measure_tables, table_geometry,
};
use plan::{Container, PGlyph, plan_paragraph};
use style::{Counters, Label, numbering_of};

type ParaKey = (u32, Option<Box<[u32]>>);

pub struct Engine {
    pub fonts: FontDb,
    shapers: ShaperCache,
    blocks: Vec<BlockLay>,
    pages: Vec<Page>,
    line_order: Vec<(u32, u32)>,
    block_lines: Vec<(u32, u32)>,
    shapes: HashMap<ParaKey, Arc<Vec<PGlyph>>>,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

/// List labels for every paragraph, in reading order.
fn compute_labels(doc: &Document) -> Vec<Option<Label>> {
    fn walk(
        doc: &Document,
        blocks: &[Block],
        ts: Option<&str>,
        c: &mut Counters,
        out: &mut Vec<Option<Label>>,
    ) {
        for b in blocks {
            match b {
                Block::Para(p) => out.push(numbering_of(doc, p, ts).and_then(|n| c.next(doc, n))),
                Block::Table(t) => {
                    let ts = t
                        .props
                        .style
                        .as_deref()
                        .or(doc.styles.default_table.as_deref());
                    for r in &t.rows {
                        for cell in &r.cells {
                            walk(doc, &cell.blocks, ts, c, out);
                        }
                    }
                }
                Block::Group { blocks, .. } => walk(doc, blocks, ts, c, out),
                Block::Raw(_) => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(doc, &doc.body, None, &mut Counters::default(), &mut out);
    out
}

impl Engine {
    pub fn new() -> Self {
        Engine {
            fonts: FontDb::system(),
            shapers: ShaperCache::default(),
            blocks: Vec::new(),
            pages: Vec::new(),
            line_order: Vec::new(),
            block_lines: Vec::new(),
            shapes: HashMap::new(),
        }
    }

    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Lays out the whole document.
    pub fn layout(&mut self, doc: &Document) {
        let sections = block_sections(doc);
        let mut labels = compute_labels(doc).into_iter();
        let mut blocks = Vec::with_capacity(doc.body.len());
        for (b, (_, s)) in doc.body.iter().zip(&sections) {
            blocks.push(self.plan_block(doc, b, s.content_width(), None, &mut labels));
        }
        self.blocks = blocks;
        self.finish(doc);
    }

    /// Updates layout after body blocks `start..start + old_len` were replaced by
    /// `start..start + new_len` in `doc`.
    pub fn splice(&mut self, doc: &Document, start: usize, old_len: usize, new_len: usize) {
        let sections = block_sections(doc);
        let mut labels = compute_labels(doc).into_iter();
        let mut old: Vec<Option<BlockLay>> = std::mem::take(&mut self.blocks)
            .into_iter()
            .map(Some)
            .collect();
        let mut blocks = Vec::with_capacity(doc.body.len());
        for (i, b) in doc.body.iter().enumerate() {
            let width = sections[i].1.content_width();
            let reuse = if i < start {
                Some(i)
            } else if i >= start + new_len {
                Some(i + old_len - new_len)
            } else {
                None
            };
            match reuse.and_then(|j| old.get_mut(j).and_then(Option::take)) {
                Some(mut lay) => {
                    self.revalidate(doc, b, &mut lay, width, &mut labels);
                    blocks.push(lay);
                }
                None => blocks.push(self.plan_block(doc, b, width, None, &mut labels)),
            }
        }
        self.blocks = blocks;
        self.finish(doc);
    }

    /// Shapes and breaks every dirty paragraph in parallel, then measures and paginates.
    fn finish(&mut self, doc: &Document) {
        let mut work: Vec<(&mut ParaLay, &Paragraph)> = Vec::new();
        collect_dirty(&mut self.blocks, &doc.body, &mut work);
        let (shapers, fonts) = (&self.shapers, &self.fonts);
        work.par_iter_mut().for_each(|(lay, p)| {
            let glyphs = plan::shape(&lay.plan, &p.text, shapers, fonts);
            lay.layout = lines::break_lines(&lay.plan, &glyphs, p.text.len(), fonts);
        });
        drop(work);
        measure_tables(&mut self.blocks);
        let pg = page::paginate(doc, &self.blocks);
        self.pages = pg.pages;
        self.line_order = pg.line_order;
        self.block_lines = pg.block_lines;
        self.shapes.clear();
    }

    fn plan_para(
        &mut self,
        doc: &Document,
        p: &Paragraph,
        width: f32,
        table_style: Option<Arc<str>>,
        label: Option<Label>,
    ) -> ParaLay {
        let ctx = Container {
            width,
            table_style: table_style.as_deref(),
        };
        let plan = plan_paragraph(
            doc,
            &mut self.fonts,
            &mut self.shapers,
            p,
            label.clone(),
            ctx,
        );
        ParaLay {
            plan,
            layout: Default::default(),
            width,
            table_style,
            label,
            dirty: true,
        }
    }

    fn plan_block(
        &mut self,
        doc: &Document,
        b: &Block,
        width: f32,
        table_style: Option<Arc<str>>,
        labels: &mut impl Iterator<Item = Option<Label>>,
    ) -> BlockLay {
        match b {
            Block::Para(p) => {
                let label = labels.next().flatten();
                BlockLay::Para(Box::new(self.plan_para(doc, p, width, table_style, label)))
            }
            Block::Table(t) => {
                let geo = table_geometry(doc, t, width);
                let margin = geo.margin;
                let ts: Option<Arc<str>> = t
                    .props
                    .style
                    .as_deref()
                    .or(doc.styles.default_table.as_deref())
                    .map(Arc::from);
                let rows = t
                    .rows
                    .iter()
                    .zip(geo.rows)
                    .map(|(r, row_geo)| RowLay {
                        min_height: r.height,
                        height: 0.0,
                        cells: r
                            .cells
                            .iter()
                            .zip(row_geo)
                            .map(|(c, cg)| {
                                let inner = (cg.w - 2.0 * margin).max(4.0);
                                CellLay {
                                    x: cg.x,
                                    w: cg.w,
                                    margin_left: margin,
                                    shading: c.shading,
                                    skip: cg.skip,
                                    blocks: c
                                        .blocks
                                        .iter()
                                        .map(|cb| {
                                            self.plan_block(doc, cb, inner, ts.clone(), labels)
                                        })
                                        .collect(),
                                }
                            })
                            .collect(),
                    })
                    .collect();
                BlockLay::Table(TableLay {
                    x: geo.x,
                    rows,
                    borders: geo.borders,
                    editable: t.editable,
                })
            }
            Block::Group { blocks, .. } => BlockLay::Group(
                blocks
                    .iter()
                    .map(|inner| self.plan_block(doc, inner, width, table_style.clone(), labels))
                    .collect(),
            ),
            Block::Raw(_) => BlockLay::None,
        }
    }

    /// Re-plans paragraphs of an unchanged block whose list label or width changed.
    fn revalidate(
        &mut self,
        doc: &Document,
        b: &Block,
        lay: &mut BlockLay,
        width: f32,
        labels: &mut impl Iterator<Item = Option<Label>>,
    ) {
        match (b, lay) {
            (Block::Para(p), BlockLay::Para(pl)) => {
                let label = labels.next().flatten();
                if pl.label != label || (pl.width - width).abs() > 0.01 {
                    let ts = pl.table_style.clone();
                    **pl = self.plan_para(doc, p, width, ts, label);
                }
            }
            (Block::Table(t), BlockLay::Table(tl)) => {
                for (r, rl) in t.rows.iter().zip(&mut tl.rows) {
                    for (c, cl) in r.cells.iter().zip(&mut rl.cells) {
                        for (cb, cbl) in c.blocks.iter().zip(&mut cl.blocks) {
                            let w = match cbl {
                                BlockLay::Para(p) => p.width,
                                _ => width,
                            };
                            self.revalidate(doc, cb, cbl, w, labels);
                        }
                    }
                }
            }
            (Block::Group { blocks, .. }, BlockLay::Group(gl)) => {
                for (inner, il) in blocks.iter().zip(gl) {
                    self.revalidate(doc, inner, il, width, labels);
                }
            }
            (b, lay) => {
                // Shouldn't happen; rebuild the block to stay consistent.
                *lay = self.plan_block(doc, b, width, None, labels);
            }
        }
    }
}

fn collect_dirty<'a>(
    lays: &'a mut [BlockLay],
    blocks: &'a [Block],
    out: &mut Vec<(&'a mut ParaLay, &'a Paragraph)>,
) {
    for (lay, b) in lays.iter_mut().zip(blocks) {
        match (lay, b) {
            (BlockLay::Para(pl), Block::Para(p)) => {
                if pl.dirty {
                    pl.dirty = false;
                    out.push((&mut **pl, p));
                }
            }
            (BlockLay::Table(tl), Block::Table(t)) => {
                for (rl, r) in tl.rows.iter_mut().zip(&t.rows) {
                    for (cl, c) in rl.cells.iter_mut().zip(&r.cells) {
                        collect_dirty(&mut cl.blocks, &c.blocks, out);
                    }
                }
            }
            (BlockLay::Group(gl), Block::Group { blocks, .. }) => collect_dirty(gl, blocks, out),
            _ => {}
        }
    }
}

/// The paragraph at a page item's location.
pub fn para_at<'a>(doc: &'a Document, block: u32, nested: Option<&[u32]>) -> Option<&'a Paragraph> {
    let mut b = doc.body.get(block as usize)?;
    let mut path = nested.unwrap_or(&[]);
    loop {
        match b {
            Block::Para(p) if path.is_empty() => return Some(p),
            Block::Table(t) if path.len() >= 3 => {
                b = t
                    .rows
                    .get(path[0] as usize)?
                    .cells
                    .get(path[1] as usize)?
                    .blocks
                    .get(path[2] as usize)?;
                path = &path[3..];
            }
            Block::Group { blocks, .. } if !path.is_empty() => {
                b = blocks.get(path[0] as usize)?;
                path = &path[1..];
            }
            _ => return None,
        }
    }
}

fn lay_at<'a>(blocks: &'a [BlockLay], block: u32, nested: Option<&[u32]>) -> Option<&'a ParaLay> {
    let mut b = blocks.get(block as usize)?;
    let mut path = nested.unwrap_or(&[]);
    loop {
        match b {
            BlockLay::Para(p) if path.is_empty() => return Some(p),
            BlockLay::Table(t) if path.len() >= 3 => {
                b = t
                    .rows
                    .get(path[0] as usize)?
                    .cells
                    .get(path[1] as usize)?
                    .blocks
                    .get(path[2] as usize)?;
                path = &path[3..];
            }
            BlockLay::Group(g) if !path.is_empty() => {
                b = g.get(path[0] as usize)?;
                path = &path[1..];
            }
            _ => return None,
        }
    }
}
