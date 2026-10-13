# ADR-004: Native shell instead of Tauri/WebView2

- Status: **Accepted** (2026-10-13). It supersedes the UI half of ADR-002; the display-list design in ADR-002 stays.
- Date: 2026-10-13

## Context
The M0 spikes measured an empty shell drawing the placeholder 1007-page view. We used `tools/bench/startup.ps1` (warm runs, median, private working set of the whole process tree) on a Zephyrus M16 laptop with Windows 11 at 150% scaling:

| Shell | Process → first frame | RAM | Notes |
|---|---|---|---|
| Tauri 2 + WebView2 (`app/ox-shell`) | 472 ms | 198 MB | WebView2's browser, GPU and renderer processes take ~180 MB; ox-shell itself takes 16 MB |
| ...same with `--in-process-gpu` | 507 ms | 236 MB | IPC is faster: 100 KB p99 drops from 8.1 to 1.2 ms (ping) |
| Native winit + wgpu, low-power adapter (`app/ox-native`) | 834 ms | 233 MB | GPU driver initialisation dominates |
| **Native winit + softbuffer, CPU (`app/ox-native`)** | **~55 ms** | **11.7 MB** | no GPU device, no child processes |
| Microsoft Word, same 4-page doc | n/a | 168 MB | for reference |

Tauri IPC on its own failed ADR-002's budget: 100 KB took 2.7 ms p50 and 8.1 ms p99, against a 2 ms p99 limit.

## Decision
- **Shell:** a pure-Rust native shell built on winit with a **CPU renderer** (softbuffer present; our own rasteriser plus tiny-skia for paths).
- **One display list for everything:** UI chrome (ribbon, dialogs, menus) is drawn through the same `ox-display` lists as the document, using a small in-house widget layer.
- **Accessibility:** AccessKit.
- **IME:** winit IME events at first; direct TSF if needed.
- **GPU:** an optional later backend behind the same display list (Direct2D/DirectComposition or wgpu) for zoom or high-DPI scrolling, used only if the CPU path can't hold 60 fps.

## Consequences
- **Pros:**
  - about 10× faster startup and about 17× less RAM than WebView2;
  - one process, no IPC serialisation (the UI calls the core directly);
  - one rendering path for UI and document.
- **Cons:**
  - we build the UI widgets ourselves: buttons, menus, combos, text fields, dialogs and the ribbon;
  - no HTML/CSS for chrome;
  - IME and accessibility need native work. Webviews give these for free.
- **Proven by Spike C (2026-10-13):** `app/ox-native` ran the 1007-page perf doc (7500 paragraphs, 2.8 M chars) in Calibri 11 at 1920×1230 physical pixels and 150% scaling, with whole-window CPU repaints every frame:

  | Metric | Result |
  |---|---|
  | Process → first frame (first 64 paragraphs laid out synchronously) | ~85 ms |
  | Background layout of all paragraphs (shaping + line breaking, rayon) | 16 ms |
  | Scroll frame (render + present) | p50 3.7 ms, p99 6.4 ms, max 6.7 ms |
  | Jump to page 500 | 6.2 ms |
  | RAM (whole process) | 29 MB |
  | Glyph cache | 126 rasters |

  Greedy line breaking with kern/liga off matched Word's line-start CPs **128/128** on `fonts.docx`, covering 8 fonts (`wp-layout/examples/oracle_breaks.rs`).
- **Kept as a reference:** `app/ox-shell` (Tauri) stays until the decision is made, as the comparison baseline.
