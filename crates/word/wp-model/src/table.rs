//! Table creation and structural edits (rows, columns).

use std::sync::Arc;

use crate::format::{TCPR_ORDER, element, patch_child};
use crate::{Block, Cell, Paragraph, Row, Table, TableProps, VMerge};

fn raw(s: String) -> crate::Raw {
    Arc::from(s.into_bytes())
}

/// An empty paragraph that keeps `template`'s paragraph and mark formatting.
fn empty_like(template: Option<&Paragraph>, w: &str) -> Paragraph {
    let mut p = template
        .cloned()
        .unwrap_or_else(|| Paragraph::empty(raw(format!("<{w}:p>"))));
    p.open_tag = raw(format!("<{w}:p>"));
    p.text.clear();
    p.children.clear();
    p.section = None;
    p.source = None;
    p
}

impl Table {
    /// A new `rows` × `cols` table spanning `width_pt`, using table style `style`.
    pub fn new(rows: usize, cols: usize, width_pt: f32, style: Option<&str>, w: &str) -> Table {
        let cols = cols.max(1);
        let col_w = width_pt / cols as f32;
        let style_xml =
            style.map_or_else(String::new, |s| format!("<{w}:tblStyle {w}:val=\"{s}\"/>"));
        let tblpr = format!(
            "<{w}:tblPr>{style_xml}<{w}:tblW {w}:w=\"0\" {w}:type=\"auto\"/><{w}:tblLook {w}:val=\"04A0\" {w}:firstRow=\"1\" {w}:lastRow=\"0\" {w}:firstColumn=\"1\" {w}:lastColumn=\"0\" {w}:noHBand=\"0\" {w}:noVBand=\"1\"/></{w}:tblPr>"
        );
        let cell = || Cell {
            open_tag: raw(format!("<{w}:tc>")),
            tcpr_raw: Some(raw(format!(
                "<{w}:tcPr><{w}:tcW {w}:w=\"{}\" {w}:type=\"dxa\"/></{w}:tcPr>",
                (col_w * 20.0).round() as i64
            ))),
            span: 1,
            vmerge: VMerge::None,
            width_pt: Some(col_w),
            shading: None,
            blocks: vec![Block::Para(empty_like(None, w))],
        };
        let row = || Row {
            open_tag: raw(format!("<{w}:tr>")),
            pre: Vec::new(),
            cells: (0..cols).map(|_| cell()).collect(),
            height: None,
        };
        Table {
            source: None,
            open_tag: raw(format!("<{w}:tbl>")),
            tblpr_raw: Some(raw(tblpr)),
            grid_raw: None,
            props: TableProps {
                style: style.map(str::to_owned),
                ..Default::default()
            },
            grid: vec![col_w; cols],
            rows: (0..rows.max(1)).map(|_| row()).collect(),
            editable: true,
        }
    }

    /// True if any cell spans columns or rows (column edits are disabled then).
    pub fn has_merges(&self) -> bool {
        self.rows
            .iter()
            .flat_map(|r| &r.cells)
            .any(|c| c.span > 1 || c.vmerge != VMerge::None)
    }

    pub fn cell_paragraph(&self, row: usize, col: usize, para: usize) -> Option<&Paragraph> {
        match self.rows.get(row)?.cells.get(col)?.blocks.get(para)? {
            Block::Para(p) => Some(p),
            _ => None,
        }
    }

    pub fn cell_paragraph_mut(
        &mut self,
        row: usize,
        col: usize,
        para: usize,
    ) -> Option<&mut Paragraph> {
        self.source = None;
        match self
            .rows
            .get_mut(row)?
            .cells
            .get_mut(col)?
            .blocks
            .get_mut(para)?
        {
            Block::Para(p) => Some(p),
            _ => None,
        }
    }

    /// Inserts a copy of row `template`'s structure (empty cells, same formatting) at `at`.
    pub fn insert_row(&mut self, at: usize, template: usize, w: &str) {
        let Some(t) = self.rows.get(template) else {
            return;
        };
        let mut row = t.clone();
        row.open_tag = raw(format!("<{w}:tr>"));
        for c in &mut row.cells {
            let first = c.blocks.iter().find_map(|b| {
                if let Block::Para(p) = b {
                    Some(p)
                } else {
                    None
                }
            });
            c.blocks = vec![Block::Para(empty_like(first, w))];
            c.open_tag = raw(format!("<{w}:tc>"));
            if c.vmerge != VMerge::None {
                c.vmerge = VMerge::None;
                c.tcpr_raw =
                    patch_child(c.tcpr_raw.as_deref(), w, "tcPr", TCPR_ORDER, "vMerge", None);
            }
        }
        self.rows.insert(at.min(self.rows.len()), row);
        self.source = None;
    }

