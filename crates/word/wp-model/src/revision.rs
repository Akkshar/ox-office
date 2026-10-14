//! Tracked changes: `w:ins` / `w:del` (and `w:moveTo` / `w:moveFrom`) containers around runs,
//! deleted text kept as [`ObjectKind::Deleted`], and revision marks on paragraph marks.

use std::sync::Arc;

use crate::format::{PPR_ORDER, RPR_ORDER, child_raw, patch_child};
use crate::link::{escape_attr, tag_attrs};
use crate::{Child, MarkerKind, OBJECT, ObjectKind, Paragraph, Raw, escape_text};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevKind {
    Inserted,
    Deleted,
}

/// Local name of a start tag (`<w:ins w:id="1">` -> `ins`).
fn tag_local(raw: &[u8]) -> &str {
    let s = std::str::from_utf8(&raw[..raw.len().min(32)]).unwrap_or("");
    let name = s
        .trim_start_matches('<')
        .split([' ', '>', '/'])
        .next()
        .unwrap_or("");
    name.rsplit(':').next().unwrap_or(name)
}

/// Whether a container start tag is a revision, and its author.
pub fn revision_of(open_tag: &[u8]) -> Option<(RevKind, Option<String>)> {
    let kind = match tag_local(open_tag) {
        "ins" | "moveTo" => RevKind::Inserted,
        "del" | "moveFrom" => RevKind::Deleted,
        _ => return None,
    };
    let author = tag_attrs(open_tag)
        .into_iter()
        .find(|(n, _)| n.rsplit(':').next() == Some("author"))
        .map(|(_, v)| v);
    Some((kind, author))
}

/// A revision start tag (`kind` is `ins` or `del`).
pub fn rev_tag(w: &str, kind: &str, id: u32, author: &str, date: &str) -> Raw {
    Arc::from(
        format!(
            "<{w}:{kind} {w}:id=\"{id}\" {w}:author=\"{}\" {w}:date=\"{}\">",
            escape_attr(author),
            escape_attr(date)
        )
        .into_bytes(),
    )
}

/// The revision element for a paragraph mark (`<w:ins …/>` inside `w:pPr/w:rPr`).
pub fn rev_mark(w: &str, kind: &str, id: u32, author: &str, date: &str) -> Vec<u8> {
    let mut v = rev_tag(w, kind, id, author, date).to_vec();
    v.pop();
    v.extend_from_slice(b"/>");
    v
}

/// What happens to a paragraph after its revisions are resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkFate {
    Keep,
    /// The paragraph mark goes away: merge with the next paragraph.
    MergeWithNext,
}

impl Paragraph {
    /// The paragraph mark's revision, if any.
    pub fn mark_revision(&self, w: &str) -> Option<RevKind> {
        let rpr = child_raw(self.ppr_raw.as_deref()?, w, "pPr", "rPr")?;
        if child_raw(&rpr, w, "rPr", "ins").is_some() {
            Some(RevKind::Inserted)
        } else if child_raw(&rpr, w, "rPr", "del").is_some() {
            Some(RevKind::Deleted)
        } else {
            None
        }
    }

    /// Sets (or with `None` removes) the paragraph mark's `kind` revision element.
    pub fn set_mark_revision(&mut self, w: &str, kind: &str, value: Option<Vec<u8>>) {
        let rpr = self
            .ppr_raw
            .as_deref()
            .and_then(|p| child_raw(p, w, "pPr", "rPr"));
        let rpr = patch_child(rpr.as_deref(), w, "rPr", RPR_ORDER, kind, value);
        self.ppr_raw = patch_child(
            self.ppr_raw.as_deref(),
            w,
            "pPr",
            PPR_ORDER,
            "rPr",
            rpr.as_ref().map(|r| r.to_vec()),
        );
        self.mark_rpr_raw = rpr;
        self.source = None;
    }

