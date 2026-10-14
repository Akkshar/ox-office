//! The formatting toolbar: a strip of buttons drawn with the document renderer. Dropdowns
//! (style, font, size, colours, spacing) open native popup menus.

use ox_display::{Canvas, GlyphCache};
use ox_fonts::FontDb;
use wp_model::Align;

use crate::ui_text::UiFont;

pub const HEIGHT_DIP: f32 = 40.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Style,
    Font,
    Size,
    Grow,
    Shrink,
    Bold,
    Italic,
    Underline,
    Strike,
    Superscript,
    Subscript,
    Color,
    Highlight,
    AlignLeft,
    AlignCenter,
    AlignRight,
    Justify,
    Bullets,
    Numbering,
    IndentLess,
    IndentMore,
    LineSpacing,
    Picture,
    Clear,
}

use Tool::*;

/// Toolbar items in order; `None` is a separator. Widths in DIPs.
const ITEMS: &[(Option<Tool>, f32)] = &[
    (Some(Style), 124.0),
    (Some(Font), 150.0),
    (Some(Size), 50.0),
    (Some(Grow), 30.0),
    (Some(Shrink), 30.0),
    (None, 12.0),
    (Some(Bold), 30.0),
    (Some(Italic), 30.0),
    (Some(Underline), 30.0),
    (Some(Strike), 30.0),
    (Some(Superscript), 30.0),
    (Some(Subscript), 30.0),
    (Some(Color), 34.0),
    (Some(Highlight), 34.0),
    (None, 12.0),
    (Some(AlignLeft), 30.0),
    (Some(AlignCenter), 30.0),
    (Some(AlignRight), 30.0),
    (Some(Justify), 30.0),
    (None, 12.0),
    (Some(Bullets), 30.0),
    (Some(Numbering), 30.0),
    (Some(IndentLess), 30.0),
    (Some(IndentMore), 30.0),
    (Some(LineSpacing), 34.0),
    (None, 12.0),
    (Some(Picture), 70.0),
    (Some(Clear), 48.0),
];

pub fn tooltip(t: Tool) -> &'static str {
    match t {
        Style => "Paragraph style",
        Font => "Font",
        Size => "Font size",
        Grow => "Increase font size (Ctrl+])",
        Shrink => "Decrease font size (Ctrl+[)",
        Bold => "Bold (Ctrl+B)",
        Italic => "Italic (Ctrl+I)",
        Underline => "Underline (Ctrl+U)",
        Strike => "Strikethrough",
        Superscript => "Superscript",
        Subscript => "Subscript",
        Color => "Font colour",
        Highlight => "Text highlight colour",
        AlignLeft => "Align left (Ctrl+L)",
        AlignCenter => "Center (Ctrl+E)",
        AlignRight => "Align right (Ctrl+R)",
        Justify => "Justify (Ctrl+J)",
        Bullets => "Bullets (Ctrl+Shift+L)",
        Numbering => "Numbering",
        IndentLess => "Decrease indent",
        IndentMore => "Increase indent",
        LineSpacing => "Line spacing",
        Picture => "Insert picture",
        Clear => "Clear formatting (Ctrl+Space)",
    }
}

pub struct Button {
    pub tool: Tool,
    pub x: f32,
    pub w: f32,
}

pub fn layout(scale: f32) -> Vec<Button> {
    let mut x = 8.0 * scale;
    let mut out = Vec::new();
    for &(tool, w) in ITEMS {
        if let Some(tool) = tool {
            out.push(Button {
                tool,
                x,
                w: (w - 2.0) * scale,
            });
        }
        x += w * scale;
    }
    out
}

pub fn hit(buttons: &[Button], x: f32, y: f32, scale: f32) -> Option<Tool> {
    (y >= 4.0 * scale && y <= (HEIGHT_DIP - 4.0) * scale)
        .then(|| {
            buttons
                .iter()
                .find(|b| x >= b.x && x < b.x + b.w)
                .map(|b| b.tool)
        })
        .flatten()
}

/// What the toolbar shows for the text at the caret.
#[derive(Debug, Clone, Default)]
pub struct State {
    pub style: String,
    pub font: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub superscript: bool,
    pub subscript: bool,
    pub color: u32,
    pub align: Option<Align>,
    pub bullets: bool,
    pub numbering: bool,
}

impl State {
    fn pressed(&self, t: Tool) -> bool {
        match t {
            Bold => self.bold,
            Italic => self.italic,
            Underline => self.underline,
            Strike => self.strike,
            Superscript => self.superscript,
            Subscript => self.subscript,
            AlignLeft => matches!(self.align, Some(Align::Left) | None),
            AlignCenter => self.align == Some(Align::Center),
            AlignRight => self.align == Some(Align::Right),
            Justify => self.align == Some(Align::Justify),
            Bullets => self.bullets,
            Numbering => self.numbering,
            _ => false,
        }
    }
}

