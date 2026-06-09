# Scrollback Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a page-based scrollback buffer so content that scrolls off screen is preserved and navigable via PageUp/PageDown/mouse wheel.

**Architecture:** New `ScrollbackBuffer` module with doubly-linked `Page` nodes (256 rows each). `Grid` gains viewport offset tracking. `Screen::scroll_region_up/down` pushes scrolled-off rows into the buffer. `FrameBuilder` uses logical row indexing to render history. `App` intercepts PageUp/PageDown/wheel when not in mouse-reporting mode.

**Tech Stack:** Rust, no new dependencies. Raw pointers for intrusive linked list (confined to ScrollbackBuffer internals).

---

### Task 1: ScrollbackBuffer struct + Page struct + push_row

**Files:**
- Create: `crates/terminal-core/src/scrollback.rs`
- Modify: `crates/terminal-core/src/lib.rs`

- [ ] **Step 1: Write failing tests for push_row basics**

Write `crates/terminal-core/src/scrollback.rs` with a `#[cfg(test)] mod tests` block:

```rust
use crate::grid::Row;

const PAGE_ROWS: usize = 256;

struct Page {
    rows: Vec<Row>,
    prev: *mut Page,
    next: *mut Page,
}

pub struct ScrollbackBuffer {
    head: *mut Page,
    tail: *mut Page,
    total_rows: usize,
    max_rows: usize,
    cols: usize,
}

impl ScrollbackBuffer {
    pub fn new(max_rows: usize, cols: usize) -> Self {
        ScrollbackBuffer {
            head: std::ptr::null_mut(),
            tail: std::ptr::null_mut(),
            total_rows: 0,
            max_rows,
            cols,
        }
    }

    pub fn total_rows(&self) -> usize {
        self.total_rows
    }

    pub fn push_row(&mut self, row: Row) {
        todo!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_buffer_is_empty() {
        let sb = ScrollbackBuffer::new(10000, 80);
        assert_eq!(sb.total_rows(), 0);
        assert!(sb.head.is_null());
        assert!(sb.tail.is_null());
    }

    #[test]
    fn push_row_increases_count() {
        let mut sb = ScrollbackBuffer::new(10000, 80);
        sb.push_row(Row::new(80));
        assert_eq!(sb.total_rows(), 1);
        assert!(!sb.head.is_null());
        assert_eq!(sb.head, sb.tail);
    }

    #[test]
    fn push_preserves_cell_content() {
        let mut sb = ScrollbackBuffer::new(10000, 80);
        let mut row = Row::new(80);
        row.cells[5].character = 'X';
        sb.push_row(row);
        unsafe {
            let page = &*sb.head;
            assert_eq!(page.rows[0].cells[5].character, 'X');
        }
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core -- scrollback
```

Expected: 2 of 3 tests FAIL with "panicked at 'not yet implemented'", 1 PASS (`new_buffer_is_empty`).

- [ ] **Step 3: Implement push_row to make tests pass**

Replace `todo!()` in `push_row` with:

```rust
pub fn push_row(&mut self, row: Row) {
    unsafe {
        if self.tail.is_null() || (*self.tail).rows.len() >= PAGE_ROWS {
            let mut new_page = Box::new(Page {
                rows: Vec::with_capacity(PAGE_ROWS),
                prev: self.tail,
                next: std::ptr::null_mut(),
            });
            let page_ptr: *mut Page = Box::into_raw(new_page);
            if self.tail.is_null() {
                self.head = page_ptr;
            } else {
                (*self.tail).next = page_ptr;
            }
            self.tail = page_ptr;
        }
        (*self.tail).rows.push(row);
        self.total_rows += 1;
    }
}
```

- [ ] **Step 4: Run tests to verify they pass**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core -- scrollback
```

Expected: all 3 tests PASS.

- [ ] **Step 5: Add Drop impl for ScrollbackBuffer**

Add after `push_row`:

```rust
impl Drop for ScrollbackBuffer {
    fn drop(&mut self) {
        let mut page = self.head;
        while !page.is_null() {
            unsafe {
                let next = (*page).next;
                drop(Box::from_raw(page));
                page = next;
            }
        }
    }
}
```

- [ ] **Step 6: Register module and re-export**

In `crates/terminal-core/src/lib.rs`, add after `pub mod screen;`:

```rust
pub mod scrollback;
```

And add to the `pub use` block:

```rust
pub use scrollback::ScrollbackBuffer;
```

- [ ] **Step 7: Run all tests to confirm no regressions**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core
```

Expected: all existing tests still pass plus 3 new scrollback tests.

- [ ] **Step 8: Commit**

```bash
git add crates/terminal-core/src/scrollback.rs crates/terminal-core/src/lib.rs
git commit -m "feat: add ScrollbackBuffer with page allocation and push_row"
```

---

