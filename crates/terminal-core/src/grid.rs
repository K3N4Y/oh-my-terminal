use crate::cell::Cell;

pub struct Row {
    pub cells: Vec<Cell>,
    pub styled: bool,
    /// True when this row was soft-wrapped: its content continues on the next row
    /// because text overflowed the right edge (autowrap), rather than ending with an
    /// explicit line break. Used by reflow to re-join logical lines on resize.
    pub wrapped: bool,
}

impl Row {
    pub fn new(cols: usize) -> Self {
        Row {
            cells: vec![Cell::default(); cols],
            styled: false,
            wrapped: false,
        }
    }
}

pub struct Grid {
    rows: Vec<Row>,
    cols: usize,
    dirty: Vec<bool>,
    viewport_offset: usize,
    max_viewport_offset: usize,
    needs_auto_scroll: bool,
}

impl Grid {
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
        #[allow(clippy::manual_inspect)]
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
            new_row.wrapped = self.rows[r].wrapped;
            new_rows_vec.push(new_row);
        }
        for _ in copy_rows..new_rows {
            new_rows_vec.push(Row::new(new_cols));
        }

        self.rows = new_rows_vec;
        self.cols = new_cols;
        self.dirty = vec![true; new_rows];
    }

    /// Replace all rows wholesale (used by reflow). Resets the column count, marks every
    /// row dirty, and snaps the viewport back to the bottom. The caller is responsible for
    /// updating the max viewport offset afterwards.
    pub fn install_rows(&mut self, rows: Vec<Row>, cols: usize) {
        let n = rows.len();
        self.rows = rows;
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
            self.rows.swap(a, b);
            self.dirty[a] = true;
            self.dirty[b] = true;
        }
    }

    pub fn rotate_rows_left(&mut self, count: usize) {
        self.rows.rotate_left(count);
        for d in &mut self.dirty {
            *d = true;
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
