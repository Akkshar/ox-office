# ox-office

A fast, low-memory office suite, built clean-room. Word comes first, aiming at full `.docx` compatibility; Excel and PowerPoint follow on the same shared core. Everything is Rust, with a native CPU-rendered shell (ADR-004).

- Plan and milestones: `docs/adr/`. Approved plan: `~/.claude/plans/create-a-comprehensive-plan-pure-shannon.md`.
- Clean-room rules: `docs/clean-room.md`. Behaviour specs: `docs/behaviour/`.

## Layout
| Path | What |
|---|---|
| `crates/shared/ox-*` | Shared by Word, Excel and PowerPoint: OPC/zip, XML, units, fonts, text, display lists, undo, app plumbing |
| `crates/word/wp-*` | Word-specific: model, docx reader/writer, layout, editing |
| `app/ox-native` | **The app**: native winit shell with CPU rendering (ADR-004) |
| `app/ox-shell`, `ui/` | Superseded Tauri/WebView2 shell and SolidJS UI, kept only as a benchmark baseline |
| `tools/oracle` | Word COM oracle (Python, uv) and a sample-document generator |
| `tools/bench` | Startup, RAM and IPC benchmark; results go to `bench/history.json` |
| `corpus/` | Test documents. Git-ignored and never shipped |

## Setup (Windows)
Prerequisites:
- the MSVC Rust toolchain (this directory has a `rustup override`);
- VS 2022 Build Tools with the C++ workload;
- Node 24 and pnpm 10;
- uv (Python 3.12).

Always run cargo from PowerShell, not Git Bash, because Git's `link` shadows MSVC's linker.

```powershell
cargo xtask check                                     # fmt, clippy, tests (nextest), cargo-deny
cargo run --release -p ox-native -- corpus/self/long-1000p.docx
$env:OX_DOC = "corpus/self/long-1000p.docx"
pwsh tools/bench/startup.ps1 -Exe target/release/ox-native.exe -Runs 5   # startup, RAM, scroll frame times

# Superseded Tauri baseline (needs pnpm + tauri-cli)
pnpm -C ui install
cd app/ox-shell; cargo tauri build --no-bundle        # -> target/release/ox-shell.exe
pwsh tools/bench/startup.ps1 -Runs 10
```

Oracle (needs Word installed):
```powershell
cd tools/oracle
uv run make_samples.py --long-pages 1000              # writes corpus/self/*.docx
uv run word_oracle.py ../../corpus/self/*.docx --pdf  # writes tools/oracle/out/*.json + PDFs
cargo run --release -p wp-docx --example parse_bench -- corpus/self/long-1000p.docx
```
