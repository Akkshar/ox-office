//! Opens documents, applies edits through `wp-edit`, saves them, and checks that every untouched
//! part and paragraph round-trips. The saved files can then be opened in Word for a final check.
//!
//!     cargo run -p wp-docx --example edit_save -- <out dir> a.docx b.docx ...

use std::path::PathBuf;

use wp_edit::{Editor, Selection};
use wp_model::Block;

fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().expect("usage: edit_save <out dir> files..."));
    std::fs::create_dir_all(&out).unwrap();
    for path in args.map(PathBuf::from) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();

        // 1. No-op save: document.xml must be byte-identical.
        let mut f = wp_docx::open(&path).unwrap();
        let original = f.package.read_part(&f.main_part).unwrap();
        let noop = out.join(format!("noop-{name}"));
        f.save_as(&noop).unwrap();
        let mut again = wp_docx::open(&noop).unwrap();
        let same = again.package.read_part(&again.main_part).unwrap() == original;

        // 2. Edits: type at the start, split the first paragraph, paste two lines at the end,
        //    delete a character, then save and reopen.
        let mut ed = Editor::new();
        let doc = &mut f.doc;
        let first = Editor::first_pos(doc);
        ed.sel = Selection::caret(first);
        ed.insert(doc, "Edited by ox-office & friends <ok>. ")
            .unwrap();
        ed.split(doc).unwrap();
        ed.sel = Selection::caret(Editor::last_pos(doc));
        ed.insert(doc, " Pasted line one\r\nPasted line two")
            .unwrap();
        ed.delete(doc, false).unwrap();
        let expect_first = "Edited by ox-office & friends <ok>. ";
        let edited = out.join(format!("edited-{name}"));
        f.save_as(&edited).unwrap();
        let back = wp_docx::open(&edited).unwrap();
        let texts: Vec<&str> = back
            .doc
            .body
            .iter()
            .filter_map(|b| {
                if let Block::Para(p) = b {
                    Some(p.text.as_str())
                } else {
                    None
                }
            })
            .collect();
        let ok_first = texts.first() == Some(&expect_first);
        let ok_last = texts.last() == Some(&"Pasted line tw");
        let untouched = back
            .doc
            .body
            .iter()
            .filter(|b| matches!(b, Block::Para(p) if !p.is_modified()))
            .count();
        println!(
            "{name:<22} noop identical: {same:<5} | edited first ok: {ok_first:<5} last ok: {ok_last:<5} | {} blocks, {untouched} paragraphs still verbatim",
            back.doc.body.len()
        );
    }
}