    pub fn has_revisions(&self, w: &str) -> bool {
        self.mark_revision(w).is_some()
            || self.children.iter().any(|c| match c {
                Child::Marker { raw, .. } => {
                    revision_of(raw).is_some()
                        || matches!(tag_local(raw), "moveFromRangeStart" | "moveToRangeStart")
                }
                Child::Object {
                    kind: ObjectKind::Deleted { .. },
                    ..
                } => true,
                Child::Run {
                    rpr_raw: Some(r), ..
                } => child_raw(r, w, "rPr", "rPrChange").is_some(),
                _ => false,
            })
            || self
                .ppr_raw
                .as_deref()
                .is_some_and(|p| child_raw(p, w, "pPr", "pPrChange").is_some())
    }

    /// Accepts (or rejects) every revision in the paragraph. Formatting changes are kept as they
    /// are when rejecting.
    pub fn resolve_revisions(&mut self, accept: bool, w: &str) -> MarkFate {
        if !self.has_revisions(w) {
            return MarkFate::Keep;
        }
        let drop_kind = if accept {
            RevKind::Deleted
        } else {
            RevKind::Inserted
        };
        let mut text = String::with_capacity(self.text.len());
        let mut children = Vec::with_capacity(self.children.len());
        // Open containers: Some(kind) for revisions (unwrapped), None for others (kept).
        let mut stack: Vec<Option<RevKind>> = Vec::new();
        let mut at = 0usize;
        for c in std::mem::take(&mut self.children) {
            let len = c.text_len() as usize;
            let src = &self.text[at..at + len];
            at += len;
            let dropped = stack.contains(&Some(drop_kind));
            match c {
                Child::Marker {
                    ref raw,
                    kind: MarkerKind::Open,
                } => {
                    let rev = revision_of(raw).map(|r| r.0);
                    stack.push(rev);
                    if rev.is_none() {
                        children.push(c);
                    }
                }
                Child::Marker {
                    kind: MarkerKind::Close,
                    ..
                } => {
                    if stack.pop().flatten().is_none() {
                        children.push(c);
                    }
                }
                Child::Marker { ref raw, .. } => {
                    if !matches!(
                        tag_local(raw),
                        "moveFromRangeStart"
                            | "moveFromRangeEnd"
                            | "moveToRangeStart"
                            | "moveToRangeEnd"
                    ) {
                        children.push(c);
                    }
                }
                _ if dropped => {}
                Child::Object {
                    kind:
                        ObjectKind::Deleted {
                            text: t,
                            props,
                            rpr_raw,
                        },
                    ..
                } => {
                    if !accept {
                        text.push_str(&t);
                        children.push(Child::Run {
                            len: t.len() as u32,
                            props,
                            rpr_raw,
                        });
                    }
                }
                Child::Run {
                    len,
                    props,
                    rpr_raw,
                } => {
                    let rpr_raw = if accept {
                        rpr_raw.and_then(|r| {
                            patch_child(Some(&r), w, "rPr", RPR_ORDER, "rPrChange", None)
                        })
                    } else {
                        rpr_raw
                    };
                    text.push_str(src);
                    children.push(Child::Run {
                        len,
                        props,
                        rpr_raw,
                    });
                }
                Child::Object { .. } => {
                    text.push_str(src);
                    children.push(c);
                }
            }
        }
        self.text = text;
        self.children = children;
        if !self.children.iter().any(|c| matches!(c, Child::Run { .. })) {
            self.children.push(Child::Run {
                len: 0,
                props: self.mark_props.clone(),
                rpr_raw: self.mark_rpr_raw.clone(),
            });
        }
        if accept {
            self.ppr_raw = self
                .ppr_raw
                .as_deref()
                .and_then(|p| patch_child(Some(p), w, "pPr", PPR_ORDER, "pPrChange", None));
        }
        self.merge_runs();
        self.source = None;
        let fate = match self.mark_revision(w) {
            Some(k) if k == drop_kind => MarkFate::MergeWithNext,
            _ => MarkFate::Keep,
        };
        self.set_mark_revision(w, "ins", None);
        self.set_mark_revision(w, "del", None);
        fate
    }

