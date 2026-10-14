//! Track changes: recording edits as revisions, and accepting or rejecting them.

use std::cell::Cell;

use wp_model::{
    Block, Document, MarkFate, OBJECT, ObjectKind, Paragraph, Raw, RevKind, rev_mark, rev_tag,
};

use crate::nav::{container, para, para_mut, paras_between, sibling};
use crate::{Change, Editor, Kind, Selection};

/// Who and when, for recorded revisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracking {
    pub author: String,
    /// ISO 8601 (`2026-10-14T12:00:00Z`).
    pub date: String,
}

/// Makes revision start tags with fresh ids.
struct Tags<'a> {
    w: String,
    t: &'a Tracking,
    next: &'a Cell<u32>,
}

impl Tags<'_> {
    fn id(&self) -> u32 {
        let id = self.next.get();
        self.next.set(id + 1);
        id
    }
    fn tag(&self, kind: &str) -> Raw {
        rev_tag(&self.w, kind, self.id(), &self.t.author, &self.t.date)
    }
    fn mark(&self, kind: &str) -> Vec<u8> {
        rev_mark(&self.w, kind, self.id(), &self.t.author, &self.t.date)
    }
}

/// Whether the character before `offset` is tracked deleted text.
fn deleted_before(p: &Paragraph, offset: usize) -> bool {
    p.objects()
        .any(|(at, k)| at + OBJECT.len_utf8() == offset && matches!(k, ObjectKind::Deleted { .. }))
}

fn deleted_at(p: &Paragraph, offset: usize) -> bool {
    p.objects()
        .any(|(at, k)| at == offset && matches!(k, ObjectKind::Deleted { .. }))
}

