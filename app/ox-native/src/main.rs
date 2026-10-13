//! ox-office: a fast, native word processor for .docx files.
//!
//!     ox-office [file.docx]
//!
//! Rendering is CPU-only (ADR-004). Pages are laid out by `wp-layout`, edited through `wp-edit`
//! and saved by `wp-docx` (untouched content is written back byte-for-byte).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bench;
mod cpu;
mod images;
mod ui_text;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use muda::accelerator::Accelerator;
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use ox_display::{DisplayPage, GlyphCache};
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{
    ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, StartCause, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::{CursorIcon, Window, WindowId};
use wp_docx::DocxFile;
use wp_edit::{Change, Editor, Pos, Selection};
use wp_layout::{DocPos, Engine};

use images::{ImageCache, Images};
use ui_text::UiFont;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const APP: &str = "ox-office";
const BG: u32 = 0xe6e6e6;
const PAGE_GAP_DIP: f32 = 16.0;
const STATUS_DIP: f32 = 26.0;
const BLINK: Duration = Duration::from_millis(530);
const SELECTION: u32 = 0x3a7bd5;

enum UserEvent {
    Menu(String),
}

fn to_doc(p: Pos) -> DocPos {
    DocPos {
        block: p.block,
        offset: p.offset,
    }
}
fn to_pos(p: DocPos) -> Pos {
    Pos {
        block: p.block,
        offset: p.offset,
    }
}

struct App {
    window: Option<Arc<Window>>,
    surface: Option<cpu::CpuSurface>,
    menu: Option<Menu>,
    engine: Engine,
    file: DocxFile,
    path: Option<PathBuf>,
    editor: Editor,
    glyphs: GlyphCache,
    images: ImageCache,
    ui: UiFont,
    page_cache: HashMap<usize, Arc<DisplayPage>>,
    /// Top of each page in document pixels (at the current zoom).
    page_tops: Vec<f32>,
    doc_height: f32,
    scroll: f32,
    zoom: f32,
    words: usize,
    modifiers: ModifiersState,
    cursor: PhysicalPosition<f64>,
    dragging: bool,
    last_click: Option<(Instant, PhysicalPosition<f64>, u32)>,
    goal_x: Option<f32>,
    caret_on: bool,
    next_blink: Instant,
    status: Option<(String, Instant)>,
    clipboard: Option<arboard::Clipboard>,
    first_frame_done: bool,
}

impl App {
    fn new(mut engine: Engine, file: DocxFile, path: Option<PathBuf>) -> Self {
        let ui = UiFont::new(&mut engine.fonts);
        let mut app = App {
            window: None,
            surface: None,
            menu: None,
            engine,
            file,
            path,
            editor: Editor::new(),
            glyphs: GlyphCache::default(),
            images: ImageCache::default(),
            ui,
            page_cache: HashMap::new(),
            page_tops: Vec::new(),
            doc_height: 0.0,
            scroll: 0.0,
            zoom: 1.0,
            words: 0,
            modifiers: ModifiersState::empty(),
            cursor: PhysicalPosition::new(0.0, 0.0),
            dragging: false,
            last_click: None,
            goal_x: None,
            caret_on: true,
            next_blink: Instant::now() + BLINK,
            status: None,
            clipboard: arboard::Clipboard::new().ok(),
            first_frame_done: false,
        };
        app.after_load();
        app
    }

    // ------------------------------------------------------------ geometry

    fn scale(&self) -> f32 {
        self.window
            .as_ref()
            .map_or(1.0, |w| w.scale_factor() as f32)
    }

    /// Device pixels per point.
    fn ppt(&self) -> f32 {
        96.0 / 72.0 * self.scale() * self.zoom
    }

    fn view_size(&self) -> (f32, f32) {
        let (w, h) = self.surface.as_ref().map_or((1, 1), |s| s.size());
        (w as f32, (h as f32 - STATUS_DIP * self.scale()).max(1.0))
    }

    fn update_geometry(&mut self) {
        let ppt = self.ppt();
        let gap = PAGE_GAP_DIP * self.scale();
        let mut y = gap;
        self.page_tops.clear();
        for i in 0..self.engine.page_count() {
            self.page_tops.push(y);
            y += self.engine.page_size(i).1 * ppt + gap;
        }
        self.doc_height = y;
        self.clamp_scroll();
    }

    fn page_left(&self, page: usize) -> f32 {
        let pw = self.engine.page_size(page).0 * self.ppt();
        ((self.view_size().0 - pw) / 2.0).max(PAGE_GAP_DIP * self.scale())
    }

    fn clamp_scroll(&mut self) {
        let max = (self.doc_height - self.view_size().1).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max);
    }

    /// Screen pixel -> (page, x pt, y pt) of the nearest page.
    fn screen_to_page(&self, x: f32, y: f32) -> Option<(usize, f32, f32)> {
        if self.page_tops.is_empty() {
            return None;
        }
        let doc_y = y + self.scroll;
        let i = self
            .page_tops
            .partition_point(|&t| t <= doc_y)
            .saturating_sub(1);
        let ppt = self.ppt();
        Some((
            i,
            (x - self.page_left(i)) / ppt,
            (doc_y - self.page_tops[i]) / ppt,
        ))
    }

    // ------------------------------------------------------------ document state

    fn after_load(&mut self) {
        self.editor = Editor::new();
        self.editor.sel = Selection::caret(Editor::first_pos(&self.file.doc));
        self.engine.layout(&self.file.doc);
        self.page_cache.clear();
        self.images.clear();
        self.scroll = 0.0;
        self.words = self.file.doc.word_count();
        self.update_geometry();
        self.update_title();
    }

    fn apply(&mut self, change: Option<Change>) {
        let Some(c) = change else { return };
        self.engine
            .splice(&self.file.doc, c.start, c.old_len, c.new_len);
        self.page_cache.clear();
        self.words = self.file.doc.word_count();
        self.update_geometry();
        self.update_title();
        self.goal_x = None;
        self.ensure_caret_visible();
    }

    fn file_name(&self) -> String {
        self.path.as_ref().and_then(|p| p.file_name()).map_or_else(
            || "Untitled".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        )
    }

    fn update_title(&self) {
        if let Some(w) = &self.window {
            let dot = if self.editor.is_dirty() {
                " \u{2022}"
            } else {
                ""
            };
            w.set_title(&format!("{}{dot} \u{2014} {APP}", self.file_name()));
        }
    }

    fn flash(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    fn redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn show_caret(&mut self) {
        self.caret_on = true;
        self.next_blink = Instant::now() + BLINK;
    }

    fn ensure_caret_visible(&mut self) {
        let Some(c) = self
            .engine
            .caret(&self.file.doc, to_doc(self.editor.sel.focus))
        else {
            return;
        };
        let Some(&top) = self.page_tops.get(c.page) else {
            return;
        };
        let ppt = self.ppt();
        let (y0, y1) = (
            top + c.y * ppt - self.scroll,
            top + (c.y + c.h) * ppt - self.scroll,
        );
        let margin = 24.0 * self.scale();
        let view_h = self.view_size().1;
        if y0 < margin {
            self.scroll += y0 - margin;
        } else if y1 > view_h - margin {
            self.scroll += y1 - (view_h - margin);
        }
        self.clamp_scroll();
        if let Some(w) = &self.window {
            let x = self.page_left(c.page) + c.x * ppt;
            let y = top + c.y * ppt - self.scroll;
            w.set_ime_cursor_area(
                PhysicalPosition::new(x as f64, y.max(0.0) as f64),
                PhysicalSize::new(2.0, (c.h * ppt) as f64),
            );
        }
    }

    // ------------------------------------------------------------ dialogs and files

    fn error(&self, title: &str, msg: String) {
        let mut d = MessageDialog::new()
            .set_level(MessageLevel::Error)
            .set_title(title)
            .set_description(msg);
        if let Some(w) = &self.window {
            d = d.set_parent(&**w);
        }
        d.show();
    }

    /// Asks to save unsaved changes. Returns false if the user cancelled.
    fn confirm_discard(&mut self) -> bool {
        if !self.editor.is_dirty() {
            return true;
        }
        let mut d = MessageDialog::new()
            .set_level(MessageLevel::Warning)
            .set_title(APP)
            .set_description(format!(
                "Do you want to save the changes to {}?",
                self.file_name()
            ))
            .set_buttons(MessageButtons::YesNoCancel);
        if let Some(w) = &self.window {
            d = d.set_parent(&**w);
        }
        match d.show() {
            MessageDialogResult::Yes => self.save(false),
            MessageDialogResult::No => true,
            _ => false,
        }
    }

    fn open_path(&mut self, path: PathBuf) {
        match wp_docx::open(&path) {
            Ok(file) => {
                self.file = file;
                self.path = Some(path);
                self.after_load();
                self.flash(format!("Opened {}", self.file_name()));
            }
            Err(e) => self.error(
                "Couldn't open document",
                format!("{}\n\n{e}", path.display()),
            ),
        }
        self.redraw();
    }

    fn open_dialog(&mut self) {
        if !self.confirm_discard() {
            return;
        }
        let mut d = FileDialog::new()
            .set_title("Open")
            .add_filter("Word documents", &["docx", "docm", "dotx", "dotm"])
            .add_filter("All files", &["*"]);
        if let Some(dir) = self.path.as_ref().and_then(|p| p.parent()) {
            d = d.set_directory(dir);
        }
        if let Some(w) = &self.window {
            d = d.set_parent(&**w);
        }
        if let Some(path) = d.pick_file() {
            self.open_path(path);
        }
    }

    fn new_document(&mut self) {
        if !self.confirm_discard() {
            return;
        }
        match wp_docx::blank() {
            Ok(file) => {
                self.file = file;
                self.path = None;
                self.after_load();
            }
            Err(e) => self.error("Couldn't create document", e.to_string()),
        }
        self.redraw();
    }

    fn save_target(&self, title: &str, ext: &str, filter: &str) -> Option<PathBuf> {
        let stem = self.path.as_ref().and_then(|p| p.file_stem()).map_or_else(
            || "Document".to_owned(),
            |s| s.to_string_lossy().into_owned(),
        );
        let mut d = FileDialog::new()
            .set_title(title)
            .add_filter(filter, &[ext])
            .set_file_name(format!("{stem}.{ext}"));
        if let Some(dir) = self.path.as_ref().and_then(|p| p.parent()) {
            d = d.set_directory(dir);
        }
        if let Some(w) = &self.window {
            d = d.set_parent(&**w);
        }
        d.save_file().map(|p| {
            if p.extension().is_none() {
                p.with_extension(ext)
            } else {
                p
            }
        })
    }

    /// Saves (or Save As). Returns true if the document was saved.
    fn save(&mut self, save_as: bool) -> bool {
        let ext = self
            .path
            .as_ref()
            .and_then(|p| p.extension())
            .map_or_else(|| "docx".to_owned(), |e| e.to_string_lossy().to_lowercase());
        let target = match (&self.path, save_as) {
            (Some(p), false) => Some(p.clone()),
            _ => self.save_target("Save As", &ext, "Word document"),
        };
        let Some(path) = target else { return false };
        match self.file.save_as(&path) {
            Ok(()) => {
                self.path = Some(path);
                self.editor.mark_saved();
                self.update_title();
                self.flash(format!("Saved {}", self.file_name()));
                self.redraw();
                true
            }
            Err(e) => {
                self.error(
                    "Couldn't save document",
                    format!("{}\n\n{e}", path.display()),
                );
                false
            }
        }
    }

    fn export_pdf(&mut self) {
        let Some(path) = self.save_target("Export as PDF", "pdf", "PDF") else {
            return;
        };
        let t = Instant::now();
        let pages: Vec<DisplayPage> = (0..self.engine.page_count())
            .map(|i| self.engine.page_display(&self.file.doc, i))
            .collect();
        let n = pages.len();
        let file = &mut self.file;
        let result =
            ox_display::pdf::export(pages, &self.engine.fonts, &mut |key| file.image_bytes(key))
                .and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string()));
        match result {
            Ok(()) => self.flash(format!(
                "Exported {n} page{} to {} ({} ms)",
                if n == 1 { "" } else { "s" },
                path.file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                t.elapsed().as_millis()
            )),
            Err(e) => self.error("Couldn't export PDF", format!("{}\n\n{e}", path.display())),
        }
        self.redraw();
    }

    fn about(&self) {
        let mut d = MessageDialog::new().set_title("About ox-office").set_description(format!(
            "ox-office {}\n\nA fast, native .docx editor written in Rust.\nUnchanged parts of your documents are saved byte-for-byte.",
            env!("CARGO_PKG_VERSION")
        ));
        if let Some(w) = &self.window {
            d = d.set_parent(&**w);
        }
        d.show();
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, id: &str, event_loop: &ActiveEventLoop) {
        match id {
            "new" => self.new_document(),
            "open" => self.open_dialog(),
            "save" => {
                self.save(false);
            }
            "save_as" => {
                self.save(true);
            }
            "export_pdf" => self.export_pdf(),
            "exit" => {
                if self.confirm_discard() {
                    event_loop.exit();
                }
            }
            "undo" => {
                let c = self.editor.undo(&mut self.file.doc);
                self.apply(c);
            }
            "redo" => {
                let c = self.editor.redo(&mut self.file.doc);
                self.apply(c);
            }
            "cut" => {
                self.copy();
                if !self.editor.sel.is_empty() {
                    let c = self.editor.delete(&mut self.file.doc, false);
                    self.apply(c);
                }
            }
            "copy" => self.copy(),
            "paste" => {
                if let Some(text) = self.clipboard.as_mut().and_then(|c| c.get_text().ok()) {
                    let c = self.editor.insert(&mut self.file.doc, &text);
                    self.apply(c);
                }
            }
            "select_all" => self.editor.select_all(&self.file.doc),
            "zoom_in" => self.set_zoom(self.zoom * 1.1),
            "zoom_out" => self.set_zoom(self.zoom / 1.1),
            "zoom_reset" => self.set_zoom(1.0),
            "about" => self.about(),
            _ => {}
        }
        self.show_caret();
        self.update_title();
        self.redraw();
    }

    fn copy(&mut self) {
        if self.editor.sel.is_empty() {
            return;
        }
        let text = self.editor.selected_text(&self.file.doc);
        if let Some(c) = self.clipboard.as_mut() {
            let _ = c.set_text(text);
        }
    }

    fn set_zoom(&mut self, zoom: f32) {
        let zoom = zoom.clamp(0.25, 5.0);
        let rel = if self.doc_height > 0.0 {
            self.scroll / self.doc_height
        } else {
            0.0
        };
        self.zoom = zoom;
        self.page_cache.clear();
        self.update_geometry();
        self.scroll = rel * self.doc_height;
        self.clamp_scroll();
        self.flash(format!("Zoom {:.0}%", zoom * 100.0));
    }

    fn move_to(&mut self, to: Pos, extend: bool) {
        if extend {
            self.editor.sel.focus = to;
        } else {
            self.editor.sel = Selection::caret(to);
        }
        self.ensure_caret_visible();
    }

    fn key(&mut self, event: &KeyEvent, event_loop: &ActiveEventLoop) {
        let m = self.modifiers;
        let (ctrl, shift, alt) = (m.control_key(), m.shift_key(), m.alt_key());
        let focus = self.editor.sel.focus;
        let collapsed = self.editor.sel.is_empty();
        let mut vertical = false;

        match event.key_without_modifiers() {
            Key::Named(named) => match named {
                NamedKey::ArrowLeft | NamedKey::ArrowRight => {
                    let doc = &self.file.doc;
                    let fwd = named == NamedKey::ArrowRight;
                    let to = if !shift && !collapsed {
                        let (a, b) = self.editor.sel.ordered();
                        if fwd { b } else { a }
                    } else if ctrl {
                        Editor::word_step(doc, focus, fwd)
                    } else if fwd {
                        Editor::next_grapheme(doc, focus)
                    } else {
                        Editor::prev_grapheme(doc, focus)
                    };
                    self.move_to(to, shift);
                }
                NamedKey::ArrowUp | NamedKey::ArrowDown => {
                    let down = named == NamedKey::ArrowDown;
                    let goal = match self.goal_x {
                        Some(g) => g,
                        None => self
                            .engine
                            .caret(&self.file.doc, to_doc(focus))
                            .map_or(0.0, |c| c.x),
                    };
                    let to = self
                        .engine
                        .vertical(&self.file.doc, to_doc(focus), down, goal)
                        .map(to_pos)
                        .unwrap_or_else(|| {
                            if down {
                                Editor::last_pos(&self.file.doc)
                            } else {
                                Editor::first_pos(&self.file.doc)
                            }
                        });
                    self.move_to(to, shift);
                    self.goal_x = Some(goal);
                    vertical = true;
                }
                NamedKey::Home | NamedKey::End => {
                    let end = named == NamedKey::End;
                    let to = if ctrl {
                        if end {
                            Editor::last_pos(&self.file.doc)
                        } else {
                            Editor::first_pos(&self.file.doc)
                        }
                    } else {
                        to_pos(self.engine.line_edge(&self.file.doc, to_doc(focus), end))
                    };
                    self.move_to(to, shift);
                }
                NamedKey::PageUp | NamedKey::PageDown => {
                    let dy = self.view_size().1
                        * if named == NamedKey::PageDown {
                            0.9
                        } else {
                            -0.9
                        };
                    if let Some(c) = self.engine.caret(&self.file.doc, to_doc(focus))
                        && let Some(&top) = self.page_tops.get(c.page)
                    {
                        let ppt = self.ppt();
                        let (sx, sy) = (
                            self.page_left(c.page) + c.x * ppt,
                            top + c.y * ppt - self.scroll,
                        );
                        self.scroll += dy;
                        self.clamp_scroll();
                        if let Some((pg, x, y)) = self.screen_to_page(sx, sy)
                            && let Some(p) = self.engine.hit(&self.file.doc, pg, x, y)
                        {
                            if shift {
                                self.editor.sel.focus = to_pos(p);
                            } else {
                                self.editor.sel = Selection::caret(to_pos(p));
                            }
                        }
                    }
                }
                NamedKey::Backspace | NamedKey::Delete => {
                    let fwd = named == NamedKey::Delete;
                    if ctrl && collapsed {
                        self.editor.sel.focus = Editor::word_step(&self.file.doc, focus, fwd);
                    }
                    let c = self.editor.delete(&mut self.file.doc, fwd);
                    self.apply(c);
                }
                NamedKey::Enter => {
                    let c = if shift {
                        self.editor.insert(&mut self.file.doc, "\u{b}")
                    } else {
                        self.editor.split(&mut self.file.doc)
                    };
                    self.apply(c);
                }
                NamedKey::Tab => {
                    let c = self.editor.insert(&mut self.file.doc, "\t");
                    self.apply(c);
                }
                NamedKey::Escape => self.editor.sel = Selection::caret(focus),
                NamedKey::Space if !ctrl => {
                    let c = self.editor.insert(&mut self.file.doc, " ");
                    self.apply(c);
                }
                _ => {}
            },
            Key::Character(ch) if ctrl && !alt => {
                let cmd = match ch.to_lowercase().as_str() {
                    "n" => "new",
                    "o" => "open",
                    "s" if shift => "save_as",
                    "s" => "save",
                    "e" => "export_pdf",
                    "z" if shift => "redo",
                    "z" => "undo",
                    "y" => "redo",
                    "x" => "cut",
                    "c" => "copy",
                    "v" => "paste",
                    "a" => "select_all",
                    "=" | "+" => "zoom_in",
                    "-" => "zoom_out",
                    "0" => "zoom_reset",
                    _ => "",
                };
                self.command(cmd, event_loop);
            }
            _ => {
                if let Some(text) = &event.text
                    && (!ctrl || alt)
                    && !text.chars().any(char::is_control)
                {
                    let c = self.editor.insert(&mut self.file.doc, text);
                    self.apply(c);
                }
            }
        }
        if !vertical {
            self.goal_x = None;
        }
        self.show_caret();
        self.update_title();
        self.redraw();
    }

    fn click(&mut self) {
        let (x, y) = (self.cursor.x as f32, self.cursor.y as f32);
        if y > self.view_size().1 {
            return;
        }
        let Some((page, px, py)) = self.screen_to_page(x, y) else {
            return;
        };
        let Some(pos) = self.engine.hit(&self.file.doc, page, px, py).map(to_pos) else {
            return;
        };
        let now = Instant::now();
        let count = match self.last_click {
            Some((t, p, n))
                if now.duration_since(t) < Duration::from_millis(500)
                    && (p.x - self.cursor.x).abs() < 4.0
                    && (p.y - self.cursor.y).abs() < 4.0 =>
            {
                n % 3 + 1
            }
            _ => 1,
        };
        self.last_click = Some((now, self.cursor, count));
        match count {
            1 if self.modifiers.shift_key() => self.editor.sel.focus = pos,
            1 => self.editor.sel = Selection::caret(pos),
            2 => self.editor.sel = Editor::word_at(&self.file.doc, pos),
            _ => self.editor.sel = Editor::paragraph_at(&self.file.doc, pos),
        }
        self.dragging = count == 1;
        self.goal_x = None;
        self.show_caret();
        self.redraw();
    }

    fn drag(&mut self) {
        let (x, mut y) = (self.cursor.x as f32, self.cursor.y as f32);
        let view_h = self.view_size().1;
        // Auto-scroll when dragging past the edges.
        if y < 0.0 {
            self.scroll += y;
            y = 0.0;
        } else if y > view_h {
            self.scroll += y - view_h;
            y = view_h;
        }
        self.clamp_scroll();
        if let Some((page, px, py)) = self.screen_to_page(x, y)
            && let Some(pos) = self.engine.hit(&self.file.doc, page, px, py)
        {
            self.editor.sel.focus = to_pos(pos);
            self.redraw();
        }
    }

    // ------------------------------------------------------------ drawing

    fn draw(&mut self) {
        let (Some(window), Some(surface)) = (&self.window, &mut self.surface) else {
            return;
        };
        // Attaching the menu bar shrinks the client area without always sending a resize event.
        let size = window.inner_size();
        if (size.width.max(1), size.height.max(1)) != surface.size() {
            surface.resize(size.width, size.height);
            self.update_geometry();
        }
        let scale = self.scale();
        let ppt = self.ppt();
        let (view_w, view_h) = self.view_size();
        let n = self.engine.page_count();

        // Visible pages and their display lists.
        let first = self
            .page_tops
            .partition_point(|&t| t <= self.scroll)
            .saturating_sub(1);
        let mut visible = Vec::new();
        for i in first..n {
            let top = self.page_tops[i] - self.scroll;
            if top > view_h {
                break;
            }
            let (pw, ph) = self.engine.page_size(i);
            if top + ph * ppt < 0.0 {
                continue;
            }
            let dp = match self.page_cache.get(&i) {
                Some(d) => d.clone(),
                None => {
                    let d = Arc::new(self.engine.page_display(&self.file.doc, i));
                    self.page_cache.insert(i, d.clone());
                    d
                }
            };
            visible.push((i, self.page_left(i), top, pw * ppt, ph * ppt, dp));
        }
        if self.page_cache.len() > 32 {
            let keep: Vec<usize> = visible.iter().map(|v| v.0).collect();
            self.page_cache.retain(|k, _| keep.contains(k));
        }
        let geo = |page: usize| visible.iter().find(|v| v.0 == page).map(|v| (v.1, v.2));

        // Selection and caret.
        let (a, b) = self.editor.sel.ordered();
        let sel_rects: Vec<(f32, f32, f32, f32)> = if self.editor.sel.is_empty() {
            Vec::new()
        } else {
            self.engine
                .selection_rects(&self.file.doc, to_doc(a), to_doc(b))
                .into_iter()
                .filter_map(|(p, x, y, w, h)| {
                    geo(p).map(|(l, t)| (l + x * ppt, t + y * ppt, w * ppt, h * ppt))
                })
                .collect()
        };
        let caret = self
            .engine
            .caret(&self.file.doc, to_doc(self.editor.sel.focus));
        let caret_rect = caret
            .filter(|_| self.editor.sel.is_empty() && self.caret_on)
            .and_then(|c| geo(c.page).map(|(l, t)| (l + c.x * ppt, t + c.y * ppt, c.h * ppt)));

        // Status bar text.
        let page_no = caret.map_or(first + 1, |c| c.page + 1);
        if self
            .status
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(4))
        {
            self.status = None;
        }
        let left_text = format!(
            "Page {page_no} of {n}    {} word{}",
            self.words,
            if self.words == 1 { "" } else { "s" }
        );
        let right_text = match &self.status {
            Some((msg, _)) => format!("{msg}    {:.0}%", self.zoom * 100.0),
            None => format!("{:.0}%", self.zoom * 100.0),
        };

        let App {
            surface,
            engine,
            glyphs,
            images,
            file,
            ui,
            ..
        } = self;
        let surface = surface.as_mut().unwrap();
        surface.frame(|canvas| {
            canvas.clear(BG);
            let mut provider = Images {
                cache: images,
                file,
            };
            for (_, left, top, pw, ph, dp) in &visible {
                canvas.fill_rect(left + scale, top + 2.0 * scale, *pw, *ph, 0xc4c4c4);
                canvas.fill_rect(*left, *top, *pw, *ph, 0xffffff);
                canvas.draw_page(dp, *left, *top, ppt, &engine.fonts, glyphs, &mut provider);
            }
            for (x, y, w, h) in &sel_rects {
                canvas.blend_rect(*x, *y, *w, *h, SELECTION, 80);
            }
            if let Some((x, y, h)) = caret_rect {
                canvas.fill_rect(x, y, (1.5 * scale).round().max(1.0), h, 0x000000);
            }
            let status_h = STATUS_DIP * scale;
            let sy = canvas.height as f32 - status_h;
            canvas.fill_rect(0.0, sy, view_w, status_h, 0xf3f3f3);
            canvas.fill_rect(0.0, sy, view_w, 1.0, 0xd6d6d6);
            let size = 12.0 * scale;
            let base = sy + status_h / 2.0 + size * 0.35;
            ui.draw(
                canvas,
                &engine.fonts,
                glyphs,
                &left_text,
                12.0 * scale,
                base,
                size,
                0x444444,
            );
            let rw = ui.measure(&right_text, size);
            ui.draw(
                canvas,
                &engine.fonts,
                glyphs,
                &right_text,
                view_w - rw - 14.0 * scale,
                base,
                size,
                0x444444,
            );
        });

        if !self.first_frame_done {
            self.first_frame_done = true;
            bench::record("first_frame");
            bench::write_report(serde_json::json!({ "pages": n, "renderer": "cpu" }));
        }
    }
}

