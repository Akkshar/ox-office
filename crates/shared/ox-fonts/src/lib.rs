//! Font discovery, Word-style substitution and fallback, metric-compatible font mapping.
//!
//! M0: load a face from bytes or from the Windows font directory, and read the vertical metrics
//! that line-height rules need. Discovery via fontique and the substitution chain come in M1.

use std::path::Path;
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
        Ok(FontFace {
            data: Arc::new(data),
            index,
            metrics,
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
}
