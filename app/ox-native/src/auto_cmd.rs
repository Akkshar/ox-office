//! Automation commands (see `automation.rs`), run on the UI thread.

use std::path::PathBuf;

use serde_json::{Value, json};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, ModifiersState, NamedKey, SmolStr};
use wp_edit::{CellRef, Editor, Pos, Selection};
use wp_model::{Align, Block};

use crate::{App, KeyInput, prompt};

fn pos_json(p: Pos) -> Value {
    json!({
        "block": p.block,
        "cell": p.cell.map(|c| [c.row, c.col, c.para]),
        "offset": p.offset,
    })
}

fn pos_from(v: &Value) -> Option<Pos> {
    let cell = v.get("cell").and_then(Value::as_array).and_then(|c| {
        Some(CellRef {
            row: c.first()?.as_u64()? as usize,
            col: c.get(1)?.as_u64()? as usize,
            para: c.get(2)?.as_u64()? as usize,
        })
    });
    Some(Pos {
        block: v.get("block")?.as_u64()? as usize,
        cell,
        offset: v.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize,
    })
}

/// A key name as in Playwright (`Enter`, `ArrowLeft`, `a`, …) -> winit key and its text.
fn key_from(name: &str, shift: bool) -> KeyInput {
    let named = match name {
        "Enter" => Some(NamedKey::Enter),
        "Tab" => Some(NamedKey::Tab),
        "Backspace" => Some(NamedKey::Backspace),
        "Delete" => Some(NamedKey::Delete),
        "Escape" => Some(NamedKey::Escape),
        "ArrowLeft" => Some(NamedKey::ArrowLeft),
        "ArrowRight" => Some(NamedKey::ArrowRight),
        "ArrowUp" => Some(NamedKey::ArrowUp),
        "ArrowDown" => Some(NamedKey::ArrowDown),
        "Home" => Some(NamedKey::Home),
        "End" => Some(NamedKey::End),
        "PageUp" => Some(NamedKey::PageUp),
        "PageDown" => Some(NamedKey::PageDown),
        "F3" => Some(NamedKey::F3),
        "Space" | " " => Some(NamedKey::Space),
        _ => None,
    };
    match named {
        Some(k) => KeyInput {
            key: Key::Named(k),
            text: match k {
                NamedKey::Space => Some(" ".into()),
                NamedKey::Enter => Some("\r".into()),
                NamedKey::Tab => Some("\t".into()),
                _ => None,
            },
        },
        None => {
            let text = if shift {
                name.to_uppercase()
            } else {
                name.to_owned()
            };
            KeyInput {
                key: Key::Character(SmolStr::new(name.to_lowercase())),
                text: Some(text),
            }
        }
    }
}

impl App {
    /// Runs one automation request and returns the JSON reply.
    pub(crate) fn automation(&mut self, body: &str, event_loop: &ActiveEventLoop) -> String {
        let reply = match serde_json::from_str::<Value>(body) {
            Ok(v) => match self.automation_op(&v, event_loop) {
                Ok(result) => json!({ "ok": true, "result": result, "state": self.auto_state() }),
                Err(e) => json!({ "ok": false, "error": e, "state": self.auto_state() }),
            },
            Err(e) => json!({ "ok": false, "error": format!("bad JSON: {e}") }),
        };
        self.redraw();
        reply.to_string()
    }