pub struct UiFonts {
    pub regular: UiFont,
    pub bold: UiFont,
    pub italic: UiFont,
}

const BG: u32 = 0xf7f7f7;
const BORDER: u32 = 0xdadada;
const HOVER: u32 = 0xe3e3e3;
const PRESSED: u32 = 0xcfe3f7;
const PRESSED_EDGE: u32 = 0x8ab8e6;
const INK: u32 = 0x262626;

/// Draws a little horizontal-lines icon (alignment, lists).
fn lines(c: &mut Canvas<'_>, x: f32, y: f32, s: f32, rows: &[(f32, f32)]) {
    for (i, (off, w)) in rows.iter().enumerate() {
        c.fill_rect(
            x + off * s,
            y + (i as f32 * 4.0) * s,
            w * s,
            (1.4 * s).max(1.0),
            INK,
        );
    }
}

fn triangle(c: &mut Canvas<'_>, x: f32, y: f32, s: f32, right: bool) {
    for i in 0..5 {
        let h = (5 - i) as f32 * 1.6 * s;
        let xx = if right {
            x + i as f32 * s
        } else {
            x + (4 - i) as f32 * s
        };
        c.fill_rect(xx, y + (8.0 * s - h) / 2.0, s.max(1.0), h, INK);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    c: &mut Canvas<'_>,
    db: &FontDb,
    glyphs: &mut GlyphCache,
    ui: &UiFonts,
    buttons: &[Button],
    st: &State,
    hover: Option<Tool>,
    width: f32,
    s: f32,
) {
    let h = HEIGHT_DIP * s;
    c.fill_rect(0.0, 0.0, width, h, BG);
    c.fill_rect(0.0, h - 1.0, width, 1.0, BORDER);
    let size = 12.5 * s;
    let (top, bh) = (5.0 * s, (HEIGHT_DIP - 10.0) * s);
    let base = top + bh / 2.0 + size * 0.36;
    for b in buttons {
        let (x, w) = (b.x, b.w);
        let cx = x + w / 2.0;
        let is_box = matches!(b.tool, Style | Font | Size);
        if is_box {
            c.fill_rect(x, top, w, bh, 0xffffff);
            c.outline(
                x,
                top,
                w,
                bh,
                if hover == Some(b.tool) {
                    0x7a7a7a
                } else {
                    0xc4c4c4
                },
            );
            let text = match b.tool {
                Style => st.style.clone(),
                Font => st.font.clone(),
                _ => {
                    if st.size.fract().abs() < 0.01 {
                        format!("{:.0}", st.size)
                    } else {
                        format!("{:.1}", st.size)
                    }
                }
            };
            // Truncate to fit, leaving room for the arrow.
            let room = w - 22.0 * s;
            let mut t = text;
            while ui.regular.measure(&t, size) > room && t.chars().count() > 1 {
                t.pop();
            }
            ui.regular
                .draw(c, db, glyphs, &t, x + 6.0 * s, base, size, INK);
            // Dropdown arrow, drawn as a small downward triangle.
            let (ax, ay) = (x + w - 14.0 * s, top + bh / 2.0 - 2.0 * s);
            for i in 0..4 {
                let i = i as f32;
                c.fill_rect(
                    ax + i * s,
                    ay + i * s,
                    (8.0 - 2.0 * i) * s,
                    s.max(1.0),
                    0x606060,
                );
            }
            continue;
        }
        if st.pressed(b.tool) {
            c.fill_rect(x, top, w, bh, PRESSED);
            c.outline(x, top, w, bh, PRESSED_EDGE);
        } else if hover == Some(b.tool) {
            c.fill_rect(x, top, w, bh, HOVER);
        }
        let label = |c: &mut Canvas<'_>, glyphs: &mut GlyphCache, f: &UiFont, t: &str, sz: f32| {
            let tw = f.measure(t, sz);
            f.draw(c, db, glyphs, t, cx - tw / 2.0, base, sz, INK);
            tw
        };
        let icon_x = cx - 7.0 * s;
        let icon_y = top + bh / 2.0 - 6.0 * s;
        match b.tool {
            Bold => {
                label(c, glyphs, &ui.bold, "B", size * 1.1);
            }
            Italic => {
                label(c, glyphs, &ui.italic, "I", size * 1.1);
            }
            Underline => {
                let tw = label(c, glyphs, &ui.regular, "U", size * 1.1);
                c.fill_rect(cx - tw / 2.0, base + 2.0 * s, tw, s.max(1.0), INK);
            }
            Strike => {
                let tw = label(c, glyphs, &ui.regular, "S", size * 1.1);
                c.fill_rect(
                    cx - tw / 2.0 - s,
                    base - size * 0.35,
                    tw + 2.0 * s,
                    s.max(1.0),
                    INK,
                );
            }
            Superscript => {
                label(c, glyphs, &ui.regular, "x\u{00b2}", size);
            }
            Subscript => {
                label(c, glyphs, &ui.regular, "x\u{2082}", size);
            }
            Grow => {
                label(c, glyphs, &ui.regular, "A+", size);
            }
            Shrink => {
                label(c, glyphs, &ui.regular, "A\u{2212}", size);
            }
            Color => {
                let tw = label(c, glyphs, &ui.regular, "A", size * 1.1);
                c.fill_rect(
                    cx - tw / 2.0 - 2.0 * s,
                    base + 2.0 * s,
                    tw + 4.0 * s,
                    3.0 * s,
                    st.color,
                );
            }
            Highlight => {
                let tw = label(c, glyphs, &ui.regular, "ab", size);
                c.fill_rect(
                    cx - tw / 2.0 - 2.0 * s,
                    base + 2.0 * s,
                    tw + 4.0 * s,
                    3.0 * s,
                    0xffff00,
                );
            }
            AlignLeft => lines(
                c,
                icon_x,
                icon_y,
                s,
                &[(0.0, 14.0), (0.0, 9.0), (0.0, 14.0), (0.0, 7.0)],
            ),
            AlignCenter => lines(
                c,
                icon_x,
                icon_y,
                s,
                &[(0.0, 14.0), (2.5, 9.0), (0.0, 14.0), (3.5, 7.0)],
            ),
            AlignRight => lines(
                c,
                icon_x,
                icon_y,
                s,
                &[(0.0, 14.0), (5.0, 9.0), (0.0, 14.0), (7.0, 7.0)],
            ),
            Justify => lines(
                c,
                icon_x,
                icon_y,
                s,
                &[(0.0, 14.0), (0.0, 14.0), (0.0, 14.0), (0.0, 14.0)],
            ),
            Bullets => {
                for i in 0..3 {
                    let y = icon_y + i as f32 * 5.0 * s;
                    c.fill_rect(icon_x, y, 2.5 * s, 2.5 * s, INK);
                    c.fill_rect(
                        icon_x + 5.0 * s,
                        y + 0.5 * s,
                        10.0 * s,
                        (1.4 * s).max(1.0),
                        INK,
                    );
                }
            }
            Numbering => {
                for (i, n) in ["1", "2", "3"].iter().enumerate() {
                    let y = icon_y + i as f32 * 5.0 * s;
                    ui.regular.draw(
                        c,
                        db,
                        glyphs,
                        n,
                        icon_x - 1.0 * s,
                        y + 3.5 * s,
                        6.5 * s,
                        INK,
                    );
                    c.fill_rect(
                        icon_x + 5.0 * s,
                        y + 0.5 * s,
                        10.0 * s,
                        (1.4 * s).max(1.0),
                        INK,
                    );
                }
            }
            IndentMore | IndentLess => {
                lines(
                    c,
                    icon_x,
                    icon_y,
                    s,
                    &[(0.0, 15.0), (7.0, 8.0), (7.0, 8.0), (0.0, 15.0)],
                );
                triangle(c, icon_x, icon_y + 2.5 * s, s, b.tool == IndentMore);
            }
            LineSpacing => {
                lines(
                    c,
                    icon_x + 4.0 * s,
                    icon_y,
                    s,
                    &[(0.0, 10.0), (0.0, 10.0), (0.0, 10.0), (0.0, 10.0)],
                );
                c.fill_rect(icon_x, icon_y, s.max(1.0), 13.0 * s, INK);
                c.fill_rect(icon_x - 1.5 * s, icon_y, 4.0 * s, s.max(1.0), INK);
                c.fill_rect(
                    icon_x - 1.5 * s,
                    icon_y + 12.0 * s,
                    4.0 * s,
                    s.max(1.0),
                    INK,
                );
            }
            Picture => {
                // A tiny landscape: frame, sun, hill.
                let (px, py) = (x + 7.0 * s, icon_y - 1.0 * s);
                c.outline(px, py, 16.0 * s, 13.0 * s, INK);
                c.fill_rect(px + 10.0 * s, py + 3.0 * s, 3.0 * s, 3.0 * s, 0xd08a00);
                for i in 0..6 {
                    c.fill_rect(
                        px + 2.0 * s + i as f32 * 1.5 * s,
                        py + (11.0 - i as f32 * 0.9) * s,
                        1.5 * s,
                        (i as f32 * 0.9 + 1.0) * s,
                        0x3a7a3a,
                    );
                }
                ui.regular.draw(
                    c,
                    db,
                    glyphs,
                    "Picture",
                    px + 20.0 * s,
                    base,
                    size * 0.95,
                    INK,
                );
            }
            Clear => {
                label(c, glyphs, &ui.regular, "Clear", size * 0.95);
            }
            Style | Font | Size => {}
        }
    }
}
