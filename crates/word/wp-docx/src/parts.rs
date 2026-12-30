//! Supporting parts: styles, numbering, theme fonts, settings.

use std::collections::HashMap;

use wp_model::{
    NumFormat, NumInstance, NumLevel, NumSuffix, Numbering, Settings, Style, StyleKind, StyleSheet,
    TableStyleProps, ThemeFonts,
};

use crate::Result;
use crate::body::visible_borders;
use crate::props::{parse_ppr, parse_rpr, twips};
use crate::tree::{self, Node, Ns, NsMap};

/// Comments of a comments part, in file order.
pub fn parse_comments(xml: &[u8]) -> Result<Vec<wp_model::Comment>> {
    let r = root(xml, Ns::W, &["comments"])?;
    fn text(n: &Node, out: &mut String) {
        if n.is(Ns::W, "t") {
            out.push_str(&n.text);
        } else if n.is(Ns::W, "tab") {
            out.push('\t');
        }
        for c in &n.children {
            text(c, out);
        }
    }
    Ok(r.ws("comment")
        .filter_map(|c| {
            let paras: Vec<String> = c
                .ws("p")
                .map(|p| {
                    let mut s = String::new();
                    text(p, &mut s);
                    s
                })
                .collect();
            Some(wp_model::Comment {
                id: c.attr("id")?.parse().ok()?,
                author: c.attr("author").unwrap_or_default().to_owned(),
                initials: c.attr("initials").unwrap_or_default().to_owned(),
                date: c.attr("date").unwrap_or_default().to_owned(),
                text: paras.join("\n"),
            })
        })
        .collect())
}

/// Blocks of a header or footer part.
pub fn parse_story(xml: &[u8]) -> Result<Vec<wp_model::Block>> {
    let x = &xml[root_start(xml)..];
    let r = root(x, Ns::W, &["hdr", "ftr"])?;
    Ok(crate::body::blocks_from(&r, x))
}

/// Notes of a footnotes or endnotes part by id (separators excluded).
pub fn parse_notes(xml: &[u8]) -> Result<HashMap<i64, Vec<wp_model::Block>>> {
    let x = &xml[root_start(xml)..];
    let r = root(x, Ns::W, &["footnotes", "endnotes"])?;
    Ok(r.children
        .iter()
        .filter(|n| n.is(Ns::W, "footnote") || n.is(Ns::W, "endnote"))
        .filter(|n| matches!(n.attr("type"), None | Some("normal")))
        .filter_map(|n| Some((n.attr("id")?.parse().ok()?, crate::body::blocks_from(n, x))))
        .collect())
}

/// First number of a list. Word allows up to 32767.
fn list_start(v: &str) -> Option<u32> {
    v.parse::<u32>().ok().map(|n| n.min(32_767))
}

/// Reads a part whose outermost element has to be one of `names`.
fn root(xml: &[u8], ns: Ns, names: &[&str]) -> Result<Node> {
    let root = tree::parse(&xml[root_start(xml)..], &NsMap::new())?;
    if !names.iter().any(|n| root.is(ns, n)) {
        return Err(crate::Error::Malformed("a part has the wrong root element"));
    }
    Ok(root)
}

/// Offset of the root element, skipping the XML declaration, comments and a BOM.
pub(crate) fn root_start(xml: &[u8]) -> usize {
    // Skip the XML declaration / BOM: parse from the first element.
    let start = xml.iter().position(|&b| b == b'<').unwrap_or(0);
    let mut at = start;
    while xml.get(at + 1) == Some(&b'?') || xml.get(at + 1) == Some(&b'!') {
        // A comment may contain `>`, and tags.
        let end: &[u8] = if xml[at..].starts_with(b"<!--") {
            b"-->"
        } else {
            b">"
        };
        let close = xml[at..]
            .windows(end.len())
            .position(|w| w == end)
            .map_or(xml.len(), |i| at + i + end.len());
        at = close + xml[close..].iter().position(|&b| b == b'<').unwrap_or(0);
    }
    at
}

