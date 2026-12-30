//! Typing, deleting, splitting and formatting.

use std::ops::Range;
use std::sync::Arc;

use wp_model::{
    Block, Document, ObjectKind, ParaEdit, Paragraph, Raw, RunEdit, RunProps, edit_run_props,
};

use crate::nav::{
    container, container_mut, para, para_mut, paras_between, same_container, sibling,
};
use crate::{Change, Editor, Kind, Pos, Selection};

/// Removes control characters that can't be stored as-is; keeps tabs, line and page breaks.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}'))
        .filter(|c| *c != '\u{fffc}')
        .collect()
}

impl Editor {
    /// Body blocks touched by the selection.
    pub(crate) fn sel_range(&self) -> Range<usize> {
        let (a, b) = self.sel.ordered();
        a.block..b.block + 1
    }

    pub(crate) fn sel_editable(&self, doc: &Document) -> bool {
        para(doc, self.sel.focus).is_some() && para(doc, self.sel.anchor).is_some()
    }

    /// Deletes the selection inside an edit closure.
    pub(crate) fn delete_selection_in(doc: &mut Document, sel: &mut Selection) {
        let (a, b) = sel.ordered();
        if a == b {
            return;
        }
        if a.same_para(&b) {
            if let Some(p) = para_mut(doc, a) {
                p.delete(a.offset..b.offset);
            }
        } else if same_container(&a, &b) {
            let Some((blocks, ia)) = container_mut(doc, a) else {
                return;
            };
            let ib = b.cell.map_or(b.block, |c| c.para);
            let last = match blocks.get_mut(ib) {
                Some(Block::Para(p)) => {
                    p.delete(0..b.offset);
                    Some(p.clone())
                }
                _ => None,
            };
            if let Some(Block::Para(first)) = blocks.get_mut(ia) {
                let len = first.text.len();
                first.delete(a.offset..len);
                if let Some(last) = last {
                    first.append(last);
                }
            }
            blocks.drain(ia + 1..=ib);
        } else {
            // Across containers (e.g. from body text into a table): clear the selected text in
            // each paragraph, keeping the table structure.
            for p in paras_between(doc, a, b) {
                let Some(x) = para_mut(doc, p) else { continue };
                let s = if p.same_para(&a) { a.offset } else { 0 };
                let e = if p.same_para(&b) {
                    b.offset
                } else {
                    x.text.len()
                };
                x.delete(s.min(e)..e);
            }
        }
        *sel = Selection::caret(a);
    }

    /// Splits the paragraph at `at` inside its container; returns the start of the new one.
    pub(crate) fn split_at(doc: &mut Document, at: Pos, w: &str) -> Option<Pos> {
        let (blocks, idx) = container_mut(doc, at)?;
        let Block::Para(p) = blocks.get_mut(idx)? else {
            return None;
        };
        let tail = p.split_off(at.offset, w);
        blocks.insert(idx + 1, Block::Para(tail));
        Some(sibling(at, idx + 1, 0))
    }

