//! `word/document.xml` -> blocks. Top-level body children are located by streaming; each one is
//! then parsed as a small tree so every fragment keeps its exact source bytes.

use std::sync::Arc;

use quick_xml::Reader;
use quick_xml::events::Event;
use wp_model::{
    Block, Cell, Child, MarkerKind, OBJECT, ObjectKind, Paragraph, Raw, Row, SectionProps, Table,
    TableProps, TableWidth, VMerge,
};

use crate::props::{hex_color, number, parse_ppr, parse_rpr, parse_sect, twips};
use crate::tree::{self, Node, Ns, NsMap, ns_of};
use crate::{Error, Result};

pub struct Body {
    pub blocks: Vec<Block>,
    pub prefix: Vec<u8>,
    pub suffix: Vec<u8>,
    pub w_prefix: String,
    pub declare_w: Option<(usize, String)>,
    pub final_section: SectionProps,
}

pub fn parse_document(xml: &[u8]) -> Result<Body> {
    let mut reader = Reader::from_reader(xml);
    let mut scope = NsMap::new();
    let mut w_prefix = String::new();
    let mut w_ns = "http://schemas.openxmlformats.org/wordprocessingml/2006/main".to_owned();
    let mut root_end = 0;
    let mut depth = 0usize;
    let mut prefix_end = None;
    let mut blocks = Vec::new();
    let suffix_start;
    let mut final_section = SectionProps::default();

    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(Error::Xml)?;
        let pos = reader.buffer_position() as usize;
        match event {
            Event::Start(e) if depth == 0 => {
                // The root element declares the namespaces fragments rely on.
                for a in tree::attributes(&e)? {
                    let key = a.key.into_inner();
                    let value = a.value.to_string();
                    if let Some(p) = key.strip_prefix("xmlns:") {
                        let ns = ns_of(&value);
                        if ns == Ns::W {
                            w_prefix = p.to_owned();
                        }
                        scope.insert(p.to_owned(), ns);
                    } else if key == "xmlns" {
                        if ns_of(&value) == Ns::W {
                            w_ns = value.clone();
                        }
                        scope.insert(String::new(), ns_of(&value));
                    }
                }
                root_end = pos;
                depth = 1;
            }
            Event::Start(e) if depth == 1 => {
                tree::attributes(&e)?;
                if e.local_name().into_inner() == "body" {
                    prefix_end = Some(pos);
                    depth = 2;
                } else {
                    reader.read_to_end(e.name()).map_err(Error::Xml)?;
                }
            }
            // `<w:body/>`: opened when something is written into it.
            Event::Empty(e) if depth == 1 && e.local_name().into_inner() == "body" => {
                tree::attributes(&e)?;
                prefix_end = Some(pos);
                suffix_start = pos;
                break;
            }
            Event::Start(e) if depth == 2 => {
                reader.read_to_end(e.name()).map_err(Error::Xml)?;
                let end = reader.buffer_position() as usize;
                if e.local_name().into_inner() == "sectPr" {
                    suffix_start = start;
                    final_section = parse_sect(&tree::parse(&xml[start..end], &scope)?);
                    break;
                }
                blocks.push(parse_block(&xml[start..end], &scope)?);
            }
            Event::Empty(e) if depth == 2 => {
                if e.local_name().into_inner() == "sectPr" {
                    suffix_start = start;
                    break;
                }
                blocks.push(parse_block(&xml[start..pos], &scope)?);
            }
            Event::End(_) if depth == 2 => {
                suffix_start = start; // </w:body>
                break;
            }
            Event::Eof => return Err(Error::Malformed("document.xml has no w:body")),
            _ => {}
        }
    }
    let prefix_end = prefix_end.ok_or(Error::Malformed("document.xml has no w:body"))?;
    // Edits write tags with a prefix. If the root declares none, take a free one and declare it.
    // A prefix that a damaged file uses but doesn't declare isn't free: its tags would get a meaning.
    let mut declare_w = None;
    if w_prefix.is_empty() {
        let mut names = std::iter::once("w".to_owned()).chain((0..).map(|i| format!("w{i}")));
        let used = |n: &str| {
            let tag = format!("{n}:");
            xml.windows(tag.len()).any(|x| x == tag.as_bytes())
        };
        w_prefix = names.find(|n| !scope.contains_key(n) && !used(n)).unwrap();
        declare_w = Some((prefix_end - root_end + 1, w_ns));
    }
    Ok(Body {
        blocks,
        prefix: xml[..prefix_end].to_vec(),
        suffix: xml[suffix_start..].to_vec(),
        w_prefix,
        declare_w,
        final_section,
    })
}

