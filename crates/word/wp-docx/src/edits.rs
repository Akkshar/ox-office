//! Package-level additions made while editing: built-in styles, list definitions, pictures and
//! hyperlink targets.
//!
//! Additions are kept separately and applied on top of the original parts at save time (new
//! parts, relationship and content-type entries, style and numbering fragments), so saving twice
//! gives the same result and nothing else in the package changes.

use wp_model::{NumRef, ObjectKind, escape_attr};

use crate::{DocxFile, parts};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub(crate) const REL_BASE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const CT_NUMBERING: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
const CT_STYLES: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml";
pub(crate) const CT_COMMENTS: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";

#[derive(Debug, Default, Clone)]
pub struct PackageEdits {
    pub(crate) new_parts: Vec<(String, Vec<u8>)>,
    /// (id, type, target relative to the main part's folder)
    pub(crate) new_rels: Vec<(String, String, String)>,
    pub(crate) content_defaults: Vec<(String, String)>,
    pub(crate) content_overrides: Vec<(String, String)>,
    pub(crate) styles: Vec<String>,
    pub(crate) abstract_nums: Vec<String>,
    pub(crate) nums: Vec<String>,
    /// Existing styles/numbering parts (from the main part's relationships).
    pub(crate) styles_part: Option<String>,
    pub(crate) numbering_part: Option<String>,
    /// Existing comments part, and Word's companion parts (commentsExtended, …).
    pub(crate) comments_part: Option<String>,
    /// The settings part, and the track-changes setting to write into it.
    pub(crate) settings_part: Option<String>,
    pub(crate) track_revisions: Option<bool>,
    pub(crate) comment_side_parts: Vec<String>,
    pub(crate) added_comments: Vec<i64>,
    pub(crate) removed_comments: Vec<i64>,
    bullet_list: Option<u32>,
    number_list: Option<u32>,
    counter: u32,
}

