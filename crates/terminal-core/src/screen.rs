use crate::cell::{Cell, CellFlags};
use crate::grid::{GraphemeEntry, Grid, Row};
use crate::scrollback::ScrollbackBuffer;
use crate::style::StyleTable;

/// A snapshot of one row's `[left, right]` band for intra-band scrolls: the cells plus
/// the grapheme sidecar entries belonging to them.
type BandRow = (Vec<Cell>, Vec<GraphemeEntry>);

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
            // Overwriting a cell drops any grapheme cluster it previously held. The branch
            // costs nothing in the common case: the flags byte was already loaded.
            let had_cluster = cell.flags.contains(CellFlags::HAS_GRAPHEME);
            if had_cluster {
                cell.flags.remove(CellFlags::HAS_GRAPHEME);
            }
            if old_id != new_style_id {
                self.styles.release(old_id);
                self.styles.use_(new_style_id);
                cell.style_id = new_style_id;
                r.styled = true;
            }
            if had_cluster {
                r.remove_cluster_continuation(col);
            }
        }
    }

    /// Append a codepoint to the grapheme cluster whose base cell is at `(row, col)`,
    /// re-composing to NFC: when the cluster collapses to a single scalar (`e` + U+0301 →
    /// `é`) only [`Cell::character`] changes; otherwise the representative stays in the
    /// cell and the continuation codepoints go to the row's grapheme sidecar. Wide flags
    /// on the cell are preserved (appending never changes the width already occupied).
    /// Does nothing if the coordinates are out of range.
    pub fn append_grapheme(&mut self, row: usize, col: usize, mark: char) {
        use unicode_normalization::UnicodeNormalization;
        let Some(r) = self.grid.row_mut(row) else {
            return;
        };
        let Some(cell) = r.cells.get(col) else {
            return;
        };
        let had_cluster = cell.flags.contains(CellFlags::HAS_GRAPHEME);
        let mut chars: Vec<char> = Vec::with_capacity(4);
        chars.push(cell.character);
        if had_cluster && let Some(continuation) = r.cluster_continuation(col) {
            chars.extend_from_slice(continuation);
        }
        chars.push(mark);
        let composed: Vec<char> = chars.into_iter().collect::<String>().nfc().collect();
        let cell = &mut r.cells[col];
        cell.character = composed[0];
        if composed.len() == 1 {
            cell.flags.remove(CellFlags::HAS_GRAPHEME);
            if had_cluster {
                r.remove_cluster_continuation(col);
            }
        } else {
            cell.flags.insert(CellFlags::HAS_GRAPHEME);
            r.set_cluster_continuation(col, composed[1..].into());
        }
    }

    /// Write a run of printable ASCII bytes into `[col, col + bytes.len())` on `row`, all
    /// with `style_id` and no flags. This is the bulk counterpart of [`Screen::set_cell_style`]
    /// for the plain-text fast path: it marks the row dirty once and only touches the style
    /// table for cells whose style actually changes (none, for unstyled default text). The
    /// caller guarantees the bytes are narrow (width-1) ASCII and that the range fits the row;
    /// any wide-cell pairs straddling the range boundaries must be cleared beforehand.
    pub fn set_ascii_cells(&mut self, row: usize, col: usize, bytes: &[u8], style_id: u16) {
        if let Some(r) = self.grid.row_mut(row) {
            // One predictable branch per run: only rows that actually hold clusters pay
            // for sidecar cleanup (the cells' HAS_GRAPHEME flags are overwritten below).
            if !r.graphemes.is_empty() {
                r.remove_cluster_continuations_in(col, col + bytes.len());
            }
            let mut style_changed = false;
            for (k, &b) in bytes.iter().enumerate() {
                let cell = &mut r.cells[col + k];
                cell.character = b as char;
                cell.flags = CellFlags::empty();
                let old_id = cell.style_id;
                if old_id != style_id {
                    self.styles.release(old_id);
                    self.styles.use_(style_id);
                    cell.style_id = style_id;
                    style_changed = true;
                }
            }
            if style_changed {
                r.styled = true;
            }
        }
    }

    /// Bulk-write a contiguous run of `count` simple grapheme-cluster-free chars of uniform
    /// `width` (1 or 2) into `[col, col + count * width)` on `row`, all with `style_id`. The
    /// char-based counterpart of [`Screen::set_ascii_cells`] for the multibyte fast path: it
    /// resolves the row once, marks it dirty once, and only touches the style table for cells
    /// whose style actually changes. For width-2 chars each char becomes a `WIDE` head cell
    /// plus a `WIDE_SPACER_TAIL` cell.
    ///
    /// The caller guarantees: `chars` yields exactly `count` chars, each of the given `width`;
    /// none is a grapheme-cluster continuation; the full range fits the row; and any wide-cell
    /// pair straddling the range boundaries has been cleared beforehand (the interior is fully
    /// overwritten, so only the two edges could orphan a wide head/tail).
    pub fn set_run_cells(
        &mut self,
        row: usize,
        col: usize,
        chars: impl Iterator<Item = char>,
        width: usize,
        count: usize,
        style_id: u16,
    ) {
        let Some(r) = self.grid.row_mut(row) else {
            return;
        };
        let span = count * width;
        // One predictable branch per run: only rows that actually hold clusters pay for the
        // sidecar cleanup; the cells' HAS_GRAPHEME flags are overwritten below regardless.
        if !r.graphemes.is_empty() {
            r.remove_cluster_continuations_in(col, col + span);
        }
        let mut style_changed = false;
        let mut k = col;
        let (head_flags, tail_flags) = if width == 2 {
            (CellFlags::WIDE, CellFlags::WIDE_SPACER_TAIL)
        } else {
            (CellFlags::empty(), CellFlags::empty())
        };
        for c in chars {
            let cell = &mut r.cells[k];
            cell.character = c;
            cell.flags = head_flags;
            let old_id = cell.style_id;
            if old_id != style_id {
                self.styles.release(old_id);
                self.styles.use_(style_id);
                cell.style_id = style_id;
                style_changed = true;
            }
            if width == 2 {
                let tail = &mut r.cells[k + 1];
                tail.character = ' ';
                tail.flags = tail_flags;
                let old_id = tail.style_id;
                if old_id != style_id {
                    self.styles.release(old_id);
                    self.styles.use_(style_id);
                    tail.style_id = style_id;
                    style_changed = true;
                }
            }
            k += width;
        }
        if style_changed {
            r.styled = true;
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
                if !row.graphemes.is_empty() {
                    row.remove_cluster_continuations_in(start_col, end_col);
                }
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
            r.wrapped = false;
            r.prompt = crate::grid::PromptMark::None;
            r.graphemes.clear();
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
                    let cloned = row.clone_resized(new_cols, copy_cols);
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

    /// Reflow the main screen to a new size, re-wrapping soft-wrapped logical lines at the
    /// new width. Operates on the combined scrollback + grid content and returns the
    /// cursor's new `(row, col)` within the resized grid, given its old grid position.
    ///
    /// Style ref-counts are intentionally left untouched here: reflow preserves the exact
    /// multiset of styled (non-default) cells — it only drops style-0 trailing blanks and
    /// inserts style-0 padding — so the existing per-style counts stay correct. Pruning the
    /// rebuilt scrollback releases refs for the rows it evicts, which is also balanced
    /// (those cells leave the live set).
    pub fn reflow(
        &mut self,
        new_rows: usize,
        new_cols: usize,
        cursor_row: usize,
        cursor_col: usize,
    ) -> (usize, usize) {
        let old_cols = self.grid.cols();
        let old_rows = self.grid.rows();
        let sb_len = self.scrollback.total_rows();
        let cursor_combined = sb_len + cursor_row.min(old_rows.saturating_sub(1));

        // 1. Gather the combined sequence (scrollback then grid) as owned cells + wrap flags.
        //    Each cell carries its grapheme continuation (if any) so clusters survive the
        //    redistribution across rows.
        let mut combined: Vec<(Vec<FlowCell>, bool)> = Vec::with_capacity(sb_len + old_rows);
        for i in 0..sb_len {
            if let Some(row) = self.scrollback.row(i) {
                combined.push((flow_cells(row), row.wrapped));
            }
        }
        for r in 0..old_rows {
            if let Some(row) = self.grid.row(r) {
                combined.push((flow_cells(row), row.wrapped));
            }
        }

        // 2. Group into logical lines (runs joined by `wrapped`), tracking the cursor.
        let mut lines: Vec<Vec<FlowCell>> = Vec::new();
        let mut cursor_line = 0usize;
        let mut cursor_offset = 0usize;
        let mut idx = 0usize;
        while idx < combined.len() {
            let line_start = idx;
            let mut cells: Vec<FlowCell> = Vec::new();
            loop {
                let (row_cells, wrapped) = &combined[idx];
                if idx == cursor_combined {
                    cursor_line = lines.len();
                    cursor_offset =
                        (idx - line_start) * old_cols + cursor_col.min(old_cols.saturating_sub(1));
                }
                cells.extend_from_slice(row_cells);
                let terminal_row = !wrapped;
                idx += 1;
                if terminal_row || idx >= combined.len() {
                    break;
                }
            }
            // Trim trailing default blanks, but never cut before the cursor on its own line.
            let min_keep = if lines.len() == cursor_line && cursor_combined < combined.len() {
                cursor_offset
            } else {
                0
            };
            let mut end = cells.len();
            while end > min_keep && is_trimmable(&cells[end - 1].0) {
                end -= 1;
            }
            cells.truncate(end);
            lines.push(cells);
        }

        // Drop trailing empty logical lines below the cursor: they are blank screen space,
        // not scrollback history, and would otherwise push real content up into scrollback.
        while lines.len() > cursor_line + 1 && lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }

        // 3. Re-wrap each logical line at the new width.
        let mut out: Vec<Row> = Vec::new();
        let mut new_cursor = (0usize, 0usize);
        for (li, line) in lines.iter().enumerate() {
            let target = if li == cursor_line {
                Some(cursor_offset)
            } else {
                None
            };
            let base = out.len();
            let (rows, cpos) = wrap_logical_line(line, new_cols, target);
            if let Some((r, c)) = cpos {
                new_cursor = (base + r, c);
            }
            out.extend(rows);
        }
        if out.is_empty() {
            out.push(Row::new(new_cols));
        }

        // 4. Redistribute into a fresh scrollback + grid. Content that doesn't fit in the
        //    grid is bottom-aligned (recent lines stay visible); a short buffer is
        //    top-aligned with blank padding below, matching a fresh screen.
        let total = out.len();
        let (grid_start, cursor_grid_row) = if total <= new_rows {
            (0usize, new_cursor.0.min(new_rows.saturating_sub(1)))
        } else {
            let start = total - new_rows;
            (start, new_cursor.0.saturating_sub(start).min(new_rows - 1))
        };

        let mut new_sb = ScrollbackBuffer::new(self.scrollback.max_rows(), new_cols);
        let mut grid_rows: Vec<Row> = Vec::with_capacity(new_rows);
        for (i, row) in out.into_iter().enumerate() {
            if i < grid_start {
                new_sb.push_row(row);
            } else {
                grid_rows.push(row);
            }
        }
        while grid_rows.len() < new_rows {
            grid_rows.push(Row::new(new_cols));
        }

        new_sb.prune(&mut self.styles);
        self.scrollback = new_sb;
        self.grid.install_rows(grid_rows, new_cols);
        self.grid.set_max_viewport(self.scrollback.total_rows());

        (
            cursor_grid_row,
            new_cursor.1.min(new_cols.saturating_sub(1)),
        )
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
            // Capture rows that leave the top of the main screen. Rows discarded
            // from a partial scroll region are not terminal history.
            //
            // Move each leaving row's buffer straight into scrollback instead of
            // cloning it, swapping in a fresh blank row. This transfers the row's
            // style refs with it (no per-cell use_/release churn) and avoids the
            // full-row memcpy. The blank rows then rotate down to the bottom of the
            // region, so they need no separate clear pass — they are born clear.
            let cols = self.grid.cols();
            for r in top..top + n {
                if let Some(slot) = self.grid.row_mut(r) {
                    let leaving = std::mem::replace(slot, Row::new(cols));
                    self.scrollback.push_row(leaving);
                }
            }
            self.scrollback.prune(&mut self.styles);
            self.grid.set_max_viewport(self.scrollback.total_rows());
            self.grid.scroll_region_up(top, bottom, n);
            return;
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

    /// Scroll a region up by `n` lines within the column band `[left, right]`.
    /// A full-width band delegates to the scrollback-aware row-rotation path;
    /// a narrower band (active left/right margins) shifts cells within the band
    /// and never feeds scrollback (partial-width content is not history).
    pub fn scroll_region_up_within(
        &mut self,
        top: usize,
        bottom: usize,
        left: usize,
        right: usize,
        n: usize,
    ) {
        let cols = self.grid.cols();
        if left == 0 && right + 1 >= cols {
            self.scroll_region_up(top, bottom, n);
            return;
        }
        if top > bottom || right < left || right >= cols {
            return;
        }
        let n = n.min(bottom + 1 - top);
        if n == 0 {
            return;
        }
        let band: Vec<BandRow> = ((top + n)..=bottom)
            .map(|r| self.band_row(r, left, right))
            .collect();
        for (idx, dst) in (top..=(bottom - n)).enumerate() {
            self.write_cell_band(dst, left, &band[idx]);
        }
        for r in (bottom + 1 - n)..=bottom {
            self.erase_range(r, r + 1, left, right + 1);
        }
    }

    /// Mirror of [`Screen::scroll_region_up_within`] for downward scrolling.
    pub fn scroll_region_down_within(
        &mut self,
        top: usize,
        bottom: usize,
        left: usize,
        right: usize,
        n: usize,
    ) {
        let cols = self.grid.cols();
        if left == 0 && right + 1 >= cols {
            self.scroll_region_down(top, bottom, n);
            return;
        }
        if top > bottom || right < left || right >= cols {
            return;
        }
        let n = n.min(bottom + 1 - top);
        if n == 0 {
            return;
        }
        let band: Vec<BandRow> = (top..=(bottom - n))
            .map(|r| self.band_row(r, left, right))
            .collect();
        for (idx, dst) in ((top + n)..=bottom).enumerate() {
            self.write_cell_band(dst, left, &band[idx]);
        }
        for r in top..(top + n) {
            self.erase_range(r, r + 1, left, right + 1);
        }
    }

    /// Snapshot the `[left, right]` band of a row for an intra-band vertical move:
    /// its cells plus the grapheme sidecar entries whose base column lies in the band.
    fn band_row(&self, row: usize, left: usize, right: usize) -> BandRow {
        self.grid
            .row(row)
            .map(|r| {
                let graphemes = if r.graphemes.is_empty() {
                    Vec::new()
                } else {
                    r.graphemes
                        .iter()
                        .filter(|(c, _)| (left..=right).contains(&(*c as usize)))
                        .cloned()
                        .collect()
                };
                (r.cells[left..=right].to_vec(), graphemes)
            })
            .unwrap_or_default()
    }

    /// Replace a row's `[left, left + cells.len())` band with `cells`, balancing
    /// style ref-counts: old cells are released by `erase_range`, the cloned
    /// cells re-acquire their refs. The band's grapheme sidecar entries (same
    /// columns, vertical move) are re-attached after the erase dropped the old ones.
    fn write_cell_band(&mut self, row: usize, left: usize, (cells, graphemes): &BandRow) {
        if cells.is_empty() {
            return;
        }
        self.erase_range(row, row + 1, left, left + cells.len());
        if let Some(r) = self.grid.row_mut(row) {
            r.styled = true;
            for (i, cell) in cells.iter().enumerate() {
                r.cells[left + i] = cell.clone();
            }
            r.graphemes.extend_from_slice(graphemes);
        }
        for cell in cells {
            self.styles.use_(cell.style_id);
        }
    }

    /// Insert `n` blank cells at `col`, shifting the band `[col, right]` to the
    /// right. Cells beyond `right` (the right margin) are left untouched.
    pub fn insert_chars(&mut self, row: usize, col: usize, n: usize, right: usize) {
        let cols = self.grid.cols();
        let end = (right + 1).min(cols);
        if col >= end {
            return;
        }
        let n = n.min(end - col);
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
            let saved: Vec<Cell> = r.cells[col..end - n].to_vec();
            // Sidecar entries riding along with the shifted cells move right by `n`;
            // the ones pushed past the right margin are dropped with their cells.
            let moved: Vec<GraphemeEntry> = if r.graphemes.is_empty() {
                Vec::new()
            } else {
                r.graphemes
                    .iter()
                    .filter(|(c, _)| (col..end - n).contains(&(*c as usize)))
                    .map(|(c, g)| ((*c as usize + n) as u16, g.clone()))
                    .collect()
            };
            self.erase_range(row, row + 1, col, end);
            if let Some(r2) = self.grid.row_mut(row) {
                for (i, cell) in saved.into_iter().enumerate() {
                    let dest = col + n + i;
                    r2.cells[dest] = cell.clone();
                    self.styles.use_(cell.style_id);
                }
                r2.graphemes.extend(moved);
            }
            self.normalize_wide_pairs_in_row(row);
        }
    }

    /// Delete `n` cells at `col`, shifting the band `[col, right]` left and
    /// filling the vacated cells at the right margin. Cells beyond `right` are
    /// left untouched.
    pub fn delete_chars(&mut self, row: usize, col: usize, n: usize, right: usize) {
        let cols = self.grid.cols();
        let region_end = (right + 1).min(cols);
        if col >= region_end {
            return;
        }
        let raw_end = col.saturating_add(n.min(region_end - col));
        let (start, end) = self.expand_wide_range(row, col, raw_end);
        let end = end.min(region_end);
        if start >= end {
            return;
        }
        if let Some(r) = self.grid.row_mut(row) {
            let saved: Vec<Cell> = r.cells[end..region_end].to_vec();
            // Sidecar entries of the cells shifting left move with them; entries in the
            // deleted range are dropped by the erase below.
            let shift = end - start;
            let moved: Vec<GraphemeEntry> = if r.graphemes.is_empty() {
                Vec::new()
            } else {
                r.graphemes
                    .iter()
                    .filter(|(c, _)| (end..region_end).contains(&(*c as usize)))
                    .map(|(c, g)| ((*c as usize - shift) as u16, g.clone()))
                    .collect()
            };
            self.erase_range(row, row + 1, start, region_end);
            if let Some(r2) = self.grid.row_mut(row) {
                for (i, cell) in saved.into_iter().enumerate() {
                    r2.cells[start + i] = cell.clone();
                    self.styles.use_(cell.style_id);
                }
                r2.graphemes.extend(moved);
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
            let scan_start = expanded_start;
            let scan_end = expanded_end;
            let mut c = scan_start;
            while c < scan_end {
                let flags = self.cell_flags(row, c);
                if flags.contains(CellFlags::WIDE_SPACER_TAIL) && c > 0 && c - 1 < expanded_start {
                    expanded_start = c - 1;
                    changed = true;
                }
                if flags.contains(CellFlags::WIDE) && c + 2 > expanded_end {
                    expanded_end = (c + 2).min(cols);
                    changed = true;
                }
                c += 1;
            }
        }

        (expanded_start, expanded_end)
    }
}

/// A cell is "trimmable" trailing padding only if it is a plain default space: a literal
/// space, the default style, and no wide-cell flags. Styled or flagged blanks are content
/// and must be preserved through reflow (both visually and for ref-count balance).
fn is_trimmable(cell: &Cell) -> bool {
    cell.character == ' ' && cell.style_id == 0 && cell.flags.is_empty()
}

/// One reflow-in-flight cell: the cell itself plus the grapheme continuation that rides
/// with it (normally stored in the row's sidecar, carried inline while cells migrate
/// between rows). Only used on the cold reflow path.
type FlowCell = (Cell, Option<Box<[char]>>);

/// Snapshot a row's cells as [`FlowCell`]s, attaching each sidecar continuation to its cell.
fn flow_cells(row: &Row) -> Vec<FlowCell> {
    let mut cells: Vec<FlowCell> = row.cells.iter().map(|c| (c.clone(), None)).collect();
    for (col, g) in &row.graphemes {
        if let Some(fc) = cells.get_mut(*col as usize) {
            fc.1 = Some(g.clone());
        }
    }
    cells
}

/// Re-wrap one logical line's `cells` into rows of `new_cols`, marking every row but the
/// last as `wrapped`. When `cursor_offset` is given, also returns the `(row, col)` within
/// the produced rows where that source-cell offset lands.
fn wrap_logical_line(
    cells: &[FlowCell],
    new_cols: usize,
    cursor_offset: Option<usize>,
) -> (Vec<Row>, Option<(usize, usize)>) {
    let mut rows: Vec<Row> = Vec::new();
    let mut cur: Vec<FlowCell> = Vec::with_capacity(new_cols);
    let mut cursor_pos: Option<(usize, usize)> = None;
    let mut consumed = 0usize;

    let mut i = 0;
    while i < cells.len() {
        if cursor_offset == Some(consumed) && cursor_pos.is_none() {
            cursor_pos = Some((rows.len(), cur.len()));
        }
        // Never split a wide-char pair across the wrap boundary: pad the last column and
        // start the pair on the next row instead. Guarded by new_cols >= 2 so a degenerate
        // 1-column resize falls through and places cells sequentially (no infinite loop).
        if new_cols >= 2 && cur.len() == new_cols - 1 && cells[i].0.flags.contains(CellFlags::WIDE)
        {
            cur.push((Cell::default(), None));
            push_filled_row(&mut rows, &mut cur, new_cols);
            continue;
        }
        cur.push(cells[i].clone());
        consumed += 1;
        i += 1;
        if cur.len() == new_cols {
            push_filled_row(&mut rows, &mut cur, new_cols);
        }
    }
    if cursor_offset == Some(consumed) && cursor_pos.is_none() {
        cursor_pos = Some((rows.len(), cur.len()));
    }
    if !cur.is_empty() {
        push_filled_row(&mut rows, &mut cur, new_cols);
    }
    if rows.is_empty() {
        rows.push(Row::new(new_cols));
    }
    let last = rows.len() - 1;
    for (k, row) in rows.iter_mut().enumerate() {
        row.wrapped = k != last;
    }
    let cursor_pos = cursor_pos.map(|(r, c)| (r.min(rows.len() - 1), c.min(new_cols - 1)));
    (rows, cursor_pos)
}

/// Move the accumulated `cur` cells into a fresh `new_cols`-wide row (padding the tail with
/// defaults) and push it onto `rows`, leaving `cur` empty. Grapheme continuations carried
/// by the cells land back in the new row's sidecar at their new columns.
fn push_filled_row(rows: &mut Vec<Row>, cur: &mut Vec<FlowCell>, new_cols: usize) {
    let mut row = Row::new(new_cols);
    for (c, (cell, cluster)) in cur.drain(..).enumerate() {
        row.cells[c] = cell;
        if let Some(g) = cluster {
            row.graphemes.push((c as u16, g));
        }
    }
    rows.push(row);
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
