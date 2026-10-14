//! Find and replace across body paragraphs and table cells.

use wp_model::Document;

use crate::nav::{next_para, para, para_mut};
use crate::{Change, Editor, Kind, Pos, Selection};

/// Every match of `needle` as (start, end) positions, in reading order. Case-insensitive search
/// folds ASCII only (byte offsets stay valid).
pub fn find_all(doc: &Document, needle: &str, match_case: bool) -> Vec<(Pos, Pos)> {
    if needle.is_empty() {
        return Vec::new();
    }
    let needle = if match_case {
        needle.to_owned()
    } else {
        needle.to_ascii_lowercase()
    };
    let mut out = Vec::new();
    let mut cur = Some(Editor::first_pos(doc));
    while let Some(p) = cur {
        if let Some(x) = para(doc, p) {
            let hay = if match_case {
                x.text.clone()
            } else {
                x.text.to_ascii_lowercase()
            };
            let mut from = 0;
            while let Some(i) = hay[from..].find(&needle) {
                let s = from + i;
                out.push((p.at(s), p.at(s + needle.len())));
                from = s + needle.len().max(1);
            }
        }
        cur = next_para(doc, p);
    }
    out
}

impl Editor {
    /// Selects the next (or previous) match after the caret, wrapping around. Returns false if
    /// there's no match.
    pub fn find_next(
        &mut self,
        doc: &Document,
        needle: &str,
        match_case: bool,
        backwards: bool,
    ) -> bool {
        let matches = find_all(doc, needle, match_case);
        let (a, b) = self.sel.ordered();
        let pick = if backwards {
            matches
                .iter()
                .rev()
                .find(|(s, _)| *s < a)
                .or(matches.last())
        } else {
            // From the selection end: a selected match is skipped, a caret at a match finds it.
            matches.iter().find(|(s, _)| *s >= b).or(matches.first())
        };
        match pick {
            Some(&(s, e)) => {
                self.sel = Selection {
                    anchor: s,
                    focus: e,
                };
                true
            }
            None => false,
        }
    }

    /// Replaces the selection if it is a match, then selects the next match.
    pub fn replace_next(
        &mut self,
        doc: &mut Document,
        needle: &str,
        with: &str,
        match_case: bool,
    ) -> Option<Change> {
        let selected = self.selected_text(doc);
        let is_match = if match_case {
            selected == needle
        } else {
            selected.eq_ignore_ascii_case(needle)
        };
        let change = if is_match && !needle.is_empty() {
            if with.is_empty() {
                self.delete(doc, false)
            } else {
                self.insert(doc, with)
            }
        } else {
            None
        };
        self.find_next(doc, needle, match_case, false);
        change
    }

    /// Replaces every match in one undo step. Returns the change and the number replaced.
    pub fn replace_all(
        &mut self,
        doc: &mut Document,
        needle: &str,
        with: &str,
        match_case: bool,
    ) -> Option<(Change, usize)> {
        let matches = find_all(doc, needle, match_case);
        let first = matches.first()?.0;
        let last = matches.last()?.1;
        let with = with.replace(['\r', '\n'], " ");
        let n = matches.len();
        let change = self.edit(doc, first.block..last.block + 1, Kind::Other, |doc, sel| {
            for (s, e) in matches.iter().rev() {
                if let Some(x) = para_mut(doc, *s) {
                    x.delete(s.offset..e.offset);
                    x.insert_text(s.offset, &with);
                }
            }
            *sel = Selection::caret(first);
        });
        Some((change, n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{doc, texts};

    #[test]
    fn find_and_replace() {
        let mut d = doc(&["The cat sat.", "A CAT and a cat."]);
        assert_eq!(find_all(&d, "cat", false).len(), 3);
        assert_eq!(find_all(&d, "cat", true).len(), 2);
        let mut e = Editor::new();
        e.sel = Selection::caret(Pos::body(0, 0));
        assert!(e.find_next(&d, "cat", false, false));
        assert_eq!(
            (e.sel.anchor, e.sel.focus),
            (Pos::body(0, 4), Pos::body(0, 7))
        );
        assert!(e.find_next(&d, "cat", false, false));
        assert_eq!(e.sel.anchor, Pos::body(1, 2));
        e.replace_next(&mut d, "cat", "dog", false).unwrap();
        assert_eq!(texts(&d), ["The cat sat.", "A dog and a cat."]);
        let (_, n) = e.replace_all(&mut d, "cat", "bird", false).unwrap();
        assert_eq!(n, 2);
        assert_eq!(texts(&d), ["The bird sat.", "A dog and a bird."]);
        e.undo(&mut d).unwrap();
        assert_eq!(texts(&d), ["The cat sat.", "A dog and a cat."]);
    }
}
