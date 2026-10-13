//! Spike E: times opening a .docx and parsing its main document part.
//!
//!     cargo run --release -p wp-docx --example parse_bench -- corpus/self/long-1000p.docx

use std::time::Instant;

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: parse_bench <file.docx>");
    let reps = 5;
    let mut best = [f64::MAX; 3];
    let mut summary = String::new();
    for _ in 0..reps {
        let t0 = Instant::now();
        let mut pkg = ox_opc::Package::open(&path).unwrap();
        let main = pkg.main_document().unwrap();
        let t1 = Instant::now();
        let xml = pkg.read_part(&main).unwrap();
        let t2 = Instant::now();
        let doc = wp_docx::parse_document_xml(&xml).unwrap();
        let t3 = Instant::now();
        let ms = |a: Instant, b: Instant| (b - a).as_secs_f64() * 1000.0;
        for (b, v) in best.iter_mut().zip([ms(t0, t1), ms(t1, t2), ms(t2, t3)]) {
            *b = b.min(v);
        }
        summary = format!(
            "{} paragraphs, {} runs, {} chars, document.xml {:.1} MB",
            doc.body.len(),
            doc.run_count(),
            doc.char_count(),
            xml.len() as f64 / 1e6
        );
    }
    println!("{summary}");
    println!(
        "best of {reps}: open+rels {:.2} ms | inflate {:.2} ms | parse {:.2} ms | total {:.2} ms",
        best[0],
        best[1],
        best[2],
        best.iter().sum::<f64>()
    );
}
