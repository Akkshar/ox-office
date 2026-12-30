//! Creating tables and changing their rows and columns.

use wp_model::{Block, Document, Paragraph, Table};

use crate::nav::{next_para, para, prev_para};
use crate::{CellRef, Change, Editor, Kind, Pos, Selection};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableOp {
    RowAbove,
    RowBelow,
    ColumnLeft,
    ColumnRight,
    DeleteRow,
    DeleteColumn,
    DeleteTable,
}

fn empty_para_like(p: &Paragraph, w: &str) -> Paragraph {
    let mut e = p.clone();
    e.open_tag = std::sync::Arc::from(format!("<{w}:p>").into_bytes());
    e.text.clear();
    e.children.clear();
    e.section = None;
    e.source = None;
    e
}

impl Editor {
    /// Whether the caret is in a table cell.
    pub fn in_table(&self) -> bool {
        self.sel.focus.cell.is_some()
    }

    /// Inserts a `rows` × `cols` table at the caret (body paragraphs only; tables can't be
    /// nested yet). The caret moves into the first cell.
    pub fn insert_table(
        &mut self,
        doc: &mut Document,
        rows: usize,
        cols: usize,
        width_pt: f32,
        style: Option<&str>,
    ) -> Option<Change> {
        if Self::lacks_paragraph(doc) {
            return self.with_paragraph(doc, |e, doc| {
                e.insert_table(doc, rows, cols, width_pt, style)
            });
        }
        let at = self.sel.focus;
        if at.cell.is_some() {
            return None;
        }
        let p = para(doc, at)?.clone();
        let w = doc.w_prefix.clone();
        let table = Table::new(rows, cols, width_pt, style, &w);
        Some(
            self.edit(doc, at.block..at.block + 1, Kind::Other, |doc, sel| {
                let mut index = at.block;
                if at.offset >= p.text.len() && !p.text.is_empty() {
                    // At the end of a paragraph: the table goes after it.
                    index += 1;
                } else if at.offset > 0 {
                    // In the middle: split the paragraph around the table.
                    if let Some(Block::Para(x)) = doc.body.get_mut(at.block) {
                        let tail = x.split_off(at.offset, &w);
                        doc.body.insert(at.block + 1, Block::Para(tail));
                    }
                    index += 1;
                }
                doc.body.insert(index, Block::Table(table));
                // There must be a paragraph after a table for the caret (and before sectPr).
                if !matches!(doc.body.get(index + 1), Some(Block::Para(_))) {
                    doc.body
                        .insert(index + 1, Block::Para(empty_para_like(&p, &w)));
                }
                *sel = Selection::caret(Pos {
                    block: index,
                    cell: Some(CellRef::default()),
                    offset: 0,
                });
            }),
        )
    }

    /// Inserts or deletes rows and columns of the table at the caret.
    pub fn table_op(&mut self, doc: &mut Document, op: TableOp) -> Option<Change> {
        let at = self.sel.focus;
        let c = at.cell?;
        let Some(Block::Table(t)) = doc.body.get(at.block) else {
            return None;
        };
        let cols = t.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
        let rows = t.rows.len();
        if matches!(
            op,
            TableOp::ColumnLeft | TableOp::ColumnRight | TableOp::DeleteColumn
        ) && t.has_merges()
        {
            return None;
        }
        let op = match op {
            TableOp::DeleteRow if rows <= 1 => TableOp::DeleteTable,
            TableOp::DeleteColumn if cols <= 1 => TableOp::DeleteTable,
            op => op,
        };
        let w = doc.w_prefix.clone();
        let before_table = prev_para(doc, Pos::body(at.block, 0));
        Some(
            self.edit(doc, at.block..at.block + 1, Kind::Other, |doc, sel| {
                if op == TableOp::DeleteTable {
                    doc.body.remove(at.block);
                    // Caret goes to the paragraph that followed the table (now at the same index).
                    let next = if matches!(doc.body.get(at.block), Some(Block::Para(_))) {
                        Some(Pos::body(at.block, 0))
                    } else {
                        next_para(doc, Pos::body(at.block.saturating_sub(1), 0))
                    };
                    *sel = Selection::caret(next.or(before_table).unwrap_or_default());
                    return;
                }
                let Some(Block::Table(t)) = doc.body.get_mut(at.block) else {
                    return;
                };
                let cell = |row: usize, col: usize| Pos {
                    block: at.block,
                    cell: Some(CellRef { row, col, para: 0 }),
                    offset: 0,
                };
                let caret = match op {
                    TableOp::RowAbove => {
                        t.insert_row(c.row, c.row, &w);
                        cell(c.row, c.col)
                    }
                    TableOp::RowBelow => {
                        t.insert_row(c.row + 1, c.row, &w);
                        cell(c.row + 1, c.col)
                    }
                    TableOp::ColumnLeft => {
                        t.insert_col(c.col, c.col, &w);
                        cell(c.row, c.col)
                    }
                    TableOp::ColumnRight => {
                        t.insert_col(c.col + 1, c.col, &w);
                        cell(c.row, c.col + 1)
                    }
                    TableOp::DeleteRow => {
                        t.delete_row(c.row);
                        cell(c.row.min(t.rows.len() - 1), 0)
                    }
                    TableOp::DeleteColumn => {
                        t.delete_col(c.col, &w);
                        let row = c.row.min(t.rows.len().saturating_sub(1));
                        let cells = t.rows.get(row).map_or(0, |r| r.cells.len());
                        cell(row, c.col.min(cells.saturating_sub(1)))
                    }
                    TableOp::DeleteTable => unreachable!(),
                };
                *sel = Selection::caret(caret);
            }),
        )
    }

