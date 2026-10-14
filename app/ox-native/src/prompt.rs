//! A one-line input bar under the toolbar (find, replace, hyperlink address, comment text).

use ox_display::{Canvas, GlyphCache};
use ox_fonts::FontDb;
use unicode_segmentation::UnicodeSegmentation;

use crate::ui_text::UiFont;

pub const HEIGHT_DIP: f32 = 38.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Find,
    Replace,
    Hyperlink,
    Comment,
}

#[derive(Debug, Clone, Default)]
pub struct Field {
    pub label: &'static str,
    pub text: String,
    /// Byte offset of the caret.
    pub caret: usize,
    /// Left edge and width of the text box (device px), set when drawn.
    pub x: f32,
    pub w: f32,
}

impl Field {
    fn new(label: &'static str, text: String) -> Self {
        let caret = text.len();
        Field {
            label,
            text,
            caret,
            x: 0.0,
            w: 0.0,
        }
    }
}

pub struct Prompt {
    pub kind: Kind,
    pub fields: Vec<Field>,
    pub focus: usize,
    pub match_case: bool,
    /// Feedback shown at the right ("3 of 12", "Replaced 4", …).
    pub status: String,
}

impl Prompt {
    pub fn new(kind: Kind, initial: String) -> Self {
        let fields = match kind {
            Kind::Find => vec![Field::new("Find", initial)],
            Kind::Replace => vec![
                Field::new("Find", initial),
                Field::new("Replace with", String::new()),
            ],
            Kind::Hyperlink => vec![Field::new("Link address", initial)],
            Kind::Comment => vec![Field::new("Comment", initial)],
        };
        Prompt {
            kind,
            fields,
            focus: 0,
            match_case: false,
            status: String::new(),
        }
    }

    pub fn hint(&self) -> &'static str {
        match self.kind {
            Kind::Find => {
                "Enter next \u{00b7} Shift+Enter previous \u{00b7} Alt+C match case \u{00b7} Esc close"
            }
            Kind::Replace => {
                "Enter replace \u{00b7} Alt+A replace all \u{00b7} Tab switch field \u{00b7} Esc close"
            }
            Kind::Hyperlink => {
                "Enter apply \u{00b7} empty address removes the link \u{00b7} Esc cancel"
            }
            Kind::Comment => "Enter add comment \u{00b7} Esc cancel",
        }
    }

    pub fn text(&self, i: usize) -> &str {
        self.fields.get(i).map_or("", |f| f.text.as_str())
    }

    fn field(&mut self) -> &mut Field {
        &mut self.fields[self.focus]
    }

    pub fn insert(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        let f = self.field();
        f.text.insert_str(f.caret, &s);
        f.caret += s.len();
    }

    pub fn backspace(&mut self) {
        let f = self.field();
        if let Some((i, _)) = f.text[..f.caret].grapheme_indices(true).next_back() {
            f.text.replace_range(i..f.caret, "");
            f.caret = i;
        }
    }

    pub fn delete(&mut self) {
        let f = self.field();
        if let Some(g) = f.text[f.caret..].graphemes(true).next() {
            let end = f.caret + g.len();
            f.text.replace_range(f.caret..end, "");
        }
    }

    pub fn left(&mut self) {
        let f = self.field();
        f.caret = f.text[..f.caret]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i);
    }

    pub fn right(&mut self) {
        let f = self.field();
        f.caret += f.text[f.caret..].graphemes(true).next().map_or(0, str::len);
    }

    pub fn home(&mut self) {
        self.field().caret = 0;
    }

    pub fn end(&mut self) {
        let f = self.field();
        f.caret = f.text.len();
    }

    pub fn next_field(&mut self) {
        self.focus = (self.focus + 1) % self.fields.len();
    }

    /// Focuses the field under x (device px), if any.
    pub fn click(&mut self, x: f32) {
        if let Some(i) = self.fields.iter().position(|f| x >= f.x && x <= f.x + f.w) {
            self.focus = i;
            self.end();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        c: &mut Canvas<'_>,
        db: &FontDb,
        glyphs: &mut GlyphCache,
        ui: &UiFont,
        top: f32,
        width: f32,
        s: f32,
        caret_on: bool,
    ) {
        let h = HEIGHT_DIP * s;
        c.fill_rect(0.0, top, width, h, 0xfbfbfb);
        c.fill_rect(0.0, top + h - 1.0, width, 1.0, 0xdadada);
        let size = 12.5 * s;
        let base = top + h / 2.0 + size * 0.36;
        let mut x = 12.0 * s;
        let box_w = if self.fields.len() > 1 { 220.0 } else { 360.0 } * s;
        for (i, f) in self.fields.iter_mut().enumerate() {
            ui.draw(c, db, glyphs, f.label, x, base, size, 0x404040);
            x += ui.measure(f.label, size) + 8.0 * s;
            let (bx, by, bh) = (x, top + 6.0 * s, h - 12.0 * s);
            f.x = bx;
            f.w = box_w;
            c.fill_rect(bx, by, box_w, bh, 0xffffff);
            let focused = i == self.focus;
            c.outline(bx, by, box_w, bh, if focused { 0x3a7bd5 } else { 0xc4c4c4 });
            // Scroll long text so the caret stays visible.
            let caret_px = ui.measure(&f.text[..f.caret], size);
            let shift = (caret_px - (box_w - 14.0 * s)).max(0.0);
            let mut shown = f.text.as_str();
            let mut skipped = 0.0;
            while skipped < shift && !shown.is_empty() {
                let g = shown.graphemes(true).next().unwrap_or("");
                skipped += ui.measure(g, size);
                shown = &shown[g.len()..];
            }
            let mut visible = shown.to_owned();
            while ui.measure(&visible, size) > box_w - 10.0 * s && !visible.is_empty() {
                visible.pop();
            }
            ui.draw(c, db, glyphs, &visible, bx + 5.0 * s, base, size, 0x1f1f1f);
            if focused && caret_on {
                let cx = bx + 5.0 * s + caret_px - skipped;
                c.fill_rect(cx, by + 4.0 * s, (1.2 * s).max(1.0), bh - 8.0 * s, 0x000000);
            }
            x += box_w + 16.0 * s;
        }
        if matches!(self.kind, Kind::Find | Kind::Replace) {
            let label = if self.match_case {
                "[x] Match case"
            } else {
                "[ ] Match case"
            };
            ui.draw(c, db, glyphs, label, x, base, size * 0.95, 0x404040);
            x += ui.measure(label, size * 0.95) + 16.0 * s;
        }
        let status = if self.status.is_empty() {
            self.hint().to_owned()
        } else {
            format!("{}    {}", self.status, self.hint())
        };
        let mut st = status;
        while ui.measure(&st, size * 0.9) > width - x - 12.0 * s && !st.is_empty() {
            st.pop();
        }
        ui.draw(c, db, glyphs, &st, x, base, size * 0.9, 0x707070);
    }
}
