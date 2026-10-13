# ADR-001: Project licence

- Status: **Proposed — needs the owner's decision**
- Date: 2026-10-13

## Context
The licence decides which code we may borrow and how the product can be distributed later. You can relicence freely only while you are the sole author. Every outside contribution narrows that.

## Options
1. **MIT OR Apache-2.0 (dual).** The Rust ecosystem default. We can depend on almost anything permissive, and we can adapt Apache-2.0 code such as Zed's `sum_tree` with attribution. Anyone could fork it, including for commercial use.
2. **Proprietary / all rights reserved.** Keeps commercial options open. We can still depend on permissive crates, keeping their attribution notices. Note that MPL-2.0 dependencies must stay unmodified, or the changed files must be published.
3. **Copyleft (GPL/AGPL/MPL).** Forces derivatives to stay open. It would let us reuse more existing code, but it constrains dependencies and future commercial use.

## Recommendation
Stay **unlicensed (`publish = false`, private repo)** through M0–M1 and decide before the first public push. Until then, follow the rules that keep every option open:
- No GPL, AGPL or LGPL code is copied in or depended on. `deny.toml` enforces this.
- Apache/MIT code we adapt keeps its copyright header and is listed in `THIRD_PARTY.md`.
- Clean-room rules (see `docs/clean-room.md`) apply regardless of the licence.

## Decision
_Pending._
