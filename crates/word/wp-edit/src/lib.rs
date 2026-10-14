//! Editing operations, selection model and undo for Word documents.
//!
//! Positions address body paragraphs by block index plus a byte offset. Every operation records
//! an undo step as "body blocks `start..start + n` were replaced" with clones of the blocks
//! before and after; paragraphs share their verbatim XML through `Arc`, so clones are cheap.
//! Operations return a [`Change`] so layout can update just the affected blocks.

use std::ops::Range;
use std::time::{Duration, Instant};

use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

use wp_model::{
    Block, Document, ObjectKind, ParaEdit, Paragraph, Raw, RunEdit, RunProps, edit_run_props,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Pos {
    pub block: usize,
    pub offset: usize,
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
    before: Vec<Block>,
    after: Vec<Block>,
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
}

impl Default for Editor {
    fn default() -> Self {
        Self::new()
    }
}

fn para(doc: &Document, block: usize) -> Option<&Paragraph> {
    match doc.body.get(block)? {
        Block::Para(p) => Some(p),
        _ => None,
    }
}

fn para_mut(doc: &mut Document, block: usize) -> &mut Paragraph {
    match &mut doc.body[block] {
        Block::Para(p) => p,
        _ => panic!("block {block} is not a paragraph"),
    }
}

/// Removes control characters that can't be stored as-is; keeps tabs, line and page breaks.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}'))
        .filter(|c| *c != '\u{fffc}')
        .collect()
}

