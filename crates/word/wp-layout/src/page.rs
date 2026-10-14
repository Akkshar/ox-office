//! Block layout tree (paragraphs, tables, groups) and pagination.

use std::sync::Arc;

use wp_model::{Align, Block, Document, SectionProps, SectionStart, Table, TableWidth, VMerge};

use crate::lines::ParaLayout;
use crate::plan::ParaPlan;

const EPS: f32 = 0.01;
const BORDER: f32 = 0.5;
const BORDER_COLOR: u32 = 0x000000;
const DEFAULT_CELL_MARGIN: f32 = 5.4;

#[derive(Debug, Clone)]
pub struct ParaLay {
    pub plan: ParaPlan,
    pub layout: ParaLayout,
    /// Container width and table style, kept so the paragraph can be re-planned on its own.
    pub width: f32,
    pub table_style: Option<Arc<str>>,
    pub label: Option<crate::style::Label>,
    /// Planned but not yet shaped and broken into lines.
    pub dirty: bool,
}

impl ParaLay {
    pub fn height(&self) -> f32 {
        self.layout.space_before + self.layout.lines_height() + self.layout.space_after
    }
}

#[derive(Debug, Clone)]
pub struct CellLay {
    /// Left edge relative to the table's left edge.
    pub x: f32,
    pub w: f32,
    pub margin_left: f32,
    pub shading: Option<u32>,
    pub blocks: Vec<BlockLay>,
    /// Continuation of a vertical merge: drawn empty.
    pub skip: bool,
}

#[derive(Debug, Clone)]
pub struct RowLay {
    pub cells: Vec<CellLay>,
    pub min_height: Option<(f32, bool)>,
    pub height: f32,
}

#[derive(Debug, Clone)]
pub struct TableLay {
    /// Offset of the table's left edge from the container's left edge.
    pub x: f32,
    pub rows: Vec<RowLay>,
    pub borders: bool,
    /// A body-level table whose cell paragraphs can be edited.
    pub editable: bool,
}

#[derive(Debug, Clone)]
pub enum BlockLay {
    Para(Box<ParaLay>),
    Table(TableLay),
    Group(Vec<BlockLay>),
    None,
}

pub fn blocks_height(blocks: &[BlockLay]) -> f32 {
    blocks
        .iter()
        .map(|b| match b {
            BlockLay::Para(p) => p.height(),
            BlockLay::Table(t) => t.rows.iter().map(|r| r.height).sum(),
            BlockLay::Group(g) => blocks_height(g),
            BlockLay::None => 0.0,
        })
        .sum()
}

/// Sets row heights from cell contents (call after paragraphs are laid out).
pub fn measure_tables(blocks: &mut [BlockLay]) {
    for b in blocks {
        match b {
            BlockLay::Table(t) => {
                for row in &mut t.rows {
                    let mut h: f32 = 0.0;
                    for c in &mut row.cells {
                        measure_tables(&mut c.blocks);
                        if !c.skip {
                            h = h.max(blocks_height(&c.blocks));
                        }
                    }
                    row.height = match row.min_height {
                        Some((v, true)) => v,
                        Some((v, false)) => h.max(v),
                        None => h,
                    }
                    .max(2.0);
                }
            }
            BlockLay::Group(g) => measure_tables(g),
            _ => {}
        }
    }
}

pub struct CellGeometry {
    /// Left edge relative to the table.
    pub x: f32,
    pub w: f32,
    /// Continuation of a vertical merge.
    pub skip: bool,
}

pub struct TableGeometry {
    /// Offset of the table from the container's left edge.
    pub x: f32,
    pub rows: Vec<Vec<CellGeometry>>,
    pub borders: bool,
    pub margin: f32,
}

