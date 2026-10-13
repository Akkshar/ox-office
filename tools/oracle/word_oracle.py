"""Word COM oracle: records how real Word lays out a document.

For each input .docx it writes ``out/<sha256[:16]>-<build>.json`` with:
- the page count and each page's size;
- per page, the text rectangles and the lines in each (top/left/width/height in points, plus the
  start/end character positions, which are Word CPs);
- a PDF export from Word (``--pdf``), used for raster diffs.

The results are cached by file hash plus Word build, because Office updates can change layout.

    uv run word_oracle.py ../../corpus/self/*.docx [--pdf] [--no-lines] [--force]
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
import time
from pathlib import Path

import pythoncom
import win32com.client

WD_STATISTIC_PAGES = 2
WD_EXPORT_FORMAT_PDF = 17
WD_PRINT_VIEW = 3
WD_DO_NOT_SAVE = 0

# Rectangle.RectangleType values worth naming in the output (WdRectangleType).
RECT_TYPES = {
    0: "text",
    1: "shape",
    2: "markup",
    3: "page_border",
    4: "line_between_columns",
    5: "selection",
    6: "system",
    7: "document_control",
    8: "empty",
    9: "line_numbers",
    10: "markup_comment",
    11: "markup_header_area",
    12: "markup_comment_area",
}

OUT_DIR = Path(__file__).parent / "out"


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def start_word():
    pythoncom.CoInitialize()
    # DispatchEx: a private Word instance, so the user's open documents are never touched.
    word = win32com.client.DispatchEx("Word.Application")
    word.Visible = False
    word.DisplayAlerts = 0
    word.ScreenUpdating = False
    return word


def record_lines(doc) -> list[dict]:
    window = doc.ActiveWindow
    window.View.Type = WD_PRINT_VIEW
    pane = window.Panes(1)
    pages = []
    for p in range(1, pane.Pages.Count + 1):
        page = pane.Pages(p)
        rects = []
        for r in range(1, page.Rectangles.Count + 1):
            rect = page.Rectangles(r)
            rtype = rect.RectangleType
            lines = []
            if rtype == 0:
                for k in range(1, rect.Lines.Count + 1):
                    line = rect.Lines(k)
                    rng = line.Range
                    lines.append(
                        {
                            "top": line.Top,
                            "left": line.Left,
                            "width": line.Width,
                            "height": line.Height,
                            "type": line.LineType,
                            "start": rng.Start,
                            "end": rng.End,
                        }
                    )
            rects.append(
                {
                    "type": RECT_TYPES.get(rtype, rtype),
                    "top": rect.Top,
                    "left": rect.Left,
                    "width": rect.Width,
                    "height": rect.Height,
                    "lines": lines,
                }
            )
        pages.append({"width": page.Width, "height": page.Height, "rects": rects})
    return pages


def run_one(word, path: Path, build: str, *, pdf: bool, lines: bool, force: bool) -> Path:
    digest = sha256(path)
    out = OUT_DIR / f"{digest[:16]}-{build}.json"
    if out.exists() and not force:
        print(f"cached  {path.name} -> {out.name}")
        return out

    t0 = time.perf_counter()
    doc = word.Documents.Open(
        str(path.resolve()), ConfirmConversions=False, ReadOnly=True, AddToRecentFiles=False, Visible=False
    )
    try:
        doc.Repaginate()
        result = {
            "file": path.name,
            "sha256": digest,
            "word_build": build,
            "compat_mode": doc.CompatibilityMode,
            "pages": doc.ComputeStatistics(WD_STATISTIC_PAGES),
            "characters": doc.Content.End,
        }
        if lines:
            result["layout"] = record_lines(doc)
        if pdf:
            pdf_path = out.with_suffix(".pdf")
            doc.ExportAsFixedFormat(OutputFileName=str(pdf_path), ExportFormat=WD_EXPORT_FORMAT_PDF)
            result["pdf"] = pdf_path.name
    finally:
        doc.Close(WD_DO_NOT_SAVE)
    result["oracle_seconds"] = round(time.perf_counter() - t0, 2)
    out.write_text(json.dumps(result, indent=1))
    print(f"{result['pages']:>4} pages  {result['oracle_seconds']:>6}s  {path.name} -> {out.name}")
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("files", nargs="+", type=Path)
    ap.add_argument("--pdf", action="store_true", help="also export a PDF via Word")
    ap.add_argument("--no-lines", action="store_true", help="skip per-line geometry (slow on big docs)")
    ap.add_argument("--force", action="store_true", help="ignore cached results")
    args = ap.parse_args()

    OUT_DIR.mkdir(exist_ok=True)
    word = start_word()
    try:
        build = word.Build
        print(f"Word {build}")
        failed = 0
        for f in args.files:
            try:
                run_one(word, f, build, pdf=args.pdf, lines=not args.no_lines, force=args.force)
            except Exception as e:  # keep going: one broken doc shouldn't stop a corpus run
                failed += 1
                print(f"FAILED  {f.name}: {e}", file=sys.stderr)
    finally:
        word.Quit(WD_DO_NOT_SAVE)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
