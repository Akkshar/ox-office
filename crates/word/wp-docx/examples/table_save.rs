//! Creates and edits tables through `wp-edit`, saves, and reopens: for checking in Word.
//!
//!     cargo run -p wp-docx --example table_save -- <out dir> corpus/self/table.docx

use std::path::PathBuf;

use wp_edit::{CellRef, Editor, Pos, Selection, TableOp};
use wp_model::Block;

fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(
        args.next()
            .expect("usage: table_save <out dir> <doc with a table>"),
    );
    let existing = PathBuf::from(args.next().expect("doc with a table"));
    std::fs::create_dir_all(&out).unwrap();

    // 1. New table in a blank document.
    let mut f = wp_docx::blank().unwrap();
    let mut ed = Editor::new();
    ed.sel = Selection::caret(Editor::first_pos(&f.doc));
    ed.insert(&mut f.doc, "Quarterly results").unwrap();
    assert!(f.ensure_style("TableGrid"));
    let width = f.doc.final_section.content_width();
    ed.insert_table(&mut f.doc, 2, 3, width, Some("TableGrid"))
        .unwrap();
    for text in ["Region", "Q1", "Q2", "North", "120", "135"] {
        ed.insert(&mut f.doc, text).unwrap();
        ed.next_cell(&mut f.doc, false);
    }
    // Tab from the last cell added a row; fill it, then add a column.
    for text in ["South", "98", "110"] {
        ed.insert(&mut f.doc, text).unwrap();
        ed.next_cell(&mut f.doc, false);
    }
    ed.sel = Selection::caret(Pos {
        block: 1,
        cell: Some(CellRef {
            row: 0,
            col: 2,
            para: 0,
        }),
        offset: 2,
    });
    ed.table_op(&mut f.doc, TableOp::ColumnRight).unwrap();
    ed.insert(&mut f.doc, "Q3").unwrap();
    ed.format_runs(&mut f.doc, wp_model::RunEdit::Bold(true));
    let new_path = out.join("new-table.docx");
    f.save_as(&new_path).unwrap();
    let back = wp_docx::open(&new_path).unwrap();
    let Block::Table(t) = &back.doc.body[1] else {
        panic!("no table")
    };
    println!(
        "new-table.docx     rows {} cols {} | cell(0,3) = {:?} | cell(2,0) = {:?}",
        t.rows.len(),
        t.grid.len(),
        t.cell_paragraph(0, 3, 0).map(|p| p.text.as_str()),
        t.cell_paragraph(2, 0, 0).map(|p| p.text.as_str())
    );

    // 2. Edit a cell of an existing (Word-made) table and add a row.
    let mut f = wp_docx::open(&existing).unwrap();
    let block = f
        .doc
        .body
        .iter()
        .position(|b| matches!(b, Block::Table(_)))
        .expect("table");
    let Block::Table(t) = &f.doc.body[block] else {
        unreachable!()
    };
    println!("existing table editable: {}", t.editable);
    let mut ed = Editor::new();
    ed.sel = Selection::caret(Pos {
        block,
        cell: Some(CellRef {
            row: 1,
            col: 0,
            para: 0,
        }),
        offset: 0,
    });
    ed.insert(&mut f.doc, "EDITED ").unwrap();
    ed.table_op(&mut f.doc, TableOp::RowBelow).unwrap();
    ed.insert(&mut f.doc, "new row").unwrap();
    let edited_path = out.join("edited-table.docx");
    f.save_as(&edited_path).unwrap();
    let back = wp_docx::open(&edited_path).unwrap();
    let Block::Table(t) = &back.doc.body[block] else {
        panic!("no table")
    };
    println!(
        "edited-table.docx  rows {} | cell(1,0) = {:?} | cell(2,0) = {:?}",
        t.rows.len(),
        t.cell_paragraph(1, 0, 0).map(|p| p.text.as_str()),
        t.cell_paragraph(2, 0, 0).map(|p| p.text.as_str())
    );
}
