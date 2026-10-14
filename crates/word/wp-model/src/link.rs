//! Hyperlinks: `w:hyperlink` containers around runs, kept as Open/Close markers.

use std::ops::Range;
use std::sync::Arc;

use crate::format::edit_run_props;
use crate::{Child, MarkerKind, Paragraph, Raw, RunEdit};

const LINK_STYLE: &str = "Hyperlink";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The text covered by the link.
    pub range: Range<usize>,
    /// Relationship id of an external target (`r:id`).
    pub rel_id: Option<String>,
    /// Bookmark name of a target inside the document (`w:anchor`).
    pub anchor: Option<String>,
    open: usize,
    close: usize,
}

/// Attributes of a start tag as (qualified name, unescaped value).
pub fn tag_attrs(tag: &[u8]) -> Vec<(String, String)> {
    let s = String::from_utf8_lossy(tag);
    let s = s.trim_start_matches('<');
    let mut rest = s.find(|c: char| c.is_whitespace()).map_or("", |i| &s[i..]);
    let mut out = Vec::new();
    while let Some(eq) = rest.find('=') {
        let name = rest[..eq].trim().to_owned();
        let after = rest[eq + 1..].trim_start();
        let Some(q) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            break;
        };
        let Some(end) = after[1..].find(q) else { break };
        out.push((name, unescape(&after[1..1 + end])));
        rest = &after[end + 2..];
    }
    out
}

