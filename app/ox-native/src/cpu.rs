//! CPU presentation: softbuffer only, no GPU device. Drawing goes through `ox_display::Canvas`.

use std::num::NonZeroU32;
use std::sync::Arc;

use ox_display::Canvas;
use winit::window::Window;

pub struct CpuSurface {
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    size: (u32, u32),
    /// Keep a copy of the next frame (for automation screenshots).
    pub capture_next: bool,
    pub captured: Option<Vec<u32>>,
}

impl CpuSurface {
    pub fn new(window: Arc<Window>) -> Self {
        let context = softbuffer::Context::new(window.clone()).expect("softbuffer context");
        let surface = softbuffer::Surface::new(&context, window).expect("softbuffer surface");
        CpuSurface {
            surface,
            size: (1, 1),
            capture_next: false,
            captured: None,
        }
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        self.size = (w.max(1), h.max(1));
        let (w, h) = self.size;
        self.surface
            .resize(NonZeroU32::new(w).unwrap(), NonZeroU32::new(h).unwrap())
            .expect("resize");
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Lets `draw` paint the frame, then presents it.
    pub fn frame(&mut self, draw: impl FnOnce(&mut Canvas<'_>)) {
        let (width, height) = self.size;
        let mut buf = self.surface.buffer_mut().expect("buffer");
        draw(&mut Canvas {
            pixels: &mut buf,
            width,
            height,
        });
        if std::mem::take(&mut self.capture_next) {
            self.captured = Some(buf.to_vec());
        }
        buf.present().expect("present");
    }
}
