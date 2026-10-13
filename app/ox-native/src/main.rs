//! Native ox-office shell (ADR-004): a winit window with CPU rendering.
//!
//!     ox-native [file.docx]        (or set OX_DOC; default corpus/self/long-1000p.docx)
//!
//! When `OX_BENCH_OUT` is set it records startup marks, waits for background layout to finish,
//! runs a scripted scroll and writes a JSON report for `tools/bench/startup.ps1`. The marks use
//! the same keys as ox-shell: `setup` = window created, `js_start` = first layout chunk ready,
//! `first_frame` = first frame presented.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bench;
mod cpu;
mod document;

use std::sync::Arc;
use std::time::Instant;

use document::{DocState, FIRST_CHUNK, LayoutInput};
use ox_fonts::FontFace;
use ox_text::Shaper;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};
use wp_layout::{PageSetup, ParaFormat, ParaLines};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const SCROLL_FRAMES: usize = 240;
const SCROLL_STEP_DIP: f32 = 60.0;
const JUMP_PAGE: usize = 500;
const AFTER_JUMP_FRAMES: usize = 120;

enum UserEvent {
    /// Background layout finished: line skeletons for paragraphs FIRST_CHUNK.., and its duration.
    LayoutDone(Vec<ParaLines>, f64),
}

#[derive(Default)]
enum Bench {
    #[default]
    Off,
    WaitingForLayout,
    Scrolling(Vec<f64>),
    AfterJump {
        jump_ms: f64,
        times: Vec<f64>,
    },
}

struct App {
    proxy: EventLoopProxy<UserEvent>,
    input: LayoutInput,
    window: Option<Arc<Window>>,
    surface: Option<cpu::CpuSurface>,
    doc: Option<DocState>,
    scroll_y: f32,
    first_frame_done: bool,
    layout_full_ms: f64,
    bench: Bench,
    scroll_times: Vec<f64>,
}

impl App {
    fn scale(&self) -> f32 {
        self.window
            .as_ref()
            .map_or(1.0, |w| w.scale_factor() as f32)
    }