/// Column geometry of a table laid out within `width`.
pub fn table_geometry(doc: &Document, t: &Table, width: f32) -> TableGeometry {
    let style_id = t
        .props
        .style
        .as_deref()
        .or(doc.styles.default_table.as_deref());
    let borders = t.props.borders.unwrap_or_else(|| {
        style_id.is_some_and(|id| {
            doc.styles
                .chain(id)
                .iter()
                .rev()
                .find_map(|s| s.table.borders)
                .unwrap_or(false)
        })
    });
    let margin = t.props.cell_margin_left.unwrap_or(DEFAULT_CELL_MARGIN);

    let cols = t
        .rows
        .iter()
        .map(|r| r.cells.iter().map(|c| c.span as usize).sum::<usize>())
        .max()
        .unwrap_or(1)
        .max(1);
    let mut grid: Vec<f32> = if t.grid.len() >= cols && t.grid.iter().sum::<f32>() > 1.0 {
        t.grid.clone()
    } else {
        vec![width / cols as f32; cols]
    };
    let total: f32 = grid.iter().sum();
    let target = match t.props.width {
        Some(TableWidth::Points(w)) if w > 1.0 => w,
        Some(TableWidth::Percent(p)) if p > 0.0 => width * p,
        _ => total,
    };
    let mut scale = if (target - total).abs() > 1.0 {
        target / total
    } else {
        1.0
    };
    if total * scale > width + 2.0 * margin {
        scale = (width + 2.0 * margin) / total;
    }
    for g in &mut grid {
        *g *= scale;
    }
    let total: f32 = grid.iter().sum();
    let x = match t.props.align {
        Some(Align::Center) => (width - total) / 2.0,
        Some(Align::Right) => width - total,
        _ => t.props.indent_pt,
    };
    let mut col_x = vec![0.0f32];
    for g in &grid {
        col_x.push(col_x.last().unwrap() + g);
    }
    let rows = t
        .rows
        .iter()
        .map(|r| {
            let mut col = 0usize;
            r.cells
                .iter()
                .map(|c| {
                    let start = col.min(grid.len());
                    let end = (col + c.span as usize).min(grid.len());
                    col += c.span as usize;
                    let cx = col_x[start];
                    CellGeometry {
                        x: cx,
                        w: (col_x[end] - cx).max(4.0),
                        skip: c.vmerge == VMerge::Continue,
                    }
                })
                .collect()
        })
        .collect();
    TableGeometry {
        x,
        rows,
        borders,
        margin,
    }
}

// ---------------------------------------------------------------- pagination

#[derive(Debug, Clone, PartialEq)]
pub enum PageItem {
    Line {
        /// Body block index, and the path inside it for nested paragraphs
        /// (`[row, cell, block]` per table level, `[block]` per group level).
        block: u32,
        nested: Option<Box<[u32]>>,
        line: u32,
        /// Container left edge and line top, in page points.
        x: f32,
        y: f32,
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: u32,
    },
}

#[derive(Debug, Clone)]
pub struct Page {
    pub width: f32,
    pub height: f32,
    pub items: Vec<PageItem>,
}

pub struct Paginated {
    pub pages: Vec<Page>,
    /// Editable (body) lines in reading order: (page, item index).
    pub line_order: Vec<(u32, u32)>,
    /// For each body block, the range of its lines in `line_order` (start, count).
    pub block_lines: Vec<(u32, u32)>,
}

struct Prev {
    style: Option<String>,
    contextual: bool,
    after: f32,
}

struct Pager {
    pages: Vec<Page>,
    sect: SectionProps,
    y: f32,
    /// The current page began because content overflowed (suppresses space before).
    flowed: bool,
    prev: Option<Prev>,
    line_order: Vec<(u32, u32)>,
}

impl Pager {
    fn top(&self) -> f32 {
        self.sect.margin_top
    }
    fn bottom(&self) -> f32 {
        self.sect.page_height - self.sect.margin_bottom
    }
    fn left(&self) -> f32 {
        self.sect.margin_left
    }
    fn at_top(&self) -> bool {
        self.y <= self.top() + EPS
    }

    fn new_page(&mut self, flowed: bool) {
        self.pages.push(Page {
            width: self.sect.page_width,
            height: self.sect.page_height,
            items: Vec::new(),
        });
        self.y = self.top();
        self.flowed = flowed;
        self.prev = None;
    }

    fn push(&mut self, item: PageItem) -> (u32, u32) {
        let page = self.pages.len() - 1;
        let items = &mut self.pages[page].items;
        items.push(item);
        (page as u32, (items.len() - 1) as u32)
    }

