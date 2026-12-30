//! Comment anchors: where each comment sits in the text, adding and removing them.

use std::collections::HashMap;

use wp_model::{Block, CommentMark, Document, Paragraph, comment_mark};

use crate::nav::{next_para, para, para_mut};
use crate::{Change, Editor, Kind, Pos};

/// Where a comment applies: `start..end` (equal for a point comment).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommentAnchor {
    pub id: i64,
    pub start: Pos,
    pub end: Pos,
}

/// Anchors of every comment in editable text, ordered by start.
pub fn comment_anchors(doc: &Document) -> Vec<CommentAnchor> {
    let mut starts: HashMap<i64, Pos> = HashMap::new();
    let mut out: Vec<CommentAnchor> = Vec::new();
    let mut cur = Some(Editor::first_pos(doc));
    while let Some(p) = cur {
        if let Some(x) = para(doc, p) {
            let mut at = 0usize;
            for c in &x.children {
                if let Some((mark, id)) = comment_mark(c) {
                    let here = p.at(at);
                    match mark {
                        CommentMark::Start => {
                            starts.insert(id, here);
                        }
                        CommentMark::End => out.push(CommentAnchor {
                            id,
                            start: starts.remove(&id).unwrap_or(here),
                            end: here,
                        }),
                        CommentMark::Reference => {
                            if !out.iter().any(|a| a.id == id) {
                                out.push(CommentAnchor {
                                    id,
                                    start: starts.remove(&id).unwrap_or(here),
                                    end: here,
                                });
                            }
                        }
                    }
                }
                at += c.text_len() as usize;
            }
        }
        cur = next_para(doc, p);
    }
    out.sort_by_key(|a| (a.start, a.id));
    out
}

/// Calls `f` on every paragraph of a body block (and its table cells), clearing the table's
/// verbatim source when a cell paragraph changes. Read-only groups are skipped.
fn each_para_mut(b: &mut Block, f: &mut impl FnMut(&mut Paragraph) -> bool) {
    match b {
        Block::Para(p) => {
            f(p);
        }
        Block::Table(t) => {
            let mut changed = false;
            for c in t.rows.iter_mut().flat_map(|r| &mut r.cells) {
                for cb in &mut c.blocks {
                    if let Block::Para(p) = cb {
                        changed |= f(p);
                    }
                }
            }
            if changed {
                t.source = None;
            }
        }
        _ => {}
    }
}

impl Editor {
    /// Whether [`Editor::anchor_comment`] can anchor a comment here. Ask before adding the
    /// comment to the file.
    pub fn can_comment(&self, doc: &Document) -> bool {
        Self::lacks_paragraph(doc) || self.sel_editable(doc)
    }

    /// Anchors comment `id` on the selection (a point comment for a caret).
    pub fn anchor_comment(&mut self, doc: &mut Document, id: i64) -> Option<Change> {
        if Self::lacks_paragraph(doc) {
            return self.with_paragraph(doc, |e, doc| e.anchor_comment(doc, id));
        }
        if !self.sel_editable(doc) {
            return None;
        }
        let (a, b) = self.sel.ordered();
        let w = doc.w_prefix.clone();
        Some(self.edit(doc, a.block..b.block + 1, Kind::Other, |doc, _| {
            if a.same_para(&b) {
                if let Some(x) = para_mut(doc, a) {
                    x.mark_comment(id, Some(a.offset), Some(b.offset), &w);
                }
            } else {
                if let Some(x) = para_mut(doc, b) {
                    x.mark_comment(id, None, Some(b.offset), &w);
                }
                if let Some(x) = para_mut(doc, a) {
                    x.mark_comment(id, Some(a.offset), None, &w);
                }
            }
        }))
    }

    /// Removes comment `id`'s anchors from the text.
    pub fn remove_comment(&mut self, doc: &mut Document, id: i64) -> Option<Change> {
        let anchors: Vec<_> = comment_anchors(doc)
            .into_iter()
            .filter(|a| a.id == id)
            .collect();
        let first = anchors.iter().map(|a| a.start.block).min()?;
        let last = anchors.iter().map(|a| a.end.block).max()?;
        Some(self.edit(doc, first..last + 1, Kind::Other, |doc, _| {
            for b in &mut doc.body[first..=last] {
                each_para_mut(b, &mut |p| p.unmark_comment(id));
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Selection;
    use crate::tests::doc;

    #[test]
    fn anchor_and_remove() {
        let mut d = doc(&["First paragraph.", "Second one here."]);
        let mut e = Editor::new();
        e.sel = Selection {
            anchor: Pos::body(0, 6),
            focus: Pos::body(1, 6),
        };
        e.anchor_comment(&mut d, 3).unwrap();
        e.sel = Selection::caret(Pos::body(1, 0));
        e.anchor_comment(&mut d, 4).unwrap();
        let a = comment_anchors(&d);
        assert_eq!(a.len(), 2);
        assert_eq!(
            (a[0].id, a[0].start, a[0].end),
            (3, Pos::body(0, 6), Pos::body(1, 6))
        );
        assert_eq!(
            (a[1].id, a[1].start, a[1].end),
            (4, Pos::body(1, 0), Pos::body(1, 0))
        );
        e.remove_comment(&mut d, 3).unwrap();
        assert_eq!(comment_anchors(&d).len(), 1);
        e.undo(&mut d).unwrap();
        assert_eq!(comment_anchors(&d).len(), 2);
    }
}
