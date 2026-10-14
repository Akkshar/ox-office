//! Applies every formatting feature to documents and saves them, for checking in Word:
//! headings, bold/italic/underline/colour/size/font/highlight, alignment, line spacing,
//! bullets, numbering, indent and an inserted picture.
//!
//!     cargo run -p wp-docx --example format_save -- <out dir> <picture.png> a.docx ... [--blank]

use std::path::PathBuf;

use wp_edit::{Editor, Pos, Selection};
use wp_model::{Align, Block, ParaEdit, RunEdit};

fn paragraphs(doc: &wp_model::Document) -> Vec<usize> {
    doc.body
        .iter()
        .enumerate()
        .filter(|(_, b)| matches!(b, Block::Para(p) if !p.text.trim().is_empty()))
        .map(|(i, _)| i)
        .collect()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(
        args.next()
            .expect("usage: format_save <out dir> <picture> files... [--blank]"),
    );
    let picture = std::fs::read(args.next().expect("picture path")).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let mut inputs: Vec<Option<PathBuf>> = Vec::new();
    for a in args {
        inputs.push(if a == "--blank" {
            None
        } else {
            Some(PathBuf::from(a))
        });
    }
    for input in inputs {
        let (mut f, name) = match &input {
            Some(p) => (
                wp_docx::open(p).unwrap(),
                p.file_name().unwrap().to_string_lossy().into_owned(),
            ),
            None => {
                let mut f = wp_docx::blank().unwrap();
                let mut ed = Editor::new();
                ed.sel = Selection::caret(Editor::first_pos(&f.doc));
                ed.insert(&mut f.doc, "Title line\nFirst body paragraph with some words to format.\nSecond paragraph.\nThird paragraph.\nFourth paragraph.").unwrap();
                (f, "blank.docx".to_owned())
            }
        };
        let mut ed = Editor::new();
        let paras = paragraphs(&f.doc);
        let caret = |b: usize| {
            Selection::caret(Pos {
                cell: None,
                block: b,
                offset: 0,
            })
        };

        // Heading on the first paragraph.
        assert!(f.ensure_style("Heading1"));
        ed.sel = caret(paras[0]);
        ed.format_paragraphs(&mut f.doc, ParaEdit::Style("Heading1".into()))
            .unwrap();

        // Character formatting on words of the second paragraph.
        let p1 = paras[1];
        let edits = [
            RunEdit::Bold(true),
            RunEdit::Italic(true),
            RunEdit::Underline(true),
            RunEdit::Color(Some(0xC00000)),
            RunEdit::Size(16.0),
            RunEdit::Font("Georgia".into()),
            RunEdit::Highlight(Some("yellow".into())),
        ];
        for (i, e) in edits.into_iter().enumerate() {
            let Block::Para(p) = &f.doc.body[p1] else {
                unreachable!()
            };
            let starts: Vec<usize> = p.text.split_word_bound_indices_simple();
            if let (Some(&s), Some(&e2)) = (starts.get(i * 2), starts.get(i * 2 + 1)) {
                ed.sel = Selection {
                    anchor: Pos {
                        cell: None,
                        block: p1,
                        offset: s,
                    },
                    focus: Pos {
                        cell: None,
                        block: p1,
                        offset: e2,
                    },
                };
                ed.format_runs(&mut f.doc, e).unwrap();
            }
        }
        ed.sel = caret(p1);
        ed.format_paragraphs(&mut f.doc, ParaEdit::Align(Align::Center))
            .unwrap();
        ed.format_paragraphs(&mut f.doc, ParaEdit::LineSpacing(1.5))
            .unwrap();

        // Bullets and numbering, indent.
        if paras.len() > 3 {
            let bullets = f.ensure_list(true);
            ed.sel = Selection {
                anchor: Pos {
                    cell: None,
                    block: paras[2],
                    offset: 0,
                },
                focus: Pos {
                    cell: None,
                    block: paras[3],
                    offset: 0,
                },
            };
            ed.format_paragraphs(&mut f.doc, ParaEdit::Numbering(Some(bullets)))
                .unwrap();
        }
        if paras.len() > 4 {
            let numbers = f.ensure_list(false);
            ed.sel = caret(paras[4]);
            ed.format_paragraphs(&mut f.doc, ParaEdit::Numbering(Some(numbers)))
                .unwrap();
        }

        // Typed text with pending formatting.
        ed.sel = Selection::caret(Pos {
            cell: None,
            block: p1,
            offset: 0,
        });
        ed.format_runs(&mut f.doc, RunEdit::Bold(true));
        ed.insert(&mut f.doc, "NEW ").unwrap();

        // A picture at the end of the second paragraph.
        let width = f.doc.final_section.content_width();
        let (xml, kind) = f.add_picture(picture.clone(), "png", width).unwrap();
        let Block::Para(p) = &f.doc.body[p1] else {
            unreachable!()
        };
        ed.sel = Selection::caret(Pos {
            cell: None,
            block: p1,
            offset: p.text.len(),
        });
        ed.insert_object(&mut f.doc, std::sync::Arc::from(xml), kind)
            .unwrap();

        let path = out.join(format!("formatted-{name}"));
        f.save_as(&path).unwrap();
        // Reopen and check what we wrote parses back.
        let back = wp_docx::open(&path).unwrap();
        let Block::Para(h) = &back.doc.body[paras[0]] else {
            unreachable!()
        };
        println!(
            "{name:<22} heading style: {:?} | styles has Heading1: {} | lists: {} | images: {}",
            h.props.style,
            back.doc.styles.styles.contains_key("Heading1"),
            back.doc.numbering.instances.len(),
            back.doc.image_parts.len()
        );
    }
}

/// Word boundaries without the unicode-segmentation crate: start and end of each word.
trait Words {
    fn split_word_bound_indices_simple(&self) -> Vec<usize>;
}

impl Words for String {
    fn split_word_bound_indices_simple(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let mut in_word = false;
        for (i, c) in self.char_indices() {
            let w = c.is_alphanumeric();
            if w != in_word {
                out.push(i);
                in_word = w;
            }
        }
        if in_word {
            out.push(self.len());
        }
        out
    }
}
