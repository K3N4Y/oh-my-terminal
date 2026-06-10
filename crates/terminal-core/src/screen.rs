use crate::cell::{Cell, CellFlags};
use crate::grid::{Grid, Row};
use crate::scrollback::ScrollbackBuffer;
use crate::style::StyleTable;

pub struct Screen {
    pub grid: Grid,
    pub styles: StyleTable,
    pub scrollback: ScrollbackBuffer,
    scrollback_enabled: bool,
}

impl Screen {
    pub fn new(rows: usize, cols: usize) -> Self {
        Screen {
            grid: Grid::new(rows, cols),
            styles: StyleTable::new(64),
            scrollback: ScrollbackBuffer::new(10000, cols),
            scrollback_enabled: true,
        }
    }

    pub(crate) fn disable_scrollback(&mut self) {
        self.scrollback_enabled = false;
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
        if new_rows < old_rows && self.scrollback_enabled {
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
        if top == 0 && self.scrollback_enabled {
            // Capture only rows that leave the top of the main screen. Rows
            // discarded from a partial scroll region are not terminal history.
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
            self.grid.set_max_viewport(self.scrollback.total_rows());
        }
        self.grid.scroll_region_up(top, bottom, n);
        let clear_start = bottom + 1 - n;
        for r in clear_start..=bottom {
            self.clear_row(r);
        }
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
        self.grid.scroll_region_down(top, bottom, n);
        for r in top..top + n {
            self.clear_row(r);
        }
    }

    pub fn insert_chars(&mut self, row: usize, col: usize, n: usize) {
        let cols = self.grid.cols();
        if col >= cols {
            return;
        }
        let n = n.min(cols - col);
        if n == 0 {
            return;
        }

        // Inserting inside a wide-cell pair would split head/tail. Clear the
        // pair first; inserting before a wide head keeps the pair intact.
        if self
            .cell_flags(row, col)
            .contains(CellFlags::WIDE_SPACER_TAIL)
        {
            self.erase_wide_pair_around(row, col);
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
            self.normalize_wide_pairs_in_row(row);
        }
    }

    pub fn delete_chars(&mut self, row: usize, col: usize, n: usize) {
        let cols = self.grid.cols();
        if col >= cols {
            return;
        }
        let end = col.saturating_add(n.min(cols - col));
        let (start, end) = self.expand_wide_range(row, col, end);
        if start >= end {
            return;
        }
        if let Some(r) = self.grid.row_mut(row) {
            let saved: Vec<Cell> = r.cells[end..cols].to_vec();
            self.erase_range(row, row + 1, start, cols);
            if let Some(r2) = self.grid.row_mut(row) {
                for (i, cell) in saved.into_iter().enumerate() {
                    r2.cells[start + i] = cell.clone();
                    self.styles.use_(cell.style_id);
                }
            }
            self.normalize_wide_pairs_in_row(row);
        }
    }

    pub fn erase_chars(&mut self, row: usize, col: usize, n: usize) {
        let cols = self.grid.cols();
        if col >= cols {
            return;
        }
        let end = col.saturating_add(n.min(cols - col));
        let (start, end) = self.expand_wide_range(row, col, end);
        if start >= end {
            return;
        }
        self.erase_range(row, row + 1, start, end);
    }

    fn normalize_wide_pairs_in_row(&mut self, row: usize) {
        let cols = self.grid.cols();
        let mut col = 0;
        while col < cols {
            let flags = self.cell_flags(row, col);
            if flags.contains(CellFlags::WIDE) {
                let valid_tail = col + 1 < cols
                    && self
                        .cell_flags(row, col + 1)
                        .contains(CellFlags::WIDE_SPACER_TAIL);
                if !valid_tail {
                    self.erase_range(row, row + 1, col, col + 1);
                }
                col += 1;
            } else if flags.contains(CellFlags::WIDE_SPACER_TAIL) {
                let valid_head = col > 0 && self.cell_flags(row, col - 1).contains(CellFlags::WIDE);
                if !valid_head {
                    self.erase_range(row, row + 1, col, col + 1);
                }
            }
            col += 1;
        }
    }

    fn cell_flags(&self, row: usize, col: usize) -> CellFlags {
        self.grid
            .cell(row, col)
            .map(|cell| cell.flags)
            .unwrap_or_default()
    }

    fn erase_wide_pair_around(&mut self, row: usize, col: usize) {
        let (start, end) = self.expand_wide_range(row, col, col.saturating_add(1));
        if start < end {
            self.erase_range(row, row + 1, start, end);
        }
    }

    fn expand_wide_range(&self, row: usize, start: usize, end: usize) -> (usize, usize) {
        let cols = self.grid.cols();
        if cols == 0 || start >= cols {
            return (start, start);
        }
        let mut expanded_start = start.min(cols);
        let mut expanded_end = end.min(cols);

        let mut changed = true;
        while changed {
            changed = false;
            for c in expanded_start..expanded_end {
                let flags = self.cell_flags(row, c);
                if flags.contains(CellFlags::WIDE_SPACER_TAIL) && c > 0 && c - 1 < expanded_start {
                    expanded_start = c - 1;
                    changed = true;
                }
                if flags.contains(CellFlags::WIDE) && c + 2 > expanded_end {
                    expanded_end = (c + 2).min(cols);
                    changed = true;
                }
            }
        }

        (expanded_start, expanded_end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_row(screen: &mut Screen, row: usize, text: &str) {
        for (col, ch) in text.chars().enumerate() {
            screen.set_cell_style(row, col, ch, 0);
        }
    }

    fn screen_text(screen: &Screen) -> Vec<String> {
        (0..screen.grid.rows())
            .map(|row| {
                (0..screen.grid.cols())
                    .map(|col| screen.grid.cell(row, col).unwrap().character)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn resize_with_scrollback_disabled_does_not_add_scrollback() {
        let mut screen = Screen::new(4, 3);
        screen.disable_scrollback();
        write_row(&mut screen, 0, "111");
        write_row(&mut screen, 1, "222");
        write_row(&mut screen, 2, "333");
        write_row(&mut screen, 3, "444");

        screen.resize(2, 3);

        assert_eq!(screen.scrollback.total_rows(), 0);
        assert_eq!(screen_text(&screen), ["111", "222"]);
    }

    #[test]
    fn scroll_region_up_from_nonzero_top_does_not_add_scrollback() {
        let mut screen = Screen::new(4, 3);
        write_row(&mut screen, 0, "111");
        write_row(&mut screen, 1, "222");
        write_row(&mut screen, 2, "333");
        write_row(&mut screen, 3, "444");

        screen.scroll_region_up(1, 2, 1);

        assert_eq!(screen.scrollback.total_rows(), 0);
        assert_eq!(screen_text(&screen), ["111", "333", "   ", "444"]);
    }

    #[test]
    fn scroll_region_up_from_top_adds_scrollback() {
        let mut screen = Screen::new(3, 3);
        write_row(&mut screen, 0, "111");
        write_row(&mut screen, 1, "222");
        write_row(&mut screen, 2, "333");

        screen.scroll_region_up(0, 2, 1);

        assert_eq!(screen.scrollback.total_rows(), 1);
        assert_eq!(screen.scrollback.cell(0, 0).unwrap().character, '1');
        assert_eq!(screen_text(&screen), ["222", "333", "   "]);
    }

    #[test]
    fn scroll_region_down_does_not_add_scrollback() {
        let mut screen = Screen::new(4, 3);
        write_row(&mut screen, 0, "111");
        write_row(&mut screen, 1, "222");
        write_row(&mut screen, 2, "333");
        write_row(&mut screen, 3, "444");

        screen.scroll_region_down(1, 2, 1);

        assert_eq!(screen.scrollback.total_rows(), 0);
        assert_eq!(screen_text(&screen), ["111", "   ", "222", "444"]);
    }

    #[test]
    fn insert_line_semantics_do_not_add_scrollback() {
        let mut screen = Screen::new(4, 3);
        write_row(&mut screen, 0, "111");
        write_row(&mut screen, 1, "222");
        write_row(&mut screen, 2, "333");
        write_row(&mut screen, 3, "444");

        screen.scroll_region_down(0, 2, 1);

        assert_eq!(screen.scrollback.total_rows(), 0);
        assert_eq!(screen_text(&screen), ["   ", "111", "222", "444"]);
    }
}
