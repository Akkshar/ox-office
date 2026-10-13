"""Builds feature-heavy test documents through Word COM: everything ox-office must open safely,
even if it can't render it yet.

    uv run make_torture.py [--out ../../corpus/self]
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

from word_oracle import WD_DO_NOT_SAVE, start_word

WD_FORMAT_XML_DOCUMENT = 16
WD_SECTION_BREAK_NEXT_PAGE = 2
WD_ORIENT_LANDSCAPE = 1
WD_FIELD_PAGE = 33
WD_CC_RICH_TEXT = 0
WD_HEADER_PRIMARY = 1
WD_COLLAPSE_END = 0

ICON = Path(__file__).parents[2] / "app" / "ox-native" / "icons" / "source.png"


def end(doc):
    r = doc.Content
    r.Collapse(WD_COLLAPSE_END)
    return r


def para(doc, text: str, style: str | None = None):
    r = end(doc)
    r.InsertAfter(text)
    if style:
        r.Style = doc.Styles(style)
    r.InsertParagraphAfter()
    return r


def build(word):
    doc = word.Documents.Add()
    para(doc, "Torture test", "Title")
    toc_anchor = end(doc)
    toc_anchor.InsertParagraphAfter()
    doc.TablesOfContents.Add(toc_anchor, True, 1, 3)

    para(doc, "Formatting", "Heading 1")
    r = para(doc, "Bold italic underline strike red highlighted superscript.")
    words = r.Words
    words(1).Bold = True
    words(2).Italic = True
    words(3).Underline = 1
    words(4).Font.StrikeThrough = True
    words(5).Font.Color = 255
    words(6).HighlightColorIndex = 7
    words(7).Font.Superscript = True

    para(doc, "Links, notes and comments", "Heading 1")
    r = para(doc, "Visit the example site and read the footnote.")
    doc.Hyperlinks.Add(r.Words(3), "https://example.com")
    doc.Footnotes.Add(r.Words(r.Words.Count - 1), Text="A footnote with some text.")
    doc.Comments.Add(r.Words(1), "A reviewer comment.")

    para(doc, "Tracked changes", "Heading 1")
    doc.TrackRevisions = True
    para(doc, "This sentence was inserted with track changes on.")
    doc.TrackRevisions = False

    para(doc, "Pictures and shapes", "Heading 1")
    r = end(doc)
    doc.InlineShapes.AddPicture(str(ICON), False, True, r)
    end(doc).InsertParagraphAfter()
    box = doc.Shapes.AddTextbox(1, 300, 400, 150, 60)
    box.TextFrame.TextRange.Text = "Floating text box"
    para(doc, "Text after the picture.")

    para(doc, "Equation", "Heading 1")
    r = para(doc, "a^2+b^2=c^2")
    r.MoveEnd(1, -1)
    doc.OMaths.Add(r)
    doc.OMaths(1).BuildUp()

    para(doc, "Content control", "Heading 1")
    r = para(doc, "Inside a content control.")
    r.MoveEnd(1, -1)
    doc.ContentControls.Add(WD_CC_RICH_TEXT, r)

    para(doc, "Scripts", "Heading 1")
    para(doc, "中文测试 日本語のテキスト 한국어 텍스트")
    para(doc, "مرحبا بالعالم — Arabic is right-to-left.")
    para(doc, "Emoji: 😀 🎉 ✅  Math: ∑ ∞ ≠ ≤")

    # Landscape section with two columns.
    end(doc).InsertBreak(WD_SECTION_BREAK_NEXT_PAGE)
    sec = doc.Sections(doc.Sections.Count)
    sec.PageSetup.Orientation = WD_ORIENT_LANDSCAPE
    sec.PageSetup.TextColumns.SetCount(2)
    for i in range(12):
        para(doc, f"Column text paragraph {i + 1}. " * 6)

    # Header with page number field, footer text.
    for s in range(1, doc.Sections.Count + 1):
        hdr = doc.Sections(s).Headers(WD_HEADER_PRIMARY).Range
        hdr.Text = "Header — page "
        hdr.Collapse(WD_COLLAPSE_END)
        hdr.Fields.Add(hdr, WD_FIELD_PAGE)
        doc.Sections(s).Footers(WD_HEADER_PRIMARY).Range.Text = "Footer text"

    doc.TablesOfContents(1).Update()
    return doc


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out", type=Path, default=Path(__file__).parents[2] / "corpus" / "self")
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    word = start_word()
    try:
        doc = build(word)
        path = (args.out / "torture.docx").resolve()
        doc.SaveAs2(str(path), FileFormat=WD_FORMAT_XML_DOCUMENT)
        doc.Close(WD_DO_NOT_SAVE)
        print(f"wrote {path}")
    finally:
        word.Quit(WD_DO_NOT_SAVE)
    return 0


if __name__ == "__main__":
    sys.exit(main())
