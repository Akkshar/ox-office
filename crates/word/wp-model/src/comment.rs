//! Comment anchors in paragraphs: `w:commentRangeStart` / `w:commentRangeEnd` markers and the
//! `w:commentReference` run that follows the range.

use std::sync::Arc;

use crate::link::tag_attrs;
use crate::{Child, MarkerKind, ObjectKind, Paragraph};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommentMark {
    Start,
    End,
    Reference,
}

/// Id of the first `<…:local …>` start tag in `raw`.
fn tag_id(raw: &[u8], local: &str) -> Option<i64> {
    let s = std::str::from_utf8(raw).ok()?;
    let needle = format!(":{local}");
    let mut from = 0;
    while let Some(i) = s[from..].find(&needle).map(|i| i + from) {
        let after = s.as_bytes().get(i + needle.len()).copied();
        if matches!(after, Some(b' ' | b'/' | b'>')) {
            let lt = s[..i].rfind('<')?;
            let gt = s[i..].find('>').map_or(s.len(), |g| i + g + 1);
            return tag_attrs(&s.as_bytes()[lt..gt])
                .into_iter()
                .find(|(n, _)| n.rsplit(':').next() == Some("id"))
                .and_then(|(_, v)| v.parse().ok());
        }
        from = i + needle.len();
    }
    None
}

/// Whether a child is part of a comment's anchor, and which comment.
pub fn comment_mark(c: &Child) -> Option<(CommentMark, i64)> {
    match c {
        Child::Marker {
            raw,
            kind: MarkerKind::Empty,
        } => {
            let head = &raw[..raw.len().min(40)];
            let head = std::str::from_utf8(head).unwrap_or("");
            if head.contains(":commentRangeStart") {
                Some((CommentMark::Start, tag_id(raw, "commentRangeStart")?))
            } else if head.contains(":commentRangeEnd") {
                Some((CommentMark::End, tag_id(raw, "commentRangeEnd")?))
            } else {
                None
            }
        }
        Child::Object {
            raw,
            kind: ObjectKind::Hidden,
        } => Some((CommentMark::Reference, tag_id(raw, "commentReference")?)),
        _ => None,
    }
}

impl Paragraph {
    /// Inserts a zero-width child at byte offset `at`: before the text there, or — with
    /// `after_text` — right after the text that ends there (inside any container it closes).
    pub fn insert_zero_width(&mut self, at: usize, child: Child, after_text: bool) {
        let mut i = self.boundary(at);
        if after_text {
            while i > 0 && self.children[i - 1].text_len() == 0 {
                i -= 1;
            }
        }
        self.children.insert(i, child);
        self.source = None;
    }

    /// Anchors comment `id` on `start..end` of this paragraph (either end may be `None` when the
    /// range starts or ends in another paragraph).
    pub fn mark_comment(&mut self, id: i64, start: Option<usize>, end: Option<usize>, w: &str) {
        let raw = |s: String| Arc::from(s.into_bytes());
        if let Some(end) = end {
            // Inserted in reverse so both land right after the range's text.
            self.insert_zero_width(
                end,
                Child::Object {
                    raw: raw(format!(
                        "<{w}:r><{w}:rPr><{w}:rStyle {w}:val=\"CommentReference\"/></{w}:rPr><{w}:commentReference {w}:id=\"{id}\"/></{w}:r>"
                    )),
                    kind: ObjectKind::Hidden,
                },
                true,
            );
            self.insert_zero_width(
                end,
                Child::Marker {
                    raw: raw(format!("<{w}:commentRangeEnd {w}:id=\"{id}\"/>")),
                    kind: MarkerKind::Empty,
                },
                true,
            );
        }
        if let Some(start) = start {
            self.insert_zero_width(
                start,
                Child::Marker {
                    raw: raw(format!("<{w}:commentRangeStart {w}:id=\"{id}\"/>")),
                    kind: MarkerKind::Empty,
                },
                false,
            );
        }
    }

    /// Removes comment `id`'s anchor parts. Returns whether anything was removed.
    pub fn unmark_comment(&mut self, id: i64) -> bool {
        let before = self.children.len();
        self.children
            .retain(|c| comment_mark(c).is_none_or(|(_, i)| i != id));
        let changed = self.children.len() != before;
        if changed {
            self.merge_runs();
            self.source = None;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RunProps;

    #[test]
    fn mark_and_unmark() {
        let mut p = Paragraph::empty(Arc::from(&b"<w:p>"[..]));
        p.text = "hello world".into();
        p.children = vec![Child::Run {
            len: 11,
            props: Arc::new(RunProps::default()),
            rpr_raw: None,
        }];
        p.mark_comment(7, Some(6), Some(11), "w");
        let marks: Vec<_> = p.children.iter().filter_map(comment_mark).collect();
        assert_eq!(
            marks,
            [
                (CommentMark::Start, 7),
                (CommentMark::End, 7),
                (CommentMark::Reference, 7)
            ]
        );
        assert!(p.check_invariants());
        assert!(p.unmark_comment(7));
        assert_eq!(p.children.len(), 1);
        assert!(!p.unmark_comment(7));
    }
}