/// Accepts or rejects every revision in `blocks` (recursing into tables). Returns whether
/// anything changed.
fn resolve_blocks(blocks: &mut Vec<Block>, accept: bool, w: &str) -> bool {
    let mut changed = false;
    let mut i = 0;
    while i < blocks.len() {
        match &mut blocks[i] {
            Block::Para(p) => {
                if p.has_revisions(w) {
                    changed = true;
                    if p.resolve_revisions(accept, w) == MarkFate::MergeWithNext
                        && let Some(Block::Para(_)) = blocks.get(i + 1)
                    {
                        // The mark goes: the text joins the next paragraph, which keeps its
                        // own paragraph formatting.
                        let Block::Para(mut next) = blocks.remove(i + 1) else {
                            unreachable!()
                        };
                        next.resolve_revisions(accept, w);
                        if let Block::Para(p) = &mut blocks[i] {
                            let (ppr, props, mark, mark_raw, section) = (
                                next.ppr_raw.take(),
                                next.props.clone(),
                                next.mark_props.clone(),
                                next.mark_rpr_raw.clone(),
                                next.section.take(),
                            );
                            p.append(next);
                            p.ppr_raw = ppr;
                            p.props = props;
                            p.mark_props = mark;
                            p.mark_rpr_raw = mark_raw;
                            p.section = section;
                        }
                        continue; // the merged paragraph may end in a deleted mark too
                    }
                }
            }
            Block::Table(t) => {
                let mut any = false;
                for c in t.rows.iter_mut().flat_map(|r| &mut r.cells) {
                    any |= resolve_blocks(&mut c.blocks, accept, w);
                }
                if any {
                    t.source = None;
                    changed = true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    changed
}

fn any_revisions(blocks: &[Block], w: &str) -> bool {
    blocks.iter().any(|b| match b {
        Block::Para(p) => p.has_revisions(w),
        Block::Table(t) => t
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .any(|c| any_revisions(&c.blocks, w)),
        _ => false,
    })
}

impl Editor {
    /// Marks the selection deleted (inside an edit closure).
    fn delete_selection_tracked(doc: &mut Document, sel: &mut Selection, tags: &Tags<'_>) {
        let (a, b) = sel.ordered();
        if a == b {
            return;
        }
        for p in paras_between(doc, a, b) {
            let Some(x) = para_mut(doc, p) else { continue };
            let s = if p.same_para(&a) { a.offset } else { 0 };
            let e = if p.same_para(&b) {
                b.offset
            } else {
                x.text.len()
            };
            x.delete_tracked(s.min(e)..e, || tags.tag("del"), &tags.w);
            if !p.same_para(&b) && x.mark_revision(&tags.w) != Some(RevKind::Inserted) {
                x.set_mark_revision(&tags.w, "del", Some(tags.mark("del")));
            }
        }
        *sel = Selection::caret(a);
    }

    pub(crate) fn insert_tracked_text(&mut self, doc: &mut Document, text: &str) -> Option<Change> {
        let next = Cell::new(self.rev_id);
        let range = self.sel_range();
        let kind = if self.sel.is_empty() && !text.contains('\n') {
            Kind::Typing
        } else {
            Kind::Other
        };
        let tracking = self.tracking.clone()?;
        let w = doc.w_prefix.clone();
        let change = self.edit(doc, range, kind, |doc, sel| {
            let tags = Tags {
                w: w.clone(),
                t: &tracking,
                next: &next,
            };
            Self::delete_selection_tracked(doc, sel, &tags);
            let mut at = sel.focus;
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    // The first half gets the new (inserted) paragraph mark; the second keeps
                    // the original one.
                    let left = at;
                    match Self::split_at(doc, at, &w) {
                        Some(p) => at = p,
                        None => break,
                    }
                    if let Some(x) = para_mut(doc, left) {
                        x.set_mark_revision(&w, "ins", Some(tags.mark("ins")));
                    }
                }
                let Some(p) = para_mut(doc, at) else { break };
                p.insert_tracked(at.offset, line, tags.tag("ins"), &w);
                at.offset += line.len();
            }
            *sel = Selection::caret(at);
        });
        self.rev_id = next.get();
        Some(change)
    }

    pub(crate) fn split_tracked(&mut self, doc: &mut Document) -> Option<Change> {
        let next = Cell::new(self.rev_id);
        let tracking = self.tracking.clone()?;
        let w = doc.w_prefix.clone();
        let change = self.edit(doc, self.sel_range(), Kind::Other, |doc, sel| {
            let tags = Tags {
                w: w.clone(),
                t: &tracking,
                next: &next,
            };
            Self::delete_selection_tracked(doc, sel, &tags);
            let left = sel.focus;
            if let Some(p) = Self::split_at(doc, left, &w) {
                *sel = Selection::caret(p);
                if let Some(x) = para_mut(doc, left) {
                    x.set_mark_revision(&w, "ins", Some(tags.mark("ins")));
                }
            }
        });
        self.rev_id = next.get();
        Some(change)
    }

    pub(crate) fn delete_tracked(&mut self, doc: &mut Document, forward: bool) -> Option<Change> {
        let next = Cell::new(self.rev_id);
        let result = self.delete_tracked_inner(doc, forward, &next);
        self.rev_id = next.get();
        result
    }

    fn delete_tracked_inner(
        &mut self,
        doc: &mut Document,
        forward: bool,
        next: &Cell<u32>,
    ) -> Option<Change> {
        let w = doc.w_prefix.clone();
        let tracking = self.tracking.clone()?;
        let tags = Tags {
            w: w.clone(),
            t: &tracking,
            next,
        };
        if !self.sel.is_empty() {
            para(doc, self.sel.anchor)?;
            para(doc, self.sel.focus)?;
            return Some(self.edit(doc, self.sel_range(), Kind::Other, |doc, sel| {
                Self::delete_selection_tracked(doc, sel, &tags)
            }));
        }
        let p = self.sel.focus;
        let cur = para(doc, p)?;
        let text_len = cur.text.len();
        let (blocks, idx) = container(doc, p)?;
        // Already-deleted text is stepped over.
        if !forward && deleted_before(cur, p.offset) {
            self.sel = Selection::caret(p.at(p.offset - OBJECT.len_utf8()));
            return None;
        }
        if forward && deleted_at(cur, p.offset) {
            self.sel = Selection::caret(p.at(p.offset + OBJECT.len_utf8()));
            return None;
        }
        if !forward && p.offset == 0 {
            // Backspace at a paragraph start deletes the previous paragraph's mark.
            let prev = idx.checked_sub(1)?;
            let Block::Para(prev_p) = blocks.get(prev)? else {
                return None;
            };
            let prev_len = prev_p.text.len();
            let to = sibling(p, prev, prev_len);
            let range = to.block..p.block + 1;
            return Some(self.edit(doc, range, Kind::Other, |doc, sel| {
                if let Some(x) = para_mut(doc, to)
                    && x.mark_revision(&w).is_none()
                {
                    x.set_mark_revision(&w, "del", Some(tags.mark("del")));
                }
                *sel = Selection::caret(to);
            }));
        }
        if forward && p.offset >= text_len {
            let Block::Para(_) = blocks.get(idx + 1)? else {
                return None;
            };
            let to = sibling(p, idx + 1, 0);
            return Some(
                self.edit(doc, p.block..to.block + 1, Kind::Other, |doc, sel| {
                    if let Some(x) = para_mut(doc, p)
                        && x.mark_revision(&w).is_none()
                    {
                        x.set_mark_revision(&w, "del", Some(tags.mark("del")));
                    }
                    *sel = Selection::caret(to);
                }),
            );
        }
        let other = if forward {
            Self::next_grapheme(doc, p)
        } else {
            Self::prev_grapheme(doc, p)
        };
        if !other.same_para(&p) {
            return None;
        }
        let range = if forward {
            p.offset..other.offset
        } else {
            other.offset..p.offset
        };
        Some(
            self.edit(doc, p.block..p.block + 1, Kind::Typing, |doc, sel| {
                if let Some(x) = para_mut(doc, p) {
                    let end = x.delete_tracked(range.clone(), || tags.tag("del"), &w);
                    let caret = if forward { end } else { range.start };
                    *sel = Selection::caret(p.at(caret));
                }
            }),
        )
    }

    /// Whether the document has tracked changes in its editable text.
    pub fn has_revisions(doc: &Document) -> bool {
        any_revisions(&doc.body, &doc.w_prefix)
    }

    /// Accepts (or rejects) every tracked change in the document, in one undo step.
    pub fn resolve_all(&mut self, doc: &mut Document, accept: bool) -> Option<Change> {
        if !Self::has_revisions(doc) {
            return None;
        }
        let w = doc.w_prefix.clone();
        let n = doc.body.len();
        Some(self.edit(doc, 0..n, Kind::Other, |doc, sel| {
            resolve_blocks(&mut doc.body, accept, &w);
            *sel = Selection::caret(Editor::first_pos(doc));
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Pos;
    use crate::tests::{doc, texts};

    fn tracking() -> Option<Tracking> {
        Some(Tracking {
            author: "Tester".into(),
            date: "2026-10-14T00:00:00Z".into(),
        })
    }

    #[test]
    fn records_and_resolves() {
        let mut d = doc(&["Hello world.", "Second."]);
        let mut e = Editor::new();
        e.tracking = tracking();
        e.sel = Selection::caret(Pos::body(0, 5));
        e.insert(&mut d, ",").unwrap();
        e.insert(&mut d, " dear").unwrap();
        assert_eq!(texts(&d)[0], "Hello, dear world.");
        // Backspace over "world" (5 graphemes) marks it deleted.
        e.sel = Selection::caret(Pos::body(0, 17));
        for _ in 0..5 {
            e.delete(&mut d, false);
        }
        assert_eq!(texts(&d)[0].matches('\u{fffc}').count(), 5);
        // Join with the next paragraph (tracked mark deletion).
        let end = texts(&d)[0].len();
        e.sel = Selection::caret(Pos::body(0, end));
        e.delete(&mut d, true).unwrap();
        assert!(Editor::has_revisions(&d));

        let mut accepted = d.clone();
        Editor::new().resolve_all(&mut accepted, true).unwrap();
        assert_eq!(texts(&accepted), ["Hello, dear .Second."]);
        let mut rejected = d.clone();
        Editor::new().resolve_all(&mut rejected, false).unwrap();
        assert_eq!(texts(&rejected), ["Hello world.", "Second."]);
        assert!(!Editor::has_revisions(&rejected));
    }
}