    fn place_para(
        &mut self,
        p: &ParaLay,
        block: u32,
        nested: Option<Box<[u32]>>,
        x: f32,
        next_first: Option<f32>,
    ) {
        let props = &p.plan.props;
        let lay = &p.layout;
        let editable = nested.is_none();
        if props.page_break_before == Some(true) && !self.at_top() {
            self.new_page(false);
        }
        // Keep with next: move the whole paragraph if it and the next line don't fit.
        if props.keep_next == Some(true)
            && let Some(next) = next_first
        {
            let need = lay.space_before + lay.lines_height() + lay.space_after + next;
            let room = self.bottom() - self.top();
            if !self.at_top() && self.y + need > self.bottom() + EPS && need < room {
                self.new_page(true);
            }
        }
        let mut before = lay.space_before;
        if let Some(prev) = &self.prev
            && prev.style == props.style
        {
            if prev.contextual {
                self.y -= prev.after;
            }
            if props.contextual_spacing == Some(true) {
                before = 0.0;
            }
        }
        if self.at_top() && self.flowed {
            before = 0.0;
        }
        self.y += before;

        let widow = props.widow_control.unwrap_or(false);
        let n = lay.lines.len();
        let mut li = 0usize;
        while li < n {
            let mut k = 0usize;
            let mut yy = self.y;
            while li + k < n && yy + lay.lines[li + k].height <= self.bottom() + EPS {
                yy += lay.lines[li + k].height;
                k += 1;
                if lay.lines[li + k - 1].end_kind == crate::lines::LineEnd::Page {
                    break;
                }
            }
            let page_break_line =
                k > 0 && lay.lines[li + k - 1].end_kind == crate::lines::LineEnd::Page;
            if li + k < n && !page_break_line {
                if k == 0 {
                    if !self.at_top() {
                        self.new_page(true);
                        continue;
                    }
                    k = 1; // taller than a page: place it anyway
                } else if widow && n >= 2 {
                    if li == 0 && k == 1 && !self.at_top() {
                        self.new_page(true); // orphan: don't leave one line at the bottom
                        continue;
                    }
                    if n - (li + k) == 1 && k >= 2 {
                        k -= 1; // widow: don't leave one line alone on the next page
                    }
                }
            }
            for l in li..li + k {
                let at = self.push(PageItem::Line {
                    block,
                    nested: nested.clone(),
                    line: l as u32,
                    x,
                    y: self.y,
                });
                if editable {
                    self.line_order.push(at);
                }
                self.y += lay.lines[l].height;
            }
            li += k;
            if page_break_line {
                self.new_page(false);
            } else if li < n {
                self.new_page(true);
            }
        }
        self.y += lay.space_after;
        self.prev = Some(Prev {
            style: props.style.clone(),
            contextual: props.contextual_spacing == Some(true),
            after: lay.space_after,
        });
    }

    fn place_table(&mut self, t: &TableLay, block: u32, path: &[u32], x: f32, flow: bool) {
        // Only paragraphs directly in cells of a body-level table take part in editing.
        let editable = path.is_empty() && t.editable;
        for (ri, row) in t.rows.iter().enumerate() {
            if flow && !self.at_top() && self.y + row.height > self.bottom() + EPS {
                self.new_page(true);
            }
            let y = self.y;
            for (ci, c) in row.cells.iter().enumerate() {
                let cx = x + t.x + c.x;
                if let Some(color) = c.shading {
                    self.push(PageItem::Rect {
                        x: cx,
                        y,
                        w: c.w,
                        h: row.height,
                        color,
                    });
                }
                if !c.skip {
                    let mut cy = y;
                    for (bi, b) in c.blocks.iter().enumerate() {
                        let mut p = path.to_vec();
                        p.extend([ri as u32, ci as u32, bi as u32]);
                        self.place_static(b, block, p, cx + c.margin_left, &mut cy, editable);
                    }
                }
                if t.borders {
                    let h = row.height;
                    self.push(PageItem::Rect {
                        x: cx,
                        y,
                        w: c.w,
                        h: BORDER,
                        color: BORDER_COLOR,
                    });
                    self.push(PageItem::Rect {
                        x: cx,
                        y: y + h,
                        w: c.w,
                        h: BORDER,
                        color: BORDER_COLOR,
                    });
                    self.push(PageItem::Rect {
                        x: cx,
                        y,
                        w: BORDER,
                        h,
                        color: BORDER_COLOR,
                    });
                    self.push(PageItem::Rect {
                        x: cx + c.w,
                        y,
                        w: BORDER,
                        h: h + BORDER,
                        color: BORDER_COLOR,
                    });
                }
            }
            self.y += row.height;
        }
        self.prev = None;
    }

