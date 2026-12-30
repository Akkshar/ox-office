//! Formatting edits.
//!
//! Run and paragraph properties are written back from their verbatim `w:rPr` / `w:pPr` XML, so a
//! formatting change patches that XML: it replaces one child element and keeps every other one
//! (including ones we don't model) in place. WordprocessingML requires a fixed child order, so
//! new elements are inserted at their schema position. The parsed props are updated alongside.

use std::ops::Range;
use std::sync::Arc;

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::{
    Align, Child, FontName, LineSpacing, NumRef, OBJECT, ObjectKind, ParaProps, Paragraph, Raw,
    RunProps, VertAlign,
};

/// A change to character formatting.
#[derive(Debug, Clone, PartialEq)]
pub enum RunEdit {
    Bold(bool),
    Italic(bool),
    Underline(bool),
    Strike(bool),
    Size(f32),
    Font(String),
    /// `None` is automatic (black).
    Color(Option<u32>),
    /// A highlight name (`"yellow"`, `"green"`, …) or `None` to remove.
    Highlight(Option<String>),
    VertAlign(VertAlign),
    /// Sets (or removes) the character style.
    CharStyle(Option<String>),
    /// Removes direct formatting, keeping the character style.
    Clear,
}

/// A change to paragraph formatting.
#[derive(Debug, Clone, PartialEq)]
pub enum ParaEdit {
    Align(Align),
    Style(String),
    /// `None` turns list numbering off.
    Numbering(Option<NumRef>),
    /// Left indent in points.
    IndentLeft(f32),
    /// Line spacing as a multiple of single spacing.
    LineSpacing(f32),
}

/// CT_RPr child order (paragraph-mark revision elements come first).
pub(crate) const RPR_ORDER: &[&str] = &[
    "ins",
    "del",
    "moveFrom",
    "moveTo",
    "rStyle",
    "rFonts",
    "b",
    "bCs",
    "i",
    "iCs",
    "caps",
    "smallCaps",
    "strike",
    "dstrike",
    "outline",
    "shadow",
    "emboss",
    "imprint",
    "noProof",
    "snapToGrid",
    "vanish",
    "webHidden",
    "color",
    "spacing",
    "w",
    "kern",
    "position",
    "sz",
    "szCs",
    "highlight",
    "u",
    "effect",
    "bdr",
    "shd",
    "fitText",
    "vertAlign",
    "rtl",
    "cs",
    "em",
    "lang",
    "eastAsianLayout",
    "specVanish",
    "oMath",
    "rPrChange",
];

/// CT_PPr child order.
pub(crate) const PPR_ORDER: &[&str] = &[
    "pStyle",
    "keepNext",
    "keepLines",
    "pageBreakBefore",
    "framePr",
    "widowControl",
    "numPr",
    "suppressLineNumbers",
    "pBdr",
    "shd",
    "tabs",
    "suppressAutoHyphens",
    "kinsoku",
    "wordWrap",
    "overflowPunct",
    "topLinePunct",
    "autoSpaceDE",
    "autoSpaceDN",
    "bidi",
    "adjustRightInd",
    "snapToGrid",
    "spacing",
    "ind",
    "contextualSpacing",
    "mirrorIndents",
    "suppressOverlap",
    "jc",
    "textDirection",
    "textAlignment",
    "textboxTightWrap",
    "outlineLvl",
    "divId",
    "cnfStyle",
    "rPr",
    "sectPr",
    "pPrChange",
];

/// Highlight names Word accepts, with their colours.
pub const HIGHLIGHTS: &[(&str, u32)] = &[
    ("yellow", 0xffff00),
    ("green", 0x00ff00),
    ("cyan", 0x00ffff),
    ("magenta", 0xff00ff),
    ("blue", 0x0000ff),
    ("red", 0xff0000),
    ("darkBlue", 0x000080),
    ("darkCyan", 0x008080),
    ("darkGreen", 0x008000),
    ("darkMagenta", 0x800080),
    ("darkRed", 0x800000),
    ("darkYellow", 0x808000),
    ("darkGray", 0x808080),
    ("lightGray", 0xc0c0c0),
    ("black", 0x000000),
    ("white", 0xffffff),
];

