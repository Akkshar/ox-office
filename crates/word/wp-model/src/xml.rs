//! Serialisation of blocks back to WordprocessingML.

use crate::{Block, Child, Paragraph};

/// Escapes text content for XML (`&`, `<`, `>`).
pub fn escape_text(s: &str, out: &mut Vec<u8>) {
    for b in s.bytes() {
        match b {
            b'&' => out.extend_from_slice(b"&amp;"),
            b'<' => out.extend_from_slice(b"&lt;"),
            b'>' => out.extend_from_slice(b"&gt;"),
            _ => out.push(b),
        }
    }
}

pub(crate) fn write_block(b: &Block, w: &str, out: &mut Vec<u8>) {
    match b {
        Block::Para(p) => write_paragraph(p, w, out),
        Block::Table(t) => out.extend_from_slice(&t.source),
        Block::Group { source, .. } | Block::Raw(source) => out.extend_from_slice(source),
    }
}

fn write_paragraph(p: &Paragraph, w: &str, out: &mut Vec<u8>) {
    if let Some(src) = &p.source {
        out.extend_from_slice(src);
        return;
    }
    let open = &p.open_tag[..];
    if open.ends_with(b"/>") {
        out.extend_from_slice(&open[..open.len() - 2]);
        out.push(b'>');
    } else {
        out.extend_from_slice(open);
    }
    if let Some(ppr) = &p.ppr_raw {
        out.extend_from_slice(ppr);
    }
    let mut at = 0usize;
    for c in &p.children {
        let len = c.text_len() as usize;
        match c {
            Child::Run { rpr_raw, .. } => {
                if len > 0 {
                    out.extend_from_slice(format!("<{w}:r>").as_bytes());
                    if let Some(rpr) = rpr_raw {
                        out.extend_from_slice(rpr);
                    }
                    write_run_text(&p.text[at..at + len], w, out);
                    out.extend_from_slice(format!("</{w}:r>").as_bytes());
                }
            }
            Child::Object { raw, .. } | Child::Marker { raw, .. } => out.extend_from_slice(raw),
        }
        at += len;
    }
    out.extend_from_slice(format!("</{w}:p>").as_bytes());
}

/// Writes run content: text in `w:t`, control characters as their elements.
fn write_run_text(text: &str, w: &str, out: &mut Vec<u8>) {
    let mut start = 0;
    let flush = |s: &str, out: &mut Vec<u8>| {
        if !s.is_empty() {
            out.extend_from_slice(format!("<{w}:t xml:space=\"preserve\">").as_bytes());
            escape_text(s, out);
            out.extend_from_slice(format!("</{w}:t>").as_bytes());
        }
    };
    for (i, ch) in text.char_indices() {
        let element = match ch {
            '\t' => format!("<{w}:tab/>"),
            '\u{b}' | '\n' | '\r' => format!("<{w}:br/>"),
            '\u{c}' => format!("<{w}:br {w}:type=\"page\"/>"),
            '\u{e}' => format!("<{w}:br {w}:type=\"column\"/>"),
            _ => continue,
        };
        flush(&text[start..i], out);
        out.extend_from_slice(element.as_bytes());
        start = i + ch.len_utf8();
    }
    flush(&text[start..], out);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{MarkerKind, RunProps};

    #[test]
    fn writes_edited_paragraph_with_raw_parts() {
        let mut p = Paragraph::empty(Arc::from(&b"<w:p w14:paraId=\"1\"/>"[..]));
        p.ppr_raw = Some(Arc::from(&b"<w:pPr><w:jc w:val=\"center\"/></w:pPr>"[..]));
        p.text = "a<b\tc".into();
        p.children = vec![
            Child::Marker {
                raw: Arc::from(&b"<w:bookmarkStart w:id=\"0\"/>"[..]),
                kind: MarkerKind::Empty,
            },
            Child::Run {
                len: 5,
                props: Arc::new(RunProps::default()),
                rpr_raw: Some(Arc::from(&b"<w:rPr><w:b/></w:rPr>"[..])),
            },
        ];
        let mut out = Vec::new();
        write_paragraph(&p, "w", &mut out);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "<w:p w14:paraId=\"1\"><w:pPr><w:jc w:val=\"center\"/></w:pPr><w:bookmarkStart w:id=\"0\"/>\
             <w:r><w:rPr><w:b/></w:rPr><w:t xml:space=\"preserve\">a&lt;b</w:t><w:tab/>\
             <w:t xml:space=\"preserve\">c</w:t></w:r></w:p>"
        );
    }
}
