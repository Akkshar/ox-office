//! OPC packaging (ECMA-376 Part 2): zip, `[Content_Types].xml`, relationships, lazy part reads.
//!
//! Part names are absolute (`/word/document.xml`) and compared ASCII-case-insensitively, as OPC
//! requires. The package is held in memory (the source file is not kept open, so it can be
//! overwritten on save). Parts are inflated only when asked for. Saving copies every untouched
//! part's compressed bytes verbatim and writes atomically (temp file + rename).

use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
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
    #[error("{0} has the wrong root element")]
    WrongRoot(String),
    #[error("missing part {0}")]
    MissingPart(String),
    #[error("part {0} is too large")]
    PartTooLarge(String),
    #[error("package has no main document relationship")]
    NoMainDocument,
}

/// Largest part that is read, after inflating.
const MAX_PART: u64 = 512 << 20;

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
    archive: zip::ZipArchive<Cursor<Vec<u8>>>,
    /// lowercase part name -> zip entry index
    entries: HashMap<String, usize>,
    content_types: ContentTypes,
}

impl Package {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_bytes(std::fs::read(path)?)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        let len = bytes.len() as u64;
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
        // Saving copies every entry, so one that can't be copied must stop the opening.
        for i in 0..archive.len() {
            let file = archive.by_index_raw(i)?;
            file.name()?;
            if file.encrypted() {
                return Err(zip::result::ZipError::UnsupportedArchive("an encrypted entry").into());
            }
            let end = file
                .data_start()
                .and_then(|s| s.checked_add(file.compressed_size()));
            if end.is_none_or(|end| end > len) {
                return Err(
                    zip::result::ZipError::InvalidArchive("entry is cut off".into()).into(),
                );
            }
        }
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
        if file.size() > MAX_PART {
            return Err(Error::PartTooLarge(part.to_owned()));
        }
        // The size is only a claim, so reserve little and let the data prove it.
        let mut buf = Vec::with_capacity(file.size().min(1 << 20) as usize);
        file.read_to_end(&mut buf)?;
        Ok(buf)
    }

    /// Writes the package to `path`, replacing the given parts (absolute part names) and copying
    /// every other part's compressed bytes unchanged. Replacements for parts that don't exist
    /// are added. The write is atomic: a temp file in the same directory, then a rename.
    pub fn save_as(
        &mut self,
        path: impl AsRef<Path>,
        replacements: &[(&str, &[u8])],
    ) -> Result<()> {
        let path = path.as_ref();
        let bytes = self.to_bytes(replacements)?;
        let tmp = path.with_file_name(format!(
            ".{}.ox-tmp",
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        if let Err(e) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }

    /// Serialises the package with `replacements` applied (see [`Package::save_as`]).
    pub fn to_bytes(&mut self, replacements: &[(&str, &[u8])]) -> Result<Vec<u8>> {
        let deflated = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let replaced = |name: &str| {
            replacements
                .iter()
                .find(|(p, _)| {
                    p.trim_start_matches('/')
                        .eq_ignore_ascii_case(name.trim_start_matches('/'))
                })
                .map(|(_, b)| *b)
        };
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let mut written = Vec::new();
        for i in 0..self.archive.len() {
            let file = self.archive.by_index_raw(i)?;
            let name = file.name()?.into_owned();
            if let Some(data) = replaced(&name) {
                drop(file);
                w.start_file(name.clone(), deflated)?;
                w.write_all(data)?;
            } else {
                w.raw_copy_file(file)?;
            }
            written.push(name);
        }
        for (part, data) in replacements {
            let name = part.trim_start_matches('/');
            if !written
                .iter()
                .any(|n| n.trim_start_matches('/').eq_ignore_ascii_case(name))
            {
                w.start_file(name, deflated)?;
                w.write_all(data)?;
            }
        }
        Ok(w.finish()?.into_inner())
    }

    /// Builds a new package from `(part name, bytes)` pairs, e.g. a blank document template.
    pub fn build(parts: &[(&str, &[u8])]) -> Result<Self> {
        let deflated = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in parts {
            w.start_file(name.trim_start_matches('/'), deflated)?;
            w.write_all(data)?;
        }
        Self::from_bytes(w.finish()?.into_inner())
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
        for_each_element(&xml, &rels_part, "Relationships", |name, attrs| {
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
        for_each_element(&xml, PART, "Types", |name, attrs| match name {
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
/// The part has to be one element called `root`: that is where a save adds entries.
fn for_each_element(
    xml: &[u8],
    part: &str,
    root: &str,
    mut f: impl FnMut(&str, &[Attribute<'_>]),
) -> Result<()> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let err = |e: quick_xml::Error| Error::Xml {
        part: part.to_owned(),
        source: e,
    };
    // Elements that are still open, and whether there was any.
    let (mut open, mut any) = (0usize, false);
    loop {
        let event = reader.read_event().map_err(err)?;
        if let Event::Start(e) | Event::Empty(e) = &event
            && open == 0
            && (any || e.local_name().into_inner() != root)
        {
            return Err(Error::WrongRoot(part.to_owned()));
        }
        match &event {
            Event::Start(_) => open += 1,
            Event::End(_) => open = open.saturating_sub(1),
            _ => {}
        }
        match event {
            Event::Start(e) | Event::Empty(e) => {
                any = true;
                let attrs: Vec<Attribute<'_>> = e.attributes().filter_map(|a| a.ok()).collect();
                f(e.local_name().into_inner(), &attrs);
            }
            Event::Eof if open > 0 || !any => {
                let missing = quick_xml::errors::IllFormedError::MissingEndTag(part.to_owned());
                return Err(err(missing.into()));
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
    fn save_replaces_one_part_and_copies_the_rest() {
        let ct = br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/></Types>"#;
        let mut pkg = Package::build(&[
            ("[Content_Types].xml", ct),
            ("/a.xml", b"<a/>"),
            ("/b.xml", b"<b/>"),
        ])
        .unwrap();
        let bytes = pkg
            .to_bytes(&[("/B.xml", b"<b2/>"), ("/c.xml", b"<c/>")])
            .unwrap();
        let mut again = Package::from_bytes(bytes).unwrap();
        assert_eq!(again.read_part("/a.xml").unwrap(), b"<a/>");
        assert_eq!(again.read_part("/b.xml").unwrap(), b"<b2/>");
        assert_eq!(again.read_part("/c.xml").unwrap(), b"<c/>");
        assert_eq!(again.content_types().of("/a.xml"), Some("application/xml"));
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
