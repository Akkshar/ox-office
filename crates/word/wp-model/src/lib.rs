//! WordprocessingML document model.
//!
//! v0.1 design (simplified from ADR-003; the SumTree comes later):
//! - The body is a `Vec<Block>`. Paragraphs are editable. Tables and other containers are
//!   read-only for now and keep their source XML.
//! - A paragraph stores its text plus an ordered list of children (runs, objects, markers) whose
//!   lengths add up to the text length. Every XML fragment we don't model is kept verbatim
//!   ([`Raw`]), so saving an untouched paragraph writes back its original bytes, and saving an
//!   edited one regenerates only its runs.
//!
//! Text conventions match Word's character stream: `\t` tab, U+000B line break, U+000C page
//! break, U+000E column break, U+FFFC an inline object.

use std::collections::HashMap;
use std::sync::Arc;

mod comment;
mod edit;
mod format;
mod link;
mod revision;
mod table;
mod xml;

pub use comment::{CommentMark, comment_mark};
pub use edit::balance_markers;
pub use format::{HIGHLIGHTS, ParaEdit, RunEdit, edit_run_props};
pub use link::{Link, escape_attr, link_tag, tag_attrs};
pub use revision::{MarkFate, RevKind, rev_mark, rev_tag, revision_of};
pub use xml::escape_text;

/// A verbatim XML fragment from the source document.
pub type Raw = Arc<[u8]>;

pub const TAB: char = '\t';
pub const LINE_BREAK: char = '\u{b}';
pub const PAGE_BREAK: char = '\u{c}';
pub const COLUMN_BREAK: char = '\u{e}';
pub const OBJECT: char = '\u{fffc}';
/// UTF-8 length of [`OBJECT`].
pub const OBJECT_LEN: u32 = 3;

