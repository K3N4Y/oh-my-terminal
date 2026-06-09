# Cell compacto con style_id — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Reduce `Cell` from 16 bytes to 8 bytes by extracting colors/attributes into a deduplicated, ref-counted `StyleTable`. Also restructure `Grid` from `Vec<Cell>` to `Vec<Row>` for future O(1) scroll.

**Architecture:** New `Style` struct holds fg_color, bg_color, attributes. `StyleTable` is an open-addressed hash set with Robin Hood hashing and ref-counting (Ghostty-style). `Cell` stores `style_id: u16` instead of inline colors. `Screen` wraps `Grid + StyleTable`. Terminal tracks `current_style: Style` + `current_style_id: u16` instead of `current_cell: Cell`.

**Tech Stack:** Rust, bitflags 2.x, vte 0.15, no new dependencies.

---

### Task 1: Create `style.rs` — Style and StyleTable

**Files:**
- Create: `crates/terminal-core/src/style.rs`

- [ ] **Step 1: Write `Style` and `Color` hash support plus `StyleTable` skeleton**

```rust
use crate::cell::{Attributes, Color};
use std::hash::{Hash, Hasher};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    pub foreground: Color,
    pub background: Color,
    pub attributes: Attributes,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            foreground: Color::Default,
            background: Color::Default,
            attributes: Attributes::empty(),
        }
    }
}

impl Hash for Style {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Hash via discriminant + payload manually to avoid padding bytes
        hash_color(&self.foreground, state);
        hash_color(&self.background, state);
        self.attributes.bits().hash(state);
    }
}

fn hash_color<H: Hasher>(color: &Color, state: &mut H) {
    match color {
        Color::Default => 0u8.hash(state),
        Color::Indexed(i) => {
            1u8.hash(state);
            i.hash(state);
        }
        Color::Rgb(r, g, b) => {
            2u8.hash(state);
            r.hash(state);
            g.hash(state);
            b.hash(state);
        }
    }
}

// ----------------------------------------------------------------
// StyleTable: RefCountedSet with open addressing + Robin Hood
// ----------------------------------------------------------------

struct StyleEntry {
    style: Style,
    ref_count: u16,
    bucket: usize,
    psl: u8,
}

pub struct StyleTable {
    entries: Vec<StyleEntry>,
    table: Vec<u16>,
    mask: usize,
    free_ids: Vec<u16>,
    dead_count: usize,
}

const DEFAULT_STYLE: Style = Style {
    foreground: Color::Default,
    background: Color::Default,
    attributes: Attributes::empty(),
};

impl StyleTable {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(16).next_power_of_two();
        StyleTable {
            entries: vec![StyleEntry {
                style: DEFAULT_STYLE.clone(),
                ref_count: 0,
                bucket: 0,
                psl: 0,
            }],
            table: vec![0; cap],
            mask: cap - 1,
            free_ids: Vec::new(),
            dead_count: 0,
        }
    }

    /// Return the default style ID (always 0).
    pub fn default_id(&self) -> u16 { 0 }

    /// Look up or insert a style. Returns its ID (never 0).
    /// Entry at index 0 is the sentinel; real IDs start at 1.
    pub fn lookup_or_insert(&mut self, style: Style) -> u16 {
        let hash = self.hash_style(&style);
        if let Some(id) = self.find(hash, &style) {
            self.entries[id as usize].ref_count += 1;
            return id;
        }
        self.insert(hash, style)
    }

    /// Increment ref count for an existing style. No-op on id=0.
    pub fn use_(&mut self, id: u16) {
        if id == 0 { return; }
        self.entries[id as usize].ref_count += 1;
    }

    /// Decrement ref count. If it reaches 0, the entry is marked dead
    /// and its ID is recycled.
    pub fn release(&mut self, id: u16) {
        if id == 0 { return; }
        let entry = &mut self.entries[id as usize];
        entry.ref_count = entry.ref_count.saturating_sub(1);
        if entry.ref_count == 0 {
            self.table[entry.bucket] = 0;
            self.dead_count += 1;
            self.free_ids.push(id);
        }
    }

    /// Get a reference to a style by ID. id=0 returns the default.
    pub fn get(&self, id: u16) -> &Style {
        if id == 0 || id as usize >= self.entries.len() {
            return &DEFAULT_STYLE;
        }
        &self.entries[id as usize].style
    }

    // --- private helpers ---

    fn hash_style(&self, style: &Style) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        style.hash(&mut hasher);
        hasher.finish()
    }

    fn find(&self, hash: u64, style: &Style) -> Option<u16> {
        let mut bucket = hash as usize & self.mask;
        let mut psl: u8 = 0;
        loop {
            let id = self.table[bucket];
            if id == 0 { return None; }
            let entry = &self.entries[id as usize];
            if entry.style == *style { return Some(id); }
            if psl > entry.psl { return None; }
            bucket = (bucket + 1) & self.mask;
            psl += 1;
            if psl as usize > self.mask { return None; }
        }
    }

    fn insert(&mut self, hash: u64, style: Style) -> u16 {
        let id = self.allocate_id();
        if id as usize >= self.entries.len() {
            self.entries.push(StyleEntry {
                style: style.clone(),
                ref_count: 1,
                bucket: 0,
                psl: 0,
            });
        } else {
            // Reusing a dead slot
            self.entries[id as usize] = StyleEntry {
                style: style.clone(),
                ref_count: 1,
                bucket: 0,
                psl: 0,
            };
            self.dead_count -= 1;
        }

        // Robin Hood insertion
        let mut bucket = hash as usize & self.mask;
        let mut psl: u8 = 0;
        let mut current_id = id;
        let mut current_style = style.clone();
        let mut current_psl: u8 = 0;

        loop {
            let occupant = self.table[bucket];
            if occupant == 0 {
                self.table[bucket] = current_id;
                self.entries[current_id as usize].bucket = bucket;
                self.entries[current_id as usize].psl = current_psl;
                break;
            }

            let occ_entry = &self.entries[occupant as usize];
            if current_psl > occ_entry.psl {
                // Evict: swap us in, displace existing
                self.table[bucket] = current_id;
                self.entries[current_id as usize].bucket = bucket;
                self.entries[current_id as usize].psl = current_psl;

                current_id = occupant;
                current_style = occ_entry.style.clone();
                current_psl = occ_entry.psl;
            }

            bucket = (bucket + 1) & self.mask;
            current_psl += 1;

            if current_psl as usize > self.mask {
                // Table is too full — grow
                self.grow();
                return self.insert(hash, style);
            }
        }

        id
    }

    fn allocate_id(&mut self) -> u16 {
        if let Some(id) = self.free_ids.pop() {
            return id;
        }
        self.entries.len() as u16
    }

    fn grow(&mut self) {
        let new_cap = (self.table.len() * 2).max(16);
        self.mask = new_cap - 1;
        self.table = vec![0; new_cap];
        self.free_ids.clear();
        self.dead_count = 0;

        // Compact: remove dead entries, rebuild table
        let mut new_entries: Vec<StyleEntry> = vec![StyleEntry {
            style: DEFAULT_STYLE.clone(),
            ref_count: 0,
            bucket: 0,
            psl: 0,
        }];

        for entry in self.entries.drain(1..) {
            if entry.ref_count == 0 {
                continue;
            }
            let hash = self.hash_style(&entry.style);
            let new_id = new_entries.len() as u16;

            let mut bucket = hash as usize & self.mask;
            let mut psl: u8 = 0;
            loop {
                if self.table[bucket] == 0 {
                    self.table[bucket] = new_id;
                    new_entries.push(StyleEntry {
                        style: entry.style,
                        ref_count: entry.ref_count,
                        bucket,
                        psl,
                    });
                    break;
                }
                bucket = (bucket + 1) & self.mask;
                psl += 1;
            }
        }

        self.entries = new_entries;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_id_is_zero() {
        let table = StyleTable::new(16);
        assert_eq!(table.default_id(), 0);
    }

    #[test]
    fn get_default_returns_empty_style() {
        let table = StyleTable::new(16);
        let s = table.get(0);
        assert_eq!(s.foreground, Color::Default);
        assert_eq!(s.background, Color::Default);
        assert_eq!(s.attributes, Attributes::empty());
    }

    #[test]
    fn lookup_or_insert_returns_same_id_for_same_style() {
        let mut table = StyleTable::new(16);
        let s1 = Style {
            foreground: Color::Indexed(1),
            background: Color::Default,
            attributes: Attributes::BOLD,
        };
        let id1 = table.lookup_or_insert(s1.clone());
        let id2 = table.lookup_or_insert(s1.clone());
        assert_eq!(id1, id2);
        assert!(id1 != 0);
    }

    #[test]
    fn different_styles_get_different_ids() {
        let mut table = StyleTable::new(16);
        let sa = Style {
            foreground: Color::Indexed(1),
            background: Color::Default,
            attributes: Attributes::empty(),
        };
        let sb = Style {
            foreground: Color::Indexed(2),
            background: Color::Default,
            attributes: Attributes::empty(),
        };
        let id_a = table.lookup_or_insert(sa);
        let id_b = table.lookup_or_insert(sb);
        assert_ne!(id_a, id_b);
    }

    #[test]
    fn release_to_zero_frees_and_reuses_id() {
        let mut table = StyleTable::new(16);
        let style = Style {
            foreground: Color::Indexed(10),
            background: Color::Rgb(1, 2, 3),
            attributes: Attributes::ITALIC,
        };
        let id = table.lookup_or_insert(style.clone());
        table.release(id); // ref_count goes 1→0, style is dead

        let id2 = table.lookup_or_insert(style.clone());
        // Should reuse the freed ID
        assert_eq!(id, id2);
    }

    #[test]
    fn use_and_release_modify_ref_count() {
        let mut table = StyleTable::new(16);
        let style = Style::default();
        // Insert: ref_count = 1
        let id = table.lookup_or_insert(style);
        table.use_(id);   // ref_count = 2
        table.release(id); // ref_count = 1
        table.release(id); // ref_count = 0 → dead
        // ID should be reused
        let id2 = table.lookup_or_insert(Style::default());
        assert_eq!(id, id2);
    }

    #[test]
    fn grow_rehashes_correctly() {
        let mut table = StyleTable::new(2); // tiny, forces grow
        let mut ids = Vec::new();
        for i in 0..50 {
            let style = Style {
                foreground: Color::Indexed(i as u8),
                background: Color::Default,
                attributes: Attributes::empty(),
            };
            let id = table.lookup_or_insert(style);
            ids.push(id);
            assert!(id != 0);
        }
        // All styles should still be retrievable
        for i in 0..50 {
            let s = table.get(ids[i]);
            assert_eq!(s.foreground, Color::Indexed(i as u8));
        }
    }

    #[test]
    fn use_and_release_on_zero_are_noops() {
        let mut table = StyleTable::new(16);
        table.use_(0);
        table.release(0);
        // No panic — just verifying
    }
}
```