    pub fn delete_row(&mut self, at: usize) {
        if at < self.rows.len() {
            self.rows.remove(at);
            self.source = None;
        }
    }

    /// One width for every column. A file may list fewer than its rows have cells, or none.
    fn fill_grid(&mut self) {
        let cols = self.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
        for col in self.grid.len()..cols {
            let own = self.rows.iter().find_map(|r| r.cells.get(col)?.width_pt);
            let width = own.or(self.grid.last().copied()).unwrap_or(72.0);
            self.grid.push(width);
        }
    }

    /// Inserts a column at `at`, splitting the width of column `template` with it. Only for
    /// tables without merged cells.
    pub fn insert_col(&mut self, at: usize, template: usize, w: &str) -> bool {
        if self.has_merges() {
            return false;
        }
        self.fill_grid();
        if template >= self.grid.len() {
            return false;
        }
        let half = self.grid[template] / 2.0;
        self.grid[template] = half;
        let at = at.min(self.grid.len());
        self.grid.insert(at, half);
        for row in &mut self.rows {
            let Some(t) = row
                .cells
                .get(template.min(row.cells.len().saturating_sub(1)))
            else {
                continue;
            };
            let first = t.blocks.iter().find_map(|b| {
                if let Block::Para(p) = b {
                    Some(p)
                } else {
                    None
                }
            });
            let cell = Cell {
                open_tag: raw(format!("<{w}:tc>")),
                tcpr_raw: t.tcpr_raw.clone(),
                span: 1,
                vmerge: VMerge::None,
                width_pt: Some(half),
                shading: t.shading,
                blocks: vec![Block::Para(empty_like(first, w))],
            };
            row.cells.insert(at.min(row.cells.len()), cell);
        }
        self.sync_widths(w);
        true
    }

    pub fn delete_col(&mut self, at: usize, w: &str) -> bool {
        if self.has_merges() {
            return false;
        }
        self.fill_grid();
        if at >= self.grid.len() || self.grid.len() == 1 {
            return false;
        }
        self.grid.remove(at);
        // A row that has no other cell goes too: a row without cells isn't allowed.
        self.rows.retain_mut(|row| {
            if at < row.cells.len() {
                row.cells.remove(at);
                return !row.cells.is_empty();
            }
            true
        });
        self.sync_widths(w);
        true
    }

    /// After column changes: regenerate the grid and set every cell's preferred width.
    fn sync_widths(&mut self, w: &str) {
        self.grid_raw = None;
        for row in &mut self.rows {
            for (c, width) in row.cells.iter_mut().zip(&self.grid) {
                c.width_pt = Some(*width);
                let tc_w = element(
                    w,
                    "tcW",
                    &[
                        ("w", ((width * 20.0).round() as i64).to_string()),
                        ("type", "dxa".into()),
                    ],
                );
                c.tcpr_raw = patch_child(
                    c.tcpr_raw.as_deref(),
                    w,
                    "tcPr",
                    TCPR_ORDER,
                    "tcW",
                    Some(tc_w),
                );
            }
        }
        self.source = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xml::write_table;

    fn xml(t: &Table) -> String {
        let mut out = Vec::new();
        write_table(t, "w", &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn new_table_serialises() {
        let t = Table::new(2, 3, 450.0, Some("TableGrid"), "w");
        let s = xml(&t);
        assert!(s.starts_with("<w:tbl><w:tblPr><w:tblStyle w:val=\"TableGrid\"/>"));
        assert_eq!(s.matches("<w:gridCol w:w=\"3000\"/>").count(), 3);
        assert_eq!(s.matches("<w:tr>").count(), 2);
        assert_eq!(s.matches("<w:tc>").count(), 6);
        assert_eq!(s.matches("<w:tcW w:w=\"3000\" w:type=\"dxa\"/>").count(), 6);
        assert!(s.ends_with("</w:p></w:tc></w:tr></w:tbl>"));
    }

    #[test]
    fn rows_and_columns() {
        let mut t = Table::new(2, 2, 400.0, None, "w");
        t.cell_paragraph_mut(0, 0, 0).unwrap().insert_text(0, "a");
        t.insert_row(1, 0, "w");
        assert_eq!(t.rows.len(), 3);
        assert_eq!(t.cell_paragraph(1, 0, 0).unwrap().text, "");
        assert!(t.insert_col(1, 0, "w"));
        assert_eq!(t.grid, vec![100.0, 100.0, 200.0]);
        assert!(t.rows.iter().all(|r| r.cells.len() == 3));
        let s = xml(&t);
        assert!(s.contains(
            "<w:gridCol w:w=\"2000\"/><w:gridCol w:w=\"2000\"/><w:gridCol w:w=\"4000\"/>"
        ));
        assert!(t.delete_col(0, "w"));
        t.delete_row(0);
        assert_eq!((t.rows.len(), t.grid.len()), (2, 2));
    }
}
