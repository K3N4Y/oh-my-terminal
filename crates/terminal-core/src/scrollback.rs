use crate::cell::Cell;
use crate::grid::Row;
use crate::style::StyleTable;

const PAGE_ROWS: usize = 256;

/// Upper bound on recycled rows held in a [`prune`](ScrollbackBuffer::prune) pool. A couple
/// pages worth is plenty to absorb scroll churn without letting the pool grow unbounded.
pub(crate) const ROW_POOL_CAP: usize = 512;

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

// SAFETY: ScrollbackBuffer's raw pointer operations are confined to &mut self methods.
// The type is only accessed through Arc<Mutex<Terminal>> which provides exclusive access.
unsafe impl Send for ScrollbackBuffer {}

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

    pub fn max_rows(&self) -> usize {
        self.max_rows
    }

    pub fn push_row(&mut self, row: Row) {
        unsafe {
            if self.tail.is_null() || (*self.tail).rows.len() >= PAGE_ROWS {
                let new_page = Box::new(Page {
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

    /// Evict whole head pages while over `max_rows`, releasing each evicted cell's style
    /// ref and recycling the now-style-free row buffers into `pool` so the caller can reuse
    /// them instead of allocating fresh `Row`s. Recycled rows keep stale cell content but
    /// carry no live style refs (released here); the caller must blank-reset them before use.
    /// `pool` growth is capped at [`ROW_POOL_CAP`] — overflow rows are dropped.
    pub fn prune(&mut self, styles: &mut StyleTable, pool: &mut Vec<Row>) {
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
                // Recycle the evicted row buffers (style refs already released above) up to
                // the pool cap, then drop the page shell. Overflow rows drop with the page.
                for row in page.rows.drain(..) {
                    if pool.len() >= ROW_POOL_CAP {
                        break;
                    }
                    pool.push(row);
                }
                drop(Box::from_raw(old_head));
                self.total_rows = self.total_rows.saturating_sub(removed);
            }
        }
    }

    pub fn row(&self, row_idx: usize) -> Option<&Row> {
        if row_idx >= self.total_rows {
            return None;
        }
        unsafe {
            let mut page = self.head;
            let mut offset = row_idx;
            while !page.is_null() {
                let p = &*page;
                if offset < p.rows.len() {
                    return Some(&p.rows[offset]);
                }
                offset -= p.rows.len();
                page = p.next;
            }
        }
        None
    }

    pub fn cell(&self, row_idx: usize, col: usize) -> Option<&Cell> {
        if col >= self.cols {
            return None;
        }
        self.row(row_idx).map(|row| &row.cells[col])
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
                    new_row.wrapped = row.wrapped;
                    *row = new_row;
                }
                page = p.next;
            }
        }
    }
}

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

    #[test]
    fn push_row_creates_second_page_when_first_fills() {
        let mut sb = ScrollbackBuffer::new(10000, 80);
        for _ in 0..PAGE_ROWS + 1 {
            sb.push_row(Row::new(80));
        }
        assert_eq!(sb.total_rows(), PAGE_ROWS + 1);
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

    #[test]
    fn prune_removes_oldest_page_when_over_max() {
        let mut sb = ScrollbackBuffer::new(2, 80);
        for _ in 0..3 {
            sb.push_row(Row::new(80));
        }
        let mut styles = StyleTable::new(64);
        let mut pool = Vec::new();
        sb.prune(&mut styles, &mut pool);
        assert!(sb.total_rows() <= 2);
        // The evicted page's rows are recycled rather than dropped.
        assert!(!pool.is_empty());
    }

    #[test]
    fn prune_handles_empty_buffer() {
        let mut sb = ScrollbackBuffer::new(10000, 80);
        let mut styles = StyleTable::new(64);
        let mut pool = Vec::new();
        sb.prune(&mut styles, &mut pool);
        assert_eq!(sb.total_rows(), 0);
        assert!(pool.is_empty());
    }

    #[test]
    fn prune_drops_entire_head_page() {
        let mut sb = ScrollbackBuffer::new(PAGE_ROWS - 1, 80);
        for _ in 0..PAGE_ROWS + 1 {
            sb.push_row(Row::new(80));
        }
        let mut styles = StyleTable::new(64);
        let mut pool = Vec::new();
        sb.prune(&mut styles, &mut pool);
        assert!(sb.total_rows() < PAGE_ROWS);
        unsafe {
            let head = &*sb.head;
            assert!(head.prev.is_null());
        }
    }

    #[test]
    fn row_returns_rows_across_page_boundaries() {
        let mut sb = ScrollbackBuffer::new(10000, 80);

        for i in 0..(PAGE_ROWS + 2) {
            let mut row = Row::new(80);
            row.cells[0].character = match i {
                0 => 'A',
                n if n == PAGE_ROWS - 1 => 'B',
                n if n == PAGE_ROWS => 'C',
                n if n == PAGE_ROWS + 1 => 'D',
                _ => 'x',
            };
            row.cells[7].character = match i {
                0 => 'a',
                n if n == PAGE_ROWS - 1 => 'b',
                n if n == PAGE_ROWS => 'c',
                n if n == PAGE_ROWS + 1 => 'd',
                _ => 'y',
            };
            sb.push_row(row);
        }

        assert_eq!(sb.row(0).unwrap().cells[0].character, 'A');
        assert_eq!(sb.row(0).unwrap().cells[7].character, 'a');
        assert_eq!(sb.row(PAGE_ROWS - 1).unwrap().cells[0].character, 'B');
        assert_eq!(sb.row(PAGE_ROWS - 1).unwrap().cells[7].character, 'b');
        assert_eq!(sb.row(PAGE_ROWS).unwrap().cells[0].character, 'C');
        assert_eq!(sb.row(PAGE_ROWS).unwrap().cells[7].character, 'c');
        assert_eq!(sb.row(PAGE_ROWS + 1).unwrap().cells[0].character, 'D');
        assert_eq!(sb.row(PAGE_ROWS + 1).unwrap().cells[7].character, 'd');
    }

    #[test]
    fn row_returns_none_for_out_of_bounds() {
        let mut sb = ScrollbackBuffer::new(10000, 80);
        sb.push_row(Row::new(80));

        assert!(sb.row(1).is_none());
        assert!(sb.row(usize::MAX).is_none());
    }

    #[test]
    fn cell_reads_from_same_row_as_row_accessor() {
        let mut sb = ScrollbackBuffer::new(10000, 80);
        let mut row = Row::new(80);
        row.cells[3].character = 'A';
        row.cells[79].character = 'Z';
        sb.push_row(row);

        assert_eq!(
            sb.row(0).unwrap().cells[3].character,
            sb.cell(0, 3).unwrap().character
        );
        assert_eq!(
            sb.row(0).unwrap().cells[79].character,
            sb.cell(0, 79).unwrap().character
        );
    }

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
}