- [ ] **Step 2: Run style tests**

```bash
cargo test -p terminal-core -- style::tests
```

Expected: FAIL — module `style` doesn't exist yet because we haven't registered it.

- [ ] **Step 3: Register `style` module in `lib.rs`**

Edit `crates/terminal-core/src/lib.rs`:
```rust
pub mod cell;
pub mod grid;
pub mod style;
pub mod terminal;

pub use cell::{Attributes, Cell, Color};
pub use grid::Grid;
pub use style::{Style, StyleTable};
pub use terminal::{Cursor, Terminal};
```

- [ ] **Step 4: Run tests again**

```bash
cargo test -p terminal-core -- style::tests
```

Expected: All 7 tests PASS (default_id_is_zero, get_default_returns_empty_style, lookup_or_insert_returns_same_id_for_same_style, different_styles_get_different_ids, release_to_zero_frees_and_reuses_id, use_and_release_modify_ref_count, grow_rehashes_correctly, use_and_release_on_zero_are_noops).

- [ ] **Step 5: Commit**

```bash
git add crates/terminal-core/src/style.rs crates/terminal-core/src/lib.rs
git commit -m "feat: add Style, StyleTable with ref-counted open-addressed hash set"
```

---

### Task 2: Rewrite `cell.rs` — Compact Cell with style_id

**Files:**
- Modify: `crates/terminal-core/src/cell.rs`

- [ ] **Step 1: Replace Cell definition**

Replace entire file `crates/terminal-core/src/cell.rs`:

