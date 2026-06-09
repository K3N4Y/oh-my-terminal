# Scrollback Design

## Overview

Add a scrollback buffer to the terminal so that content that scrolls off the visible viewport is preserved and can be navigated by the user. This is the single highest-impact usability feature deferred from V1.0.

The scrollback buffer uses a page-based architecture (inspired by Ghostty's PageList) -- rows are stored in linked pages of 256 rows each, allowing O(1) page removal during pruning and a clear path to mmap-backed storage in a future version.

## Design Principles

1. **Scrollback extends grid storage, not parser contracts.** The VT parser (`Terminal`, `Performer`) continues to operate on the visible grid. Rows that scroll off the visible region are pushed to the scrollback buffer before being cleared.
2. **Viewport offset is a Grid concern.** The `Grid` tracks `viewport_offset` (how many lines the user has scrolled back). The renderer uses this to decide which logical rows to draw.
3. **Auto-scroll on new output.** When the user is scrolled back in history and new PTY output arrives, the viewport resets to the bottom (standard xterm/kitty/ghostty behavior).
4. **No reflow in V1.1.** Column resize adjusts scrollback row widths but does not re-wrap lines. Reflow is deferred.

## Data Structures

### ScrollbackBuffer

A doubly-linked list of pages. Each page holds up to `PAGE_ROWS` (256) rows.

```rust
const PAGE_ROWS: usize = 256;

/// Doubly-linked page holding up to PAGE_ROWS rows.
/// Uses raw pointers for intrusive linking (O(1) unlink during pruning).
/// Safety: all pointer manipulation is encapsulated inside ScrollbackBuffer methods.
struct Page {
    rows: Vec<Row>,    // grows to PAGE_ROWS, allocated once on page creation
    prev: *mut Page,
    next: *mut Page,
}
```

- `Page::new(cols)` pre-allocates `rows` with `Vec::with_capacity(PAGE_ROWS)`.
- `page.rows.len()` serves as the fill count (no separate `count` field needed).
- Pages are allocated lazily on demand via `Box::new(Page::new(cols))`.
- The list uses `head` and `tail` raw pointers. Ownership is through the `Box` chain.
- Page removal during pruning is O(1): unlink + `drop(Box::from_raw(page))`.
- Before dropping a page, all cell style ref-counts must be released via `StyleTable::release`.
- All `unsafe` pointer operations are confined to `ScrollbackBuffer` methods; no raw pointers leak to callers.

```rust
pub struct ScrollbackBuffer {
    head: *mut Page,
    tail: *mut Page,
    total_rows: usize,
    max_rows: usize,  // e.g. 10,000
}
```

### Grid changes

```rust
pub struct Grid {
    rows: Vec<Row>,
    cols: usize,
    dirty: Vec<bool>,
    viewport_offset: usize,       // NEW: how many lines scrolled back
    max_viewport_offset: usize,   // NEW: synced with scrollback.total_rows()
    needs_auto_scroll: bool,      // NEW: flag set when output arrives while scrolled
}
```

- `grid.rows()` returns visible row count (unchanged).
- `grid.total_rows(scrollback)` returns visible + scrollback length.
- `grid.logical_cell(scrollback, logical_row, col)` maps a logical row index to either scrollback or visible grid.
- `grid.scroll_viewport(delta)` adjusts `viewport_offset` within bounds.

### Screen changes

```rust
pub struct Screen {
    pub grid: Grid,
    pub styles: StyleTable,
    pub scrollback: ScrollbackBuffer,  // NEW
}
```

## Data Flow

### Scrolling content into scrollback

When `Screen::scroll_region_up(top, bottom, n)` is called:

1. `Grid::scroll_region_up` rotates rows in-place (unchanged).
2. For each of the `n` rows that were at the top of the region (now at the bottom):
   a. Clone the row.
   b. Call `styles.use_(cell.style_id)` for each non-zero style in the cloned row.
   c. Push the cloned row to `ScrollbackBuffer::push_row()`.
3. Clear the vacated rows (unchanged).
4. If `scrollback.total_rows > scrollback.max_rows`, prune the oldest page.

`ScrollbackBuffer::push_row(row)`:
1. If the current tail page is null or full (`tail.rows.len() == PAGE_ROWS`), allocate a new page, link it, and make it the new tail.
2. Push the row into `tail.rows`, increment `total_rows`.
3. Call `styles.use_()` for each non-zero style in the row (ref-counting for the clone).

### Pruning

`ScrollbackBuffer::prune()`:
1. While `total_rows > max_rows`:
   a. Take `old_head = self.head`.
   b. For each row in the head page's `rows`, release all non-zero style refs.
   c. Set `self.head = (*old_head).next`. If new head exists, set its `prev = null`.
   d. Deallocate: `drop(Box::from_raw(old_head))`.
   e. Decrement `total_rows` by the page's `rows.len()`.

### Resize

When the window resizes:

1. **Column change:** `ScrollbackBuffer::resize_cols(new_cols, old_cols)` iterates all pages, truncating or expanding each row's cell vector. Style refs are preserved (no release/acquire -- cells are clone_from_slice'd).
2. **Row count shrinks:** Visible rows that no longer fit are moved to scrollback (cloned, with style use_ for ref-counting).
3. **Row count grows:** New empty rows appended to visible grid (unchanged behavior).
4. `viewport_offset` is reset to 0.

