use crate::cell::Cell;

/// Grapheme-cluster sidecar entry: the continuation codepoints (everything after the
/// base, which stays in `Cell::character`) of the cluster at a given column.
pub type GraphemeEntry = (u16, Box<[char]>);

/// Semantic shell-prompt mark for a row, set from OSC 133 (FinalTerm/iTerm2) sequences.
/// It rides with the row into scrollback (exactly like [`Row::wrapped`]), so prompt
/// navigation keeps working across history. It is **best-effort**: a width-changing resize
/// reflow rebuilds rows from scratch and drops these marks (jump-to-prompt simply finds
/// nothing until the shell prints the next prompt).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PromptMark {
    /// No semantic mark — the common case.
    #[default]
    None,
    /// Row begins a shell prompt (`OSC 133 ; A`). The jump-to-prompt navigation target.
    Prompt,
    /// Row begins command output (`OSC 133 ; C`).
    Output,
}

pub struct Row {
    pub cells: Vec<Cell>,
    pub styled: bool,
    /// True when this row was soft-wrapped: its content continues on the next row
    /// because text overflowed the right edge (autowrap), rather than ending with an
    /// explicit line break. Used by reflow to re-join logical lines on resize.
    pub wrapped: bool,
    /// Semantic prompt mark (OSC 133). [`PromptMark::None`] for the overwhelming majority
    /// of rows; set only on the row where a shell prompt or command output begins.
    pub prompt: PromptMark,
    /// Continuation codepoints of multi-codepoint grapheme clusters on this row, keyed by
    /// column (Ghostty's page-level grapheme map, adapted to rows). Empty — and unallocated —
    /// for the overwhelmingly common case of a row with no clusters; entries are few, so a
    /// linear scan beats any map. A cell has an entry here iff its flags contain
    /// [`crate::cell::CellFlags::HAS_GRAPHEME`]; hot paths branch on that flag (or on
    /// `graphemes.is_empty()` for row-wide ops) before touching this.
    pub graphemes: Vec<GraphemeEntry>,
}

impl Row {
    pub fn new(cols: usize) -> Self {
        Row {
            cells: vec![Cell::default(); cols],
            styled: false,
            wrapped: false,
            prompt: PromptMark::None,
            graphemes: Vec::new(),
        }
    }

    /// Continuation codepoints of the cluster whose base cell is at `col`, if any.
    pub fn cluster_continuation(&self, col: usize) -> Option<&[char]> {
        self.graphemes
            .iter()
            .find(|(c, _)| *c as usize == col)
            .map(|(_, g)| &**g)
    }

    /// Set (replace or insert) the continuation codepoints for the cluster at `col`.
    pub fn set_cluster_continuation(&mut self, col: usize, continuation: Box<[char]>) {
        match self.graphemes.iter_mut().find(|(c, _)| *c as usize == col) {
            Some(entry) => entry.1 = continuation,
            None => self.graphemes.push((col as u16, continuation)),
        }
    }

    /// Drop the sidecar entry for `col`, if present.
    pub fn remove_cluster_continuation(&mut self, col: usize) {
        self.graphemes.retain(|(c, _)| *c as usize != col);
    }

    /// Drop every sidecar entry whose column falls in `[start, end)`. Callers on hot
    /// paths should guard with `!self.graphemes.is_empty()`.
    pub fn remove_cluster_continuations_in(&mut self, start: usize, end: usize) {
        self.graphemes
            .retain(|(c, _)| !(start..end).contains(&(*c as usize)));
    }

    /// Clone this row at a new width: the first `copy_cols` cells are copied, the rest
    /// (if any) are default-blank, and only sidecar entries within `copy_cols` survive.
    pub fn clone_resized(&self, new_cols: usize, copy_cols: usize) -> Row {
        let mut new_row = Row::new(new_cols);
        new_row.cells[..copy_cols].clone_from_slice(&self.cells[..copy_cols]);
        new_row.styled = self.styled;
        new_row.wrapped = self.wrapped;
        new_row.prompt = self.prompt;
        if !self.graphemes.is_empty() {
            new_row.graphemes = self
                .graphemes
                .iter()
                .filter(|(c, _)| (*c as usize) < copy_cols)
                .cloned()
                .collect();
        }
        new_row
    }
}