```rust
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct Attributes: u8 {
        const BOLD = 1 << 0;
        const ITALIC = 1 << 1;
        const UNDERLINE = 1 << 2;
        const INVERSE = 1 << 3;
    }
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct CellFlags: u8 {
        const WIDE = 1 << 0;
        const WIDE_SPACER_HEAD = 1 << 1;
        const WIDE_SPACER_TAIL = 1 << 2;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub character: char,
    pub style_id: u16,
    pub flags: CellFlags,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            character: ' ',
            style_id: 0,
            flags: CellFlags::empty(),
        }
    }
}
```

- [ ] **Step 2: Run tests (expecting many failures)**

```bash
cargo test -p terminal-core 2>&1 | head -40
```

Expected: Compilation errors — existing code still references `Cell.foreground`, `Cell.background`, `Cell.attributes`. This is expected; those will be fixed in subsequent tasks.

- [ ] **Step 3: Commit**

```bash
git add crates/terminal-core/src/cell.rs
git commit -m "refactor: compact Cell to {char, style_id, flags} — 16B to 8B"
```

---

### Task 3: Rewrite `grid.rs` — Vec<Row> with Row.styled flag

**Files:**
- Modify: `crates/terminal-core/src/grid.rs`

- [ ] **Step 1: Replace Grid with Row-based layout**

Replace `crates/terminal-core/src/grid.rs`:

```rust
use crate::cell::Cell;

pub struct Row {
    pub cells: Vec<Cell>,
    pub styled: bool,
}

impl Row {
    pub fn new(cols: usize) -> Self {
        Row {
            cells: vec![Cell::default(); cols],
            styled: false,
        }
    }
}

pub struct Grid {
    rows: Vec<Row>,
    cols: usize,
    dirty: Vec<bool>,
}

impl Grid {
    pub fn new(rows: usize, cols: usize) -> Self {
        Grid {
            rows: (0..rows).map(|_| Row::new(cols)).collect(),
            cols,
            dirty: vec![true; rows],
        }
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&Cell> {
        if row < self.rows.len() && col < self.cols {
            Some(&self.rows[row].cells[col])
        } else {
            None
        }
    }

    pub fn cell_mut(&mut self, row: usize, col: usize) -> Option<&mut Cell> {
        if row < self.rows.len() && col < self.cols {
            self.dirty[row] = true;
            Some(&mut self.rows[row].cells[col])
        } else {
            None
        }
    }

    pub fn row(&self, row: usize) -> Option<&Row> {
        self.rows.get(row)
    }

    pub fn row_mut(&mut self, row: usize) -> Option<&mut Row> {
        self.rows.get_mut(row).map(|r| {
            self.dirty[row] = true;
            r
        })
    }

    pub fn rows(&self) -> usize {
        self.rows.len()
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn resize(&mut self, new_rows: usize, new_cols: usize) {
        let old_rows = self.rows.len();
        let old_cols = self.cols;
        let copy_rows = old_rows.min(new_rows);
        let copy_cols = old_cols.min(new_cols);

        let mut new_rows_vec = Vec::with_capacity(new_rows);
        for r in 0..copy_rows {
            let mut new_row = Row::new(new_cols);
            for c in 0..copy_cols {
                new_row.cells[c] = self.rows[r].cells[c].clone();
            }
            new_row.styled = self.rows[r].styled;
            new_rows_vec.push(new_row);
        }
        for _ in copy_rows..new_rows {
            new_rows_vec.push(Row::new(new_cols));
        }

        self.rows = new_rows_vec;
        self.cols = new_cols;
        self.dirty = vec![true; new_rows];
    }

    pub fn clear_dirty(&mut self) {
        for d in &mut self.dirty {
            *d = false;
        }
    }

    pub fn dirty_rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.dirty
            .iter()
            .enumerate()
            .filter_map(|(i, &dirty)| if dirty { Some(i) } else { None })
    }

    /// Swap rows at indices `a` and `b`. Used for O(1) scroll (future optimization #5).
    pub fn swap_rows(&mut self, a: usize, b: usize) {
        if a < self.rows.len() && b < self.rows.len() {
            self.rows.swap(a, b);
            self.dirty[a] = true;
            self.dirty[b] = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::grid::Grid;

    #[test]
    fn resize_preserves_top_left_cells() {
        let mut grid = Grid::new(2, 3);
        grid.cell_mut(0, 0).unwrap().character = 'A';
        grid.resize(3, 4);
        assert_eq!(grid.cell(0, 0).unwrap().character, 'A');
        assert_eq!((grid.rows(), grid.cols()), (3, 4));
    }

    #[test]
    fn mutations_mark_only_the_changed_row_dirty() {
        let mut grid = Grid::new(3, 4);
        grid.clear_dirty();
        grid.cell_mut(1, 2).unwrap().character = 'X';
        assert_eq!(grid.dirty_rows().collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn resize_shrink_preserves_intersection() {
        let mut grid = Grid::new(4, 5);
        grid.cell_mut(1, 2).unwrap().character = 'X';
        grid.resize(2, 3);
        assert_eq!(grid.cell(1, 2).unwrap().character, 'X');
        assert_eq!((grid.rows(), grid.cols()), (2, 3));
    }

    #[test]
    fn cell_mut_returns_none_for_out_of_bounds() {
        let mut grid = Grid::new(3, 4);
        assert!(grid.cell_mut(3, 0).is_none());
        assert!(grid.cell_mut(0, 4).is_none());
        assert!(grid.cell_mut(usize::MAX, usize::MAX).is_none());
    }

    #[test]
    fn row_starts_with_styled_false() {
        let grid = Grid::new(1, 1);
        assert!(!grid.row(0).unwrap().styled);
    }

    #[test]
    fn swap_rows_exchanges_cells() {
        let mut grid = Grid::new(2, 1);
        grid.cell_mut(0, 0).unwrap().character = 'A';
        grid.cell_mut(1, 0).unwrap().character = 'B';
        grid.swap_rows(0, 1);
        assert_eq!(grid.cell(0, 0).unwrap().character, 'B');
        assert_eq!(grid.cell(1, 0).unwrap().character, 'A');
    }

    proptest::proptest! {
        #[test]
        fn all_valid_coordinates_remain_addressable(rows in 1usize..100, cols in 1usize..200) {
            let grid = Grid::new(rows, cols);
            proptest::prop_assert!(grid.cell(rows - 1, cols - 1).is_some());
            proptest::prop_assert!(grid.cell(rows, cols).is_none());
        }
    }
}
```

