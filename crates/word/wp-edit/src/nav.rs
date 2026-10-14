//! Finding paragraphs and moving between positions.

use unicode_segmentation::UnicodeSegmentation;
use wp_model::{Block, Document, Paragraph, Table};

use crate::{CellRef, Editor, Pos, Selection};

fn table(doc: &Document, block: usize) -> Option<&Table> {
    match doc.body.get(block)? {
        Block::Table(t) if t.editable => Some(t),
        _ => None,
    }
}

/// The paragraph at `p` (body paragraph or a paragraph in a table cell).
pub fn para(doc: &Document, p: Pos) -> Option<&Paragraph> {
    match p.cell {
        None => match doc.body.get(p.block)? {
            Block::Para(x) => Some(x),
            _ => None,
        },
        Some(c) => table(doc, p.block)?.cell_paragraph(c.row, c.col, c.para),
    }
}

pub(crate) fn para_mut(doc: &mut Document, p: Pos) -> Option<&mut Paragraph> {
    match p.cell {
        None => match doc.body.get_mut(p.block)? {
            Block::Para(x) => Some(x),
            _ => None,
        },
        Some(c) => match doc.body.get_mut(p.block)? {
            Block::Table(t) if t.editable => t.cell_paragraph_mut(c.row, c.col, c.para),
            _ => None,
        },
    }
}

/// The block list holding `p`'s paragraph and the paragraph's index in it.
pub(crate) fn container_mut(doc: &mut Document, p: Pos) -> Option<(&mut Vec<Block>, usize)> {
    match p.cell {
        None => Some((&mut doc.body, p.block)),
        Some(c) => match doc.body.get_mut(p.block)? {
            Block::Table(t) if t.editable => {
                t.source = None;
                Some((
                    &mut t.rows.get_mut(c.row)?.cells.get_mut(c.col)?.blocks,
                    c.para,
                ))
            }
            _ => None,
        },
    }
}

pub(crate) fn container(doc: &Document, p: Pos) -> Option<(&Vec<Block>, usize)> {
    match p.cell {
        None => Some((&doc.body, p.block)),
        Some(c) => Some((
            &table(doc, p.block)?
                .rows
                .get(c.row)?
                .cells
                .get(c.col)?
                .blocks,
            c.para,
        )),
    }
}

/// `p` moved to paragraph `index` of the same container.
pub(crate) fn sibling(p: Pos, index: usize, offset: usize) -> Pos {
    match p.cell {
        None => Pos::body(index, offset),
        Some(c) => Pos {
            block: p.block,
            cell: Some(CellRef { para: index, ..c }),
            offset,
        },
    }
}

/// Both positions are in the body, or both in the same table cell.
pub(crate) fn same_container(a: &Pos, b: &Pos) -> bool {
    match (a.cell, b.cell) {
        (None, None) => true,
        (Some(x), Some(y)) => a.block == b.block && (x.row, x.col) == (y.row, y.col),
        _ => false,
    }
}

fn first_in_cell(blocks: &[Block]) -> Option<usize> {
    blocks.iter().position(|b| matches!(b, Block::Para(_)))
}

fn last_in_cell(blocks: &[Block]) -> Option<usize> {
    blocks.iter().rposition(|b| matches!(b, Block::Para(_)))
}

/// First editable paragraph of body block `b` (the block itself, or a table's first cell).
fn first_of_block(doc: &Document, b: usize) -> Option<Pos> {
    match doc.body.get(b)? {
        Block::Para(_) => Some(Pos::body(b, 0)),
        Block::Table(t) if t.editable => t.rows.iter().enumerate().find_map(|(r, row)| {
            row.cells.iter().enumerate().find_map(|(c, cell)| {
                first_in_cell(&cell.blocks).map(|i| Pos {
                    block: b,
                    cell: Some(CellRef {
                        row: r,
                        col: c,
                        para: i,
                    }),
                    offset: 0,
                })
            })
        }),
        _ => None,
    }
}

fn last_of_block(doc: &Document, b: usize) -> Option<Pos> {
    let p = match doc.body.get(b)? {
        Block::Para(_) => Some(Pos::body(b, 0)),
        Block::Table(t) if t.editable => t.rows.iter().enumerate().rev().find_map(|(r, row)| {
            row.cells.iter().enumerate().rev().find_map(|(c, cell)| {
                last_in_cell(&cell.blocks).map(|i| Pos {
                    block: b,
                    cell: Some(CellRef {
                        row: r,
                        col: c,
                        para: i,
                    }),
                    offset: 0,
                })
            })
        }),
        _ => None,
    }?;
    Some(p.at(para(doc, p)?.text.len()))
}

/// The next editable paragraph after `p`'s (offset 0).
pub(crate) fn next_para(doc: &Document, p: Pos) -> Option<Pos> {
    if let Some(c) = p.cell
        && let Some(t) = table(doc, p.block)
    {
        let blocks = &t.rows.get(c.row)?.cells.get(c.col)?.blocks;
        if let Some(i) = (c.para + 1..blocks.len()).find(|&i| matches!(blocks[i], Block::Para(_))) {
            return Some(sibling(p, i, 0));
        }
        for (r, row) in t.rows.iter().enumerate().skip(c.row) {
            let from = if r == c.row { c.col + 1 } else { 0 };
            for (col, cell) in row.cells.iter().enumerate().skip(from) {
                if let Some(i) = first_in_cell(&cell.blocks) {
                    return Some(Pos {
                        block: p.block,
                        cell: Some(CellRef {
                            row: r,
                            col,
                            para: i,
                        }),
                        offset: 0,
                    });
                }
            }
        }
    }
    (p.block + 1..doc.body.len()).find_map(|b| first_of_block(doc, b))
}