### Task 2: Page allocation when current page fills + multi-page linking

**Files:**
- Modify: `crates/terminal-core/src/scrollback.rs`

- [ ] **Step 1: Write test for page overflow**

Add to the `mod tests` block:

```rust
#[test]
fn push_row_creates_second_page_when_first_fills() {
    let mut sb = ScrollbackBuffer::new(10000, 80);
    for _ in 0..PAGE_ROWS + 1 {
        sb.push_row(Row::new(80));
    }
    assert_eq!(sb.total_rows(), PAGE_ROWS + 1);
    // Verify two pages exist
    unsafe {
        let head = &*sb.head;
        assert!(!head.next.is_null());
        let second = &*head.next;
        assert_eq!(head.rows.len(), PAGE_ROWS);
        assert_eq!(second.rows.len(), 1);
        assert_eq!(second.prev, sb.head);
        assert_eq!(head.next, sb.tail);
    }
}

#[test]
fn push_row_three_pages_links_correctly() {
    let mut sb = ScrollbackBuffer::new(10000, 80);
    for _ in 0..(PAGE_ROWS * 2 + 5) {
        sb.push_row(Row::new(80));
    }
    assert_eq!(sb.total_rows(), PAGE_ROWS * 2 + 5);
    unsafe {
        let first = &*sb.head;
        let second = &*first.next;
        let third = &*second.next;
        assert_eq!(first.rows.len(), PAGE_ROWS);
        assert_eq!(second.rows.len(), PAGE_ROWS);
        assert_eq!(third.rows.len(), 5);
        assert!(third.next.is_null());
        assert_eq!(sb.tail as *const Page, third as *const Page);
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core -- scrollback::tests::push_row_creates_second
```

Expected: FAIL (second page not created, or assertion fails).

- [ ] **Step 3: Verify implementation already handles this**

The `push_row` from Task 1 already checks `(*self.tail).rows.len() >= PAGE_ROWS` and creates new pages. Run tests:

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core -- scrollback
```

If tests pass, implementation is already correct. If not, debug and fix `push_row`.

Expected: all 5 tests PASS.

- [ ] **Step 4: Commit**

```bash
git add crates/terminal-core/src/scrollback.rs
git commit -m "test: add multi-page linking tests for ScrollbackBuffer"
```

---

### Task 3: Pruning — remove oldest page when max_rows exceeded

**Files:**
- Modify: `crates/terminal-core/src/scrollback.rs`

- [ ] **Step 1: Write pruning tests**

Add to `mod tests`:

```rust
#[test]
fn prune_removes_oldest_page_when_over_max() {
    let mut sb = ScrollbackBuffer::new(2, 80); // max 2 rows
    for _ in 0..3 {
        sb.push_row(Row::new(80));
    }
    // After 3 pushes with max=2, oldest page should be pruned
    assert!(sb.total_rows() <= 2);
    unsafe {
        let head = &*sb.head;
        // The oldest row (row 0) should be gone
        // Depending on page layout, we just verify total_rows is bounded
    }
}

#[test]
fn prune_handles_empty_buffer() {
    let mut sb = ScrollbackBuffer::new(10000, 80);
    sb.prune();
    assert_eq!(sb.total_rows(), 0);
}

#[test]
fn prune_drops_entire_head_page() {
    let mut sb = ScrollbackBuffer::new(PAGE_ROWS - 1, 80); // max < 1 page
    for _ in 0..PAGE_ROWS {
        sb.push_row(Row::new(80));
    }
    // After filling 1 page beyond max (which is PAGE_ROWS-1),
    // pruning should drop the head page entirely
    assert!(sb.total_rows() < PAGE_ROWS);
    unsafe {
        let head = &*sb.head;
        assert!(head.prev.is_null());
    }
}
```

- [ ] **Step 2: Run tests to verify they fail**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core -- scrollback::tests::prune
```

