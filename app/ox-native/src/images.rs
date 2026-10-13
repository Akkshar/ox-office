//! Decoded and scaled pictures for on-screen drawing.

use std::collections::HashMap;
use std::sync::Arc;

use image::RgbaImage;
use image::imageops::FilterType;
use ox_display::{Bitmap, ImageProvider};
use wp_docx::DocxFile;

const MAX_SCALED: usize = 64;

#[derive(Default)]
pub struct ImageCache {
    decoded: HashMap<String, Option<Arc<RgbaImage>>>,
    scaled: HashMap<(String, u32, u32), Bitmap>,
}

impl ImageCache {
    pub fn clear(&mut self) {
        self.decoded.clear();
        self.scaled.clear();
    }
}

/// Borrows the cache plus the open file (for reading image parts) while drawing.
pub struct Images<'a> {
    pub cache: &'a mut ImageCache,
    pub file: &'a mut DocxFile,
}

impl ImageProvider for Images<'_> {
    fn bitmap(&mut self, key: &str, width: u32, height: u32) -> Option<&Bitmap> {
        if key.is_empty() || width == 0 || height == 0 || width > 8192 || height > 8192 {
            return None;
        }
        let k = (key.to_owned(), width, height);
        if !self.cache.scaled.contains_key(&k) {
            let file = &mut *self.file;
            let src = self
                .cache
                .decoded
                .entry(key.to_owned())
                .or_insert_with(|| {
                    let bytes = file.image_bytes(key)?;
                    image::load_from_memory(&bytes)
                        .ok()
                        .map(|i| Arc::new(i.into_rgba8()))
                })
                .clone()?;
            let resized = image::imageops::resize(&*src, width, height, FilterType::Triangle);
            let mut pixels = Vec::with_capacity((width * height) as usize);
            let mut alpha = Vec::with_capacity((width * height) as usize);
            for p in resized.pixels() {
                let [r, g, b, a] = p.0;
                pixels.push((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b));
                alpha.push(a);
            }
            if self.cache.scaled.len() >= MAX_SCALED {
                self.cache.scaled.clear();
            }
            self.cache.scaled.insert(
                k.clone(),
                Bitmap {
                    width,
                    height,
                    pixels,
                    alpha,
                },
            );
        }
        self.cache.scaled.get(&k)
    }
}