fn parse_block(frag: &[u8], scope: &NsMap) -> Result<Block> {
    let node = tree::parse(frag, scope)?;
    Ok(block_from_node(&node, frag))
}

fn raw(src: &[u8]) -> Raw {
    Arc::from(src)
}

pub fn block_from_node(n: &Node, src: &[u8]) -> Block {
    match (n.ns, n.local.as_str()) {
        (Ns::W, "p") => Block::Para(paragraph_from_node(n, src)),
        (Ns::W, "tbl") => Block::Table(table_from_node(n, src)),
        (Ns::W, "sdt") => Block::Group {
            source: raw(n.raw(src)),
            blocks: n
                .w("sdtContent")
                .map(|c| blocks_from(c, src))
                .unwrap_or_default(),
        },
        (Ns::W, "customXml") => Block::Group {
            source: raw(n.raw(src)),
            blocks: blocks_from(n, src),
        },
        _ => Block::Raw(raw(n.raw(src))),
    }
}

pub(crate) fn blocks_from(n: &Node, src: &[u8]) -> Vec<Block> {
    n.children
        .iter()
        .filter(|c| c.ns == Ns::W && matches!(c.local.as_str(), "p" | "tbl" | "sdt" | "customXml"))
        .map(|c| block_from_node(c, src))
        .collect()
}

/// Elements inside a paragraph that wrap runs; kept as open/close markers around their content.
const CONTAINERS: &[&str] = &[
    "hyperlink",
    "ins",
    "del",
    "moveTo",
    "moveFrom",
    "smartTag",
    "sdt",
    "sdtContent",
    "fldSimple",
    "customXml",
    "dir",
    "bdo",
];

pub fn paragraph_from_node(n: &Node, src: &[u8]) -> Paragraph {
    let mut p = Paragraph::empty(raw(&src[n.start..n.tag_end]));
    p.source = Some(raw(n.raw(src)));
    if let Some(ppr) = n.w("pPr") {
        p.ppr_raw = Some(raw(ppr.raw(src)));
        p.props = parse_ppr(ppr);
        if let Some(mark) = ppr.w("rPr") {
            p.mark_props = Arc::new(parse_rpr(mark));
            p.mark_rpr_raw = Some(raw(mark.raw(src)));
        }
        p.section = ppr.w("sectPr").map(parse_sect);
    }
    let (mut text, mut children) = (String::new(), Vec::new());
    walk(
        n.children.iter().filter(|c| !c.is(Ns::W, "pPr")),
        src,
        &mut text,
        &mut children,
        false,
    );
    p.text = text;
    p.children = children;
    debug_assert!(p.check_invariants());
    p
}

/// `Some(total)` for PAGE / NUMPAGES fields.
fn page_kind(instr: &str) -> Option<bool> {
    let word = instr.split_whitespace().next()?.to_ascii_uppercase();
    match word.as_str() {
        "PAGE" => Some(false),
        "NUMPAGES" | "SECTIONPAGES" => Some(true),
        _ => None,
    }
}

/// The PAGE / NUMPAGES field at the start of `nodes`, and how many of them it takes up. It is one
/// object, so nothing can be typed into it, and nothing is left of it when it is deleted. `None`
/// if it holds more than runs with its code and result: then the result is ordinary text.
fn page_field(nodes: &[&Node]) -> Option<(usize, ObjectKind)> {
    let simple = nodes[0].is(Ns::W, "fldSimple");
    let mut instr = nodes[0].attr("instr").unwrap_or("").to_owned();
    let (mut begun, mut result) = (simple, simple);
    let mut shown: Option<(String, _)> = None;
    let inner: Vec<&Node> = if simple {
        nodes[0].children.iter().collect()
    } else {
        Vec::new()
    };
    let mut used = None;
    for (n, r) in (if simple { &inner[..] } else { nodes }).iter().enumerate() {
        if used.is_some() {
            break;
        }
        if !r.is(Ns::W, "r") || n > 0 && !begun {
            return None;
        }
        for c in &r.children {
            match (c.ns, c.local.as_str(), c.attr("fldCharType")) {
                _ if used.is_some() => return None,
                (Ns::W, "rPr" | "lastRenderedPageBreak", _) => {}
                (Ns::W, "fldChar", Some("begin")) if !begun => begun = true,
                (Ns::W, "fldChar", Some("separate")) if begun && !result => result = true,
                (Ns::W, "fldChar", Some("end")) if begun && !simple => used = Some(n + 1),
                (Ns::W, "instrText", _) if begun && !result => instr.push_str(&c.text),
                (Ns::W, "t", _) if result => {
                    let props = || Arc::new(r.w("rPr").map(parse_rpr).unwrap_or_default());
                    shown.get_or_insert_with(|| (String::new(), props())).0 +=
                        &c.text.replace(['\n', '\r'], " ");
                }
                _ => return None,
            }
        }
    }
    let used = if simple { 1 } else { used? };
    let total = page_kind(&instr)?;
    let kind = shown.map_or(ObjectKind::Hidden, |(cached, props)| {
        ObjectKind::PageField {
            total,
            cached,
            props,
        }
    });
    Some((used, kind))
}