- [ ] **Step 2: Run grid tests**

```bash
cargo test -p terminal-core -- grid::tests
```

Expected: All grid tests PASS. The compilation of other modules will still fail due to `cell.foreground` references in terminal.rs — expected.

- [ ] **Step 3: Commit**

```bash
git add crates/terminal-core/src/grid.rs
git commit -m "refactor: Grid uses Vec<Row> with Row.styled flag for fast erase"
```

---

### Task 4: Create `screen.rs` — Screen { grid, styles }

**Files:**
- Create: `crates/terminal-core/src/screen.rs`

- [ ] **Step 1: Write Screen struct**

```rust
use crate::cell::{Attributes, Cell, Color};
use crate::grid::{Grid, Row};
use crate::style::{Style, StyleTable};

pub struct Screen {
    pub grid: Grid,
    pub styles: StyleTable,
}

impl Screen {
    pub fn new(rows: usize, cols: usize) -> Self {
        Screen {
            grid: Grid::new(rows, cols),
            styles: StyleTable::new(64),
        }
    }

    /// Set style_id on a cell at (row, col), managing ref counts.
    /// If `mark_styled` is true, the row's `styled` flag is set.
    pub fn set_cell_style(
        &mut self,
        row: usize,
        col: usize,
        character: char,
        new_style_id: u16,
    ) {
        let r = &mut self.grid.row_mut(row).unwrap();
        let cell = &mut r.cells[col];
        let old_id = cell.style_id;
        cell.character = character;
        if old_id != new_style_id {
            self.styles.release(old_id);
            self.styles.use_(new_style_id);
            cell.style_id = new_style_id;
            r.styled = true;
        }
    }

    /// Write `Cell::default()` to all cells in a range, releasing old style refs.
    /// Uses Row.styled for fast-path on rows that never had styles.
    pub fn erase_range(
        &mut self,
        start_row: usize,
        end_row: usize,
        start_col: usize,
        end_col: usize,
    ) {
        for r in start_row..end_row {
            let row = self.grid.row_mut(r).unwrap();
            if row.styled {
                for c in start_col..end_col {
                    self.styles.release(row.cells[c].style_id);
                    row.cells[c] = Cell::default();
                }
            } else {
                for c in start_col..end_col {
                    row.cells[c] = Cell::default();
                }
            }
        }
    }

    /// Release refs for all cells in the screen (used before discard or alt-screen swap).
    pub fn release_all_cells(&mut self) {
        for r in 0..self.grid.rows() {
            let row = self.grid.row(r).unwrap();
            if row.styled {
                for c in 0..self.grid.cols() {
                    self.styles.release(row.cells[c].style_id);
                }
            }
        }
    }

    pub fn resize(&mut self, new_rows: usize, new_cols: usize) {
        let old_rows = self.grid.rows();
        let old_cols = self.grid.cols();

        // Use_ for all cells that will be copied to the new grid
        let copy_rows = old_rows.min(new_rows);
        let copy_cols = old_cols.min(new_cols);
        for r in 0..copy_rows {
            let row = self.grid.row(r).unwrap();
            for c in 0..copy_cols {
                self.styles.use_(row.cells[c].style_id);
            }
        }

        // Release old cells (balances use_ for overlap, releases truncated)
        for r in 0..old_rows {
            let row = self.grid.row(r).unwrap();
            if row.styled {
                for c in 0..old_cols {
                    self.styles.release(row.cells[c].style_id);
                }
            }
        }

        self.grid.resize(new_rows, new_cols);
    }
}
```

- [ ] **Step 2: Register in lib.rs**

Edit `crates/terminal-core/src/lib.rs`, add:
```rust
pub mod screen;
```
And update the re-export line to include `Screen`:
```rust
pub use screen::Screen;
```

Full `lib.rs`:
```rust
pub mod cell;
pub mod grid;
pub mod screen;
pub mod style;
pub mod terminal;

pub use cell::{Attributes, Cell, CellFlags, Color};
pub use grid::Grid;
pub use screen::Screen;
pub use style::{Style, StyleTable};
pub use terminal::{Cursor, Terminal};
```

- [ ] **Step 3: Commit**

```bash
git add crates/terminal-core/src/screen.rs crates/terminal-core/src/lib.rs
git commit -m "feat: add Screen wrapper grouping Grid + StyleTable"
```

---

### Task 5: Rewrite `terminal.rs` — current_style + Screen integration

**Files:**
- Modify: `crates/terminal-core/src/terminal.rs`

This is the largest change. We replace `current_cell: Cell` with `current_style: Style` + `current_style_id: u16`, replace `grid: Grid` + `alt_grid: Option<Grid>` with `screen: Screen` + `alt_screen: Option<Screen>`, and update all hot paths.

- [ ] **Step 1: Replace imports and Terminal struct**

Edit `crates/terminal-core/src/terminal.rs`, replace the import block and struct definition:

```rust
use crate::cell::{Attributes, Cell, Color};
use crate::screen::Screen;
use crate::style::Style;
use memchr::memchr_iter;

#[derive(Clone, Debug)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
    pub visible: bool,
}

impl Default for Cursor {
    fn default() -> Self {
        Cursor {
            row: 0,
            col: 0,
            visible: true,
        }
    }
}

pub struct Terminal {
    parser: vte::Parser,
    screen: Screen,
    cursor: Cursor,
    saved_cursor: Cursor,
    current_style: Style,
    current_style_id: u16,
    pending_responses: Vec<u8>,
    pending_wrap: bool,
    alt_screen: Option<Screen>,
    alt_saved_cursor: Option<Cursor>,
    bracketed_paste: bool,
}
```

- [ ] **Step 2: Replace Terminal::new**

```rust
impl Terminal {
    pub fn new(rows: usize, cols: usize) -> Self {
        Terminal {
            parser: vte::Parser::new(),
            screen: Screen::new(rows, cols),
            cursor: Cursor::default(),
            saved_cursor: Cursor::default(),
            current_style: Style::default(),
            current_style_id: 0,
            pending_responses: Vec::new(),
            pending_wrap: false,
            alt_screen: None,
            alt_saved_cursor: None,
            bracketed_paste: false,
        }
    }
```

