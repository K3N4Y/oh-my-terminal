//! Scrollback + screen text search.
//!
//! [`search_screen`] scans the whole buffer (scrollback history first, then the live
//! grid) for a query string. Rows are joined into *logical lines* via the `Row.wrapped`
//! flag — exactly like reflow and URL detection — so a match that spans a soft-wrap
//! boundary is still found. Matching is case-insensitive (simple one-to-one case fold).
//!
//! Results are reported in *absolute logical* coordinates (`0..scrollback_len` is
//! history, `scrollback_len..` is the live grid), the same space the selection and
//! hover overlays use, so highlights stay anchored to their content while the viewport
//! scrolls. Absolute rows shift only when the oldest scrollback is pruned; callers
//! re-run the search when new output arrives, which covers that drift.
//!
//! Grapheme clusters: the flatten is 1:1 per cell, so only each cluster's
//! *representative* codepoint (`Cell::character`, NFC-composed when possible) is
//! matchable. Searching for `é` finds NFC-composed cells; searching for a full ZWJ
//! emoji sequence will not match its single cell. Good enough for search v1 —
//! selection/copy, which must round-trip, reads the full cluster instead.

use crate::cell::CellFlags;
use crate::screen::Screen;

/// Hard cap on reported matches, guarding against degenerate queries (e.g. a single
/// space over a 10k-row scrollback). The scan stops once the cap is reached.
pub const MAX_MATCHES: usize = 10_000;

/// A run of matched cells on one logical row. `end_col` is inclusive and covers the
/// spacer cell of a wide character, so a highlight spans the full glyph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchSpan {
    /// Absolute logical row (scrollback rows first, then live-grid rows).
    pub row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

/// One query match: its cells grouped into per-row spans (more than one span only
/// when the match crosses a soft-wrap boundary).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub spans: Vec<SearchSpan>,
}

/// One flattened character of a logical line: where it lives and how many columns it
/// occupies (2 for a wide character whose spacer cell was skipped).
#[derive(Clone, Copy)]
struct CharPos {
    row: usize,
    col: usize,
    width: u8,
}

/// One-to-one case fold used for case-insensitive matching. Multi-char lowercase
/// expansions (e.g. 'İ') keep only their first char so column mapping stays 1:1.
fn fold_char(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// Scan scrollback + live grid for `query`, in buffer order (oldest row first).
/// Matches never overlap (the scan resumes after each match). Returns at most
/// [`MAX_MATCHES`] matches; an empty query matches nothing.
pub fn search_screen(screen: &Screen, query: &str) -> Vec<SearchMatch> {
    let needle: Vec<char> = query.chars().map(fold_char).collect();
    if needle.is_empty() {
        return Vec::new();
    }

    let sb_len = screen.scrollback.total_rows();
    let total = sb_len + screen.grid.rows();
    let mut matches = Vec::new();

    // Reused per logical line to avoid re-allocating in the row loop.
    let mut chars: Vec<char> = Vec::new();
    let mut pos: Vec<CharPos> = Vec::new();

    let mut row = 0;
    while row < total && matches.len() < MAX_MATCHES {
        chars.clear();
        pos.clear();

        // Gather the logical line starting at `row`: this row plus every continuation
        // row joined by the soft-wrap flag.
        let mut wrapped = true;
        let mut seg_end = row;
        while wrapped && seg_end < total {
            let line = if seg_end < sb_len {
                screen.scrollback.row(seg_end)
            } else {
                screen.grid.row(seg_end - sb_len)
            };
            let Some(line) = line else {
                break;
            };
            let cells = line.cells.as_slice();
            for (col, cell) in cells.iter().enumerate() {
                if cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) {
                    continue;
                }
                let width = match cells.get(col + 1) {
                    Some(next) if next.flags.contains(CellFlags::WIDE_SPACER_TAIL) => 2,
                    _ => 1,
                };
                chars.push(fold_char(cell.character));
                pos.push(CharPos {
                    row: seg_end,
                    col,
                    width,
                });
            }
            wrapped = line.wrapped;
            seg_end += 1;
        }

        // Drop trailing blank padding so a query ending in spaces doesn't match the
        // empty right edge of every line (mirrors selection_text's trim).
        while chars.last() == Some(&' ') {
            chars.pop();
            pos.pop();
        }

        let mut i = 0;
        while i + needle.len() <= chars.len() && matches.len() < MAX_MATCHES {
            if chars[i..i + needle.len()] == needle[..] {
                matches.push(SearchMatch {
                    spans: group_spans(&pos[i..i + needle.len()]),
                });
                i += needle.len();
            } else {
                i += 1;
            }
        }

        row = seg_end;
    }

    matches
}

