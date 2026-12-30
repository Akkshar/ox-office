//! A small element tree with byte spans, for parsing fragments (one paragraph, a style sheet)
//! while keeping exact source ranges for verbatim round-tripping.

use std::collections::HashMap;

use quick_xml::events::{BytesStart, Event, attributes::Attribute};
use quick_xml::{Reader, XmlVersion};

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ns {
    W,
    Wp,
    A,
    R,
    Mc,
    M,
    Other,
}

pub fn ns_of(uri: &str) -> Ns {
    match uri {
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
        | "http://purl.oclc.org/ooxml/wordprocessingml/main" => Ns::W,
        "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
        | "http://purl.oclc.org/ooxml/drawingml/wordprocessingDrawing" => Ns::Wp,
        "http://schemas.openxmlformats.org/drawingml/2006/main"
        | "http://purl.oclc.org/ooxml/drawingml/main" => Ns::A,
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
        | "http://purl.oclc.org/ooxml/officeDocument/relationships" => Ns::R,
        "http://schemas.openxmlformats.org/markup-compatibility/2006" => Ns::Mc,
        "http://schemas.openxmlformats.org/officeDocument/2006/math"
        | "http://purl.oclc.org/ooxml/officeDocument/math" => Ns::M,
        _ => Ns::Other,
    }
}

/// Prefix -> namespace bindings in scope (seeded from the document root for fragments).
pub type NsMap = HashMap<String, Ns>;

#[derive(Debug, Clone)]
pub struct Node {
    pub ns: Ns,
    pub local: String,
    /// Attributes by local name (prefixes dropped; OOXML attribute names don't collide).
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    /// Direct text content with entities resolved.
    pub text: String,
    /// Byte range of the whole element in the parsed input.
    pub start: usize,
    pub end: usize,
    /// End of the start tag (== `end` for an empty element).
    pub tag_end: usize,
}

impl Node {
    pub fn is(&self, ns: Ns, local: &str) -> bool {
        self.ns == ns && self.local == local
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn child(&self, ns: Ns, local: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.is(ns, local))
    }

    pub fn w(&self, local: &str) -> Option<&Node> {
        self.child(Ns::W, local)
    }

    pub fn ws<'a>(&'a self, local: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.is(Ns::W, local))
    }

    /// Depth-first search for the first descendant matching.
    pub fn find(&self, ns: Ns, local: &str) -> Option<&Node> {
        for c in &self.children {
            if c.is(ns, local) {
                return Some(c);
            }
            if let Some(n) = c.find(ns, local) {
                return Some(n);
            }
        }
        None
    }

    pub fn raw<'a>(&self, src: &'a [u8]) -> &'a [u8] {
        &src[self.start..self.end]
    }
}

/// Deepest nesting accepted. The tree is walked and dropped recursively.
const MAX_DEPTH: usize = 256;

/// Parses the first element of `src` (and everything inside it) into a tree.
pub fn parse(src: &[u8], scope: &NsMap) -> Result<Node> {
    let mut reader = Reader::from_reader(src);
    let mut stack: Vec<(Node, NsMap)> = Vec::new();
    let mut scope = scope.clone();
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(Error::Xml)?;
        let pos = reader.buffer_position() as usize;
        match event {
            Event::Start(_) if stack.len() == MAX_DEPTH => {
                return Err(Error::Malformed("elements nested too deeply"));
            }
            Event::Start(e) => {
                let (node, inner) = open(&e, &scope, start, pos)?;
                stack.push((node, std::mem::replace(&mut scope, inner)));
            }
            Event::Empty(e) => {
                let (mut node, _) = open(&e, &scope, start, pos)?;
                node.end = pos;
                match stack.last_mut() {
                    Some((parent, _)) => parent.children.push(node),
                    None => return Ok(node),
                }
            }
            Event::End(_) => {
                let (mut node, outer) =
                    stack.pop().ok_or(Error::Malformed("unbalanced end tag"))?;
                scope = outer;
                node.end = pos;
                match stack.last_mut() {
                    Some((parent, _)) => parent.children.push(node),
                    None => return Ok(node),
                }
            }
            Event::Text(t) => {
                if let Some((node, _)) = stack.last_mut() {
                    node.text.push_str(&t.xml10_content());
                }
            }
            Event::CData(t) => {
                if let Some((node, _)) = stack.last_mut() {
                    node.text.push_str(&t.into_inner());
                }
            }
            Event::GeneralRef(r) => {
                if let Some((node, _)) = stack.last_mut() {
                    if let Ok(Some(c)) = r.resolve_char_ref() {
                        node.text.push(c);
                    } else {
                        node.text.push_str(match &*r {
                            "amp" => "&",
                            "lt" => "<",
                            "gt" => ">",
                            "quot" => "\"",
                            "apos" => "'",
                            _ => "",
                        });
                    }
                }
            }
            Event::Eof => return Err(Error::Malformed("unexpected end of XML")),
            _ => {}
        }
    }
}