- [ ] **Step 3: Update `process` and `try_csi_fast_path` — change `self.grid` → `self.screen.grid`**

In `process`, `try_csi_fast_path`, and `dispatch_csi_fast`, replace all `self.grid` references:

- `self.grid.rows()` → `self.screen.grid.rows()`
- `self.grid.cols()` → `self.screen.grid.cols()`
- `&mut self.grid` in erase calls → pass both grid and styles

For `dispatch_csi_fast`:
- Line 126: `self.grid.rows()` → `self.screen.grid.rows()`
- Line 131: `self.grid.cols()` → `self.screen.grid.cols()`
- Line 142: `self.grid.rows()` → `self.screen.grid.rows()`
- Line 143: `self.grid.cols()` → `self.screen.grid.cols()`
- Line 148: `erase_display_impl(&mut self.grid, ...)` → self-managed in screen
- Line 153: `erase_line_impl(&mut self.grid, ...)` → self-managed in screen
- Line 157: `sgr_apply_impl(&mut self.current_cell, params)` → `sgr_apply_impl(&mut self.current_style, params); self.current_style_id = self.screen.styles.lookup_or_insert(self.current_style.clone());`
- Line 165-166: `self.grid.rows()` → `self.screen.grid.rows()`, `self.grid.cols()` → `self.screen.grid.cols()`

- [ ] **Step 4: Update `resize`**

```rust
    pub fn resize(&mut self, rows: usize, cols: usize) {
        self.screen.resize(rows, cols);
        if let Some(ref mut alt) = self.alt_screen {
            alt.resize(rows, cols);
        }
        if self.cursor.row >= rows {
            self.cursor.row = rows.saturating_sub(1);
        }
        if self.cursor.col >= cols {
            self.cursor.col = cols.saturating_sub(1);
        }
        self.pending_wrap = false;
    }
```

- [ ] **Step 5: Update `grid()`, `grid_mut()`, `text()`**

```rust
    pub fn grid(&self) -> &crate::grid::Grid {
        &self.screen.grid
    }

    pub fn grid_mut(&mut self) -> &mut crate::grid::Grid {
        &mut self.screen.grid
    }

    pub fn take_responses(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending_responses)
    }

    pub fn text(&self) -> Vec<String> {
        let mut result = Vec::with_capacity(self.screen.grid.rows());
        for r in 0..self.screen.grid.rows() {
            let mut row_str = String::with_capacity(self.screen.grid.cols());
            for c in 0..self.screen.grid.cols() {
                row_str.push(self.screen.grid.cell(r, c).unwrap().character);
            }
            result.push(row_str);
        }
        result
    }
```

- [ ] **Step 6: Rewrite `wrap_if_needed`, `put_char_fast`, `line_feed_fast`, `scroll_up_fast`**

```rust
    fn wrap_if_needed(&mut self) {
        if self.pending_wrap {
            self.pending_wrap = false;
            self.cursor.col = 0;
            self.cursor.row += 1;
            if self.cursor.row >= self.screen.grid.rows() {
                self.cursor.row = self.screen.grid.rows() - 1;
                self.scroll_up_fast();
            }
        }
    }

    fn put_char_fast(&mut self, c: char) {
        self.wrap_if_needed();
        let row = self.cursor.row;
        let col = self.cursor.col;
        self.screen.set_cell_style(row, col, c, self.current_style_id);
        if self.cursor.col + 1 < self.screen.grid.cols() {
            self.cursor.col += 1;
        } else {
            self.pending_wrap = true;
        }
    }

    fn line_feed_fast(&mut self) {
        self.pending_wrap = false;
        if self.cursor.row + 1 >= self.screen.grid.rows() {
            self.scroll_up_fast();
        } else {
            self.cursor.row += 1;
        }
    }

    fn scroll_up_fast(&mut self) {
        let rows = self.screen.grid.rows();
        let cols = self.screen.grid.cols();
        for r in 0..rows - 1 {
            for c in 0..cols {
                let cell = self.screen.grid.cell(r + 1, c).unwrap().clone();
                let old_id = self.screen.grid.cell(r, c).unwrap().style_id;
                self.screen.styles.release(old_id);
                self.screen.styles.use_(cell.style_id);
                *self.screen.grid.cell_mut(r, c).unwrap() = cell;
            }
        }
        // Clear the bottom row (release old refs, set default style_id=0)
        let bottom = rows - 1;
        let row_ref = self.screen.grid.row_mut(bottom).unwrap();
        if row_ref.styled {
            for c in 0..cols {
                self.screen.styles.release(row_ref.cells[c].style_id);
            }
        }
        for c in 0..cols {
            self.screen.grid.cell_mut(bottom, c).unwrap().character = ' ';
            self.screen.grid.cell_mut(bottom, c).unwrap().style_id = 0;
        }
    }
```

- [ ] **Step 7: Update `process_plain_text` — `self.grid.cols()` → `self.screen.grid.cols()`**

Update the tab and other references:
- Line 294: `self.grid.cols()` → `self.screen.grid.cols()`

- [ ] **Step 8: Update `advance_vte` — Performer now uses Screen**

```rust
    fn advance_vte(&mut self, bytes: &[u8]) {
        let mut performer = Performer {
            screen: &mut self.screen,
            cursor: &mut self.cursor,
            saved_cursor: &mut self.saved_cursor,
            current_style: &mut self.current_style,
            current_style_id: &mut self.current_style_id,
            pending_wrap: &mut self.pending_wrap,
            alt_screen: &mut self.alt_screen,
            alt_saved_cursor: &mut self.alt_saved_cursor,
            bracketed_paste: &mut self.bracketed_paste,
            pending_responses: &mut self.pending_responses,
        };
        self.parser.advance(&mut performer, bytes);
    }
```

- [ ] **Step 9: Replace `erase_display_impl` — uses screen for ref-counting**