/// Built-in paragraph styles we can add to documents that don't define them yet.
fn builtin_style(id: &str) -> Option<String> {
    let heading = |id: &str, name: &str, size: u32, before: u32, level: u32| {
        format!(
            "<w:style w:type=\"paragraph\" w:styleId=\"{id}\"><w:name w:val=\"{name}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:uiPriority w:val=\"9\"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before=\"{before}\" w:after=\"80\"/><w:outlineLvl w:val=\"{level}\"/></w:pPr><w:rPr><w:rFonts w:asciiTheme=\"majorHAnsi\" w:hAnsiTheme=\"majorHAnsi\" w:eastAsiaTheme=\"majorEastAsia\" w:cstheme=\"majorBidi\"/><w:color w:val=\"2F5496\"/><w:sz w:val=\"{size}\"/><w:szCs w:val=\"{size}\"/></w:rPr></w:style>"
        )
    };
    Some(match id {
        "Heading1" => heading("Heading1", "heading 1", 32, 360, 0),
        "Heading2" => heading("Heading2", "heading 2", 26, 160, 1),
        "Heading3" => heading("Heading3", "heading 3", 24, 160, 2),
        "Title" => "<w:style w:type=\"paragraph\" w:styleId=\"Title\"><w:name w:val=\"Title\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:uiPriority w:val=\"10\"/><w:qFormat/><w:pPr><w:spacing w:after=\"80\" w:line=\"240\" w:lineRule=\"auto\"/><w:contextualSpacing/></w:pPr><w:rPr><w:rFonts w:asciiTheme=\"majorHAnsi\" w:hAnsiTheme=\"majorHAnsi\" w:eastAsiaTheme=\"majorEastAsia\" w:cstheme=\"majorBidi\"/><w:spacing w:val=\"-10\"/><w:kern w:val=\"28\"/><w:sz w:val=\"56\"/><w:szCs w:val=\"56\"/></w:rPr></w:style>".to_owned(),
        "Subtitle" => "<w:style w:type=\"paragraph\" w:styleId=\"Subtitle\"><w:name w:val=\"Subtitle\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:uiPriority w:val=\"11\"/><w:qFormat/><w:rPr><w:color w:val=\"595959\"/><w:spacing w:val=\"15\"/><w:sz w:val=\"28\"/><w:szCs w:val=\"28\"/></w:rPr></w:style>".to_owned(),
        "Quote" => "<w:style w:type=\"paragraph\" w:styleId=\"Quote\"><w:name w:val=\"Quote\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:uiPriority w:val=\"29\"/><w:qFormat/><w:pPr><w:spacing w:before=\"160\"/><w:jc w:val=\"center\"/></w:pPr><w:rPr><w:i/><w:iCs/><w:color w:val=\"404040\"/></w:rPr></w:style>".to_owned(),
        "ListParagraph" => "<w:style w:type=\"paragraph\" w:styleId=\"ListParagraph\"><w:name w:val=\"List Paragraph\"/><w:basedOn w:val=\"Normal\"/><w:uiPriority w:val=\"34\"/><w:qFormat/><w:pPr><w:ind w:left=\"720\"/><w:contextualSpacing/></w:pPr></w:style>".to_owned(),
        "TableGrid" => "<w:style w:type=\"table\" w:styleId=\"TableGrid\"><w:name w:val=\"Table Grid\"/><w:basedOn w:val=\"TableNormal\"/><w:uiPriority w:val=\"39\"/><w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:tblPr><w:tblBorders><w:top w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/><w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"auto\"/></w:tblBorders><w:tblCellMar><w:left w:w=\"108\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr></w:style>".to_owned(),
        "Hyperlink" => "<w:style w:type=\"character\" w:styleId=\"Hyperlink\"><w:name w:val=\"Hyperlink\"/><w:basedOn w:val=\"DefaultParagraphFont\"/><w:uiPriority w:val=\"99\"/><w:unhideWhenUsed/><w:rPr><w:color w:val=\"0563C1\" w:themeColor=\"hyperlink\"/><w:u w:val=\"single\"/></w:rPr></w:style>".to_owned(),
        "CommentReference" => "<w:style w:type=\"character\" w:styleId=\"CommentReference\"><w:name w:val=\"annotation reference\"/><w:basedOn w:val=\"DefaultParagraphFont\"/><w:uiPriority w:val=\"99\"/><w:semiHidden/><w:unhideWhenUsed/><w:rPr><w:sz w:val=\"16\"/><w:szCs w:val=\"16\"/></w:rPr></w:style>".to_owned(),
        "CommentText" => "<w:style w:type=\"paragraph\" w:styleId=\"CommentText\"><w:name w:val=\"annotation text\"/><w:basedOn w:val=\"Normal\"/><w:uiPriority w:val=\"99\"/><w:unhideWhenUsed/><w:pPr><w:spacing w:line=\"240\" w:lineRule=\"auto\"/></w:pPr><w:rPr><w:sz w:val=\"20\"/><w:szCs w:val=\"20\"/></w:rPr></w:style>".to_owned(),
        _ => return None,
    })
}

/// Styles offered in the UI: (style id, display name).
pub const BUILTIN_STYLES: &[(&str, &str)] = &[
    ("Normal", "Normal"),
    ("Title", "Title"),
    ("Subtitle", "Subtitle"),
    ("Heading1", "Heading 1"),
    ("Heading2", "Heading 2"),
    ("Heading3", "Heading 3"),
    ("Quote", "Quote"),
];

