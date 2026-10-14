//! Style resolution (doc defaults -> table style -> paragraph style chain -> numbering level ->
//! direct formatting) and list numbering.

use std::collections::HashMap;

use ox_fonts::{FaceId, FaceKey, FontDb};
use wp_model::{
    Document, FontName, NumFormat, NumRef, NumSuffix, ParaProps, Paragraph, RunProps, StyleKind,
    VertAlign,
};

/// Formatting of a run of glyphs, resolved down to a font face.
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    pub face: FaceId,
    pub key: FaceKey,
    /// East Asian font family, tried before generic fallback for characters the face lacks.
    pub east_asia: Option<String>,
    /// Effective size (after superscript/subscript scaling), in points.
    pub size: f32,
    pub color: u32,
    pub underline: bool,
    pub strike: bool,
    pub highlight: Option<u32>,
    /// Baseline shift in points (negative is up).
    pub shift: f32,
    pub hidden: bool,
}

/// Resolved paragraph properties (style chain + numbering + direct).
pub fn para_props(doc: &Document, direct: &ParaProps, table_style: Option<&str>) -> ParaProps {
    let st = &doc.styles;
    let mut r = st.doc_ppr.clone();
    if let Some(ts) = table_style {
        for s in st.chain(ts) {
            r.apply(&s.ppr);
        }
    }
    let style_id = direct.style.as_deref().or(st.default_paragraph.as_deref());
    if let Some(id) = style_id {
        for s in st
            .chain(id)
            .into_iter()
            .filter(|s| s.kind == StyleKind::Paragraph)
        {
            r.apply(&s.ppr);
        }
    }
    let num = direct.numbering.or(r.numbering).flatten();
    if let Some(level) = num.and_then(|n| doc.numbering.level(n)) {
        r.apply(&level.ppr);
    }
    r.apply(direct);
    r.style = style_id.map(str::to_owned);
    r
}

/// Run properties inherited by every run of a paragraph (before character styles and direct
/// formatting).
pub fn para_run_base(
    doc: &Document,
    para_style: Option<&str>,
    table_style: Option<&str>,
) -> RunProps {
    let st = &doc.styles;
    let mut r = st.doc_rpr.clone();
    if let Some(ts) = table_style {
        for s in st.chain(ts) {
            r.apply(&s.rpr);
        }
    }
    if let Some(id) = para_style {
        for s in st
            .chain(id)
            .into_iter()
            .filter(|s| s.kind == StyleKind::Paragraph)
        {
            r.apply(&s.rpr);
        }
    }
    r.style = None;
    r
}

/// Full run properties: paragraph base + character style chain + direct formatting.
pub fn run_props(doc: &Document, base: &RunProps, direct: &RunProps) -> RunProps {
    let mut r = base.clone();
    if let Some(id) = direct.style.as_deref() {
        for s in doc.styles.chain(id) {
            r.apply(&s.rpr);
        }
    }
    r.apply(direct);
    r
}

fn family_of(doc: &Document, f: &Option<FontName>) -> Option<String> {
    match f {
        Some(FontName::Name(n)) => Some(n.clone()),
        Some(FontName::Theme(t)) => doc.theme.resolve(*t).map(str::to_owned),
        None => None,
    }
}

pub fn text_style(doc: &Document, fonts: &mut FontDb, r: &RunProps) -> TextStyle {
    let family = family_of(doc, &r.font_ascii)
        .or_else(|| doc.theme.minor_latin.clone())
        .unwrap_or_else(|| "Calibri".to_owned());
    let key = FaceKey {
        bold: r.bold.unwrap_or(false),
        italic: r.italic.unwrap_or(false),
    };
    let base = r.size_pt.unwrap_or(10.0).clamp(1.0, 1638.0);
    let (size, shift) = match r.vert_align {
        Some(VertAlign::Superscript) => (base * 0.65, -base * 0.33),
        Some(VertAlign::Subscript) => (base * 0.65, base * 0.08),
        _ => (base, 0.0),
    };
    TextStyle {
        face: fonts.resolve(&family, key),
        key,
        east_asia: family_of(doc, &r.font_east_asia).filter(|f| !f.eq_ignore_ascii_case(&family)),
        size,
        color: r.color.flatten().unwrap_or(0x000000),
        underline: r.underline.unwrap_or(false),
        strike: r.strike.unwrap_or(false),
        highlight: r.highlight,
        shift,
        hidden: r.vanish.unwrap_or(false),
    }
}

// ---------------------------------------------------------------- numbering

/// List counters, carried through the document in reading order.
#[derive(Default)]
pub struct Counters {
    /// Keyed by abstract list (num instances with start overrides get their own key).
    counts: HashMap<(u32, Option<u32>), [Option<u32>; 9]>,
}

