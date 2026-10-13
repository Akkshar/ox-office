//! Text itemisation, shaping, bidi and segmentation primitives (no app-specific line policy).
//!
//! M0: harfrust shaping of single-font LTR text. Itemisation by script, font and bidi level
//! comes in M1.

use std::sync::Arc;

use harfrust::{Buffer, Feature, Font, ShapeOptions, ShaperFont, Tag};
use ox_fonts::FontFace;

/// One shaped glyph. Advances and offsets are in font units; `cluster` is a UTF-8 byte offset
/// into the shaped text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShapedGlyph {
    pub id: u32,
    pub cluster: u32,
    pub advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
}

/// A face prepared for shaping. Shareable across threads; each thread opens a [`ShapeSession`].
pub struct Shaper {
    font: Font,
    features: Vec<Feature>,
}

impl Shaper {
    /// Uses Word's defaults: no kerning or ligatures unless the document asks for them
    /// (`w:kern`, `w14:ligatures`). Required complex-script features stay on.
    pub fn word_defaults(face: &FontFace) -> Self {
        let data: Arc<dyn AsRef<[u8]> + Send + Sync> = face.data().clone();
        let font = Font::new(data, face.index()).expect("face validated by ox-fonts");
        let off = |tag: &[u8; 4]| Feature::new(Tag::new(tag), 0, ..);
        Shaper {
            font,
            features: vec![off(b"kern"), off(b"liga"), off(b"clig"), off(b"calt")],
        }
    }

    pub fn session(&self) -> ShapeSession<'_> {
        ShapeSession {
            shaper: ShaperFont::new(&self.font),
            features: &self.features,
            buffer: Some(Buffer::new()),
        }
    }
}

/// One [`Shaper`] per loaded face, indexed by [`ox_fonts::FaceId`]. Create shapers on the main
/// thread with [`ShaperCache::ensure`]; shaping afterwards only needs `&ShaperCache`, so it can
/// run in parallel.
#[derive(Default)]
pub struct ShaperCache {
    shapers: Vec<Option<Shaper>>,
}

impl ShaperCache {
    pub fn ensure(&mut self, db: &ox_fonts::FontDb, id: ox_fonts::FaceId) {
        let i = id.0 as usize;
        if self.shapers.len() <= i {
            self.shapers.resize_with(i + 1, || None);
        }
        if self.shapers[i].is_none() {
            self.shapers[i] = Some(Shaper::word_defaults(db.face(id)));
        }
    }

    /// Panics if [`ShaperCache::ensure`] wasn't called for `id`.
    pub fn get(&self, id: ox_fonts::FaceId) -> &Shaper {
        self.shapers[id.0 as usize]
            .as_ref()
            .expect("shaper not prepared for face")
    }
}

/// Per-thread shaping state that reuses its buffer between calls.
pub struct ShapeSession<'a> {
    shaper: ShaperFont<'a, 'a>,
    features: &'a [Feature],
    buffer: Option<Buffer>,
}

impl ShapeSession<'_> {
    /// Shapes `text` and appends the glyphs to `out`.
    pub fn shape(&mut self, text: &str, out: &mut Vec<ShapedGlyph>) {
        if text.is_empty() {
            return;
        }
        let mut buf = self.buffer.take().unwrap_or_default();
        buf.clear();
        buf.push_str(text);
        buf.guess_segment_properties();
        harfrust::shape(
            &self.shaper,
            &mut buf,
            ShapeOptions::new().features(self.features),
        )
        .expect("direction set by guess_segment_properties");
        out.extend(
            buf.glyph_infos()
                .iter()
                .zip(buf.glyph_positions())
                .map(|(i, p)| ShapedGlyph {
                    id: i.glyph_id,
                    cluster: i.cluster,
                    advance: p.x_advance,
                    x_offset: p.x_offset,
                    y_offset: p.y_offset,
                }),
        );
        self.buffer = Some(buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_calibri_without_ligatures() {
        let Ok(face) = FontFace::system("calibri.ttf") else {
            return;
        }; // not on this machine
        let shaper = Shaper::word_defaults(&face);
        let mut s = shaper.session();
        let mut out = Vec::new();
        s.shape("office", &mut out);
        // With liga off, "ffi" stays three glyphs.
        assert_eq!(out.len(), 6);
        assert_eq!(
            out.iter().map(|g| g.cluster).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 5]
        );
        assert!(out.iter().all(|g| g.advance > 0));
    }
}
