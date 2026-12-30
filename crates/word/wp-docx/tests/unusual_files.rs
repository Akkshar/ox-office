//! Files that are damaged, or unusual but valid. A valid one has to survive an edit and a save;
//! a damaged one is refused when it is opened, not when the user saves.

use std::sync::atomic::{AtomicU32, Ordering};

use ox_opc::Package;
use wp_docx::DocxFile;
use wp_edit::{Change, Editor, Selection, Tracking};
use wp_model::{Block, ObjectKind, ParaEdit, Paragraph, RunEdit, link_tag};

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
const RELS: &str = r#"xmlns="http://schemas.openxmlformats.org/package/2006/relationships""#;
const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/></Types>"#;
const AB: &str = "<w:p><w:r><w:t>ab</w:t></w:r></w:p>";

fn document(body: &str) -> String {
    format!("<w:document {W}><w:body>{body}</w:body></w:document>")
}

fn relationship(id: &str, kind: &str, target: &str) -> String {
    format!(r#"<Relationship Id="{id}" Type="{OFFICE}/{kind}" Target="{target}"/>"#)
}

/// `parts` holds the relationship type and the XML of each supporting part.
fn open(document: &str, parts: &[(&str, &str)]) -> wp_docx::Result<DocxFile> {
    let all: String = parts
        .iter()
        .map(|(kind, _)| relationship(kind, kind, &format!("{kind}.xml")))
        .collect();
    let rels = format!("<Relationships {RELS}>{all}</Relationships>");
    open_with(document, &rels, parts)
}

fn open_with(document: &str, rels: &str, parts: &[(&str, &str)]) -> wp_docx::Result<DocxFile> {
    let main = relationship("rId1", "officeDocument", "word/document.xml");
    let main = format!("<Relationships {RELS}>{main}</Relationships>");
    let names: Vec<_> = parts.iter().map(|p| format!("word/{}.xml", p.0)).collect();
    let mut all = vec![
        ("[Content_Types].xml", TYPES.as_bytes()),
        ("_rels/.rels", main.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/document.xml", document.as_bytes()),
    ];
    all.extend(
        names
            .iter()
            .zip(parts)
            .map(|(n, p)| (n.as_str(), p.1.as_bytes())),
    );
    wp_docx::from_package(Package::build(&all)?)
}

/// What the user sees: one string for each paragraph, with deleted text in brackets.
fn texts(blocks: &[Block]) -> Vec<String> {
    let mut out = Vec::new();
    for b in blocks {
        match b {
            Block::Para(p) => out.push(shown(p)),
            Block::Table(t) => {
                let cells = t.rows.iter().flat_map(|r| &r.cells);
                cells.for_each(|c| out.extend(texts(&c.blocks)));
            }
            Block::Group { blocks, .. } => out.extend(texts(blocks)),
            Block::Raw(_) => {}
        }
    }
    out
}

fn shown(p: &Paragraph) -> String {
    let mut text = p.text.clone();
    let objects: Vec<_> = p.objects().collect();
    for (at, kind) in objects.into_iter().rev() {
        let shown = match kind {
            ObjectKind::Deleted { text, .. } => format!("[{text}]"),
            ObjectKind::PageField { cached, .. } => format!("#{cached}"),
            _ => continue,
        };
        text.replace_range(at..at + '\u{fffc}'.len_utf8(), &shown);
    }
    text
}

/// Saves the document and opens the saved file, which has to show the same.
fn reopened(file: &mut DocxFile) -> DocxFile {
    static FILES: AtomicU32 = AtomicU32::new(0);
    let n = FILES.fetch_add(1, Ordering::Relaxed);
    let name = format!("ox-unusual-{}-{n}.docx", std::process::id());
    let path = std::env::temp_dir().join(name);
    file.save_as(&path).unwrap();
    let saved = wp_docx::open(&path);
    std::fs::remove_file(&path).unwrap();
    let mut saved = saved.expect("the saved file is damaged");
    let xml = saved.package.read_part("/word/document.xml").unwrap();
    let control = |b: &u8| *b < b' ' && !b"\t\r\n".contains(b);
    assert!(!xml.iter().any(control), "a control character in the XML");
    assert_eq!(texts(&saved.doc.body), texts(&file.doc.body));
    saved
}

fn document_xml(file: &DocxFile) -> String {
    String::from_utf8(file.doc.to_document_xml()).unwrap()
}

/// Opens a file, edits it with the caret at the start, and saves it. Returns the saved file.
/// Undo has to lead back to the bytes the file came with.
fn edited(
    document: &str,
    parts: &[(&str, &str)],
    edit: impl FnOnce(&mut Editor, &mut DocxFile),
) -> DocxFile {
    let mut file = open(document, parts).unwrap();
    let original = file.doc.to_document_xml();
    let mut e = Editor::new();
    e.sel = Selection::caret(Editor::first_pos(&file.doc));
    edit(&mut e, &mut file);
    assert!(e.can_undo(), "nothing was edited");
    let saved = reopened(&mut file);
    while e.undo(&mut file.doc).is_some() {}
    assert!(
        file.doc.to_document_xml() == original,
        "undo left something"
    );
    saved
}

fn insert(text: &str) -> impl FnOnce(&mut Editor, &mut DocxFile) + '_ {
    move |e, f| {
        e.insert(&mut f.doc, text).unwrap();
    }
}

#[test]
fn a_sound_document_survives_an_edit() {
    let saved = edited(&document(AB), &[], insert("x"));
    assert_eq!(texts(&saved.doc.body), ["xab"]);
}

/// Word has nine list levels. The number of a level sized a vector, whatever the file said.
#[test]
fn a_list_level_beyond_the_ninth_is_ignored() {
    let numbering = format!(
        r#"<w:numbering {W}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="1"/><w:lvl w:ilvl="1000"/></w:abstractNum></w:numbering>"#
    );
    let file = open(&document(AB), &[("numbering", &numbering)]).unwrap();
    assert_eq!(file.doc.numbering.abstracts[&0].len(), 2);
}

/// The tree is walked and dropped recursively, so its depth needs a limit.
#[test]
fn a_thousand_nested_elements_are_refused() {
    let nested = |n| "<w:sdt><w:sdtContent>".repeat(n) + &"</w:sdtContent></w:sdt>".repeat(n);
    assert!(open(&document(&nested(50)), &[]).is_ok());
    assert!(open(&document(&nested(500)), &[]).is_err());
}

/// Two prefixes for one namespace: an end tag needs the one of its start tag.
#[test]
fn end_tags_keep_the_prefix_of_their_start_tag() {
    let both = format!("{W} {}", W.replace("xmlns:w", "xmlns:v"));
    let table = format!("<w:tbl><w:tr><w:tc>{AB}</w:tc></w:tr></w:tbl><w:p/>");
    for body in [AB, &table] {
        let xml = document(body).replacen(W, &both, 1);
        let saved = edited(&xml, &[], insert("x"));
        assert_eq!(texts(&saved.doc.body)[0], "xab");
    }
}

/// Edits write tags with a prefix, so a document without one needs a declaration.
#[test]
fn a_document_with_the_default_namespace_can_be_edited() {
    let ns = W.replace("xmlns:w", "xmlns");
    let xml = format!("<document {ns}><body><p><r><t>ab</t></r></p></body></document>");
    let saved = edited(&xml, &[], insert("x"));
    assert_eq!(texts(&saved.doc.body), ["xab"]);
}

/// Word shows a line end in the XML as a space. It became a line break with the first edit.
#[test]
fn a_line_end_in_a_run_is_a_space() {
    for end in ["\n", "\r\n", "\r"] {
        let xml = document(&format!("<w:p><w:r><w:t>one{end}two</w:t></w:r></w:p>"));
        let saved = edited(&xml, &[], insert("x"));
        assert_eq!(texts(&saved.doc.body), ["xone two"]);
    }
}

/// The end tag of the link was written before its start tag.
#[test]
fn enter_in_a_link_without_text() {
    let saved = edited(&document(AB), &[], |e, f| {
        let tag = wp_model::link_tag("w", None, Some("place"));
        e.set_link(&mut f.doc, Some(tag), "x").unwrap();
        e.delete(&mut f.doc, false).unwrap();
        e.split(&mut f.doc).unwrap();
    });
    assert_eq!(texts(&saved.doc.body), ["", "ab"]);
}

fn add_comment(e: &mut Editor, f: &mut DocxFile) {
    let id = f.add_comment("A", "A", "2026-12-26T00:00:00Z", "A note");
    e.anchor_comment(&mut f.doc, id).unwrap();
}

/// Every valid way to spell the root of the comments part. Some lost the new comment on saving.
#[test]
fn a_comment_is_added_whatever_the_root_looks_like() {
    let bare = W.replace("xmlns:w", "xmlns");
    let other = W.replace("xmlns:w", "xmlns:x");
    for part in [
        format!("<w:comments {W}></w:comments>"),
        format!("<w:comments {W}></w:comments >"),
        format!("<w:comments {W}/>"),
        format!("<comments {bare}></comments>"),
        format!("<comments {bare}/>"),
        format!("<!-- <comments> --><x:comments\n {other}></x:comments>"),
        format!("<!-- a > <b/> --><w:comments {W}></w:comments>"),
    ] {
        let saved = edited(&document(AB), &[("comments", &part)], add_comment);
        assert_eq!(saved.doc.comments.len(), 1, "{part}");
        assert_eq!(saved.doc.comments[0].text, "A note");
    }
}

/// "NaN" and "inf" are numbers to Rust, and a file may claim any size.
#[test]
fn sizes_are_numbers_that_can_be_laid_out() {
    for value in ["NaN", "inf", "-inf", "1e30"] {
        let xml = document(&format!(
            r#"<w:p><w:pPr><w:spacing w:line="{value}"/><w:ind w:left="{value}"/></w:pPr><w:r><w:rPr><w:sz w:val="{value}"/></w:rPr><w:t>a</w:t></w:r></w:p><w:sectPr><w:pgSz w:w="{value}" w:h="{value}"/></w:sectPr>"#
        ));
        let file = open(&xml, &[]).unwrap();
        let all = format!("{:?} {:?}", file.doc.body, file.doc.final_section);
        assert!(
            !all.contains("NaN") && !all.contains("inf"),
            "{value}: {all}"
        );
        assert!(file.doc.final_section.page_width.abs() < 1e5, "{value}");
    }
}

/// These counts are used to reserve memory.
#[test]
fn counts_of_four_billion_are_limited() {
    let cell = r#"<w:tc><w:tcPr><w:gridSpan w:val="4294967295"/></w:tcPr><w:p/></w:tc>"#;
    let xml = document(&format!("<w:tbl><w:tr>{cell}</w:tr></w:tbl><w:p/>"));
    let numbering = format!(
        r#"<w:numbering {W}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="4294967295"/></w:lvl></w:abstractNum></w:numbering>"#
    );
    let file = open(&xml, &[("numbering", &numbering)]).unwrap();
    let Block::Table(t) = &file.doc.body[0] else {
        panic!("not a table")
    };
    assert_eq!(t.rows[0].cells[0].span, 1024);
    assert_eq!(file.doc.numbering.abstracts[&0][0].start, 32_767);
}

/// The next free id was one more than the largest.
#[test]
fn new_ids_when_the_largest_is_taken() {
    let comments = format!(
        r#"<w:comments {W}><w:comment w:id="{}"><w:p/></w:comment></w:comments>"#,
        i64::MAX
    );
    let saved = edited(&document(AB), &[("comments", &comments)], add_comment);
    let ids: Vec<_> = saved.doc.comments.iter().map(|c| c.id).collect();
    assert!(ids.len() == 2 && ids[0] != ids[1], "{ids:?}");

    let max = u32::MAX;
    let numbering = format!(
        r#"<w:numbering {W}><w:abstractNum w:abstractNumId="{max}"/><w:num w:numId="{max}"><w:abstractNumId w:val="{max}"/></w:num></w:numbering>"#
    );
    let mut file = open(&document(AB), &[("numbering", &numbering)]).unwrap();
    file.ensure_list(true);
    let lists = &file.doc.numbering;
    assert_eq!((lists.abstracts.len(), lists.instances.len()), (2, 2));
}

/// The kinds of supporting parts and their root elements.
const KINDS: [(&str, &str); 8] = [
    ("styles", "styles"),
    ("numbering", "numbering"),
    ("settings", "settings"),
    ("header", "hdr"),
    ("footer", "ftr"),
    ("footnotes", "footnotes"),
    ("endnotes", "endnotes"),
    ("comments", "comments"),
];

/// A document used to open without its styles, notes or comments if their part was damaged.
#[test]
fn damaged_supporting_parts_are_refused() {
    let theme = W.replace("wordprocessingml", "drawingml");
    let all = KINDS.iter().map(|(kind, root)| (*kind, *root, W));
    for (kind, root, ns) in all.chain([("theme", "theme", theme.as_str())]) {
        let sound = format!("<w:{root} {ns}></w:{root}>");
        for start in ["", "<?xml version=\"1.0\"?>\r\n", "\u{feff}"] {
            let part = format!("{start}{sound}");
            assert!(open(&document(AB), &[(kind, &part)]).is_ok(), "{part}");
        }
        for damaged in ["", &sound[..sound.len() - 4], "<w:a></w:b>"] {
            assert!(
                open(&document(AB), &[(kind, damaged)]).is_err(),
                "{kind}: {damaged:?}"
            );
        }
    }
    // A part that isn't there at all is no damage.
    let missing = relationship("rId1", "styles", "none.xml");
    let rels = format!("<Relationships {RELS}>{missing}</Relationships>");
    assert!(open_with(&document(AB), &rels, &[]).is_ok());
}

fn track(e: &mut Editor) {
    e.tracking = Some(wp_edit::Tracking {
        author: "A".into(),
        date: "2026-12-26T00:00:00Z".into(),
    });
}

/// Breaks were written into `w:delText` as control characters, which XML doesn't allow.
#[test]
fn deleted_breaks_are_saved_as_elements() {
    let breaks = r#"<w:br/><w:tab/><w:br w:type="page"/><w:br w:type="column"/>"#;
    let xml = document(&format!(
        "<w:p><w:r><w:t>a</w:t>{breaks}<w:t>b</w:t></w:r></w:p>"
    ));
    let mut saved = edited(&xml, &[], |e, f| {
        track(e);
        e.select_all(&f.doc);
        e.delete(&mut f.doc, true).unwrap();
    });
    let before = texts(&open(&xml, &[]).unwrap().doc.body);
    Editor::new().resolve_all(&mut saved.doc, false).unwrap();
    assert_eq!(texts(&reopened(&mut saved).doc.body), before);
}

/// As in text that isn't deleted, a line end in the XML is a space.
#[test]
fn a_line_end_in_deleted_text_is_a_space() {
    let xml = document(
        "<w:p><w:del w:id=\"1\" w:author=\"A\"><w:r><w:delText>a\r\nb\nc</w:delText></w:r></w:del></w:p>",
    );
    let saved = edited(&xml, &[], |e, f| {
        e.resolve_all(&mut f.doc, false).unwrap();
    });
    assert_eq!(texts(&saved.doc.body), ["a b c"]);
}

/// Everything inside a tracked deletion is deleted, also what isn't in a `w:delText`.
#[test]
fn a_deletion_without_deleted_text_elements() {
    for (run, text) in [
        ("<w:br/>", "\u{b}"),
        ("<w:tab/>", "\t"),
        ("<w:t>a</w:t><w:br/><w:t>b</w:t>", "a\u{b}b"),
    ] {
        let xml = document(&format!(
            r#"<w:p><w:del w:id="1" w:author="A"><w:r>{run}</w:r></w:del><w:r><w:t>z</w:t></w:r></w:p>"#
        ));
        let file = open(&xml, &[]).unwrap();
        assert_eq!(texts(&file.doc.body), [format!("[{text}]z")]);
    }
}

/// Text typed next to a deletion was saved inside it, so accepting the changes dropped it.
#[test]
fn text_typed_next_to_a_deletion_is_kept() {
    let deleted = "<w:r><w:delText>abc</w:delText></w:r>";
    let xml = document(&format!(
        r#"<w:p><w:del w:id="1" w:author="A">{deleted}{deleted}</w:del><w:r><w:t>z</w:t></w:r></w:p>"#
    ));
    for tracked in [false, true] {
        for deletions_before in [0, 1, 2] {
            let mut saved = edited(&xml, &[], |e, f| {
                if tracked {
                    track(e);
                }
                e.sel = Selection::caret(wp_edit::Pos::body(
                    0,
                    deletions_before * '\u{fffc}'.len_utf8(),
                ));
                e.insert(&mut f.doc, "x").unwrap();
            });
            Editor::new().resolve_all(&mut saved.doc, true).unwrap();
            assert_eq!(
                texts(&saved.doc.body),
                ["xz"],
                "after {deletions_before} deletions"
            );
        }
    }
}

/// A document without links or parts of its own may have an empty relationships part.
#[test]
fn a_comment_is_added_to_a_file_with_empty_relationships() {
    let prefixed = RELS.replace("xmlns", "xmlns:r");
    for rels in [
        format!("<Relationships {RELS}></Relationships>"),
        format!("<Relationships {RELS}/>"),
        format!("<?xml version=\"1.0\"?>\n<Relationships {RELS} />\n<!-- end -->"),
        format!("<r:Relationships {prefixed}/>"),
    ] {
        let mut file = open_with(&document(AB), &rels, &[]).unwrap();
        let mut e = Editor::new();
        add_comment(&mut e, &mut file);
        assert_eq!(reopened(&mut file).doc.comments.len(), 1, "{rels}");
    }
    // Without the right root there is no place for the new entry, and the comment was lost.
    let sound = format!("<Relationships {RELS}/>");
    let (before, after) = (format!("<b/>{sound}"), format!("{sound}<b/>"));
    for damaged in [
        "",
        "<Relationships>",
        "<!-- nothing -->",
        "<b/>",
        before.as_str(),
        after.as_str(),
    ] {
        assert!(
            open_with(&document(AB), damaged, &[]).is_err(),
            "{damaged:?}"
        );
    }
}

/// Only the size in the header is read: 8 x 8 pixels.
fn png(last: u8) -> Vec<u8> {
    let header = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x08\0\0\0\x08";
    [&header[..], &[last]].concat()
}

/// The names of added parts started again at 1 each time a file was opened.
#[test]
fn a_picture_and_a_link_added_another_day_replace_nothing() {
    let add = |f: &mut DocxFile, day: u8| {
        let (xml, kind) = f.add_picture(png(day), "png", 400.0).unwrap();
        Editor::new()
            .insert_object(&mut f.doc, xml.into(), kind)
            .unwrap();
        f.add_hyperlink(&format!("https://example.com/{day}"))
    };
    let mut file = open(&document(AB), &[]).unwrap();
    let first = add(&mut file, 1);
    let mut file = reopened(&mut file);
    let second = add(&mut file, 2);
    let mut file = reopened(&mut file);

    let ids: Vec<_> = file.doc.image_parts.keys().cloned().collect();
    let mut last: Vec<_> = ids
        .iter()
        .map(|id| *file.image_bytes(id).unwrap().last().unwrap())
        .collect();
    last.sort_unstable();
    assert_eq!(last, [1, 2], "a picture was replaced");
    assert_eq!(file.doc.hyperlinks[&first], "https://example.com/1");
    assert_eq!(file.doc.hyperlinks[&second], "https://example.com/2");
}

/// What the user added to such a part was lost.
#[test]
fn a_supporting_part_with_another_root_is_refused() {
    let part = format!("<w:body {W}></w:body>");
    for (kind, _) in KINDS {
        assert!(open(&document(AB), &[(kind, &part)]).is_err(), "{kind}");
    }
}

/// Word keeps the old layout inside the new one if the change was tracked, so there are two
/// `</w:sectPr>`.
#[test]
fn enter_where_a_section_with_a_tracked_change_ends() {
    let xml = document(&format!(
        r#"<w:p><w:pPr><w:sectPr><w:pgMar w:top="1"/><w:sectPrChange w:id="1" w:author="A"><w:sectPr><w:pgMar w:top="2"/></w:sectPr></w:sectPrChange></w:sectPr></w:pPr><w:r><w:t>one</w:t></w:r></w:p>{AB}"#
    ));
    let saved = edited(&xml, &[], |e, f| {
        e.split(&mut f.doc).unwrap();
    });
    assert_eq!(texts(&saved.doc.body), ["", "one", "ab"]);
}

/// A PAGE field is one object. Text typed in front of it ended up inside, where Word replaces it,
/// and its number came back after it was deleted.
#[test]
fn a_page_number_field_is_one_object() {
    let run = |inner: &str| format!("<w:r>{inner}</w:r>");
    let mark = |kind| run(&format!(r#"<w:fldChar w:fldCharType="{kind}"/>"#));
    let (begin, separate, end) = (mark("begin"), mark("separate"), mark("end"));
    let code = run("<w:instrText> PAGE </w:instrText>");
    let digit = run("<w:t>1</w:t>");
    for (result, shown) in [(digit.clone(), "#1"), (digit.repeat(2), "#11")] {
        let xml = document(&format!("<w:p>{begin}{code}{separate}{result}{end}</w:p>"));
        let saved = edited(&xml, &[], insert("x"));
        assert_eq!(texts(&saved.doc.body), [format!("x{shown}")]);
        let saved = edited(&xml, &[], |e, f| {
            e.delete(&mut f.doc, true).unwrap();
        });
        assert_eq!(texts(&saved.doc.body), [""]);
    }
}

/// `w:tblGrid` may list too few widths or be missing, and rows may differ in length.
#[test]
fn columns_of_a_table_without_widths() {
    use wp_edit::TableOp::{ColumnRight, DeleteColumn};
    let cell = format!("<w:tc>{AB}</w:tc>");
    let row = |cells: usize| format!("<w:tr>{}</w:tr>", cell.repeat(cells));
    let one_width = r#"<w:tblGrid><w:gridCol w:w="900"/></w:tblGrid>"#;
    for grid in ["", "<w:tblGrid/>", one_width] {
        for (rows, after_insert, after_delete) in [
            (row(2), vec![3], vec![1]),
            (row(3) + &row(1), vec![4, 2], vec![2]),
        ] {
            let xml = document(&format!("<w:tbl><w:tblPr/>{grid}{rows}</w:tbl><w:p/>"));
            for (op, expected) in [(ColumnRight, after_insert), (DeleteColumn, after_delete)] {
                let saved = edited(&xml, &[], |e, f| {
                    e.table_op(&mut f.doc, op).unwrap();
                });
                let Block::Table(t) = &saved.doc.body[0] else {
                    panic!("the table is gone")
                };
                let cells: Vec<_> = t.rows.iter().map(|r| r.cells.len()).collect();
                assert_eq!(cells, expected, "{op:?} with {grid:?}");
            }
        }
    }
}

/// XML can't hold these characters, so they must not get into the text.
#[test]
fn a_symbol_that_is_a_control_character() {
    for code in ["0", "2", "1F", "FFFE", "FFFF"] {
        let xml = document(&format!(
            r#"<w:p><w:r><w:t>a</w:t><w:sym w:font="Symbol" w:char="{code}"/></w:r></w:p>"#
        ));
        let saved = edited(&xml, &[], insert("x"));
        assert_eq!(texts(&saved.doc.body), ["xa\u{2022}"], "{code}");
    }
}

fn indented(attribute: &str) -> bool {
    let xml = document(&format!("<w:p><w:pPr><w:ind {attribute}/></w:pPr></w:p>"));
    if open(&xml, &[]).is_err() {
        return false;
    }
    edited(&xml, &[], |e, f| {
        let indent = wp_model::ParaEdit::IndentLeft(36.0);
        e.format_paragraphs(&mut f.doc, indent).unwrap();
    });
    true
}

/// Without a declaration `<w:p>` isn't a paragraph, and an edit elsewhere must not make it one.
#[test]
fn an_undeclared_prefix_gets_no_meaning() {
    let misspelled = W.replace("xmlns", "xmnsl");
    for root in ["", misspelled.as_str()] {
        let xml = format!("<w:document {root}><w:body>{AB}</w:body></w:document>");
        assert_eq!(texts(&open(&xml, &[]).unwrap().doc.body), [""; 0]);
        assert_eq!(texts(&edited(&xml, &[], insert("c")).doc.body), ["c"]);
    }
}

/// `<w:body/>` says the same as `<w:body></w:body>`, and was refused.
#[test]
fn a_body_in_one_tag_can_be_edited() {
    let w = W.replace("xmlns:w", "xmlns");
    for (xml, name) in [
        (format!("<w:document {W}><w:body/></w:document>"), "w:body"),
        (
            format!("<w:document {W}>\n<w:body w:x='/>'\n/>\n</w:document>\n"),
            "w:body",
        ),
        (format!("<document {w}><body/></document>"), "body"),
    ] {
        let mut file = open(&xml, &[]).unwrap();
        assert!(file.doc.body.is_empty());
        assert_eq!(document_xml(&reopened(&mut file)), xml);
        let saved = edited(&xml, &[], insert("ab"));
        assert_eq!(texts(&saved.doc.body), ["ab"]);
        assert!(document_xml(&saved).contains(&format!("</{name}>")));
    }
}

/// Attributes are written again when their element changes.
#[test]
fn attributes_survive_a_change_of_their_element() {
    for sound in ["w:x='3\"'", "w:x=\"3'\"", "w:x='&quot;&lt;'", "w:x=\"a>b\""] {
        assert!(indented(sound), "{sound} was refused");
    }
    for damaged in ["w:x", "w:x=3", "w:x=\"1\" w:x=\"2\"", "\"=\"\"", "a/b=\"\""] {
        assert!(!indented(damaged), "{damaged} was accepted");
    }
}

/// A damaged tag was read as an element with an odd name, and its content was lost.
#[test]
fn damaged_names_are_refused() {
    let with = |root: &str, inner: &str| {
        let xml = document(&format!("<w:p><w:r><w:t>a</w:t>{inner}</w:r></w:p>"));
        open(&xml.replacen(W, &format!("{W} {root}"), 1), &[]).is_ok()
    };
    for sound in ["", "xmlns:v='x' v:b=''", "xmlns:é-1._='x' é-1._:b=''"] {
        assert!(with(sound, "<w:noBreakHyphen/>"), "{sound} was refused");
    }
    for damaged in [
        "x",
        "x=3",
        "x='' x=''",
        "xmlns:w:w='x'",
        "xmlns:='x'",
        "xmlns:1='x'",
    ] {
        assert!(!with(damaged, ""), "{damaged} was accepted");
    }
    for damaged in ["w:noBreakHyphen/½w:x", "w:t:t", "w:", ":t", "w:t\"\"", "1"] {
        assert!(
            !with("", &format!("<{damaged}/>")),
            "{damaged} was accepted"
        );
    }
}

/// The format allows a document without a paragraph. It gets one with the first edit, not before,
/// and loses it again with one undo.
#[test]
fn a_document_without_a_paragraph_can_be_edited() {
    type Edit = fn(&mut Editor, &mut DocxFile) -> Option<Change>;
    let edits: [(&str, Edit, &[&str]); 9] = [
        ("text", |e, f| e.insert(&mut f.doc, "ab"), &["ab"]),
        ("lines", |e, f| e.insert(&mut f.doc, "a\nb"), &["a", "b"]),
        ("Enter", |e, f| e.split(&mut f.doc), &["", ""]),
        (
            "table",
            |e, f| e.insert_table(&mut f.doc, 1, 1, 99.0, None),
            &["", ""],
        ),
        (
            "picture",
            |e, f| {
                let (xml, kind) = f.add_picture(png(1), "png", 400.0).unwrap();
                e.insert_object(&mut f.doc, xml.into(), kind)
            },
            &["\u{fffc}"],
        ),
        (
            "link",
            |e, f| {
                assert!(e.can_link(&f.doc, "ab") && !e.can_link(&f.doc, ""));
                let id = f.add_hyperlink("https://example.com");
                e.set_link(&mut f.doc, Some(link_tag("w", Some(&id), None)), "ab")
            },
            &["ab"],
        ),
        (
            "comment",
            |e, f| {
                assert!(e.can_comment(&f.doc));
                let id = f.add_comment("A", "A", "2026-01-01T00:00:00Z", "why?");
                e.anchor_comment(&mut f.doc, id)
            },
            &[""],
        ),
        (
            "style",
            |e, f| e.format_paragraphs(&mut f.doc, ParaEdit::Style("Title".into())),
            &[""],
        ),
        (
            "tracked text",
            |e, f| {
                e.tracking = Some(Tracking {
                    author: "A".into(),
                    date: "2026-01-01T00:00:00Z".into(),
                });
                e.insert(&mut f.doc, "ab")
            },
            &["ab"],
        ),
    ];
    let section = r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr>"#;
    let mark = r#"<w:bookmarkStart w:id="0" w:name="a"/><w:bookmarkEnd w:id="0"/>"#;
    for (before, after) in [("", ""), ("", section), (mark, ""), (mark, section)] {
        let original = document(&format!("{before}{after}"));
        for (name, edit, expected) in edits {
            let mut f = open(&original, &[]).unwrap();
            let mut e = Editor::new();
            e.sel = Selection::caret(Editor::first_pos(&f.doc));

            // There is nothing here that these could change.
            assert_eq!(e.insert(&mut f.doc, ""), None);
            assert_eq!(e.delete(&mut f.doc, false), None);
            assert_eq!(e.delete(&mut f.doc, true), None);
            assert_eq!(e.format_runs(&mut f.doc, RunEdit::Clear), None);
            assert!(!e.is_dirty());
            assert_eq!(document_xml(&f), original, "before {name}");

            let blocks = f.doc.body.len();
            let c = edit(&mut e, &mut f).unwrap_or_else(|| panic!("{name} did nothing"));
            assert_eq!((c.start, c.old_len), (blocks, 0), "{name}");
            assert_eq!(f.doc.body.len(), blocks + c.new_len, "{name}");
            assert_eq!(texts(&f.doc.body), expected, "{name}");
            let xml = document_xml(&f);
            assert!(xml.starts_with(&document(before).replace("</w:body></w:document>", "")));
            assert!(xml.ends_with(&format!("{after}</w:body></w:document>")));
            reopened(&mut f);

            e.undo(&mut f.doc).unwrap();
            assert!(!e.is_dirty() && !e.can_undo(), "{name}");
            assert_eq!(document_xml(&f), original, "{name} undone");
            e.redo(&mut f.doc).unwrap();
            assert_eq!(document_xml(&f), xml, "{name} redone");
        }
    }
}