```rust
fn erase_display_impl(screen: &mut Screen, cursor: &Cursor, mode: u16) {
    let grid = &mut screen.grid;
    let row = cursor.row;
    let col = cursor.col;
    match mode {
        0 => {
            screen.erase_range(row, row + 1, col, grid.cols());
            for r in (row + 1)..grid.rows() {
                screen.erase_range(r, r + 1, 0, grid.cols());
            }
        }
        1 => {
            for r in 0..row {
                screen.erase_range(r, r + 1, 0, grid.cols());
            }
            screen.erase_range(row, row + 1, 0, col + 1);
        }
        2 => {
            for r in 0..grid.rows() {
                screen.erase_range(r, r + 1, 0, grid.cols());
            }
        }
        _ => {}
    }
}
```

- [ ] **Step 10: Replace `erase_line_impl` — uses screen for ref-counting**

```rust
fn erase_line_impl(screen: &mut Screen, cursor: &Cursor, mode: u16) {
    let row = cursor.row;
    let col = cursor.col;
    match mode {
        0 => screen.erase_range(row, row + 1, col, screen.grid.cols()),
        1 => screen.erase_range(row, row + 1, 0, col + 1),
        2 => screen.erase_range(row, row + 1, 0, screen.grid.cols()),
        _ => {}
    }
}
```

- [ ] **Step 11: Replace `sgr_apply_impl` — operates on Style, not Cell**

```rust
fn sgr_apply_impl(current_style: &mut Style, params: &[u16]) {
    let mut i = 0;
    while i < params.len() {
        match params[i] {
            0 => *current_style = Style::default(),
            1 => current_style.attributes |= Attributes::BOLD,
            3 => current_style.attributes |= Attributes::ITALIC,
            4 => current_style.attributes |= Attributes::UNDERLINE,
            7 => current_style.attributes |= Attributes::INVERSE,
            30..=37 => {
                current_style.foreground = Color::Indexed((params[i] - 30) as u8);
            }
            38 if i + 1 < params.len() => match params[i + 1] {
                5 if i + 2 < params.len() => {
                    current_style.foreground = Color::Indexed(params[i + 2] as u8);
                    i += 2;
                }
                2 if i + 4 < params.len() => {
                    current_style.foreground =
                        Color::Rgb(params[i + 2] as u8, params[i + 3] as u8, params[i + 4] as u8);
                    i += 4;
                }
                _ => {}
            },
            39 => current_style.foreground = Color::Default,
            40..=47 => {
                current_style.background = Color::Indexed((params[i] - 40) as u8);
            }
            48 if i + 1 < params.len() => match params[i + 1] {
                5 if i + 2 < params.len() => {
                    current_style.background = Color::Indexed(params[i + 2] as u8);
                    i += 2;
                }
                2 if i + 4 < params.len() => {
                    current_style.background =
                        Color::Rgb(params[i + 2] as u8, params[i + 3] as u8, params[i + 4] as u8);
                    i += 4;
                }
                _ => {}
            },
            49 => current_style.background = Color::Default,
            _ => {}
        }
        i += 1;
    }
}
```

- [ ] **Step 12: Update `dispatch_csi_fast` to pass screen and update style_id after SGR**

Change the erase and SGR call sites in `dispatch_csi_fast`:

For `b'J'` case (line ~148):
```rust
            b'J' => {
                let mode = params.first().copied().unwrap_or(0);
                erase_display_impl(&mut self.screen, &self.cursor, mode);
                true
            }
            b'K' => {
                let mode = params.first().copied().unwrap_or(0);
                erase_line_impl(&mut self.screen, &self.cursor, mode);
                true
            }
            b'm' => {
                sgr_apply_impl(&mut self.current_style, params);
                self.current_style_id = self.screen.styles.lookup_or_insert(self.current_style.clone());
                true
            }
```

- [ ] **Step 13: Replace Performer struct and impl**

