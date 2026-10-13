//! PDF backend: writes display pages with krilla. Fonts are embedded (subset) and text stays
//! selectable/searchable via each glyph's source text range.

use std::collections::HashMap;

use krilla::Document;
use krilla::color::rgb;
use krilla::geom::{PathBuilder, Point, Rect, Size, Transform};
use krilla::image::Image;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::Fill;
use krilla::text::{Font, GlyphId, KrillaGlyph};
use ox_fonts::{FaceId, FontDb};

use crate::{DisplayPage, Item};

fn fill(color: u32) -> Fill {
    Fill {
        paint: rgb::Color::new((color >> 16) as u8, (color >> 8) as u8, color as u8).into(),
        opacity: NormalizedF32::ONE,
        rule: Default::default(),
    }
}

fn load_image(bytes: Vec<u8>) -> Option<Image> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        return Image::from_png(bytes.into(), true).ok();
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        return Image::from_jpeg(bytes.into(), true).ok();
    }
    if bytes.starts_with(b"GIF8") {
        return Image::from_gif(bytes.into(), true).ok();
    }
    let rgba = image::load_from_memory(&bytes).ok()?.into_rgba8();
    let (w, h) = rgba.dimensions();
    Some(Image::from_rgba8(rgba.into_raw(), w, h))
}

/// Writes `pages` to a PDF. `images` returns the encoded bytes for an image key.
pub fn export(
    pages: impl IntoIterator<Item = DisplayPage>,
    db: &FontDb,
    images: &mut dyn FnMut(&str) -> Option<Vec<u8>>,
) -> Result<Vec<u8>, String> {
    let mut doc = Document::new();
    let mut fonts: HashMap<FaceId, Option<Font>> = HashMap::new();
    let mut image_cache: HashMap<String, Option<Image>> = HashMap::new();

    for page in pages {
        let settings = PageSettings::from_wh(page.width.max(1.0), page.height.max(1.0))
            .ok_or("invalid page size")?;
        let mut p = doc.start_page_with(settings);
        let mut s = p.surface();
        for item in &page.items {
            match item {
                Item::Rect { x, y, w, h, color } => {
                    let Some(rect) = Rect::from_xywh(*x, *y, w.max(0.1), h.max(0.1)) else {
                        continue;
                    };
                    let mut pb = PathBuilder::new();
                    pb.push_rect(rect);
                    if let Some(path) = pb.finish() {
                        s.set_fill(Some(fill(*color)));
                        s.draw_path(&path);
                    }
                }
                Item::Glyphs(run) => {
                    if run.glyphs.is_empty() {
                        continue;
                    }
                    let font = fonts
                        .entry(run.face)
                        .or_insert_with(|| {
                            let face = db.face(run.face);
                            Font::new(face.data().clone().into(), face.index())
                        })
                        .clone();
                    let Some(font) = font else { continue };
                    // krilla advances are normalised by font size; derive them from our absolute
                    // positions so placement (incl. justification and tabs) is exact.
                    let n = run.glyphs.len();
                    let glyphs: Vec<KrillaGlyph> = (0..n)
                        .map(|i| {
                            let g = run.glyphs[i];
                            let next_x = if i + 1 < n { run.glyphs[i + 1].x } else { g.x };
                            KrillaGlyph::new(
                                GlyphId::new(g.id),
                                (next_x - g.x) / run.size,
                                0.0,
                                -g.y / run.size,
                                0.0,
                                run.ranges[i].clone(),
                                None,
                            )
                        })
                        .collect();
                    s.set_fill(Some(fill(run.color)));
                    let start = Point::from_xy(run.x + run.glyphs[0].x, run.baseline);
                    s.draw_glyphs(start, &glyphs, font, &run.text, run.size, false);
                }
                Item::Image { key, x, y, w, h } => {
                    let img = image_cache
                        .entry(key.clone())
                        .or_insert_with(|| images(key).and_then(load_image));
                    let (Some(img), Some(size)) = (img.clone(), Size::from_wh(*w, *h)) else {
                        continue;
                    };
                    s.push_transform(&Transform::from_translate(*x, *y));
                    s.draw_image(img, size);
                    s.pop();
                }
            }
        }
        s.finish();
        p.finish();
    }
    doc.finish().map_err(|e| format!("{e:?}"))
}
