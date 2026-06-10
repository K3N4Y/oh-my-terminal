//! Text selection model.
//!
//! Selection endpoints are stored in *absolute logical* coordinates: `row` indexes the
//! combined scrollback + live-grid space the renderer uses (rows `0..scrollback_len` are
//! history, `scrollback_len..` are the live grid). Storing absolute rows keeps a
//! selection anchored to its content while the viewport is scrolled. The coordinates can
//! only drift if the oldest scrollback is pruned, which the app guards against by clearing
//! the selection on resize.

/// A single cell position in absolute logical coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionPoint {
    /// Absolute logical row (scrollback rows first, then live-grid rows).
    pub row: usize,
    /// Column within the row.
    pub col: usize,
}

impl SelectionPoint {
    pub fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }

    fn order_key(&self) -> (usize, usize) {
        (self.row, self.col)
    }
}

/// A linear (character-wise) selection between an anchor and a moving head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    /// Where the drag started.
    pub anchor: SelectionPoint,
    /// Where the drag currently ends (the cell under the cursor).
    pub head: SelectionPoint,
}

impl Selection {
    /// Start a new (collapsed) selection at `anchor`.
    pub fn new(anchor: SelectionPoint) -> Self {
        Self {
            anchor,
            head: anchor,
        }
    }

    /// Return `(start, end)` ordered in reading order regardless of drag direction.
    pub fn normalized(&self) -> (SelectionPoint, SelectionPoint) {
        if self.anchor.order_key() <= self.head.order_key() {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// A collapsed selection (anchor == head) selects nothing.
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Inclusive `[first_col, last_col]` range selected on absolute logical row `row`,
    /// or `None` if the row is outside the selection. `cols` is the row width; the end
    /// column is clamped into range.
    pub fn row_span(&self, row: usize, cols: usize) -> Option<(usize, usize)> {
        if self.is_empty() || cols == 0 {
            return None;
        }
        let (start, end) = self.normalized();
        if row < start.row || row > end.row {
            return None;
        }
        let last = cols - 1;
        let first_col = if row == start.row { start.col } else { 0 };
        let last_col = if row == end.row {
            end.col.min(last)
        } else {
            last
        };
        if first_col > last_col {
            return None;
        }
        Some((first_col, last_col))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_selection_is_empty() {
        let sel = Selection::new(SelectionPoint::new(3, 5));
        assert!(sel.is_empty());
        assert_eq!(sel.row_span(3, 80), None);
    }

    #[test]
    fn normalizes_reversed_drag() {
        let sel = Selection {
            anchor: SelectionPoint::new(5, 2),
            head: SelectionPoint::new(3, 7),
        };
        let (start, end) = sel.normalized();
        assert_eq!(start, SelectionPoint::new(3, 7));
        assert_eq!(end, SelectionPoint::new(5, 2));
    }

    #[test]
    fn single_row_span() {
        let sel = Selection {
            anchor: SelectionPoint::new(4, 2),
            head: SelectionPoint::new(4, 6),
        };
        assert_eq!(sel.row_span(4, 80), Some((2, 6)));
        assert_eq!(sel.row_span(3, 80), None);
        assert_eq!(sel.row_span(5, 80), None);
    }

    #[test]
    fn multi_row_span_covers_edges_and_middle() {
        let sel = Selection {
            anchor: SelectionPoint::new(2, 10),
            head: SelectionPoint::new(4, 3),
        };
        assert_eq!(sel.row_span(2, 80), Some((10, 79))); // first row: from col to end
        assert_eq!(sel.row_span(3, 80), Some((0, 79))); // middle row: full width
        assert_eq!(sel.row_span(4, 80), Some((0, 3))); // last row: start to col
    }

    #[test]
    fn end_col_clamped_to_width() {
        let sel = Selection {
            anchor: SelectionPoint::new(1, 0),
            head: SelectionPoint::new(1, 999),
        };
        assert_eq!(sel.row_span(1, 80), Some((0, 79)));
    }
}