    fn automation_op(&mut self, v: &Value, event_loop: &ActiveEventLoop) -> Result<Value, String> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        let path = || s("path").map(PathBuf::from).ok_or("missing path");
        self.last_error = None;
        match s("op").as_deref().ok_or("missing op")? {
            "state" => {}
            "type" => {
                for ch in s("text").unwrap_or_default().chars() {
                    let input = match ch {
                        '\n' => key_from("Enter", false),
                        '\t' => key_from("Tab", false),
                        ' ' => key_from("Space", false),
                        c => KeyInput {
                            key: Key::Character(SmolStr::new(c.to_lowercase().to_string())),
                            text: Some(c.to_string()),
                        },
                    };
                    self.modifiers = ModifiersState::empty();
                    self.key(input, event_loop);
                }
            }
            "key" => {
                let mut m = ModifiersState::empty();
                m.set(ModifiersState::CONTROL, b("ctrl"));
                m.set(ModifiersState::SHIFT, b("shift"));
                m.set(ModifiersState::ALT, b("alt"));
                let input = key_from(&s("key").ok_or("missing key")?, b("shift"));
                let times = v.get("times").and_then(Value::as_u64).unwrap_or(1);
                for _ in 0..times {
                    self.modifiers = m;
                    self.key(input.clone(), event_loop);
                }
                self.modifiers = ModifiersState::empty();
            }
            "command" => self.command(&s("id").ok_or("missing id")?, event_loop),
            "select" => {
                let anchor = v.get("anchor").and_then(pos_from).ok_or("missing anchor")?;
                let focus = v.get("focus").and_then(pos_from).unwrap_or(anchor);
                for p in [anchor, focus] {
                    let text = &wp_edit::para(&self.file.doc, p)
                        .ok_or("no paragraph there")?
                        .text;
                    if !text.is_char_boundary(p.offset) {
                        return Err(format!("offset {} is not a character boundary", p.offset));
                    }
                }
                self.editor.clear_pending();
                self.editor.sel = Selection { anchor, focus };
                self.ensure_caret_visible();
            }
            "new" => {
                // A fresh document and default view settings, so tests start from scratch.
                self.prompt = None;
                self.show_comments = true;
                self.spell_on = true;
                self.engine.set_hide_markup(false);
                self.new_document();
            }
            "open" => self.open_path(path()?),
            "save_as" => {
                self.next_path = Some(path()?);
                self.save(true);
            }
            "export_pdf" => {
                self.next_path = Some(path()?);
                self.export_pdf();
            }
            "insert_picture" => {
                self.next_path = Some(path()?);
                self.insert_picture();
            }
            "insert_table" => {
                let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(2) as usize;
                self.insert_table(n("rows"), n("cols"));
            }
            "prompt_text" => {
                // Types into the focused field of the open input bar.
                let p = self.prompt.as_mut().ok_or("no input bar open")?;
                p.insert(&s("text").unwrap_or_default());
                if matches!(p.kind, prompt::Kind::Find | prompt::Kind::Replace) {
                    self.find_incremental();
                }
            }
            "misspellings" => {
                let at = pos_from(v).ok_or("missing position")?;
                let text = wp_edit::para(&self.file.doc, at)
                    .map(|p| p.text.clone())
                    .ok_or("no paragraph there")?;
                let words: Vec<String> = self
                    .misspellings(at)
                    .into_iter()
                    .map(|r| text[r].to_owned())
                    .collect();
                return Ok(json!(words));
            }
            "suggest" => {
                // What the right-click menu would offer at a position (and arms its commands).
                let at = pos_from(v).ok_or("missing position")?;
                self.editor.sel = Selection::caret(at);
                return Ok(json!(self.prepare_spell(at)));
            }
            "click" => {
                let x = v.get("x").and_then(Value::as_f64).ok_or("missing x")?;
                let y = v.get("y").and_then(Value::as_f64).ok_or("missing y")?;
                self.cursor = winit::dpi::PhysicalPosition::new(x, y);
                self.last_click = None;
                self.click(event_loop);
                self.dragging = false;
            }
            "page_text" => {
                // The text runs drawn on a page (body, headers, footers, notes), in draw order.
                let page = v.get("page").and_then(Value::as_u64).unwrap_or(0) as usize;
                if page >= self.engine.page_count() {
                    return Err(format!("no page {page}"));
                }
                let dp = self.engine.page_display(&self.file.doc, page);
                let runs: Vec<String> = dp
                    .items
                    .iter()
                    .filter_map(|it| match it {
                        ox_display::Item::Glyphs(g) => Some(g.text.clone()),
                        _ => None,
                    })
                    .collect();
                return Ok(json!(runs));
            }
            "balloons" => {
                return Ok(json!(
                    self.balloon_hits
                        .iter()
                        .map(|(x, y, w, h, id)| json!({"id": id, "x": x, "y": y, "w": w, "h": h}))
                        .collect::<Vec<_>>()
                ));
            }
            "screenshot" => {
                let p = path()?;
                self.screenshot(&p)?;
                return Ok(json!(p.display().to_string()));
            }
            "quit" => {
                event_loop.exit();
            }
            other => return Err(format!("unknown op {other}")),
        }
        match self.last_error.take() {
            Some(e) => Err(e),
            None => Ok(Value::Null),
        }
    }

    /// Everything a test may want to assert on.
    pub(crate) fn auto_state(&mut self) -> Value {
        let doc = &self.file.doc;
        let w = doc.w_prefix.clone();
        let mut paragraphs = Vec::new();
        let mut links = Vec::new();
        let mut tables = 0;
        for (i, b) in doc.body.iter().enumerate() {
            match b {
                Block::Para(p) => {
                    paragraphs.push(json!({
                        "block": i,
                        "text": p.text,
                        "style": p.props.style,
                    }));
                    for l in p.links(&w) {
                        links.push(json!({
                            "text": p.text[l.range.clone()],
                            "target": l.rel_id.as_ref().and_then(|id| doc.hyperlinks.get(id)).cloned()
                                .or_else(|| l.anchor.as_ref().map(|a| format!("#{a}"))),
                        }));
                    }
                }
                Block::Table(t) => {
                    tables += 1;
                    for (r, row) in t.rows.iter().enumerate() {
                        for (c, cell) in row.cells.iter().enumerate() {
                            for (k, cb) in cell.blocks.iter().enumerate() {
                                if let Block::Para(p) = cb {
                                    paragraphs.push(json!({
                                        "block": i,
                                        "cell": [r, c, k],
                                        "text": p.text,
                                        "style": p.props.style,
                                    }));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let comments: Vec<Value> = self
            .comment_anchors()
            .iter()
            .filter_map(|a| {
                let c = self.file.doc.comments.iter().find(|c| c.id == a.id)?;
                Some(json!({
                    "id": c.id, "author": c.author, "text": c.text,
                    "start": pos_json(a.start), "end": pos_json(a.end),
                }))
            })
            .collect();
        let t = self.toolbar_state();
        let (a, f) = (self.editor.sel.anchor, self.editor.sel.focus);
        let find_matches = self.prompt.is_some().then(|| self.find_matches().len());
        let window = self.window.as_ref().map(|w| {
            let s = w.inner_size();
            json!({"width": s.width, "height": s.height, "visible": w.is_visible()})
        });
        json!({
            "title": self.window.as_ref().map(|w| w.title()),
            "path": self.path.as_ref().map(|p| p.display().to_string()),
            "dirty": self.editor.is_dirty(),
            "pages": self.engine.page_count(),
            "words": self.words,
            "status": self.status.as_ref().map(|s| s.0.clone()),
            "paragraphs": paragraphs,
            "tables": tables,
            "selection": {
                "anchor": pos_json(a),
                "focus": pos_json(f),
                "text": self.editor.selected_text(&self.file.doc),
            },
            "format": {
                "style": t.style, "font": t.font, "size": t.size, "bold": t.bold,
                "italic": t.italic, "underline": t.underline, "strike": t.strike,
                "superscript": t.superscript, "subscript": t.subscript,
                "align": match t.align {
                    Some(Align::Center) => "center",
                    Some(Align::Right) => "right",
                    Some(Align::Justify) => "justify",
                    _ => "left",
                },
                "bullets": t.bullets, "numbering": t.numbering,
            },
            "prompt": self.prompt.as_ref().map(|p| json!({
                "kind": format!("{:?}", p.kind),
                "fields": p.fields.iter().map(|f| f.text.clone()).collect::<Vec<_>>(),
                "focus": p.focus,
                "status": p.status,
                "match_case": p.match_case,
            })),
            "find_matches": find_matches,
            "links": links,
            "link_at_caret": self.link_at_caret(),
            "comments": comments,
            "comments_pane": self.pane_w > 0.0,
            "revisions": Editor::has_revisions(&self.file.doc),
            "tracking": self.editor.tracking.is_some(),
            "hide_markup": self.engine.hide_markup(),
            "can_undo": self.editor.can_undo(),
            "spell_check": self.spell_on,
            "window": window,
        })
    }

    /// Renders the window's current frame (not the screen) to a PNG.
    fn screenshot(&mut self, path: &std::path::Path) -> Result<(), String> {
        self.caret_on = true;
        let surface = self.surface.as_mut().ok_or("no window")?;
        surface.capture_next = true;
        self.draw();
        let surface = self.surface.as_mut().ok_or("no window")?;
        let (w, h) = surface.size();
        let pixels = surface.captured.take().ok_or("nothing drawn")?;
        let mut img = image::RgbImage::new(w, h);
        for (p, px) in img.pixels_mut().zip(&pixels) {
            *p = image::Rgb([(px >> 16) as u8, (px >> 8) as u8, *px as u8]);
        }
        img.save(path).map_err(|e| e.to_string())
    }
}