fn list_xml(abstract_id: u32, bullet: bool) -> String {
    let mut s = format!(
        "<w:abstractNum w:abstractNumId=\"{abstract_id}\"><w:multiLevelType w:val=\"hybridMultilevel\"/>"
    );
    const BULLETS: [&str; 3] = ["\u{2022}", "\u{25e6}", "\u{25aa}"];
    const FORMATS: [&str; 3] = ["decimal", "lowerLetter", "lowerRoman"];
    for lvl in 0..9u32 {
        let (fmt, text) = if bullet {
            ("bullet", BULLETS[lvl as usize % 3].to_owned())
        } else {
            (FORMATS[lvl as usize % 3], format!("%{}.", lvl + 1))
        };
        let left = 720 * (lvl + 1);
        s.push_str(&format!(
            "<w:lvl w:ilvl=\"{lvl}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{fmt}\"/><w:lvlText w:val=\"{text}\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{left}\" w:hanging=\"360\"/></w:pPr></w:lvl>"
        ));
    }
    s.push_str("</w:abstractNum>");
    s
}

pub(crate) fn wrap(root: &str, inner: &str) -> String {
    format!("<w:{root} xmlns:w=\"{W_NS}\">{inner}</w:{root}>")
}

fn mime_for(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        _ => return None,
    })
}

/// Directory of a part name, for relative relationship targets: `/word/document.xml` -> `/word/`.
pub(crate) fn dir_of(part: &str) -> &str {
    part.rfind('/').map_or("/", |i| &part[..=i])
}

impl DocxFile {
    /// An id that no relationship of the document has yet, also none that an earlier session added.
    fn next_id(&mut self, prefix: &str) -> String {
        let taken = self
            .package
            .relationships(&self.main_part)
            .unwrap_or_default();
        loop {
            self.edits.counter += 1;
            let id = format!("{prefix}{}", self.edits.counter);
            if !taken.iter().any(|r| r.id == id) {
                return id;
            }
        }
    }

    /// Makes sure paragraph style `id` exists, adding a built-in definition if needed.
    /// Returns false if the style is unknown and can't be added.
    pub fn ensure_style(&mut self, id: &str) -> bool {
        if self.doc.styles.styles.contains_key(id) {
            return true;
        }
        let Some(xml) = builtin_style(id) else {
            return false;
        };
        if let Ok(parsed) = parts::parse_styles(wrap("styles", &xml).as_bytes()) {
            self.doc.styles.styles.extend(parsed.styles);
        }
        if self.edits.styles_part.is_none()
            && !self
                .edits
                .new_parts
                .iter()
                .any(|(p, _)| p.ends_with("/styles.xml"))
        {
            // No styles part at all: create one (rare; documents from minimal generators).
            let part = format!("{}styles.xml", dir_of(&self.main_part));
            self.edits
                .content_overrides
                .push((part.clone(), CT_STYLES.into()));
            let id = self.next_id("rIdOxStyles");
            self.edits
                .new_rels
                .push((id, format!("{REL_BASE}/styles"), "styles.xml".into()));
            self.edits.styles_part = Some(part);
        }
        self.edits.styles.push(xml);
        true
    }

    /// A list (numbering instance) for bullets or numbers, created on first use.
    pub fn ensure_list(&mut self, bullet: bool) -> NumRef {
        let cached = if bullet {
            self.edits.bullet_list
        } else {
            self.edits.number_list
        };
        if let Some(num_id) = cached {
            return NumRef { num_id, level: 0 };
        }
        let n = &self.doc.numbering;
        let abstract_id = (9000..).find(|i| !n.abstracts.contains_key(i)).unwrap_or(0);
        let num_id = (9000..).find(|i| !n.instances.contains_key(i)).unwrap_or(0);
        let abs = list_xml(abstract_id, bullet);
        let num = format!(
            "<w:num w:numId=\"{num_id}\"><w:abstractNumId w:val=\"{abstract_id}\"/></w:num>"
        );
        if let Ok(parsed) =
            parts::parse_numbering(wrap("numbering", &format!("{abs}{num}")).as_bytes())
        {
            self.doc.numbering.abstracts.extend(parsed.abstracts);
            self.doc.numbering.instances.extend(parsed.instances);
        }
        if self.edits.numbering_part.is_none() {
            let part = format!("{}numbering.xml", dir_of(&self.main_part));
            self.edits
                .content_overrides
                .push((part.clone(), CT_NUMBERING.into()));
            let id = self.next_id("rIdOxNumbering");
            self.edits
                .new_rels
                .push((id, format!("{REL_BASE}/numbering"), "numbering.xml".into()));
            self.edits.numbering_part = Some(part);
        }
        self.edits.abstract_nums.push(abs);
        self.edits.nums.push(num);
        if bullet {
            self.edits.bullet_list = Some(num_id);
        } else {
            self.edits.number_list = Some(num_id);
        }
        NumRef { num_id, level: 0 }
    }