impl Editor {
    pub fn new() -> Self {
        Editor {
            sel: Selection::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            saved_at: Some(0),
            pending: Vec::new(),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_at != Some(self.undo.len())
    }

    pub fn mark_saved(&mut self) {
        self.saved_at = Some(self.undo.len());
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    // ------------------------------------------------------------ positions

    pub fn first_pos(doc: &Document) -> Pos {
        (0..doc.body.len())
            .find(|&b| para(doc, b).is_some())
            .map_or(Pos::default(), |block| Pos { block, offset: 0 })
    }

    pub fn last_pos(doc: &Document) -> Pos {
        (0..doc.body.len())
            .rev()
            .find_map(|b| {
                para(doc, b).map(|p| Pos {
                    block: b,
                    offset: p.text.len(),
                })
            })
            .unwrap_or_default()
    }

    /// The nearest editable position at or after/before `block` (skipping tables).
    pub fn editable_near(doc: &Document, block: usize, forward: bool) -> Option<Pos> {
        if forward {
            (block..doc.body.len())
                .find(|&b| para(doc, b).is_some())
                .map(|b| Pos {
                    block: b,
                    offset: 0,
                })
        } else {
            (0..=block.min(doc.body.len().saturating_sub(1)))
                .rev()
                .find_map(|b| {
                    para(doc, b).map(|p| Pos {
                        block: b,
                        offset: p.text.len(),
                    })
                })
        }
    }

    pub fn prev_grapheme(doc: &Document, p: Pos) -> Pos {
        let Some(text) = para(doc, p.block).map(|x| &x.text) else {
            return p;
        };
        if p.offset == 0 {
            return Self::editable_near(doc, p.block.wrapping_sub(1).min(p.block), false)
                .filter(|q| q.block < p.block)
                .unwrap_or(p);
        }
        let off = text[..p.offset]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i);
        Pos {
            block: p.block,
            offset: off,
        }
    }

    pub fn next_grapheme(doc: &Document, p: Pos) -> Pos {
        let Some(text) = para(doc, p.block).map(|x| &x.text) else {
            return p;
        };
        if p.offset >= text.len() {
            return Self::editable_near(doc, p.block + 1, true).unwrap_or(p);
        }
        let len = text[p.offset..].graphemes(true).next().map_or(0, str::len);
        Pos {
            block: p.block,
            offset: p.offset + len,
        }
    }

    /// Previous/next word start (Ctrl+Left/Right).
    pub fn word_step(doc: &Document, p: Pos, forward: bool) -> Pos {
        let Some(text) = para(doc, p.block).map(|x| &x.text) else {
            return p;
        };
        let starts: Vec<usize> = text
            .split_word_bound_indices()
            .filter(|(_, w)| !w.chars().all(char::is_whitespace))
            .map(|(i, _)| i)
            .collect();
        if forward {
            match starts.iter().find(|&&i| i > p.offset) {
                Some(&i) => Pos {
                    block: p.block,
                    offset: i,
                },
                None if p.offset < text.len() => Pos {
                    block: p.block,
                    offset: text.len(),
                },
                None => Self::next_grapheme(doc, p),
            }
        } else {
            match starts.iter().rev().find(|&&i| i < p.offset) {
                Some(&i) => Pos {
                    block: p.block,
                    offset: i,
                },
                None if p.offset > 0 => Pos {
                    block: p.block,
                    offset: 0,
                },
                None => Self::prev_grapheme(doc, p),
            }
        }
    }

    /// The word around `p` (double-click).
    pub fn word_at(doc: &Document, p: Pos) -> Selection {
        let Some(text) = para(doc, p.block).map(|x| &x.text) else {
            return Selection::caret(p);
        };
        for (i, w) in text.split_word_bound_indices() {
            if p.offset >= i && p.offset < i + w.len() {
                return Selection {
                    anchor: Pos {
                        block: p.block,
                        offset: i,
                    },
                    focus: Pos {
                        block: p.block,
                        offset: i + w.len(),
                    },
                };
            }
        }
        Selection::caret(p)
    }

    pub fn paragraph_at(doc: &Document, p: Pos) -> Selection {
        let len = para(doc, p.block).map_or(0, |x| x.text.len());
        Selection {
            anchor: Pos {
                block: p.block,
                offset: 0,
            },
            focus: Pos {
                block: p.block,
                offset: len,
            },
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
        for block in a.block..=b.block {
            let Some(p) = para(doc, block) else { continue };
            let s = if block == a.block { a.offset } else { 0 };
            let e = if block == b.block {
                b.offset
            } else {
                p.text.len()
            };
            if block > a.block {
                out.push_str("\r\n");
            }
            for c in p.text[s.min(e)..e].chars() {
                match c {
                    '\u{fffc}' => {}
                    '\u{b}' | '\u{c}' | '\u{e}' => out.push_str("\r\n"),
                    c => out.push(c),
                }
            }
        }
        out
    }

    // ------------------------------------------------------------ editing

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

    /// Deletes the selection inside an edit closure.
    fn delete_selection_in(doc: &mut Document, sel: &mut Selection) {
        let (a, b) = sel.ordered();
        if a == b {
            return;
        }
        if a.block == b.block {
            para_mut(doc, a.block).delete(a.offset..b.offset);
        } else {
            let last = match doc.body.get_mut(b.block) {
                Some(Block::Para(p)) => {
                    p.delete(0..b.offset);
                    Some(p.clone())
                }
                _ => None,
            };
            let first = para_mut(doc, a.block);
            let len = first.text.len();
            first.delete(a.offset..len);
            if let Some(last) = last {
                first.append(last);
            }
            doc.body.drain(a.block + 1..=b.block);
        }
        *sel = Selection::caret(a);
    }

    fn sel_range(&self) -> Range<usize> {
        let (a, b) = self.sel.ordered();
        a.block..b.block + 1
    }

    /// Types or pastes `text` over the selection. Newlines start new paragraphs.
    pub fn insert(&mut self, doc: &mut Document, text: &str) -> Option<Change> {
        let text = clean(&text.replace("\r\n", "\n").replace('\r', "\n"));
        if text.is_empty()
            || para(doc, self.sel.focus.block).is_none()
            || para(doc, self.sel.anchor.block).is_none()
        {
            return None;
        }
        let kind =
            if self.sel.is_empty() && !text.contains('\n') && !text.contains(char::is_whitespace) {
                Kind::Typing
            } else {
                Kind::Other
            };
        let w = doc.w_prefix.clone();
        let pending = std::mem::take(&mut self.pending);
        let kind = if pending.is_empty() {
            kind
        } else {
            Kind::Other
        };
        Some(self.edit(doc, self.sel_range(), kind, |doc, sel| {
            Self::delete_selection_in(doc, sel);
            let mut at = sel.focus;
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    let tail = para_mut(doc, at.block).split_off(at.offset, &w);
                    doc.body.insert(at.block + 1, Block::Para(tail));
                    at = Pos {
                        block: at.block + 1,
                        offset: 0,
                    };
                }
                let p = para_mut(doc, at.block);
                if pending.is_empty() {
                    p.insert_text(at.offset, line);
                } else {
                    // Typed text takes the caret's formatting plus the pending changes.
                    let (mut props, mut raw) = p.run_format_at(at.offset);
                    for e in &pending {
                        let (np, nr) = edit_run_props(&props, raw.as_deref(), &w, e);
                        props = Arc::new(np);
                        raw = nr;
                    }
                    p.insert_run(at.offset, line, props, raw);
                }
                at.offset += line.len();
            }
            *sel = Selection::caret(at);
        }))
    }

    // ------------------------------------------------------------ formatting

