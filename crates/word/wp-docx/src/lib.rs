//! Reads and writes .docx into wp-model losslessly.
//!
//! M0 spike: streams the main document part and extracts paragraphs, runs and text, which is
//! enough to time parsing on huge files. Properties, tables, fields and round-trip `Extras` come
//! in M1/M2.

use std::path::Path;

use quick_xml::NsReader;
use quick_xml::events::Event;
use quick_xml::name::{Namespace, ResolveResult};
use wp_model::{Document, Paragraph, Run};

/// WordprocessingML main namespace (Transitional).
pub const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
/// WordprocessingML main namespace (ISO 29500 Strict).
pub const W_NS_STRICT: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Package(#[from] ox_opc::Error),
    #[error("xml: {0}")]
    Xml(#[from] quick_xml::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn open(path: impl AsRef<Path>) -> Result<Document> {
    let mut pkg = ox_opc::Package::open(path)?;
    let main = pkg.main_document()?;
    let xml = pkg.read_part(&main)?;
    parse_document_xml(&xml)
}

fn is_w(ns: &ResolveResult<'_>) -> bool {
    matches!(ns, ResolveResult::Bound(Namespace(n)) if *n == W_NS || *n == W_NS_STRICT)
}

/// Parses `word/document.xml` into paragraphs. Text inside `w:t` (and `w:delText`) counts;
/// `w:tab`/`w:br`/`w:cr` inside a run map to Word's control characters.
///
/// Spike limitation: text-box content (`w:txbxContent`) is skipped. It is a separate story in
/// the real model.
pub fn parse_document_xml(xml: &[u8]) -> Result<Document> {
    let mut reader = NsReader::from_reader(xml);
    let mut doc = Document::default();
    let mut para: Option<Paragraph> = None;
    let mut in_run = false;
    let mut in_text = false;
    let mut run_start = 0usize;
    let mut skip_depth = 0u32;

    loop {
        let (ns, event) = reader.read_resolved_event()?;
        match event {
            Event::Start(e) if is_w(&ns) && e.local_name().into_inner() == "txbxContent" => {
                skip_depth += 1
            }
            Event::End(e) if is_w(&ns) && e.local_name().into_inner() == "txbxContent" => {
                skip_depth -= 1
            }
            _ if skip_depth > 0 => {}
            Event::Start(e) if is_w(&ns) => match e.local_name().into_inner() {
                "p" => para = Some(Paragraph::default()),
                "r" => {
                    in_run = true;
                    run_start = para.as_ref().map_or(0, |p| p.text.len());
                }
                "t" | "delText" => in_text = true,
                _ => {}
            },
            Event::Empty(e) if is_w(&ns) => match e.local_name().into_inner() {
                "p" => doc.body.push(Paragraph::default()),
                // `w:tab` also appears in `w:pPr/w:tabs` as a tab-stop definition.
                "tab" if in_run => push(&mut para, "\t"),
                "br" | "cr" if in_run => push(&mut para, "\u{b}"),
                _ => {}
            },
            Event::End(e) if is_w(&ns) => match e.local_name().into_inner() {
                "p" => doc.body.extend(para.take()),
                "r" => {
                    in_run = false;
                    if let Some(p) = para.as_mut() {
                        let len = (p.text.len() - run_start) as u32;
                        if len > 0 {
                            p.runs.push(Run { len });
                        }
                    }
                }
                "t" | "delText" => in_text = false,
                _ => {}
            },
            Event::Text(t) if in_text => push(&mut para, &t.xml10_content()),
            Event::GeneralRef(r) if in_text => {
                if let Some(c) = r.resolve_char_ref()? {
                    push(&mut para, c.encode_utf8(&mut [0; 4]));
                } else if let Some(s) = predefined_entity(&r) {
                    push(&mut para, s);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(doc)
}

fn push(para: &mut Option<Paragraph>, s: &str) {
    if let Some(p) = para.as_mut() {
        p.text.push_str(s);
    }
}

fn predefined_entity(r: &str) -> Option<&'static str> {
    Some(match r {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_paragraphs_runs_and_entities() {
        let xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <w:body>
              <w:p><w:r><w:t>Fish &amp; chips</w:t></w:r><w:r><w:tab/><w:t xml:space="preserve"> &#x263A;</w:t></w:r></w:p>
              <w:p/>
              <w:p><w:r><w:t>a</w:t><w:br/><w:t>b</w:t></w:r></w:p>
            </w:body></w:document>"#;
        let doc = parse_document_xml(xml).unwrap();
        assert_eq!(doc.body.len(), 3);
        assert_eq!(doc.body[0].text, "Fish & chips\t \u{263A}");
        assert_eq!(doc.body[0].runs, vec![Run { len: 12 }, Run { len: 5 }]);
        assert_eq!(doc.body[1].text, "");
        assert_eq!(doc.body[2].text, "a\u{b}b");
    }

    #[test]
    fn tab_stops_and_text_boxes_add_no_text() {
        let xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <w:body><w:p>
              <w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>
              <w:r><w:t>host</w:t><w:drawing><w:txbxContent><w:p><w:r><w:t>boxed</w:t></w:r></w:p></w:txbxContent></w:drawing></w:r>
            </w:p></w:body></w:document>"#;
        let doc = parse_document_xml(xml).unwrap();
        assert_eq!(doc.body.len(), 1);
        assert_eq!(doc.body[0].text, "host");
    }

    #[test]
    fn ignores_foreign_namespaces() {
        let xml = br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:x="urn:x">
            <w:body><w:p><x:t>hidden</x:t><w:r><w:t>shown</w:t></w:r></w:p></w:body></w:document>"#;
        let doc = parse_document_xml(xml).unwrap();
        assert_eq!(doc.body[0].text, "shown");
    }
}