    /// Adds a picture to the package and returns the run XML and object kind to insert.
    /// `max_width_pt` limits the displayed width (the page's text width).
    pub fn add_picture(
        &mut self,
        bytes: Vec<u8>,
        ext: &str,
        max_width_pt: f32,
    ) -> Result<(Vec<u8>, ObjectKind), String> {
        let ext = ext.to_ascii_lowercase();
        let mime = mime_for(&ext).ok_or_else(|| format!("unsupported picture type .{ext}"))?;
        let (w_px, h_px) = image_size(&bytes).ok_or("couldn't read the picture's size")?;
        // 96 dpi, scaled down to fit the text width.
        let (mut w_pt, mut h_pt) = (w_px as f32 * 0.75, h_px as f32 * 0.75);
        if w_pt > max_width_pt && max_width_pt > 0.0 {
            h_pt *= max_width_pt / w_pt;
            w_pt = max_width_pt;
        }
        let dir = dir_of(&self.main_part);
        let taken =
            |p: &str| self.package.has_part(p) || self.edits.new_parts.iter().any(|(n, _)| n == p);
        let name = (1..)
            .map(|n| format!("oximage{n}.{ext}"))
            .find(|name| !taken(&format!("{dir}media/{name}")))
            .ok_or("too many pictures")?;
        let part = format!("{dir}media/{name}");
        if self.package.content_types().of(&part).is_none()
            && !self.edits.content_defaults.iter().any(|(e, _)| *e == ext)
        {
            self.edits.content_defaults.push((ext.clone(), mime.into()));
        }
        let rel_id = self.next_id("rIdOxImg");
        self.edits.new_rels.push((
            rel_id.clone(),
            format!("{REL_BASE}/image"),
            format!("media/{name}"),
        ));
        self.edits.new_parts.push((part.clone(), bytes));
        self.doc.image_parts.insert(rel_id.clone(), part);

        let (cx, cy) = (
            (w_pt * 12700.0).round() as i64,
            (h_pt * 12700.0).round() as i64,
        );
        let doc_pr = 1_000_000 + self.edits.counter;
        let w = &self.doc.w_prefix;
        let xml = format!(
            "<{w}:r><{w}:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\" xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\"><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/><wp:docPr id=\"{doc_pr}\" name=\"Picture {doc_pr}\"/><wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" noChangeAspect=\"1\"/></wp:cNvGraphicFramePr><a:graphic xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:pic xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:nvPicPr><pic:cNvPr id=\"{doc_pr}\" name=\"{name}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"{rel_id}\" xmlns:r=\"{REL_BASE}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></{w}:drawing></{w}:r>"
        );
        Ok((
            xml.into_bytes(),
            ObjectKind::Image {
                rel_id,
                width_pt: w_pt,
                height_pt: h_pt,
            },
        ))
    }

    /// Adds an external hyperlink relationship and returns its id (reusing one with the same
    /// target).
    pub fn add_hyperlink(&mut self, url: &str) -> String {
        if let Some((id, _)) = self.doc.hyperlinks.iter().find(|(_, t)| *t == url) {
            return id.clone();
        }
        let id = self.next_id("rIdOxLink");
        self.edits
            .new_rels
            .push((id.clone(), format!("{REL_BASE}/hyperlink"), url.to_owned()));
        self.doc.hyperlinks.insert(id.clone(), url.to_owned());
        id
    }