/// A property element split into its start tag and its top-level children.
struct Elem {
    open: Vec<u8>,
    close: Vec<u8>,
    children: Vec<(String, Vec<u8>)>,
}

fn local(qname: &str) -> &str {
    qname.rsplit_once(':').map_or(qname, |(_, l)| l)
}

impl Elem {
    fn new(w: &str, name: &str) -> Self {
        Elem {
            open: format!("<{w}:{name}>").into_bytes(),
            close: format!("</{w}:{name}>").into_bytes(),
            children: Vec::new(),
        }
    }

    /// Parses `<w:rPr …>…</w:rPr>` (or a self-closing tag) into children.
    fn parse(raw: &[u8], w: &str, name: &str) -> Self {
        let mut reader = Reader::from_reader(raw);
        let mut out = Elem::new(w, name);
        let mut depth = 0;
        loop {
            let start = reader.buffer_position() as usize;
            let Ok(ev) = reader.read_event() else {
                return out;
            };
            let pos = reader.buffer_position() as usize;
            match ev {
                Event::Start(e) if depth == 0 => {
                    out.open = raw[start..pos].to_vec();
                    out.close = format!("</{}>", e.name().into_inner()).into_bytes();
                    depth = 1;
                }
                Event::Empty(e) if depth == 0 => {
                    // `<w:rPr/>`: no children.
                    let q = e.name().into_inner().to_owned();
                    out.open = format!("<{q}>").into_bytes();
                    out.close = format!("</{q}>").into_bytes();
                    return out;
                }
                Event::Start(e) => {
                    let name = local(e.name().into_inner()).to_owned();
                    if reader.read_to_end(e.name()).is_err() {
                        return out;
                    }
                    let end = reader.buffer_position() as usize;
                    out.children.push((name, raw[start..end].to_vec()));
                }
                Event::Empty(e) => out.children.push((
                    local(e.name().into_inner()).to_owned(),
                    raw[start..pos].to_vec(),
                )),
                Event::End(_) | Event::Eof => return out,
                _ => {}
            }
        }
    }

    fn get(&self, name: &str) -> Option<&[u8]> {
        self.children
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, r)| r.as_slice())
    }

    /// Replaces (or removes, with `None`) the child `name`, inserting at its schema position.
    fn set(&mut self, order: &[&str], name: &str, value: Option<Vec<u8>>) {
        self.children.retain(|(n, _)| n != name);
        let Some(value) = value else { return };
        let rank = |n: &str| order.iter().position(|o| *o == n).unwrap_or(order.len());
        let mine = rank(name);
        let at = self
            .children
            .iter()
            .position(|(n, _)| rank(n) > mine)
            .unwrap_or(self.children.len());
        self.children.insert(at, (name.to_owned(), value));
    }

    fn to_raw(&self) -> Raw {
        let mut out = self.open.clone();
        for (_, c) in &self.children {
            out.extend_from_slice(c);
        }
        out.extend_from_slice(&self.close);
        Arc::from(out)
    }
}

/// CT_TcPr child order.
pub(crate) const TCPR_ORDER: &[&str] = &[
    "cnfStyle",
    "tcW",
    "gridSpan",
    "hMerge",
    "vMerge",
    "tcBorders",
    "shd",
    "noWrap",
    "tcMar",
    "textDirection",
    "tcFitText",
    "vAlign",
    "hideMark",
    "headers",
    "cellIns",
    "cellDel",
    "cellMerge",
    "tcPrChange",
];

/// The raw XML of child `child` of property element `name` (e.g. `rPr` inside `pPr`).
pub(crate) fn child_raw(raw: &[u8], w: &str, name: &str, child: &str) -> Option<Vec<u8>> {
    Elem::parse(raw, w, name).get(child).map(<[u8]>::to_vec)
}

/// Replaces (or removes) child `child` of the property element `name` (e.g. `tcPr`).
pub(crate) fn patch_child(
    raw: Option<&[u8]>,
    w: &str,
    name: &str,
    order: &[&str],
    child: &str,
    value: Option<Vec<u8>>,
) -> Option<Raw> {
    let mut el = raw.map_or_else(|| Elem::new(w, name), |r| Elem::parse(r, w, name));
    el.set(order, child, value);
    (!el.children.is_empty()).then(|| el.to_raw())
}

