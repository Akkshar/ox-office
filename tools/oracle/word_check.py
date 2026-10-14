"""Opens .docx files in a hidden, private Word instance and reports whether Word accepts them.

Prints Word's page count and the first/last paragraph text, so saved output from ox-office can
be checked against what Word itself sees.

    uv run word_check.py out/*.docx
"""

from __future__ import annotations

import sys
from pathlib import Path

from word_oracle import WD_DO_NOT_SAVE, WD_STATISTIC_PAGES, start_word


def main() -> int:
    word = start_word()
    bad = 0
    try:
        for f in map(Path, sys.argv[1:]):
            try:
                doc = word.Documents.Open(
                    str(f.resolve()), ConfirmConversions=False, ReadOnly=True, AddToRecentFiles=False,
                    Visible=False, OpenAndRepair=False, NoEncodingDialog=True,
                )
                try:
                    paras = doc.Paragraphs
                    first = paras(1).Range.Text.strip()[:50]
                    last = paras(paras.Count).Range.Text.strip()[:30]
                    print(f"OK    {f.name:<28} {doc.ComputeStatistics(WD_STATISTIC_PAGES):>4} pages | first: {first!r} | last: {last!r}")
                    # Review content Word found, so saved links/comments/revisions can be checked.
                    links = [
                        (h.TextToDisplay, h.Address or f"#{h.SubAddress}") for h in doc.Hyperlinks
                    ]
                    comments = [(c.Scope.Text[:30], c.Range.Text[:40]) for c in doc.Comments]
                    revs = [(r.Type, r.Range.Text[:30]) for r in doc.Revisions]
                    notes = doc.Footnotes.Count, doc.Endnotes.Count
                    for name, items in (("links", links), ("comments", comments), ("revisions", revs)):
                        if items:
                            print(f"      {name}: {items}")
                    if any(notes):
                        print(f"      footnotes/endnotes: {notes}")
                finally:
                    doc.Close(WD_DO_NOT_SAVE)
            except Exception as e:  # Word refused or needed repair
                bad += 1
                print(f"FAIL  {f.name}: {e}")
    finally:
        word.Quit(WD_DO_NOT_SAVE)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
