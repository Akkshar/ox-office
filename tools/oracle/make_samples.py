"""Generates our own test documents through Word COM, so the corpus has no copyright baggage.

    uv run make_samples.py [--out ../../corpus/self] [--long-pages 1000]

The text is deterministic pseudo-random words (seeded), so documents are reproducible.
"""

from __future__ import annotations

import argparse
import random
import sys
from pathlib import Path

from word_oracle import WD_DO_NOT_SAVE, start_word

WD_FORMAT_XML_DOCUMENT = 16  # .docx
WD_LINE_SPACE_SINGLE, WD_LINE_SPACE_1PT5, WD_LINE_SPACE_DOUBLE = 0, 1, 2
WD_LINE_SPACE_AT_LEAST, WD_LINE_SPACE_EXACTLY, WD_LINE_SPACE_MULTIPLE = 3, 4, 5

VOCAB = (
    "the of and to in is was that for on as with by at from this have not are but had his they you "
    "were which one all she there been her their has more when will would who no can if out so said "
    "what up its about into than them only other new some could time these two may then do first any "
    "my now such like our over man me even most made after also did many before must through back "
    "years where much your way well down should because each just those people how too little state "
    "good very make world still own see men work long get here between both life being under never "
    "day same another know while last might us great old year off come since against go came right "
    "used take three extraordinarily interoperability characteristically incomprehensibilities"
).split()


def words(rng: random.Random, n: int) -> str:
    out = [rng.choice(VOCAB) for _ in range(n)]
    out[0] = out[0].capitalize()
    return " ".join(out) + "."


def paragraphs(rng: random.Random, count: int, lo: int = 30, hi: int = 120) -> list[str]:
    return [words(rng, rng.randint(lo, hi)) for _ in range(count)]


def new_doc(word):
    doc = word.Documents.Add()
    doc.Content.Delete()
    return doc


def build_plain(word, rng):
    doc = new_doc(word)
    doc.Content.Text = "\r".join(paragraphs(rng, 25))
    return doc


def build_fonts(word, rng):
    doc = new_doc(word)
    specs = [("Calibri", 11), ("Times New Roman", 12), ("Arial", 10), ("Cambria", 14),
             ("Georgia", 9), ("Consolas", 11), ("Segoe UI", 10.5), ("Verdana", 8)]
    texts = []
    for name, size in specs:
        texts += [f"{name} {size}pt"] + paragraphs(rng, 3)
    doc.Content.Text = "\r".join(texts)
    i = 1
    for name, size in specs:
        for _ in range(4):
            r = doc.Paragraphs(i).Range
            r.Font.Name, r.Font.Size = name, size
            i += 1
    return doc


def build_spacing(word, rng):
    doc = new_doc(word)
    rules = [
        ("single", WD_LINE_SPACE_SINGLE, None), ("1.15 multiple", WD_LINE_SPACE_MULTIPLE, 13.8),
        ("1.5 lines", WD_LINE_SPACE_1PT5, None), ("double", WD_LINE_SPACE_DOUBLE, None),
        ("exactly 14pt", WD_LINE_SPACE_EXACTLY, 14), ("at least 20pt", WD_LINE_SPACE_AT_LEAST, 20),
    ]
    texts = []
    for label, _, _ in rules:
        texts += [label] + paragraphs(rng, 2)
    doc.Content.Text = "\r".join(texts)
    i = 1
    for _, rule, value in rules:
        for k in range(3):
            pf = doc.Paragraphs(i).Format
            pf.LineSpacingRule = rule
            if value is not None:
                pf.LineSpacing = value
            pf.SpaceBefore, pf.SpaceAfter = (12, 6) if k == 0 else (0, 8)
            i += 1
    return doc


def build_lists(word, rng):
    doc = new_doc(word)
    items = [words(rng, rng.randint(4, 30)) for _ in range(18)]
    doc.Content.Text = "\r".join(["Bulleted"] + items[:6] + ["Numbered"] + items[6:12] + ["Outline"] + items[12:])
    gallery = word.ListGalleries
    doc.Range(doc.Paragraphs(2).Range.Start, doc.Paragraphs(7).Range.End).ListFormat.ApplyListTemplate(
        gallery(1).ListTemplates(1))
    doc.Range(doc.Paragraphs(9).Range.Start, doc.Paragraphs(14).Range.End).ListFormat.ApplyListTemplate(
        gallery(2).ListTemplates(1))
    outline = doc.Range(doc.Paragraphs(16).Range.Start, doc.Paragraphs(21).Range.End)
    outline.ListFormat.ApplyListTemplate(gallery(3).ListTemplates(1))
    for i, level in zip(range(16, 22), [1, 2, 2, 3, 1, 2]):
        doc.Paragraphs(i).Range.ListFormat.ListLevelNumber = level
    return doc


def build_table(word, rng):
    doc = new_doc(word)
    doc.Content.Text = "\r".join(paragraphs(rng, 2) + ["", ""] + paragraphs(rng, 2))
    anchor = doc.Paragraphs(3).Range
    table = doc.Tables.Add(anchor, 6, 4)
    table.Borders.Enable = True
    for r in range(1, 7):
        for c in range(1, 5):
            table.Cell(r, c).Range.Text = words(rng, rng.randint(1, 12 if r > 1 else 2))
    table.Rows(1).Range.Font.Bold = True
    return doc


def build_long(word, rng, pages: int):
    doc = new_doc(word)
    # Measured: 6 paragraphs/page gave 804 pages for 1000 (Aptos 12, default spacing).
    # Build in chunks to keep COM calls few.
    total_paras = pages * 15 // 2
    chunk = 600
    for start in range(0, total_paras, chunk):
        n = min(chunk, total_paras - start)
        text = "\r".join(paragraphs(rng, n, 40, 105))
        doc.Content.InsertAfter(text + ("\r" if start + n < total_paras else ""))
    return doc


SAMPLES = {
    "plain": build_plain,
    "fonts": build_fonts,
    "spacing": build_spacing,
    "lists": build_lists,
    "table": build_table,
}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out", type=Path, default=Path(__file__).parents[2] / "corpus" / "self")
    ap.add_argument("--long-pages", type=int, default=0, help="also build long-<N>p.docx (perf doc)")
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)

    word = start_word()
    try:
        builds = dict(SAMPLES)
        if args.long_pages:
            builds[f"long-{args.long_pages}p"] = lambda w, r: build_long(w, r, args.long_pages)
        for name, build in builds.items():
            doc = build(word, random.Random(name))
            path = (args.out / f"{name}.docx").resolve()
            doc.SaveAs2(str(path), FileFormat=WD_FORMAT_XML_DOCUMENT)
            doc.Close(WD_DO_NOT_SAVE)
            print(f"wrote {path}")
    finally:
        word.Quit(WD_DO_NOT_SAVE)
    return 0


if __name__ == "__main__":
    sys.exit(main())