fn walk<'a>(
    nodes: impl Iterator<Item = &'a Node>,
    src: &[u8],
    text: &mut String,
    out: &mut Vec<Child>,
    in_del: bool,
) {
    let nodes: Vec<&Node> = nodes.collect();
    let mut skip = 0;
    for (n, c) in nodes.iter().enumerate() {
        if skip > 0 {
            skip -= 1;
        } else if !in_del && let Some((used, kind)) = page_field(&nodes[n..]) {
            skip = used - 1;
            if !matches!(kind, ObjectKind::Hidden) {
                text.push(OBJECT);
            }
            let all: Vec<u8> = nodes[n..n + used]
                .iter()
                .flat_map(|r| r.raw(src))
                .copied()
                .collect();
            out.push(Child::Object {
                raw: raw(&all),
                kind,
            });
        } else if c.is(Ns::W, "r") {
            run_from_node(c, src, text, out, in_del);
        } else if c.is(Ns::W, "fldSimple") && c.tag_end != c.end {
            out.push(Child::Marker {
                raw: raw(&src[c.start..c.tag_end]),
                kind: MarkerKind::Open,
            });
            walk(c.children.iter(), src, text, out, in_del);
            out.push(Child::Marker {
                raw: raw(&end_tag(&src[c.start..c.tag_end])),
                kind: MarkerKind::Close,
            });
        } else if c.ns == Ns::W && CONTAINERS.contains(&c.local.as_str()) {
            if c.tag_end == c.end {
                out.push(Child::Marker {
                    raw: raw(c.raw(src)),
                    kind: MarkerKind::Empty,
                });
                continue;
            }
            let open = &src[c.start..c.tag_end];
            out.push(Child::Marker {
                raw: raw(open),
                kind: MarkerKind::Open,
            });
            let in_del = in_del || c.local == "del";
            walk(c.children.iter(), src, text, out, in_del);
            out.push(Child::Marker {
                raw: raw(&end_tag(open)),
                kind: MarkerKind::Close,
            });
        } else if c.ns == Ns::M && (c.local == "oMath" || c.local == "oMathPara") {
            let chars = descendant_text_len(c);
            text.push(OBJECT);
            out.push(Child::Object {
                raw: raw(c.raw(src)),
                kind: ObjectKind::Placeholder {
                    width_pt: (chars as f32 * 6.0).clamp(12.0, 400.0),
                    height_pt: 14.0,
                },
            });
        } else {
            out.push(Child::Marker {
                raw: raw(c.raw(src)),
                kind: MarkerKind::Empty,
            });
        }
    }
}

fn descendant_text_len(n: &Node) -> usize {
    n.text.chars().count() + n.children.iter().map(descendant_text_len).sum::<usize>()
}

