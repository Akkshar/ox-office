//! Text-editing primitives on a paragraph. They keep the invariant that child text lengths add up
//! to `text.len()`, and they keep container markers (hyperlinks, content controls, revisions)
//! balanced so the paragraph always serialises to well-formed XML.

use std::ops::Range;
use std::sync::Arc;

use crate::revision::{RevKind, revision_of};
use crate::{Child, MarkerKind, ObjectKind, Paragraph, Raw};

impl Paragraph {
    /// Inserts `s` at byte offset `at`. The new text takes the formatting of the run it extends
    /// (the run ending at `at`, else the run starting there, else the paragraph mark).
    pub fn insert_text(&mut self, at: usize, s: &str) {
        assert!(self.text.is_char_boundary(at), "insert inside a character");
        if s.is_empty() {
            return;
        }
        let add = s.len() as u32;
        let mut pos = 0usize;
        let mut ends_here = None; // run with start < at <= end
        let mut starts_here = None; // run with start == at
        let mut open = Vec::new(); // containers around the child: is it a deletion?
        let mut format = (self.mark_props.clone(), self.mark_rpr_raw.clone());
        for (i, c) in self.children.iter().enumerate() {
            let len = c.text_len() as usize;
            if let Child::Marker { raw, kind } = c {
                match kind {
                    MarkerKind::Open => open.push(is_deletion(raw)),
                    MarkerKind::Close => drop(open.pop()),
                    MarkerKind::Empty => {}
                }
            }
            if let Child::Run { props, rpr_raw, .. } = c {
                if open.contains(&true) {
                    // Never extended, or the new text would count as deleted.
                    if pos <= at && at <= pos + len {
                        format = (props.clone(), rpr_raw.clone());
                    }
                } else if pos < at && at <= pos + len {
                    ends_here = Some(i);
                } else if pos == at && starts_here.is_none() {
                    starts_here = Some(i);
                }
            }
            pos += len;
        }
        match ends_here.or(starts_here) {
            Some(i) => {
                if let Child::Run { len, .. } = &mut self.children[i] {
                    *len += add;
                }
            }
            None => {
                let run = Child::Run {
                    len: add,
                    props: format.0,
                    rpr_raw: format.1,
                };
                let i = self.boundary_for_new(at);
                self.children.insert(i, run);
            }
        }
        self.text.insert_str(at, s);
        self.source = None;
    }

    /// Like `boundary`, but outside any deletion, which is split if need be.
    pub(crate) fn boundary_for_new(&mut self, at: usize) -> usize {
        let i = self.boundary(at);
        let mut open = Vec::new();
        for (n, c) in self.children[..i].iter().enumerate() {
            if let Child::Marker { raw, kind } = c {
                match kind {
                    MarkerKind::Open => open.push((n, is_deletion(raw))),
                    MarkerKind::Close => drop(open.pop()),
                    MarkerKind::Empty => {}
                }
            }
        }
        let Some(&(first, _)) = open.iter().find(|(_, deletion)| *deletion) else {
            return i;
        };
        if self.children[first..i].iter().all(|c| c.text_len() == 0) {
            return first;
        }
        let (close, reopen) = balance_markers(&self.children[first..i]);
        let new = i + close.len();
        self.children.splice(i..i, close.into_iter().chain(reopen));
        new
    }