/// The attributes of a start tag, or an error if the tag's name or an attribute is damaged.
pub fn attributes<'a>(e: &'a BytesStart<'_>) -> Result<Vec<Attribute<'a>>> {
    if !is_name(e.name().into_inner()) {
        return Err(Error::Malformed("damaged element name"));
    }
    e.attributes()
        .map(|a| match a {
            Ok(a) if is_name(a.key.into_inner()) => Ok(a),
            Ok(_) => Err(Error::Malformed("damaged attribute name")),
            Err(e) => Err(Error::Xml(e.into())),
        })
        .collect()
}

/// `local` or `prefix:local`. Any letter outside ASCII passes, so this never refuses a sound name.
fn is_name(name: &str) -> bool {
    let sound = |part: &str| {
        !part.is_empty()
            && !part.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '.'))
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_') || !c.is_ascii())
    };
    let (prefix, local) = name.split_once(':').unwrap_or(("x", name));
    sound(prefix) && sound(local)
}

fn open(e: &BytesStart<'_>, scope: &NsMap, start: usize, tag_end: usize) -> Result<(Node, NsMap)> {
    let mut inner = scope.clone();
    let mut attrs = Vec::new();
    for a in attributes(e)? {
        let key = a.key.into_inner();
        let value = a
            .normalized_value(XmlVersion::Implicit1_0)
            .map(|v| v.into_owned())
            .unwrap_or_default();
        if let Some(prefix) = key.strip_prefix("xmlns:") {
            inner.insert(prefix.to_owned(), ns_of(&value));
        } else if key == "xmlns" {
            inner.insert(String::new(), ns_of(&value));
        } else {
            let local = key.rsplit_once(':').map_or(key, |(_, l)| l);
            attrs.push((local.to_owned(), value));
        }
    }
    let qname = e.name().into_inner();
    let (prefix, local) = qname.split_once(':').unwrap_or(("", qname));
    let ns = inner.get(prefix).copied().unwrap_or(Ns::Other);
    let node = Node {
        ns,
        local: local.to_owned(),
        attrs,
        children: Vec::new(),
        text: String::new(),
        start,
        end: tag_end,
        tag_end,
    };
    Ok((node, inner))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_and_namespaces() {
        let src = br#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:r><w:t xml:space="preserve"> a &amp; b</w:t></w:r><w:bookmarkStart w:id="0"/></w:p>"#;
        let p = parse(src, &NsMap::new()).unwrap();
        assert!(p.is(Ns::W, "p"));
        assert_eq!(p.end, src.len());
        let r = p.w("r").unwrap();
        assert_eq!(
            r.raw(src),
            br#"<w:r><w:t xml:space="preserve"> a &amp; b</w:t></w:r>"#
        );
        assert_eq!(r.w("t").unwrap().text, " a & b");
        let bm = p.w("bookmarkStart").unwrap();
        assert_eq!(bm.attr("id"), Some("0"));
        assert_eq!(bm.tag_end, bm.end);
    }
}
