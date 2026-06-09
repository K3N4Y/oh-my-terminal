# Unicode Width & Grapheme Cluster Support

## Current State

- `Cell` holds a single `char` (Unicode scalar value) and `CellFlags` with `WIDE`, `WIDE_SPACER_HEAD`, `WIDE_SPACER_TAIL` (defined but never used).
- `put_char` / `put_char_fast` write one `char` to one cell, advancing cursor by 1.
- No combining mark merging, no grapheme segmentation, no Unicode width awareness.
- No `unicode-width` or `unicode-segmentation` dependency.

## Gaps (demonstrated by ignored tests in `terminal_sequences.rs`)

1. **Wide characters** — CJK ideographs (e.g., U+4E2D `中`) and emoji (e.g., U+1F600 `😀`) have display width 2 but occupy only 1 cell.
2. **Combining marks** — `e\u{0301}` should merge into `é` (U+00E9) in one cell; currently written as two cells.
3. **Zero-width characters** — ZWJ (U+200D), ZWNJ (U+200C), ZWSP (U+200B), etc. advance cursor when they shouldn't.
4. **Grapheme clusters** — Emoji ZWJ sequences (e.g., family emoji `👨‍👩‍👧‍👦` = 7 scalar values) should occupy 1-2 cells as a unit.

## Planned Approach

### Phase 1: Add `unicode-width` dependency

Add to `terminal-core/Cargo.toml`:
```toml
unicode-width = "0.2"
```

### Phase 2: Wide character support in `put_char`

1. Determine character width via `unicode_width::UnicodeWidthChar::width(c)` (returns 0, 1, or 2).
2. Width 2: set `CellFlags::WIDE` on the cell, set `CellFlags::WIDE_SPACER_TAIL` on the next cell, advance cursor by 2.
3. Width 0: write char to cell but do NOT advance cursor.
4. Width 1: current behavior (advance by 1).
5. Handle edge cases:
   - Wide char at last column: move to next line (pending_wrap = true) and write spacer on column 0.
   - Erase/delete operations must clear both cells of a wide char.
   - Backspace must skip over wide spacer cells.

### Phase 3: Combining marks

1. When a combining mark is encountered (UnicodeWidthChar::width returns 0 and char is combining):
   - If previous cell exists and is not a wide spacer, merge into it (NFC normalization or simple append).
   - If no previous cell, write as standalone (fallback).
2. Cursor does NOT advance for combining marks.

### Phase 4: Grapheme clusters (optional, can be deferred)

1. Add `unicode-segmentation` dependency.
2. Use `UnicodeSegmentation::graphemes()` to segment input into grapheme clusters.
3. For each cluster:
   - Determine total display width.
   - Write base char + WIDE flag, fill spacer cells for width > 1.
4. This handles ZWJ sequences, flag sequences, skin tone modifiers, etc.

### Phase 5: Integration with edit operations

1. Scroll region insert/delete chars must handle wide chars (skip over WIDE_SPACER_TAIL, don't split wide chars).
2. Cursor movement (CUF, CUB) must skip WIDE_SPACER_TAIL cells.
3. Erase operations must clear both cells of wide characters.

## Risk Assessment

| Risk | Impact | Mitigation |
|------|--------|------------|
| `unicode-width` crate may disagree with terminal apps that use `wcwidth()` | Incorrect cursor position for some edge-case chars | Accept minor divergence; most apps use `wcwidth()` which aligns |
| Grapheme cluster segmentation adds latency | 1-3ms overhead per render batch | Phase 4 is optional; can feature-gate |
| NFC normalization for combining marks changes character identity | Some apps depend on decomposed form | Store raw combining marks, only normalize for display width calculation |
| Wide characters at line boundaries complicate edit operations | Bugs in scroll/insert/delete | Thorough regression testing against existing 88 tests |

## Effort Estimate

- Phase 1-2 (wide chars): 2-4 hours
- Phase 3 (combining marks): 1-2 hours
- Phase 4 (graphemes): 3-5 hours
- Phase 5 (integration): 2-3 hours
- Total: 8-14 hours across all phases

## Verification

Ignored tests in `crates/terminal-core/tests/terminal_sequences.rs`:
- `wide_character_occupies_two_cells`
- `emoji_wide_character_occupies_two_cells`
- `combining_mark_merges_with_base_character`
- `zero_width_characters_do_not_advance_cursor`
- `grapheme_cluster_treated_as_single_unit`

Run with: `cargo test -- --ignored`
