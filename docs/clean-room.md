# Clean-room protocol

We match Microsoft Word's *behaviour* without using its *code*. The implementation is built only from:
1. public specifications: ECMA-376 / ISO 29500, [MS-DOCX], [MS-OI29500] and [MS-DOC], covered by Microsoft's Open Specification Promise;
2. black-box observation of Word, through its UI, COM automation and PDF export;
3. behaviour notes in `docs/behaviour/` that have passed the review gate below.

## Roles
| Role | Where | May use | Produces |
|---|---|---|---|
| Investigator | separate `re-lab/` repo | REA + Ghidra on Word binaries, black-box tests | draft behaviour notes |
| Reviewer | the owner | this checklist | approved notes copied into `docs/behaviour/` |
| Implementer | this repo | specs, approved notes, the oracle | code + tests |

This repo's `.claude/settings.json` denies `mcp__rea__*`. Implementer sessions must not open `re-lab/`.

## Rules for a behaviour note (review gate)
A note must:
- [ ] be written in our own words, as observable behaviour: inputs → outputs, rules, and edge cases;
- [ ] contain **no** decompiled code, pseudocode that mirrors the control flow, addresses, internal function or variable names, or copied tables (except facts that are also verified black-box);
- [ ] include a **black-box reproduction recipe**: a document and a COM script, plus the expected line or page result;
- [ ] have its recipe pass against real Word before it counts. A finding that can't be reproduced black-box is not used.

## Black-box first
Use COM parameter sweeps for most questions. Use RE only when the input space is combinatorial and black-box results are ambiguous:
- table autofit;
- float placement and re-anchoring;
- keepNext / widow / table-row interplay;
- footnote placement at the page bottom;
- undocumented compat flags;
- East Asian docGrid snapping.

Scope each RE session to one question.

## Third-party code
- **Permissive (MIT/Apache):** may be adapted, with attribution kept in `THIRD_PARTY.md`.
- **LibreOffice (MPL-2.0):** may be read, and its tests mined for "Word does X" facts. Its code is never pasted.
- **OnlyOffice (AGPL), Pandoc (GPL), Zed's `editor` crate (GPL):** do not read their layout code and do not copy from them.

## Legal
- The Open Specification Promise covers the file formats, not Word's layout algorithms.
- The Office licence forbids reverse engineering except where law permits. India's Copyright Act §52(1)(ab) permits it for interoperability.
- Get legal advice before any public or commercial release that relies on RE-derived notes.
