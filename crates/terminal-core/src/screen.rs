use crate::cell::Cell;
use crate::grid::{Grid, Row};
use crate::scrollback::ScrollbackBuffer;
use crate::style::StyleTable;

pub struct Screen {
    pub grid: Grid,
    pub styles: StyleTable,
    pub scrollback: ScrollbackBuffer,
}

impl Screen {
    pub fn new(rows: usize, cols: usize) -> Self {
        Screen {
            grid: Grid::new(rows, cols),
            styles: StyleTable::new(64),
            scrollback: ScrollbackBuffer::new(10000, cols),
        }
    }

    /// Set character and style_id on a cell at (row, col), managing ref counts.
    /// Increments ref for new_style_id, decrements for old style_id.
    /// Also sets Row.styled = true if the style_id is non-zero.
    pub fn set_cell_style(&mut self, row: usize, col: usize, character: char, new_style_id: u16) {
        if let Some(r) = self.grid.row_mut(row) {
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
    }

    /// Write Cell::default() to all cells in the given range, releasing old style refs.
    /// Uses Row.styled for fast-path on rows that never had non-zero styles.
    pub fn erase_range(
        &mut self,
        start_row: usize,
        end_row: usize,
        start_col: usize,
        end_col: usize,
    ) {
        for r in start_row..end_row {
            if let Some(row) = self.grid.row_mut(r) {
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
    }

    pub fn clear_row(&mut self, row: usize) {
        let cols = self.grid.cols();
        if let Some(r) = self.grid.row_mut(row) {
            if r.styled {
                for c in 0..cols {
                    self.styles.release(r.cells[c].style_id);
                }
            }
            for c in 0..cols {
                r.cells[c] = Cell::default();
            }
            r.styled = false;
        }
    }

    /// Release refs for all cells in the screen. Used before discarding a screen
    /// (e.g., alternate screen swap) to avoid leaking style references.
    pub fn release_all_cells(&mut self) {
        for r in 0..self.grid.rows() {
            if let Some(row) = self.grid.row(r)
                && row.styled
            {
                for c in 0..self.grid.cols() {
                    self.styles.release(row.cells[c].style_id);
                }
            }
        }
    }

    /// Resize the grid, preserving scrollback and balancing style ref-counts.
    /// Overlapping cells: use_ on new + release on old = net zero.
    /// Truncated cells: release only.
    /// Excess visible rows on shrink: moved to scrollback with style refs acquired.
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
        self.scrollback.prune(&mut self.styles);
        self.grid.scroll_region_up(top, bottom, n);
        let clear_start = bottom + 1 - n;
        for r in clear_start..=bottom {
            self.clear_row(r);
        }
        self.grid.set_max_viewport(self.scrollback.total_rows());
    }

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
        self.scrollback.prune(&mut self.styles);
        self.grid.scroll_region_down(top, bottom, n);
        for r in top..top + n {
            self.clear_row(r);
        }
        self.grid.set_max_viewport(self.scrollback.total_rows());
    }

    pub fn insert_chars(&mut self, row: usize, col: usize, n: usize) {
        let cols = self.grid.cols();
        let n = n.min(cols - col);
        if n == 0 {
            return;
        }
        if let Some(r) = self.grid.row_mut(row) {
            let saved: Vec<Cell> = r.cells[col..cols - n].to_vec();
            self.erase_range(row, row + 1, col, cols);
            if let Some(r2) = self.grid.row_mut(row) {
                for (i, cell) in saved.into_iter().enumerate() {
                    let dest = col + n + i;
                    r2.cells[dest] = cell.clone();
                    self.styles.use_(cell.style_id);
                }
            }
        }
    }

    pub fn delete_chars(&mut self, row: usize, col: usize, n: usize) {
        let cols = self.grid.cols();
        let n = n.min(cols - col);
        if n == 0 {
            return;
        }
        if let Some(r) = self.grid.row_mut(row) {
            let saved: Vec<Cell> = r.cells[col + n..cols].to_vec();
            self.erase_range(row, row + 1, col, cols);
            if let Some(r2) = self.grid.row_mut(row) {
                for (i, cell) in saved.into_iter().enumerate() {
                    r2.cells[col + i] = cell.clone();
                    self.styles.use_(cell.style_id);
                }
            }
        }
    }

    pub fn erase_chars(&mut self, row: usize, col: usize, n: usize) {
        let cols = self.grid.cols();
        let n = n.min(cols - col);
        if n == 0 {
            return;
        }
        self.erase_range(row, row + 1, col, col + n);
    }
}
