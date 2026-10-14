//! Adds review content (hyperlinks, …) through `wp-edit`, saves, and reopens: for checking in
//! Word.
//!
//!     cargo run -p wp-docx --example review_save -- <out dir> corpus/self/plain.docx

use std::path::PathBuf;

use wp_edit::{Editor, Pos, Selection};
use wp_model::link_tag;

fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().expect("usage: review_save <out dir> <doc>"));
    let existing = PathBuf::from(args.next().expect("doc"));
    std::fs::create_dir_all(&out).unwrap();

    // Hyperlinks in a blank document: a selected word, an inserted address, a bookmark link.
    let mut f = wp_docx::blank().unwrap();
    let w = f.doc.w_prefix.clone();
    let mut ed = Editor::new();
    ed.sel = Selection::caret(Editor::first_pos(&f.doc));
    ed.insert(&mut f.doc, "Read the docs & more. ").unwrap();
    assert!(f.ensure_style("Hyperlink"));
    ed.sel = Selection {
        anchor: Pos::body(0, 9),
        focus: Pos::body(0, 13),
    };
    let id = f.add_hyperlink("https://example.com/docs?a=1&b=2");
    ed.set_link(&mut f.doc, Some(link_tag(&w, Some(&id), None)), "")
        .unwrap();
    ed.sel = Selection::caret(Editor::last_pos(&f.doc));
    let id = f.add_hyperlink("mailto:someone@example.com");
    ed.set_link(
        &mut f.doc,
        Some(link_tag(&w, Some(&id), None)),
        "someone@example.com",
    )
    .unwrap();
    f.save_as(out.join("links-new.docx")).unwrap();

    // Links in an existing document: link the first word, then remove an inserted link again.
    let mut f = wp_docx::open(&existing).unwrap();
    let w = f.doc.w_prefix.clone();
    f.ensure_style("Hyperlink");
    let mut ed = Editor::new();
    let start = Editor::first_pos(&f.doc);
    ed.sel = Editor::word_at(&f.doc, start);
    let id = f.add_hyperlink("https://www.rust-lang.org/");
    ed.set_link(&mut f.doc, Some(link_tag(&w, Some(&id), None)), "")
        .unwrap();
    ed.sel = Selection::caret(Editor::last_pos(&f.doc));
    ed.set_link(&mut f.doc, Some(link_tag(&w, Some(&id), None)), "temp")
        .unwrap();
    ed.set_link(&mut f.doc, None, "").unwrap();
    f.save_as(out.join("links-existing.docx")).unwrap();

    // Comments: a new comments part in a blank document (one comment across two paragraphs).
    let mut f = wp_docx::blank().unwrap();
    let mut ed = Editor::new();
    ed.sel = Selection::caret(Editor::first_pos(&f.doc));
    ed.insert(&mut f.doc, "First paragraph & more.").unwrap();
    ed.split(&mut f.doc).unwrap();
    ed.insert(&mut f.doc, "Second paragraph.").unwrap();
    ed.sel = Selection {
        anchor: Pos::body(0, 6),
        focus: Pos::body(1, 6),
    };
    let id = f.add_comment(
        "ox tester",
        "OT",
        "2026-10-14T12:00:00Z",
        "Spans <two> paragraphs\nand has two lines",
    );
    ed.anchor_comment(&mut f.doc, id).unwrap();
    f.save_as(out.join("comments-new.docx")).unwrap();

    // Comments in a document that has them (torture.docx): add one, delete Word's own.
    if let Ok(mut f) = wp_docx::open(existing.with_file_name("torture.docx")) {
        let mut ed = Editor::new();
        let start = Editor::first_pos(&f.doc);
        ed.sel = Editor::word_at(&f.doc, start);
        let id = f.add_comment(
            "ox tester",
            "OT",
            "2026-10-14T12:00:00Z",
            "Added by ox-office",
        );
        ed.anchor_comment(&mut f.doc, id).unwrap();
        let old: Vec<i64> = wp_edit::comment_anchors(&f.doc)
            .iter()
            .map(|a| a.id)
            .filter(|i| *i != id)
            .collect();
        for i in old {
            ed.remove_comment(&mut f.doc, i).unwrap();
            f.delete_comment(i);
        }
        f.save_as(out.join("comments-existing.docx")).unwrap();
    }

    for name in ["links-new.docx", "links-existing.docx"] {
        let again = wp_docx::open(out.join(name)).unwrap();
        let n: usize = again
            .doc
            .body
            .iter()
            .filter_map(|b| match b {
                wp_model::Block::Para(p) => Some(p.links(&again.doc.w_prefix).len()),
                _ => None,
            })
            .sum();
        println!("{name}: {n} links, {} targets", again.doc.hyperlinks.len());
    }
}