/// The previous editable paragraph before `p`'s (offset at its end).
pub(crate) fn prev_para(doc: &Document, p: Pos) -> Option<Pos> {
    if let Some(c) = p.cell
        && let Some(t) = table(doc, p.block)
    {
        let blocks = &t.rows.get(c.row)?.cells.get(c.col)?.blocks;
        if let Some(i) = (0..c.para)
            .rev()
            .find(|&i| matches!(blocks[i], Block::Para(_)))
        {
            let q = sibling(p, i, 0);
            return Some(q.at(para(doc, q)?.text.len()));
        }
        for r in (0..=c.row).rev() {
            let row = &t.rows[r];
            let to = if r == c.row { c.col } else { row.cells.len() };
            for col in (0..to).rev() {
                if let Some(i) = last_in_cell(&row.cells[col].blocks) {
                    let q = Pos {
                        block: p.block,
                        cell: Some(CellRef {
                            row: r,
                            col,
                            para: i,
                        }),
                        offset: 0,
                    };
                    return Some(q.at(para(doc, q)?.text.len()));
                }
            }
        }
    }
    (0..p.block).rev().find_map(|b| last_of_block(doc, b))
}

/// Every editable paragraph from `a`'s to `b`'s, in reading order (offsets 0).
pub fn paras_between(doc: &Document, a: Pos, b: Pos) -> Vec<Pos> {
    let mut out = Vec::new();
    let mut cur = Some(a.at(0));
    while let Some(p) = cur {
        out.push(p);
        if p.same_para(&b) || p > b {
            break;
        }
        cur = next_para(doc, p);
    }
    out
}

impl Editor {
    pub fn first_pos(doc: &Document) -> Pos {
        (0..doc.body.len())
            .find_map(|b| first_of_block(doc, b))
            .unwrap_or_default()
    }

    pub fn last_pos(doc: &Document) -> Pos {
        (0..doc.body.len())
            .rev()
            .find_map(|b| last_of_block(doc, b))
            .unwrap_or_default()
    }

    pub fn prev_grapheme(doc: &Document, p: Pos) -> Pos {
        let Some(text) = para(doc, p).map(|x| &x.text) else {
            return p;
        };
        if p.offset == 0 {
            return prev_para(doc, p).unwrap_or(p);
        }
        let off = text[..p.offset]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i);
        p.at(off)
    }

    pub fn next_grapheme(doc: &Document, p: Pos) -> Pos {
        let Some(text) = para(doc, p).map(|x| &x.text) else {
            return p;
        };
        if p.offset >= text.len() {
            return next_para(doc, p).unwrap_or(p);
        }
        let len = text[p.offset..].graphemes(true).next().map_or(0, str::len);
        p.at(p.offset + len)
    }

    /// Previous/next word start (Ctrl+Left/Right).
    pub fn word_step(doc: &Document, p: Pos, forward: bool) -> Pos {
        let Some(text) = para(doc, p).map(|x| &x.text) else {
            return p;
        };
        let starts: Vec<usize> = text
            .split_word_bound_indices()
            .filter(|(_, w)| !w.chars().all(char::is_whitespace))
            .map(|(i, _)| i)
            .collect();
        if forward {
            match starts.iter().find(|&&i| i > p.offset) {
                Some(&i) => p.at(i),
                None if p.offset < text.len() => p.at(text.len()),
                None => Self::next_grapheme(doc, p),
            }
        } else {
            match starts.iter().rev().find(|&&i| i < p.offset) {
                Some(&i) => p.at(i),
                None if p.offset > 0 => p.at(0),
                None => Self::prev_grapheme(doc, p),
            }
        }
    }

    /// The word around `p` (double-click).
    pub fn word_at(doc: &Document, p: Pos) -> Selection {
        let Some(text) = para(doc, p).map(|x| &x.text) else {
            return Selection::caret(p);
        };
        for (i, w) in text.split_word_bound_indices() {
            if p.offset >= i && p.offset < i + w.len() {
                return Selection {
                    anchor: p.at(i),
                    focus: p.at(i + w.len()),
                };
            }
        }
        Selection::caret(p)
    }

    pub fn paragraph_at(doc: &Document, p: Pos) -> Selection {
        let len = para(doc, p).map_or(0, |x| x.text.len());
        Selection {
            anchor: p.at(0),
            focus: p.at(len),
        }
    }

    pub fn select_all(&mut self, doc: &Document) {
        self.sel = Selection {
            anchor: Self::first_pos(doc),
            focus: Self::last_pos(doc),
        };
    }

    /// Plain text of the selection (paragraphs separated by CRLF).
    pub fn selected_text(&self, doc: &Document) -> String {
        let (a, b) = self.sel.ordered();
        let mut out = String::new();
        for (i, p) in paras_between(doc, a, b).into_iter().enumerate() {
            let Some(x) = para(doc, p) else { continue };
            let s = if p.same_para(&a) { a.offset } else { 0 };
            let e = if p.same_para(&b) {
                b.offset
            } else {
                x.text.len()
            };
            if i > 0 {
                out.push_str("\r\n");
            }
            for c in x.text[s.min(e)..e].chars() {
                match c {
                    '\u{fffc}' => {}
                    '\u{b}' | '\u{c}' | '\u{e}' => out.push_str("\r\n"),
                    c => out.push(c),
                }
            }
        }
        out
    }
}