### Auto-scroll on new output

When `Terminal::process()` writes to the screen and `grid.viewport_offset > 0`:
1. Set `grid.needs_auto_scroll = true`.
2. On the next `RedrawRequested`, the `App` checks this flag, resets `viewport_offset = 0`, marks all rows dirty, and proceeds with render.

## Rendering

### FrameBuilder changes

`FrameBuilder::build_frame()` now uses `logical_cell`:

```rust
let sb_len = scrollback.total_rows();
for vis_row_idx in 0..vis_rows {
    let logical_row = sb_len + vis_row_idx - grid.viewport_offset;
    for col in 0..cols {
        let cell = grid.logical_cell(scrollback, logical_row, col)?;
        let cell_y = vis_row_idx as f32 * cell_h;  // physical position unchanged
        // ... rest of cell rendering
    }
}
```

- The visible row index determines physical Y position (row 0 is always top of screen).
- The logical row index determines which content to display (older content when viewport_offset > 0).
- Cursor: rendered at its visible grid coordinates. When viewport_offset > 0, the cursor row in the visible grid may not be visible on screen (it's "below" the viewport). The cursor is still drawn at its physical position; if that's beyond the visible area, it's clipped by the GPU.

### Dirty tracking

When `viewport_offset` changes, all rows are marked dirty to force a full redraw.

## Input Handling

### PageUp / PageDown

When `MouseMode::None` (not reporting mouse to the PTY app):
- **PageUp**: scroll viewport up by `rows / 2` (half screen).
- **PageDown**: scroll viewport down by `rows / 2`.
- These keys are intercepted before the normal `encode_named` path.

When `MouseMode != None`, PageUp/PageDown are sent to the PTY as normal escape sequences.

### Mouse Wheel

When `MouseMode::None`:
- **Scroll up**: scroll viewport up by 3 lines (wheel delta * 3).
- **Scroll down**: scroll viewport down by 3 lines.
- The wheel event is consumed and not sent to the PTY.

When `MouseMode != None`, the wheel is sent to the PTY as SGR mouse sequences (existing behavior).

### Grid::scroll_viewport

The `Grid` stores `max_viewport_offset: usize` which is synchronized with `scrollback.total_rows()` whenever the scrollback changes. This avoids callers needing to pass scrollback state through.

```rust
pub fn scroll_viewport(&mut self, delta: isize) {
    if delta > 0 {
        self.viewport_offset = (self.viewport_offset + delta as usize).min(self.max_viewport_offset);
    } else {
        self.viewport_offset = self.viewport_offset.saturating_sub((-delta) as usize);
    }
    for d in &mut self.dirty {
        *d = true;
    }
}

/// Called whenever scrollback changes to keep max in sync.
pub fn update_max_viewport(&mut self, scrollback_rows: usize) {
    self.max_viewport_offset = scrollback_rows;
}
```

## Edge Cases

| Scenario | Behavior |
|---|---|
| Empty scrollback + PageUp | `viewport_offset` stays at 0 |
| Scroll past available history | `viewport_offset` saturates at `scrollback.total_rows()` |
| Alt screen active | No scrollback -- alt screen is a fresh grid without history |
| Synchronized output mode | Scrollback capture happens regardless; auto-scroll deferred until mode ends |
| Maximum scrollback reached | Oldest page is pruned (O(1) unlink + drop) |
| Resize to smaller height | Excess visible rows move to scrollback |
| Resize column width | Scrollback rows are truncated/expanded (no reflow) |
| Very fast output burst | Pruning may drop multiple pages at once |

## Files Modified

| File | Changes |
|---|---|
| `crates/terminal-core/src/grid.rs` | Add `viewport_offset`, `needs_auto_scroll`, `scroll_viewport()`, `total_rows()`, `logical_cell()` |
| `crates/terminal-core/src/screen.rs` | Add `ScrollbackBuffer` struct + `Page` struct; modify `scroll_region_up`, `scroll_region_down`, `resize`, `new` |
| `crates/terminal-core/src/terminal.rs` | Wire `needs_auto_scroll` flag; expose scrollback-aware grid access |
| `crates/terminal-renderer/src/frame.rs` | Modify `build_frame` to use logical row indexing with viewport offset |
| `crates/terminal-app/src/main.rs` | Intercept PageUp/PageDown/mouse wheel when `MouseMode::None` for viewport scrolling |
| `crates/terminal-core/src/lib.rs` | Export `ScrollbackBuffer` |

## Testing

### Unit tests (in `grid.rs`)

- `scroll_viewport_zero_scrollback` -- PageUp on empty scrollback doesn't change offset
- `scroll_viewport_within_bounds` -- scroll up/down within available history
- `scroll_viewport_past_end` -- saturates at max
- `viewport_offset_marks_all_dirty` -- changing offset dirties all rows

### Unit tests (new `scrollback.rs` module or inline in `screen.rs`)

- `push_row_creates_page` -- one row, total_rows = 1
- `push_row_fills_page` -- PAGE_ROWS rows, one page with count = PAGE_ROWS
- `push_row_creates_second_page` -- PAGE_ROWS + 1 rows, two pages
- `prune_removes_oldest_page` -- overflow max_rows, oldest page dropped
- `prune_releases_style_refs` -- verify StyleTable counts after page drop
- `cell_lookup_in_scrollback` -- logical_cell returns correct cell from scrollback page
- `cell_lookup_in_visible` -- logical_cell returns correct cell from visible grid
- `resize_cols_truncates` -- narrower columns preserve intersection
- `resize_cols_expands` -- wider columns pad with spaces
- `push_row_increments_style_refs` -- style use_ called on clone
- `page_drop_releases_style_refs` -- style release called on prune

### Integration tests

- Confirm all 88 existing `terminal_sequences.rs` tests still pass
- Confirm all 7 existing `grid.rs` tests still pass
- Confirm existing `runtime.rs` tests still pass

## Deferred to Future Versions

- **Text reflow** on column resize (V1.2)
- **mmap-backed pages** for virtual memory efficiency (V1.2)
- **Disk persistence** of scrollback (V1.3)
- **Shift+PageUp/Shift+PageDown** for single-line scroll (V1.2)
- **Configurable scrollback limit** (V1.2 -- needs config system)
- **Scrollback search** (V1.3)

## Default Values

- `PAGE_ROWS`: 256
- `max_scrollback_rows`: 10,000 (equivalent to Ghostty's ~10 MB default in typical usage)