    /// Deletes the byte range. Objects inside the range are removed; markers are kept.
    pub fn delete(&mut self, range: Range<usize>) {
        assert!(self.text.is_char_boundary(range.start) && self.text.is_char_boundary(range.end));
        if range.is_empty() {
            return;
        }
        // Formatting to fall back on if every run disappears.
        let first_run = self.children.iter().find_map(|c| match c {
            Child::Run { props, rpr_raw, .. } => Some((props.clone(), rpr_raw.clone())),
            _ => None,
        });
        let mut pos = 0usize;
        let mut keep = Vec::with_capacity(self.children.len());
        for mut c in std::mem::take(&mut self.children) {
            let len = c.text_len() as usize;
            let (s, e) = (pos, pos + len);
            pos = e;
            let overlap = e.min(range.end).saturating_sub(s.max(range.start));
            match &mut c {
                Child::Run { len: l, .. } => {
                    *l -= overlap as u32;
                    if *l > 0 {
                        keep.push(c);
                    }
                }
                Child::Object { kind, .. }
                    if !matches!(kind, ObjectKind::Hidden) && overlap > 0 => {}
                _ => keep.push(c),
            }
        }
        // Keep one (empty) run if we deleted them all, so retyped text keeps the formatting.
        if !keep.iter().any(|c| matches!(c, Child::Run { .. })) {
            let (props, rpr_raw) =
                first_run.unwrap_or_else(|| (self.mark_props.clone(), self.mark_rpr_raw.clone()));
            keep.push(Child::Run {
                len: 0,
                props,
                rpr_raw,
            });
        }
        self.children = keep;
        self.text.replace_range(range, "");
        self.source = None;
    }

    /// Splits at byte offset `at` (Enter key). `self` keeps the text before `at` and gets a
    /// copy of the paragraph properties without any section break; the returned paragraph keeps
    /// the original paragraph mark (including a section break, as in Word).
    pub fn split_off(&mut self, at: usize, w: &str) -> Paragraph {
        assert!(self.text.is_char_boundary(at));
        let mut left = Vec::new();
        let mut right = Vec::new();
        let mut pos = 0usize;
        // Containers that opened at the split point and went right. Their end goes there too.
        let mut opened_right = 0;
        for c in std::mem::take(&mut self.children) {
            let len = c.text_len() as usize;
            let (s, e) = (pos, pos + len);
            pos = e;
            if len == 0 {
                // Zero-width at the split point: closers stay left, everything else goes right.
                let goes_left = s < at
                    || (s == at
                        && opened_right == 0
                        && matches!(
                            c,
                            Child::Marker {
                                kind: MarkerKind::Close,
                                ..
                            }
                        ));
                if goes_left {
                    left.push(c)
                } else {
                    if let Child::Marker { kind, .. } = &c {
                        match kind {
                            MarkerKind::Open => opened_right += 1,
                            MarkerKind::Close => opened_right -= 1,
                            MarkerKind::Empty => {}
                        }
                    }
                    right.push(c)
                }
            } else if e <= at {
                left.push(c);
            } else if s >= at {
                right.push(c);
            } else if let Child::Run { props, rpr_raw, .. } = &c {
                // A run straddles the split.
                left.push(Child::Run {
                    len: (at - s) as u32,
                    props: props.clone(),
                    rpr_raw: rpr_raw.clone(),
                });
                right.push(Child::Run {
                    len: (e - at) as u32,
                    props: props.clone(),
                    rpr_raw: rpr_raw.clone(),
                });
            } else {
                // Objects are one character; `at` is a char boundary, so this can't straddle.
                right.push(c);
            }
        }
        let (close, reopen) = balance_markers(&left);
        left.extend(close);
        let mut right_children = reopen;
        right_children.extend(right);

        let tail_text = self.text.split_off(at);
        let tail = Paragraph {
            text: tail_text,
            children: right_children,
            open_tag: Arc::from(format!("<{w}:p>").into_bytes()),
            ppr_raw: self.ppr_raw.clone(),
            props: self.props.clone(),
            mark_props: self.mark_props.clone(),
            mark_rpr_raw: self.mark_rpr_raw.clone(),
            section: self.section.take(),
            source: None,
        };
        self.children = left;
        if tail.section.is_some() {
            self.ppr_raw = self.ppr_raw.as_ref().map(|r| strip_element(r, w, "sectPr"));
        }
        self.source = None;
        tail
    }

