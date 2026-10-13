//! Lays out .docx files, compares with the Word oracle (when its JSON exists) and exports PDFs.
//!
//!     cargo run --release -p wp-layout --example check -- [--pdf out_dir] [--oracle dir] a.docx b.docx ...
//!
//! Line-start agreement is only computed for documents without tables (table cells add CPs we
//! don't count yet).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use wp_layout::Engine;
use wp_model::Block;

fn sha256_prefix(path: &Path) -> Option<String> {
    // The oracle names results by SHA-256; use certutil (always on Windows) to avoid a dependency.
    let out = std::process::Command::new("certutil")
        .args(["-hashfile"])
        .arg(path)
        .arg("SHA256")
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let line = s.lines().nth(1)?.trim().replace(' ', "");
    Some(line[..16].to_lowercase())
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let mut pdf_dir: Option<PathBuf> = None;
    let mut oracle_dir = PathBuf::from("tools/oracle/out");
    let mut files = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--pdf" => pdf_dir = args.next().map(PathBuf::from),
            "--oracle" => oracle_dir = args.next().map(PathBuf::from).unwrap(),
            _ => files.push(PathBuf::from(a)),
        }
    }
    let mut engine = Engine::new();
    for path in files {
        let t0 = Instant::now();
        let mut file = match wp_docx::open(&path) {
            Ok(f) => f,
            Err(e) => {
                println!(
                    "{:<28} OPEN FAILED: {e}",
                    path.file_name().unwrap().to_string_lossy()
                );
                continue;
            }
        };
        let t1 = Instant::now();
        engine.layout(&file.doc);
        let t2 = Instant::now();
        let ours = engine.page_count();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();

        let mut word = String::from("-");
        let mut lines = String::from("-");
        let oracle = sha256_prefix(&path).and_then(|h| {
            std::fs::read_dir(&oracle_dir)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .find(|p| {
                    p.extension().is_some_and(|x| x == "json")
                        && p.file_name().unwrap().to_string_lossy().starts_with(&h)
                })
        });
        if let Some(o) = oracle {
            let json: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(o).unwrap()).unwrap();
            word = json["pages"].to_string();
            let has_tables = file.doc.body.iter().any(|b| !matches!(b, Block::Para(_)));
            if let (Some(layout), false) = (json["layout"].as_array(), has_tables) {
                let theirs: BTreeSet<u64> = layout
                    .iter()
                    .flat_map(|p| p["rects"].as_array().unwrap().iter())
                    .filter(|r| r["type"] == "text")
                    .flat_map(|r| r["lines"].as_array().unwrap().iter())
                    .map(|l| l["start"].as_u64().unwrap())
                    .collect();
                let mut cp = 0u64;
                let mut para_cp = Vec::new();
                for b in &file.doc.body {
                    if let Block::Para(p) = b {
                        para_cp.push(cp);
                        cp += p.text.encode_utf16().count() as u64 + 1;
                    } else {
                        para_cp.push(cp);
                    }
                }
                let ours_set: BTreeSet<u64> = engine
                    .body_line_starts()
                    .into_iter()
                    .map(|(b, off)| {
                        let Block::Para(p) = &file.doc.body[b] else {
                            return 0;
                        };
                        para_cp[b] + p.text[..off.min(p.text.len())].encode_utf16().count() as u64
                    })
                    .collect();
                let both = ours_set.intersection(&theirs).count();
                lines = format!("{both}/{}", theirs.len());
            }
        }
        let mut pdf_ms = String::from("-");
        if let Some(dir) = &pdf_dir {
            let t = Instant::now();
            std::fs::create_dir_all(dir).unwrap();
            let pages: Vec<_> = (0..engine.page_count())
                .map(|i| engine.page_display(&file.doc, i))
                .collect();
            let bytes =
                ox_display::pdf::export(pages, &engine.fonts, &mut |key| file.image_bytes(key))
                    .unwrap();
            std::fs::write(dir.join(Path::new(&name).with_extension("pdf")), bytes).unwrap();
            pdf_ms = format!("{:.0}", t.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "{name:<28} pages ours {ours:>4} word {word:>4} | lines {lines:>9} | open {:>6.1} ms layout {:>7.1} ms pdf {pdf_ms} ms",
            (t1 - t0).as_secs_f64() * 1000.0,
            (t2 - t1).as_secs_f64() * 1000.0
        );
    }
}
