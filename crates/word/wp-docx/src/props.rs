//! Parsing of property elements: `w:rPr`, `w:pPr`, `w:sectPr`, `w:tblPr`.

use wp_model::{
    Align, FontName, HeaderFooterRefs, LineSpacing, NumRef, ParaProps, RunProps, SectionProps,
    SectionStart, TabKind, TabStop, ThemeFont, VertAlign,
};

use crate::tree::Node;

pub fn twips(v: &str) -> Option<f32> {
    number(v).map(|t| t / 20.0)
}

/// A size that can be laid out: not `NaN` or `inf`, and at most about 17 m in twips.
pub fn number(v: &str) -> Option<f32> {
    let n = v.trim().parse::<f32>().ok().filter(|n| n.is_finite())?;
    Some(n.clamp(-1e6, 1e6))
}

fn w_val<'a>(n: &'a Node, local: &str) -> Option<&'a str> {
    n.w(local).and_then(|c| c.attr("val"))
}

/// OOXML on/off: present without `val` means on.
pub fn toggle(n: &Node, local: &str) -> Option<bool> {
    let c = n.w(local)?;
    Some(!matches!(
        c.attr("val"),
        Some("0" | "false" | "off" | "none")
    ))
}

pub fn hex_color(v: &str) -> Option<u32> {
    if v.len() == 6 {
        u32::from_str_radix(v, 16).ok()
    } else {
        None
    }
}

fn highlight(v: &str) -> Option<u32> {
    Some(match v {
        "yellow" => 0xffff00,
        "green" => 0x00ff00,
        "cyan" => 0x00ffff,
        "magenta" => 0xff00ff,
        "blue" => 0x0000ff,
        "red" => 0xff0000,
        "darkBlue" => 0x000080,
        "darkCyan" => 0x008080,
        "darkGreen" => 0x008000,
        "darkMagenta" => 0x800080,
        "darkRed" => 0x800000,
        "darkYellow" => 0x808000,
        "darkGray" => 0x808080,
        "lightGray" => 0xc0c0c0,
        "black" => 0x000000,
        "white" => 0xffffff,
        _ => return None,
    })
}

fn theme_font(v: &str) -> Option<ThemeFont> {
    Some(match v {
        "majorHAnsi" | "majorAscii" => ThemeFont::MajorLatin,
        "minorHAnsi" | "minorAscii" => ThemeFont::MinorLatin,
        "majorEastAsia" => ThemeFont::MajorEastAsia,
        "minorEastAsia" => ThemeFont::MinorEastAsia,
        "majorBidi" => ThemeFont::MajorBidi,
        "minorBidi" => ThemeFont::MinorBidi,
        _ => return None,
    })
}

pub fn parse_rpr(n: &Node) -> RunProps {
    let mut p = RunProps {
        style: w_val(n, "rStyle").map(str::to_owned),
        ..Default::default()
    };
    if let Some(f) = n.w("rFonts") {
        p.font_ascii = f
            .attr("asciiTheme")
            .or(f.attr("hAnsiTheme"))
            .and_then(theme_font)
            .map(FontName::Theme)
            .or_else(|| {
                f.attr("ascii")
                    .or(f.attr("hAnsi"))
                    .map(|s| FontName::Name(s.to_owned()))
            });
        p.font_east_asia = f
            .attr("eastAsiaTheme")
            .and_then(theme_font)
            .map(FontName::Theme)
            .or_else(|| f.attr("eastAsia").map(|s| FontName::Name(s.to_owned())));
    }
    p.size_pt = w_val(n, "sz").and_then(number).map(|hp| hp / 2.0);
    p.bold = toggle(n, "b");
    p.italic = toggle(n, "i");
    p.underline = n
        .w("u")
        .map(|u| !matches!(u.attr("val"), Some("none") | Some("0")));
    p.strike = toggle(n, "strike").or(toggle(n, "dstrike"));
    p.color = w_val(n, "color").map(|v| if v == "auto" { None } else { hex_color(v) });
    p.highlight = w_val(n, "highlight").and_then(highlight).or_else(|| {
        // Shading used as a highlight (common in pasted web content).
        n.w("shd")
            .and_then(|s| s.attr("fill"))
            .filter(|f| *f != "auto")
            .and_then(hex_color)
    });
    p.vanish = toggle(n, "vanish").or(toggle(n, "webHidden"));
    p.caps = toggle(n, "caps");
    p.vert_align = w_val(n, "vertAlign").map(|v| match v {
        "superscript" => VertAlign::Superscript,
        "subscript" => VertAlign::Subscript,
        _ => VertAlign::Baseline,
    });
    p
}