pub(crate) fn element(w: &str, name: &str, attrs: &[(&str, String)]) -> Vec<u8> {
    empty_el(w, name, attrs)
}

fn escape_attr(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn empty_el(w: &str, name: &str, attrs: &[(&str, String)]) -> Vec<u8> {
    let mut s = format!("<{w}:{name}");
    for (k, v) in attrs {
        s.push_str(&format!(" {w}:{k}=\"{}\"", escape_attr(v)));
    }
    s.push_str("/>");
    s.into_bytes()
}

/// Attributes of a self-closing element as (qualified name, value).
fn attrs_of(raw: &[u8]) -> Vec<(String, String)> {
    let mut reader = Reader::from_reader(raw);
    loop {
        match reader.read_event() {
            Ok(Event::Empty(e) | Event::Start(e)) => {
                return e
                    .attributes()
                    .flatten()
                    .map(|a| (a.key.into_inner().to_owned(), a.value.to_string()))
                    .collect();
            }
            Ok(Event::Eof) | Err(_) => return Vec::new(),
            _ => {}
        }
    }
}

/// Rewrites an attribute-only element, setting `w:key` values and keeping other attributes.
fn merge_el(w: &str, name: &str, existing: Option<&[u8]>, set: &[(&str, String)]) -> Vec<u8> {
    let mut attrs = existing.map(attrs_of).unwrap_or_default();
    for (k, v) in set {
        let q = format!("{w}:{k}");
        attrs.retain(|(a, _)| a != &q && local(a) != *k);
        attrs.push((q, v.clone()));
    }
    let mut s = format!("<{w}:{name}");
    for (k, v) in attrs {
        s.push_str(&format!(" {k}=\"{}\"", v.replace('"', "&quot;")));
    }
    s.push_str("/>");
    s.into_bytes()
}

fn toggle_el(w: &str, name: &str, on: bool) -> Vec<u8> {
    if on {
        empty_el(w, name, &[])
    } else {
        empty_el(w, name, &[("val", "0".into())])
    }
}

/// Applies a run edit to (props, rPr XML).
pub fn edit_run_props(
    props: &RunProps,
    raw: Option<&[u8]>,
    w: &str,
    edit: &RunEdit,
) -> (RunProps, Option<Raw>) {
    let mut p = props.clone();
    let mut el = raw.map_or_else(|| Elem::new(w, "rPr"), |r| Elem::parse(r, w, "rPr"));
    match edit {
        RunEdit::Bold(on) => {
            p.bold = Some(*on);
            el.set(RPR_ORDER, "b", Some(toggle_el(w, "b", *on)));
            el.set(RPR_ORDER, "bCs", Some(toggle_el(w, "bCs", *on)));
        }
        RunEdit::Italic(on) => {
            p.italic = Some(*on);
            el.set(RPR_ORDER, "i", Some(toggle_el(w, "i", *on)));
            el.set(RPR_ORDER, "iCs", Some(toggle_el(w, "iCs", *on)));
        }
        RunEdit::Underline(on) => {
            p.underline = Some(*on);
            let v = if *on { "single" } else { "none" };
            el.set(RPR_ORDER, "u", Some(empty_el(w, "u", &[("val", v.into())])));
        }
        RunEdit::Strike(on) => {
            p.strike = Some(*on);
            el.set(RPR_ORDER, "strike", Some(toggle_el(w, "strike", *on)));
            el.set(RPR_ORDER, "dstrike", None);
        }
        RunEdit::Size(pt) => {
            let half = (pt * 2.0).round().clamp(2.0, 3276.0) as u32;
            p.size_pt = Some(half as f32 / 2.0);
            el.set(
                RPR_ORDER,
                "sz",
                Some(empty_el(w, "sz", &[("val", half.to_string())])),
            );
            el.set(
                RPR_ORDER,
                "szCs",
                Some(empty_el(w, "szCs", &[("val", half.to_string())])),
            );
        }
        RunEdit::Font(name) => {
            p.font_ascii = Some(FontName::Name(name.clone()));
            p.font_east_asia = Some(FontName::Name(name.clone()));
            let a = |k| (k, name.clone());
            el.set(
                RPR_ORDER,
                "rFonts",
                Some(empty_el(
                    w,
                    "rFonts",
                    &[a("ascii"), a("hAnsi"), a("eastAsia"), a("cs")],
                )),
            );
        }
        RunEdit::Color(c) => {
            p.color = Some(*c);
            let v = c.map_or_else(|| "auto".to_owned(), |c| format!("{c:06X}"));
            el.set(
                RPR_ORDER,
                "color",
                Some(empty_el(w, "color", &[("val", v)])),
            );
        }
        RunEdit::Highlight(h) => {
            p.highlight = h
                .as_deref()
                .and_then(|n| HIGHLIGHTS.iter().find(|(k, _)| *k == n))
                .map(|(_, c)| *c);
            el.set(
                RPR_ORDER,
                "highlight",
                h.as_ref()
                    .map(|n| empty_el(w, "highlight", &[("val", n.clone())])),
            );
            el.set(RPR_ORDER, "shd", None);
        }
        RunEdit::VertAlign(v) => {
            p.vert_align = Some(*v);
            let val = match v {
                VertAlign::Superscript => "superscript",
                VertAlign::Subscript => "subscript",
                VertAlign::Baseline => "baseline",
            };
            el.set(
                RPR_ORDER,
                "vertAlign",
                Some(empty_el(w, "vertAlign", &[("val", val.into())])),
            );
        }
        RunEdit::CharStyle(s) => {
            p.style = s.clone();
            el.set(
                RPR_ORDER,
                "rStyle",
                s.as_ref()
                    .map(|v| empty_el(w, "rStyle", &[("val", v.clone())])),
            );
        }
        RunEdit::Clear => {
            p = RunProps {
                style: props.style.clone(),
                ..Default::default()
            };
            let keep: Vec<_> = el
                .children
                .iter()
                .filter(|(n, _)| matches!(n.as_str(), "rStyle" | "ins" | "del"))
                .cloned()
                .collect();
            el.children = keep;
        }
    }
    let raw = if el.children.is_empty() {
        None
    } else {
        Some(el.to_raw())
    };
    (p, raw)
}

fn edit_para_props(props: &mut ParaProps, raw: Option<&[u8]>, w: &str, edit: &ParaEdit) -> Raw {
    let mut el = raw.map_or_else(|| Elem::new(w, "pPr"), |r| Elem::parse(r, w, "pPr"));
    match edit {
        ParaEdit::Align(a) => {
            props.align = Some(*a);
            let v = match a {
                Align::Left => "left",
                Align::Center => "center",
                Align::Right => "right",
                Align::Justify => "both",
            };
            el.set(
                PPR_ORDER,
                "jc",
                Some(empty_el(w, "jc", &[("val", v.into())])),
            );
        }
        ParaEdit::Style(id) => {
            props.style = Some(id.clone());
            el.set(
                PPR_ORDER,
                "pStyle",
                Some(empty_el(w, "pStyle", &[("val", id.clone())])),
            );
        }
        ParaEdit::Numbering(n) => {
            props.numbering = Some(*n);
            let (lvl, id) = n.map_or((0, 0), |n| (n.level, n.num_id));
            let xml = format!(
                "<{w}:numPr><{w}:ilvl {w}:val=\"{lvl}\"/><{w}:numId {w}:val=\"{id}\"/></{w}:numPr>"
            );
            el.set(PPR_ORDER, "numPr", Some(xml.into_bytes()));
            if n.is_some() {
                // Let the list level's indents apply.
                el.set(PPR_ORDER, "ind", None);
                props.ind_left = None;
                props.ind_first = None;
            }
        }
        ParaEdit::IndentLeft(pt) => {
            let pt = pt.max(0.0);
            props.ind_left = Some(pt);
            let v = ((pt * 20.0).round() as i64).to_string();
            let merged = merge_el(
                w,
                "ind",
                el.get("ind"),
                &[("left", v.clone()), ("start", v)],
            );
            el.set(PPR_ORDER, "ind", Some(merged));
        }
        ParaEdit::LineSpacing(m) => {
            props.line = Some(LineSpacing::Auto(*m));
            let v = ((m * 240.0).round() as i64).to_string();
            let merged = merge_el(
                w,
                "spacing",
                el.get("spacing"),
                &[("line", v), ("lineRule", "auto".into())],
            );
            el.set(PPR_ORDER, "spacing", Some(merged));
        }
    }
    el.to_raw()
}

impl Paragraph {
    /// Splits the run straddling `offset` and returns the child index where `offset` begins
    /// (after zero-width children that sit exactly at `offset`).
    pub(crate) fn boundary(&mut self, offset: usize) -> usize {
        let mut at = 0usize;
        let mut i = 0;
        while i < self.children.len() {
            let len = self.children[i].text_len() as usize;
            if at == offset && len > 0 {
                return i;
            }
            if at < offset
                && offset < at + len
                && let Child::Run { props, rpr_raw, .. } = &self.children[i]
            {
                let (props, rpr_raw) = (props.clone(), rpr_raw.clone());
                let left = (offset - at) as u32;
                if let Child::Run { len, .. } = &mut self.children[i] {
                    *len = left;
                }
                self.children.insert(
                    i + 1,
                    Child::Run {
                        len: (at + len - offset) as u32,
                        props,
                        rpr_raw,
                    },
                );
                return i + 1;
            }
            at += len;
            i += 1;
        }
        self.children.len()
    }

    /// Merges adjacent runs with identical formatting.
    pub(crate) fn merge_runs(&mut self) {
        let mut out: Vec<Child> = Vec::with_capacity(self.children.len());
        for c in std::mem::take(&mut self.children) {
            if let (
                Some(Child::Run {
                    len: l0,
                    rpr_raw: r0,
                    ..
                }),
                Child::Run { len, rpr_raw, .. },
            ) = (out.last_mut(), &c)
                && r0.as_deref() == rpr_raw.as_deref()
            {
                *l0 += *len;
                continue;
            }
            out.push(c);
        }
        self.children = out;
    }

    /// Applies a character-formatting edit to the text in `range`.
    pub fn format_range(&mut self, range: Range<usize>, w: &str, edit: &RunEdit) {
        if range.is_empty() {
            return;
        }
        let start = self.boundary(range.start);
        let end = self.boundary(range.end);
        for c in &mut self.children[start..end] {
            if let Child::Run {
                props,
                rpr_raw,
                len,
            } = c
                && *len > 0
            {
                let (p, r) = edit_run_props(props, rpr_raw.as_deref(), w, edit);
                *props = Arc::new(p);
                *rpr_raw = r;
            }
        }
        self.merge_runs();
        self.source = None;
    }

    /// Applies a paragraph-formatting edit.
    pub fn format_paragraph(&mut self, w: &str, edit: &ParaEdit) {
        let raw = edit_para_props(&mut self.props, self.ppr_raw.as_deref(), w, edit);
        self.ppr_raw = Some(raw);
        self.source = None;
    }

    /// Inserts `text` at `at` as a new run with the given formatting.
    pub fn insert_run(
        &mut self,
        at: usize,
        text: &str,
        props: Arc<RunProps>,
        rpr_raw: Option<Raw>,
    ) {
        if text.is_empty() {
            return;
        }
        let i = self.boundary_for_new(at);
        self.children.insert(
            i,
            Child::Run {
                len: text.len() as u32,
                props,
                rpr_raw,
            },
        );
        self.text.insert_str(at, text);
        self.merge_runs();
        self.source = None;
    }

    /// Inserts an inline object (e.g. a picture run) at `at`.
    pub fn insert_object(&mut self, at: usize, raw: Raw, kind: ObjectKind) {
        let i = self.boundary_for_new(at);
        if !matches!(kind, ObjectKind::Hidden) {
            self.text.insert(at, OBJECT);
        }
        self.children.insert(i, Child::Object { raw, kind });
        self.source = None;
    }

    /// Direct formatting of the run that typing at `at` would extend.
    pub fn run_format_at(&self, at: usize) -> (Arc<RunProps>, Option<Raw>) {
        let mut pos = 0usize;
        let mut found = None;
        for c in &self.children {
            let len = c.text_len() as usize;
            if let Child::Run { props, rpr_raw, .. } = c {
                if pos < at && at <= pos + len {
                    return (props.clone(), rpr_raw.clone());
                }
                if found.is_none() && pos >= at {
                    found = Some((props.clone(), rpr_raw.clone()));
                }
            }
            pos += len;
        }
        found.unwrap_or_else(|| (self.mark_props.clone(), self.mark_rpr_raw.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(r: &Option<Raw>) -> String {
        r.as_deref()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default()
    }

    #[test]
    fn inserts_in_schema_order_and_keeps_unknown_children() {
        let raw = b"<w:rPr><w:rFonts w:ascii=\"Arial\"/><w:color w:val=\"FF0000\"/><w:lang w:val=\"en-US\"/></w:rPr>";
        let (p, r) = edit_run_props(&RunProps::default(), Some(raw), "w", &RunEdit::Bold(true));
        assert_eq!(p.bold, Some(true));
        assert_eq!(
            s(&r),
            "<w:rPr><w:rFonts w:ascii=\"Arial\"/><w:b/><w:bCs/><w:color w:val=\"FF0000\"/><w:lang w:val=\"en-US\"/></w:rPr>"
        );
        let (_, r) = edit_run_props(&p, r.as_deref(), "w", &RunEdit::Size(14.0));
        assert!(s(&r).contains(
            "<w:color w:val=\"FF0000\"/><w:sz w:val=\"28\"/><w:szCs w:val=\"28\"/><w:lang"
        ));
    }

    #[test]
    fn creates_rpr_and_clears() {
        let (p, r) = edit_run_props(
            &RunProps::default(),
            None,
            "w",
            &RunEdit::Highlight(Some("yellow".into())),
        );
        assert_eq!(p.highlight, Some(0xffff00));
        assert_eq!(s(&r), "<w:rPr><w:highlight w:val=\"yellow\"/></w:rPr>");
        let styled = b"<w:rPr><w:rStyle w:val=\"Strong\"/><w:i/></w:rPr>";
        let (p, r) = edit_run_props(
            &RunProps {
                style: Some("Strong".into()),
                ..Default::default()
            },
            Some(styled),
            "w",
            &RunEdit::Clear,
        );
        assert_eq!(p.style.as_deref(), Some("Strong"));
        assert_eq!(s(&r), "<w:rPr><w:rStyle w:val=\"Strong\"/></w:rPr>");
    }

    #[test]
    fn paragraph_edits_merge_attributes() {
        let mut props = ParaProps::default();
        let raw = b"<w:pPr><w:pStyle w:val=\"Normal\"/><w:spacing w:after=\"160\"/><w:jc w:val=\"left\"/><w:rPr><w:b/></w:rPr></w:pPr>";
        let r = edit_para_props(&mut props, Some(raw), "w", &ParaEdit::LineSpacing(1.5));
        let r = edit_para_props(&mut props, Some(&r), "w", &ParaEdit::Align(Align::Center));
        let r = edit_para_props(
            &mut props,
            Some(&r),
            "w",
            &ParaEdit::Numbering(Some(NumRef {
                num_id: 3,
                level: 0,
            })),
        );
        assert_eq!(
            String::from_utf8_lossy(&r),
            "<w:pPr><w:pStyle w:val=\"Normal\"/><w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"3\"/></w:numPr><w:spacing w:after=\"160\" w:line=\"360\" w:lineRule=\"auto\"/><w:jc w:val=\"center\"/><w:rPr><w:b/></w:rPr></w:pPr>"
        );
        assert_eq!(props.line, Some(LineSpacing::Auto(1.5)));
    }

    #[test]
    fn format_range_splits_and_merges_runs() {
        let mut p = Paragraph::empty(Arc::from(&b"<w:p>"[..]));
        p.text = "hello world".into();
        p.children = vec![Child::Run {
            len: 11,
            props: Arc::new(RunProps::default()),
            rpr_raw: None,
        }];
        p.format_range(6..11, "w", &RunEdit::Bold(true));
        assert_eq!(p.children.len(), 2);
        assert!(p.check_invariants());
        p.format_range(0..6, "w", &RunEdit::Bold(true));
        assert_eq!(p.children.len(), 1, "identical runs merge back");
        let (props, _) = p.run_format_at(3);
        assert_eq!(props.bold, Some(true));
        p.insert_run(5, "!", Arc::new(RunProps::default()), None);
        assert_eq!(p.text, "hello! world");
        assert!(p.check_invariants());
    }
}