    /// Tab in a table: moves to the next cell (or adds a row at the end, like Word).
    /// Shift+Tab moves to the previous cell.
    pub fn next_cell(&mut self, doc: &mut Document, backwards: bool) -> Option<Change> {
        let at = self.sel.focus;
        let c = at.cell?;
        let Some(Block::Table(t)) = doc.body.get(at.block) else {
            return None;
        };
        let cols = t.rows.get(c.row)?.cells.len();
        let target = if backwards {
            if c.col > 0 {
                Some((c.row, c.col - 1))
            } else if c.row > 0 {
                Some((c.row - 1, t.rows[c.row - 1].cells.len().saturating_sub(1)))
            } else {
                None
            }
        } else if c.col + 1 < cols {
            Some((c.row, c.col + 1))
        } else if c.row + 1 < t.rows.len() {
            Some((c.row + 1, 0))
        } else {
            None
        };
        match target {
            Some((row, col)) => {
                let p = Pos {
                    block: at.block,
                    cell: Some(CellRef { row, col, para: 0 }),
                    offset: 0,
                };
                let len = para(doc, p).map_or(0, |x| x.text.len());
                // Like Word, Tab selects the next cell's content.
                self.sel = Selection {
                    anchor: p,
                    focus: p.at(len),
                };
                None
            }
            None if !backwards => {
                self.sel = Selection::caret(at);
                let change = self.table_op(doc, TableOp::RowBelow);
                if let Some(cell) = self.sel.focus.cell {
                    self.sel = Selection::caret(Pos {
                        cell: Some(CellRef { col: 0, ..cell }),
                        ..self.sel.focus
                    });
                }
                change
            }
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{doc, texts};

    #[test]
    fn insert_table_type_in_cells_and_edit_structure() {
        let mut d = doc(&["before", "after"]);
        let mut e = Editor::new();
        e.sel = Selection::caret(Pos::body(0, 6));
        e.insert_table(&mut d, 2, 2, 400.0, Some("TableGrid"))
            .unwrap();
        assert_eq!(texts(&d), ["before", "<tbl>", "after"]);
        assert_eq!(e.sel.focus.cell, Some(CellRef::default()));
        e.insert(&mut d, "A1").unwrap();
        e.next_cell(&mut d, false);
        e.insert(&mut d, "B1").unwrap();
        e.split(&mut d).unwrap(); // Enter inside a cell adds a paragraph in the cell
        e.insert(&mut d, "B1 line 2").unwrap();
        let Block::Table(t) = &d.body[1] else {
            panic!()
        };
        assert_eq!(t.cell_paragraph(0, 0, 0).unwrap().text, "A1");
        assert_eq!(t.cell_paragraph(0, 1, 1).unwrap().text, "B1 line 2");
        assert!(t.is_modified());

        // Backspace at the start of a cell's first paragraph does nothing.
        e.sel = Selection::caret(Pos {
            block: 1,
            cell: Some(CellRef::default()),
            offset: 0,
        });
        assert!(e.delete(&mut d, false).is_none());

        e.table_op(&mut d, TableOp::RowBelow).unwrap();
        e.table_op(&mut d, TableOp::ColumnRight).unwrap();
        let Block::Table(t) = &d.body[1] else {
            panic!()
        };
        assert_eq!((t.rows.len(), t.grid.len()), (3, 3));

        // Tab from the last cell adds a row.
        e.sel = Selection::caret(Pos {
            block: 1,
            cell: Some(CellRef {
                row: 2,
                col: 2,
                para: 0,
            }),
            offset: 0,
        });
        e.next_cell(&mut d, false).unwrap();
        let Block::Table(t) = &d.body[1] else {
            panic!()
        };
        assert_eq!(t.rows.len(), 4);

        e.table_op(&mut d, TableOp::DeleteTable).unwrap();
        assert_eq!(texts(&d), ["before", "after"]);
        assert_eq!(e.sel.focus, Pos::body(1, 0));
        // Undo brings the table back.
        e.undo(&mut d).unwrap();
        assert_eq!(texts(&d), ["before", "<tbl>", "after"]);
    }

    #[test]
    fn navigation_enters_and_leaves_tables() {
        let mut d = doc(&["x", "y"]);
        let mut e = Editor::new();
        e.sel = Selection::caret(Pos::body(0, 1));
        e.insert_table(&mut d, 1, 2, 200.0, None).unwrap();
        let from_x = Editor::next_grapheme(&d, Pos::body(0, 1));
        assert_eq!(
            from_x,
            Pos {
                block: 1,
                cell: Some(CellRef::default()),
                offset: 0
            }
        );
        let last_cell = Pos {
            block: 1,
            cell: Some(CellRef {
                row: 0,
                col: 1,
                para: 0,
            }),
            offset: 0,
        };
        assert_eq!(Editor::next_grapheme(&d, last_cell), Pos::body(2, 0));
        assert_eq!(Editor::prev_grapheme(&d, Pos::body(2, 0)), last_cell);
        assert_eq!(Editor::last_pos(&d), Pos::body(2, 1));
    }
}