    /// Formatting waiting to be applied to the next typed text.
    pub fn pending(&self) -> &[RunEdit] {
        &self.pending
    }

    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }

    /// Applies character formatting to the selection. With an empty selection the change is
    /// remembered and applied to the next typed text (like Word's Ctrl+B before typing).
    pub fn format_runs(&mut self, doc: &mut Document, edit: RunEdit) -> Option<Change> {
        if self.sel.is_empty() {
            let same_kind =
                |e: &RunEdit| std::mem::discriminant(e) == std::mem::discriminant(&edit);
            self.pending.retain(|e| !same_kind(e));
            if edit == RunEdit::Clear {
                self.pending.clear();
            }
            self.pending.push(edit);
            return None;
        }
        let (a, b) = self.sel.ordered();
        let w = doc.w_prefix.clone();
        Some(self.edit(doc, a.block..b.block + 1, Kind::Other, |doc, _| {
            for block in a.block..=b.block {
                if let Some(Block::Para(p)) = doc.body.get_mut(block) {
                    let s = if block == a.block { a.offset } else { 0 };
                    let e = if block == b.block {
                        b.offset
                    } else {
                        p.text.len()
                    };
                    p.format_range(s..e, &w, &edit);
                }
            }
        }))
    }

    /// Applies paragraph formatting to every paragraph touched by the selection.
    pub fn format_paragraphs(&mut self, doc: &mut Document, edit: ParaEdit) -> Option<Change> {
        let (a, b) = self.sel.ordered();
        let w = doc.w_prefix.clone();
        Some(self.edit(doc, a.block..b.block + 1, Kind::Other, |doc, _| {
            for block in a.block..=b.block {
                if let Some(Block::Para(p)) = doc.body.get_mut(block) {
                    p.format_paragraph(&w, &edit);
                }
            }
        }))
    }

    /// Like [`Editor::format_paragraphs`], but computes the edit per paragraph (e.g. indent
    /// relative to each paragraph's current indent).
    pub fn format_each_paragraph(
        &mut self,
        doc: &mut Document,
        f: impl Fn(&Paragraph) -> Option<ParaEdit>,
    ) -> Option<Change> {
        let (a, b) = self.sel.ordered();
        let w = doc.w_prefix.clone();
        Some(self.edit(doc, a.block..b.block + 1, Kind::Other, |doc, _| {
            for block in a.block..=b.block {
                if let Some(Block::Para(p)) = doc.body.get_mut(block)
                    && let Some(edit) = f(p)
                {
                    p.format_paragraph(&w, &edit);
                }
            }
        }))
    }

    /// Direct formatting at the caret (or the selection start), with pending changes applied.
    pub fn format_at_caret(&self, doc: &Document) -> Option<(usize, Arc<RunProps>)> {
        let (a, _) = self.sel.ordered();
        let p = para(doc, a.block)?;
        // With a selection, report the first selected character's formatting.
        let at = if self.sel.is_empty() {
            a.offset
        } else {
            (a.offset + 1).min(p.text.len())
        };
        let (mut props, mut raw) = p.run_format_at(at);
        for e in &self.pending {
            let (np, nr) = edit_run_props(&props, raw.as_deref(), &doc.w_prefix, e);
            props = Arc::new(np);
            raw = nr;
        }
        Some((a.block, props))
    }

    /// Inserts an inline object (e.g. a picture) at the caret, replacing the selection.
    pub fn insert_object(
        &mut self,
        doc: &mut Document,
        raw: Raw,
        kind: ObjectKind,
    ) -> Option<Change> {
        para(doc, self.sel.focus.block)?;
        para(doc, self.sel.anchor.block)?;
        Some(self.edit(doc, self.sel_range(), Kind::Other, |doc, sel| {
            Self::delete_selection_in(doc, sel);
            let at = sel.focus;
            para_mut(doc, at.block).insert_object(at.offset, raw, kind);
            *sel = Selection::caret(Pos {
                block: at.block,
                offset: at.offset + wp_model::OBJECT_LEN as usize,
            });
        }))
    }

    /// Enter: splits the paragraph at the caret.
    pub fn split(&mut self, doc: &mut Document) -> Option<Change> {
        if para(doc, self.sel.focus.block).is_none() || para(doc, self.sel.anchor.block).is_none() {
            return None;
        }
        let w = doc.w_prefix.clone();
        Some(self.edit(doc, self.sel_range(), Kind::Other, |doc, sel| {
            Self::delete_selection_in(doc, sel);
            let at = sel.focus;
            let tail = para_mut(doc, at.block).split_off(at.offset, &w);
            doc.body.insert(at.block + 1, Block::Para(tail));
            *sel = Selection::caret(Pos {
                block: at.block + 1,
                offset: 0,
            });
        }))
    }

    /// Backspace (`forward == false`) or Delete (`forward == true`).
    pub fn delete(&mut self, doc: &mut Document, forward: bool) -> Option<Change> {
        if !self.sel.is_empty() {
            return Some(self.edit(
                doc,
                self.sel_range(),
                Kind::Other,
                Self::delete_selection_in,
            ));
        }
        let p = self.sel.focus;
        let text_len = para(doc, p.block)?.text.len();
        if !forward && p.offset == 0 {
            // Merge into the previous paragraph (only if it's a paragraph, not a table).
            let prev = p.block.checked_sub(1)?;
            let prev_len = para(doc, prev)?.text.len();
            return Some(self.edit(doc, prev..p.block + 1, Kind::Other, |doc, sel| {
                let Block::Para(cur) = doc.body.remove(p.block) else {
                    unreachable!()
                };
                para_mut(doc, prev).append(cur);
                *sel = Selection::caret(Pos {
                    block: prev,
                    offset: prev_len,
                });
            }));
        }
        if forward && p.offset >= text_len {
            let next = p.block + 1;
            para(doc, next)?;
            return Some(self.edit(doc, p.block..next + 1, Kind::Other, |doc, sel| {
                let Block::Para(n) = doc.body.remove(next) else {
                    unreachable!()
                };
                para_mut(doc, p.block).append(n);
                *sel = Selection::caret(p);
            }));
        }
        let other = if forward {
            Self::next_grapheme(doc, p)
        } else {
            Self::prev_grapheme(doc, p)
        };
        let range = if forward {
            p.offset..other.offset
        } else {
            other.offset..p.offset
        };
        Some(
            self.edit(doc, p.block..p.block + 1, Kind::Other, |doc, sel| {
                para_mut(doc, p.block).delete(range.clone());
                *sel = Selection::caret(Pos {
                    block: p.block,
                    offset: range.start,
                });
            }),
        )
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
mod tests {
    use std::sync::Arc;

    use super::*;
    use wp_model::{Child, RunProps};

    fn doc(paras: &[&str]) -> Document {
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

    fn texts(d: &Document) -> Vec<String> {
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
        e.sel = Selection::caret(Pos {
            block: 0,
            offset: 5,
        });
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
            anchor: Pos {
                block: 2,
                offset: 1,
            },
            focus: Pos {
                block: 0,
                offset: 1,
            },
        };
        assert_eq!(e.selected_text(&d), "bc\r\ndef\r\ng");
        e.insert(&mut d, "X\r\nY").unwrap();
        assert_eq!(texts(&d), ["aX", "Yhi"]);
        assert_eq!(
            e.sel.focus,
            Pos {
                block: 1,
                offset: 1
            }
        );
    }

    #[test]
    fn format_selection_pending_and_undo() {
        let mut d = doc(&["hello world", "second"]);
        let mut e = Editor::new();
        e.sel = Selection {
            anchor: Pos {
                block: 0,
                offset: 6,
            },
            focus: Pos {
                block: 1,
                offset: 3,
            },
        };
        e.format_runs(&mut d, RunEdit::Bold(true)).unwrap();
        let bold_at =
            |d: &Document, b: usize, o: usize| para(d, b).unwrap().run_format_at(o).0.bold;
        assert_eq!(bold_at(&d, 0, 3), None);
        assert_eq!(bold_at(&d, 0, 8), Some(true));
        assert_eq!(bold_at(&d, 1, 2), Some(true));
        assert_eq!(bold_at(&d, 1, 5), None);
        e.undo(&mut d).unwrap();
        assert_eq!(bold_at(&d, 0, 8), None);

        // Pending: Ctrl+I with a caret, then type.
        e.sel = Selection::caret(Pos {
            block: 1,
            offset: 6,
        });
        assert!(e.format_runs(&mut d, RunEdit::Italic(true)).is_none());
        e.insert(&mut d, "X").unwrap();
        let p = para(&d, 1).unwrap();
        assert_eq!(p.text, "secondX");
        assert_eq!(p.run_format_at(7).0.italic, Some(true));
        assert_eq!(p.run_format_at(3).0.italic, None);
        assert!(e.pending().is_empty());

        e.sel = Selection::caret(Pos {
            block: 0,
            offset: 0,
        });
        e.format_paragraphs(&mut d, ParaEdit::Align(wp_model::Align::Center))
            .unwrap();
        assert_eq!(
            para(&d, 0).unwrap().props.align,
            Some(wp_model::Align::Center)
        );
    }

    #[test]
    fn graphemes_and_words() {
        let d = doc(&["a\u{301}b cd"]);
        let p = Editor::next_grapheme(
            &d,
            Pos {
                block: 0,
                offset: 0,
            },
        );
        assert_eq!(p.offset, 3); // a + combining acute
        assert_eq!(
            Editor::word_step(
                &d,
                Pos {
                    block: 0,
                    offset: 0
                },
                true
            )
            .offset,
            5
        );
        let w = Editor::word_at(
            &d,
            Pos {
                block: 0,
                offset: 6,
            },
        );
        assert_eq!((w.anchor.offset, w.focus.offset), (5, 7));
    }
}
