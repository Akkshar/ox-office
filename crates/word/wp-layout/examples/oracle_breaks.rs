//! Compares our line breaks with Word's (from `tools/oracle` JSON) for a range of paragraphs that
//! all use one font and size.
//!
//!     cargo run -p wp-layout --example oracle_breaks -- <doc.docx> <oracle.json> <font file> <size pt> <first para> <end para>
//!
//! Example (fonts.docx: paragraphs 0..4 are Calibri 11):
//!     cargo run -p wp-layout --example oracle_breaks -- corpus/self/fonts.docx \
//!         tools/oracle/out/f475feea2e72f70d-16.0.20430.json calibri.ttf 11 0 4

use std::collections::BTreeSet;

use ox_fonts::FontFace;
use ox_text::Shaper;
use wp_layout::{PageSetup, break_paragraph};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [docx, oracle, font, size, first, end] = &a[..] else {
        eprintln!(
            "usage: oracle_breaks <doc.docx> <oracle.json> <font file> <size pt> <first para> <end para>"
        );
        std::process::exit(2);
    };
    let (size, first, end): (f32, usize, usize) = (
        size.parse().unwrap(),
        first.parse().unwrap(),
        end.parse().unwrap(),
    );

    let doc = wp_docx::open(docx).expect("open docx");
    let face = FontFace::system(font).expect("font");
    let shaper = Shaper::word_defaults(&face);
    let mut session = shaper.session();
    let scale = size / f32::from(face.metrics.units_per_em);
    let width = PageSetup::A4.content_width();

    // Word's line-start CPs from the oracle.
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(oracle).unwrap()).unwrap();
    let mut word_starts = BTreeSet::new();
    for page in json["layout"]
        .as_array()
        .expect("oracle run without --no-lines")
    {
        for rect in page["rects"].as_array().unwrap() {
            if rect["type"] == "text" {
                for line in rect["lines"].as_array().unwrap() {
                    word_starts.insert(line["start"].as_u64().unwrap());
                }
            }
        }
    }

    // Paragraph start CPs: UTF-16 units, plus one paragraph mark per paragraph.
    let mut cp = 0u64;
    let mut para_cp = Vec::with_capacity(doc.body.len());
    for p in &doc.body {
        para_cp.push(cp);
        cp += p.text.encode_utf16().count() as u64 + 1;
    }

    let (mut total, mut matched) = (0, 0);
    for (i, para) in doc.body.iter().enumerate().take(end).skip(first) {
        let mut glyphs = Vec::new();
        session.shape(&para.text, &mut glyphs);
        let lines = break_paragraph(&para.text, &glyphs, scale, width);
        let ours: BTreeSet<u64> = lines
            .byte_starts
            .iter()
            .map(|&b| para_cp[i] + para.text[..b as usize].encode_utf16().count() as u64)
            .collect();
        let para_end = para_cp[i] + para.text.encode_utf16().count() as u64 + 1;
        let theirs: BTreeSet<u64> = word_starts.range(para_cp[i]..para_end).copied().collect();
        let ok = ours == theirs;
        total += theirs.len();
        matched += ours.intersection(&theirs).count();
        println!(
            "para {i:>3}: {} lines ours, {} lines Word {}",
            ours.len(),
            theirs.len(),
            if ok { "OK" } else { "MISMATCH" }
        );
        if !ok {
            println!(
                "    only ours: {:?}",
                ours.difference(&theirs).collect::<Vec<_>>()
            );
            println!(
                "    only Word: {:?}",
                theirs.difference(&ours).collect::<Vec<_>>()
            );
        }
    }
    println!("line-start agreement: {matched}/{total}");
}