/// Row storage is a ring buffer: logical row `i` (0 = top of the screen) lives at
/// physical slot `(start + i) % rows.len()`. A full-grid scroll is then a bump of
/// `start` instead of a `rotate_left` over every row. All public APIs take and
/// yield LOGICAL indices; only this module knows about physical slots.
pub struct Grid {
    rows: Vec<Row>,
    /// Physical index of logical row 0.
    start: usize,
    cols: usize,
    /// Dirty flags, indexed LOGICALLY (flag i refers to the row currently shown
    /// at logical position i, not to a physical slot).
    dirty: Vec<bool>,
    viewport_offset: usize,
    max_viewport_offset: usize,
    needs_auto_scroll: bool,
}

impl Grid {
    pub fn new(rows: usize, cols: usize) -> Self {
        Grid {
            rows: (0..rows).map(|_| Row::new(cols)).collect(),
            start: 0,
            cols,
            dirty: vec![true; rows],
            viewport_offset: 0,
            max_viewport_offset: 0,
            needs_auto_scroll: false,
        }
    }

    /// Map a logical row index (`< self.rows.len()`) to its physical slot.
    /// Conditional subtract instead of `%`: no division on the hot path.
    ///
    /// INVARIANT: `self.start < self.rows.len()` whenever `rows` is non-empty
    /// (`start` is only ever assigned 0 or a value reduced mod `rows.len()`),
    /// so for `logical < rows.len()` the result is `< rows.len()`. The accessors
    /// below rely on this for their unchecked physical-slot lookups.
    #[inline(always)]
    fn phys(&self, logical: usize) -> usize {
        let i = self.start + logical;
        let len = self.rows.len();
        if i >= len { i - len } else { i }
    }

    /// Shared body of [`Grid::row`]/[`Grid::cell`]: logical-to-physical lookup
    /// without the redundant bounds check the safe indexing would re-do.
    #[inline(always)]
    fn row_at(&self, row: usize) -> &Row {
        debug_assert!(row < self.rows.len());
        let p = self.phys(row);
        // SAFETY: caller checked `row < rows.len()`; by the `phys` invariant
        // `p < rows.len()`.
        unsafe { self.rows.get_unchecked(p) }
    }

    /// Mutable counterpart of [`Grid::row_at`]. Does NOT mark the row dirty.
    #[inline(always)]
    fn row_at_mut(&mut self, row: usize) -> &mut Row {
        debug_assert!(row < self.rows.len());
        let p = self.phys(row);
        // SAFETY: caller checked `row < rows.len()`; by the `phys` invariant
        // `p < rows.len()`.
        unsafe { self.rows.get_unchecked_mut(p) }
    }

    /// Rotate physical storage so logical index 0 sits at slot 0 again. O(rows),
    /// only used on the cold paths (partial-region scrolls, swap) where slice
    /// operations need a contiguous logical view. Logical content is unchanged,
    /// so dirty flags are untouched.
    fn make_contiguous(&mut self) {
        if self.start != 0 {
            self.rows.rotate_left(self.start);
            self.start = 0;
        }
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&Cell> {
        if row < self.rows.len() && col < self.cols {
            Some(&self.row_at(row).cells[col])
        } else {
            None
        }
    }

    pub fn cell_mut(&mut self, row: usize, col: usize) -> Option<&mut Cell> {
        if row < self.rows.len() && col < self.cols {
            self.dirty[row] = true;
            Some(&mut self.row_at_mut(row).cells[col])
        } else {
            None
        }
    }

    pub fn row(&self, row: usize) -> Option<&Row> {
        if row < self.rows.len() {
            Some(self.row_at(row))
        } else {
            None
        }
    }

    pub fn row_mut(&mut self, row: usize) -> Option<&mut Row> {
        if row < self.rows.len() {
            self.dirty[row] = true;
            Some(self.row_at_mut(row))
        } else {
            None
        }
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
            let src = &self.rows[self.phys(r)];
            new_rows_vec.push(src.clone_resized(new_cols, copy_cols));
        }
        for _ in copy_rows..new_rows {
            new_rows_vec.push(Row::new(new_cols));
        }

        self.rows = new_rows_vec;
        self.start = 0;
        self.cols = new_cols;
        self.dirty = vec![true; new_rows];
    }