    /// Appends `next` (Backspace at the start of `next`, Delete at the end of `self`).
    /// The merged paragraph keeps `self`'s properties, unless `next` ends a section.
    pub fn append(&mut self, next: Paragraph) {
        if next.section.is_some() {
            self.ppr_raw = next.ppr_raw;
            self.props = next.props;
            self.section = next.section;
            self.mark_props = next.mark_props;
            self.mark_rpr_raw = next.mark_rpr_raw;
        }
        self.text.push_str(&next.text);
        self.children.extend(next.children);
        self.source = None;
    }
}

/// For a list of children, returns the end tags that close its unclosed containers (innermost
/// first) and copies of the corresponding start tags to reopen them (outermost first).
pub fn balance_markers(children: &[Child]) -> (Vec<Child>, Vec<Child>) {
    let mut open: Vec<&Raw> = Vec::new();
    for c in children {
        if let Child::Marker { raw, kind } = c {
            match kind {
                MarkerKind::Open => open.push(raw),
                MarkerKind::Close => {
                    open.pop();
                }
                MarkerKind::Empty => {}
            }
        }
    }
    let close = open
        .iter()
        .rev()
        .map(|raw| Child::Marker {
            raw: Arc::from(end_tag_for(raw)),
            kind: MarkerKind::Close,
        })
        .collect();
    let reopen = open
        .iter()
        .map(|raw| Child::Marker {
            raw: (*raw).clone(),
            kind: MarkerKind::Open,
        })
        .collect();
    (close, reopen)
}

fn is_deletion(open_tag: &[u8]) -> bool {
    matches!(revision_of(open_tag), Some((RevKind::Deleted, _)))
}

/// `<w:hyperlink r:id="x">` -> `</w:hyperlink>`.
pub(crate) fn end_tag_for(start: &[u8]) -> Vec<u8> {
    let name: Vec<u8> = start
        .iter()
        .skip(1)
        .take_while(|b| !b.is_ascii_whitespace() && **b != b'>' && **b != b'/')
        .copied()
        .collect();
    let mut out = b"</".to_vec();
    out.extend(name);
    out.push(b'>');
    out
}