    /// Types or pastes `text` over the selection. Newlines start new paragraphs.
    pub fn insert(&mut self, doc: &mut Document, text: &str) -> Option<Change> {
        if Self::lacks_paragraph(doc) {
            return self.with_paragraph(doc, |e, doc| e.insert(doc, text));
        }
        let text = clean(&text.replace("\r\n", "\n").replace('\r', "\n"));
        if text.is_empty() || !self.sel_editable(doc) {
            return None;
        }
        if self.tracking.is_some() {
            return self.insert_tracked_text(doc, &text);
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
                    match Self::split_at(doc, at, &w) {
                        Some(p) => at = p,
                        None => break,
                    }
                }
                let Some(p) = para_mut(doc, at) else { break };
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

    /// Enter: splits the paragraph at the caret.
    pub fn split(&mut self, doc: &mut Document) -> Option<Change> {
        if Self::lacks_paragraph(doc) {
            return self.with_paragraph(doc, |e, doc| e.split(doc));
        }
        if !self.sel_editable(doc) {
            return None;
        }
        if self.tracking.is_some() {
            return self.split_tracked(doc);
        }
        let w = doc.w_prefix.clone();
        Some(self.edit(doc, self.sel_range(), Kind::Other, |doc, sel| {
            Self::delete_selection_in(doc, sel);
            if let Some(p) = Self::split_at(doc, sel.focus, &w) {
                *sel = Selection::caret(p);
            }
        }))
    }

    /// Backspace (`forward == false`) or Delete (`forward == true`).
    pub fn delete(&mut self, doc: &mut Document, forward: bool) -> Option<Change> {
        if self.tracking.is_some() {
            return self.delete_tracked(doc, forward);
        }
        if !self.sel.is_empty() {
            if !self.sel_editable(doc) {
                return None;
            }
            return Some(self.edit(
                doc,
                self.sel_range(),
                Kind::Other,
                Self::delete_selection_in,
            ));
        }
        let p = self.sel.focus;
        let text_len = para(doc, p)?.text.len();
        let (blocks, idx) = container(doc, p)?;
        if !forward && p.offset == 0 {
            // Merge into the previous paragraph of the same container (not across a table or
            // out of a cell, as in Word).
            let prev = idx.checked_sub(1)?;
            let Block::Para(prev_p) = blocks.get(prev)? else {
                return None;
            };
            let prev_len = prev_p.text.len();
            let range = if p.cell.is_some() {
                p.block..p.block + 1
            } else {
                prev..p.block + 1
            };
            return Some(self.edit(doc, range, Kind::Other, |doc, sel| {
                let Some((blocks, idx)) = container_mut(doc, p) else {
                    return;
                };
                let Block::Para(cur) = blocks.remove(idx) else {
                    unreachable!()
                };
                if let Some(Block::Para(prev_p)) = blocks.get_mut(idx - 1) {
                    prev_p.append(cur);
                }
                *sel = Selection::caret(sibling(p, idx - 1, prev_len));
            }));
        }
        if forward && p.offset >= text_len {
            let next = idx + 1;
            let Block::Para(_) = blocks.get(next)? else {
                return None;
            };
            let range = if p.cell.is_some() {
                p.block..p.block + 1
            } else {
                p.block..next + 1
            };
            return Some(self.edit(doc, range, Kind::Other, |doc, sel| {
                let Some((blocks, idx)) = container_mut(doc, p) else {
                    return;
                };
                let Block::Para(n) = blocks.remove(idx + 1) else {
                    unreachable!()
                };
                if let Some(Block::Para(cur)) = blocks.get_mut(idx) {
                    cur.append(n);
                }
                *sel = Selection::caret(p);
            }));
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
            self.edit(doc, p.block..p.block + 1, Kind::Other, |doc, sel| {
                if let Some(x) = para_mut(doc, p) {
                    x.delete(range.clone());
                }
                *sel = Selection::caret(p.at(range.start));
            }),
        )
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
        let paras = paras_between(doc, a, b);
        Some(self.edit(doc, a.block..b.block + 1, Kind::Other, |doc, _| {
            for p in paras {
                if let Some(x) = para_mut(doc, p) {
                    let s = if p.same_para(&a) { a.offset } else { 0 };
                    let e = if p.same_para(&b) {
                        b.offset
                    } else {
                        x.text.len()
                    };
                    x.format_range(s..e, &w, &edit);
                }
            }
        }))
    }

    /// Applies paragraph formatting to every paragraph touched by the selection.
    pub fn format_paragraphs(&mut self, doc: &mut Document, edit: ParaEdit) -> Option<Change> {
        self.format_each_paragraph(doc, |_| Some(edit.clone()))
    }

    /// Like [`Editor::format_paragraphs`], but computes the edit per paragraph (e.g. indent
    /// relative to each paragraph's current indent).
    pub fn format_each_paragraph(
        &mut self,
        doc: &mut Document,
        f: impl Fn(&Paragraph) -> Option<ParaEdit>,
    ) -> Option<Change> {
        if Self::lacks_paragraph(doc) {
            return self.with_paragraph(doc, |e, doc| e.format_each_paragraph(doc, f));
        }
        let (a, b) = self.sel.ordered();
        let w = doc.w_prefix.clone();
        let paras = paras_between(doc, a, b);
        if paras.is_empty() || para(doc, a).is_none() {
            return None;
        }
        Some(self.edit(doc, a.block..b.block + 1, Kind::Other, |doc, _| {
            for p in paras {
                if let Some(x) = para_mut(doc, p)
                    && let Some(edit) = f(x)
                {
                    x.format_paragraph(&w, &edit);
                }
            }
        }))
    }

    /// Direct formatting at the caret (or the selection start), with pending changes applied.
    pub fn format_at_caret(&self, doc: &Document) -> Option<(Pos, Arc<RunProps>)> {
        let (a, _) = self.sel.ordered();
        let p = para(doc, a)?;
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
        Some((a, props))
    }

    /// Inserts an inline object (e.g. a picture) at the caret, replacing the selection.
    pub fn insert_object(
        &mut self,
        doc: &mut Document,
        raw: Raw,
        kind: ObjectKind,
    ) -> Option<Change> {
        if Self::lacks_paragraph(doc) {
            return self.with_paragraph(doc, |e, doc| e.insert_object(doc, raw, kind));
        }
        if !self.sel_editable(doc) {
            return None;
        }
        Some(self.edit(doc, self.sel_range(), Kind::Other, |doc, sel| {
            Self::delete_selection_in(doc, sel);
            let at = sel.focus;
            if let Some(p) = para_mut(doc, at) {
                p.insert_object(at.offset, raw, kind);
                *sel = Selection::caret(at.at(at.offset + wp_model::OBJECT_LEN as usize));
            }
        }))
    }
}