pub fn parse_ppr(n: &Node) -> ParaProps {
    let mut p = ParaProps {
        style: w_val(n, "pStyle").map(str::to_owned),
        ..Default::default()
    };
    p.align = w_val(n, "jc").map(|v| match v {
        "center" => Align::Center,
        "right" | "end" => Align::Right,
        "both" | "distribute" | "lowKashida" | "mediumKashida" | "highKashida"
        | "thaiDistribute" => Align::Justify,
        _ => Align::Left,
    });
    if let Some(s) = n.w("spacing") {
        p.space_before = s.attr("before").and_then(twips);
        p.space_after = s.attr("after").and_then(twips);
        p.before_auto = s.attr("beforeAutospacing").map(|v| v == "1" || v == "true");
        p.after_auto = s.attr("afterAutospacing").map(|v| v == "1" || v == "true");
        if let Some(line) = s.attr("line").and_then(number) {
            p.line = Some(match s.attr("lineRule") {
                Some("exact") => LineSpacing::Exact(line / 20.0),
                Some("atLeast") => LineSpacing::AtLeast(line / 20.0),
                _ => LineSpacing::Auto(line / 240.0),
            });
        }
    }
    if let Some(ind) = n.w("ind") {
        p.ind_left = ind.attr("left").or(ind.attr("start")).and_then(twips);
        p.ind_right = ind.attr("right").or(ind.attr("end")).and_then(twips);
        p.ind_first = match (
            ind.attr("hanging").and_then(twips),
            ind.attr("firstLine").and_then(twips),
        ) {
            (Some(h), _) => Some(-h),
            (None, f) => f,
        };
    }
    p.page_break_before = toggle(n, "pageBreakBefore");
    p.keep_next = toggle(n, "keepNext");
    p.widow_control = toggle(n, "widowControl");
    p.contextual_spacing = toggle(n, "contextualSpacing");
    if let Some(np) = n.w("numPr") {
        let id = w_val(np, "numId").and_then(|v| v.parse::<u32>().ok());
        let level = w_val(np, "ilvl")
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(0);
        p.numbering = id.map(|num_id| {
            if num_id == 0 {
                None
            } else {
                Some(NumRef { num_id, level })
            }
        });
    }
    if let Some(tabs) = n.w("tabs") {
        for t in tabs.ws("tab") {
            let Some(pos_pt) = t.attr("pos").and_then(twips) else {
                continue;
            };
            let kind = match t.attr("val") {
                Some("center") => TabKind::Center,
                Some("right" | "end") => TabKind::Right,
                Some("decimal") => TabKind::Decimal,
                Some("bar") => TabKind::Bar,
                Some("clear") => TabKind::Clear,
                _ => TabKind::Left,
            };
            p.tabs.push(TabStop { pos_pt, kind });
        }
    }
    p
}

pub fn parse_sect(n: &Node) -> SectionProps {
    let mut s = SectionProps::default();
    if let Some(sz) = n.w("pgSz") {
        let w = sz.attr("w").and_then(twips);
        let h = sz.attr("h").and_then(twips);
        if let (Some(w), Some(h)) = (w, h) {
            s.page_width = w;
            s.page_height = h;
        }
    }
    if let Some(m) = n.w("pgMar") {
        let get = |k: &str, d: f32| m.attr(k).and_then(twips).map_or(d, f32::abs);
        s.margin_top = get("top", s.margin_top);
        s.margin_bottom = get("bottom", s.margin_bottom);
        s.margin_left = get("left", s.margin_left);
        s.margin_right = get("right", s.margin_right);
        s.header_margin = get("header", s.header_margin);
        s.footer_margin = get("footer", s.footer_margin);
    }
    let mut hf = HeaderFooterRefs::default();
    for (local, slots) in [
        ("headerReference", &mut hf.headers),
        ("footerReference", &mut hf.footers),
    ] {
        for r in n.ws(local) {
            let i = match r.attr("type") {
                Some("first") => 1,
                Some("even") => 2,
                _ => 0,
            };
            // The relationship id attribute is `r:id` (any prefix bound to the r namespace).
            if let Some(id) = r.attr("id") {
                slots[i] = Some(id.to_owned());
            }
        }
    }
    s.hf = std::sync::Arc::new(hf);
    s.title_page = toggle(n, "titlePg").unwrap_or(false);
    s.start = match w_val(n, "type") {
        Some("continuous") => SectionStart::Continuous,
        Some("evenPage") => SectionStart::EvenPage,
        Some("oddPage") => SectionStart::OddPage,
        Some("nextColumn") => SectionStart::NextColumn,
        _ => SectionStart::NextPage,
    };
    s
}
