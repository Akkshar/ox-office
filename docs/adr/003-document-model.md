# ADR-003: Word document model

- Status: Accepted
- Date: 2026-10-13

## Context
The model has to meet several requirements at once:
- Support 1000+ page documents with cheap edits, cheap undo and lock-free background layout and autosave.
- Round-trip losslessly, including XML we don't understand.
- Use the same position numbering as Word, so differential tests against COM `Range.Start/End` are trivial.

## Decision
- **Story structure:** a story is a persistent `SumTree<Block>` (Arc B-tree with monoid summaries: block count, paragraph count, utf8 length and Word CP length). Blocks are `Para`, `Table` (with rows in their own SumTree), `BlockSdt` or `Raw`.
- **Paragraph:**
  - a stable `ParaId`, plus `PPrId` and mark `RPrId`;
  - UTF-8 `text`;
  - runs stored as `SmallVec<(len, RPrId, rev, flags)>`;
  - inline objects (tab, break, field char, drawing, note reference, …) as U+FFFC placeholders in the text, with side data;
  - unknown XML kept in `Option<Box<Extras>>`.
- **Property sets** are hash-consed in an interner (`RPrId`/`PPrId` are u32 indexes).
- **Character positions:** zero-width annotations (bookmarks, comment ranges, permission and move ranges) live in a `RangeTable` and take up no CPs. Deleted tracked text stays in the stream, marked as deleted.
- **Undo** keeps snapshots of the old root plus the selection, coalescing typing. An append-only op journal (postcard) provides crash recovery.

## Rejected alternatives
- **A piece table:** docx has no original text buffer to reference.
- **One flat rope:** it fights the nesting of tables, cells and SDTs.
- **A DOM-like tree of XML nodes:** too much memory and too slow to lay out.