    /// Turns the document's track-changes setting (`w:trackRevisions`) on or off.
    pub fn set_track_revisions(&mut self, on: bool) {
        self.edits.track_revisions = Some(on);
    }

    /// `settings.xml` with `w:trackRevisions` set as requested, if that changes it.
    fn settings_part(&mut self, e: &PackageEdits) -> Option<(String, Vec<u8>)> {
        let on = e.track_revisions?;
        let part = e.settings_part.clone()?;
        let mut xml = String::from_utf8_lossy(&self.package.read_part(&part).ok()?).into_owned();
        let has = find_tag(&xml, "trackRevisions").is_some();
        if on == has {
            return None;
        }
        if on {
            // CT_Settings order: trackRevisions comes before these.
            const AFTER: &[&str] = &[
                "doNotTrackMoves",
                "doNotTrackFormatting",
                "documentProtection",
                "autoFormatOverride",
                "styleLockTheme",
                "styleLockQFSet",
                "defaultTabStop",
                "autoHyphenation",
                "consecutiveHyphenLimit",
                "hyphenationZone",
                "doNotHyphenateCaps",
                "showEnvelope",
                "summaryLength",
                "clickAndTypeStyle",
                "defaultTableStyle",
                "evenAndOddHeaders",
                "characterSpacingControl",
                "compat",
                "docVars",
                "rsids",
                "mathPr",
                "themeFontLang",
                "clrSchemeMapping",
                "shapeDefaults",
                "decimalSymbol",
                "listSeparator",
            ];
            let prefix = xml
                .find(":settings")
                .and_then(|i| xml[..i].rfind('<').map(|lt| xml[lt + 1..i].to_owned()))
                .unwrap_or_else(|| "w".to_owned());
            let el = format!("<{prefix}:trackRevisions/>");
            match AFTER.iter().filter_map(|n| find_tag(&xml, n)).min() {
                Some(at) => xml.insert_str(at, &el),
                None => insert_before_last(&mut xml, ":settings>", &el),
            }
        } else {
            crate::comments::remove_elements(&mut xml, "trackRevisions", |_| true);
        }
        Some((part, xml.into_bytes()))
    }

    /// Bytes of a part added while editing (e.g. a newly inserted picture).
    pub(crate) fn added_part(&self, part: &str) -> Option<&[u8]> {
        self.edits
            .new_parts
            .iter()
            .find(|(p, _)| p.eq_ignore_ascii_case(part))
            .map(|(_, b)| b.as_slice())
    }