    /// Whether typing at `at` extends text inside an insertion revision.
    fn typing_inside_insertion(&self, at: usize) -> bool {
        let mut stack: Vec<Option<RevKind>> = Vec::new();
        let mut pos = 0usize;
        let mut starts_here = None;
        for c in &self.children {
            let len = c.text_len() as usize;
            match c {
                Child::Marker {
                    raw,
                    kind: MarkerKind::Open,
                } => stack.push(revision_of(raw).map(|r| r.0)),
                Child::Marker {
                    kind: MarkerKind::Close,
                    ..
                } => {
                    stack.pop();
                }
                Child::Run { .. } => {
                    let inside = stack.last() == Some(&Some(RevKind::Inserted));
                    if pos < at && at <= pos + len {
                        return inside;
                    }
                    if pos == at && starts_here.is_none() {
                        starts_here = Some(inside);
                    }
                }
                _ => {}
            }
            pos += len;
        }
        starts_here.unwrap_or(false)
    }

    /// Inserts `text` at `at` as a tracked insertion (`open_tag` is a `w:ins` start tag).
    pub fn insert_tracked(&mut self, at: usize, text: &str, open_tag: Raw, w: &str) {
        if text.is_empty() {
            return;
        }
        if self.typing_inside_insertion(at) {
            self.insert_text(at, text);
            return;
        }
        let (props, rpr_raw) = self.run_format_at(at);
        let i = self.boundary(at);
        let close = Arc::from(format!("</{w}:ins>").into_bytes());
        self.children.splice(
            i..i,
            [
                Child::Marker {
                    raw: open_tag,
                    kind: MarkerKind::Open,
                },
                Child::Run {
                    len: text.len() as u32,
                    props,
                    rpr_raw,
                },
                Child::Marker {
                    raw: close,
                    kind: MarkerKind::Close,
                },
            ],
        );
        self.text.insert_str(at, text);
        self.source = None;
    }

