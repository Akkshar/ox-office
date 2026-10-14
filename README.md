# ox-office

A fast, low-memory office suite, built clean-room. Word comes first, aiming at full `.docx` compatibility; Excel and PowerPoint follow on the same shared core. Everything is Rust, with a native CPU-rendered shell (ADR-004).

- Plan and milestones: `docs/adr/`. Approved plan: `~/.claude/plans/create-a-comprehensive-plan-pure-shannon.md`.
- Clean-room rules: `docs/clean-room.md`. Behaviour specs: `docs/behaviour/`. RE investigator workspace: `../re-lab` (separate repo).

## The app (v0.1)
Install it (builds a release, copies it to `%LOCALAPPDATA%\Programs\ox-office`, adds a desktop shortcut):
```powershell
pwsh tools/install.ps1
```

What it does:
- **Opens any .docx**, including documents that use features it can't render yet: they're kept and saved back untouched.
- **Renders:**
  - styles and character formatting: fonts, bold/italic, underline, strike, colour, highlight, superscript/subscript;
  - paragraph spacing, indents, alignment and justification;
  - tab stops, including right-aligned tabs in tables of contents;
  - bullets and numbering, including multi-level lists;
  - tables, with merged cells, borders and shading;
  - inline pictures;
  - headers and footers (different first page, odd/even pages, PAGE and NUMPAGES fields);
  - footnotes at the bottom of their page and endnotes after the text;
  - comments in a pane beside the pages, with their text highlighted;
  - tracked changes: insertions underlined and deletions struck through in the author's colour (Review → Show Markup hides them);
  - spelling mistakes, underlined in red (Windows' spell checker and your dictionary);
  - sections and page sizes, page breaks, widow/orphan control and keep-with-next;
  - fallback fonts for Chinese/Japanese/Korean, emoji and symbols.
- **Edits text:**
  - typing, Enter / Shift+Enter, Backspace/Delete (with Ctrl for whole words);
  - selection by mouse (click, drag, double/triple click) and keyboard;
  - undo/redo;
  - cut, copy, paste and IME input.
- **Formats text** from the toolbar, the Format menu or Word's shortcuts:
  - **Characters:** bold (Ctrl+B), italic (Ctrl+I), underline (Ctrl+U), strikethrough, superscript/subscript, font family and size, grow/shrink (Ctrl+] / Ctrl+[), font colour, highlight, clear formatting (Ctrl+Space).
  - **Paragraphs:** align left/center/right/justify (Ctrl+L/E/R/J), bullets (Ctrl+Shift+L), numbering, increase/decrease indent (changes the list level inside lists), line spacing.
  - **Styles:** Normal, Title, Subtitle, Heading 1–3 (Ctrl+Alt+1–3), Quote, plus the document's own styles. Built-in styles and list definitions are added to the file when first used.
  - With no selection, the chosen formatting applies to what you type next, as in Word.
- **Inserts** pictures (PNG, JPEG, GIF, BMP; scaled to fit the page width) and page breaks (Ctrl+Enter).
- **Tables** (Table menu): insert one up to 10×6; add or delete rows and columns, or the whole table; Tab and Shift+Tab move between cells, and Tab in the last cell adds a row.
- **Find & replace:** Ctrl+F finds with live highlighting (Enter/F3 next, Shift+Enter/Shift+F3 previous, Alt+C match case). Ctrl+H replaces (Enter replaces one, Alt+A replaces all in one undo step).
- **Hyperlinks:** Ctrl+K links the selection (or inserts the address). Run it on a link to change it, or leave the address empty to remove the link. Ctrl+Click opens web and mail links.
- **Comments:** Ctrl+Alt+M or Review → New Comment. Click a balloon to select its text. Review → Delete Comment removes the comment at the cursor.
- **Track changes:** Ctrl+Shift+T records your edits as revisions, and the setting is saved with the document. Review → Accept All / Reject All. Rejecting leaves formatting changes as they are.
- **Spelling:** right-click a misspelled word for suggestions, Ignore All or Add to Dictionary. Review → Check Spelling as You Type turns it off.
- **Saves losslessly:** unchanged paragraphs, tables and every other part of the file are written back byte-for-byte. Edited paragraphs keep their paragraph and run formatting.
- **Exports PDF**, with embedded fonts and selectable text.
- **Shortcuts:** Ctrl+N/O/S, Ctrl+Shift+S, Ctrl+Shift+E (export PDF), Ctrl+Z/Y, Ctrl+A/X/C/V, Ctrl+=/−/0 or Ctrl+wheel (zoom). You can also drag a .docx onto the window.

Not rendered yet (all preserved on save):
- multi-column layout;
- floating shapes, text boxes and anchored pictures;
- equations (shown as a placeholder);
- charts and SmartArt;
- right-to-left paragraph layout.

Not yet: editing inside headers, footers and notes; adding footnotes; tracked formatting changes; table cell merging.

Measured on this laptop:
- normal documents: about 85 ms to the first frame, using 17 MB RAM;
- a 1007-page document: opens in under 0.5 s and lays out in 45 ms.

## Layout
| Path | What |
|---|---|
| `crates/shared/ox-*` | Shared by Word, Excel and PowerPoint: OPC/zip, XML, fonts, text shaping, display lists and the CPU/PDF backends |
| `crates/word/wp-*` | Word-specific: model, docx reader/writer, layout engine, editing |
| `app/ox-native` | **The app** (`ox-office.exe`): native winit shell with CPU rendering |
| `app/ox-shell`, `ui/` | Superseded Tauri/WebView2 shell and SolidJS UI, kept only as a benchmark baseline |
| `tools/oracle` | Word COM oracle (Python, uv), sample and torture-document generators, and `word_check.py` |
| `tools/bench` | Startup, RAM and IPC benchmark; results go to `bench/history.json` |
| `tools/pdf2png.ps1` | Renders PDF pages to PNG with Windows' PDF engine, to compare ours with Word's |
| `tests/e2e` | Playwright end-to-end suite, driving the app through its automation port |
| `corpus/` | Test documents. Git-ignored and never shipped |

## Development (Windows)
Prerequisites:
- the MSVC Rust toolchain (this directory has a `rustup override`);
- VS 2022 Build Tools with the C++ workload;
- uv (Python 3.12).

Always run cargo from PowerShell, not Git Bash, because Git's `link` shadows MSVC's linker.

```powershell
cargo xtask check                                          # fmt, clippy, tests (nextest), cargo-deny
cargo run --release -p ox-native -- corpus/self/lists.docx # run the app on a file

# Fidelity and round-trip checks
cargo run --release -p wp-layout --example check -- --pdf target/check-pdf (ls corpus/self/*.docx)
cargo run --release -p wp-docx --example edit_save -- target/edit-out (ls corpus/self/*.docx)
uv run --project tools/oracle tools/oracle/word_check.py (ls target/edit-out/*.docx)

# Startup / RAM benchmark
$env:OX_DOC = "corpus/self/long-1000p.docx"
pwsh tools/bench/startup.ps1 -Exe target/release/ox-office.exe -Runs 5
```

End-to-end tests (Playwright). These start the app with a test-only automation port on 127.0.0.1, with its window hidden, and drive it through the same code paths as the keyboard, mouse and menus. The last spec opens every saved file in a hidden Word instance:
```powershell
cargo build --release -p ox-native
cd tests/e2e; npm install; npx playwright test   # OX_SKIP_WORD=1 skips the Word check
```

Oracle and corpus (needs Word installed):
```powershell
cd tools/oracle
uv run make_samples.py --long-pages 1000              # writes corpus/self/*.docx (--only notes: one sample)
uv run make_torture.py                                # feature-heavy corpus/self/torture.docx
uv run word_oracle.py ../../corpus/self/*.docx --pdf  # writes tools/oracle/out/*.json + PDFs
```
