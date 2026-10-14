//! Font discovery, Word-style substitution and fallback, metric-compatible font mapping.
//!
//! v0.1: [`FontDb`] maps family names to installed font files (via the Windows font registry),
//! applies Word-like substitutions for missing fonts (e.g. Aptos -> Calibri) and finds fallback
//! faces for characters the requested font lacks. Faces load lazily and get a small [`FaceId`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use skrifa::FontRef;
use skrifa::raw::TableProvider;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid font: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Raw vertical metrics in font units. Which ones Word uses is a behaviour-spec question
/// (`docs/behaviour/line-height.md`), so we keep them all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaceMetrics {
    pub units_per_em: u16,
    pub win_ascent: u16,
    pub win_descent: u16,
    pub hhea_ascender: i16,
    pub hhea_descender: i16,
    pub hhea_line_gap: i16,
    pub typo_ascender: i16,
    pub typo_descender: i16,
    pub typo_line_gap: i16,
}

/// A loaded font face. Cheap to clone: the bytes are shared.
#[derive(Clone)]
pub struct FontFace {
    data: Arc<Vec<u8>>,
    index: u32,
    pub metrics: FaceMetrics,
    /// Bit `c` is set if the face has a glyph for ASCII character `c` (fast path for coverage).
    ascii: u128,
}

impl std::fmt::Debug for FontFace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontFace")
            .field("index", &self.index)
            .field("metrics", &self.metrics)
            .finish()
    }
}

impl FontFace {
    pub fn from_bytes(data: Vec<u8>, index: u32) -> Result<Self> {
        let invalid = |e: skrifa::raw::ReadError| Error::Invalid(e.to_string());
        let font = FontRef::from_index(&data, index).map_err(invalid)?;
        let head = font.head().map_err(invalid)?;
        let hhea = font.hhea().map_err(invalid)?;
        let os2 = font.os2().ok();
        let metrics = FaceMetrics {
            units_per_em: head.units_per_em(),
            win_ascent: os2.as_ref().map_or(0, |t| t.us_win_ascent()),
            win_descent: os2.as_ref().map_or(0, |t| t.us_win_descent()),
            hhea_ascender: hhea.ascender().to_i16(),
            hhea_descender: hhea.descender().to_i16(),
            hhea_line_gap: hhea.line_gap().to_i16(),
            typo_ascender: os2.as_ref().map_or(0, |t| t.s_typo_ascender()),
            typo_descender: os2.as_ref().map_or(0, |t| t.s_typo_descender()),
            typo_line_gap: os2.as_ref().map_or(0, |t| t.s_typo_line_gap()),
        };
        let ascii = {
            use skrifa::MetadataProvider;
            let cmap = font.charmap();
            (0u8..128)
                .filter(|&c| cmap.map(c as char).is_some_and(|g| g.to_u32() != 0))
                .fold(0u128, |m, c| m | 1 << c)
        };
        Ok(FontFace {
            data: Arc::new(data),
            index,
            metrics,
            ascii,
        })
    }

    pub fn load(path: impl AsRef<Path>, index: u32) -> Result<Self> {
        Self::from_bytes(std::fs::read(path)?, index)
    }

    /// Loads a file from the Windows font directory, e.g. `system("calibri.ttf")`.
    pub fn system(file_name: &str) -> Result<Self> {
        let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
        Self::load(Path::new(&windir).join("Fonts").join(file_name), 0)
    }

    pub fn data(&self) -> &Arc<Vec<u8>> {
        &self.data
    }

    pub fn index(&self) -> u32 {
        self.index
    }

    /// A skrifa view of the face (validated at load time).
    pub fn skrifa(&self) -> FontRef<'_> {
        FontRef::from_index(&self.data, self.index).expect("validated at load")
    }

    /// Whether the face has a glyph for `c`.
    pub fn covers(&self, c: char) -> bool {
        use skrifa::MetadataProvider;
        if c.is_ascii() {
            return self.ascii & (1 << c as u32) != 0;
        }
        self.skrifa()
            .charmap()
            .map(c)
            .is_some_and(|g| g.to_u32() != 0)
    }
}

/// Index of a loaded face in a [`FontDb`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FaceId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FaceKey {
    pub bold: bool,
    pub italic: bool,
}

#[derive(Debug, Clone)]
struct FileRef {
    path: PathBuf,
    index: u32,
}