pub(crate) fn roman(mut n: u32) -> String {
    const T: &[(u32, &str)] = &[
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut s = String::new();
    for &(v, r) in T {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

fn letters(n: u32) -> String {
    // Word repeats the letter: a..z, aa..zz, aaa..
    if n == 0 {
        return String::new();
    }
    let c = (b'a' + ((n - 1) % 26) as u8) as char;
    std::iter::repeat_n(c, (n as usize - 1) / 26 + 1).collect()
}

fn format_number(n: u32, f: NumFormat) -> String {
    match f {
        NumFormat::Decimal => n.to_string(),
        NumFormat::DecimalZero => format!("{n:02}"),
        NumFormat::LowerLetter => letters(n),
        NumFormat::UpperLetter => letters(n).to_uppercase(),
        NumFormat::LowerRoman => roman(n),
        NumFormat::UpperRoman => roman(n).to_uppercase(),
        NumFormat::Ordinal => {
            let suffix = match (n % 10, n % 100) {
                (1, x) if x != 11 => "st",
                (2, x) if x != 12 => "nd",
                (3, x) if x != 13 => "rd",
                _ => "th",
            };
            format!("{n}{suffix}")
        }
        NumFormat::Bullet | NumFormat::None => String::new(),
    }
}

/// Bullet characters in Symbol/Wingdings private-use slots, mapped to Unicode.
fn bullet_text(t: &str) -> String {
    t.chars()
        .map(|c| match c as u32 {
            0xF0B7 | 0xF06C => '\u{2022}',
            0xF0A7 | 0xF06E => '\u{25aa}',
            0xF0D8 => '\u{27a2}',
            0xF0FC => '\u{2713}',
            0xF076 => '\u{2756}',
            0xF000..=0xF0FF => '\u{2022}',
            _ => c,
        })
        .collect()
}

/// The list label for a numbered paragraph, advancing the counters. Includes a trailing space
/// for `w:suff="space"`; a tab suffix is reported separately.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub text: String,
    pub tab: bool,
    pub rpr: RunProps,
    pub is_bullet: bool,
}

impl Counters {
    pub fn next(&mut self, doc: &Document, num: NumRef) -> Option<Label> {
        let inst = doc.numbering.instances.get(&num.num_id)?;
        let levels = doc.numbering.abstracts.get(&inst.abstract_id)?;
        let lvl = num.level.min(8) as usize;
        let level = levels.get(lvl)?;
        let key = (
            inst.abstract_id,
            (!inst.start_overrides.is_empty()).then_some(num.num_id),
        );
        let counts = self.counts.entry(key).or_default();
        let start = |l: usize| {
            inst.start_overrides
                .get(&(l as u8))
                .copied()
                .or(levels.get(l).map(|x| x.start))
                .unwrap_or(1)
        };
        counts[lvl] = Some(counts[lvl].map_or(start(lvl), |c| c + 1));
        for c in counts.iter_mut().skip(lvl + 1) {
            *c = None;
        }
        if level.format == NumFormat::None {
            return Some(Label {
                text: String::new(),
                tab: false,
                rpr: level.rpr.clone(),
                is_bullet: false,
            });
        }
        let is_bullet = level.format == NumFormat::Bullet;
        let mut text = if is_bullet {
            bullet_text(&level.text)
        } else {
            let mut s = level.text.clone();
            for l in (0..9).rev() {
                let pat = format!("%{}", l + 1);
                if s.contains(&pat) {
                    let n = counts[l].unwrap_or_else(|| start(l));
                    let f = levels.get(l).map_or(NumFormat::Decimal, |x| x.format);
                    s = s.replace(&pat, &format_number(n, f));
                }
            }
            s
        };
        if level.suffix == NumSuffix::Space {
            text.push(' ');
        }
        let mut rpr = level.rpr.clone();
        if is_bullet {
            // The label text is already mapped to Unicode; don't render it in Symbol/Wingdings.
            if let Some(FontName::Name(f)) = &rpr.font_ascii
                && (f.eq_ignore_ascii_case("symbol")
                    || f.to_ascii_lowercase().starts_with("wingdings"))
            {
                rpr.font_ascii = None;
            }
        }
        Some(Label {
            text,
            tab: level.suffix == NumSuffix::Tab,
            rpr,
            is_bullet,
        })
    }
}

/// Resolved numbering of a paragraph (direct or from its style).
pub fn numbering_of(doc: &Document, p: &Paragraph, table_style: Option<&str>) -> Option<NumRef> {
    para_props(doc, &p.props, table_style).numbering.flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_formats() {
        assert_eq!(format_number(4, NumFormat::LowerRoman), "iv");
        assert_eq!(format_number(14, NumFormat::UpperRoman), "XIV");
        assert_eq!(format_number(28, NumFormat::LowerLetter), "bb");
        assert_eq!(format_number(3, NumFormat::Ordinal), "3rd");
        assert_eq!(format_number(12, NumFormat::Ordinal), "12th");
        assert_eq!(bullet_text("\u{f0b7}"), "\u{2022}");
    }
}