Expected: FAIL (`prune` method not found or doesn't work).

- [ ] **Step 3: Implement prune()**

Add to `impl ScrollbackBuffer`:

```rust
pub fn prune(&mut self) {
    unsafe {
        while self.total_rows > self.max_rows && !self.head.is_null() {
            let old_head = self.head;
            let page = &mut *old_head;
            let removed = page.rows.len();
            self.head = page.next;
            if !self.head.is_null() {
                (*self.head).prev = std::ptr::null_mut();
            } else {
                self.tail = std::ptr::null_mut();
            }
            drop(Box::from_raw(old_head));
            self.total_rows = self.total_rows.saturating_sub(removed);
        }
    }
}
```

- [ ] **Step 4: Call prune() from push_row**

Add at the end of `push_row`, after `self.total_rows += 1;`:

```rust
if self.total_rows > self.max_rows {
    self.prune();
}
```

- [ ] **Step 5: Run tests to verify they pass**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core -- scrollback
```

Expected: all tests PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/terminal-core/src/scrollback.rs
git commit -m "feat: add ScrollbackBuffer::prune with O(1) page removal"
```

---

### Task 4: ScrollbackBuffer::cell — logical row access + resize_cols

**Files:**
- Modify: `crates/terminal-core/src/scrollback.rs`

- [ ] **Step 1: Write tests for cell access and resize_cols**

```rust
#[test]
fn cell_returns_correct_row() {
    let mut sb = ScrollbackBuffer::new(10000, 80);
    let mut row = Row::new(80);
    row.cells[3].character = 'A';
    row.cells[79].character = 'Z';
    sb.push_row(row);
    assert_eq!(sb.cell(0, 3).unwrap().character, 'A');
    assert_eq!(sb.cell(0, 79).unwrap().character, 'Z');
}

#[test]
fn cell_returns_none_for_out_of_bounds() {
    let mut sb = ScrollbackBuffer::new(10000, 80);
    sb.push_row(Row::new(80));
    assert!(sb.cell(1, 0).is_none());
    assert!(sb.cell(0, 80).is_none());
}

#[test]
fn resize_cols_truncates() {
    let mut sb = ScrollbackBuffer::new(10000, 80);
    let mut row = Row::new(80);
    row.cells[5].character = 'X';
    row.cells[79].character = 'Z';
    sb.push_row(row);
    sb.resize_cols(40, 80);
    assert_eq!(sb.cell(0, 5).unwrap().character, 'X');
    assert!(sb.cell(0, 40).is_none()); // truncated
}

#[test]
fn resize_cols_expands() {
    let mut sb = ScrollbackBuffer::new(10000, 40);
    let mut row = Row::new(40);
    row.cells[10].character = 'Y';
    sb.push_row(row);
    sb.resize_cols(80, 40);
    assert_eq!(sb.cell(0, 10).unwrap().character, 'Y');
    assert_eq!(sb.cell(0, 79).unwrap().character, ' '); // expanded with spaces
}
```

- [ ] **Step 2: Run tests**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core -- scrollback::tests::cell
```

Expected: FAIL (methods not defined).

- [ ] **Step 3: Implement cell() and resize_cols()**

```rust
pub fn cell(&self, row_idx: usize, col: usize) -> Option<&Cell> {
    if row_idx >= self.total_rows || col >= self.cols {
        return None;
    }
    unsafe {
        let mut page = self.head;
        let mut offset = row_idx;
        while !page.is_null() {
            let p = &*page;
            if offset < p.rows.len() {
                return Some(&p.rows[offset].cells[col]);
            }
            offset -= p.rows.len();
            page = p.next;
        }
    }
    None
}

pub fn resize_cols(&mut self, new_cols: usize, old_cols: usize) {
    self.cols = new_cols;
    let copy_cols = old_cols.min(new_cols);
    unsafe {
        let mut page = self.head;
        while !page.is_null() {
            let p = &mut *page;
            for row in &mut p.rows {
                let mut new_row = Row::new(new_cols);
                new_row.cells[..copy_cols].clone_from_slice(&row.cells[..copy_cols]);
                new_row.styled = row.styled;
                *row = new_row;
            }
            page = p.next;
        }
    }
}
```

Need to add `use crate::cell::Cell;` at top of `scrollback.rs`.

- [ ] **Step 4: Run tests**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core -- scrollback
```

Expected: all tests PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/terminal-core/src/scrollback.rs
git commit -m "feat: add ScrollbackBuffer::cell and resize_cols"
```

---

### Task 5: Grid — viewport_offset + scroll_viewport + logical_cell

**Files:**
- Modify: `crates/terminal-core/src/grid.rs`

- [ ] **Step 1: Write failing tests for viewport methods**

Add to the `mod tests` block at the bottom of `grid.rs` (after the existing proptest! block):

```rust
#[test]
fn new_grid_has_zero_viewport_offset() {
    let grid = Grid::new(24, 80);
    assert_eq!(grid.viewport_offset(), 0);
}

#[test]
fn scroll_viewport_up_increases_offset() {
    let mut grid = Grid::new(24, 80);
    grid.set_max_viewport(100);
    grid.scroll_viewport(10);
    assert_eq!(grid.viewport_offset(), 10);
}

#[test]
fn scroll_viewport_saturates_at_max() {
    let mut grid = Grid::new(24, 80);
    grid.set_max_viewport(5);
    grid.scroll_viewport(20);
    assert_eq!(grid.viewport_offset(), 5);
}

#[test]
fn scroll_viewport_down_saturates_at_zero() {
    let mut grid = Grid::new(24, 80);
    grid.set_max_viewport(100);
    grid.scroll_viewport(50);
    grid.scroll_viewport(-10);
    assert_eq!(grid.viewport_offset(), 40);
    grid.scroll_viewport(-100);
    assert_eq!(grid.viewport_offset(), 0);
}

#[test]
fn viewport_change_marks_all_dirty() {
    let mut grid = Grid::new(24, 80);
    grid.clear_dirty();
    assert_eq!(grid.dirty_rows().count(), 0);
    grid.set_max_viewport(100);
    grid.scroll_viewport(5);
    assert_eq!(grid.dirty_rows().count(), 24);
}

#[test]
fn set_needs_auto_scroll() {
    let mut grid = Grid::new(24, 80);
    assert!(!grid.needs_auto_scroll());
    grid.set_needs_auto_scroll();
    assert!(grid.needs_auto_scroll());
}

#[test]
fn logical_to_visible_maps_correctly() {
    let mut grid = Grid::new(24, 80);
    grid.cell_mut(0, 0).unwrap().character = 'A';
    grid.cell_mut(23, 79).unwrap().character = 'Z';
    // With 0 scrollback rows
    assert_eq!(grid.logical_to_visible(0, 0), Some(0));
    assert_eq!(grid.logical_to_visible(23, 0), Some(23));
    assert_eq!(grid.logical_to_visible(24, 0), None);
    // With 10 scrollback rows
    assert_eq!(grid.logical_to_visible(10, 10), Some(0));
    assert_eq!(grid.logical_to_visible(33, 10), Some(23));
    assert_eq!(grid.logical_to_visible(9, 10), None);
    assert_eq!(grid.logical_to_visible(34, 10), None);
}
```

- [ ] **Step 2: Run tests**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core -- grid::tests::scroll_viewport
```

Expected: FAIL (methods don't exist).

- [ ] **Step 3: Add fields to Grid struct**

```rust
pub struct Grid {
    rows: Vec<Row>,
    cols: usize,
    dirty: Vec<bool>,
    viewport_offset: usize,
    max_viewport_offset: usize,
    needs_auto_scroll: bool,
}
```

Update `Grid::new`:

```rust
pub fn new(rows: usize, cols: usize) -> Self {
    Grid {
        rows: (0..rows).map(|_| Row::new(cols)).collect(),
        cols,
        dirty: vec![true; rows],
        viewport_offset: 0,
        max_viewport_offset: 0,
        needs_auto_scroll: false,
    }
}
```

- [ ] **Step 4: Add viewport methods to impl Grid**

```rust
pub fn viewport_offset(&self) -> usize {
    self.viewport_offset
}

pub fn set_max_viewport(&mut self, max: usize) {
    self.max_viewport_offset = max;
}

pub fn scroll_viewport(&mut self, delta: isize) {
    if delta > 0 {
        self.viewport_offset =
            (self.viewport_offset + delta as usize).min(self.max_viewport_offset);
    } else {
        self.viewport_offset =
            self.viewport_offset.saturating_sub((-delta) as usize);
    }
    for d in &mut self.dirty {
        *d = true;
    }
}

pub fn needs_auto_scroll(&self) -> bool {
    self.needs_auto_scroll
}

pub fn set_needs_auto_scroll(&mut self) {
    self.needs_auto_scroll = true;
}

pub fn clear_auto_scroll(&mut self) {
    self.needs_auto_scroll = false;
    self.viewport_offset = 0;
    for d in &mut self.dirty {
        *d = true;
    }
}
```

Add `use crate::scrollback::ScrollbackBuffer;` at top of grid.rs (or forward-declare). Since that creates a circular import concern (scrollback uses grid::Row), instead accept a generic parameter or use a forward declaration. The simplest approach: accept `scrollback_rows: usize` and make `logical_cell` take closures.

Better approach: Add `total_rows()` to Grid and add `logical_cell` as a method that takes the scrollback buffer:

```rust
/// Total logical rows: scrollback + visible
pub fn total_rows(&self, scrollback_rows: usize) -> usize {
    scrollback_rows + self.rows.len()
}

/// Map a logical row index to a visible row index, or None if it falls in scrollback.
/// Returns the visible row index if the logical row is within the visible grid.
pub fn logical_to_visible(&self, logical_row: usize, scrollback_rows: usize) -> Option<usize> {
    if logical_row < scrollback_rows {
        None // This row is in the scrollback buffer
    } else {
        let vis_idx = logical_row - scrollback_rows;
        if vis_idx < self.rows.len() {
            Some(vis_idx)
        } else {
            None
        }
    }
}
```

- [ ] **Step 5: Run all grid tests**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core -- grid
```

Expected: all tests PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/terminal-core/src/grid.rs
git commit -m "feat: add viewport_offset and logical_to_visible to Grid"
```

---

### Task 6: Screen — integrate scrollback into scroll_region_up

**Files:**
- Modify: `crates/terminal-core/src/screen.rs`

- [ ] **Step 1: Add scrollback field to Screen**

Add `use crate::scrollback::ScrollbackBuffer;` at top. Update struct:

```rust
pub struct Screen {
    pub grid: Grid,
    pub styles: StyleTable,
    pub scrollback: ScrollbackBuffer,
}
```

Update `Screen::new`:

```rust
pub fn new(rows: usize, cols: usize) -> Self {
    Screen {
        grid: Grid::new(rows, cols),
        styles: StyleTable::new(64),
        scrollback: ScrollbackBuffer::new(10000, cols),
    }
}
```

- [ ] **Step 2: Modify scroll_region_up to push rows to scrollback**

Replace `Screen::scroll_region_up`:

```rust
pub fn scroll_region_up(&mut self, top: usize, bottom: usize, n: usize) {
    if top > bottom {
        return;
    }
    let region_size = bottom + 1 - top;
    let n = n.min(region_size);
    if n == 0 {
        return;
    }
    // Capture the rows that will scroll off before the rotate
    for r in top..top + n {
        if let Some(row) = self.grid.row(r) {
            let mut cloned = Row::new(self.grid.cols());
            cloned.cells.clone_from(&row.cells);
            cloned.styled = row.styled;
            // Acquire style refs for the cloned row
            if cloned.styled {
                for c in 0..self.grid.cols() {
                    let sid = cloned.cells[c].style_id;
                    if sid != 0 {
                        self.styles.use_(sid);
                    }
                }
            }
            self.scrollback.push_row(cloned);
        }
    }
    self.grid.scroll_region_up(top, bottom, n);
    let clear_start = bottom + 1 - n;
    for r in clear_start..=bottom {
        self.clear_row(r);
    }
    self.grid.set_max_viewport(self.scrollback.total_rows());
}
```

- [ ] **Step 3: Modify scroll_region_down similarly**

```rust
pub fn scroll_region_down(&mut self, top: usize, bottom: usize, n: usize) {
    if top > bottom {
        return;
    }
    let region_size = bottom + 1 - top;
    let n = n.min(region_size);
    if n == 0 {
        return;
    }
    // Capture rows from the bottom of region before rotate
    for r in (bottom + 1 - n)..=bottom {
        if let Some(row) = self.grid.row(r) {
            let mut cloned = Row::new(self.grid.cols());
            cloned.cells.clone_from(&row.cells);
            cloned.styled = row.styled;
            if cloned.styled {
                for c in 0..self.grid.cols() {
                    let sid = cloned.cells[c].style_id;
                    if sid != 0 {
                        self.styles.use_(sid);
                    }
                }
            }
            self.scrollback.push_row(cloned);
        }
    }
    self.grid.scroll_region_down(top, bottom, n);
    for r in top..top + n {
        self.clear_row(r);
    }
    self.grid.set_max_viewport(self.scrollback.total_rows());
}
```

- [ ] **Step 4: Run tests to verify existing tests still pass**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core
```

Expected: all tests PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/terminal-core/src/screen.rs
git commit -m "feat: push scrolled-off rows to ScrollbackBuffer in screen scroll methods"
```

---

### Task 7: Screen::resize — preserve scrollback during resize + style ref management in pruning

**Files:**
- Modify: `crates/terminal-core/src/screen.rs`
- Modify: `crates/terminal-core/src/scrollback.rs`

- [ ] **Step 1: Add style-aware prune to ScrollbackBuffer**

`prune()` currently drops pages without releasing style refs. We need to accept a closure or pass StyleTable. Since ScrollbackBuffer is in `terminal-core` and `StyleTable` is also in `terminal-core`, direct dependency is fine.

Add to `scrollback.rs`:

```rust
use crate::style::StyleTable;

// Modify prune to accept StyleTable:
pub fn prune(&mut self, styles: &mut StyleTable) {
    unsafe {
        while self.total_rows > self.max_rows && !self.head.is_null() {
            let old_head = self.head;
            let page = &mut *old_head;
            let removed = page.rows.len();
            // Release style refs
            for row in &page.rows {
                if row.styled {
                    for cell in &row.cells {
                        if cell.style_id != 0 {
                            styles.release(cell.style_id);
                        }
                    }
                }
            }
            self.head = page.next;
            if !self.head.is_null() {
                (*self.head).prev = std::ptr::null_mut();
            } else {
                self.tail = std::ptr::null_mut();
            }
            drop(Box::from_raw(old_head));
            self.total_rows = self.total_rows.saturating_sub(removed);
        }
    }
}
```

Update `push_row` to not call `prune()` directly -- Screen will call it after push:

Remove the `if self.total_rows > self.max_rows { self.prune(); }` from `push_row`.

- [ ] **Step 2: Update Screen::scroll_region_up to call prune with styles**

Add after `self.scrollback.push_row(cloned)`:

```rust
self.scrollback.prune(&mut self.styles);
```

Same in `scroll_region_down`.

- [ ] **Step 3: Update prune test in scrollback.rs**

Update tests that call `sb.prune()` to pass a `&mut StyleTable`:

```rust
#[test]
fn prune_handles_empty_buffer() {
    let mut sb = ScrollbackBuffer::new(10000, 80);
    let mut styles = StyleTable::new(64);
    sb.prune(&mut styles);
    assert_eq!(sb.total_rows(), 0);
}

#[test]
fn prune_drops_entire_head_page() {
    let mut sb = ScrollbackBuffer::new(PAGE_ROWS - 1, 80);
    for _ in 0..PAGE_ROWS {
        sb.push_row(Row::new(80));
    }
    let mut styles = StyleTable::new(64);
    sb.prune(&mut styles);
    assert!(sb.total_rows() < PAGE_ROWS);
    unsafe {
        let head = &*sb.head;
        assert!(head.prev.is_null());
    }
}
```

- [ ] **Step 4: Modify Screen::resize to handle scrollback**

```rust
pub fn resize(&mut self, new_rows: usize, new_cols: usize) {
    let old_rows = self.grid.rows();
    let old_cols = self.grid.cols();

    // 1. Resize scrollback columns
    if new_cols != old_cols {
        self.scrollback.resize_cols(new_cols, old_cols);
    }

    let copy_rows = old_rows.min(new_rows);
    let copy_cols = old_cols.min(new_cols);

    // 2. Move excess visible rows to scrollback if shrinking
    if new_rows < old_rows {
        for r in new_rows..old_rows {
            if let Some(row) = self.grid.row(r) {
                let mut cloned = Row::new(new_cols);
                cloned.cells[..copy_cols].clone_from_slice(&row.cells[..copy_cols]);
                cloned.styled = row.styled;
                if cloned.styled {
                    for c in 0..copy_cols {
                        let sid = cloned.cells[c].style_id;
                        if sid != 0 {
                            self.styles.use_(sid);
                        }
                    }
                }
                self.scrollback.push_row(cloned);
            }
        }
        self.scrollback.prune(&mut self.styles);
    }

    // 3. use_ for all cells being copied to the new grid
    for r in 0..copy_rows {
        if let Some(row) = self.grid.row(r) {
            for c in 0..copy_cols {
                self.styles.use_(row.cells[c].style_id);
            }
        }
    }

    // 4. Release old cells
    for r in 0..old_rows {
        if let Some(row) = self.grid.row(r)
            && row.styled
        {
            for c in 0..old_cols {
                self.styles.release(row.cells[c].style_id);
            }
        }
    }

    self.grid.resize(new_rows, new_cols);
    self.grid.set_max_viewport(self.scrollback.total_rows());
}
```

- [ ] **Step 5: Run all tests**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core
```

Expected: all tests PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/terminal-core/src/screen.rs crates/terminal-core/src/scrollback.rs
git commit -m "feat: style-aware pruning and resize with scrollback preservation"
```

---

### Task 8: Terminal — auto-scroll flag when output arrives while scrolled

**Files:**
- Modify: `crates/terminal-core/src/terminal.rs`

- [ ] **Step 1: Add auto-scroll check to line_feed_fast and scroll_up_fast**

In `line_feed_fast`, after `self.scroll_up_fast()`, add:

```rust
if self.screen.grid.viewport_offset > 0 {
    self.screen.grid.set_needs_auto_scroll();
}
```

In `scroll_up_fast`, add same after `self.screen.scroll_region_up(...)`:

```rust
fn scroll_up_fast(&mut self) {
    self.screen
        .scroll_region_up(self.scroll_top, self.scroll_bottom, 1);
    if self.screen.grid.viewport_offset() > 0 {
        self.screen.grid.set_needs_auto_scroll();
    }
}
```

Also add in the `Performer::scroll_up` method (slow path):

```rust
fn scroll_up(&mut self) {
    let top = *self.scroll_top;
    let bottom = *self.scroll_bottom;
    self.screen.scroll_region_up(top, bottom, 1);
    if self.screen.grid.viewport_offset() > 0 {
        self.screen.grid.set_needs_auto_scroll();
    }
}
```

- [ ] **Step 2: Expose grid() method that includes scrollback info**

`Terminal::grid()` currently returns `&Grid`. That's fine -- callers can now access `viewport_offset()` and `needs_auto_scroll()` on it.

Add convenience methods to Terminal:

```rust
pub fn viewport_offset(&self) -> usize {
    self.screen.grid.viewport_offset()
}

pub fn needs_auto_scroll(&self) -> bool {
    self.screen.grid.needs_auto_scroll()
}

pub fn clear_auto_scroll(&mut self) {
    self.screen.grid.clear_auto_scroll();
}
```

Also add scrollback access for FrameBuilder:

```rust
pub fn scrollback(&self) -> &crate::scrollback::ScrollbackBuffer {
    &self.screen.scrollback
}
```

- [ ] **Step 3: Run tests**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test -p terminal-core
```

Expected: all tests PASS.

- [ ] **Step 4: Commit**

```bash
git add crates/terminal-core/src/terminal.rs
git commit -m "feat: auto-scroll flag on Terminal when output arrives while scrolled"
```

---

### Task 9: FrameBuilder — render with viewport offset using logical row mapping

**Files:**
- Modify: `crates/terminal-renderer/src/frame.rs`

- [ ] **Step 1: Modify build_frame to use logical cell mapping**

In `build_frame`, replace the row iteration logic. Currently it iterates `rows_to_process` (indices into visible grid) and calls `grid.cell(row, col)`. Change to:

```rust
fn build_frame(
    &mut self,
    terminal: &Terminal,
    rows_to_process: &[usize],
    total_rows: usize,
    cols: usize,
) -> PreparedFrame {
    self.backgrounds.clear();
    self.glyphs.clear();

    let grid = terminal.grid();
    let scrollback = terminal.scrollback();
    let sb_len = scrollback.total_rows();
    let viewport_offset = grid.viewport_offset();
    let metrics = self.fonts.metrics();
    let cell_w = metrics.cell_width;
    let cell_h = metrics.cell_height;
    let baseline = metrics.baseline;

    let default_bg = resolve_color(&Color::Default, false);
    let (atlas_w, atlas_h) = self.fonts.atlas_size();
    let atlas_w = atlas_w as f32;
    let atlas_h = atlas_h as f32;

    let underline_height = (cell_h * 0.1).max(1.0);

    for &vis_row_idx in rows_to_process {
        let logical_row = sb_len + vis_row_idx - viewport_offset;
        for col in 0..cols {
            // Try scrollback first, then visible grid
            let cell = if logical_row < sb_len {
                scrollback.cell(logical_row, col)
            } else {
                grid.cell(logical_row - sb_len, col)
            };
            let cell = match cell {
                Some(c) => c,
                None => continue,
            };
            let style = terminal.style(cell.style_id);
            let (fg_color, bg_color) = resolve_cell_colors(style);
            let cell_x = col as f32 * cell_w;
            let cell_y = vis_row_idx as f32 * cell_h;
            // ... rest unchanged (background, glyph, underline)
        }
    }
    // ... rest unchanged (cursor, frame construction)
```

Note: The rest of the cell rendering (backgrounds, glyphs, underline) stays exactly the same -- only the cell lookup changes. The `vis_row_idx` still determines physical Y position.

- [ ] **Step 2: Update cursor rendering**

The cursor is at `terminal.cursor().row` (visible grid coordinates). When `viewport_offset > 0`, the visible grid starts below the screen. The cursor should still render at its physical visible grid position:

Replace the cursor instance creation:

```rust
let cursor = terminal.cursor();
let cursor_visible_row = cursor.row; // in visible grid coordinates
let cursor_instance = if cursor.visible && cursor_visible_row < total_rows {
    // When viewport_offset > 0, the cursor may be below the visible area
    // Render at its physical visible grid position regardless
    let cursor_color = [0.9, 0.9, 0.9, 1.0];
    Some(BackgroundInstance {
        position: [cursor.col as f32 * cell_w, cursor_visible_row as f32 * cell_h],
        size: [cell_w, cell_h],
        color: cursor_color,
    })
} else {
    None
};
```

This keeps the cursor at its current physical position. When scrolled back, the cursor stays wherever it was last in the visible grid -- typically at the bottom. If the GPU clips it (because viewport_offset shifted the view), that's acceptable behavior.

- [ ] **Step 3: Build and verify compilation**

```bash
cd /home/kenayperez/oh-my-terminal && cargo build -p terminal-renderer
```

Expected: compiles successfully.

- [ ] **Step 4: Commit**

```bash
git add crates/terminal-renderer/src/frame.rs
git commit -m "feat: render scrollback via logical row mapping in FrameBuilder"
```

---

### Task 10: Auto-scroll reset in App on RedrawRequested

**Files:**
- Modify: `crates/terminal-app/src/main.rs`

- [ ] **Step 1: Add auto-scroll reset in RedrawRequested handler**

In `WindowEvent::RedrawRequested`, before taking the terminal lock for frame building, add:

```rust
WindowEvent::RedrawRequested => {
    // ... existing renderer/frame_builder checks ...

    // Check and reset auto-scroll flag
    {
        let mut term = self.terminal.lock().unwrap();
        if term.needs_auto_scroll() {
            term.clear_auto_scroll();
            self.redraw_pending = true;
        }
    }

    let frame = {
        let term = self.terminal.lock().unwrap();
        frame_builder.prepare_full(&term)
    };
    // ... rest unchanged
```

This ensures that when the user is scrolled back and new output arrives, the viewport resets to the bottom on the next redraw.

- [ ] **Step 2: Build to verify compilation**

```bash
cd /home/kenayperez/oh-my-terminal && cargo build
```

Expected: compiles successfully.

- [ ] **Step 3: Commit**

```bash
git add crates/terminal-app/src/main.rs
git commit -m "feat: auto-scroll reset on RedrawRequested when output arrives"
```

---

### Task 11: App — PageUp/PageDown/mouse wheel for viewport scrolling

**Files:**
- Modify: `crates/terminal-app/src/main.rs`

- [ ] **Step 1: Add PageUp/PageDown interception**

In `WindowEvent::KeyboardInput`, before the existing key handling, add:

```rust
WindowEvent::KeyboardInput { event, .. } => {
    if event.state != ElementState::Pressed {
        return;
    }

    // Intercept PageUp/PageDown for scrollback when not in mouse mode
    let mouse_mode = self.terminal.lock().unwrap().mouse_mode();
    if mouse_mode == MouseMode::None {
        let viewport_rows = {
            let term = self.terminal.lock().unwrap();
            term.grid().rows()
        };
        let half_page = (viewport_rows / 2).max(1) as isize;
        match &event.logical_key {
            Key::Named(NamedKey::PageUp) => {
                self.terminal.lock().unwrap().grid_mut().scroll_viewport(half_page);
                self.redraw_pending = true;
                return;
            }
            Key::Named(NamedKey::PageDown) => {
                self.terminal.lock().unwrap().grid_mut().scroll_viewport(-half_page);
                self.redraw_pending = true;
                return;
            }
            _ => {}
        }
    }

    // ... existing keyboard handling continues below
```

- [ ] **Step 2: Add mouse wheel interception**

In `WindowEvent::MouseWheel`, before the existing mouse mode check:

```rust
WindowEvent::MouseWheel { delta, .. } => {
    let mouse_mode = self.terminal.lock().unwrap().mouse_mode();
    if mouse_mode == MouseMode::None {
        let lines: isize = match delta {
            winit::event::MouseScrollDelta::LineDelta(_x, y) => (y * 3.0) as isize,
            winit::event::MouseScrollDelta::PixelDelta(px) => {
                if let Some(metrics) = self.font_metrics {
                    (px.y / metrics.cell_height as f64) as isize
                } else {
                    (px.y / 16.0) as isize
                }
            }
        };
        if lines != 0 {
            self.terminal.lock().unwrap().grid_mut().scroll_viewport(-lines);
            self.redraw_pending = true;
        }
        return;
    }
    // ... existing mouse wheel handling for mouse-reporting mode continues below
```

- [ ] **Step 3: Build to verify compilation**

```bash
cd /home/kenayperez/oh-my-terminal && cargo build
```

Expected: compiles successfully.

- [ ] **Step 4: Commit**

```bash
git add crates/terminal-app/src/main.rs
git commit -m "feat: PageUp/PageDown/mouse wheel scroll viewport when not in mouse mode"
```

---

### Task 12: Final verification — existing test suite + integration smoke test

**Files:**
- All modified files

- [ ] **Step 1: Run full test suite**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test
```

Expected: all existing tests pass (88 terminal_sequences, 7 grid, all runtime tests, all new scrollback tests).

- [ ] **Step 2: Fix any regressions**

If any existing tests fail due to the `Screen::new` signature change (now needs `rows, cols` unchanged -- it's the same), or due to the `ScrollbackBuffer::new` call in Screen, fix them.

Common sources:
- Tests that construct `Screen` directly may need updating
- Tests that access `screen.grid` directly should still work (grid is still `pub`)
- The proptest in grid.rs uses `Grid::new` -- the new fields default to 0, which is correct

- [ ] **Step 3: Verify all tests pass after fixes**

```bash
cd /home/kenayperez/oh-my-terminal && cargo test
```

Expected: all tests PASS.

- [ ] **Step 4: Final commit**

```bash
git add -A
git commit -m "fix: ensure all tests pass with scrollback changes"
```

---

### Post-Implementation Verification Checklist

After all tasks complete, manually verify:

1. Build and run the terminal: `cargo run`
2. In the terminal, run `for i in $(seq 1 200); do echo "Line $i"; done`
3. Press PageUp -- verify you can see earlier lines
4. Press PageDown -- verify you return to the bottom
5. Run a long-running command (e.g., `yes` for a few seconds), then Ctrl+C
6. Scroll back up and verify content was preserved
7. Run a program that uses mouse reporting (e.g., `vim`, `htop`) -- verify PageUp/PageDown work normally (sent to PTY)
8. Resize the window -- verify scrollback is preserved
9. Verify that auto-scroll works: scroll up, then run `echo "new output"` and verify the view snaps to the bottom