/// Installed fonts by family, plus the faces loaded so far.
pub struct FontDb {
    /// lowercase family -> style -> file
    families: HashMap<String, HashMap<FaceKey, FileRef>>,
    /// lowercase family -> display name
    display: HashMap<String, String>,
    faces: Vec<FontFace>,
    loaded: HashMap<(PathBuf, u32), FaceId>,
    resolved: HashMap<(String, FaceKey), FaceId>,
    fallback: HashMap<(char, FaceKey), Option<FaceId>>,
}

/// Word-like substitutions for fonts that are commonly missing. Tried in order.
const SUBSTITUTES: &[(&str, &[&str])] = &[
    ("aptos", &["calibri"]),
    ("aptos display", &["calibri light", "calibri"]),
    ("aptos narrow", &["arial narrow", "calibri"]),
    ("calibri", &["carlito", "arial"]),
    ("calibri light", &["calibri", "carlito"]),
    ("cambria", &["caladea", "times new roman"]),
    ("helvetica", &["arial"]),
    ("helvetica neue", &["arial"]),
    ("times", &["times new roman"]),
    ("courier", &["courier new"]),
    ("symbol", &["segoe ui symbol"]),
    ("wingdings", &["segoe ui symbol"]),
    ("ms mincho", &["yu mincho", "ms gothic"]),
    ("simsun", &["microsoft yahei"]),
];

/// Faces tried, in order, for characters the requested font doesn't have.
const FALLBACKS: &[&str] = &[
    "segoe ui",
    "segoe ui symbol",
    "segoe ui emoji",
    "cambria math",
    "microsoft yahei",
    "yu gothic",
    "malgun gothic",
    "nirmala ui",
    "leelawadee ui",
    "ebrima",
    "gadugi",
    "segoe ui historic",
    "arial",
];

const LAST_RESORT: &[&str] = &["calibri", "segoe ui", "arial"];

impl FontDb {
    /// Indexes fonts registered with Windows (machine-wide and per-user).
    pub fn system() -> Self {
        let mut db = FontDb {
            families: HashMap::new(),
            display: HashMap::new(),
            faces: Vec::new(),
            loaded: HashMap::new(),
            resolved: HashMap::new(),
            fallback: HashMap::new(),
        };
        #[cfg(windows)]
        db.index_registry();
        db
    }

    #[cfg(windows)]
    fn index_registry(&mut self) {
        use winreg::types::FromRegValue;
        let windir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
        let sys_fonts = Path::new(&windir).join("Fonts");
        let user_fonts = std::env::var_os("LOCALAPPDATA")
            .map(|d| Path::new(&d).join("Microsoft\\Windows\\Fonts"));
        let roots = [
            (winreg::HKLM, sys_fonts.clone()),
            (
                winreg::HKCU,
                user_fonts.clone().unwrap_or_else(|| sys_fonts.clone()),
            ),
        ];
        for (hive, dir) in roots {
            let Ok(key) =
                hive.open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts")
            else {
                continue;
            };
            for (name, value) in key.enum_values().flatten() {
                let Ok(file) = String::from_reg_value(&value) else {
                    continue;
                };
                let path = if Path::new(&file).is_absolute() {
                    PathBuf::from(&file)
                } else {
                    dir.join(&file)
                };
                let lower = file.to_ascii_lowercase();
                if !(lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc"))
                {
                    continue;
                }
                self.add_registry_entry(&name, path);
            }
        }
    }

    /// Parses registry names like `"Arial Bold Italic (TrueType)"` or
    /// `"Cambria & Cambria Math (TrueType)"` (one name per face in a collection).
    fn add_registry_entry(&mut self, name: &str, path: PathBuf) {
        let name = name.split(" (").next().unwrap_or(name);
        for (index, face_name) in name.split(" & ").enumerate() {
            let (family, key) = split_style(face_name.trim());
            self.display
                .entry(family.to_ascii_lowercase())
                .or_insert_with(|| family.to_owned());
            self.families
                .entry(family.to_ascii_lowercase())
                .or_default()
                .entry(key)
                .or_insert(FileRef {
                    path: path.clone(),
                    index: index as u32,
                });
        }
    }

    pub fn face(&self, id: FaceId) -> &FontFace {
        &self.faces[id.0 as usize]
    }

    pub fn faces(&self) -> &[FontFace] {
        &self.faces
    }

    /// Installed family names, sorted, for font pickers.
    pub fn family_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .display
            .values()
            .filter(|n| !n.starts_with('@'))
            .cloned()
            .collect();
        v.sort_by_key(|n| n.to_lowercase());
        v
    }

    pub fn has_family(&self, family: &str) -> bool {
        self.families.contains_key(&family.to_ascii_lowercase())
    }

