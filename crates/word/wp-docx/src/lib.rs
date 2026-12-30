//! Reads and writes .docx into wp-model.
//!
//! Saving is lossless for everything we don't edit: untouched paragraphs, tables and every other
//! package part are written back byte-for-byte; edited paragraphs regenerate only their runs.

use std::path::Path;

use ox_opc::Package;
use wp_model::Document;

pub use edits::{BUILTIN_STYLES, PackageEdits};

mod body;
mod comments;
mod edits;
mod parts;
mod props;
mod template;
mod tree;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Package(#[from] ox_opc::Error),
    #[error("xml: {0}")]
    Xml(quick_xml::Error),
    #[error("malformed document: {0}")]
    Malformed(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

const REL_STYLES: &str = "/styles";
const REL_NUMBERING: &str = "/numbering";
const REL_THEME: &str = "/theme";
const REL_SETTINGS: &str = "/settings";
const REL_IMAGE: &str = "/image";
const REL_HYPERLINK: &str = "/hyperlink";
const REL_HEADER: &str = "/header";
const REL_FOOTER: &str = "/footer";
const REL_FOOTNOTES: &str = "/footnotes";
const REL_ENDNOTES: &str = "/endnotes";
const REL_COMMENTS: &str = "/comments";

/// An open .docx: the package (for saving and images) plus the parsed document.
pub struct DocxFile {
    pub package: Package,
    /// Part name of the main document, e.g. `/word/document.xml`.
    pub main_part: String,
    pub doc: Document,
    /// Styles, lists and pictures added while editing, applied on save.
    pub edits: PackageEdits,
}

pub fn open(path: impl AsRef<Path>) -> Result<DocxFile> {
    from_package(Package::open(path)?)
}

/// A new, empty document (Calibri 11, A4).
pub fn blank() -> Result<DocxFile> {
    from_package(template::blank_package()?)
}

pub fn from_package(mut package: Package) -> Result<DocxFile> {
    let main_part = package.main_document()?;
    let xml = package.read_part(&main_part)?;
    let body = body::parse_document(strip_bom(&xml))?;
    let mut doc = Document {
        body: body.blocks,
        final_section: body.final_section,
        xml_prefix: body.prefix,
        xml_suffix: body.suffix,
        w_prefix: body.w_prefix,
        declare_w: body.declare_w,
        ..Default::default()
    };
    // If the part started with a BOM, keep it in the prefix so the bytes round-trip.
    if xml.len() != strip_bom(&xml).len() {
        let mut prefix = xml[..3].to_vec();
        prefix.extend_from_slice(&doc.xml_prefix);
        doc.xml_prefix = prefix;
    }

    let mut edits = PackageEdits::default();
    for rel in package.relationships(&main_part)? {
        if rel.external {
            if rel.rel_type.ends_with(REL_HYPERLINK) {
                doc.hyperlinks.insert(rel.id.clone(), rel.target.clone());
            }
            continue;
        }
        let ty = rel.rel_type.clone();
        // Supporting parts are optional; a broken one shouldn't stop the document opening.
        let Ok(bytes) = (if ty.ends_with(REL_IMAGE) {
            Ok(Vec::new())
        } else {
            package.read_part(&rel.target)
        }) else {
            continue;
        };
        if ty.ends_with(REL_STYLES) {
            edits.styles_part = Some(rel.target.clone());
            if let Ok(s) = parts::parse_styles(&bytes) {
                doc.styles = s;
            }
        } else if ty.ends_with(REL_NUMBERING) {
            edits.numbering_part = Some(rel.target.clone());
            if let Ok(n) = parts::parse_numbering(&bytes) {
                doc.numbering = n;
            }
        } else if ty.ends_with(REL_THEME) {
            if let Ok(t) = parts::parse_theme(&bytes) {
                doc.theme = t;
            }
        } else if ty.ends_with(REL_SETTINGS) {
            edits.settings_part = Some(rel.target.clone());
            if let Ok(s) = parts::parse_settings(&bytes) {
                doc.settings = s;
            }
        } else if ty.ends_with(REL_IMAGE) {
            doc.image_parts.insert(rel.id.clone(), rel.target.clone());
        } else if ty.ends_with(REL_HEADER) || ty.ends_with(REL_FOOTER) {
            if let Ok(blocks) = parts::parse_story(&bytes) {
                doc.headers_footers.insert(rel.id.clone(), blocks);
            }
        } else if ty.ends_with("/commentsExtended")
            || ty.ends_with("/commentsIds")
            || ty.ends_with("/commentsExtensible")
        {
            edits.comment_side_parts.push(rel.target.clone());
        } else if ty.ends_with(REL_COMMENTS) {
            edits.comments_part = Some(rel.target.clone());
            if let Ok(c) = parts::parse_comments(&bytes) {
                doc.comments = c;
            }
        } else if ty.ends_with(REL_FOOTNOTES) {
            if let Ok(n) = parts::parse_notes(&bytes) {
                doc.footnotes = n;
            }
        } else if ty.ends_with(REL_ENDNOTES)
            && let Ok(n) = parts::parse_notes(&bytes)
        {
            doc.endnotes = n;
        }
    }
    Ok(DocxFile {
        package,
        main_part,
        doc,
        edits,
    })
}

fn strip_bom(xml: &[u8]) -> &[u8] {
    xml.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(xml)
}

impl DocxFile {
    /// Writes the document to `path` (atomically). Unedited content is copied verbatim.
    pub fn save_as(&mut self, path: impl AsRef<Path>) -> Result<()> {
        let parts = self.save_parts()?;
        let refs: Vec<(&str, &[u8])> = parts
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_slice()))
            .collect();
        self.package.save_as(path, &refs)?;
        Ok(())
    }

    /// The bytes of an image referenced by relationship id.
    pub fn image_bytes(&mut self, rel_id: &str) -> Option<Vec<u8>> {
        let part = self.doc.image_parts.get(rel_id)?.clone();
        if let Some(b) = self.added_part(&part) {
            return Some(b.to_vec());
        }
        self.package.read_part(&part).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_document_opens_and_saves() {
        let mut f = blank().unwrap();
        assert_eq!(f.doc.body.len(), 1);
        assert_eq!(f.doc.styles.default_paragraph.as_deref(), Some("Normal"));
        let dir = std::env::temp_dir().join(format!("ox-blank-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("blank.docx");
        if let wp_model::Block::Para(p) = &mut f.doc.body[0] {
            p.insert_text(0, "Hello");
        }
        f.save_as(&path).unwrap();
        let again = open(&path).unwrap();
        let wp_model::Block::Para(p) = &again.doc.body[0] else {
            panic!()
        };
        assert_eq!(p.text, "Hello");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
