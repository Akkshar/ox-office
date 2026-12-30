//! ox-office: a fast, native word processor for .docx files.
//!
//!     ox-office [file.docx]
//!
//! Rendering is CPU-only (ADR-004). Pages are laid out by `wp-layout`, edited through `wp-edit`
//! and saved by `wp-docx` (untouched content is written back byte-for-byte).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auto_cmd;
mod automation;
mod bench;
mod comments_ui;
mod cpu;
mod images;
mod prompt;
mod spell;
mod toolbar;
mod ui_text;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use muda::accelerator::Accelerator;
use muda::{ContextMenu, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use ox_display::{DisplayPage, GlyphCache};
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::{CursorIcon, Window, WindowId};
use wp_docx::{BUILTIN_STYLES, DocxFile};
use wp_edit::{CellRef, Change, CommentAnchor, Editor, Pos, Selection, TableOp, Tracking};
use wp_layout::{DocPos, Engine, style};
use wp_model::{
    Align, Block, FontName, HIGHLIGHTS, NumFormat, NumRef, ParaEdit, RunEdit, StyleKind, VertAlign,
};

use images::{ImageCache, Images};
use toolbar::{Tool, UiFonts};
use ui_text::UiFont;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const APP: &str = "ox-office";
const BG: u32 = 0xe6e6e6;
const PAGE_GAP_DIP: f32 = 16.0;
const STATUS_DIP: f32 = 26.0;
const BLINK: Duration = Duration::from_millis(530);
const SELECTION: u32 = 0x3a7bd5;
const SIZES: &[f32] = &[
    8.0, 9.0, 10.0, 10.5, 11.0, 12.0, 14.0, 16.0, 18.0, 20.0, 22.0, 24.0, 26.0, 28.0, 36.0, 48.0,
    72.0,
];
const COMMON_FONTS: &[&str] = &[
    "Aptos",
    "Arial",
    "Book Antiqua",
    "Calibri",
    "Calibri Light",
    "Cambria",
    "Candara",
    "Century Gothic",
    "Comic Sans MS",
    "Consolas",
    "Constantia",
    "Corbel",
    "Courier New",
    "Garamond",
    "Georgia",
    "Impact",
    "Segoe UI",
    "Tahoma",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
];
const COLORS: &[(&str, Option<u32>)] = &[
    ("Automatic", None),
    ("Black", Some(0x000000)),
    ("Dark Gray", Some(0x595959)),
    ("Gray", Some(0x808080)),
    ("Dark Red", Some(0xC00000)),
    ("Red", Some(0xFF0000)),
    ("Orange", Some(0xED7D31)),
    ("Gold", Some(0xFFC000)),
    ("Green", Some(0x00B050)),
    ("Dark Green", Some(0x375623)),
    ("Light Blue", Some(0x00B0F0)),
    ("Blue", Some(0x0070C0)),
    ("Dark Blue", Some(0x002060)),
    ("Purple", Some(0x7030A0)),
];
const LINE_SPACINGS: &[f32] = &[1.0, 1.08, 1.15, 1.5, 2.0, 2.5, 3.0];

enum UserEvent {
    Menu(String),
    /// An automation request (JSON) and where to send the JSON reply.
    Automation(String, std::sync::mpsc::Sender<String>),
}

/// Find text, match-case flag, document version and the matches found.
type FindCache = (String, bool, u64, Vec<(Pos, Pos)>);

/// A key press, independent of winit's event type (so automation can send keys too).
#[derive(Debug, Clone)]
pub struct KeyInput {
    /// The key without modifiers applied (modifiers come from `App::modifiers`).
    pub key: Key,
    /// Text the key produces, if any.
    pub text: Option<String>,
}

fn to_doc(p: Pos) -> DocPos {
    DocPos {
        block: p.block,
        cell: p.cell.map(|c| (c.row, c.col, c.para)),
        offset: p.offset,
    }
}
fn to_pos(p: DocPos) -> Pos {
    Pos {
        block: p.block,
        cell: p.cell.map(|(row, col, para)| CellRef { row, col, para }),
        offset: p.offset,
    }
}

/// "heading 1" -> "Heading 1" (Word stores built-in style names in lower case).
fn style_display_name(name: &str) -> String {
    let mut c = name.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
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
    ui: UiFonts,
    buttons: Vec<toolbar::Button>,
    hover_tool: Option<Tool>,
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
    /// The input bar (find, replace, link address, comment), when open.
    prompt: Option<prompt::Prompt>,
    /// Bumped on every document change; keys the find-match cache.
    doc_version: u64,
    find_cache: Option<FindCache>,
    /// Comment anchors, cached per document version.
    anchors_cache: Option<(u64, Vec<CommentAnchor>)>,
    show_comments: bool,
    /// Width of the comments pane (0 when hidden or there are no comments).
    pane_w: f32,
    /// Balloons drawn last frame: (x, y, w, h, comment id), for clicks.
    balloon_hits: Vec<(f32, f32, f32, f32, i64)>,
    /// Spell checker (created on first use) and whether checking as you type is on.
    speller: Option<spell::Speller>,
    speller_tried: bool,
    spell_on: bool,
    /// The misspelled word a context menu was opened on, and its suggestions.
    spell_target: Option<(Pos, Pos, String)>,
    spell_suggestions: Vec<String>,
    clipboard: Option<arboard::Clipboard>,
    first_frame_done: bool,
    /// Driven by tests (hidden window, no dialogs): the path the next file dialog returns,
    /// and the last error instead of a message box.
    automation: bool,
    next_path: Option<PathBuf>,
    last_error: Option<String>,
}

impl App {
    fn new(mut engine: Engine, file: DocxFile, path: Option<PathBuf>) -> Self {
        let ui = UiFonts {
            regular: UiFont::new(&mut engine.fonts),
            bold: UiFont::styled(&mut engine.fonts, true, false),
            italic: UiFont::styled(&mut engine.fonts, false, true),
        };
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
            buttons: Vec::new(),
            hover_tool: None,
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
            prompt: None,
            doc_version: 0,
            find_cache: None,
            anchors_cache: None,
            show_comments: true,
            pane_w: 0.0,
            balloon_hits: Vec::new(),
            speller: None,
            speller_tried: false,
            spell_on: true,
            spell_target: None,
            spell_suggestions: Vec::new(),
            clipboard: arboard::Clipboard::new().ok(),
            first_frame_done: false,
            automation: false,
            next_path: None,
            last_error: None,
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

    /// Height of the toolbar (the document view starts below it).
    fn top(&self) -> f32 {
        let bar = if self.prompt.is_some() {
            prompt::HEIGHT_DIP
        } else {
            0.0
        };
        (toolbar::HEIGHT_DIP + bar) * self.scale()
    }

    /// Width and height of the document view.
    fn view_size(&self) -> (f32, f32) {
        let (w, h) = self.surface.as_ref().map_or((1, 1), |s| s.size());
        (
            w as f32,
            (h as f32 - self.top() - STATUS_DIP * self.scale()).max(1.0),
        )
    }

    fn update_geometry(&mut self) {
        let has_comments = self.show_comments && !self.comment_anchors().is_empty();
        self.pane_w = if has_comments {
            comments_ui::PANE_DIP * self.scale()
        } else {
            0.0
        };
        let ppt = self.ppt();
        let gap = PAGE_GAP_DIP * self.scale();
        let mut y = gap;
        self.page_tops.clear();
        for i in 0..self.engine.page_count() {
            self.page_tops.push(y);
            y += self.engine.page_size(i).1 * ppt + gap;
        }
        self.doc_height = y;
        self.buttons = toolbar::layout(self.scale());
        self.clamp_scroll();
    }

    fn page_left(&self, page: usize) -> f32 {
        let pw = self.engine.page_size(page).0 * self.ppt();
        ((self.view_size().0 - self.pane_w - pw) / 2.0).max(PAGE_GAP_DIP * self.scale())
    }

    /// Screen y of a page's top edge.
    fn page_screen_top(&self, page: usize) -> f32 {
        self.top() + self.page_tops.get(page).copied().unwrap_or(0.0) - self.scroll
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
        let doc_y = y - self.top() + self.scroll;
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
        self.doc_version += 1;
        self.editor = Editor::new();
        self.editor.sel = Selection::caret(Editor::first_pos(&self.file.doc));
        if self.file.doc.settings.track_revisions {
            self.editor.tracking = Some(Self::tracking_now());
        }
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
        self.doc_version += 1;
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
            let y = self.page_screen_top(c.page) + c.y * ppt;
            w.set_ime_cursor_area(
                PhysicalPosition::new(x as f64, y.max(0.0) as f64),
                PhysicalSize::new(2.0, (c.h * ppt) as f64),
            );
        }
    }

    /// Effective formatting at the caret, for the toolbar.
    fn toolbar_state(&self) -> toolbar::State {
        let doc = &self.file.doc;
        let Some((pos, direct)) = self.editor.format_at_caret(doc) else {
            return Default::default();
        };
        let Some(p) = wp_edit::para(doc, pos) else {
            return Default::default();
        };
        // Paragraphs in tables also inherit the table style.
        let ts = match (pos.cell, doc.body.get(pos.block)) {
            (Some(_), Some(Block::Table(t))) => t
                .props
                .style
                .as_deref()
                .or(doc.styles.default_table.as_deref()),
            _ => None,
        };
        let pp = style::para_props(doc, &p.props, ts);
        let base = style::para_run_base(doc, pp.style.as_deref(), ts);
        let r = style::run_props(doc, &base, &direct);
        let font = match &r.font_ascii {
            Some(FontName::Name(n)) => n.clone(),
            Some(FontName::Theme(t)) => doc.theme.resolve(*t).unwrap_or("Calibri").to_owned(),
            None => doc
                .theme
                .minor_latin
                .clone()
                .unwrap_or_else(|| "Calibri".to_owned()),
        };
        let style = pp
            .style
            .as_deref()
            .map(|id| {
                doc.styles
                    .styles
                    .get(id)
                    .map_or_else(|| id.to_owned(), |s| style_display_name(&s.name))
            })
            .unwrap_or_else(|| "Normal".to_owned());
        let list = pp
            .numbering
            .flatten()
            .and_then(|n| doc.numbering.level(n))
            .map(|l| l.format == NumFormat::Bullet);
        toolbar::State {
            style,
            font,
            size: r.size_pt.unwrap_or(10.0),
            bold: r.bold.unwrap_or(false),
            italic: r.italic.unwrap_or(false),
            underline: r.underline.unwrap_or(false),
            strike: r.strike.unwrap_or(false),
            superscript: r.vert_align == Some(VertAlign::Superscript),
            subscript: r.vert_align == Some(VertAlign::Subscript),
            color: r.color.flatten().unwrap_or(0),
            align: pp.align,
            bullets: list == Some(true),
            numbering: list == Some(false),
        }
    }

    // ------------------------------------------------------------ dialogs and files

    fn error(&mut self, title: &str, msg: String) {
        if self.automation {
            self.last_error = Some(format!("{title}: {msg}"));
            return;
        }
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
        if !self.editor.is_dirty() || self.automation {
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

    fn save_target(&mut self, title: &str, ext: &str, filter: &str) -> Option<PathBuf> {
        if self.automation {
            return self.next_path.take();
        }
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

    fn insert_picture(&mut self) {
        let mut d = FileDialog::new()
            .set_title("Insert Picture")
            .add_filter("Pictures", &["png", "jpg", "jpeg", "gif", "bmp"]);
        if let Some(w) = &self.window {
            d = d.set_parent(&**w);
        }
        let picked = if self.automation {
            self.next_path.take()
        } else {
            d.pick_file()
        };
        let Some(path) = picked else { return };
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                return self.error(
                    "Couldn't insert picture",
                    format!("{}\n\n{e}", path.display()),
                );
            }
        };
        let block = self.editor.sel.focus.block;
        let width = wp_layout::page::block_sections(&self.file.doc)
            .get(block)
            .map_or(self.file.doc.final_section.content_width(), |s| {
                s.1.content_width()
            });
        match self.file.add_picture(bytes, &ext, width) {
            Ok((xml, kind)) => {
                let c = self
                    .editor
                    .insert_object(&mut self.file.doc, Arc::from(xml), kind);
                self.apply(c);
            }
            Err(e) => self.error(
                "Couldn't insert picture",
                format!("{}\n\n{e}", path.display()),
            ),
        }
    }

    fn about(&self) {
        if self.automation {
            return;
        }
        let mut d = MessageDialog::new().set_title("About ox-office").set_description(format!(
            "ox-office {}\n\nA fast, native .docx editor written in Rust.\nUnchanged parts of your documents are saved byte-for-byte.",
            env!("CARGO_PKG_VERSION")
        ));
        if let Some(w) = &self.window {
            d = d.set_parent(&**w);
        }
        d.show();
    }

    // ------------------------------------------------------------ formatting

    fn run_edit(&mut self, e: RunEdit) {
        let c = self.editor.format_runs(&mut self.file.doc, e);
        self.apply(c);
    }

    fn para_edit(&mut self, e: ParaEdit) {
        let c = self.editor.format_paragraphs(&mut self.file.doc, e);
        self.apply(c);
    }

    fn set_style(&mut self, id: &str) {
        if self.file.ensure_style(id) {
            self.para_edit(ParaEdit::Style(id.to_owned()));
        } else {
            self.flash(format!("Style {id} isn't available in this document"));
        }
    }

    fn toggle_list(&mut self, bullet: bool) {
        let st = self.toolbar_state();
        let on = if bullet { st.bullets } else { st.numbering };
        let edit = if on {
            ParaEdit::Numbering(None)
        } else {
            ParaEdit::Numbering(Some(self.file.ensure_list(bullet)))
        };
        self.para_edit(edit);
    }

    fn indent(&mut self, more: bool) {
        let c = self.editor.format_each_paragraph(&mut self.file.doc, |p| {
            Some(match p.props.numbering {
                // In a list, indenting changes the list level (as in Word).
                Some(Some(n)) => {
                    let level = if more {
                        (n.level + 1).min(8)
                    } else {
                        n.level.saturating_sub(1)
                    };
                    ParaEdit::Numbering(Some(NumRef {
                        num_id: n.num_id,
                        level,
                    }))
                }
                _ => {
                    let cur = p.props.ind_left.unwrap_or(0.0);
                    ParaEdit::IndentLeft(if more {
                        cur + 36.0
                    } else {
                        (cur - 36.0).max(0.0)
                    })
                }
            })
        });
        self.apply(c);
    }

    fn insert_table(&mut self, rows: usize, cols: usize) {
        if self.editor.in_table() {
            self.flash("Tables inside tables aren't supported yet");
            return;
        }
        let style = self.file.ensure_style("TableGrid").then_some("TableGrid");
        let block = self.editor.sel.focus.block;
        let width = wp_layout::page::block_sections(&self.file.doc)
            .get(block)
            .map_or(self.file.doc.final_section.content_width(), |s| {
                s.1.content_width()
            });
        let c = self
            .editor
            .insert_table(&mut self.file.doc, rows, cols, width, style);
        self.apply(c);
    }

    fn table_op(&mut self, op: TableOp) {
        if !self.editor.in_table() {
            self.flash("Put the cursor in a table first");
            return;
        }
        match self.editor.table_op(&mut self.file.doc, op) {
            Some(c) => self.apply(Some(c)),
            None => self.flash("Columns can't be changed in tables with merged cells yet"),
        }
    }

    fn step_size(&mut self, up: bool) {
        let cur = self.toolbar_state().size;
        let next = if up {
            SIZES
                .iter()
                .copied()
                .find(|&s| s > cur + 0.01)
                .unwrap_or(cur + 2.0)
        } else {
            SIZES
                .iter()
                .rev()
                .copied()
                .find(|&s| s < cur - 0.01)
                .unwrap_or((cur - 1.0).max(1.0))
        };
        self.run_edit(RunEdit::Size(next));
    }

    // ------------------------------------------------------------ spelling

    fn speller(&mut self) -> Option<&mut spell::Speller> {
        if !self.speller_tried {
            self.speller_tried = true;
            self.speller = spell::Speller::new("en-US");
        }
        self.speller.as_mut()
    }

    /// Misspelled ranges in the paragraph at `p`.
    fn misspellings(&mut self, p: Pos) -> Vec<std::ops::Range<usize>> {
        let Some(text) = wp_edit::para(&self.file.doc, p).map(|x| x.text.clone()) else {
            return Vec::new();
        };
        self.speller().map_or_else(Vec::new, |s| s.check(&text))
    }

    /// Editable paragraphs with lines on `page`.
    fn page_paragraphs(&self, page: usize) -> Vec<Pos> {
        let mut out: Vec<Pos> = Vec::new();
        let Some(pg) = self.engine.pages().get(page) else {
            return out;
        };
        for it in &pg.items {
            if let wp_layout::PageItem::Line { block, nested, .. } = it {
                let cell = match nested.as_deref() {
                    None => None,
                    Some([r, c, p]) => Some(CellRef {
                        row: *r as usize,
                        col: *c as usize,
                        para: *p as usize,
                    }),
                    Some(_) => continue,
                };
                let pos = Pos {
                    block: *block as usize,
                    cell,
                    offset: 0,
                };
                if out.last() != Some(&pos) && !out.contains(&pos) {
                    out.push(pos);
                }
            }
        }
        out
    }

    /// Right-click: spelling suggestions for a misspelled word, plus editing commands.
    fn context_menu(&mut self) {
        let (x, y) = (self.cursor.x as f32, self.cursor.y as f32);
        if y < self.top() || y > self.top() + self.view_size().1 {
            return;
        }
        let Some((page, px, py)) = self.screen_to_page(x, y) else {
            return;
        };
        let Some(pos) = self.engine.hit(&self.file.doc, page, px, py).map(to_pos) else {
            return;
        };
        let (a, b) = self.editor.sel.ordered();
        if !(a <= pos && pos <= b) {
            self.editor.clear_pending();
            self.editor.sel = Selection::caret(pos);
        }
        self.redraw();
        let menu = Submenu::new("", true);
        let item = |id: &str, text: &str| MenuItem::with_id(id, text, true, None);
        self.spell_target = None;
        self.spell_suggestions.clear();
        if self.spell_on
            && let Some(sugg) = self.prepare_spell(pos)
        {
            {
                if sugg.is_empty() {
                    let _ = menu.append(&MenuItem::with_id(
                        "spell_none",
                        "(No suggestions)",
                        false,
                        None,
                    ));
                }
                for (i, s) in sugg.iter().enumerate() {
                    let _ = menu.append(&item(&format!("spell_fix:{i}"), s));
                }
                let _ = menu.append_items(&[
                    &PredefinedMenuItem::separator(),
                    &item("spell_ignore", "&Ignore All"),
                    &item("spell_add", "&Add to Dictionary"),
                    &PredefinedMenuItem::separator(),
                ]);
            }
        }
        let _ = menu.append_items(&[
            &item("cut", "Cu&t"),
            &item("copy", "&Copy"),
            &item("paste", "&Paste"),
            &PredefinedMenuItem::separator(),
            &item("comment", "New Co&mment\u{2026}"),
            &item("hyperlink", "&Link\u{2026}"),
        ]);
        if self.link_at_caret().is_some() {
            let _ = menu.append(&item("remove_link", "&Remove Link"));
        }
        if self.comment_at_caret().is_some() {
            let _ = menu.append(&item("delete_comment", "&Delete Comment"));
        }
        #[cfg(windows)]
        if let Some(window) = &self.window {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = window.window_handle()
                && let RawWindowHandle::Win32(h) = h.as_raw()
            {
                let at = muda::dpi::PhysicalPosition::new(x as f64, y as f64);
                // SAFETY: the HWND is our live window; the menu runs modally and returns.
                unsafe {
                    menu.show_context_menu_for_hwnd(h.hwnd.get(), Some(at.into()));
                }
            }
        }
    }

    /// If `pos` is in a misspelled word: remembers it for the spelling commands and returns
    /// the suggestions.
    fn prepare_spell(&mut self, pos: Pos) -> Option<Vec<String>> {
        self.spell_target = None;
        self.spell_suggestions.clear();
        let r = self
            .misspellings(pos)
            .into_iter()
            .find(|r| r.start <= pos.offset && pos.offset <= r.end)?;
        let text = wp_edit::para(&self.file.doc, pos)?.text.clone();
        let word = text[r.clone()].to_owned();
        let sugg = self
            .speller()
            .map_or_else(Vec::new, |s| s.suggest(&word, 6));
        self.spell_target = Some((pos.at(r.start), pos.at(r.end), word));
        self.spell_suggestions = sugg.clone();
        Some(sugg)
    }

    fn spell_command(&mut self, id: &str) {
        let Some((a, b, word)) = self.spell_target.take() else {
            return;
        };
        if let Some(i) = id
            .strip_prefix("spell_fix:")
            .and_then(|i| i.parse::<usize>().ok())
        {
            let Some(fix) = self.spell_suggestions.get(i).cloned() else {
                return;
            };
            self.editor.sel = Selection {
                anchor: a,
                focus: b,
            };
            let c = self.editor.insert(&mut self.file.doc, &fix);
            self.apply(c);
        } else if id == "spell_ignore" {
            if let Some(s) = self.speller() {
                s.ignore(&word);
            }
        } else if id == "spell_add"
            && let Some(s) = self.speller()
        {
            s.add(&word);
        }
        self.page_cache.clear();
    }

    /// Shows a dropdown under a toolbar button.
    fn popup(&self, tool: Tool) {
        let menu = Submenu::new("", true);
        let item = |id: String, text: &str| MenuItem::with_id(id, text, true, None);
        match tool {
            Tool::Style => {
                for (id, name) in BUILTIN_STYLES {
                    let _ = menu.append(&item(format!("style:{id}"), name));
                }
                let mut others: Vec<(String, String)> = self
                    .file
                    .doc
                    .styles
                    .styles
                    .values()
                    .filter(|s| {
                        s.kind == StyleKind::Paragraph
                            && !BUILTIN_STYLES.iter().any(|(id, _)| *id == s.id)
                    })
                    .map(|s| (s.id.clone(), style_display_name(&s.name)))
                    .collect();
                if !others.is_empty() {
                    others.sort_by(|a, b| a.1.cmp(&b.1));
                    let more = Submenu::new("More styles", true);
                    for (id, name) in others.iter().take(60) {
                        let _ = more.append(&item(format!("style:{id}"), name));
                    }
                    let _ = menu.append(&PredefinedMenuItem::separator());
                    let _ = menu.append(&more);
                }
            }
            Tool::Font => {
                for f in COMMON_FONTS {
                    if self.engine.fonts.has_family(f) {
                        let _ = menu.append(&item(format!("font:{f}"), f));
                    }
                }
                let all = Submenu::new("All fonts", true);
                for f in self.engine.fonts.family_names() {
                    let _ = all.append(&item(format!("font:{f}"), &f));
                }
                let _ = menu.append(&PredefinedMenuItem::separator());
                let _ = menu.append(&all);
            }
            Tool::Size => {
                for s in SIZES {
                    let _ = menu.append(&item(format!("size:{s}"), &s.to_string()));
                }
            }
            Tool::Color => {
                for (name, c) in COLORS {
                    let id =
                        c.map_or_else(|| "color:auto".to_owned(), |c| format!("color:{c:06X}"));
                    let _ = menu.append(&item(id, name));
                }
            }
            Tool::Highlight => {
                let _ = menu.append(&item("hl:none".into(), "No colour"));
                for (name, _) in HIGHLIGHTS
                    .iter()
                    .filter(|(n, _)| *n != "black" && *n != "white")
                {
                    let _ = menu.append(&item(format!("hl:{name}"), &style_display_name(name)));
                }
            }
            Tool::LineSpacing => {
                for s in LINE_SPACINGS {
                    let _ = menu.append(&item(format!("ls:{s}"), &format!("{s}")));
                }
            }
            _ => return,
        }
        let (Some(window), Some(b)) = (&self.window, self.buttons.iter().find(|b| b.tool == tool))
        else {
            return;
        };
        #[cfg(windows)]
        {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = window.window_handle()
                && let RawWindowHandle::Win32(h) = h.as_raw()
            {
                let pos = muda::dpi::PhysicalPosition::new(b.x as f64, self.top() as f64);
                // SAFETY: the HWND is our live window; the menu runs modally and returns.
                unsafe {
                    menu.show_context_menu_for_hwnd(h.hwnd.get(), Some(pos.into()));
                }
            }
        }
    }

    fn tool_clicked(&mut self, tool: Tool, event_loop: &ActiveEventLoop) {
        let cmd = match tool {
            Tool::Style
            | Tool::Font
            | Tool::Size
            | Tool::Color
            | Tool::Highlight
            | Tool::LineSpacing => {
                return self.popup(tool);
            }
            Tool::Grow => "grow",
            Tool::Shrink => "shrink",
            Tool::Bold => "bold",
            Tool::Italic => "italic",
            Tool::Underline => "underline",
            Tool::Strike => "strike",
            Tool::Superscript => "superscript",
            Tool::Subscript => "subscript",
            Tool::AlignLeft => "align_left",
            Tool::AlignCenter => "align_center",
            Tool::AlignRight => "align_right",
            Tool::Justify => "justify",
            Tool::Bullets => "bullets",
            Tool::Numbering => "numbering",
            Tool::IndentLess => "indent_less",
            Tool::IndentMore => "indent_more",
            Tool::Picture => "insert_picture",
            Tool::Clear => "clear_format",
        };
        self.command(cmd, event_loop);
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, id: &str, event_loop: &ActiveEventLoop) {
        let st = self.toolbar_state();
        if let Some((kind, value)) = id.split_once(':') {
            match kind {
                "style" => self.set_style(value),
                "font" => self.run_edit(RunEdit::Font(value.to_owned())),
                "size" => {
                    if let Ok(s) = value.parse() {
                        self.run_edit(RunEdit::Size(s));
                    }
                }
                "color" => self.run_edit(RunEdit::Color(u32::from_str_radix(value, 16).ok())),
                "hl" => self.run_edit(RunEdit::Highlight(
                    (value != "none").then(|| value.to_owned()),
                )),
                "ls" => {
                    if let Ok(s) = value.parse() {
                        self.para_edit(ParaEdit::LineSpacing(s));
                    }
                }
                "spell_fix" => self.spell_command(id),
                "table" => {
                    if let Some((r, c)) = value.split_once('x')
                        && let (Ok(r), Ok(c)) = (r.parse(), c.parse())
                    {
                        self.insert_table(r, c);
                    }
                }
                _ => {}
            }
        } else {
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
                "bold" => self.run_edit(RunEdit::Bold(!st.bold)),
                "italic" => self.run_edit(RunEdit::Italic(!st.italic)),
                "underline" => self.run_edit(RunEdit::Underline(!st.underline)),
                "strike" => self.run_edit(RunEdit::Strike(!st.strike)),
                "superscript" => self.run_edit(RunEdit::VertAlign(if st.superscript {
                    VertAlign::Baseline
                } else {
                    VertAlign::Superscript
                })),
                "subscript" => self.run_edit(RunEdit::VertAlign(if st.subscript {
                    VertAlign::Baseline
                } else {
                    VertAlign::Subscript
                })),
                "grow" => self.step_size(true),
                "shrink" => self.step_size(false),
                "clear_format" => self.run_edit(RunEdit::Clear),
                "align_left" => self.para_edit(ParaEdit::Align(Align::Left)),
                "align_center" => self.para_edit(ParaEdit::Align(Align::Center)),
                "align_right" => self.para_edit(ParaEdit::Align(Align::Right)),
                "justify" => self.para_edit(ParaEdit::Align(Align::Justify)),
                "bullets" => self.toggle_list(true),
                "numbering" => self.toggle_list(false),
                "indent_more" => self.indent(true),
                "indent_less" => self.indent(false),
                "insert_picture" => self.insert_picture(),
                "page_break" => {
                    let c = self.editor.insert(&mut self.file.doc, "\u{c}");
                    self.apply(c);
                }
                "find" => self.open_prompt(prompt::Kind::Find),
                "replace" => self.open_prompt(prompt::Kind::Replace),
                "find_next" => self.find_step(false),
                "find_prev" => self.find_step(true),
                "hyperlink" => self.open_prompt(prompt::Kind::Hyperlink),
                "remove_link" => self.set_hyperlink(""),
                "delete_comment" => self.delete_comment(),
                "toggle_spell" => {
                    self.spell_on = !self.spell_on;
                    self.flash(if self.spell_on {
                        "Checking spelling as you type"
                    } else {
                        "Spell check off"
                    });
                }
                s if s.starts_with("spell_") => self.spell_command(s),
                "track_changes" => self.toggle_tracking(),
                "show_markup" => self.toggle_markup(),
                "accept_all" => self.resolve_all(true),
                "reject_all" => self.resolve_all(false),
                "toggle_comments" => {
                    self.show_comments = !self.show_comments;
                    self.update_geometry();
                }
                "comment" => {
                    if self.editor.sel.is_empty() {
                        let w = Editor::word_at(&self.file.doc, self.editor.sel.focus);
                        if !w.is_empty() {
                            self.editor.sel = w;
                        }
                    }
                    self.open_prompt(prompt::Kind::Comment)
                }
                "row_above" => self.table_op(TableOp::RowAbove),
                "row_below" => self.table_op(TableOp::RowBelow),
                "col_left" => self.table_op(TableOp::ColumnLeft),
                "col_right" => self.table_op(TableOp::ColumnRight),
                "delete_row" => self.table_op(TableOp::DeleteRow),
                "delete_col" => self.table_op(TableOp::DeleteColumn),
                "delete_table" => self.table_op(TableOp::DeleteTable),
                _ => {}
            }
        }
        self.show_caret();
        self.update_title();
        self.redraw();
    }

    // ------------------------------------------------------------ input bar

    fn open_prompt(&mut self, kind: prompt::Kind) {
        // Prefill find/replace with a single-line selection.
        let initial = if matches!(kind, prompt::Kind::Find | prompt::Kind::Replace)
            && !self.editor.sel.is_empty()
        {
            let t = self.editor.selected_text(&self.file.doc);
            if t.contains('\n') { String::new() } else { t }
        } else if let Some(p) = &self.prompt
            && matches!(kind, prompt::Kind::Find | prompt::Kind::Replace)
        {
            p.text(0).to_owned()
        } else {
            String::new()
        };
        let mut p = prompt::Prompt::new(kind, initial);
        if kind == prompt::Kind::Hyperlink {
            p.fields[0].text = self.link_at_caret().unwrap_or_default();
            p.end();
        }
        self.prompt = Some(p);
        self.update_geometry();
        self.update_find_status();
    }

    fn close_prompt(&mut self) {
        self.prompt = None;
        self.find_cache = None;
        self.update_geometry();
    }

    /// All matches of the find text (cached until the text or the document changes).
    fn find_matches(&mut self) -> Vec<(Pos, Pos)> {
        let Some(p) = &self.prompt else {
            return Vec::new();
        };
        if !matches!(p.kind, prompt::Kind::Find | prompt::Kind::Replace) {
            return Vec::new();
        }
        let (needle, case) = (p.text(0).to_owned(), p.match_case);
        if let Some((n, c, v, m)) = &self.find_cache
            && *n == needle
            && *c == case
            && *v == self.doc_version
        {
            return m.clone();
        }
        let m = wp_edit::find_all(&self.file.doc, &needle, case);
        self.find_cache = Some((needle, case, self.doc_version, m.clone()));
        m
    }

    fn update_find_status(&mut self) {
        let matches = self.find_matches();
        let (a, b) = self.editor.sel.ordered();
        let Some(p) = &mut self.prompt else { return };
        if !matches!(p.kind, prompt::Kind::Find | prompt::Kind::Replace) || p.text(0).is_empty() {
            p.status.clear();
            return;
        }
        p.status = match matches.iter().position(|m| *m == (a, b)) {
            Some(i) => format!("{} of {}", i + 1, matches.len()),
            None if matches.is_empty() => "No results".to_owned(),
            None => format!("{} results", matches.len()),
        };
    }

    fn find_step(&mut self, backwards: bool) {
        let Some(p) = &self.prompt else {
            self.open_prompt(prompt::Kind::Find);
            return;
        };
        let (needle, case) = (p.text(0).to_owned(), p.match_case);
        if needle.is_empty() {
            return;
        }
        self.editor.clear_pending();
        self.editor
            .find_next(&self.file.doc, &needle, case, backwards);
        self.ensure_caret_visible();
        self.update_find_status();
    }

    /// Live search while typing: select the first match at or after the selection start.
    fn find_incremental(&mut self) {
        let (a, _) = self.editor.sel.ordered();
        self.editor.sel = Selection::caret(a);
        let Some(p) = &self.prompt else { return };
        let (needle, case) = (p.text(0).to_owned(), p.match_case);
        if !needle.is_empty() && self.editor.find_next(&self.file.doc, &needle, case, false) {
            self.ensure_caret_visible();
        }
        self.update_find_status();
    }

    fn prompt_submit(&mut self, shift: bool) {
        let Some(p) = &self.prompt else { return };
        let (kind, a, b, case) = (
            p.kind,
            p.text(0).to_owned(),
            p.text(1).to_owned(),
            p.match_case,
        );
        match kind {
            prompt::Kind::Find => self.find_step(shift),
            prompt::Kind::Replace => {
                let c = self.editor.replace_next(&mut self.file.doc, &a, &b, case);
                self.apply(c);
                self.ensure_caret_visible();
                self.update_find_status();
            }
            prompt::Kind::Hyperlink => {
                self.close_prompt();
                self.set_hyperlink(a.trim());
            }
            prompt::Kind::Comment => {
                self.close_prompt();
                self.add_comment(&a);
            }
        }
    }

    fn replace_all(&mut self) {
        let Some(p) = &self.prompt else { return };
        let (a, b, case) = (p.text(0).to_owned(), p.text(1).to_owned(), p.match_case);
        let n = match self.editor.replace_all(&mut self.file.doc, &a, &b, case) {
            Some((c, n)) => {
                self.apply(Some(c));
                n
            }
            None => 0,
        };
        if let Some(p) = &mut self.prompt {
            p.status = format!("Replaced {n}");
        }
        self.find_cache = None;
    }

    fn prompt_key(&mut self, input: &KeyInput, event_loop: &ActiveEventLoop) {
        let m = self.modifiers;
        let (ctrl, shift, alt) = (m.control_key(), m.shift_key(), m.alt_key());
        let Some(p) = &mut self.prompt else { return };
        let mut text_changed = false;
        match &input.key {
            Key::Named(NamedKey::Escape) => self.close_prompt(),
            Key::Named(NamedKey::Enter) => self.prompt_submit(shift),
            Key::Named(NamedKey::Tab) => p.next_field(),
            Key::Named(NamedKey::Backspace) => {
                p.backspace();
                text_changed = true;
            }
            Key::Named(NamedKey::Delete) => {
                p.delete();
                text_changed = true;
            }
            Key::Named(NamedKey::ArrowLeft) => p.left(),
            Key::Named(NamedKey::ArrowRight) => p.right(),
            Key::Named(NamedKey::Home) => p.home(),
            Key::Named(NamedKey::End) => p.end(),
            Key::Named(NamedKey::F3) => self.find_step(shift),
            Key::Named(NamedKey::Space) => {
                p.insert(" ");
                text_changed = true;
            }
            Key::Character(ch) if alt && ch.eq_ignore_ascii_case("c") => {
                p.match_case = !p.match_case;
                self.find_cache = None;
                text_changed = true;
            }
            Key::Character(ch)
                if alt && ch.eq_ignore_ascii_case("a") && p.kind == prompt::Kind::Replace =>
            {
                self.replace_all()
            }
            Key::Character(ch) if ctrl && ch.eq_ignore_ascii_case("v") => {
                if let Some(t) = self.clipboard.as_mut().and_then(|c| c.get_text().ok()) {
                    if let Some(p) = &mut self.prompt {
                        p.insert(&t.replace(['\r', '\n'], " "));
                    }
                    text_changed = true;
                }
            }
            Key::Character(ch) if ctrl && ch.eq_ignore_ascii_case("f") => {
                self.close_prompt();
                self.open_prompt(prompt::Kind::Find);
            }
            Key::Character(ch) if ctrl && ch.eq_ignore_ascii_case("h") => {
                self.close_prompt();
                self.open_prompt(prompt::Kind::Replace);
            }
            Key::Character(_) if ctrl && !alt => {
                // Other shortcuts (save, undo, …) still work while the bar is open.
                let saved = self.prompt.take();
                self.key(input.clone(), event_loop);
                if self.prompt.is_none() {
                    self.prompt = saved;
                }
            }
            _ => {
                if let Some(t) = &input.text
                    && !t.chars().any(char::is_control)
                {
                    p.insert(t);
                    text_changed = true;
                }
            }
        }
        if text_changed
            && self
                .prompt
                .as_ref()
                .is_some_and(|p| p.kind == prompt::Kind::Find || p.kind == prompt::Kind::Replace)
        {
            self.find_incremental();
        }
        self.show_caret();
        self.redraw();
    }

    // ------------------------------------------------------------ hyperlinks & comments

    /// Target of a link: its URL, or `#bookmark` for a place in the document.
    fn link_target(&self, link: &wp_model::Link) -> Option<String> {
        match (&link.rel_id, &link.anchor) {
            (Some(id), _) => self.file.doc.hyperlinks.get(id).cloned(),
            (None, Some(a)) => Some(format!("#{a}")),
            _ => None,
        }
    }

    fn link_at_caret(&self) -> Option<String> {
        let l = wp_edit::link_at(&self.file.doc, self.editor.sel.focus)?;
        self.link_target(&l)
    }

    /// Links the selection to `url`, or removes the link when `url` is empty.
    fn set_hyperlink(&mut self, url: &str) {
        let display = url.trim_start_matches("mailto:").to_owned();
        if !url.is_empty() && !self.editor.can_link(&self.file.doc, &display) {
            self.flash("Select text within one paragraph to link it");
            return;
        }
        let tag = if url.is_empty() {
            None
        } else {
            // Bare addresses get a scheme, as in Word.
            let url = if url.starts_with('#') || url.contains(':') {
                url.to_owned()
            } else if url.contains('@') && !url.contains('/') {
                format!("mailto:{url}")
            } else {
                format!("http://{url}")
            };
            self.file.ensure_style("Hyperlink");
            let w = self.file.doc.w_prefix.clone();
            Some(match url.strip_prefix('#') {
                Some(anchor) => wp_model::link_tag(&w, None, Some(anchor)),
                None => {
                    let id = self.file.add_hyperlink(&url);
                    wp_model::link_tag(&w, Some(&id), None)
                }
            })
        };
        let c = self.editor.set_link(&mut self.file.doc, tag, &display);
        if c.is_none() {
            self.flash("No link here");
        }
        self.apply(c);
    }

    /// Opens a link target: web and mail addresses in the default program, bookmarks unsupported.
    fn follow_link(&mut self, target: &str) {
        let lower = target.to_ascii_lowercase();
        if !(lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("mailto:"))
        {
            self.flash(format!("Can't open {target}"));
            return;
        }
        #[cfg(windows)]
        {
            let ok = std::process::Command::new("rundll32")
                .args(["url.dll,FileProtocolHandler", target])
                .spawn()
                .is_ok();
            self.flash(if ok {
                format!("Opening {target}")
            } else {
                format!("Couldn't open {target}")
            });
        }
    }

    /// Comment anchors in the document (cached until it changes).
    fn comment_anchors(&mut self) -> Vec<CommentAnchor> {
        if let Some((v, a)) = &self.anchors_cache
            && *v == self.doc_version
        {
            return a.clone();
        }
        let a = wp_edit::comment_anchors(&self.file.doc);
        self.anchors_cache = Some((self.doc_version, a.clone()));
        a
    }

    /// The comment whose range contains the caret.
    fn comment_at_caret(&mut self) -> Option<i64> {
        let f = self.editor.sel.focus;
        self.comment_anchors()
            .into_iter()
            .rev()
            .find(|a| a.start <= f && f <= a.end)
            .map(|a| a.id)
    }

    fn add_comment(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if !self.editor.can_comment(&self.file.doc) {
            self.flash("Put the cursor in the text to comment on it");
            return;
        }
        let (name, initials) = comments_ui::author();
        let id = self
            .file
            .add_comment(name, initials, &comments_ui::now_iso(), text);
        let c = self.editor.anchor_comment(&mut self.file.doc, id);
        self.show_comments = true;
        self.apply(c);
    }

    fn tracking_now() -> Tracking {
        Tracking {
            author: comments_ui::author().0.clone(),
            date: comments_ui::now_iso(),
        }
    }

    fn toggle_tracking(&mut self) {
        self.editor.tracking = match self.editor.tracking {
            Some(_) => None,
            None => Some(Self::tracking_now()),
        };
        // The setting is saved with the document (Word reopens it with tracking on/off).
        self.file
            .set_track_revisions(self.editor.tracking.is_some());
        self.editor.mark_dirty();
        self.update_title();
        self.flash(if self.editor.tracking.is_some() {
            "Track Changes on"
        } else {
            "Track Changes off"
        });
    }

    fn toggle_markup(&mut self) {
        let hide = !self.engine.hide_markup();
        self.engine.set_hide_markup(hide);
        self.engine.layout(&self.file.doc);
        self.page_cache.clear();
        self.update_geometry();
        self.flash(if hide {
            "Showing the document without markup"
        } else {
            "Showing all markup"
        });
    }

    fn resolve_all(&mut self, accept: bool) {
        let c = self.editor.resolve_all(&mut self.file.doc, accept);
        if c.is_none() {
            self.flash("No tracked changes");
            return;
        }
        self.apply(c);
        self.flash(if accept {
            "Accepted all changes"
        } else {
            "Rejected all changes"
        });
    }

    fn delete_comment(&mut self) {
        let Some(id) = self.comment_at_caret() else {
            self.flash("Put the cursor in a commented range to delete its comment");
            return;
        };
        let c = self.editor.remove_comment(&mut self.file.doc, id);
        self.file.delete_comment(id);
        self.apply(c);
    }

    /// Lays out the comment balloons for the current view (device pixels).
    fn layout_balloons(&mut self, view_w: f32, top: f32, view_h: f32) -> Vec<comments_ui::Balloon> {
        let mut out = Vec::new();
        if self.pane_w <= 0.0 {
            return out;
        }
        let s = self.scale();
        let ppt = self.ppt();
        let (x, w) = (view_w - self.pane_w + 12.0 * s, self.pane_w - 24.0 * s);
        let size = comments_ui::text_size(s);
        let active = self.comment_at_caret();
        let mut next_y = top + 8.0 * s;
        for a in self.comment_anchors() {
            let Some(c) = self.engine.caret(&self.file.doc, to_doc(a.start)) else {
                continue;
            };
            let anchor_y = self.page_screen_top(c.page) + (c.y + c.h * 0.5) * ppt;
            if anchor_y > top + view_h + 200.0 * s {
                break;
            }
            let Some(cm) = self.file.doc.comments.iter().find(|cm| cm.id == a.id) else {
                continue;
            };
            let ui = &self.ui.regular;
            let lines = comments_ui::wrap(|t| ui.measure(t, size), &cm.text, w - 20.0 * s);
            let h = comments_ui::balloon_height(lines.len(), s);
            let y = (anchor_y - 10.0 * s).max(next_y);
            next_y = y + h + 8.0 * s;
            if y + h < top {
                continue;
            }
            out.push(comments_ui::Balloon {
                id: a.id,
                x,
                y,
                w,
                h,
                anchor_y,
                author: if cm.author.is_empty() {
                    "Author".to_owned()
                } else {
                    cm.author.clone()
                },
                when: comments_ui::short_date(&cm.date),
                lines,
                active: active == Some(a.id),
            });
        }
        out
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
        self.editor.clear_pending();
        if extend {
            self.editor.sel.focus = to;
        } else {
            self.editor.sel = Selection::caret(to);
        }
        self.ensure_caret_visible();
    }

    fn key(&mut self, input: KeyInput, event_loop: &ActiveEventLoop) {
        let m = self.modifiers;
        let (ctrl, shift, alt) = (m.control_key(), m.shift_key(), m.alt_key());
        if self.prompt.is_some() {
            self.prompt_key(&input, event_loop);
            return;
        }
        let focus = self.editor.sel.focus;
        let collapsed = self.editor.sel.is_empty();
        let mut vertical = false;

        match input.key.clone() {
            Key::Named(named) => match named {
                NamedKey::F3 => {
                    self.command(if shift { "find_prev" } else { "find_next" }, event_loop)
                }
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
                    if let Some(c) = self.engine.caret(&self.file.doc, to_doc(focus)) {
                        let ppt = self.ppt();
                        let (sx, sy) = (
                            self.page_left(c.page) + c.x * ppt,
                            self.page_screen_top(c.page) + c.y * ppt,
                        );
                        self.scroll += dy;
                        self.clamp_scroll();
                        if let Some((pg, x, y)) = self.screen_to_page(sx, sy)
                            && let Some(p) = self.engine.hit(&self.file.doc, pg, x, y)
                        {
                            self.editor.clear_pending();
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
                NamedKey::Enter if ctrl => self.command("page_break", event_loop),
                NamedKey::Enter => {
                    let c = if shift {
                        self.editor.insert(&mut self.file.doc, "\u{b}")
                    } else {
                        self.editor.split(&mut self.file.doc)
                    };
                    self.apply(c);
                }
                NamedKey::Tab if self.editor.in_table() => {
                    let c = self.editor.next_cell(&mut self.file.doc, shift);
                    self.apply(c);
                    self.ensure_caret_visible();
                }
                NamedKey::Tab => {
                    let c = self.editor.insert(&mut self.file.doc, "\t");
                    self.apply(c);
                }
                NamedKey::Escape => self.editor.sel = Selection::caret(focus),
                NamedKey::Space if ctrl => self.command("clear_format", event_loop),
                NamedKey::Space => {
                    let c = self.editor.insert(&mut self.file.doc, " ");
                    self.apply(c);
                }
                _ => {}
            },
            Key::Character(ch) if ctrl && alt => {
                let cmd = match ch.as_str() {
                    "1" => "style:Heading1",
                    "2" => "style:Heading2",
                    "3" => "style:Heading3",
                    "m" | "M" => "comment",
                    _ => "",
                };
                if cmd.is_empty() {
                    // AltGr (Ctrl+Alt) produces characters on many keyboard layouts.
                    if let Some(text) = &input.text
                        && !text.chars().any(char::is_control)
                    {
                        let c = self.editor.insert(&mut self.file.doc, text);
                        self.apply(c);
                    }
                } else {
                    self.command(cmd, event_loop);
                }
            }
            Key::Character(ch) if ctrl => {
                let cmd = match ch.to_lowercase().as_str() {
                    "n" => "new",
                    "o" => "open",
                    "s" if shift => "save_as",
                    "t" if shift => "track_changes",
                    "s" => "save",
                    "e" if shift => "export_pdf",
                    "e" => "align_center",
                    "z" if shift => "redo",
                    "z" => "undo",
                    "y" => "redo",
                    "x" => "cut",
                    "c" => "copy",
                    "v" => "paste",
                    "a" => "select_all",
                    "b" => "bold",
                    "i" => "italic",
                    "u" => "underline",
                    "l" if shift => "bullets",
                    "l" => "align_left",
                    "r" => "align_right",
                    "j" => "justify",
                    "f" => "find",
                    "h" => "replace",
                    "k" => "hyperlink",
                    "]" => "grow",
                    "[" => "shrink",
                    "=" | "+" => "zoom_in",
                    "-" => "zoom_out",
                    "0" => "zoom_reset",
                    _ => "",
                };
                self.command(cmd, event_loop);
            }
            _ => {
                if let Some(text) = &input.text
                    && !ctrl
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

    fn click(&mut self, event_loop: &ActiveEventLoop) {
        let (x, y) = (self.cursor.x as f32, self.cursor.y as f32);
        if y < self.top() {
            if y < toolbar::HEIGHT_DIP * self.scale() {
                if let Some(tool) = toolbar::hit(&self.buttons, x, y, self.scale()) {
                    self.tool_clicked(tool, event_loop);
                }
            } else if let Some(p) = &mut self.prompt {
                p.click(x);
                self.show_caret();
                self.redraw();
            }
            return;
        }
        if y > self.top() + self.view_size().1 {
            return;
        }
        if self.pane_w > 0.0 && x >= self.view_size().0 - self.pane_w {
            let hit = self
                .balloon_hits
                .iter()
                .find(|(bx, by, bw, bh, _)| x >= *bx && x <= bx + bw && y >= *by && y <= by + bh)
                .map(|b| b.4);
            if let Some(a) =
                hit.and_then(|id| self.comment_anchors().into_iter().find(|a| a.id == id))
            {
                self.editor.clear_pending();
                self.editor.sel = Selection {
                    anchor: a.start,
                    focus: a.end,
                };
                self.ensure_caret_visible();
                self.redraw();
            }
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
        if count == 1
            && self.modifiers.control_key()
            && let Some(l) = wp_edit::link_at(&self.file.doc, pos)
            && l.range.contains(&pos.offset)
            && let Some(t) = self.link_target(&l)
        {
            self.follow_link(&t);
            self.redraw();
            return;
        }
        self.editor.clear_pending();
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
        let (top, view_h) = (self.top(), self.view_size().1);
        // Auto-scroll when dragging past the edges.
        if y < top {
            self.scroll += y - top;
            y = top;
        } else if y > top + view_h {
            self.scroll += y - top - view_h;
            y = top + view_h;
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
        let top_px = self.top();
        let (view_w, view_h) = self.view_size();
        let n = self.engine.page_count();

        // Visible pages and their display lists.
        let first = self
            .page_tops
            .partition_point(|&t| t <= self.scroll)
            .saturating_sub(1);
        let mut visible = Vec::new();
        for i in first..n {
            let top = self.page_screen_top(i);
            if top > top_px + view_h {
                break;
            }
            let (pw, ph) = self.engine.page_size(i);
            if top + ph * ppt < top_px {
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
        // Find matches on the visible pages.
        let mut match_rects = Vec::new();
        if self.prompt.is_some() {
            let shown: Vec<usize> = visible.iter().map(|v| v.0).collect();
            for (s, e) in self.find_matches() {
                if !self
                    .engine
                    .caret(&self.file.doc, to_doc(s))
                    .is_some_and(|c| shown.contains(&c.page))
                {
                    continue;
                }
                for (p, x, y, w, h) in
                    self.engine
                        .selection_rects(&self.file.doc, to_doc(s), to_doc(e))
                {
                    if let Some((l, t)) = geo(p) {
                        match_rects.push((l + x * ppt, t + y * ppt, w * ppt, h * ppt));
                    }
                }
            }
        }
        let caret = self
            .engine
            .caret(&self.file.doc, to_doc(self.editor.sel.focus));
        let caret_rect = caret
            .filter(|_| self.editor.sel.is_empty() && self.caret_on)
            .and_then(|c| geo(c.page).map(|(l, t)| (l + c.x * ppt, t + c.y * ppt, c.h * ppt)));
        // Commented ranges on the visible pages, and the balloons.
        let mut comment_rects = Vec::new();
        if self.pane_w > 0.0 {
            let shown: Vec<usize> = visible.iter().map(|v| v.0).collect();
            let active = self.comment_at_caret();
            for an in self.comment_anchors() {
                if !self
                    .engine
                    .caret(&self.file.doc, to_doc(an.start))
                    .is_some_and(|c| shown.contains(&c.page))
                {
                    continue;
                }
                let alpha = if active == Some(an.id) { 140 } else { 70 };
                for (p, x, y, w, h) in
                    self.engine
                        .selection_rects(&self.file.doc, to_doc(an.start), to_doc(an.end))
                {
                    if let Some((l, t)) = geo(p) {
                        comment_rects.push((l + x * ppt, t + y * ppt, w * ppt, h * ppt, alpha));
                    }
                }
            }
        }
        // Misspelled words on the visible pages (not the word being typed).
        let mut squiggles = Vec::new();
        if self.spell_on {
            let caret = self.editor.sel.is_empty().then_some(self.editor.sel.focus);
            let pages: Vec<usize> = visible.iter().map(|v| v.0).collect();
            for page in pages {
                for p in self.page_paragraphs(page) {
                    for r in self.misspellings(p) {
                        if caret.is_some_and(|c| c.same_para(&p) && c.offset == r.end) {
                            continue;
                        }
                        for (pg, x, y, w, h) in self.engine.selection_rects(
                            &self.file.doc,
                            to_doc(p.at(r.start)),
                            to_doc(p.at(r.end)),
                        ) {
                            if pg == page
                                && let Some((l, t)) = geo(pg)
                            {
                                squiggles.push((
                                    l + x * ppt,
                                    t + (y + h) * ppt - 3.0 * scale,
                                    w * ppt,
                                ));
                            }
                        }
                    }
                }
            }
        }
        let balloons = self.layout_balloons(view_w, top_px, view_h);
        self.balloon_hits = balloons
            .iter()
            .map(|b| (b.x, b.y, b.w, b.h, b.id))
            .collect();
        let pane_w = self.pane_w;
        let tb_state = self.toolbar_state();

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
            "Page {page_no} of {n}    {} word{}{}",
            self.words,
            if self.words == 1 { "" } else { "s" },
            if self.editor.tracking.is_some() {
                "    Track Changes: On"
            } else {
                ""
            }
        );
        let link = self
            .link_at_caret()
            .map(|t| format!("{t} (Ctrl+Click to open)"));
        let right_text = match (&self.status, self.hover_tool, link) {
            (_, Some(t), _) => format!("{}    {:.0}%", toolbar::tooltip(t), self.zoom * 100.0),
            (Some((msg, _)), None, _) => format!("{msg}    {:.0}%", self.zoom * 100.0),
            (None, None, Some(l)) => format!("{l}    {:.0}%", self.zoom * 100.0),
            (None, None, None) => format!("{:.0}%", self.zoom * 100.0),
        };

        let App {
            surface,
            engine,
            glyphs,
            images,
            file,
            ui,
            buttons,
            hover_tool,
            prompt,
            caret_on,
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
            for (x, y, w, h, alpha) in &comment_rects {
                canvas.blend_rect(*x, *y, *w, *h, comments_ui::RANGE_COLOR, *alpha);
            }
            if pane_w > 0.0 {
                comments_ui::draw(
                    canvas,
                    &engine.fonts,
                    glyphs,
                    ui,
                    view_w - pane_w,
                    top_px,
                    pane_w,
                    view_h,
                    &balloons,
                    scale,
                );
            }
            // Red wavy underline.
            let step = (2.0 * scale).max(2.0);
            for (x, y, w) in &squiggles {
                let mut sx = *x;
                let mut up = false;
                while sx < x + w {
                    let dy = if up { 0.0 } else { 1.5 * scale };
                    canvas.fill_rect(sx, y + dy, step.min(x + w - sx), scale.max(1.0), 0xe81123);
                    sx += step;
                    up = !up;
                }
            }
            for (x, y, w, h) in &match_rects {
                canvas.blend_rect(*x, *y, *w, *h, 0xffd400, 110);
            }
            for (x, y, w, h) in &sel_rects {
                canvas.blend_rect(*x, *y, *w, *h, SELECTION, 80);
            }
            if let Some((x, y, h)) = caret_rect {
                canvas.fill_rect(x, y, (1.5 * scale).round().max(1.0), h, 0x000000);
            }
            // Chrome is drawn last so pages scroll underneath it.
            toolbar::draw(
                canvas,
                &engine.fonts,
                glyphs,
                ui,
                buttons,
                &tb_state,
                *hover_tool,
                view_w,
                scale,
            );
            if let Some(p) = prompt {
                p.draw(
                    canvas,
                    &engine.fonts,
                    glyphs,
                    &ui.regular,
                    toolbar::HEIGHT_DIP * scale,
                    view_w,
                    scale,
                    *caret_on,
                );
            }
            let status_h = STATUS_DIP * scale;
            let sy = canvas.height as f32 - status_h;
            canvas.fill_rect(0.0, sy, view_w, status_h, 0xf3f3f3);
            canvas.fill_rect(0.0, sy, view_w, 1.0, 0xd6d6d6);
            let size = 12.0 * scale;
            let base = sy + status_h / 2.0 + size * 0.35;
            ui.regular.draw(
                canvas,
                &engine.fonts,
                glyphs,
                &left_text,
                12.0 * scale,
                base,
                size,
                0x444444,
            );
            let rw = ui.regular.measure(&right_text, size);
            ui.regular.draw(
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
    let sep = PredefinedMenuItem::separator;
    let file = Submenu::new("&File", true);
    let _ = file.append_items(&[
        &item("new", "&New", Some("CmdOrCtrl+N")),
        &item("open", "&Open\u{2026}", Some("CmdOrCtrl+O")),
        &item("save", "&Save", Some("CmdOrCtrl+S")),
        &item("save_as", "Save &As\u{2026}", Some("CmdOrCtrl+Shift+S")),
        &sep(),
        &item(
            "export_pdf",
            "&Export as PDF\u{2026}",
            Some("CmdOrCtrl+Shift+E"),
        ),
        &sep(),
        &item("exit", "E&xit", None),
    ]);
    let edit = Submenu::new("&Edit", true);
    let _ = edit.append_items(&[
        &item("undo", "&Undo", Some("CmdOrCtrl+Z")),
        &item("redo", "&Redo", Some("CmdOrCtrl+Y")),
        &sep(),
        &item("cut", "Cu&t", Some("CmdOrCtrl+X")),
        &item("copy", "&Copy", Some("CmdOrCtrl+C")),
        &item("paste", "&Paste", Some("CmdOrCtrl+V")),
        &sep(),
        &item("select_all", "Select &All", Some("CmdOrCtrl+A")),
    ]);
    let view = Submenu::new("&View", true);
    let _ = view.append_items(&[
        &item("zoom_in", "Zoom &In", Some("CmdOrCtrl+=")),
        &item("zoom_out", "Zoom &Out", Some("CmdOrCtrl+-")),
        &item("zoom_reset", "&Actual Size", Some("CmdOrCtrl+0")),
    ]);
    let insert = Submenu::new("&Insert", true);
    let _ = insert.append_items(&[
        &item("insert_picture", "&Picture\u{2026}", None),
        &item("page_break", "Page &Break", Some("CmdOrCtrl+Enter")),
        &sep(),
        &item("hyperlink", "&Link\u{2026}", Some("CmdOrCtrl+K")),
        &item("remove_link", "&Remove Link", None),
    ]);
    let styles = Submenu::new("&Style", true);
    for (i, (id, name)) in BUILTIN_STYLES.iter().enumerate() {
        let accel = match i {
            3 => Some("CmdOrCtrl+Alt+1"),
            4 => Some("CmdOrCtrl+Alt+2"),
            5 => Some("CmdOrCtrl+Alt+3"),
            _ => None,
        };
        let _ = styles.append(&item(&format!("style:{id}"), name, accel));
    }
    let format = Submenu::new("F&ormat", true);
    let _ = format.append_items(&[
        &item("bold", "&Bold", Some("CmdOrCtrl+B")),
        &item("italic", "&Italic", Some("CmdOrCtrl+I")),
        &item("underline", "&Underline", Some("CmdOrCtrl+U")),
        &item("strike", "Stri&kethrough", None),
        &item("superscript", "Su&perscript", None),
        &item("subscript", "Subs&cript", None),
        &item("grow", "&Grow Font", Some("CmdOrCtrl+]")),
        &item("shrink", "S&hrink Font", Some("CmdOrCtrl+[")),
        &item("clear_format", "Clear &Formatting", Some("CmdOrCtrl+Space")),
        &sep(),
        &item("align_left", "Align &Left", Some("CmdOrCtrl+L")),
        &item("align_center", "C&enter", Some("CmdOrCtrl+E")),
        &item("align_right", "Align &Right", Some("CmdOrCtrl+R")),
        &item("justify", "&Justify", Some("CmdOrCtrl+J")),
        &sep(),
        &item("bullets", "B&ullets", Some("CmdOrCtrl+Shift+L")),
        &item("numbering", "&Numbering", None),
        &item("indent_more", "Increase In&dent", None),
        &item("indent_less", "Decrease Inden&t", None),
        &sep(),
        &styles,
    ]);
    let table = Submenu::new("&Table", true);
    let sizes = Submenu::new("&Insert Table", true);
    for (r, c) in [
        (1, 2),
        (2, 2),
        (2, 3),
        (3, 3),
        (3, 4),
        (4, 4),
        (5, 5),
        (6, 4),
        (8, 6),
        (10, 4),
    ] {
        let _ = sizes.append(&item(
            &format!("table:{r}x{c}"),
            &format!("{r} rows \u{00d7} {c} columns"),
            None,
        ));
    }
    let _ = table.append_items(&[
        &sizes,
        &sep(),
        &item("row_above", "Insert Row &Above", None),
        &item("row_below", "Insert Row &Below", None),
        &item("col_left", "Insert Column &Left", None),
        &item("col_right", "Insert Column &Right", None),
        &sep(),
        &item("delete_row", "Delete Ro&w", None),
        &item("delete_col", "Delete Colu&mn", None),
        &item("delete_table", "&Delete Table", None),
    ]);
    let review = Submenu::new("&Review", true);
    let _ = review.append_items(&[
        &item("comment", "New &Comment\u{2026}", Some("CmdOrCtrl+Alt+M")),
        &item("delete_comment", "&Delete Comment", None),
        &item("toggle_comments", "&Show Comments", None),
        &sep(),
        &item("toggle_spell", "Check S&pelling as You Type", None),
        &sep(),
        &item("track_changes", "&Track Changes", Some("CmdOrCtrl+Shift+T")),
        &item("show_markup", "Show &Markup", None),
        &item("accept_all", "&Accept All Changes", None),
        &item("reject_all", "Re&ject All Changes", None),
    ]);
    let help = Submenu::new("&Help", true);
    let _ = help.append_items(&[&item("about", "&About ox-office", None)]);
    let menu = Menu::new();
    let _ = menu.append_items(&[
        &file, &edit, &view, &insert, &format, &table, &review, &help,
    ]);
    menu
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        #[allow(unused_mut)]
        // Under automation the window stays hidden and never takes focus.
        let mut attrs = Window::default_attributes()
            .with_title(APP)
            .with_inner_size(LogicalSize::new(1180.0, 860.0))
            .with_min_inner_size(LogicalSize::new(400.0, 300.0))
            .with_visible(!self.automation)
            .with_active(!self.automation);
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
            UserEvent::Automation(body, reply) => {
                let r = self.automation(&body, event_loop);
                let _ = reply.send(r);
            }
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
                let input = KeyInput {
                    key: event.key_without_modifiers(),
                    text: event.text.as_ref().map(|t| t.to_string()),
                };
                self.key(input, event_loop);
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                if let Some(p) = &mut self.prompt {
                    p.insert(&text);
                    if matches!(p.kind, prompt::Kind::Find | prompt::Kind::Replace) {
                        self.find_incremental();
                    }
                } else {
                    let c = self.editor.insert(&mut self.file.doc, &text);
                    self.apply(c);
                }
                self.show_caret();
                self.redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = position;
                let (x, y) = (position.x as f32, position.y as f32);
                let in_toolbar = y < self.top();
                let hover = if in_toolbar {
                    toolbar::hit(&self.buttons, x, y, self.scale())
                } else {
                    None
                };
                if hover != self.hover_tool {
                    self.hover_tool = hover;
                    self.redraw();
                }
                if let Some(w) = &self.window {
                    let in_doc = !in_toolbar && y <= self.top() + self.view_size().1;
                    w.set_cursor(if in_doc {
                        CursorIcon::Text
                    } else {
                        CursorIcon::Default
                    });
                }
                if self.dragging {
                    self.drag();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if self.hover_tool.take().is_some() {
                    self.redraw();
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => self.click(event_loop),
                ElementState::Released => self.dragging = false,
            },
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } => self.context_menu(),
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
    let automation_port = automation::port_from_env();
    let mut args = std::env::args_os().skip(1);
    let mut arg = None;
    while let Some(a) = args.next() {
        if a == "--automation" {
            args.next();
        } else if arg.is_none() {
            arg = Some(PathBuf::from(a));
        }
    }
    let arg = arg.or_else(|| std::env::var_os("OX_DOC").map(PathBuf::from));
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
    app.automation = automation_port.is_some();
    if let Some(msg) = open_error {
        app.error("Couldn't open document", msg);
    }

    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .expect("event loop");
    if let Some(port) = automation_port {
        automation::serve(port, event_loop.create_proxy());
    }
    let proxy: Mutex<EventLoopProxy<UserEvent>> = Mutex::new(event_loop.create_proxy());
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let _ = proxy
            .lock()
            .unwrap()
            .send_event(UserEvent::Menu(e.id.0.clone()));
    }));
    event_loop.run_app(&mut app).expect("run app");
}