pub fn parse_styles(xml: &[u8]) -> Result<StyleSheet> {
    let r = root(xml, Ns::W, &["styles"])?;
    let mut sheet = StyleSheet::default();
    if let Some(dd) = r.w("docDefaults") {
        if let Some(rpr) = dd.w("rPrDefault").and_then(|n| n.w("rPr")) {
            sheet.doc_rpr = parse_rpr(rpr);
        }
        if let Some(ppr) = dd.w("pPrDefault").and_then(|n| n.w("pPr")) {
            sheet.doc_ppr = parse_ppr(ppr);
        }
    }
    for s in r.ws("style") {
        let Some(id) = s.attr("styleId") else {
            continue;
        };
        let kind = match s.attr("type") {
            Some("character") => StyleKind::Character,
            Some("table") => StyleKind::Table,
            Some("numbering") => StyleKind::Numbering,
            _ => StyleKind::Paragraph,
        };
        let is_default = matches!(s.attr("default"), Some("1" | "true"));
        if is_default && kind == StyleKind::Paragraph {
            sheet.default_paragraph = Some(id.to_owned());
        }
        if is_default && kind == StyleKind::Table {
            sheet.default_table = Some(id.to_owned());
        }
        let style = Style {
            id: id.to_owned(),
            name: s
                .w("name")
                .and_then(|n| n.attr("val"))
                .unwrap_or(id)
                .to_owned(),
            kind,
            based_on: s
                .w("basedOn")
                .and_then(|n| n.attr("val"))
                .map(str::to_owned),
            ppr: s.w("pPr").map(parse_ppr).unwrap_or_default(),
            rpr: s.w("rPr").map(parse_rpr).unwrap_or_default(),
            table: TableStyleProps {
                borders: s
                    .w("tblPr")
                    .and_then(|p| p.w("tblBorders"))
                    .map(visible_borders),
            },
        };
        sheet.styles.insert(id.to_owned(), style);
    }
    Ok(sheet)
}

fn num_format(v: &str) -> NumFormat {
    match v {
        "decimal" => NumFormat::Decimal,
        "decimalZero" => NumFormat::DecimalZero,
        "lowerLetter" => NumFormat::LowerLetter,
        "upperLetter" => NumFormat::UpperLetter,
        "lowerRoman" => NumFormat::LowerRoman,
        "upperRoman" => NumFormat::UpperRoman,
        "bullet" => NumFormat::Bullet,
        "ordinal" => NumFormat::Ordinal,
        "none" => NumFormat::None,
        _ => NumFormat::Decimal,
    }
}

pub fn parse_numbering(xml: &[u8]) -> Result<Numbering> {
    let r = root(xml, Ns::W, &["numbering"])?;
    let mut n = Numbering::default();
    for a in r.ws("abstractNum") {
        let Some(id) = a.attr("abstractNumId").and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        let mut levels: Vec<NumLevel> = Vec::new();
        for l in a.ws("lvl") {
            let val = |k: &str| l.w(k).and_then(|n| n.attr("val"));
            let level = NumLevel {
                start: val("start").and_then(list_start).unwrap_or(1),
                format: val("numFmt").map_or(NumFormat::Decimal, num_format),
                text: val("lvlText").unwrap_or("").to_owned(),
                suffix: match val("suff") {
                    Some("space") => NumSuffix::Space,
                    Some("nothing") => NumSuffix::Nothing,
                    _ => NumSuffix::Tab,
                },
                ppr: l.w("pPr").map(parse_ppr).unwrap_or_default(),
                rpr: l.w("rPr").map(parse_rpr).unwrap_or_default(),
            };
            let ilvl = l
                .attr("ilvl")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(levels.len());
            if ilvl > 8 {
                continue;
            }
            if ilvl >= levels.len() {
                levels.resize(ilvl + 1, level.clone());
            }
            levels[ilvl] = level;
        }
        n.abstracts.insert(id, levels);
    }
    for num in r.ws("num") {
        let Some(id) = num.attr("numId").and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        let abstract_id = num
            .w("abstractNumId")
            .and_then(|a| a.attr("val"))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut start_overrides = HashMap::new();
        for o in num.ws("lvlOverride") {
            let lvl = o
                .attr("ilvl")
                .and_then(|v| v.parse::<u8>().ok())
                .unwrap_or(0);
            if let Some(s) = o
                .w("startOverride")
                .and_then(|s| s.attr("val"))
                .and_then(list_start)
            {
                start_overrides.insert(lvl, s);
            }
        }
        n.instances.insert(
            id,
            NumInstance {
                abstract_id,
                start_overrides,
            },
        );
    }
    Ok(n)
}

pub fn parse_theme(xml: &[u8]) -> Result<ThemeFonts> {
    let r = root(xml, Ns::A, &["theme"])?;
    let mut t = ThemeFonts::default();
    if let Some(fs) = r.find(Ns::A, "fontScheme") {
        let face = |group: &str, script: &str| {
            fs.child(Ns::A, group)
                .and_then(|g| g.child(Ns::A, script))
                .and_then(|n| n.attr("typeface"))
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        t.major_latin = face("majorFont", "latin");
        t.minor_latin = face("minorFont", "latin");
        t.major_east_asia = face("majorFont", "ea");
        t.minor_east_asia = face("minorFont", "ea");
    }
    Ok(t)
}

pub fn parse_settings(xml: &[u8]) -> Result<Settings> {
    let r = root(xml, Ns::W, &["settings"])?;
    let mut s = Settings::default();
    if let Some(t) = r
        .w("defaultTabStop")
        .and_then(|n| n.attr("val"))
        .and_then(twips)
        && t > 0.0
    {
        s.default_tab_pt = t;
    }
    s.even_and_odd_headers = crate::props::toggle(&r, "evenAndOddHeaders").unwrap_or(false);
    s.track_revisions = crate::props::toggle(&r, "trackRevisions").unwrap_or(false);
    Ok(s)
}