```rust
struct Performer<'a> {
    screen: &'a mut Screen,
    cursor: &'a mut Cursor,
    saved_cursor: &'a mut Cursor,
    current_style: &'a mut Style,
    current_style_id: &'a mut u16,
    pending_wrap: &'a mut bool,
    alt_screen: &'a mut Option<Screen>,
    alt_saved_cursor: &'a mut Option<Cursor>,
    bracketed_paste: &'a mut bool,
    pending_responses: &'a mut Vec<u8>,
}

fn push_response(buf: &mut Vec<u8>, response: &[u8]) {
    buf.extend_from_slice(response);
}

impl Performer<'_> {
    fn wrap_if_needed(&mut self) {
        if *self.pending_wrap {
            *self.pending_wrap = false;
            self.cursor.col = 0;
            self.cursor.row += 1;
            if self.cursor.row >= self.screen.grid.rows() {
                self.cursor.row = self.screen.grid.rows() - 1;
                self.scroll_up();
            }
        }
    }

    fn put_char(&mut self, c: char) {
        self.wrap_if_needed();
        let row = self.cursor.row;
        let col = self.cursor.col;
        self.screen.set_cell_style(row, col, c, *self.current_style_id);
        if self.cursor.col + 1 < self.screen.grid.cols() {
            self.cursor.col += 1;
        } else {
            *self.pending_wrap = true;
        }
    }

    fn line_feed(&mut self) {
        *self.pending_wrap = false;
        if self.cursor.row + 1 >= self.screen.grid.rows() {
            self.scroll_up();
        } else {
            self.cursor.row += 1;
        }
    }

    fn scroll_up(&mut self) {
        let rows = self.screen.grid.rows();
        let cols = self.screen.grid.cols();
        for r in 0..rows - 1 {
            for c in 0..cols {
                let cell = self.screen.grid.cell(r + 1, c).unwrap().clone();
                let old_id = self.screen.grid.cell(r, c).unwrap().style_id;
                self.screen.styles.release(old_id);
                self.screen.styles.use_(cell.style_id);
                *self.screen.grid.cell_mut(r, c).unwrap() = cell;
            }
        }
        let bottom = rows - 1;
        let row_ref = self.screen.grid.row_mut(bottom).unwrap();
        if row_ref.styled {
            for c in 0..cols {
                self.screen.styles.release(row_ref.cells[c].style_id);
            }
        }
        for c in 0..cols {
            self.screen.grid.cell_mut(bottom, c).unwrap().character = ' ';
            self.screen.grid.cell_mut(bottom, c).unwrap().style_id = 0;
        }
    }

    fn reset_state(&mut self) {
        let rows = self.screen.grid.rows();
        let cols = self.screen.grid.cols();
        // Release all cells in current screen before replacing
        self.screen.release_all_cells();
        *self.screen = Screen::new(rows, cols);
        *self.cursor = Cursor::default();
        *self.saved_cursor = Cursor::default();
        *self.current_style = Style::default();
        *self.current_style_id = 0;
        *self.pending_wrap = false;
        *self.alt_screen = None;
        *self.alt_saved_cursor = None;
        *self.bracketed_paste = false;
    }

    fn enter_alternate_screen(&mut self) {
        if self.alt_screen.is_some() {
            return;
        }
        *self.alt_saved_cursor = Some(self.cursor.clone());
        let rows = self.screen.grid.rows();
        let cols = self.screen.grid.cols();

        // Release all refs in current screen (will be stored in alt)
        // Note: we DON'T release because we're keeping the screen
        let fresh = Screen::new(rows, cols);
        let old_screen = std::mem::replace(self.screen, fresh);
        // Re-insert current style into fresh screen's StyleTable
        *self.current_style_id = self.screen.styles.lookup_or_insert(self.current_style.clone());
        *self.alt_screen = Some(old_screen);
        *self.cursor = Cursor::default();
        *self.pending_wrap = false;
    }

    fn leave_alternate_screen(&mut self) {
        if let Some(alt) = self.alt_screen.take() {
            // Release all cells in current (alt) screen — it's being discarded
            self.screen.release_all_cells();
            *self.screen = alt;
            // Re-insert current style into restored screen's StyleTable
            *self.current_style_id = self.screen.styles.lookup_or_insert(self.current_style.clone());
            if let Some(saved) = self.alt_saved_cursor.take() {
                *self.cursor = saved;
            }
        }
    }

    fn set_private_mode(&mut self, mode: u16, enabled: bool) {
        match mode {
            25 => self.cursor.visible = enabled,
            1049 if enabled => self.enter_alternate_screen(),
            1049 => self.leave_alternate_screen(),
            2004 => *self.bracketed_paste = enabled,
            _ => {}
        }
    }

    fn report_private_mode(&mut self, mode: u16) {
        let value = match mode {
            25 => {
                if self.cursor.visible { 1 } else { 2 }
            }
            1049 => {
                if self.alt_screen.is_some() { 1 } else { 2 }
            }
            2004 => {
                if *self.bracketed_paste { 1 } else { 2 }
            }
            _ => 2,
        };
        push_response(
            self.pending_responses,
            format!("\x1b[?{mode};{value}$y").as_bytes(),
        );
    }

    fn handle_query(&mut self, params: &[u16], intermediates: &[u8], action: char) {
        match action {
            'n' if intermediates.is_empty() => {
                let ps = params.first().copied().unwrap_or(0);
                match ps {
                    5 => push_response(self.pending_responses, b"\x1b[0n"),
                    6 => {
                        let row = self.cursor.row + 1;
                        let col = self.cursor.col + 1;
                        push_response(
                            self.pending_responses,
                            format!("\x1b[{row};{col}R").as_bytes(),
                        );
                    }
                    _ => {}
                }
            }
            'c' => match intermediates {
                [] if params.first().copied().unwrap_or(0) == 0 => {
                    push_response(self.pending_responses, b"\x1b[?1;2c")
                }
                [b'?'] => push_response(self.pending_responses, b"\x1b[?1;2c"),
                [b'>'] => push_response(self.pending_responses, b"\x1b[>1;2;3c"),
                _ => {}
            },
            't' if intermediates.is_empty() && params.first() == Some(&18) => {
                let rows = self.screen.grid.rows();
                let cols = self.screen.grid.cols();
                push_response(
                    self.pending_responses,
                    format!("\x1b[8;{rows};{cols}t").as_bytes(),
                );
            }
            'p' if intermediates == [b'?', b'$'] => {
                let mode = params.first().copied().unwrap_or(0);
                self.report_private_mode(mode);
            }
            _ => {}
        }
    }
}
```

- [ ] **Step 14: Update `vte::Perform` impl for Performer**

Update all instances where previous code accessed `self.grid` — replace with `self.screen.grid`:

In `execute`:
- Line 683: `self.grid.cols()` → `self.screen.grid.cols()`

In `csi_dispatch`:
- Line 731: `self.grid.rows()` → `self.screen.grid.rows()`
- Line 735: `self.grid.cols()` → `self.screen.grid.cols()`
- Line 744: `self.grid.rows()` → `self.screen.grid.rows()`
- Line 745: `self.grid.cols()` → `self.screen.grid.cols()`
- Line 749: `erase_display_impl(self.grid, ...)` → `erase_display_impl(self.screen, ...)`
- Line 753: `erase_line_impl(self.grid, ...)` → `erase_line_impl(self.screen, ...)`
- Line 756: `sgr_apply_impl(self.current_cell, ...)` → `sgr_apply_impl(self.current_style, ...); *self.current_style_id = self.screen.styles.lookup_or_insert(self.current_style.clone());`
- Line 762: `self.grid.rows()` → `self.screen.grid.rows()`
- Line 763: `self.grid.cols()` → `self.screen.grid.cols()`

- [ ] **Step 15: Commit**

```bash
git add crates/terminal-core/src/terminal.rs
git commit -m "refactor: migrate terminal to Screen, StyleTable, and style_id"
```

---

### Task 6: Update `frame.rs` — Renderer reads from StyleTable via Screen

**Files:**
- Modify: `crates/terminal-renderer/src/frame.rs`

- [ ] **Step 1: Update imports and resolve_cell_colors signature**

Replace the import line:
```rust
use terminal_core::{Color, Terminal};
```

And rewrite `resolve_cell_colors` to take a `Style` reference instead of `Cell`:

```rust
fn resolve_cell_colors(style: &terminal_core::Style) -> ([f32; 4], [f32; 4]) {
    let mut fg = resolve_color(&style.foreground, true);
    let mut bg = resolve_color(&style.background, false);

    if style.attributes.contains(terminal_core::Attributes::INVERSE) {
        std::mem::swap(&mut fg, &mut bg);
    }

    if style.attributes.contains(terminal_core::Attributes::BOLD) {
        fg = brighten_rgba(fg);
    }

    (fg, bg)
}
```

- [ ] **Step 2: Update `build_frame` to use style_id from Cell**