/// `<w:hyperlink r:id="x">` -> `</w:hyperlink>`.
fn end_tag(open: &[u8]) -> Vec<u8> {
    let name: Vec<u8> = open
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

fn symbol_char(code: &str) -> char {
    let Ok(v) = u32::from_str_radix(code, 16) else {
        return '\u{2022}';
    };
    if (0xF000..=0xF0FF).contains(&v) {
        return match v {
            0xF0A7 => '\u{25aa}',
            0xF0D8 => '\u{27a2}',
            0xF0FC => '\u{2713}',
            0xF0E0 => '\u{2192}',
            0xF076 => '\u{2756}',
            _ => '\u{2022}',
        };
    }
    char::from_u32(v)
        .filter(|c| !c.is_control() && !matches!(c, '\u{fffe}' | '\u{ffff}'))
        .unwrap_or('\u{2022}')
}

fn run_from_node(r: &Node, src: &[u8], text: &mut String, out: &mut Vec<Child>, in_del: bool) {
    let mut s = String::new();
    let mut object: Option<ObjectKind> = None;
    let mut hidden = false;
    let mut deleted = false;
    let props = || Arc::new(r.w("rPr").map(parse_rpr).unwrap_or_default());
    for c in &r.children {
        match (c.ns, c.local.as_str()) {
            (Ns::W, "rPr" | "lastRenderedPageBreak") => {}
            (Ns::W, local @ ("footnoteReference" | "endnoteReference")) => {
                let custom = c
                    .attr("customMarkFollows")
                    .is_some_and(|v| matches!(v, "1" | "true" | "on"));
                object = Some(match c.attr("id").and_then(|v| v.parse().ok()) {
                    Some(id) if !custom => ObjectKind::NoteRef {
                        id,
                        endnote: local == "endnoteReference",
                        props: props(),
                    },
                    _ => ObjectKind::Hidden,
                });
            }
            (Ns::W, local @ ("footnoteRef" | "endnoteRef")) => {
                object = Some(ObjectKind::NoteRef {
                    id: -1,
                    endnote: local == "endnoteRef",
                    props: props(),
                });
            }
            // A line end in the XML is a space. Kept as it is, an edit would make it a line break.
            (Ns::W, "t") => s.push_str(&c.text.replace("\r\n", " ").replace(['\n', '\r'], " ")),
            (Ns::W, "delText") => {
                deleted = true;
                s.push_str(&c.text.replace("\r\n", " ").replace(['\n', '\r'], " "));
            }
            (Ns::W, "tab" | "ptab") => s.push('\t'),
            (Ns::W, "br") => s.push(match c.attr("type") {
                Some("page") => '\u{c}',
                Some("column") => '\u{e}',
                _ => '\u{b}',
            }),
            (Ns::W, "cr") => s.push('\u{b}'),
            (Ns::W, "noBreakHyphen") => s.push('\u{2011}'),
            (Ns::W, "softHyphen") => s.push('\u{ad}'),
            (Ns::W, "sym") => s.push(c.attr("char").map_or('\u{2022}', symbol_char)),
            (Ns::W, "drawing") => object = Some(drawing_kind(c)),
            (Ns::Mc, "AlternateContent") => {
                object = Some(
                    c.find(Ns::W, "drawing")
                        .map_or(ObjectKind::Hidden, drawing_kind),
                );
            }
            // VML pictures, OLE objects, field codes, deleted text, note references, …
            _ => hidden = true,
        }
    }
    // Everything inside w:del is deleted. Breaks and tabs have no element of their own for it.
    deleted |= in_del && !s.is_empty();
    if deleted && object.is_none() && !hidden {
        object = Some(ObjectKind::Deleted {
            text: std::mem::take(&mut s),
            props: props(),
            rpr_raw: r.w("rPr").map(|n| raw(n.raw(src))),
        });
    }
    if let Some(kind) = object.or(hidden.then_some(ObjectKind::Hidden)) {
        if !matches!(kind, ObjectKind::Hidden) {
            text.push(OBJECT);
        }
        out.push(Child::Object {
            raw: raw(r.raw(src)),
            kind,
        });
        return;
    }
    let rpr = r.w("rPr");
    text.push_str(&s);
    out.push(Child::Run {
        len: s.len() as u32,
        props: Arc::new(rpr.map(parse_rpr).unwrap_or_default()),
        rpr_raw: rpr.map(|n| raw(n.raw(src))),
    });
}

const EMU_PER_PT: f32 = 12700.0;

fn drawing_kind(d: &Node) -> ObjectKind {
    // Floating (anchored) drawings need positioned layout; not displayed in v0.1.
    let Some(inline) = d.child(Ns::Wp, "inline") else {
        return ObjectKind::Hidden;
    };
    let ext = inline.child(Ns::Wp, "extent");
    let dim = |k: &str| {
        ext.and_then(|e| e.attr(k))
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .map_or(0.0, |v| (v / EMU_PER_PT).clamp(0.0, 50_000.0))
    };
    let (width_pt, height_pt) = (dim("cx"), dim("cy"));
    match inline.find(Ns::A, "blip").and_then(|b| b.attr("embed")) {
        Some(rel) => ObjectKind::Image {
            rel_id: rel.to_owned(),
            width_pt,
            height_pt,
        },
        None => ObjectKind::Placeholder {
            width_pt,
            height_pt,
        },
    }
}

fn table_from_node(t: &Node, src: &[u8]) -> Table {
    let mut props = TableProps::default();
    if let Some(pr) = t.w("tblPr") {
        props.style = pr
            .w("tblStyle")
            .and_then(|s| s.attr("val"))
            .map(str::to_owned);
        props.width = pr.w("tblW").map(|w| {
            let v = w.attr("w").unwrap_or("0");
            match w.attr("type") {
                Some("pct") => {
                    let pct = match v.strip_suffix('%') {
                        Some(p) => number(p).unwrap_or(100.0) / 100.0,
                        None => number(v).unwrap_or(5000.0) / 5000.0,
                    };
                    TableWidth::Percent(pct)
                }
                Some("dxa") => twips(v).map_or(TableWidth::Auto, TableWidth::Points),
                _ => TableWidth::Auto,
            }
        });
        props.align = pr.w("jc").and_then(|j| j.attr("val")).map(|v| match v {
            "center" => wp_model::Align::Center,
            "right" | "end" => wp_model::Align::Right,
            _ => wp_model::Align::Left,
        });
        props.indent_pt = pr
            .w("tblInd")
            .and_then(|i| i.attr("w"))
            .and_then(twips)
            .unwrap_or(0.0);
        props.borders = pr.w("tblBorders").map(visible_borders);
        if let Some(m) = pr.w("tblCellMar") {
            let side =
                |a: &str, b: &str| m.w(a).or(m.w(b)).and_then(|n| n.attr("w")).and_then(twips);
            props.cell_margin_left = side("left", "start");
            props.cell_margin_right = side("right", "end");
        }
    }
    let grid = t
        .w("tblGrid")
        .map(|g| {
            g.ws("gridCol")
                .filter_map(|c| c.attr("w").and_then(twips))
                .collect()
        })
        .unwrap_or_default();
    // Editable only if every child is something we regenerate: tblPr, tblGrid, rows whose
    // children are tblPrEx/trPr followed by cells.
    let mut editable = t
        .children
        .iter()
        .all(|c| c.ns == Ns::W && matches!(c.local.as_str(), "tblPr" | "tblGrid" | "tr"));
    let rows = t
        .ws("tr")
        .map(|tr| {
            let mut pre = Vec::new();
            let mut seen_cell = false;
            for c in &tr.children {
                match (c.ns, c.local.as_str()) {
                    (Ns::W, "tc") => seen_cell = true,
                    (Ns::W, "tblPrEx" | "trPr") if !seen_cell => pre.push(raw(c.raw(src))),
                    _ => editable = false,
                }
            }
            Row {
                open_tag: raw(&src[tr.start..tr.tag_end]),
                pre,
                height: tr.w("trPr").and_then(|p| p.w("trHeight")).and_then(|h| {
                    Some((
                        h.attr("val").and_then(twips)?,
                        h.attr("hRule") == Some("exact"),
                    ))
                }),
                cells: tr.ws("tc").map(|tc| cell_from_node(tc, src)).collect(),
            }
        })
        .collect();
    Table {
        source: Some(raw(t.raw(src))),
        open_tag: raw(&src[t.start..t.tag_end]),
        tblpr_raw: t.w("tblPr").map(|n| raw(n.raw(src))),
        grid_raw: t.w("tblGrid").map(|n| raw(n.raw(src))),
        props,
        grid,
        rows,
        editable,
    }
}

/// Whether a borders element draws any visible line.
pub fn visible_borders(b: &Node) -> bool {
    b.children
        .iter()
        .any(|e| !matches!(e.attr("val"), Some("nil" | "none") | None))
}

fn cell_from_node(tc: &Node, src: &[u8]) -> Cell {
    let pr = tc.w("tcPr");
    let get = |k: &str| pr.and_then(|p| p.w(k));
    Cell {
        open_tag: raw(&src[tc.start..tc.tag_end]),
        tcpr_raw: pr.map(|n| raw(n.raw(src))),
        span: get("gridSpan")
            .and_then(|g| g.attr("val"))
            .and_then(|v| v.parse().ok())
            .unwrap_or(1)
            .clamp(1, 1024),
        vmerge: match get("vMerge") {
            None => VMerge::None,
            Some(v) if v.attr("val") == Some("restart") => VMerge::Restart,
            Some(_) => VMerge::Continue,
        },
        width_pt: get("tcW")
            .filter(|w| w.attr("type") != Some("pct"))
            .and_then(|w| w.attr("w"))
            .and_then(twips),
        shading: get("shd")
            .and_then(|s| s.attr("fill"))
            .filter(|f| *f != "auto")
            .and_then(hex_color),
        // Every child but tcPr is content; unknown ones (bookmarks, …) are kept raw.
        blocks: tc
            .children
            .iter()
            .filter(|c| !c.is(Ns::W, "tcPr"))
            .map(|c| block_from_node(c, src))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#;

    fn doc(body: &str) -> String {
        format!(
            r#"<?xml version="1.0"?><w:document {W}><w:body>{body}<w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr></w:body></w:document>"#
        )
    }

    #[test]
    fn roundtrips_untouched_document_byte_for_byte() {
        let xml = doc(
            r#"<w:p w14:x="1"><w:pPr><w:jc w:val="center"/></w:pPr><w:hyperlink r:id="rId1"><w:r><w:t>link</w:t></w:r></w:hyperlink><w:bookmarkStart w:id="0" w:name="b"/><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><w:p/>"#,
        );
        let body = parse_document(xml.as_bytes()).unwrap();
        assert_eq!(body.blocks.len(), 3);
        assert_eq!(body.final_section.page_width, 612.0);
        let mut d = wp_model::Document {
            body: body.blocks,
            xml_prefix: body.prefix,
            xml_suffix: body.suffix,
            w_prefix: body.w_prefix,
            ..Default::default()
        };
        assert_eq!(String::from_utf8(d.to_document_xml()).unwrap(), xml);

        // Edit the first paragraph: only its runs are regenerated.
        let Block::Para(p) = &mut d.body[0] else {
            panic!()
        };
        assert_eq!(p.text, "link");
        p.insert_text(4, "s & more");
        let out = String::from_utf8(d.to_document_xml()).unwrap();
        assert!(out.contains(r#"<w:p w14:x="1"><w:pPr><w:jc w:val="center"/></w:pPr><w:hyperlink r:id="rId1"><w:r><w:t xml:space="preserve">links &amp; more</w:t></w:r></w:hyperlink><w:bookmarkStart w:id="0" w:name="b"/><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p>"#), "{out}");
        assert!(out.ends_with("</w:body></w:document>"));
    }

    #[test]
    fn page_fields_and_note_references() {
        let xml = doc(
            r#"<w:p><w:r><w:t>Page </w:t></w:r><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>4</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:fldSimple w:instr=" NUMPAGES "><w:r><w:t>9</w:t></w:r></w:fldSimple><w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteReference w:id="2"/></w:r></w:p>"#,
        );
        let body = parse_document(xml.as_bytes()).unwrap();
        let Block::Para(p) = &body.blocks[0] else {
            panic!()
        };
        assert_eq!(p.text, "Page \u{fffc}\u{fffc}\u{fffc}");
        let kinds: Vec<_> = p.objects().map(|(_, k)| k.clone()).collect();
        assert!(
            matches!(&kinds[0], ObjectKind::PageField { total: false, cached, .. } if cached == "4")
        );
        assert!(matches!(
            &kinds[1],
            ObjectKind::PageField { total: true, .. }
        ));
        assert!(matches!(
            &kinds[2],
            ObjectKind::NoteRef {
                id: 2,
                endnote: false,
                ..
            }
        ));
    }

    #[test]
    fn runs_breaks_and_images() {
        let xml = doc(
            r#"<w:p><w:r><w:rPr><w:b/><w:sz w:val="28"/></w:rPr><w:t>a</w:t><w:tab/><w:t>b</w:t><w:br/><w:br w:type="page"/></w:r><w:r><w:drawing><wp:inline><wp:extent cx="127000" cy="254000"/><a:graphic><a:graphicData><a:blip r:embed="rId9"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
        );
        let body = parse_document(xml.as_bytes()).unwrap();
        let Block::Para(p) = &body.blocks[0] else {
            panic!()
        };
        assert_eq!(p.text, "a\tb\u{b}\u{c}\u{fffc}");
        let (_, props) = p.runs().next().unwrap();
        assert_eq!((props.bold, props.size_pt), (Some(true), Some(14.0)));
        let (at, kind) = p.objects().next().unwrap();
        assert_eq!(at, 5);
        assert_eq!(
            *kind,
            ObjectKind::Image {
                rel_id: "rId9".into(),
                width_pt: 10.0,
                height_pt: 20.0
            }
        );
    }
}
