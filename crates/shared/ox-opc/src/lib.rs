//! OPC packaging (ECMA-376 Part 2): zip, `[Content_Types].xml`, relationships, lazy part reads.
//!
//! Part names are absolute (`/word/document.xml`) and compared ASCII-case-insensitively, as OPC
//! requires. Parts are read only when asked for. Later: raw passthrough of untouched parts and
//! atomic save.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use quick_xml::XmlVersion;
use quick_xml::events::Event;
use quick_xml::events::attributes::Attribute;

pub const REL_OFFICE_DOCUMENT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
/// ISO 29500 Strict uses a different relationship namespace.
pub const REL_OFFICE_DOCUMENT_STRICT: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("zip: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("xml in {part}: {source}")]
    Xml {
        part: String,
        source: quick_xml::Error,
    },
    #[error("missing part {0}")]
    MissingPart(String),
    #[error("package has no main document relationship")]
    NoMainDocument,
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relationship {
    pub id: String,
    pub rel_type: String,
    /// Resolved absolute part name for internal targets, or the raw URI for external ones.
    pub target: String,
    pub external: bool,
}

#[derive(Debug, Default)]
pub struct ContentTypes {
    defaults: HashMap<String, String>,  // lowercase extension -> type
    overrides: HashMap<String, String>, // lowercase part name -> type
}

impl ContentTypes {
    pub fn of(&self, part: &str) -> Option<&str> {
        let key = part.to_ascii_lowercase();
        self.overrides
            .get(&key)
            .or_else(|| {
                key.rsplit_once('.')
                    .and_then(|(_, ext)| self.defaults.get(ext))
            })
            .map(String::as_str)
    }
}

pub struct Package {
    archive: zip::ZipArchive<BufReader<File>>,
    /// lowercase part name -> zip entry index
    entries: HashMap<String, usize>,
    content_types: ContentTypes,
}

impl Package {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let archive = zip::ZipArchive::new(BufReader::new(File::open(path)?))?;
        let entries = (0..archive.len())
            .filter_map(|i| {
                let name = archive.name_for_index(i)?.ok()?;
                Some((
                    format!("/{}", name.trim_start_matches('/')).to_ascii_lowercase(),
                    i,
                ))
            })
            .collect();
        let mut pkg = Package {
            archive,
            entries,
            content_types: ContentTypes::default(),
        };
        pkg.content_types = pkg.read_content_types()?;
        Ok(pkg)
    }

    pub fn content_types(&self) -> &ContentTypes {
        &self.content_types
    }

    pub fn has_part(&self, part: &str) -> bool {
        self.entries.contains_key(&part.to_ascii_lowercase())
    }

    /// Reads and inflates one part.
    pub fn read_part(&mut self, part: &str) -> Result<Vec<u8>> {
        let &index = self
            .entries
            .get(&part.to_ascii_lowercase())
            .ok_or_else(|| Error::MissingPart(part.to_owned()))?;
        let mut file = self.archive.by_index(index)?;
        let mut buf = Vec::with_capacity(file.size() as usize);
        file.read_to_end(&mut buf)?;
        Ok(buf)
    }

    /// Relationships whose source is `source` (`"/"` for the package itself).
    pub fn relationships(&mut self, source: &str) -> Result<Vec<Relationship>> {
        let rels_part = rels_part_for(source);
        if !self.has_part(&rels_part) {
            return Ok(Vec::new());
        }
        let xml = self.read_part(&rels_part)?;
        let base = source_dir(source);
        let mut rels = Vec::new();
        for_each_element(&xml, &rels_part, |name, attrs| {
            if name == "Relationship" {
                let id = attr(attrs, "Id").unwrap_or_default();
                let rel_type = attr(attrs, "Type").unwrap_or_default();
                let target = attr(attrs, "Target").unwrap_or_default();
                let external = attr(attrs, "TargetMode").as_deref() == Some("External");
                let target = if external {
                    target
                } else {
                    resolve(&base, &target)
                };
                rels.push(Relationship {
                    id,
                    rel_type,
                    target,
                    external,
                });
            }
        })?;
        Ok(rels)
    }

    /// The part targeted by the package's officeDocument relationship (e.g. `/word/document.xml`).
    pub fn main_document(&mut self) -> Result<String> {
        self.relationships("/")?
            .into_iter()
            .find(|r| r.rel_type == REL_OFFICE_DOCUMENT || r.rel_type == REL_OFFICE_DOCUMENT_STRICT)
            .map(|r| r.target)
            .ok_or(Error::NoMainDocument)
    }

    fn read_content_types(&mut self) -> Result<ContentTypes> {
        const PART: &str = "/[Content_Types].xml";
        let xml = self.read_part(PART)?;
        let mut ct = ContentTypes::default();
        for_each_element(&xml, PART, |name, attrs| match name {
            "Default" => {
                if let (Some(ext), Some(ty)) =
                    (attr(attrs, "Extension"), attr(attrs, "ContentType"))
                {
                    ct.defaults.insert(ext.to_ascii_lowercase(), ty);
                }
            }
            "Override" => {
                if let (Some(part), Some(ty)) =
                    (attr(attrs, "PartName"), attr(attrs, "ContentType"))
                {
                    ct.overrides.insert(part.to_ascii_lowercase(), ty);
                }
            }
            _ => {}
        })?;
        Ok(ct)
    }
}