/// Removes the first `<w:name …>…</w:name>` (or `<w:name …/>`) element from a fragment.
fn strip_element(raw: &[u8], w: &str, name: &str) -> Raw {
    let open = format!("<{w}:{name}");
    let close = format!("</{w}:{name}>");
    let find = |hay: &[u8], needle: &[u8], from: usize| {
        hay.get(from..)?
            .windows(needle.len())
            .position(|win| win == needle)
            .map(|i| i + from)
    };
    let mut from = 0;
    while let Some(start) = find(raw, open.as_bytes(), from) {
        // Make sure we matched the whole name (`<w:sectPr` not `<w:sectPrChange`).
        let next = raw.get(start + open.len()).copied().unwrap_or(b'>');
        if !(next.is_ascii_whitespace() || next == b'>' || next == b'/') {
            from = start + 1;
            continue;
        }
        let tag_end = find(raw, b">", start).unwrap_or(raw.len() - 1);
        let end = if raw[tag_end - 1] == b'/' {
            tag_end + 1
        } else {
            find(raw, close.as_bytes(), tag_end).map_or(raw.len(), |i| i + close.len())
        };
        let mut out = raw[..start].to_vec();
        out.extend_from_slice(&raw[end..]);
        return Arc::from(out);
    }
    Arc::from(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RunProps;

    fn run(len: u32) -> Child {
        Child::Run {
            len,
            props: Arc::new(RunProps::default()),
            rpr_raw: None,
        }
    }
    fn marker(raw: &str, kind: MarkerKind) -> Child {
        Child::Marker {
            raw: Arc::from(raw.as_bytes()),
            kind,
        }
    }
    fn para(text: &str, children: Vec<Child>) -> Paragraph {
        let mut p = Paragraph::empty(Arc::from(&b"<w:p>"[..]));
        p.text = text.into();
        p.children = children;
        assert!(p.check_invariants());
        p
    }

    #[test]
    fn insert_extends_run_ending_at_caret() {
        let mut p = para(
            "ab",
            vec![
                run(1),
                marker("<w:bookmarkStart/>", MarkerKind::Empty),
                run(1),
            ],
        );
        p.insert_text(1, "XY");
        assert_eq!(p.text, "aXYb");
        assert!(matches!(p.children[0], Child::Run { len: 3, .. }));
        assert!(p.check_invariants() && p.is_modified());
    }

    #[test]
    fn insert_into_empty_paragraph_creates_run() {
        let mut p = para("", vec![]);
        p.insert_text(0, "hi");
        assert!(matches!(p.children[..], [Child::Run { len: 2, .. }]));
    }

    #[test]
    fn delete_across_runs_keeps_markers_and_drops_objects() {
        let obj = Child::Object {
            raw: Arc::from(&b"<w:r/>"[..]),
            kind: ObjectKind::Placeholder {
                width_pt: 1.0,
                height_pt: 1.0,
            },
        };
        let mut p = para(
            "ab\u{fffc}cd",
            vec![
                run(2),
                obj,
                marker("<w:proofErr/>", MarkerKind::Empty),
                run(2),
            ],
        );
        p.delete(1..6);
        assert_eq!(p.text, "ad");
        assert!(p.check_invariants());
        assert_eq!(
            p.children
                .iter()
                .filter(|c| matches!(c, Child::Object { .. }))
                .count(),
            0
        );
        assert_eq!(
            p.children
                .iter()
                .filter(|c| matches!(c, Child::Marker { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn delete_everything_keeps_an_empty_run() {
        let mut p = para("abc", vec![run(3)]);
        p.delete(0..3);
        assert_eq!(p.text, "");
        assert!(matches!(p.children[..], [Child::Run { len: 0, .. }]));
    }

    #[test]
    fn split_inside_hyperlink_closes_and_reopens_it() {
        let mut p = para(
            "abcd",
            vec![
                marker("<w:hyperlink r:id=\"rId5\">", MarkerKind::Open),
                run(4),
                marker("</w:hyperlink>", MarkerKind::Close),
            ],
        );
        let tail = p.split_off(2, "w");
        assert_eq!((p.text.as_str(), tail.text.as_str()), ("ab", "cd"));
        assert!(p.check_invariants() && tail.check_invariants());
        let raws = |q: &Paragraph| -> Vec<String> {
            q.children
                .iter()
                .filter_map(|c| match c {
                    Child::Marker { raw, .. } => Some(String::from_utf8_lossy(raw).into_owned()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(raws(&p), ["<w:hyperlink r:id=\"rId5\">", "</w:hyperlink>"]);
        assert_eq!(
            raws(&tail),
            ["<w:hyperlink r:id=\"rId5\">", "</w:hyperlink>"]
        );
    }

    #[test]
    fn split_moves_section_break_to_tail() {
        let mut p = para("abcd", vec![run(4)]);
        p.ppr_raw = Some(Arc::from(
            &b"<w:pPr><w:jc w:val=\"center\"/><w:sectPr><w:pgSz/></w:sectPr></w:pPr>"[..],
        ));
        p.section = Some(crate::SectionProps::default());
        let tail = p.split_off(4, "w");
        assert!(tail.section.is_some() && p.section.is_none());
        assert_eq!(
            &*p.ppr_raw.unwrap(),
            b"<w:pPr><w:jc w:val=\"center\"/></w:pPr>"
        );
    }

    #[test]
    fn strip_element_matches_whole_name() {
        let raw = b"<w:pPr><w:sectPrChange/><w:sectPr w:x=\"1\"/></w:pPr>";
        assert_eq!(
            &*strip_element(raw, "w", "sectPr"),
            b"<w:pPr><w:sectPrChange/></w:pPr>"
        );
    }
}