    /// Places content that doesn't break across pages (table cells).
    fn place_static(
        &mut self,
        b: &BlockLay,
        block: u32,
        path: Vec<u32>,
        x: f32,
        cy: &mut f32,
        editable: bool,
    ) {
        match b {
            BlockLay::Para(p) => {
                *cy += p.layout.space_before;
                for (l, line) in p.layout.lines.iter().enumerate() {
                    let at = self.push(PageItem::Line {
                        block,
                        nested: Some(path.clone().into()),
                        line: l as u32,
                        x,
                        y: *cy,
                    });
                    if editable {
                        self.line_order.push(at);
                    }
                    *cy += line.height;
                }
                *cy += p.layout.space_after;
            }
            BlockLay::Table(t) => {
                let saved = self.y;
                self.y = *cy;
                self.place_table(t, block, &path, x, false);
                *cy = self.y;
                self.y = saved;
            }
            BlockLay::Group(g) => {
                for (i, b) in g.iter().enumerate() {
                    let mut p = path.clone();
                    p.push(i as u32);
                    self.place_static(b, block, p, x, cy, false);
                }
            }
            BlockLay::None => {}
        }
    }

    fn place_flow(&mut self, b: &BlockLay, block: u32, path: Vec<u32>, next_first: Option<f32>) {
        let x = self.left();
        match b {
            BlockLay::Para(p) => {
                let nested = (!path.is_empty()).then(|| path.into_boxed_slice());
                self.place_para(p, block, nested, x, next_first);
            }
            BlockLay::Table(t) => self.place_table(t, block, &path, x, true),
            BlockLay::Group(g) => {
                for (i, inner) in g.iter().enumerate() {
                    let mut p = path.clone();
                    p.push(i as u32);
                    let nf = g.get(i + 1).and_then(first_line_height).or(next_first);
                    self.place_flow(inner, block, p, nf);
                }
            }
            BlockLay::None => {}
        }
    }
}

fn first_line_height(b: &BlockLay) -> Option<f32> {
    match b {
        BlockLay::Para(p) => p
            .layout
            .lines
            .first()
            .map(|l| l.height + p.layout.space_before),
        BlockLay::Table(t) => t.rows.first().map(|r| r.height),
        BlockLay::Group(g) => g.first().and_then(first_line_height),
        BlockLay::None => None,
    }
}

/// The section of each body block: (section number, properties). A section's properties are
/// stored on the paragraph that ends it.
pub fn block_sections(doc: &Document) -> Vec<(usize, SectionProps)> {
    let ends = doc
        .body
        .iter()
        .filter(|b| matches!(b, Block::Para(p) if p.section.is_some()))
        .count();
    let mut cur = (ends, doc.final_section);
    let mut out = vec![cur; doc.body.len()];
    for (i, b) in doc.body.iter().enumerate().rev() {
        if let Block::Para(p) = b
            && let Some(s) = p.section
        {
            cur = (cur.0 - 1, s);
        }
        out[i] = cur;
    }
    out
}

pub fn paginate(doc: &Document, blocks: &[BlockLay]) -> Paginated {
    let sections = block_sections(doc);
    let first = sections.first().map_or(doc.final_section, |s| s.1);
    let mut pager = Pager {
        pages: Vec::new(),
        sect: first,
        y: 0.0,
        flowed: false,
        prev: None,
        line_order: Vec::new(),
    };
    pager.new_page(false);
    let mut block_lines = Vec::with_capacity(blocks.len());
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 && sections[i].0 != sections[i - 1].0 {
            pager.sect = sections[i].1;
            if pager.sect.start != SectionStart::Continuous {
                pager.new_page(false);
            }
        }
        let start = pager.line_order.len() as u32;
        let next_first = blocks.get(i + 1).and_then(first_line_height);
        pager.place_flow(b, i as u32, Vec::new(), next_first);
        block_lines.push((start, pager.line_order.len() as u32 - start));
    }
    Paginated {
        pages: pager.pages,
        line_order: pager.line_order,
        block_lines,
    }
}