    /// Deletes `range` as a tracked deletion: text becomes [`ObjectKind::Deleted`] objects in
    /// `w:del` containers (`open_tag` makes their start tags); text inside insertions is simply
    /// removed. Returns where the range ends afterwards.
    pub fn delete_tracked(
        &mut self,
        range: std::ops::Range<usize>,
        mut open_tag: impl FnMut() -> Raw,
        w: &str,
    ) -> usize {
        if range.is_empty() {
            return range.start;
        }
        let s = self.boundary(range.start);
        let e = self.boundary(range.end);
        // Container stack at the start of the range.
        let mut stack: Vec<Option<RevKind>> = Vec::new();
        for c in &self.children[..s] {
            match c {
                Child::Marker {
                    raw,
                    kind: MarkerKind::Open,
                } => stack.push(revision_of(raw).map(|r| r.0)),
                Child::Marker {
                    kind: MarkerKind::Close,
                    ..
                } => {
                    stack.pop();
                }
                _ => {}
            }
        }
        let mut new_text = String::new();
        let mut out = Vec::new();
        let mut at = range.start;
        for c in self.children.drain(s..e) {
            let len = c.text_len() as usize;
            let src = self.text[at..at + len].to_owned();
            at += len;
            let in_ins = stack.contains(&Some(RevKind::Inserted));
            let in_del = stack.contains(&Some(RevKind::Deleted));
            match c {
                Child::Marker {
                    ref raw,
                    kind: MarkerKind::Open,
                } => {
                    stack.push(revision_of(raw).map(|r| r.0));
                    out.push(c);
                }
                Child::Marker {
                    kind: MarkerKind::Close,
                    ..
                } => {
                    stack.pop();
                    out.push(c);
                }
                Child::Run { .. } if in_ins => {}
                Child::Run {
                    len,
                    props,
                    rpr_raw,
                } if len > 0 && !in_del => {
                    let mut raw = format!("<{w}:r>").into_bytes();
                    if let Some(r) = &rpr_raw {
                        raw.extend_from_slice(r);
                    }
                    raw.extend_from_slice(
                        format!("<{w}:delText xml:space=\"preserve\">").as_bytes(),
                    );
                    escape_text(&src, &mut raw);
                    raw.extend_from_slice(format!("</{w}:delText></{w}:r>").as_bytes());
                    out.push(Child::Marker {
                        raw: open_tag(),
                        kind: MarkerKind::Open,
                    });
                    out.push(Child::Object {
                        raw: Arc::from(raw),
                        kind: ObjectKind::Deleted {
                            text: src,
                            props,
                            rpr_raw,
                        },
                    });
                    out.push(Child::Marker {
                        raw: Arc::from(format!("</{w}:del>").into_bytes()),
                        kind: MarkerKind::Close,
                    });
                    new_text.push(OBJECT);
                }
                Child::Object { .. } if in_ins => {}
                other => {
                    new_text.push_str(&src);
                    out.push(other);
                }
            }
        }
        self.children.splice(s..s, out);
        self.text.replace_range(range.clone(), &new_text);
        self.merge_runs();
        self.source = None;
        range.start + new_text.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RunProps;
    use crate::xml::write_block;

    fn para(text: &str) -> Paragraph {
        let mut p = Paragraph::empty(Arc::from(&b"<w:p>"[..]));
        p.text = text.to_owned();
        p.children = vec![Child::Run {
            len: text.len() as u32,
            props: Arc::new(RunProps::default()),
            rpr_raw: None,
        }];
        p
    }

    fn xml(p: &Paragraph) -> String {
        let mut out = Vec::new();
        write_block(&crate::Block::Para(p.clone()), "w", &mut out);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn tracked_edits_accept_and_reject() {
        let mut id = 0;
        let mut p = para("one two three");
        p.insert_tracked(4, "big ", rev_tag("w", "ins", 1, "A", "D"), "w");
        p.insert_tracked(8, "red ", rev_tag("w", "ins", 2, "A", "D"), "w");
        assert_eq!(p.text, "one big red two three");
        // Typing at the end of an insertion extends it.
        assert_eq!(
            p.children
                .iter()
                .filter(|c| matches!(
                    c,
                    Child::Marker {
                        kind: MarkerKind::Open,
                        ..
                    }
                ))
                .count(),
            1
        );
        let end = p.delete_tracked(
            16..21,
            || {
                id += 1;
                rev_tag("w", "del", 100 + id, "A", "D")
            },
            "w",
        );
        assert_eq!(end, 16 + OBJECT.len_utf8());
        let s = xml(&p);
        assert!(s.contains("<w:del w:id=\"101\" w:author=\"A\" w:date=\"D\"><w:r><w:delText xml:space=\"preserve\">three</w:delText></w:r></w:del>"), "{s}");
        assert!(p.check_invariants());
        // Deleting inside our own insertion removes the text outright.
        p.delete_tracked(4..8, || rev_tag("w", "del", 9, "A", "D"), "w");
        assert_eq!(p.text, "one red two \u{fffc}");

        let mut acc = p.clone();
        assert_eq!(acc.resolve_revisions(true, "w"), MarkFate::Keep);
        assert_eq!(acc.text, "one red two ");
        assert!(!acc.has_revisions("w"));
        let mut rej = p.clone();
        rej.resolve_revisions(false, "w");
        assert_eq!(rej.text, "one two three");
        assert!(!xml(&rej).contains("w:ins"));
    }

    #[test]
    fn paragraph_mark_revisions() {
        let mut p = para("x");
        p.set_mark_revision("w", "del", Some(rev_mark("w", "del", 5, "A", "D")));
        assert_eq!(p.mark_revision("w"), Some(RevKind::Deleted));
        assert!(xml(&p).contains("<w:pPr><w:rPr><w:del w:id=\"5\""));
        assert_eq!(p.resolve_revisions(true, "w"), MarkFate::MergeWithNext);
        assert_eq!(p.mark_revision("w"), None);
        assert!(!xml(&p).contains("w:pPr"));
    }
}
