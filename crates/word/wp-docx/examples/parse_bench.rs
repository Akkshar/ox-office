//! Times opening a .docx (package read + parse of all parts).
//!
//!     cargo run --release -p wp-docx --example parse_bench -- corpus/self/long-1000p.docx

use std::time::Instant;

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: parse_bench <file.docx>");
    let reps = 5;
    let mut best = f64::MAX;
    let mut summary = String::new();
    for _ in 0..reps {
        let t = Instant::now();
        let f = wp_docx::open(&path).unwrap();
        best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        summary = format!(
            "{} body blocks, {} words",
            f.doc.body.len(),
            f.doc.word_count()
        );
    }
    println!("{summary}");
    println!("best of {reps}: open {best:.2} ms");
}
