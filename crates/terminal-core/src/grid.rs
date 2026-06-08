use crate::cell::Cell;

pub struct Grid {
    cells: Vec<Cell>,
    rows: usize,
    cols: usize,
    dirty: Vec<bool>,
}

impl Grid {
    pub fn new(rows: usize, cols: usize) -> Self {
        let mut cells = Vec::with_capacity(rows * cols);
        cells.resize_with(rows * cols, Cell::default);
        Grid {
            cells,
            rows,
            cols,
            dirty: vec![true; rows],
        }
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&Cell> {
        if row < self.rows && col < self.cols {
            Some(&self.cells[row * self.cols + col])
        } else {
            None
        }
    }

    pub fn cell_mut(&mut self, row: usize, col: usize) -> Option<&mut Cell> {
        if row < self.rows && col < self.cols {
            self.dirty[row] = true;
            Some(&mut self.cells[row * self.cols + col])
        } else {
            None
        }
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn resize(&mut self, new_rows: usize, new_cols: usize) {
        let mut new_cells = Vec::with_capacity(new_rows * new_cols);
        new_cells.resize_with(new_rows * new_cols, Cell::default);

        let copy_rows = self.rows.min(new_rows);
        let copy_cols = self.cols.min(new_cols);

        for r in 0..copy_rows {
            for c in 0..copy_cols {
                new_cells[r * new_cols + c] = self.cells[r * self.cols + c].clone();
            }
        }

        self.cells = new_cells;
        self.rows = new_rows;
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

    proptest::proptest! {
        #[test]
        fn all_valid_coordinates_remain_addressable(rows in 1usize..100, cols in 1usize..200) {
            let grid = Grid::new(rows, cols);
            proptest::prop_assert!(grid.cell(rows - 1, cols - 1).is_some());
            proptest::prop_assert!(grid.cell(rows, cols).is_none());
        }
    }
}
