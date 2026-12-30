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
//!
//! Headers, footers and notes are "stories": laid out once on their own and placed on pages by
//! pagination; headers and footers with page-number fields are re-laid out per page when drawn.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ox_fonts::FontDb;
use ox_text::ShaperCache;
use rayon::prelude::*;
use wp_model::{Block, Child, Document, ObjectKind, Paragraph};

mod display;
pub mod lines;
pub mod page;
pub mod plan;
pub mod style;

pub use display::{Caret, DocPos};
pub use page::{Page, PageItem, StoryKey};

use page::{
    BlockLay, CellLay, ParaLay, RowLay, StoryInfo, TableLay, block_sections, measure_tables,
    table_geometry,
};
use plan::{Container, Fields, PGlyph, plan_paragraph};
use style::{Counters, Label, numbering_of};

pub(crate) type ParaKey = (u32, Option<Box<[u32]>>);

pub struct Engine {
    pub fonts: FontDb,
    shapers: ShaperCache,
    blocks: Vec<BlockLay>,
    pages: Vec<Page>,
    line_order: Vec<(u32, u32)>,
    block_lines: Vec<(u32, u32)>,
    shapes: HashMap<ParaKey, Arc<Vec<PGlyph>>>,
    /// Note numbers (and, while laying out a story, its page and own number).
    fields: Fields,
    /// Notes in reference order: (endnote, id).
    note_order: Vec<(bool, i64)>,
    /// How many styles and lists the last full layout knew.
    defined: (usize, usize),
    stories: Vec<StoryLay>,
    story_info: StoryInfo,
}

fn defined(doc: &Document) -> (usize, usize) {
    (doc.styles.styles.len(), doc.numbering.instances.len())
}

/// A header, footer or note laid out on its own.
pub(crate) struct StoryLay {
    pub key: StoryKey,
    pub blocks: Vec<BlockLay>,
    /// Lines and rectangles from y = 0 (block indexes refer to the story's blocks).
    pub items: Vec<PageItem>,
    pub height: f32,
    pub width: f32,
    /// Contains PAGE / NUMPAGES fields, so it's laid out again for each page.
    pub page_fields: bool,
    pub this_note: Option<String>,
}

/// The blocks of a story.
pub(crate) fn story_blocks<'d>(doc: &'d Document, key: &StoryKey) -> &'d [Block] {
    let blocks = match key {
        StoryKey::HeaderFooter(id) => doc.headers_footers.get(id),
        StoryKey::Footnote(id) => doc.footnotes.get(id),
        StoryKey::Endnote(id) => doc.endnotes.get(id),
    };
    blocks.map_or(&[], Vec::as_slice)
}

/// Every paragraph in `blocks`, in reading order.
fn for_each_para<'a>(blocks: &'a [Block], f: &mut impl FnMut(&'a Paragraph)) {
    for b in blocks {
        match b {
            Block::Para(p) => f(p),
            Block::Table(t) => {
                for c in t.rows.iter().flat_map(|r| &r.cells) {
                    for_each_para(&c.blocks, f);
                }
            }
            Block::Group { blocks, .. } => for_each_para(blocks, f),
            Block::Raw(_) => {}
        }
    }
}

/// Display number of each note, by (endnote, id).
type NoteNumbers = HashMap<(bool, i64), String>;

/// Footnotes and endnotes in reference order, and their display numbers (footnotes 1, 2, 3;
/// endnotes i, ii, iii as in Word's defaults).
fn number_notes(doc: &Document) -> (Vec<(bool, i64)>, NoteNumbers) {
    let mut order = Vec::new();
    let mut numbers = HashMap::new();
    let mut counts = [0u32; 2];
    for_each_para(&doc.body, &mut |p| {
        for c in &p.children {
            if let Child::Object {
                kind: ObjectKind::NoteRef { id, endnote, .. },
                ..
            } = c
                && *id >= 0
                && !numbers.contains_key(&(*endnote, *id))
            {
                let n = &mut counts[usize::from(*endnote)];
                *n += 1;
                let label = if *endnote {
                    style::roman(*n)
                } else {
                    n.to_string()
                };
                numbers.insert((*endnote, *id), label);
                order.push((*endnote, *id));
            }
        }
    });
    (order, numbers)
}