    /// All part replacements for saving: the main document plus every package addition.
    pub(crate) fn save_parts(&mut self) -> crate::Result<Vec<(String, Vec<u8>)>> {
        let mut out = vec![(self.main_part.clone(), self.doc.to_document_xml())];
        let mut e = self.edits.clone();
        self.comment_parts(&mut e, &mut out)?;
        if let Some(settings) = self.settings_part(&e) {
            out.push(settings);
        }
        for (p, b) in &e.new_parts {
            out.push((p.clone(), b.clone()));
        }
        if !e.new_rels.is_empty() {
            let rels_part = format!(
                "{}_rels/{}.rels",
                dir_of(&self.main_part),
                self.main_part.rsplit('/').next().unwrap_or("")
            );
            let mut xml = String::from_utf8_lossy(&self.package.read_part(&rels_part).unwrap_or_else(|_| {
                b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"></Relationships>".to_vec()
            }))
            .into_owned();
            let entries: String = e
                .new_rels
                .iter()
                .map(|(id, ty, t)| {
                    let mode = if ty.ends_with("/hyperlink") {
                        " TargetMode=\"External\""
                    } else {
                        ""
                    };
                    format!(
                        "<Relationship Id=\"{id}\" Type=\"{ty}\" Target=\"{}\"{mode}/>",
                        escape_attr(t)
                    )
                })
                .collect();
            insert_before_last(&mut xml, "</Relationships>", &entries);
            out.push((rels_part, xml.into_bytes()));
        }
        if !e.content_defaults.is_empty() || !e.content_overrides.is_empty() {
            let mut xml = String::from_utf8_lossy(&self.package.read_part("/[Content_Types].xml")?)
                .into_owned();
            let mut entries = String::new();
            for (ext, ct) in &e.content_defaults {
                entries.push_str(&format!(
                    "<Default Extension=\"{ext}\" ContentType=\"{ct}\"/>"
                ));
            }
            for (part, ct) in &e.content_overrides {
                entries.push_str(&format!(
                    "<Override PartName=\"{part}\" ContentType=\"{ct}\"/>"
                ));
            }
            insert_before_last(&mut xml, "</Types>", &entries);
            out.push(("/[Content_Types].xml".into(), xml.into_bytes()));
        }
        if !e.styles.is_empty()
            && let Some(part) = &e.styles_part
        {
            let frag: String = e.styles.concat();
            let xml = match self.package.read_part(part) {
                Ok(b) => {
                    let mut s = String::from_utf8_lossy(&b).into_owned();
                    insert_before_last(&mut s, ":styles>", &frag);
                    s
                }
                Err(_) => format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n{}",
                    wrap("styles", &frag)
                ),
            };
            out.push((part.clone(), xml.into_bytes()));
        }
        if !e.nums.is_empty()
            && let Some(part) = &e.numbering_part
        {
            let (abs, nums) = (e.abstract_nums.concat(), e.nums.concat());
            let xml = match self.package.read_part(part) {
                Ok(b) => {
                    let mut s = String::from_utf8_lossy(&b).into_owned();
                    // abstractNum elements must precede num elements.
                    let first_num = find_tag(&s, "num");
                    match first_num {
                        Some(i) => s.insert_str(i, &abs),
                        None => insert_before_last(&mut s, ":numbering>", &abs),
                    }
                    match s.find(":numIdMacAtCleanup").and_then(|i| s[..i].rfind('<')) {
                        Some(i) => s.insert_str(i, &nums),
                        None => insert_before_last(&mut s, ":numbering>", &nums),
                    }
                    s
                }
                Err(_) => format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n{}",
                    wrap("numbering", &format!("{abs}{nums}"))
                ),
            };
            out.push((part.clone(), xml.into_bytes()));
        }
        Ok(out)
    }
}

/// Inserts `text` before the last closing tag with the name in `suffix`, whatever its prefix
/// (e.g. `":styles>"` matches `</w:styles>` and `</styles >`), and declares the namespace that
/// `text` uses if the root doesn't. An empty root (`<w:styles/>`) is opened up first.
pub(crate) fn insert_before_last(xml: &mut String, suffix: &str, text: &str) {
    let local = suffix.trim_matches(['<', '/', ':', '>']);
    let root = crate::parts::root_start(xml.as_bytes());
    if let Some(end) = xml[root..].find("/>").map(|i| i + root)
        && !xml[root..end].contains('>')
        && let Some(name) = xml[root..end]
            .trim_start_matches('<')
            .split_whitespace()
            .next()
        && name.rsplit(':').next() == Some(local)
    {
        let opened = format!("></{name}>");
        xml.replace_range(end..end + 2, &opened);
    }
    let is_it = |i: &usize| {
        let name = xml[i + 2..].split('>').next().unwrap_or_default();
        name.trim_end().rsplit(':').next() == Some(local)
    };
    if let Some(at) = xml.rmatch_indices("</").map(|(i, _)| i).find(is_it) {
        xml.insert_str(at, text);
        declare(xml, local);
    }
}

