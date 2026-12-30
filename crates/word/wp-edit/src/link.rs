//! Adding, changing and removing hyperlinks.

use std::ops::Range;

use wp_model::{Document, Link, Paragraph, Raw, link_tag};

use crate::nav::{para, para_mut};
use crate::{Change, Editor, Kind, Pos, Selection};

/// The hyperlink at a position (containing it, or ending at it).
pub fn link_at(doc: &Document, p: Pos) -> Option<Link> {
    para(doc, p)?.link_at(p.offset, &doc.w_prefix)
}

impl Editor {
    /// Whether [`Editor::set_link`] can add or change a link here. Ask before adding the link's
    /// style and target to the file.
    pub fn can_link(&self, doc: &Document, text: &str) -> bool {
        if Self::lacks_paragraph(doc) {
            return !text.is_empty();
        }
        let tag = link_tag(&doc.w_prefix, None, Some("x"));
        self.linked(doc, Some(tag), text).is_some()
    }

    /// Links the selection using `open_tag` (a `w:hyperlink` start tag), or removes links from
    /// it when `open_tag` is `None`. With a caret inside a link, that whole link is changed;
    /// with a caret elsewhere, `text` is inserted and linked. Returns `None` when nothing
    /// changed (e.g. the selection spans paragraphs).
    pub fn set_link(
        &mut self,
        doc: &mut Document,
        open_tag: Option<Raw>,
        text: &str,
    ) -> Option<Change> {
        if Self::lacks_paragraph(doc) {
            return self.with_paragraph(doc, |e, doc| e.set_link(doc, open_tag, text));
        }
        let (a, _) = self.sel.ordered();
        let (p, range) = self.linked(doc, open_tag, text)?;
        Some(
            self.edit(doc, a.block..a.block + 1, Kind::Other, |doc, sel| {
                if let Some(x) = para_mut(doc, a) {
                    *x = p;
                }
                *sel = Selection {
                    anchor: a.at(range.start),
                    focus: a.at(range.end),
                };
            }),
        )
    }

    /// The selection's paragraph after [`Editor::set_link`], and the linked range in it.
    fn linked(
        &self,
        doc: &Document,
        open_tag: Option<Raw>,
        text: &str,
    ) -> Option<(Paragraph, Range<usize>)> {
        let (a, b) = self.sel.ordered();
        if !a.same_para(&b) {
            return None;
        }
        let w = doc.w_prefix.clone();
        let mut p = para(doc, a)?.clone();
        let existing = (a == b).then(|| p.link_at(a.offset, &w)).flatten();
        let range = match (&existing, &open_tag) {
            (Some(l), _) => l.range.clone(),
            (None, _) if a != b => a.offset..b.offset,
            (None, Some(_)) if !text.is_empty() => {
                let text = text.replace(['\r', '\n'], " ");
                p.insert_text(a.offset, &text);
                a.offset..a.offset + text.len()
            }
            _ => return None,
        };
        match open_tag {
            Some(tag) => {
                if !p.link_range(range.clone(), tag, &w) {
                    return None;
                }
            }
            None => {
                let before = p.links(&w).len();
                p.unlink_range(range.clone(), &w);
                if p.links(&w).len() == before {
                    return None;
                }
            }
        }
        Some((p, range))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{doc, texts};

    #[test]
    fn add_change_remove_link() {
        let mut d = doc(&["Visit our site today."]);
        let mut e = Editor::new();
        e.sel = Selection {
            anchor: Pos::body(0, 10),
            focus: Pos::body(0, 14),
        };
        e.set_link(&mut d, Some(link_tag("w", Some("rId1"), None)), "")
            .unwrap();
        assert_eq!(link_at(&d, Pos::body(0, 12)).unwrap().range, 10..14);
        // Caret inside: retarget the whole link.
        e.sel = Selection::caret(Pos::body(0, 11));
        e.set_link(&mut d, Some(link_tag("w", Some("rId2"), None)), "")
            .unwrap();
        let l = link_at(&d, Pos::body(0, 11)).unwrap();
        assert_eq!((l.range, l.rel_id.as_deref()), (10..14, Some("rId2")));
        // Caret elsewhere: insert the address as linked text.
        e.sel = Selection::caret(Pos::body(0, 0));
        e.set_link(&mut d, Some(link_tag("w", Some("rId3"), None)), "x.com ")
            .unwrap();
        assert_eq!(texts(&d), ["x.com Visit our site today."]);
        assert_eq!(link_at(&d, Pos::body(0, 2)).unwrap().range, 0..6);
        // Remove.
        e.sel = Selection::caret(Pos::body(0, 18));
        e.set_link(&mut d, None, "").unwrap();
        assert!(link_at(&d, Pos::body(0, 18)).is_none());
        assert!(link_at(&d, Pos::body(0, 2)).is_some());
        e.undo(&mut d).unwrap();
        assert!(link_at(&d, Pos::body(0, 18)).is_some());
    }

    #[test]
    fn can_link_says_what_set_link_will_do() {
        let link = || Some(link_tag("w", Some("rId1"), None));
        let sel = |a, b| Selection {
            anchor: a,
            focus: b,
        };
        let caret = |p| sel(p, p);
        let (one, two) = (Pos::body(0, 1), Pos::body(1, 1));
        for (sel, text, expected) in [
            (sel(one, Pos::body(0, 3)), "", true),
            (sel(one, two), "x.com", false),
            (caret(one), "x.com", true),
            (caret(one), "", false),
            (caret(Pos::body(7, 0)), "x.com", false),
        ] {
            let mut d = doc(&["One", "Two"]);
            let mut e = Editor::new();
            e.sel = sel;
            assert_eq!(e.can_link(&d, text), expected, "{sel:?} {text:?}");
            let linked = e.set_link(&mut d, link(), text).is_some();
            assert_eq!(linked, expected, "{sel:?} {text:?}");
        }
    }
}
