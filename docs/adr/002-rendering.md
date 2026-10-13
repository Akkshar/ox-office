# ADR-002: Document rendering in a Tauri webview

- Status: **Partly superseded by ADR-004** (2026-10-13). The webview/WebGL/IPC transport is replaced by a native CPU shell. The Rust display list and glyph atlas design still holds.
- Date: 2026-10-13

## Context
Layout must be computed in Rust: the fidelity rules, font metrics and huge-file performance all live there. Canvas2D `fillText` can't draw by glyph ID, so the webview can't simply render our shaped text. The budgets are less than 300 ms cold start, about 80–150 MB RAM for the whole process tree, and 60 fps scrolling on 1000-page documents.

## Options considered
- **(a) Rust display list plus a Rust-rasterised glyph atlas, drawn by WebGL2 in the webview.**
- (b) A native wgpu/vello surface under a transparent webview.
- (c) Glyph outlines as Path2D in Canvas2D.

## Decision
We choose **(a)**:
- Rust shapes the text with harfrust and rasterises glyphs with skrifa, at device pixel size with 4 subpixel x-bins. Glyphs are packed into an R8 atlas with etagere.
- Per-page display lists are binary buffers of pre-resolved primitives: glyph quads `{x,y,w,h,u,v,rgba}`, rects, pre-tessellated paths (lyon), image references and clip regions.
- Data reaches the webview through Tauri 2 `ipc::Response` (raw ArrayBuffer) and `ipc::Channel` for streaming. Images are served through a custom URI scheme, so the browser decodes them off-thread.
- The TS renderer only blits: instanced quads and per-page GPU buffers. Scrolling is pure JS and needs no IPC.
- The same display list feeds the CPU backend (tiny-skia, for tests and thumbnails) and the PDF backend (krilla).

## Consequences
- **Pros:** the lowest RAM (no per-page bitmaps), exact glyph placement, no second GPU device, and IME stays inside the webview. The same design suits Excel's grid.
- **Cons:** we own a small GL renderer. Text drawn this way is invisible to accessibility tools, so we need an ARIA mirror DOM (M8).
- **Revisit if:** Spike B shows IPC latency over 2 ms p99 for 100 KB payloads. Then consider WebView2 `PostSharedBufferToScript` for zero-copy transfer.
