//! After an edit, the pages have to look as if the document had just been opened.

use ox_opc::Package;
use wp_docx::DocxFile;
use wp_edit::{Change, Editor, Selection};
use wp_layout::Engine;
use wp_model::{Document, ParaEdit};

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

fn open(body: &str) -> DocxFile {
    let document = format!("<w:document {W}><w:body>{body}</w:body></w:document>");
    let types = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let package = Package::build(&[
        ("[Content_Types].xml", types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("word/document.xml", document.as_bytes()),
    ]);
    wp_docx::from_package(package.unwrap()).unwrap()
}

/// The first page of the document as `engine` shows it now, and as it looks when it's opened.
fn looks(engine: &mut Engine, doc: &Document) -> [String; 2] {
    let mut fresh = Engine::new();
    fresh.layout(doc);
    [engine, &mut fresh].map(|engine| {
        let drawn = engine.page_display(doc, 0).items;
        let items = &engine.pages()[0].items;
        format!("{} {items:?} {drawn:?}", engine.page_count())
    })
}

/// The second paragraph names a style or list that only the edit to the first one defines.
#[test]
fn a_style_or_list_that_is_defined_later() {
    type Edit = fn(&mut Editor, &mut DocxFile) -> Option<Change>;
    let style: Edit = |e, f| {
        assert!(f.ensure_style("Title"));
        e.format_paragraphs(&mut f.doc, ParaEdit::Style("Title".into()))
    };
    let list: Edit = |e, f| {
        let list = f.ensure_list(false);
        e.format_paragraphs(&mut f.doc, ParaEdit::Numbering(Some(list)))
    };
    let title = r#"<w:pStyle w:val="Title"/>"#;
    let item = r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="9000"/></w:numPr>"#;
    for (named, edit) in [(title, style), (item, list)] {
        let run = "<w:r><w:t>ab</w:t></w:r>";
        let mut file = open(&format!(
            "<w:p>{run}</w:p><w:p><w:pPr>{named}</w:pPr>{run}</w:p>"
        ));
        let mut engine = Engine::new();
        engine.layout(&file.doc);
        let mut e = Editor::new();
        e.sel = Selection::caret(Editor::first_pos(&file.doc));
        let c = edit(&mut e, &mut file).unwrap();
        engine.splice(&file.doc, c.start, c.old_len, c.new_len);

        let [now, opened] = looks(&mut engine, &file.doc);
        assert_eq!(now, opened, "{named}");
    }
}

/// The first edit adds a paragraph to a document without one, and undo removes it.
#[test]
fn a_document_without_a_paragraph() {
    let mark = r#"<w:bookmarkStart w:id="0" w:name="a"/><w:bookmarkEnd w:id="0"/>"#;
    for body in ["", mark] {
        let mut file = open(body);
        let mut engine = Engine::new();
        engine.layout(&file.doc);
        let [empty, _] = looks(&mut engine, &file.doc);
        let mut e = Editor::new();
        let edits: [fn(&mut Editor, &mut Document) -> Option<Change>; 4] = [
            |e, d| e.insert(d, "a\nb"),
            |e, d| e.undo(d),
            |e, d| e.redo(d),
            |e, d| e.undo(d),
        ];
        for (i, edit) in edits.iter().enumerate() {
            let c = edit(&mut e, &mut file.doc).unwrap();
            engine.splice(&file.doc, c.start, c.old_len, c.new_len);
            let [now, opened] = looks(&mut engine, &file.doc);
            assert_eq!(now, opened, "edit {i} of {body:?}");
            assert_eq!(now == empty, i % 2 == 1, "edit {i} of {body:?}");
        }
    }
}