fn has_page_fields(blocks: &[Block]) -> bool {
    let mut found = false;
    for_each_para(blocks, &mut |p| {
        found |= p.children.iter().any(|c| {
            matches!(
                c,
                Child::Object {
                    kind: ObjectKind::PageField { .. },
                    ..
                }
            )
        });
    });
    found
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

/// List labels for every paragraph of `blocks`, in reading order.
fn compute_labels(doc: &Document, blocks: &[Block]) -> Vec<Option<Label>> {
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
    walk(doc, blocks, None, &mut Counters::default(), &mut out);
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
            fields: Fields::default(),
            note_order: Vec::new(),
            defined: (0, 0),
            stories: Vec::new(),
            story_info: StoryInfo::default(),
        }
    }

    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    /// Shows or hides tracked changes (call [`Engine::layout`] afterwards).
    pub fn set_hide_markup(&mut self, hide: bool) {
        self.fields.hide_markup = hide;
    }

    pub fn hide_markup(&self) -> bool {
        self.fields.hide_markup
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Lays out the whole document.
    pub fn layout(&mut self, doc: &Document) {
        (self.note_order, self.fields.notes) = number_notes(doc);
        self.defined = defined(doc);
        self.build_stories(doc);
        let sections = block_sections(doc);
        let mut labels = compute_labels(doc, &doc.body).into_iter();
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
        // Notes renumbered (one was deleted): numbers appear throughout, so redo everything.
        let (order, numbers) = number_notes(doc);
        // A new style or list may be one that paragraphs elsewhere name already.
        if numbers != self.fields.notes || defined(doc) != self.defined {
            self.layout(doc);
            return;
        }
        self.note_order = order;
        let sections = block_sections(doc);
        let mut labels = compute_labels(doc, &doc.body).into_iter();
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
        let pg = page::paginate(doc, &self.blocks, &self.story_info);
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
            fields: &self.fields,
        };
        let plan = plan_paragraph(
            doc,
            &mut self.fonts,
            &mut self.shapers,
            p,
            label.clone(),
            ctx,
        );
        let mut notes = Vec::new();
        let mut at = 0u32;
        for c in &p.children {
            if let Child::Object {
                kind: ObjectKind::NoteRef { id, endnote, .. },
                ..
            } = c
                && *id >= 0
            {
                notes.push((at, *endnote, *id));
            }
            at += c.text_len();
        }
        ParaLay {
            plan,
            layout: Default::default(),
            width,
            table_style,
            label,
            dirty: true,
            notes,
        }
    }

    /// Lays out every header, footer and note the document uses.
    fn build_stories(&mut self, doc: &Document) {
        self.stories.clear();
        let mut sections: Vec<_> = block_sections(doc).into_iter().map(|s| s.1).collect();
        sections.push(doc.final_section.clone());
        let mut keys: Vec<(StoryKey, f32, Option<String>)> = Vec::new();
        let mut seen = HashSet::new();
        for s in &sections {
            for id in s.hf.headers.iter().chain(&s.hf.footers).flatten() {
                if doc.headers_footers.contains_key(id) && seen.insert(id.clone()) {
                    keys.push((StoryKey::HeaderFooter(id.clone()), s.content_width(), None));
                }
            }
        }
        let note_width = sections[0].content_width();
        for (endnote, id) in &self.note_order {
            let key = if *endnote {
                StoryKey::Endnote(*id)
            } else {
                StoryKey::Footnote(*id)
            };
            if !story_blocks(doc, &key).is_empty() {
                let label = self.fields.notes.get(&(*endnote, *id)).cloned();
                keys.push((key, note_width, label));
            }
        }
        let mut info = StoryInfo {
            even_odd: doc.settings.even_and_odd_headers,
            endnotes: self
                .note_order
                .iter()
                .filter(|n| n.0)
                .map(|n| n.1)
                .collect(),
            ..Default::default()
        };
        for (key, width, note) in keys {
            let st = self.lay_story(doc, key.clone(), width, note, None);
            info.index
                .insert(key, (self.stories.len() as u32, st.height));
            self.stories.push(st);
        }
        self.story_info = info;
    }

    /// Lays out one story; `page` gives page-number fields their values.
    pub(crate) fn lay_story(
        &mut self,
        doc: &Document,
        key: StoryKey,
        width: f32,
        this_note: Option<String>,
        page: Option<(u32, u32)>,
    ) -> StoryLay {
        let blocks = story_blocks(doc, &key);
        let saved = (
            std::mem::replace(&mut self.fields.this_note, this_note.clone()),
            std::mem::replace(&mut self.fields.page, page),
        );
        let mut labels = compute_labels(doc, blocks).into_iter();
        let mut lays: Vec<BlockLay> = blocks
            .iter()
            .map(|b| self.plan_block(doc, b, width, None, &mut labels))
            .collect();
        (self.fields.this_note, self.fields.page) = saved;
        let mut work: Vec<(&mut ParaLay, &Paragraph)> = Vec::new();
        collect_dirty(&mut lays, blocks, &mut work);
        for (lay, p) in work {
            let glyphs = plan::shape(&lay.plan, &p.text, &self.shapers, &self.fonts);
            lay.layout = lines::break_lines(&lay.plan, &glyphs, p.text.len(), &self.fonts);
        }
        measure_tables(&mut lays);
        let (items, height) = page::place_story(&lays);
        StoryLay {
            key,
            blocks: lays,
            items,
            height,
            width,
            page_fields: has_page_fields(blocks),
            this_note,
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
    para_in(&doc.body, block, nested)
}

/// The paragraph at a location in `blocks`.
pub(crate) fn para_in<'a>(
    blocks: &'a [Block],
    block: u32,
    nested: Option<&[u32]>,
) -> Option<&'a Paragraph> {
    let mut b = blocks.get(block as usize)?;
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