/// `/word/document.xml` -> `/word/_rels/document.xml.rels`; `/` -> `/_rels/.rels`.
fn rels_part_for(source: &str) -> String {
    match source.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("/_rels/{source}.rels"),
    }
}

/// Directory that relative targets resolve against: `/word/document.xml` -> `/word/`.
fn source_dir(source: &str) -> String {
    match source.rfind('/') {
        Some(i) => source[..=i].to_owned(),
        None => "/".to_owned(),
    }
}

/// Resolves a relative target against `base`, handling `..` and `.` segments.
fn resolve(base: &str, target: &str) -> String {
    let joined = if target.starts_with('/') {
        target.to_owned()
    } else {
        format!("{base}{target}")
    };
    let mut segs: Vec<&str> = Vec::new();
    for seg in joined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            s => segs.push(s),
        }
    }
    format!("/{}", segs.join("/"))
}

/// Calls `f(local_name, attributes)` for every start/empty element. Fine for small parts.
fn for_each_element(
    xml: &[u8],
    part: &str,
    mut f: impl FnMut(&str, &[Attribute<'_>]),
) -> Result<()> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let err = |e: quick_xml::Error| Error::Xml {
        part: part.to_owned(),
        source: e,
    };
    loop {
        match reader.read_event().map_err(err)? {
            Event::Start(e) | Event::Empty(e) => {
                let attrs: Vec<Attribute<'_>> = e.attributes().filter_map(|a| a.ok()).collect();
                f(e.local_name().into_inner(), &attrs);
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

fn attr(attrs: &[Attribute<'_>], name: &str) -> Option<String> {
    attrs
        .iter()
        .find(|a| a.key.local_name().into_inner() == name)
        .and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok())
        .map(|v| v.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rels_paths() {
        assert_eq!(rels_part_for("/"), "/_rels/.rels");
        assert_eq!(
            rels_part_for("/word/document.xml"),
            "/word/_rels/document.xml.rels"
        );
    }

    #[test]
    fn resolves_targets() {
        assert_eq!(resolve("/", "word/document.xml"), "/word/document.xml");
        assert_eq!(
            resolve("/word/", "media/image1.png"),
            "/word/media/image1.png"
        );
        assert_eq!(
            resolve("/word/", "../customXml/item1.xml"),
            "/customXml/item1.xml"
        );
        assert_eq!(resolve("/word/", "/word/styles.xml"), "/word/styles.xml");
        assert_eq!(
            resolve("/word/", "./theme/theme1.xml"),
            "/word/theme/theme1.xml"
        );
    }

    #[test]
    fn content_type_lookup_is_case_insensitive() {
        let mut ct = ContentTypes::default();
        ct.defaults.insert("xml".into(), "application/xml".into());
        ct.overrides
            .insert("/word/document.xml".into(), "doc".into());
        assert_eq!(ct.of("/WORD/Document.xml"), Some("doc"));
        assert_eq!(ct.of("/word/styles.XML"), Some("application/xml"));
        assert_eq!(ct.of("/word/media/a.png"), None);
    }
}
