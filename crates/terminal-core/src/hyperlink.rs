//! OSC 8 hyperlink storage.
//!
//! OSC 8 (`OSC 8 ; params ; URI ST`) lets a program mark a run of cells as an
//! explicit hyperlink, optionally tagging it with an `id=` so non-contiguous runs
//! that share an id are understood to be the same logical link (e.g. a wrapped path
//! highlighted as one unit on hover). Cells only carry a small `u16` id
//! ([`crate::style::Style::hyperlink_id`]); the id → URI mapping lives here.
//!
//! The table interns by `(id_param, uri)` so a program that re-emits the same link
//! (a common prompt pattern) reuses one slot. Ids are monotonic and never reclaimed,
//! which bounds memory at the `u16` id space; once that is exhausted further links
//! degrade to "not a link" (id 0) rather than corrupting existing entries.

/// `Style::hyperlink_id == 0` means "no hyperlink"; real ids start at 1.
const NO_LINK: u16 = 0;

/// Largest hyperlink id we can hand out. Mirrors the `u16` id space the style table
/// uses, leaving room before overflow.
const MAX_LINK_ID: u16 = u16::MAX - 1;

#[derive(Clone, Debug, PartialEq, Eq)]
struct HyperlinkEntry {
    /// The `id=` parameter from the OSC 8 params field (empty when none was given).
    id_param: String,
    /// The destination URI.
    uri: String,
}

#[derive(Default)]
pub struct HyperlinkTable {
    entries: Vec<HyperlinkEntry>,
}

impl HyperlinkTable {
    pub fn new() -> Self {
        HyperlinkTable {
            entries: Vec::new(),
        }
    }

    /// Intern a hyperlink, returning its id. An empty `uri` closes the link (returns
    /// `0`). Reuses the id of an identical `(id_param, uri)` already seen. Returns `0`
    /// when the id space is exhausted so callers degrade gracefully.
    pub fn intern(&mut self, id_param: &str, uri: &str) -> u16 {
        if uri.is_empty() {
            return NO_LINK;
        }
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.id_param == id_param && e.uri == uri)
        {
            return (pos + 1) as u16;
        }
        if self.entries.len() as u16 >= MAX_LINK_ID {
            return NO_LINK;
        }
        self.entries.push(HyperlinkEntry {
            id_param: id_param.to_string(),
            uri: uri.to_string(),
        });
        self.entries.len() as u16
    }

    /// The destination URI for a hyperlink id, or `None` for `0` / unknown ids.
    pub fn uri(&self, id: u16) -> Option<&str> {
        if id == NO_LINK {
            return None;
        }
        self.entries.get((id - 1) as usize).map(|e| e.uri.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_uri_is_no_link() {
        let mut table = HyperlinkTable::new();
        assert_eq!(table.intern("", ""), 0);
        assert_eq!(table.intern("id=1", ""), 0);
    }

    #[test]
    fn interns_and_resolves() {
        let mut table = HyperlinkTable::new();
        let id = table.intern("", "https://example.com");
        assert_ne!(id, 0);
        assert_eq!(table.uri(id), Some("https://example.com"));
        assert_eq!(table.uri(0), None);
    }

    #[test]
    fn identical_links_share_an_id() {
        let mut table = HyperlinkTable::new();
        let a = table.intern("id=x", "https://example.com");
        let b = table.intern("id=x", "https://example.com");
        assert_eq!(a, b);
    }

    #[test]
    fn distinct_id_param_does_not_share() {
        let mut table = HyperlinkTable::new();
        let a = table.intern("id=a", "https://example.com");
        let b = table.intern("id=b", "https://example.com");
        assert_ne!(a, b);
        assert_eq!(table.uri(a), Some("https://example.com"));
        assert_eq!(table.uri(b), Some("https://example.com"));
    }
}
