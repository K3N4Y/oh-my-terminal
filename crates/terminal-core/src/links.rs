//! Automatic URL detection over rendered text.
//!
//! [`find_urls`] is a pure scanner over a slice of characters; [`Terminal::link_at`]
//! (in `terminal.rs`) reconstructs a visible logical line and maps a detected URL back to
//! on-screen cell spans so the app can underline and open it.

/// A contiguous run of cells on one visible row that belongs to a link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    /// Visible row index (0 = top of the viewport).
    pub row: usize,
    /// First column of the run.
    pub start_col: usize,
    /// Last column of the run (inclusive).
    pub end_col: usize,
}

/// A detected link: the resolved URL plus the on-screen cell runs it covers (a link can
/// wrap across several visible rows).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    pub spans: Vec<LinkSpan>,
}

/// URL schemes recognized as the start of an explicit link. Matched case-insensitively.
const SCHEMES: [&str; 4] = ["https://", "http://", "ftp://", "file://"];

/// Characters allowed in the body of a detected URL (RFC 3986 reserved/unreserved set).
fn is_url_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '-' | '.'
                | '_'
                | '~'
                | ':'
                | '/'
                | '?'
                | '#'
                | '['
                | ']'
                | '@'
                | '!'
                | '$'
                | '&'
                | '\''
                | '('
                | ')'
                | '*'
                | '+'
                | ','
                | ';'
                | '='
                | '%'
        )
}

/// A URL must be preceded by a boundary so we don't match inside another token
/// (e.g. the `http` in `xhttp://`).
fn is_boundary(c: char) -> bool {
    !(c.is_ascii_alphanumeric() || c == '.' || c == '/')
}

/// Trailing punctuation that is almost always sentence punctuation rather than part of the
/// URL, trimmed from the end of a match.
fn is_trailing_punct(c: char) -> bool {
    matches!(
        c,
        '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '\'' | '"' | '>' | '<'
    )
}

/// Case-insensitive check that `needle` (ASCII) appears in `chars` starting at `i`.
fn matches_at(chars: &[char], i: usize, needle: &str) -> bool {
    let needle = needle.as_bytes();
    if i + needle.len() > chars.len() {
        return false;
    }
    chars[i..i + needle.len()]
        .iter()
        .zip(needle)
        .all(|(c, n)| c.is_ascii() && (*c as u8).eq_ignore_ascii_case(n))
}

/// The matched prefix length at `i` (a known scheme or a bare `www.`), or `None`.
fn match_prefix(chars: &[char], i: usize) -> Option<usize> {
    for scheme in SCHEMES {
        if matches_at(chars, i, scheme) {
            return Some(scheme.len());
        }
    }
    if matches_at(chars, i, "www.") {
        return Some(4);
    }
    None
}

/// Find URL char-index ranges `[start, end)` within `chars`, scanning left to right and
/// skipping past each match.
pub fn find_urls(chars: &[char]) -> Vec<(usize, usize)> {
    let n = chars.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if (i == 0 || is_boundary(chars[i - 1]))
            && let Some(prefix_len) = match_prefix(chars, i)
        {
            let mut j = i;
            while j < n && is_url_char(chars[j]) {
                j += 1;
            }
            let mut end = j;
            while end > i && is_trailing_punct(chars[end - 1]) {
                end -= 1;
            }
            // Require at least one character after the scheme/prefix.
            if end > i + prefix_len {
                out.push((i, end));
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Prepend `https://` to a bare `www.` URL; pass others through unchanged.
pub fn normalize_url(url: &str) -> String {
    if url.len() >= 4 && url[..4].eq_ignore_ascii_case("www.") {
        format!("https://{url}")
    } else {
        url.to_string()
    }
}

/// Group reading-order `(row, col)` cell coordinates into per-row inclusive spans. Tolerates
/// a one-column gap so a wide character's skipped spacer cell stays inside the underline.
pub fn group_spans(entries: &[(usize, usize)]) -> Vec<LinkSpan> {
    let mut spans: Vec<LinkSpan> = Vec::new();
    for &(row, col) in entries {
        if let Some(last) = spans.last_mut()
            && last.row == row
            && col <= last.end_col + 2
        {
            last.end_col = col;
            continue;
        }
        spans.push(LinkSpan {
            row,
            start_col: col,
            end_col: col,
        });
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(s: &str) -> Vec<String> {
        let chars: Vec<char> = s.chars().collect();
        find_urls(&chars)
            .into_iter()
            .map(|(a, b)| chars[a..b].iter().collect())
            .collect()
    }

    #[test]
    fn detects_http_and_https() {
        assert_eq!(
            urls("visit http://a.com and https://b.org/x now"),
            ["http://a.com", "https://b.org/x"]
        );
    }

    #[test]
    fn trims_trailing_sentence_punctuation() {
        assert_eq!(urls("see https://example.com."), ["https://example.com"]);
        assert_eq!(urls("(https://example.com)"), ["https://example.com"]);
    }

    #[test]
    fn detects_bare_www_and_normalizes() {
        assert_eq!(urls("go to www.example.com today"), ["www.example.com"]);
        assert_eq!(normalize_url("www.example.com"), "https://www.example.com");
        assert_eq!(normalize_url("http://x.com"), "http://x.com");
    }

    #[test]
    fn does_not_match_scheme_inside_a_word() {
        assert!(urls("xhttp://nope.com").is_empty());
    }

    #[test]
    fn ignores_bare_scheme_without_host() {
        assert!(urls("http://").is_empty());
    }

    #[test]
    fn group_spans_merges_contiguous_and_splits_rows() {
        let entries = [(0, 3), (0, 4), (0, 5), (1, 0), (1, 1)];
        assert_eq!(
            group_spans(&entries),
            vec![
                LinkSpan {
                    row: 0,
                    start_col: 3,
                    end_col: 5
                },
                LinkSpan {
                    row: 1,
                    start_col: 0,
                    end_col: 1
                },
            ]
        );
    }
}