// ---------------------------------------------------------------- properties

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontName {
    Name(String),
    Theme(ThemeFont),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeFont {
    MajorLatin,
    MinorLatin,
    MajorEastAsia,
    MinorEastAsia,
    MajorBidi,
    MinorBidi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VertAlign {
    Baseline,
    Superscript,
    Subscript,
}

/// Run (character) properties. `None` means "inherit".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunProps {
    pub style: Option<String>,
    pub font_ascii: Option<FontName>,
    pub font_east_asia: Option<FontName>,
    pub size_pt: Option<f32>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    /// `Some(None)` is `w:color w:val="auto"`.
    pub color: Option<Option<u32>>,
    pub highlight: Option<u32>,
    pub vanish: Option<bool>,
    pub caps: Option<bool>,
    pub vert_align: Option<VertAlign>,
}

impl RunProps {
    /// Overlays `over` onto `self`: every property set in `over` wins.
    pub fn apply(&mut self, over: &RunProps) {
        macro_rules! take {
            ($($f:ident),*) => { $( if over.$f.is_some() { self.$f = over.$f.clone(); } )* };
        }
        take!(
            style,
            font_ascii,
            font_east_asia,
            size_pt,
            bold,
            italic,
            underline,
            strike,
            color,
            highlight,
            vanish,
            caps,
            vert_align
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineSpacing {
    /// Multiple of single line height (`w:line/240`).
    Auto(f32),
    Exact(f32),
    AtLeast(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabKind {
    Left,
    Center,
    Right,
    Decimal,
    Bar,
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabStop {
    pub pos_pt: f32,
    pub kind: TabKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NumRef {
    pub num_id: u32,
    pub level: u8,
}

/// Paragraph properties, in points. `None` means "inherit".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParaProps {
    pub style: Option<String>,
    pub align: Option<Align>,
    pub space_before: Option<f32>,
    pub space_after: Option<f32>,
    pub before_auto: Option<bool>,
    pub after_auto: Option<bool>,
    pub line: Option<LineSpacing>,
    pub ind_left: Option<f32>,
    pub ind_right: Option<f32>,
    /// Positive: first-line indent. Negative: hanging indent.
    pub ind_first: Option<f32>,
    pub page_break_before: Option<bool>,
    pub keep_next: Option<bool>,
    pub widow_control: Option<bool>,
    pub contextual_spacing: Option<bool>,
    /// `Some(None)` explicitly removes numbering (`w:numId w:val="0"`).
    pub numbering: Option<Option<NumRef>>,
    /// Tab stops accumulate down the style chain; `Clear` entries remove inherited stops.
    pub tabs: Vec<TabStop>,
}

impl ParaProps {
    pub fn apply(&mut self, over: &ParaProps) {
        macro_rules! take {
            ($($f:ident),*) => { $( if over.$f.is_some() { self.$f = over.$f.clone(); } )* };
        }
        take!(
            style,
            align,
            space_before,
            space_after,
            before_auto,
            after_auto,
            line,
            ind_left,
            ind_right,
            ind_first,
            page_break_before,
            keep_next,
            widow_control,
            contextual_spacing,
            numbering
        );
        for t in &over.tabs {
            self.tabs.retain(|s| (s.pos_pt - t.pos_pt).abs() > 0.5);
            if t.kind != TabKind::Clear {
                self.tabs.push(*t);
            }
        }
        self.tabs.sort_by(|a, b| a.pos_pt.total_cmp(&b.pos_pt));
    }
}

// ---------------------------------------------------------------- styles, numbering, theme

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleKind {
    Paragraph,
    Character,
    Table,
    Numbering,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableStyleProps {
    /// The style draws inside and outside borders (e.g. "Table Grid").
    pub borders: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct Style {
    pub id: String,
    pub name: String,
    pub kind: StyleKind,
    pub based_on: Option<String>,
    pub ppr: ParaProps,
    pub rpr: RunProps,
    pub table: TableStyleProps,
}

#[derive(Debug, Clone, Default)]
pub struct StyleSheet {
    pub styles: HashMap<String, Style>,
    pub doc_rpr: RunProps,
    pub doc_ppr: ParaProps,
    pub default_paragraph: Option<String>,
    pub default_table: Option<String>,
}

impl StyleSheet {
    /// The `basedOn` chain of `id`, root first. Cycles are cut.
    pub fn chain(&self, id: &str) -> Vec<&Style> {
        let mut out: Vec<&Style> = Vec::new();
        let mut cur = self.styles.get(id);
        while let Some(s) = cur {
            if out.iter().any(|o| o.id == s.id) || out.len() > 32 {
                break;
            }
            out.push(s);
            cur = s.based_on.as_deref().and_then(|b| self.styles.get(b));
        }
        out.reverse();
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumFormat {
    Decimal,
    DecimalZero,
    LowerLetter,
    UpperLetter,
    LowerRoman,
    UpperRoman,
    Bullet,
    Ordinal,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumSuffix {
    Tab,
    Space,
    Nothing,
}

#[derive(Debug, Clone)]
pub struct NumLevel {
    pub start: u32,
    pub format: NumFormat,
    /// e.g. `"%1."`, `"%1.%2"`, or a bullet character.
    pub text: String,
    pub suffix: NumSuffix,
    pub ppr: ParaProps,
    pub rpr: RunProps,
}

#[derive(Debug, Clone, Default)]
pub struct NumInstance {
    pub abstract_id: u32,
    pub start_overrides: HashMap<u8, u32>,
}

#[derive(Debug, Clone, Default)]
pub struct Numbering {
    pub abstracts: HashMap<u32, Vec<NumLevel>>,
    pub instances: HashMap<u32, NumInstance>,
}

impl Numbering {
    pub fn level(&self, num: NumRef) -> Option<&NumLevel> {
        let inst = self.instances.get(&num.num_id)?;
        self.abstracts
            .get(&inst.abstract_id)?
            .get(num.level as usize)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ThemeFonts {
    pub major_latin: Option<String>,
    pub minor_latin: Option<String>,
    pub major_east_asia: Option<String>,
    pub minor_east_asia: Option<String>,
}

impl ThemeFonts {
    pub fn resolve(&self, t: ThemeFont) -> Option<&str> {
        match t {
            ThemeFont::MajorLatin | ThemeFont::MajorBidi => self.major_latin.as_deref(),
            ThemeFont::MinorLatin | ThemeFont::MinorBidi => self.minor_latin.as_deref(),
            ThemeFont::MajorEastAsia => self
                .major_east_asia
                .as_deref()
                .or(self.major_latin.as_deref()),
            ThemeFont::MinorEastAsia => self
                .minor_east_asia
                .as_deref()
                .or(self.minor_latin.as_deref()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionStart {
    NextPage,
    Continuous,
    EvenPage,
    OddPage,
    NextColumn,
}

/// A section's header and footer parts (relationship ids), as `[default, first, even]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeaderFooterRefs {
    pub headers: [Option<String>; 3],
    pub footers: [Option<String>; 3],
}

/// Page geometry of a section, in points.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionProps {
    pub page_width: f32,
    pub page_height: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
    pub margin_left: f32,
    pub margin_right: f32,
    /// Distance from the page edge to the header's top / the footer's bottom.
    pub header_margin: f32,
    pub footer_margin: f32,
    pub start: SectionStart,
    /// The first page of the section has its own header and footer (`w:titlePg`).
    pub title_page: bool,
    /// Header/footer references; missing kinds are inherited from the previous section.
    pub hf: Arc<HeaderFooterRefs>,
}

impl Default for SectionProps {
    /// A4, 1-inch margins.
    fn default() -> Self {
        SectionProps {
            page_width: 595.3,
            page_height: 841.9,
            margin_top: 72.0,
            margin_bottom: 72.0,
            margin_left: 72.0,
            margin_right: 72.0,
            header_margin: 36.0,
            footer_margin: 36.0,
            start: SectionStart::NextPage,
            title_page: false,
            hf: Arc::default(),
        }
    }
}

impl SectionProps {
    pub fn content_width(&self) -> f32 {
        (self.page_width - self.margin_left - self.margin_right).max(36.0)
    }
    pub fn content_height(&self) -> f32 {
        (self.page_height - self.margin_top - self.margin_bottom).max(36.0)
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub default_tab_pt: f32,
    /// Odd and even pages have different headers and footers (`w:evenAndOddHeaders`).
    pub even_and_odd_headers: bool,
    /// Track changes is on (`w:trackRevisions`).
    pub track_revisions: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            default_tab_pt: 36.0,
            even_and_odd_headers: false,
            track_revisions: false,
        }
    }
}

// ---------------------------------------------------------------- content

#[derive(Debug, Clone, PartialEq)]
pub enum ObjectKind {
    /// An inline picture (`wp:inline` + `a:blip r:embed`).
    Image {
        rel_id: String,
        width_pt: f32,
        height_pt: f32,
    },
    /// A visible object we can't render yet (chart, equation, …); drawn as a box.
    Placeholder { width_pt: f32, height_pt: f32 },
    /// A footnote or endnote reference mark (`w:footnoteReference`, `w:endnoteReference`), drawn
    /// as its number. `id` is -1 for the mark inside the note itself (`w:footnoteRef`).
    NoteRef {
        id: i64,
        endnote: bool,
        props: Arc<RunProps>,
    },
    /// The result of a PAGE (or, with `total`, NUMPAGES) field: drawn as the page number where
    /// it's known (headers and footers), else as the result Word saved.
    PageField {
        total: bool,
        cached: String,
        props: Arc<RunProps>,
    },
    /// Tracked deleted text (`w:del/w:r/w:delText`), drawn struck through when markup is shown.
    Deleted {
        text: String,
        props: Arc<RunProps>,
        rpr_raw: Option<Raw>,
    },
    /// Zero-width, not displayed: field codes, floating drawings, etc.
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerKind {
    /// Start tag of a container around runs (hyperlink, ins, sdt, …).
    Open,
    /// End tag of a container.
    Close,
    /// A self-contained zero-width element (bookmark, proofErr, …).
    Empty,
}

#[derive(Debug, Clone)]
pub enum Child {
    Run {
        /// UTF-8 bytes of the paragraph text covered by this run.
        len: u32,
        props: Arc<RunProps>,
        /// The run's `<w:rPr>…</w:rPr>`, written back verbatim.
        rpr_raw: Option<Raw>,
    },
    /// A whole `<w:r>` (or other element) we keep verbatim. Takes [`OBJECT_LEN`] bytes of text
    /// (one U+FFFC) when visible, zero bytes when [`ObjectKind::Hidden`].
    Object {
        raw: Raw,
        kind: ObjectKind,
    },
    Marker {
        raw: Raw,
        kind: MarkerKind,
    },
}

impl Child {
    pub fn text_len(&self) -> u32 {
        match self {
            Child::Run { len, .. } => *len,
            Child::Object {
                kind: ObjectKind::Hidden,
                ..
            } => 0,
            Child::Object { .. } => OBJECT_LEN,
            Child::Marker { .. } => 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Paragraph {
    pub text: String,
    pub children: Vec<Child>,
    /// `<w:p …>` start tag (self-closing tags are normalised to an open tag).
    pub open_tag: Raw,
    /// `<w:pPr>…</w:pPr>`, written back verbatim.
    pub ppr_raw: Option<Raw>,
    /// Direct paragraph properties parsed from `ppr_raw`.
    pub props: ParaProps,
    /// Paragraph mark run properties (`w:pPr/w:rPr`), used for empty paragraphs.
    pub mark_props: Arc<RunProps>,
    pub mark_rpr_raw: Option<Raw>,
    /// Set when this paragraph's mark ends a section (`w:pPr/w:sectPr`).
    pub section: Option<SectionProps>,
    /// The original `<w:p>…</w:p>` bytes; cleared once the paragraph is edited.
    pub source: Option<Raw>,
}

impl Paragraph {
    /// A new empty paragraph with the given properties XML (no source).
    pub fn empty(open_tag: Raw) -> Self {
        Paragraph {
            text: String::new(),
            children: Vec::new(),
            open_tag,
            ppr_raw: None,
            props: ParaProps::default(),
            mark_props: Arc::new(RunProps::default()),
            mark_rpr_raw: None,
            section: None,
            source: None,
        }
    }

    pub fn is_modified(&self) -> bool {
        self.source.is_none()
    }

    /// Iterates runs with their byte ranges in `text`.
    pub fn runs(&self) -> impl Iterator<Item = (std::ops::Range<usize>, &Arc<RunProps>)> + '_ {
        let mut at = 0usize;
        self.children.iter().filter_map(move |c| {
            let start = at;
            at += c.text_len() as usize;
            match c {
                Child::Run { props, .. } => Some((start..at, props)),
                _ => None,
            }
        })
    }

    /// Visible objects with the byte offset of their U+FFFC.
    pub fn objects(&self) -> impl Iterator<Item = (usize, &ObjectKind)> + '_ {
        let mut at = 0usize;
        self.children.iter().filter_map(move |c| {
            let start = at;
            at += c.text_len() as usize;
            match c {
                Child::Object { kind, .. } if !matches!(kind, ObjectKind::Hidden) => {
                    Some((start, kind))
                }
                _ => None,
            }
        })
    }

    /// Checks that child lengths cover the text exactly and objects sit on U+FFFC.
    pub fn check_invariants(&self) -> bool {
        let mut at = 0usize;
        for c in &self.children {
            if let Child::Object { kind, .. } = c
                && !matches!(kind, ObjectKind::Hidden)
                && self.text.get(at..at + OBJECT_LEN as usize) != Some("\u{fffc}")
            {
                return false;
            }
            at += c.text_len() as usize;
        }
        at == self.text.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VMerge {
    #[default]
    None,
    Restart,
    Continue,
}

#[derive(Debug, Clone, Default)]
pub struct Cell {
    /// `<w:tc …>` start tag.
    pub open_tag: Raw,
    /// `<w:tcPr>…</w:tcPr>`, written back verbatim.
    pub tcpr_raw: Option<Raw>,
    pub span: u32,
    pub vmerge: VMerge,
    pub width_pt: Option<f32>,
    pub shading: Option<u32>,
    /// Cell content; the last block is always a paragraph in valid documents.
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Default)]
pub struct Row {
    /// `<w:tr …>` start tag.
    pub open_tag: Raw,
    /// Children before the first cell (`w:tblPrEx`, `w:trPr`), verbatim.
    pub pre: Vec<Raw>,
    pub cells: Vec<Cell>,
    /// Row height and whether it's exact (otherwise "at least").
    pub height: Option<(f32, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TableWidth {
    Points(f32),
    /// Fraction of the available width (0..=1).
    Percent(f32),
    Auto,
}

#[derive(Debug, Clone, Default)]
pub struct TableProps {
    pub style: Option<String>,
    pub width: Option<TableWidth>,
    pub align: Option<Align>,
    pub indent_pt: f32,
    /// `w:tblBorders` present with visible borders.
    pub borders: Option<bool>,
    pub cell_margin_left: Option<f32>,
    pub cell_margin_right: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct Table {
    /// The original `<w:tbl>…</w:tbl>`; cleared once the table or a cell is edited.
    pub source: Option<Raw>,
    /// `<w:tbl …>` start tag.
    pub open_tag: Raw,
    pub tblpr_raw: Option<Raw>,
    /// `<w:tblGrid>`, verbatim until columns change (then regenerated from `grid`).
    pub grid_raw: Option<Raw>,
    pub props: TableProps,
    /// Grid column widths in points.
    pub grid: Vec<f32>,
    pub rows: Vec<Row>,
    /// The table has only the structure we can regenerate (tblPr, tblGrid, rows of cells);
    /// tables with other children (row-level content controls, …) stay read-only.
    pub editable: bool,
}

impl Table {
    pub fn is_modified(&self) -> bool {
        self.source.is_none()
    }
}

#[derive(Debug, Clone)]
pub enum Block {
    Para(Paragraph),
    Table(Table),
    /// A read-only container (block content control, customXml, …) whose inner blocks are
    /// displayed.
    Group {
        source: Raw,
        blocks: Vec<Block>,
    },
    /// Kept verbatim, not displayed.
    Raw(Raw),
}

/// A whole document plus what's needed to write it back.
#[derive(Debug, Clone, Default)]
pub struct Document {
    pub body: Vec<Block>,
    pub styles: StyleSheet,
    pub numbering: Numbering,
    pub theme: ThemeFonts,
    pub settings: Settings,
    /// Section properties of the last section (`w:body/w:sectPr`).
    pub final_section: SectionProps,
    /// Bytes of `document.xml` before the first body block (through `<w:body>` or `<w:body/>`).
    pub xml_prefix: Vec<u8>,
    /// Bytes from the final `w:sectPr` (or `</w:body>`, or after `<w:body/>`) to the end.
    pub xml_suffix: Vec<u8>,
    /// The prefix bound to the WordprocessingML namespace (almost always `w`).
    pub w_prefix: String,
    /// Set when the root element doesn't declare `w_prefix`: where the declaration goes, counted
    /// from the end of `xml_prefix`, and its namespace. Written only once something is edited.
    pub declare_w: Option<(usize, String)>,
    /// Image relationship id -> part name, from `document.xml.rels`.
    pub image_parts: HashMap<String, String>,
    /// External hyperlink relationship id -> target URL.
    pub hyperlinks: HashMap<String, String>,
    /// Header and footer content by relationship id.
    pub headers_footers: HashMap<String, Vec<Block>>,
    /// Footnote and endnote content by note id.
    pub footnotes: HashMap<i64, Vec<Block>>,
    pub endnotes: HashMap<i64, Vec<Block>>,
    /// Comments (from `comments.xml` plus any added while editing).
    pub comments: Vec<Comment>,
}

/// A review comment. Its place in the text is marked in the body by `w:commentRangeStart`,
/// `w:commentRangeEnd` and a `w:commentReference` run with the same id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Comment {
    pub id: i64,
    pub author: String,
    pub initials: String,
    /// ISO 8601, as stored (`2026-10-13T23:24:00Z`).
    pub date: String,
    /// Plain text, paragraphs separated by `\n`.
    pub text: String,
}

impl Document {
    /// Serialises `document.xml`: untouched blocks are written verbatim.
    pub fn to_document_xml(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            self.xml_prefix.len() + self.xml_suffix.len() + self.body.len() * 256,
        );
        match &self.declare_w {
            Some((from_end, ns)) if self.is_modified() => {
                let (a, b) = self.xml_prefix.split_at(self.xml_prefix.len() - from_end);
                out.extend_from_slice(a);
                out.extend_from_slice(format!(" xmlns:{}=\"{ns}\"", self.w_prefix).as_bytes());
                out.extend_from_slice(b);
            }
            _ => out.extend_from_slice(&self.xml_prefix),
        }
        // `<w:body/>` becomes a start tag, and gets an end tag.
        let mut end = Vec::new();
        if !self.body.is_empty() && out.ends_with(b"/>") {
            out.truncate(out.len() - 2);
            let name = out.iter().rposition(|b| *b == b'<').map_or(0, |i| i + 1);
            let name = out[name..].split(u8::is_ascii_whitespace).next();
            end = [b"</", name.unwrap_or_default(), b">"].concat();
            out.push(b'>');
        }
        for b in &self.body {
            xml::write_block(b, &self.w_prefix, &mut out);
        }
        out.extend_from_slice(&end);
        out.extend_from_slice(&self.xml_suffix);
        out
    }

    pub fn is_modified(&self) -> bool {
        self.body.iter().any(|b| {
            matches!(b, Block::Para(p) if p.is_modified())
                || matches!(b, Block::Table(t) if t.is_modified())
        })
    }

    /// Total character count of body text (for the status bar).
    pub fn word_count(&self) -> usize {
        fn count(blocks: &[Block]) -> usize {
            blocks
                .iter()
                .map(|b| match b {
                    Block::Para(p) => p
                        .text
                        .split_whitespace()
                        .filter(|w| w.chars().any(char::is_alphanumeric))
                        .count(),
                    Block::Table(t) => t
                        .rows
                        .iter()
                        .flat_map(|r| &r.cells)
                        .map(|c| count(&c.blocks))
                        .sum(),
                    Block::Group { blocks, .. } => count(blocks),
                    Block::Raw(_) => 0,
                })
                .sum()
        }
        count(&self.body)
    }
}