    fn clamp_scroll(&mut self) {
        let (Some(doc), Some(surface)) = (&self.doc, &self.surface) else {
            return;
        };
        let max = (doc.height_px(self.scale()) - surface.size().1 as f32).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max);
    }

    fn redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// Draws a frame and returns how long it took (render + present), in ms.
    fn draw(&mut self) -> f64 {
        let t = Instant::now();
        let scale = self.scale();
        let (Some(surface), Some(doc)) = (&mut self.surface, &mut self.doc) else {
            return 0.0;
        };
        let scroll = self.scroll_y;
        surface.frame(|canvas| doc.render(canvas, scroll, scale));
        t.elapsed().as_secs_f64() * 1000.0
    }

    fn start_background_layout(&self) {
        let input = self.input.clone();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let t = Instant::now();
            let n = input.doc.body.len();
            let lines = input.break_lines(FIRST_CHUNK.min(n)..n);
            let _ = proxy.send_event(UserEvent::LayoutDone(
                lines,
                t.elapsed().as_secs_f64() * 1000.0,
            ));
        });
    }

    fn bench_step(&mut self, frame_ms: f64) {
        let scale = self.scale();
        match &mut self.bench {
            Bench::Scrolling(times) => {
                times.push(frame_ms);
                if times.len() < SCROLL_FRAMES {
                    self.scroll_y += SCROLL_STEP_DIP * self.scale();
                } else {
                    self.scroll_times = std::mem::take(times);
                    let page = JUMP_PAGE.min(
                        self.doc
                            .as_ref()
                            .unwrap()
                            .pagination
                            .page_count()
                            .saturating_sub(1),
                    );
                    self.scroll_y = self.doc.as_ref().unwrap().page_top_px(page, self.scale());
                    self.bench = Bench::AfterJump {
                        jump_ms: f64::NAN,
                        times: Vec::new(),
                    };
                }
                self.clamp_scroll();
                self.redraw();
            }
            Bench::AfterJump { jump_ms, times } => {
                if jump_ms.is_nan() {
                    *jump_ms = frame_ms;
                } else {
                    times.push(frame_ms);
                }
                if times.len() < AFTER_JUMP_FRAMES {
                    self.scroll_y += SCROLL_STEP_DIP * self.scale();
                    self.clamp_scroll();
                    self.redraw();
                } else {
                    let doc = self.doc.as_ref().unwrap();
                    let (w, h) = self.surface.as_ref().unwrap().size();
                    let report = serde_json::json!({
                        "renderer": "cpu",
                        "window_px": [w, h],
                        "scale": scale,
                        "paragraphs": doc.laid_out(),
                        "pages": doc.pagination.page_count(),
                        "layout_background_ms": (self.layout_full_ms * 10.0).round() / 10.0,
                        "scroll_frame_ms": bench::stats(&self.scroll_times),
                        "jump_to_page_500_ms": (*jump_ms * 1000.0).round() / 1000.0,
                        "after_jump_frame_ms": bench::stats(times),
                        "glyph_cache_entries": doc.glyph_cache_len(),
                    });
                    bench::write_report(report);
                    self.bench = Bench::Off;
                }
            }
            _ => {}
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("ox-office")
            .with_inner_size(LogicalSize::new(1280.0, 820.0));
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
        bench::record("setup");

        let mut surface = cpu::CpuSurface::new(window.clone());
        let size = window.inner_size();
        surface.resize(size.width, size.height);
        self.surface = Some(surface);
        self.window = Some(window);

        self.doc = Some(DocState::new(self.input.clone()));
        bench::record("js_start");
        self.start_background_layout();
        self.redraw();
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::LayoutDone(lines, ms) => {
                self.layout_full_ms = ms;
                if let Some(doc) = &mut self.doc {
                    doc.append(lines);
                }
                bench::record("layout_done");
                if matches!(self.bench, Bench::WaitingForLayout) {
                    self.bench = Bench::Scrolling(Vec::with_capacity(SCROLL_FRAMES));
                }
                self.redraw();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(s) = &mut self.surface {
                    s.resize(size.width, size.height);
                }
                self.clamp_scroll();
                self.redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 3.0 * 16.0 * self.scale(),
                    MouseScrollDelta::PixelDelta(p) => p.y as f32,
                };
                self.scroll_y -= dy;
                self.clamp_scroll();
                self.redraw();
            }
            WindowEvent::RedrawRequested => {
                let ms = self.draw();
                if !self.first_frame_done {
                    self.first_frame_done = true;
                    bench::record("first_frame");
                    if bench::enabled() {
                        self.bench = if self.layout_full_ms > 0.0 {
                            Bench::Scrolling(Vec::with_capacity(SCROLL_FRAMES))
                        } else {
                            Bench::WaitingForLayout
                        };
                    }
                    if matches!(self.bench, Bench::Scrolling(_)) {
                        self.redraw();
                    }
                    return;
                }
                self.bench_step(ms);
            }
            _ => {}
        }
    }
}

fn main() {
    bench::start_clock();
    let path = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("OX_DOC").ok())
        .unwrap_or_else(|| "corpus/self/long-1000p.docx".into());
    let doc = wp_docx::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let face = FontFace::system("calibri.ttf").expect("Calibri");
    let input = LayoutInput {
        doc: Arc::new(doc),
        shaper: Arc::new(Shaper::word_defaults(&face)),
        face,
        // Word's defaults: 1.16 multiple (13.9pt on 12pt), 8pt after.
        fmt: ParaFormat {
            size_pt: 11.0,
            line_multiple: 13.9 / 12.0,
            space_after_pt: 8.0,
        },
        setup: PageSetup::A4,
    };

    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .expect("event loop");
    let mut app = App {
        proxy: event_loop.create_proxy(),
        input,
        window: None,
        surface: None,
        doc: None,
        scroll_y: 0.0,
        first_frame_done: false,
        layout_full_ms: 0.0,
        bench: Bench::Off,
        scroll_times: Vec::new(),
    };
    event_loop.run_app(&mut app).expect("run app");
}