/// Our own elements have the prefix `w` in Word parts and none in package parts. Makes sure the
/// root element, whose name is `part`, declares that.
pub(crate) fn declare(xml: &mut String, part: &str) {
    let (own_name, key, ns) = match part {
        "Types" => (
            part.to_owned(),
            "xmlns",
            "http://schemas.openxmlformats.org/package/2006/content-types",
        ),
        "Relationships" => (
            part.to_owned(),
            "xmlns",
            "http://schemas.openxmlformats.org/package/2006/relationships",
        ),
        _ => (format!("w:{part}"), "xmlns:w", W_NS),
    };
    let root = crate::parts::root_start(xml.as_bytes());
    let Some(name) = xml[root..].find([' ', '\t', '\r', '\n', '/', '>']) else {
        return;
    };
    let at = root + name;
    if xml[root..at].trim_start_matches('<') == own_name {
        return; // Its prefix is ours, so it is declared.
    }
    let tag = xml[at..].split('>').next().unwrap_or_default();
    if !tag
        .split_whitespace()
        .any(|a| a.split('=').next() == Some(key))
    {
        xml.insert_str(at, &format!(" {key}=\"{ns}\""));
    }
}

/// Byte index of the first `<prefix:local ` or `<prefix:local>` start tag.
fn find_tag(xml: &str, local: &str) -> Option<usize> {
    let needle = format!(":{local}");
    let mut from = 0;
    while let Some(i) = xml[from..].find(&needle).map(|i| i + from) {
        let after = xml.as_bytes().get(i + needle.len()).copied();
        let lt = xml[..i].rfind('<');
        if matches!(after, Some(b' ' | b'>' | b'/'))
            && lt.is_some_and(|l| !xml[l..i].contains(['/', ' ', '>']))
        {
            return lt;
        }
        from = i + needle.len();
    }
    None
}

/// Pixel size of a PNG, JPEG, GIF or BMP from its header.
fn image_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.starts_with(&[0x89, b'P', b'N', b'G']) && b.len() >= 24 {
        return Some((
            u32::from_be_bytes(b[16..20].try_into().ok()?),
            u32::from_be_bytes(b[20..24].try_into().ok()?),
        ));
    }
    if b.starts_with(b"GIF8") && b.len() >= 10 {
        return Some((
            u16::from_le_bytes([b[6], b[7]]) as u32,
            u16::from_le_bytes([b[8], b[9]]) as u32,
        ));
    }
    if b.starts_with(b"BM") && b.len() >= 26 {
        let w = i32::from_le_bytes(b[18..22].try_into().ok()?);
        let h = i32::from_le_bytes(b[22..26].try_into().ok()?);
        return Some((w.unsigned_abs(), h.unsigned_abs()));
    }
    if b.starts_with(&[0xFF, 0xD8]) {
        // Walk JPEG segments to a start-of-frame marker.
        let mut i = 2;
        while i + 9 < b.len() {
            if b[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = b[i + 1];
            let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
            if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
                let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
                return Some((w, h));
            }
            i += 2 + len;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_num_tag_not_num_pic_bullet() {
        let s = "<w:numbering><w:numPicBullet w:numPicBulletId=\"0\"/><w:abstractNum/><w:num w:numId=\"1\"/></w:numbering>";
        assert_eq!(find_tag(s, "num"), s.find("<w:num w:"));
    }

    #[test]
    fn inserts_before_the_right_closing_tag() {
        let mut s = "<Types><Default/></Types>".to_owned();
        insert_before_last(&mut s, "</Types>", "<X/>");
        assert_eq!(s, "<Types><Default/><X/></Types>");
        let mut s = "<w:styles><w:style></w:style></w:styles>".to_owned();
        insert_before_last(&mut s, ":styles>", "<Y/>");
        assert_eq!(s, "<w:styles><w:style></w:style><Y/></w:styles>");
    }

    #[test]
    fn png_size() {
        let mut png = vec![
            0x89, b'P', b'N', b'G', 13, 10, 26, 10, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
        ];
        png.extend(640u32.to_be_bytes());
        png.extend(480u32.to_be_bytes());
        assert_eq!(image_size(&png), Some((640, 480)));
    }
}
