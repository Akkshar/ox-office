//! Editing operations, selection model and undo for Word documents.
//!
//! A [`Pos`] addresses an editable paragraph — a body paragraph, or a paragraph directly inside a
//! cell of an (editable) body-level table — plus a byte offset in its text. Every operation
//! records an undo step as "body blocks `start..start + n` were replaced" with clones of the
//! blocks before and after; paragraphs share their verbatim XML through `Arc`, so clones are
//! cheap. Operations return a [`Change`] so layout can update just the affected blocks.

use std::ops::Range;
use std::time::{Duration, Instant};

use wp_model::{Block, Document, Paragraph, RunEdit};

mod comments;
mod link;
mod nav;
mod ops;
mod search;
mod table;
mod track;

pub use comments::{CommentAnchor, comment_anchors};
pub use link::link_at;
pub use nav::{para, paras_between};
pub use search::find_all;
pub use table::TableOp;
pub use track::Tracking;

/// A paragraph inside a table cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct CellRef {
    pub row: usize,
    pub col: usize,
    /// Index of the paragraph among the cell's blocks.
    pub para: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Pos {
    /// Body block: the paragraph itself, or the table containing the cell.
    pub block: usize,
    pub cell: Option<CellRef>,
    pub offset: usize,
}

impl Pos {
    pub fn body(block: usize, offset: usize) -> Self {
        Pos {
            block,
            cell: None,
            offset,
        }
    }

    /// Same paragraph (ignoring the offset).
    pub fn same_para(&self, other: &Pos) -> bool {
        self.block == other.block && self.cell == other.cell
    }