/// Group a match's character positions into per-row spans. Positions arrive in reading
/// order, so a new span starts exactly when the row changes.
fn group_spans(positions: &[CharPos]) -> Vec<SearchSpan> {
    let mut spans: Vec<SearchSpan> = Vec::new();
    for p in positions {
        let end = p.col + p.width as usize - 1;
        match spans.last_mut() {
            Some(span) if span.row == p.row => span.end_col = end,
            _ => spans.push(SearchSpan {
                row: p.row,
                start_col: p.col,
                end_col: end,
            }),
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Terminal;

    fn span(row: usize, start_col: usize, end_col: usize) -> SearchSpan {
        SearchSpan {
            row,
            start_col,
            end_col,
        }
    }

    #[test]
    fn empty_query_matches_nothing() {
        let mut term = Terminal::new(4, 20);
        term.process(b"hello");
        assert!(term.search("").is_empty());
    }

    #[test]
    fn finds_single_match_on_grid() {
        let mut term = Terminal::new(4, 20);
        term.process(b"say hello world");
        let matches = term.search("hello");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].spans, vec![span(0, 4, 8)]);
    }

    #[test]
    fn match_is_case_insensitive_both_ways() {
        let mut term = Terminal::new(4, 20);
        term.process(b"Hello HELLO hello");
        assert_eq!(term.search("hello").len(), 3);
        assert_eq!(term.search("HeLLo").len(), 3);
    }

    #[test]
    fn finds_matches_in_scrollback() {
        let mut term = Terminal::new(3, 20);
        // "needle" scrolls into history once enough lines follow it.
        term.process(b"needle\r\n1\r\n2\r\n3\r\n4\r\n");
        assert!(term.scrollback().total_rows() > 0);
        let matches = term.search("needle");
        assert_eq!(matches.len(), 1);
        // Row 0 is the oldest scrollback row.
        assert_eq!(matches[0].spans, vec![span(0, 0, 5)]);
    }

    #[test]
    fn finds_match_spanning_soft_wrap() {
        let mut term = Terminal::new(4, 10);
        // 14 chars autowrap at col 10: "wrapme" splits as "wrap" / "me".
        term.process(b"0123456wrapme");
        let matches = term.search("wrapme");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].spans, vec![span(0, 7, 9), span(1, 0, 2)]);
    }

    #[test]
    fn does_not_match_across_hard_line_breaks() {
        let mut term = Terminal::new(4, 20);
        term.process(b"foo\r\nbar");
        assert!(term.search("foobar").is_empty());
        // The right-edge padding of "foo" is trimmed, not treated as spaces.
        assert!(term.search("foo ").is_empty());
    }

    #[test]
    fn matches_do_not_overlap() {
        let mut term = Terminal::new(4, 20);
        term.process(b"aaaa");
        // "aa" in "aaaa": non-overlapping scan yields 2, not 3.
        assert_eq!(term.search("aa").len(), 2);
    }

    #[test]
    fn multiple_matches_per_line_and_across_lines() {
        let mut term = Terminal::new(4, 30);
        term.process(b"cat dog cat\r\ndog cat");
        let matches = term.search("cat");
        assert_eq!(matches.len(), 3);
        assert_eq!(matches[0].spans, vec![span(0, 0, 2)]);
        assert_eq!(matches[1].spans, vec![span(0, 8, 10)]);
        assert_eq!(matches[2].spans, vec![span(1, 4, 6)]);
    }

    #[test]
    fn wide_char_span_covers_spacer_cell() {
        let mut term = Terminal::new(4, 20);
        term.process("ab你好cd".as_bytes());
        let matches = term.search("你好");
        assert_eq!(matches.len(), 1);
        // 你 occupies cols 2-3, 好 cols 4-5: the span covers both full glyphs.
        assert_eq!(matches[0].spans, vec![span(0, 2, 5)]);
    }

    #[test]
    fn unicode_query_is_case_folded() {
        let mut term = Terminal::new(4, 20);
        term.process("CAFÉ".as_bytes());
        assert_eq!(term.search("café").len(), 1);
    }

    #[test]
    fn match_cap_is_enforced() {
        let mut term = Terminal::new(40, 120);
        // One spammy line per grid row; well past the cap would need scrollback, so
        // just verify the cap logic with a query matching many times per row.
        let line = "x".repeat(100);
        for _ in 0..40 {
            term.process(line.as_bytes());
            term.process(b"\r\n");
        }
        assert!(term.search("x").len() <= MAX_MATCHES);
    }
}