fn unescape(v: &str) -> String {
    v.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Escapes an attribute value.
pub fn escape_attr(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn is_link_tag(raw: &[u8], w: &str) -> bool {
    let name = format!("<{w}:hyperlink");
    raw.starts_with(name.as_bytes())
        && raw
            .get(name.len())
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
}

/// A `w:hyperlink` start tag for an external target (relationship `rel_id`) or, when `rel_id`
/// is `None`, a bookmark `anchor` in the document.
pub fn link_tag(w: &str, rel_id: Option<&str>, anchor: Option<&str>) -> Raw {
    const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let target = match (rel_id, anchor) {
        (Some(id), _) => format!(" r:id=\"{}\" xmlns:r=\"{R}\"", escape_attr(id)),
        (None, Some(a)) => format!(" {w}:anchor=\"{}\"", escape_attr(a)),
        (None, None) => String::new(),
    };
    Arc::from(format!("<{w}:hyperlink{target} {w}:history=\"1\">").into_bytes())
}

impl Paragraph {
    /// Every hyperlink in the paragraph, in order of their start tags.
    pub fn links(&self, w: &str) -> Vec<Link> {
        let mut out = Vec::new();
        // (child index, text offset, is a hyperlink) of the open containers.
        let mut stack: Vec<(usize, usize, bool)> = Vec::new();
        let mut at = 0usize;
        for (i, c) in self.children.iter().enumerate() {
            if let Child::Marker { raw, kind } = c {
                match kind {
                    MarkerKind::Open => stack.push((i, at, is_link_tag(raw, w))),
                    MarkerKind::Close => {
                        if let Some((open, start, true)) = stack.pop() {
                            let Child::Marker { raw: tag, .. } = &self.children[open] else {
                                continue;
                            };
                            let attrs = tag_attrs(tag);
                            let get = |local: &str, w_ns: bool| {
                                attrs.iter().find_map(|(n, v)| {
                                    let (p, l) = n.split_once(':').unwrap_or(("", n));
                                    (l == local && (p == w) == w_ns).then(|| v.clone())
                                })
                            };
                            out.push(Link {
                                range: start..at,
                                rel_id: get("id", false),
                                anchor: get("anchor", true),
                                open,
                                close: i,
                            });
                        }
                    }
                    MarkerKind::Empty => {}
                }
            }
            at += c.text_len() as usize;
        }
        out.sort_by_key(|l| l.open);
        out
    }

    /// The link containing `offset` (or ending at it).
    pub fn link_at(&self, offset: usize, w: &str) -> Option<Link> {
        let links = self.links(w);
        links
            .iter()
            .find(|l| l.range.contains(&offset))
            .or_else(|| {
                links
                    .iter()
                    .find(|l| l.range.end == offset && !l.range.is_empty())
            })
            .cloned()
    }

    /// Removes one link's container, keeping its text (and dropping the Hyperlink style).
    fn unlink(&mut self, link: &Link, w: &str) {
        let w_style = Some(LINK_STYLE);
        self.children.remove(link.close);
        self.children.remove(link.open);
        let mut at = 0usize;
        for c in &mut self.children {
            let len = c.text_len() as usize;
            if let Child::Run { props, rpr_raw, .. } = c
                && at >= link.range.start
                && at + len <= link.range.end
                && props.style.as_deref() == w_style
            {
                let (p, r) =
                    edit_run_props(props, rpr_raw.as_deref(), w, &RunEdit::CharStyle(None));
                *props = Arc::new(p);
                *rpr_raw = r;
            }
            at += len;
        }
        self.merge_runs();
        self.source = None;
    }

    /// Removes every link that overlaps `range` (or contains it, for an empty range).
    pub fn unlink_range(&mut self, range: Range<usize>, w: &str) {
        let hits = |l: &Link| {
            if range.is_empty() {
                l.range.start <= range.start && range.start <= l.range.end
            } else {
                l.range.start < range.end && range.start < l.range.end
            }
        };
        while let Some(l) = self.links(w).into_iter().find(hits) {
            self.unlink(&l, w);
        }
    }

    /// Makes `range` a hyperlink with start tag `open_tag`, replacing links it overlaps.
    /// Returns false (leaving the paragraph as it was) if the range would cut across another
    /// container such as a tracked change or content control.
    pub fn link_range(&mut self, range: Range<usize>, open_tag: Raw, w: &str) -> bool {
        if range.is_empty() || range.end > self.text.len() {
            return false;
        }
        let before = self.clone();
        self.unlink_range(range.clone(), w);
        let mut start = self.boundary(range.start);
        let mut end = self.boundary(range.end);
        // Leave zero-width children at the end outside, unless they close something opened
        // inside the range.
        while end > start && self.children[end - 1].text_len() == 0 {
            end -= 1;
        }
        let depth = |c: &[Child]| {
            let (mut d, mut min) = (0i32, 0i32);
            for x in c {
                match x {
                    Child::Marker {
                        kind: MarkerKind::Open,
                        ..
                    } => d += 1,
                    Child::Marker {
                        kind: MarkerKind::Close,
                        ..
                    } => {
                        d -= 1;
                        min = min.min(d);
                    }
                    _ => {}
                }
            }
            (d, min)
        };
        while end < self.children.len()
            && depth(&self.children[start..end]).0 > 0
            && matches!(
                self.children[end],
                Child::Marker {
                    kind: MarkerKind::Close,
                    ..
                }
            )
        {
            end += 1;
        }
        while start > 0
            && depth(&self.children[start..end]).1 < 0
            && matches!(
                self.children[start - 1],
                Child::Marker {
                    kind: MarkerKind::Open,
                    ..
                }
            )
        {
            start -= 1;
        }
        if depth(&self.children[start..end]) != (0, 0) {
            *self = before;
            return false;
        }
        let close = Arc::from(format!("</{w}:hyperlink>").into_bytes());
        self.children.insert(
            end,
            Child::Marker {
                raw: close,
                kind: MarkerKind::Close,
            },
        );
        self.children.insert(
            start,
            Child::Marker {
                raw: open_tag,
                kind: MarkerKind::Open,
            },
        );
        self.format_range(range, w, &RunEdit::CharStyle(Some(LINK_STYLE.to_owned())));
        self.source = None;
        true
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
    fn link_and_unlink() {
        let mut p = para("see the docs here");
        assert!(p.link_range(8..12, link_tag("w", Some("rId9"), None), "w"));
        let links = p.links("w");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].range, 8..12);
        assert_eq!(links[0].rel_id.as_deref(), Some("rId9"));
        let s = xml(&p);
        assert!(s.contains("<w:hyperlink r:id=\"rId9\""), "{s}");
        assert!(s.contains("<w:rStyle w:val=\"Hyperlink\"/></w:rPr><w:t xml:space=\"preserve\">docs</w:t></w:r></w:hyperlink>"), "{s}");
        assert_eq!(p.link_at(10, "w").map(|l| l.range), Some(8..12));
        assert_eq!(p.link_at(12, "w").map(|l| l.range), Some(8..12));
        assert!(p.link_at(3, "w").is_none());
        // Relinking an overlapping range replaces the old link.
        assert!(p.link_range(4..12, link_tag("w", None, Some("top")), "w"));
        let links = p.links("w");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].anchor.as_deref(), Some("top"));
        p.unlink_range(5..5, "w");
        assert!(p.links("w").is_empty());
        assert!(!xml(&p).contains("rStyle"), "{}", xml(&p));
        assert!(p.check_invariants());
    }

    #[test]
    fn refuses_to_cut_across_containers() {
        let mut p = para("abcdef");
        p.children = vec![
            Child::Run {
                len: 2,
                props: Arc::new(RunProps::default()),
                rpr_raw: None,
            },
            Child::Marker {
                raw: Arc::from(&b"<w:ins w:id=\"1\">"[..]),
                kind: MarkerKind::Open,
            },
            Child::Run {
                len: 4,
                props: Arc::new(RunProps::default()),
                rpr_raw: None,
            },
            Child::Marker {
                raw: Arc::from(&b"</w:ins>"[..]),
                kind: MarkerKind::Close,
            },
        ];
        // Half inside the insertion: refused.
        assert!(!p.link_range(0..4, link_tag("w", Some("r1"), None), "w"));
        assert!(p.links("w").is_empty());
        // The whole insertion plus text before it: allowed (the link wraps the container).
        assert!(p.link_range(0..6, link_tag("w", Some("r1"), None), "w"));
        let s = xml(&p);
        assert!(s.contains("<w:hyperlink"), "{s}");
        assert!(
            s.find("</w:ins>").unwrap() < s.find("</w:hyperlink>").unwrap(),
            "{s}"
        );
    }

    #[test]
    fn parses_attributes() {
        let a = tag_attrs(b"<w:hyperlink r:id=\"rId4\" w:history='1' w:tooltip=\"a &amp; b\">");
        assert_eq!(a[0], ("r:id".to_owned(), "rId4".to_owned()));
        assert_eq!(a[2].1, "a & b");
    }
}