Update the loop in `build_frame` (lines 92-139). The key changes:
- Get `style` via `terminal.grid().cell().style_id` → look up in StyleTable
- Access attributes, foreground, background via `style` instead of `cell`

Replace the inner loop body:

```rust
        for &row in rows_to_process {
            for col in 0..cols {
                let cell = grid.cell(row, col).unwrap();
                let style = terminal.style(cell.style_id);
                let (fg_color, bg_color) = resolve_cell_colors(style);
                let cell_x = col as f32 * cell_w;
                let cell_y = row as f32 * cell_h;

                if bg_color != default_bg
                    || style.attributes.contains(terminal_core::Attributes::INVERSE)
                {
                    self.backgrounds.push(BackgroundInstance {
                        position: [cell_x, cell_y],
                        size: [cell_w, cell_h],
                        color: bg_color,
                    });
                }

                if cell.character != ' ' && !cell.character.is_control() {
                    let bold = style.attributes.contains(terminal_core::Attributes::BOLD);
                    let italic = style.attributes.contains(terminal_core::Attributes::ITALIC);
                    if let Ok(glyph) = self.fonts.rasterize_styled(cell.character, bold, italic) {
                        let atlas = glyph.atlas;
                        let x = cell_x + glyph.left as f32;
                        let y = cell_y + baseline - glyph.top as f32;
                        let w = atlas.width as f32;
                        let h = atlas.height as f32;

                        self.glyphs.push(GlyphInstance {
                            position: [x, y],
                            size: [w, h],
                            uv_min: [atlas.x as f32 / atlas_w, atlas.y as f32 / atlas_h],
                            uv_max: [
                                (atlas.x + atlas.width) as f32 / atlas_w,
                                (atlas.y + atlas.height) as f32 / atlas_h,
                            ],
                            color: fg_color,
                        });
                    }
                }

                if style.attributes.contains(terminal_core::Attributes::UNDERLINE) {
                    self.backgrounds.push(BackgroundInstance {
                        position: [cell_x, cell_y + cell_h - underline_height],
                        size: [cell_w, underline_height],
                        color: fg_color,
                    });
                }
            }
        }
```

- [ ] **Step 3: Add `style()` accessor to Terminal**

The renderer calls `terminal.style(cell.style_id)`. We need to add this method to Terminal.

Edit `crates/terminal-core/src/terminal.rs`, add after `grid_mut()`:

```rust
    pub fn style(&self, style_id: u16) -> &Style {
        self.screen.styles.get(style_id)
    }
```

- [ ] **Step 4: Commit**

```bash
git add crates/terminal-core/src/terminal.rs crates/terminal-renderer/src/frame.rs
git commit -m "refactor: renderer resolves colors from StyleTable via style_id"
```

---

### Task 7: Update test files

**Files:**
- Modify: `crates/terminal-core/tests/terminal_sequences.rs`
- Modify: `crates/terminal-renderer/tests/frame.rs`

- [ ] **Step 1: Update `terminal_sequences.rs`**

Replace the imports:
```rust
use terminal_core::{Attributes, Color, Terminal};
```

Update all assertions that read `cell.foreground`, `cell.background`, `cell.attributes` to go through the `StyleTable`.

For each test that accesses these fields, the pattern changes from:
```rust
assert_eq!(terminal.grid().cell(0, 0).unwrap().foreground, Color::Indexed(1));
```
to:
```rust
let style = terminal.style(terminal.grid().cell(0, 0).unwrap().style_id);
assert_eq!(style.foreground, Color::Indexed(1));
```

For attribute checks:
```rust
// before:
assert!(terminal.grid().cell(0, 0).unwrap().attributes.contains(Attributes::INVERSE));
// after:
let style = terminal.style(terminal.grid().cell(0, 0).unwrap().style_id);
assert!(style.attributes.contains(Attributes::INVERSE));
```

Specific lines to update:
- Line 1: add `Attributes` to import (already have Color, Terminal)
- Lines 14-16: `cell(0,0).foreground` → use `terminal.style(cell.style_id).foreground`
- Lines 18-20: `cell(0,1).foreground` → same pattern
- Lines 133-135: sgr_256_color_foreground assertion
- Lines 143-145: sgr_rgb_foreground assertion
- Lines 153-155: sgr_background_and_reset — use style.background
- Lines 157-159: same pattern

- [ ] **Step 2: Update `frame.rs` tests**

Replace the import:
```rust
use terminal_core::{Attributes, Terminal};
```

Update assertions that read cell.attributes directly:
- Line 28-29: inverse test
  ```rust
  let cell = terminal.grid().cell(0, 0).unwrap();
  let style = terminal.style(cell.style_id);
  assert!(style.attributes.contains(Attributes::INVERSE));
  ```
- Line 43-44: underline test — same pattern
- Line 58-59: bold test — same pattern

- [ ] **Step 3: Commit**

```bash
git add crates/terminal-core/tests/terminal_sequences.rs crates/terminal-renderer/tests/frame.rs
git commit -m "test: update tests for style_id-based Cell and StyleTable"
```

---

### Task 8: Build and test full suite

- [ ] **Step 1: Build**

```bash
cargo build 2>&1
```

Expected: No compilation errors.

If there are remaining compilation errors, fix them and commit:
- Check for any remaining `self.grid.` references in terminal.rs that weren't updated to `self.screen.grid.`
- Check for any remaining `current_cell` references

- [ ] **Step 2: Run all tests**

```bash
cargo test 2>&1
```

Expected: All tests PASS.

- [ ] **Step 3: Run benchmark**

```bash
cargo bench -p terminal-core 2>&1
```

Compare `mixed_output` benchmark against baseline.

- [ ] **Step 4: Final commit with any fixes**

```bash
git add -A
git commit -m "fix: remaining compilation errors from style_id migration"
```

---

### Task 9: Clippy and final verification

- [ ] **Step 1: Run clippy**

```bash
cargo clippy --all-targets 2>&1
```

Expected: No warnings.

- [ ] **Step 2: Verify benchmark improvement**

```bash
cargo bench -p terminal-core --bench parser 2>&1
```

- [ ] **Step 3: Tag completion**

```bash
git tag -a "opt/cell-compact" -m "Optimization #4: Cell compacto con style_id"
```
