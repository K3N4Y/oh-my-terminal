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