fn build_menu() -> Menu {
    let item = |id: &str, text: &str, accel: Option<&str>| {
        MenuItem::with_id(
            id,
            text,
            true,
            accel.and_then(|a| a.parse::<Accelerator>().ok()),
        )
    };
    let file = Submenu::new("&File", true);
    let _ = file.append_items(&[
        &item("new", "&New", Some("CmdOrCtrl+N")),
        &item("open", "&Open\u{2026}", Some("CmdOrCtrl+O")),
        &item("save", "&Save", Some("CmdOrCtrl+S")),
        &item("save_as", "Save &As\u{2026}", Some("CmdOrCtrl+Shift+S")),
        &PredefinedMenuItem::separator(),
        &item("export_pdf", "&Export as PDF\u{2026}", Some("CmdOrCtrl+E")),
        &PredefinedMenuItem::separator(),
        &item("exit", "E&xit", None),
    ]);
    let edit = Submenu::new("&Edit", true);
    let _ = edit.append_items(&[
        &item("undo", "&Undo", Some("CmdOrCtrl+Z")),
        &item("redo", "&Redo", Some("CmdOrCtrl+Y")),
        &PredefinedMenuItem::separator(),
        &item("cut", "Cu&t", Some("CmdOrCtrl+X")),
        &item("copy", "&Copy", Some("CmdOrCtrl+C")),
        &item("paste", "&Paste", Some("CmdOrCtrl+V")),
        &PredefinedMenuItem::separator(),
        &item("select_all", "Select &All", Some("CmdOrCtrl+A")),
    ]);
    let view = Submenu::new("&View", true);
    let _ = view.append_items(&[
        &item("zoom_in", "Zoom &In", Some("CmdOrCtrl+=")),
        &item("zoom_out", "Zoom &Out", Some("CmdOrCtrl+-")),
        &item("zoom_reset", "&Actual Size", Some("CmdOrCtrl+0")),
    ]);
    let help = Submenu::new("&Help", true);
    let _ = help.append_items(&[&item("about", "&About ox-office", None)]);
    let menu = Menu::new();
    let _ = menu.append_items(&[&file, &edit, &view, &help]);
    menu
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title(APP)
            .with_inner_size(LogicalSize::new(1180.0, 860.0))
            .with_min_inner_size(LogicalSize::new(400.0, 300.0));
        #[cfg(windows)]
        {
            use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
            if let Ok(icon) = winit::window::Icon::from_resource(1, None) {
                attrs = attrs
                    .with_window_icon(Some(icon.clone()))
                    .with_taskbar_icon(Some(icon));
            }
        }
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
        bench::record("setup");
        window.set_ime_allowed(true);
        window.set_cursor(CursorIcon::Text);

        let menu = build_menu();
        #[cfg(windows)]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = window.window_handle()
                && let RawWindowHandle::Win32(h) = h.as_raw()
            {
                // SAFETY: the HWND belongs to our live window; muda attaches the menu bar to it.
                unsafe {
                    let _ = menu.init_for_hwnd(h.hwnd.get());
                }
            }
        }
        self.menu = Some(menu);

        let mut surface = cpu::CpuSurface::new(window.clone());
        let size = window.inner_size();
        surface.resize(size.width, size.height);
        self.surface = Some(surface);
        self.window = Some(window);
        bench::record("js_start");
        self.update_geometry();
        self.update_title();
        self.redraw();
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
        if let StartCause::ResumeTimeReached { .. } = cause {
            self.caret_on = !self.caret_on;
            self.next_blink = Instant::now() + BLINK;
            self.redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_blink));
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Menu(id) => self.command(&id, event_loop),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                if self.confirm_discard() {
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(s) = &mut self.surface {
                    s.resize(size.width, size.height);
                }
                self.update_geometry();
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                self.page_cache.clear();
                self.update_geometry();
                self.redraw();
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.key(&event, event_loop);
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                let c = self.editor.insert(&mut self.file.doc, &text);
                self.apply(c);
                self.show_caret();
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = position;
                if let Some(w) = &self.window {
                    let over_status = position.y as f32 > self.view_size().1;
                    w.set_cursor(if over_status {
                        CursorIcon::Default
                    } else {
                        CursorIcon::Text
                    });
                }
                if self.dragging {
                    self.drag();
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => self.click(),
                ElementState::Released => self.dragging = false,
            },
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 3.0 * 18.0 * self.scale(),
                    MouseScrollDelta::PixelDelta(p) => p.y as f32,
                };
                if self.modifiers.control_key() {
                    self.set_zoom(self.zoom * if dy > 0.0 { 1.1 } else { 1.0 / 1.1 });
                } else {
                    self.scroll -= dy;
                    self.clamp_scroll();
                }
                self.redraw();
            }
            WindowEvent::DroppedFile(path) => {
                if self.confirm_discard() {
                    self.open_path(path);
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            _ => {}
        }
    }
}

fn main() {
    bench::start_clock();
    let arg = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("OX_DOC").map(PathBuf::from));
    let engine = Engine::new();
    let (file, path, open_error) = match arg {
        Some(p) => match wp_docx::open(&p) {
            Ok(f) => (f, Some(p), None),
            Err(e) => (
                wp_docx::blank().expect("blank document"),
                None,
                Some(format!("{}\n\n{e}", p.display())),
            ),
        },
        None => (wp_docx::blank().expect("blank document"), None, None),
    };
    let mut app = App::new(engine, file, path);
    if let Some(msg) = open_error {
        app.error("Couldn't open document", msg);
    }

    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .expect("event loop");
    let proxy: Mutex<EventLoopProxy<UserEvent>> = Mutex::new(event_loop.create_proxy());
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let _ = proxy
            .lock()
            .unwrap()
            .send_event(UserEvent::Menu(e.id.0.clone()));
    }));
    event_loop.run_app(&mut app).expect("run app");
}