    pub fn at(self, offset: usize) -> Self {
        Pos { offset, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Selection {
    pub anchor: Pos,
    pub focus: Pos,
}

impl Selection {
    pub fn caret(p: Pos) -> Self {
        Selection {
            anchor: p,
            focus: p,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }
    pub fn ordered(&self) -> (Pos, Pos) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }
}

/// Body blocks `start..start + old_len` were replaced by `start..start + new_len`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub start: usize,
    pub old_len: usize,
    pub new_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Typing,
    Other,
}

struct Step {
    start: usize,
    before: Vec<wp_model::Block>,
    after: Vec<wp_model::Block>,
    sel_before: Selection,
    sel_after: Selection,
    kind: Kind,
    at: Instant,
}

pub struct Editor {
    pub sel: Selection,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Undo depth at the last save; `None` if the saved state is no longer reachable.
    saved_at: Option<usize>,
    /// Formatting chosen with an empty selection, applied to the next typed text.
    pending: Vec<RunEdit>,
    /// Record edits as tracked changes (by this author).
    pub tracking: Option<Tracking>,
    /// Next revision id for recorded changes.
    rev_id: u32,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new()
    }
}

impl Editor {
    pub fn new() -> Self {
        Editor {
            sel: Selection::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            saved_at: Some(0),
            pending: Vec::new(),
            tracking: None,
            rev_id: 900_000,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_at != Some(self.undo.len())
    }

    pub fn mark_saved(&mut self) {
        self.saved_at = Some(self.undo.len());
    }

    /// Marks the document changed by something outside the undo history (e.g. a package-level
    /// addition), so it counts as unsaved.
    pub fn mark_dirty(&mut self) {
        self.saved_at = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Whether the body holds nothing the caret could be in. The format allows that.
    pub(crate) fn lacks_paragraph(doc: &Document) -> bool {
        doc.body.iter().all(|b| matches!(b, Block::Raw(_)))
    }

    /// Runs an edit on a document that [lacks a paragraph](Self::lacks_paragraph): adds an empty
    /// one at the end and puts the caret there. It belongs to the edit's undo step, so the
    /// document stays as it was if nothing is edited, and gets back there with one undo.
    pub(crate) fn with_paragraph(
        &mut self,
        doc: &mut Document,
        edit: impl FnOnce(&mut Self, &mut Document) -> Option<Change>,
    ) -> Option<Change> {
        let sel = self.sel;
        let tag = format!("<{}:p>", doc.w_prefix).into_bytes();
        self.sel = Selection::caret(Pos::body(doc.body.len(), 0));
        doc.body.push(Block::Para(Paragraph::empty(tag.into())));
        let Some(change) = edit(self, doc) else {
            doc.body.pop();
            self.sel = sel;
            return None;
        };
        if let Some(step) = self.undo.last_mut() {
            step.before.clear();
            step.sel_before = sel;
        }
        Some(Change {
            old_len: 0,
            ..change
        })
    }

    /// Runs `f` over body blocks `range`, recording an undo step.
    fn edit(
        &mut self,
        doc: &mut Document,
        range: Range<usize>,
        kind: Kind,
        f: impl FnOnce(&mut Document, &mut Selection),
    ) -> Change {
        let total = doc.body.len();
        let before = doc.body[range.clone()].to_vec();
        let sel_before = self.sel;
        f(doc, &mut self.sel);
        let new_len = range.len() + doc.body.len() - total;
        let after = doc.body[range.start..range.start + new_len].to_vec();
        let now = Instant::now();
        // Coalesce consecutive typing in one paragraph into a single undo step.
        let coalesce = kind == Kind::Typing
            && self.saved_at != Some(self.undo.len())
            && self.undo.last().is_some_and(|s| {
                s.kind == Kind::Typing
                    && s.start == range.start
                    && s.after.len() == 1
                    && range.len() == 1
                    && new_len == 1
                    && s.sel_after == sel_before
                    && now.duration_since(s.at) < Duration::from_secs(2)
            });
        if coalesce {
            let s = self.undo.last_mut().unwrap();
            s.after = after;
            s.sel_after = self.sel;
            s.at = now;
        } else {
            if self.saved_at.is_some_and(|d| d > self.undo.len()) {
                self.saved_at = None;
            }
            self.undo.push(Step {
                start: range.start,
                before,
                after,
                sel_before,
                sel_after: self.sel,
                kind,
                at: now,
            });
        }
        self.redo.clear();
        Change {
            start: range.start,
            old_len: range.len(),
            new_len,
        }
    }

    pub fn undo(&mut self, doc: &mut Document) -> Option<Change> {
        let step = self.undo.pop()?;
        let n = step.after.len();
        doc.body
            .splice(step.start..step.start + n, step.before.iter().cloned());
        self.sel = step.sel_before;
        let change = Change {
            start: step.start,
            old_len: n,
            new_len: step.before.len(),
        };
        self.redo.push(step);
        Some(change)
    }

    pub fn redo(&mut self, doc: &mut Document) -> Option<Change> {
        let step = self.redo.pop()?;
        let n = step.before.len();
        doc.body
            .splice(step.start..step.start + n, step.after.iter().cloned());
        self.sel = step.sel_after;
        let change = Change {
            start: step.start,
            old_len: n,
            new_len: step.after.len(),
        };
        self.undo.push(step);
        Some(change)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::*;
    use wp_model::{Block, Child, Paragraph, RunProps};

    pub fn doc(paras: &[&str]) -> Document {
        let mut d = Document {
            w_prefix: "w".into(),
            ..Default::default()
        };
        for t in paras {
            let mut p = Paragraph::empty(Arc::from(&b"<w:p>"[..]));
            p.text = (*t).into();
            p.children = vec![Child::Run {
                len: t.len() as u32,
                props: Arc::new(RunProps::default()),
                rpr_raw: None,
            }];
            d.body.push(Block::Para(p));
        }
        d
    }

    pub fn texts(d: &Document) -> Vec<String> {
        d.body
            .iter()
            .map(|b| {
                if let Block::Para(p) = b {
                    p.text.clone()
                } else {
                    "<tbl>".into()
                }
            })
            .collect()
    }

    #[test]
    fn type_enter_backspace_and_undo() {
        let mut d = doc(&["hello", "world"]);
        let mut e = Editor::new();
        e.sel = Selection::caret(Pos::body(0, 5));
        e.insert(&mut d, "!").unwrap();
        e.insert(&mut d, "!").unwrap();
        assert_eq!(texts(&d), ["hello!!", "world"]);
        e.split(&mut d).unwrap();
        assert_eq!(texts(&d), ["hello!!", "", "world"]);
        e.delete(&mut d, false).unwrap(); // merge back
        assert_eq!(texts(&d), ["hello!!", "world"]);
        assert!(e.is_dirty());
        e.undo(&mut d).unwrap();
        e.undo(&mut d).unwrap();
        e.undo(&mut d).unwrap(); // both "!" were one coalesced step
        assert_eq!(texts(&d), ["hello", "world"]);
        assert!(!e.is_dirty());
        e.redo(&mut d).unwrap();
        assert_eq!(texts(&d), ["hello!!", "world"]);
    }

    #[test]
    fn delete_selection_across_paragraphs_and_paste_lines() {
        let mut d = doc(&["abc", "def", "ghi"]);
        let mut e = Editor::new();
        e.sel = Selection {
            anchor: Pos::body(2, 1),
            focus: Pos::body(0, 1),
        };
        assert_eq!(e.selected_text(&d), "bc\r\ndef\r\ng");
        e.insert(&mut d, "X\r\nY").unwrap();
        assert_eq!(texts(&d), ["aX", "Yhi"]);
        assert_eq!(e.sel.focus, Pos::body(1, 1));
    }

    #[test]
    fn graphemes_and_words() {
        let d = doc(&["a\u{301}b cd"]);
        assert_eq!(Editor::next_grapheme(&d, Pos::body(0, 0)).offset, 3); // a + combining acute
        assert_eq!(Editor::word_step(&d, Pos::body(0, 0), true).offset, 5);
        let w = Editor::word_at(&d, Pos::body(0, 6));
        assert_eq!((w.anchor.offset, w.focus.offset), (5, 7));
    }

    #[test]
    fn format_selection_pending_and_undo() {
        let mut d = doc(&["hello world", "second"]);
        let mut e = Editor::new();
        e.sel = Selection {
            anchor: Pos::body(0, 6),
            focus: Pos::body(1, 3),
        };
        e.format_runs(&mut d, RunEdit::Bold(true)).unwrap();
        let bold_at = |d: &Document, b: usize, o: usize| {
            para(d, Pos::body(b, 0)).unwrap().run_format_at(o).0.bold
        };
        assert_eq!(bold_at(&d, 0, 3), None);
        assert_eq!(bold_at(&d, 0, 8), Some(true));
        assert_eq!(bold_at(&d, 1, 2), Some(true));
        assert_eq!(bold_at(&d, 1, 5), None);
        e.undo(&mut d).unwrap();
        assert_eq!(bold_at(&d, 0, 8), None);

        // Pending: Ctrl+I with a caret, then type.
        e.sel = Selection::caret(Pos::body(1, 6));
        assert!(e.format_runs(&mut d, RunEdit::Italic(true)).is_none());
        e.insert(&mut d, "X").unwrap();
        let p = para(&d, Pos::body(1, 0)).unwrap();
        assert_eq!(p.text, "secondX");
        assert_eq!(p.run_format_at(7).0.italic, Some(true));
        assert_eq!(p.run_format_at(3).0.italic, None);
        assert!(e.pending().is_empty());

        e.sel = Selection::caret(Pos::body(0, 0));
        e.format_paragraphs(&mut d, wp_model::ParaEdit::Align(wp_model::Align::Center))
            .unwrap();
        assert_eq!(
            para(&d, Pos::body(0, 0)).unwrap().props.align,
            Some(wp_model::Align::Center)
        );
    }
}