    /// Replace all rows wholesale (used by reflow). Resets the column count, marks every
    /// row dirty, and snaps the viewport back to the bottom. The caller is responsible for
    /// updating the max viewport offset afterwards.
    pub fn install_rows(&mut self, rows: Vec<Row>, cols: usize) {
        let n = rows.len();
        self.rows = rows;
        self.start = 0;
        self.cols = cols;
        self.dirty = vec![true; n];
        self.viewport_offset = 0;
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

    pub fn swap_rows(&mut self, a: usize, b: usize) {
        if a < self.rows.len() && b < self.rows.len() {
            let (pa, pb) = (self.phys(a), self.phys(b));
            self.rows.swap(pa, pb);
            self.dirty[a] = true;
            self.dirty[b] = true;
        }
    }

    pub fn scroll_region_up(&mut self, top: usize, bottom: usize, n: usize) {
        if top > bottom {
            return;
        }
        let region_size = bottom + 1 - top;
        let n = n.min(region_size);
        if n == 0 || top >= self.rows.len() || bottom >= self.rows.len() {
            return;
        }
        let len = self.rows.len();
        if top == 0 && bottom == len - 1 {
            // Full-viewport scroll (the hot path): bump the ring head. The rows that
            // logically leave the top reappear at the bottom; callers either blanked
            // them beforehand (scrollback capture swaps in fresh rows) or clear them
            // right after (Screen::scroll_region_up's clear pass).
            self.start += n;
            if self.start >= len {
                self.start -= len;
            }
            for d in &mut self.dirty {
                *d = true;
            }
            return;
        }
        // Partial region (DECSTBM margins): not the hot path. Make the storage
        // contiguous so the logical region is a physical slice, then rotate it.
        self.make_contiguous();
        self.rows[top..=bottom].rotate_left(n);
        for d in &mut self.dirty[top..=bottom] {
            *d = true;
        }
    }

    pub fn scroll_region_down(&mut self, top: usize, bottom: usize, n: usize) {
        if top > bottom {
            return;
        }
        let region_size = bottom + 1 - top;
        let n = n.min(region_size);
        if n == 0 || top >= self.rows.len() || bottom >= self.rows.len() {
            return;
        }
        let len = self.rows.len();
        if top == 0 && bottom == len - 1 {
            // Full-viewport reverse scroll: bump the ring head backwards.
            self.start += len - n;
            if self.start >= len {
                self.start -= len;
            }
            for d in &mut self.dirty {
                *d = true;
            }
            return;
        }
        self.make_contiguous();
        self.rows[top..=bottom].rotate_right(n);
        for d in &mut self.dirty[top..=bottom] {
            *d = true;
        }
    }

    pub fn viewport_offset(&self) -> usize {
        self.viewport_offset
    }

    pub fn set_max_viewport(&mut self, max: usize) {
        self.max_viewport_offset = max;
        // Re-clamp the current offset: when scrollback is pruned the new max can drop
        // below where the viewport was scrolled to. Without this the renderer would map
        // visible rows past the end of history (silently showing the wrong rows).
        if self.viewport_offset > max {
            self.viewport_offset = max;
            for d in &mut self.dirty {
                *d = true;
            }
        }
    }

    pub fn scroll_viewport(&mut self, delta: isize) {
        if delta > 0 {
            self.viewport_offset =
                (self.viewport_offset + delta as usize).min(self.max_viewport_offset);
        } else {
            self.viewport_offset = self.viewport_offset.saturating_sub((-delta) as usize);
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

    /// Total logical rows: scrollback + visible
    pub fn total_rows(&self, scrollback_rows: usize) -> usize {
        scrollback_rows + self.rows.len()
    }

    /// Map a logical row index to a visible row index, or None if it falls in scrollback.
    pub fn logical_to_visible(&self, logical_row: usize, scrollback_rows: usize) -> Option<usize> {
        if logical_row < scrollback_rows {
            None
        } else {
            let vis_idx = logical_row - scrollback_rows;
            if vis_idx < self.rows.len() {
                Some(vis_idx)
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::cell::Cell;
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
    fn shrinking_max_viewport_clamps_current_offset() {
        let mut grid = Grid::new(24, 80);
        grid.set_max_viewport(100);
        grid.scroll_viewport(50);
        assert_eq!(grid.viewport_offset(), 50);
        // Scrollback pruned: new max drops below the current offset.
        grid.set_max_viewport(30);
        assert_eq!(grid.viewport_offset(), 30);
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

    /// Stamp each row's first cell with a marker character.
    fn stamp(grid: &mut Grid, markers: &[char]) {
        for (r, &m) in markers.iter().enumerate() {
            grid.cell_mut(r, 0).unwrap().character = m;
        }
    }

    fn col0(grid: &Grid) -> Vec<char> {
        (0..grid.rows())
            .map(|r| grid.cell(r, 0).unwrap().character)
            .collect()
    }

    #[test]
    fn full_grid_scroll_up_wraps_ring_and_keeps_logical_order() {
        let mut grid = Grid::new(4, 2);
        stamp(&mut grid, &['A', 'B', 'C', 'D']);
        grid.scroll_region_up(0, 3, 1);
        assert_eq!(col0(&grid), vec!['B', 'C', 'D', 'A']);
        grid.scroll_region_up(0, 3, 2);
        assert_eq!(col0(&grid), vec!['D', 'A', 'B', 'C']);
        // Logical writes land on the right ring slots after wrapping.
        grid.cell_mut(3, 0).unwrap().character = 'Z';
        assert_eq!(col0(&grid), vec!['D', 'A', 'B', 'Z']);
    }

    #[test]
    fn repeated_scrolls_wrap_the_ring_multiple_times() {
        let mut grid = Grid::new(3, 1);
        stamp(&mut grid, &['A', 'B', 'C']);
        for _ in 0..7 {
            grid.scroll_region_up(0, 2, 1);
        }
        // 7 % 3 == 1: one net rotation.
        assert_eq!(col0(&grid), vec!['B', 'C', 'A']);
    }

    #[test]
    fn full_grid_scroll_down_reverses_scroll_up() {
        let mut grid = Grid::new(4, 1);
        stamp(&mut grid, &['A', 'B', 'C', 'D']);
        grid.scroll_region_down(0, 3, 1);
        assert_eq!(col0(&grid), vec!['D', 'A', 'B', 'C']);
        grid.scroll_region_up(0, 3, 1);
        assert_eq!(col0(&grid), vec!['A', 'B', 'C', 'D']);
    }

    #[test]
    fn partial_region_scroll_with_nonzero_start() {
        let mut grid = Grid::new(4, 1);
        stamp(&mut grid, &['A', 'B', 'C', 'D']);
        // Wrap the ring first so the partial scroll has to handle start != 0.
        grid.scroll_region_up(0, 3, 3);
        assert_eq!(col0(&grid), vec!['D', 'A', 'B', 'C']);
        grid.scroll_region_up(1, 2, 1);
        assert_eq!(col0(&grid), vec!['D', 'B', 'A', 'C']);
        grid.scroll_region_down(1, 2, 1);
        assert_eq!(col0(&grid), vec!['D', 'A', 'B', 'C']);
    }

    #[test]
    fn swap_rows_respects_ring_mapping() {
        let mut grid = Grid::new(3, 1);
        stamp(&mut grid, &['A', 'B', 'C']);
        grid.scroll_region_up(0, 2, 1);
        grid.swap_rows(0, 2);
        assert_eq!(col0(&grid), vec!['A', 'C', 'B']);
    }

    #[test]
    fn resize_resets_ring_and_preserves_logical_content() {
        let mut grid = Grid::new(3, 2);
        stamp(&mut grid, &['A', 'B', 'C']);
        grid.scroll_region_up(0, 2, 2);
        assert_eq!(col0(&grid), vec!['C', 'A', 'B']);
        grid.resize(4, 2);
        assert_eq!(&col0(&grid)[..3], ['C', 'A', 'B']);
        assert_eq!(
            grid.cell(3, 0).unwrap().character,
            Cell::default().character
        );
    }

    #[test]
    fn dirty_rows_are_logical_after_ring_wrap() {
        let mut grid = Grid::new(4, 1);
        grid.scroll_region_up(0, 3, 3); // start is now 3
        grid.clear_dirty();
        grid.cell_mut(1, 0).unwrap().character = 'X';
        assert_eq!(grid.dirty_rows().collect::<Vec<_>>(), vec![1]);
        grid.clear_dirty();
        grid.row_mut(3).unwrap().wrapped = true;
        assert_eq!(grid.dirty_rows().collect::<Vec<_>>(), vec![3]);
    }

    #[test]
    fn full_grid_scroll_marks_all_rows_dirty() {
        let mut grid = Grid::new(4, 1);
        grid.clear_dirty();
        grid.scroll_region_up(0, 3, 1);
        assert_eq!(grid.dirty_rows().count(), 4);
        grid.clear_dirty();
        grid.scroll_region_down(0, 3, 1);
        assert_eq!(grid.dirty_rows().count(), 4);
    }

    #[test]
    fn partial_region_scroll_marks_only_region_dirty() {
        let mut grid = Grid::new(4, 1);
        grid.scroll_region_up(0, 3, 1); // wrap the ring first
        grid.clear_dirty();
        grid.scroll_region_up(1, 2, 1);
        assert_eq!(grid.dirty_rows().collect::<Vec<_>>(), vec![1, 2]);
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
}