    fn load(&mut self, f: &FileRef) -> Option<FaceId> {
        if let Some(&id) = self.loaded.get(&(f.path.clone(), f.index)) {
            return Some(id);
        }
        let face = FontFace::load(&f.path, f.index).ok()?;
        let id = FaceId(self.faces.len() as u16);
        self.faces.push(face);
        self.loaded.insert((f.path.clone(), f.index), id);
        Some(id)
    }

    /// Exact family match, choosing the closest style available.
    fn load_family(&mut self, family: &str, key: FaceKey) -> Option<FaceId> {
        let styles = self.families.get(family)?;
        let order = [
            key,
            FaceKey {
                bold: key.bold,
                italic: false,
            },
            FaceKey {
                bold: false,
                italic: key.italic,
            },
            FaceKey {
                bold: false,
                italic: false,
            },
        ];
        let file = order
            .iter()
            .find_map(|k| styles.get(k))
            .or_else(|| styles.values().next())?
            .clone();
        self.load(&file)
    }

    /// The face to use for `family` in the given style, after substitutions.
    pub fn resolve(&mut self, family: &str, key: FaceKey) -> FaceId {
        let lower = family.trim().to_ascii_lowercase();
        if let Some(&id) = self.resolved.get(&(lower.clone(), key)) {
            return id;
        }
        let subs = SUBSTITUTES
            .iter()
            .find(|(f, _)| *f == lower)
            .map_or(&[][..], |(_, s)| *s);
        let id = std::iter::once(lower.as_str())
            .chain(subs.iter().copied())
            .chain(LAST_RESORT.iter().copied())
            .find_map(|f| self.load_family(f, key))
            .expect("no usable system font (Calibri, Segoe UI or Arial)");
        self.resolved.insert((lower, key), id);
        id
    }

    /// A face that has a glyph for `c`, preferring the same style. `None` if nothing covers it.
    pub fn fallback_for(&mut self, c: char, key: FaceKey) -> Option<FaceId> {
        if let Some(&r) = self.fallback.get(&(c, key)) {
            return r;
        }
        let found = FALLBACKS.iter().find_map(|f| {
            let id = self.load_family(f, key)?;
            self.face(id).covers(c).then_some(id)
        });
        self.fallback.insert((c, key), found);
        found
    }
}

/// `"Arial Bold Italic"` -> (`"Arial"`, bold+italic).
fn split_style(name: &str) -> (&str, FaceKey) {
    const SUFFIXES: &[(&str, bool, bool)] = &[
        (" Bold Italic", true, true),
        (" Bold Oblique", true, true),
        (" Italic", false, true),
        (" Oblique", false, true),
        (" Bold", true, false),
        (" Regular", false, false),
    ];
    for (suffix, bold, italic) in SUFFIXES {
        if let Some(family) = name.strip_suffix(suffix) {
            return (
                family,
                FaceKey {
                    bold: *bold,
                    italic: *italic,
                },
            );
        }
    }
    (
        name,
        FaceKey {
            bold: false,
            italic: false,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_registry_style_names() {
        assert_eq!(
            split_style("Arial Bold Italic"),
            (
                "Arial",
                FaceKey {
                    bold: true,
                    italic: true
                }
            )
        );
        assert_eq!(
            split_style("Calibri Light"),
            (
                "Calibri Light",
                FaceKey {
                    bold: false,
                    italic: false
                }
            )
        );
        assert_eq!(
            split_style("Segoe UI Bold"),
            (
                "Segoe UI",
                FaceKey {
                    bold: true,
                    italic: false
                }
            )
        );
    }

    #[cfg(windows)]
    #[test]
    fn resolves_system_fonts_with_substitution() {
        let mut db = FontDb::system();
        if !db.has_family("calibri") {
            return;
        }
        let regular = db.resolve(
            "Calibri",
            FaceKey {
                bold: false,
                italic: false,
            },
        );
        let bold = db.resolve(
            "Calibri",
            FaceKey {
                bold: true,
                italic: false,
            },
        );
        assert_ne!(regular, bold);
        // A missing font falls back to something usable.
        let missing = db.resolve(
            "No Such Font 123",
            FaceKey {
                bold: false,
                italic: false,
            },
        );
        assert!(db.face(missing).covers('A'));
        // CJK falls back to a face that has it.
        if let Some(id) = db.fallback_for(
            '中',
            FaceKey {
                bold: false,
                italic: false,
            },
        ) {
            assert!(db.face(id).covers('中'));
        }
    }
}
