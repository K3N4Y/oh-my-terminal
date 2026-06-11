use crate::cell::{Attributes, Cell, CellFlags, Color};
use crate::hyperlink::HyperlinkTable;
use crate::screen::Screen;
use crate::style::Style;
use memchr::memchr_iter;
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseMode {
    None,
    Normal,
    ButtonEvent,
    AnyEvent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyboardEncodingMode {
    #[default]
    Legacy,
    CsiU,
    ModifyOtherKeys,
}

/// A side-effect requested by the running program that the host application (window,
/// OS clipboard, …) must carry out. Parsed out of OSC sequences and drained by the
/// runtime via [`Terminal::take_events`]. These are distinct from `pending_responses`,
/// which are bytes written *back to the PTY*.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalEvent {
    /// Window title (OSC 0 / OSC 2). The string is the raw title text.
    SetTitle(String),
    /// Current working directory reported via OSC 7, already decoded from its
    /// `file://host/path` URI to a filesystem path.
    SetWorkingDirectory(String),
    /// The program asked to put text on the system clipboard (OSC 52, write).
    /// `primary` selects the X11/Wayland primary selection rather than the clipboard.
    ClipboardWrite { primary: bool, text: String },
}

/// Upper bound on bytes buffered while waiting for an unterminated escape sequence to
/// complete across reads. Beyond this the partial is handed to vte rather than buffered
/// without limit (defends against a stream that never sends a terminator).
const MAX_ESCAPE_BUFFER: usize = 1 << 20;

/// Cursor rendering shape, set by DECSCUSR (`CSI Ps SP q`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Beam,
}

#[derive(Clone, Debug)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
    pub visible: bool,
    pub shape: CursorShape,
    /// Whether the cursor should blink. The host UI owns the blink clock; this only
    /// records the program's request (via DECSCUSR or DEC private mode 12).
    pub blink: bool,
}

impl Default for Cursor {
    fn default() -> Self {
        Cursor {
            row: 0,
            col: 0,
            visible: true,
            shape: CursorShape::Block,
            blink: false,
        }
    }
}

pub struct Terminal {
    // Retained only as the differential-test oracle (`advance_vte`); the production paths
    // are now vte-free. Phase 3 removes the field and the `vte::Perform` impl entirely.
    #[cfg_attr(not(test), allow(dead_code))]
    parser: vte::Parser,
    screen: Screen,
    cursor: Cursor,
    saved_cursor: Cursor,
    current_style: Style,
    current_style_id: u16,
    pending_responses: Vec<u8>,
    pending_events: Vec<TerminalEvent>,
    title: Option<String>,
    working_directory: Option<String>,
    escape_buffer: Vec<u8>,
    discarding_oversized_escape: Option<OversizedEscape>,
    /// Bytes of an incomplete trailing UTF-8 codepoint carried over from the previous
    /// `put_utf8_run` (a multibyte sequence split across reads / across an ASCII gap).
    /// Mirrors vte's `partial_utf8` buffer so the vte-free decode keeps byte-for-byte
    /// parity with the oracle on split codepoints. Max codepoint length is 4 bytes.
    partial_utf8: [u8; 4],
    partial_utf8_len: usize,
    pending_wrap: bool,
    autowrap: bool,
    alt_screen: Option<Screen>,
    alt_saved_cursor: Option<Cursor>,
    alt_origin_mode: Option<bool>,
    alt_application_cursor_mode: Option<bool>,
    bracketed_paste: bool,
    scroll_top: usize,
    scroll_bottom: usize,
    scroll_left: usize,
    scroll_right: usize,
    left_right_margin_mode: bool,
    origin_mode: bool,
    application_cursor_mode: bool,
    synchronized_output: bool,
    mouse_mode: MouseMode,
    sgr_mouse: bool,
    urxvt_mouse: bool,
    focus_reporting: bool,
    keyboard_enhancement_flags: u8,
    keyboard_enhancement_stack: Vec<u8>,
    modify_other_keys: bool,
    /// OSC 8 hyperlink id → URI mapping. Cells reference links by id via their style.
    hyperlinks: HyperlinkTable,
    /// Test-only switch that forces delimited sequences back through the vte oracle
    /// (`advance_vte`) instead of the hand-written `parse_sequence`, so the differential
    /// harness can run identical input through both paths.
    #[cfg(test)]
    force_vte: bool,
}

impl Terminal {
    pub fn new(rows: usize, cols: usize) -> Self {
        Terminal {
            parser: vte::Parser::new(),
            screen: Screen::new(rows, cols),
            cursor: Cursor::default(),
            saved_cursor: Cursor::default(),
            current_style: Style::default(),
            current_style_id: 0,
            pending_responses: Vec::new(),
            pending_events: Vec::new(),
            title: None,
            working_directory: None,
            escape_buffer: Vec::new(),
            discarding_oversized_escape: None,
            partial_utf8: [0; 4],
            partial_utf8_len: 0,
            pending_wrap: false,
            autowrap: true,
            alt_screen: None,
            alt_saved_cursor: None,
            alt_origin_mode: None,
            alt_application_cursor_mode: None,
            bracketed_paste: false,
            scroll_top: 0,
            scroll_bottom: rows.saturating_sub(1),
            scroll_left: 0,
            scroll_right: cols.saturating_sub(1),
            left_right_margin_mode: false,
            origin_mode: false,
            application_cursor_mode: false,
            synchronized_output: false,
            mouse_mode: MouseMode::None,
            sgr_mouse: false,
            urxvt_mouse: false,
            focus_reporting: false,
            keyboard_enhancement_flags: 0,
            keyboard_enhancement_stack: Vec::new(),
            modify_other_keys: false,
            hyperlinks: HyperlinkTable::new(),
            #[cfg(test)]
            force_vte: false,
        }
    }

    /// Test-only: force delimited escape sequences through the vte oracle so the
    /// differential harness can compare it against the hand-written parser.
    #[cfg(test)]
    pub(crate) fn set_force_vte(&mut self, force: bool) {
        self.force_vte = force;
    }

    pub fn take_redraw_request(&mut self) -> bool {
        !self.synchronized_output
    }

    pub fn process(&mut self, bytes: &[u8]) {
        if let Some(discarding) = &mut self.discarding_oversized_escape {
            match consume_oversized_escape(discarding, bytes) {
                Some(rest_start) => {
                    self.discarding_oversized_escape = None;
                    if rest_start < bytes.len() {
                        self.process(&bytes[rest_start..]);
                    }
                }
                None => return,
            }
            return;
        }

        // Reassemble an escape sequence that was split across reads: if the previous
        // chunk ended mid-sequence its tail was stashed in `escape_buffer`, so prepend it.
        if self.escape_buffer.is_empty() {
            self.process_inner(bytes);
        } else {
            let mut combined = std::mem::take(&mut self.escape_buffer);
            combined.extend_from_slice(bytes);
            self.process_inner(&combined);
        }
    }

    fn process_inner(&mut self, bytes: &[u8]) {
        let mut prev = 0;
        for esc_pos in memchr_iter(0x1B, bytes) {
            // Skip ESC bytes that live inside a sequence we already consumed (e.g. the
            // ESC of an ST terminator, or an ESC embedded in an OSC string).
            if esc_pos < prev {
                continue;
            }
            if esc_pos > prev {
                self.process_plain_text(&bytes[prev..esc_pos]);
            }
            match escape_seq_len(&bytes[esc_pos..]) {
                Some(len) => {
                    let seq = &bytes[esc_pos..esc_pos + len];
                    if !self.try_csi_fast_path(seq) {
                        self.dispatch_delimited(seq);
                    }
                    prev = esc_pos + len;
                }
                None => {
                    // The sequence runs past the end of this buffer. Stash the tail and
                    // resume when the next chunk arrives so it parses as one whole unit.
                    let tail = &bytes[esc_pos..];
                    if tail.len() <= MAX_ESCAPE_BUFFER {
                        self.escape_buffer.extend_from_slice(tail);
                    } else if let Some(discarding) = OversizedEscape::from_escape_tail(tail) {
                        // Pathologically long unterminated sequence: stop buffering, but
                        // keep subsequent payload bytes out of plain-text parsing until
                        // the sequence terminates.
                        self.discarding_oversized_escape = Some(discarding);
                    } else {
                        self.dispatch_delimited(tail);
                    }
                    return;
                }
            }
        }
        if prev < bytes.len() {
            self.process_plain_text(&bytes[prev..]);
        }
    }

    fn try_csi_fast_path(&mut self, seq: &[u8]) -> bool {
        if seq.len() < 3 {
            return false;
        }
        if seq[0] != 0x1B || seq[1] != b'[' {
            return false;
        }
        let final_byte = seq[seq.len() - 1];
        if !(0x40..=0x7E).contains(&final_byte) {
            return false;
        }
        let param_region = &seq[2..seq.len() - 1];
        for &b in param_region {
            if !b.is_ascii_digit() && b != b';' {
                return false;
            }
        }
        let mut params = [0u16; 24];
        let mut count: usize = 0;
        if !param_region.is_empty() {
            let mut val: u16 = 0;
            let mut has_val = false;
            for &b in param_region.iter() {
                if b == b';' {
                    if count >= 24 {
                        return false;
                    }
                    params[count] = val;
                    count += 1;
                    val = 0;
                    has_val = false;
                } else {
                    has_val = true;
                    val = val.saturating_mul(10).saturating_add((b - b'0') as u16);
                }
            }
            if has_val || param_region.last() == Some(&b';') {
                if count >= 24 {
                    return false;
                }
                params[count] = val;
                count += 1;
            }
        }
        self.dispatch_csi_fast(final_byte, &params[..count])
    }

    fn dispatch_csi_fast(&mut self, action: u8, params: &[u16]) -> bool {
        self.pending_wrap = false;
        match action {
            b'A' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                if self.origin_mode {
                    self.cursor.row = self.cursor.row.saturating_sub(n).max(self.scroll_top);
                } else {
                    self.cursor.row = self.cursor.row.saturating_sub(n);
                }
                true
            }
            b'B' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                let max_row = if self.origin_mode {
                    self.scroll_bottom
                } else {
                    self.screen.grid.rows() - 1
                };
                self.cursor.row = (self.cursor.row + n).min(max_row);
                true
            }
            b'C' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                let cols = self.screen.grid.cols();
                self.cursor.col = cursor_forward_col(self.cursor.col, n, cols, self.scroll_right);
                true
            }
            b'D' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                self.cursor.col = cursor_back_col(self.cursor.col, n, self.scroll_left);
                true
            }
            b'H' => {
                let row = params.first().copied().unwrap_or(1).max(1) as usize;
                let col = params.get(1).copied().unwrap_or(1).max(1) as usize;
                if self.origin_mode {
                    let abs_row = self.scroll_top + row.saturating_sub(1);
                    self.cursor.row = abs_row.min(self.scroll_bottom);
                    self.cursor.col =
                        (self.scroll_left + col.saturating_sub(1)).min(self.scroll_right);
                } else {
                    self.cursor.row = (row.saturating_sub(1)).min(self.screen.grid.rows() - 1);
                    self.cursor.col = (col.saturating_sub(1)).min(self.screen.grid.cols() - 1);
                }
                true
            }
            b'J' => {
                let mode = params.first().copied().unwrap_or(0);
                erase_display_impl(&mut self.screen, &self.cursor, mode);
                true
            }
            b'K' => {
                let mode = params.first().copied().unwrap_or(0);
                erase_line_impl(&mut self.screen, &self.cursor, mode);
                true
            }
            b'm' => {
                sgr_apply_impl(&mut self.current_style, params);
                self.current_style_id = self
                    .screen
                    .styles
                    .lookup_or_insert(self.current_style.clone());
                true
            }
            b's' => {
                if self.left_right_margin_mode {
                    // DECSLRM: set left/right margins and home the cursor.
                    let cols = self.screen.grid.cols();
                    if decslrm_apply(params, cols, &mut self.scroll_left, &mut self.scroll_right) {
                        self.cursor.row = if self.origin_mode { self.scroll_top } else { 0 };
                        self.cursor.col = if self.origin_mode {
                            self.scroll_left
                        } else {
                            0
                        };
                    }
                } else {
                    self.saved_cursor = self.cursor.clone();
                }
                true
            }
            b'u' => {
                self.cursor.row = self.saved_cursor.row.min(self.screen.grid.rows() - 1);
                self.cursor.col = self.saved_cursor.col.min(self.screen.grid.cols() - 1);
                self.cursor.visible = self.saved_cursor.visible;
                true
            }
            b'r' => {
                let top_param = params.first().copied().unwrap_or(0);
                let bottom_param = params.get(1).copied().unwrap_or(0);
                let rows = self.screen.grid.rows();
                let top_raw = if top_param == 0 {
                    0
                } else {
                    top_param as usize
                };
                let bottom_raw = if bottom_param == 0 {
                    rows
                } else {
                    bottom_param as usize
                };
                if top_raw == 0 || top_raw < bottom_raw {
                    let top = top_raw.saturating_sub(1).min(rows.saturating_sub(2));
                    let bottom = (bottom_raw.saturating_sub(1))
                        .max(top.saturating_add(1))
                        .min(rows.saturating_sub(1));
                    if top < bottom && bottom < rows {
                        self.scroll_top = top;
                        self.scroll_bottom = bottom;
                        self.cursor.row = if self.origin_mode { top } else { 0 };
                        self.cursor.col = if self.origin_mode {
                            self.scroll_left
                        } else {
                            0
                        };
                    }
                }
                true
            }
            b'S' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen.scroll_region_up_within(
                    self.scroll_top,
                    self.scroll_bottom,
                    self.scroll_left,
                    self.scroll_right,
                    n,
                );
                if self.screen.grid.viewport_offset() > 0 {
                    self.screen.grid.set_needs_auto_scroll();
                }
                true
            }
            b'T' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen.scroll_region_down_within(
                    self.scroll_top,
                    self.scroll_bottom,
                    self.scroll_left,
                    self.scroll_right,
                    n,
                );
                true
            }
            b'L' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                if self.cursor_in_scroll_region() {
                    let cursor_row = self.cursor.row;
                    let max_n = self.scroll_bottom - cursor_row + 1;
                    let n = n.min(max_n);
                    self.screen.scroll_region_down_within(
                        cursor_row,
                        self.scroll_bottom,
                        self.scroll_left,
                        self.scroll_right,
                        n,
                    );
                }
                true
            }
            b'M' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                if self.cursor_in_scroll_region() {
                    let cursor_row = self.cursor.row;
                    let max_n = self.scroll_bottom - cursor_row + 1;
                    let n = n.min(max_n);
                    self.screen.scroll_region_up_within(
                        cursor_row,
                        self.scroll_bottom,
                        self.scroll_left,
                        self.scroll_right,
                        n,
                    );
                    if self.screen.grid.viewport_offset() > 0 {
                        self.screen.grid.set_needs_auto_scroll();
                    }
                }
                true
            }
            b'@' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .insert_chars(self.cursor.row, self.cursor.col, n, self.scroll_right);
                true
            }
            b'P' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .delete_chars(self.cursor.row, self.cursor.col, n, self.scroll_right);
                true
            }
            b'X' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen.erase_chars(self.cursor.row, self.cursor.col, n);
                true
            }
            _ => false,
        }
    }

    pub fn resize(&mut self, rows: usize, cols: usize) {
        let old_cols = self.screen.grid.cols();
        // Reflow the main screen when the width changes and it owns scrollback (i.e. we are
        // not on the alternate screen, where full-screen apps redraw themselves on
        // SIGWINCH). Reflow re-wraps soft-wrapped lines and repositions the cursor; a plain
        // resize keeps the old wrap points and just clamps the cursor.
        if self.alt_screen.is_none() && cols != old_cols && rows > 0 && cols > 0 {
            let (new_row, new_col) =
                self.screen
                    .reflow(rows, cols, self.cursor.row, self.cursor.col);
            self.cursor.row = new_row;
            self.cursor.col = new_col;
        } else {
            self.screen.resize(rows, cols);
            if self.cursor.row >= rows {
                self.cursor.row = rows.saturating_sub(1);
            }
            if self.cursor.col >= cols {
                self.cursor.col = cols.saturating_sub(1);
            }
        }
        if let Some(ref mut alt) = self.alt_screen {
            alt.resize(rows, cols);
        }
        if let Some(ref mut saved) = self.alt_saved_cursor {
            if saved.row >= rows {
                saved.row = rows.saturating_sub(1);
            }
            if saved.col >= cols {
                saved.col = cols.saturating_sub(1);
            }
        }
        self.scroll_top = 0;
        self.scroll_bottom = rows.saturating_sub(1);
        self.scroll_left = 0;
        self.scroll_right = cols.saturating_sub(1);
        self.pending_wrap = false;
    }

    pub fn grid(&self) -> &crate::grid::Grid {
        &self.screen.grid
    }

    pub fn grid_mut(&mut self) -> &mut crate::grid::Grid {
        &mut self.screen.grid
    }

    pub fn cursor(&self) -> &Cursor {
        &self.cursor
    }

    pub fn style(&self, style_id: u16) -> &Style {
        self.screen.styles.get(style_id)
    }

    pub fn take_responses(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending_responses)
    }

    /// Drain host-side side-effects (title/cwd/clipboard) accumulated while processing.
    pub fn take_events(&mut self) -> Vec<TerminalEvent> {
        std::mem::take(&mut self.pending_events)
    }

    /// Last window title set via OSC 0 / OSC 2, if any.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Last working directory reported via OSC 7, if any.
    pub fn working_directory(&self) -> Option<&str> {
        self.working_directory.as_deref()
    }

    pub fn viewport_offset(&self) -> usize {
        self.screen.grid.viewport_offset()
    }

    pub fn needs_auto_scroll(&self) -> bool {
        self.screen.grid.needs_auto_scroll()
    }

    pub fn clear_auto_scroll(&mut self) {
        self.screen.grid.clear_auto_scroll();
    }

    pub fn scrollback(&self) -> &crate::scrollback::ScrollbackBuffer {
        &self.screen.scrollback
    }

    /// Extract the text covered by `selection` (in absolute logical coordinates). Rows are
    /// read from scrollback when `row < scrollback_len`, otherwise from the live grid.
    /// Wide-character spacer cells are skipped and trailing spaces are trimmed per line.
    /// Returns an empty string for a collapsed selection.
    pub fn selection_text(&self, selection: &crate::selection::Selection) -> String {
        if selection.is_empty() {
            return String::new();
        }
        let cols = self.screen.grid.cols();
        let sb_len = self.screen.scrollback.total_rows();
        let (start, end) = selection.normalized();
        let mut out = String::new();
        for row in start.row..=end.row {
            let Some((first, last)) = selection.row_span(row, cols) else {
                continue;
            };
            let cells = if row < sb_len {
                self.screen.scrollback.row(row).map(|r| r.cells.as_slice())
            } else {
                self.screen
                    .grid
                    .row(row - sb_len)
                    .map(|r| r.cells.as_slice())
            };
            let Some(cells) = cells else {
                continue;
            };
            let mut line = String::new();
            for col in first..=last {
                let Some(cell) = cells.get(col) else {
                    break;
                };
                if cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) {
                    continue;
                }
                line.push(cell.character);
            }
            out.push_str(line.trim_end_matches(' '));
            if row != end.row {
                out.push('\n');
            }
        }
        out
    }

    /// Cells of a visible row (0 = top of viewport), reading from scrollback or the live
    /// grid depending on the current scroll offset.
    fn visible_row_cells(&self, row: usize) -> Option<&[Cell]> {
        let sb_len = self.screen.scrollback.total_rows();
        let voff = self.screen.grid.viewport_offset();
        let logical = sb_len.saturating_sub(voff) + row;
        if logical < sb_len {
            self.screen
                .scrollback
                .row(logical)
                .map(|r| r.cells.as_slice())
        } else {
            self.screen
                .grid
                .row(logical - sb_len)
                .map(|r| r.cells.as_slice())
        }
    }

    /// Whether a visible row is soft-wrapped (its content continues on the next row).
    fn visible_row_wrapped(&self, row: usize) -> bool {
        let sb_len = self.screen.scrollback.total_rows();
        let voff = self.screen.grid.viewport_offset();
        let logical = sb_len.saturating_sub(voff) + row;
        if logical < sb_len {
            self.screen.scrollback.row(logical).map(|r| r.wrapped)
        } else {
            self.screen.grid.row(logical - sb_len).map(|r| r.wrapped)
        }
        .unwrap_or(false)
    }

    /// Detect a clickable URL under the visible cell `(row, col)`. Reconstructs the visible
    /// logical line (joining soft-wrapped rows), scans it for URLs, and returns the matched
    /// link with its on-screen spans, or `None` if the cell isn't part of a URL.
    pub fn link_at(&self, row: usize, col: usize) -> Option<crate::links::Link> {
        let rows = self.screen.grid.rows();
        if row >= rows {
            return None;
        }
        let mut seg_start = row;
        while seg_start > 0 && self.visible_row_wrapped(seg_start - 1) {
            seg_start -= 1;
        }
        let mut seg_end = row;
        while seg_end + 1 < rows && self.visible_row_wrapped(seg_end) {
            seg_end += 1;
        }

        // Flatten the segment into chars + a parallel (row, col) map, skipping wide spacers.
        let mut chars: Vec<char> = Vec::new();
        let mut map: Vec<(usize, usize)> = Vec::new();
        for r in seg_start..=seg_end {
            let Some(cells) = self.visible_row_cells(r) else {
                continue;
            };
            for (c, cell) in cells.iter().enumerate() {
                if cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) {
                    continue;
                }
                chars.push(cell.character);
                map.push((r, c));
            }
        }

        let hover_idx = map.iter().position(|&(r, c)| r == row && c == col)?;
        for (start, end) in crate::links::find_urls(&chars) {
            if hover_idx >= start && hover_idx < end {
                let url: String = chars[start..end].iter().collect();
                return Some(crate::links::Link {
                    url: crate::links::normalize_url(&url),
                    spans: crate::links::group_spans(&map[start..end]),
                });
            }
        }
        None
    }

    /// The URI of an OSC 8 hyperlink id, or `None` for `0` / unknown ids.
    pub fn hyperlink_uri(&self, id: u16) -> Option<&str> {
        self.hyperlinks.uri(id)
    }

    /// An explicit OSC 8 hyperlink under the visible cell `(row, col)`, if any. Unlike
    /// [`Self::link_at`] (which scans visible text for URL-shaped runs), this reads the
    /// hyperlink id the program attached to the cell and gathers every visible cell that
    /// shares that id — so non-contiguous runs tagged with the same `id=` highlight as a
    /// single link on hover. Spans are in visible-row coordinates (0 = top of viewport).
    pub fn hyperlink_at(&self, row: usize, col: usize) -> Option<crate::links::Link> {
        let rows = self.screen.grid.rows();
        if row >= rows {
            return None;
        }
        let cells = self.visible_row_cells(row)?;
        let cell = cells.get(col)?;
        let link_id = self.style(cell.style_id).hyperlink_id;
        if link_id == 0 {
            return None;
        }
        let uri = self.hyperlinks.uri(link_id)?.to_string();

        // Gather every visible cell carrying the same hyperlink id, in reading order, so
        // the whole link underlines together regardless of how it wrapped.
        let mut map: Vec<(usize, usize)> = Vec::new();
        for r in 0..rows {
            let Some(cells) = self.visible_row_cells(r) else {
                continue;
            };
            for (c, cell) in cells.iter().enumerate() {
                if cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) {
                    continue;
                }
                if self.style(cell.style_id).hyperlink_id == link_id {
                    map.push((r, c));
                }
            }
        }
        Some(crate::links::Link {
            url: uri,
            spans: crate::links::group_spans(&map),
        })
    }

    pub fn mouse_mode(&self) -> MouseMode {
        self.mouse_mode
    }

    pub fn sgr_mouse(&self) -> bool {
        self.sgr_mouse
    }

    pub fn urxvt_mouse(&self) -> bool {
        self.urxvt_mouse
    }

    pub fn focus_reporting(&self) -> bool {
        self.focus_reporting
    }

    pub fn bracketed_paste(&self) -> bool {
        self.bracketed_paste
    }

    pub fn application_cursor_mode(&self) -> bool {
        self.application_cursor_mode
    }

    pub fn keyboard_encoding_mode(&self) -> KeyboardEncodingMode {
        if self.keyboard_enhancement_flags != 0 {
            KeyboardEncodingMode::CsiU
        } else if self.modify_other_keys {
            KeyboardEncodingMode::ModifyOtherKeys
        } else {
            KeyboardEncodingMode::Legacy
        }
    }

    pub fn text(&self) -> Vec<String> {
        let mut result = Vec::with_capacity(self.screen.grid.rows());
        for r in 0..self.screen.grid.rows() {
            let mut row_str = String::with_capacity(self.screen.grid.cols());
            for c in 0..self.screen.grid.cols() {
                row_str.push(self.screen.grid.cell(r, c).unwrap().character);
            }
            result.push(row_str);
        }
        result
    }

    /// Whether the cursor lies within both the vertical (top/bottom) and
    /// horizontal (left/right) scroll margins. Line-editing ops (IL/DL) are
    /// no-ops when it does not.
    fn cursor_in_scroll_region(&self) -> bool {
        self.cursor.row >= self.scroll_top
            && self.cursor.row <= self.scroll_bottom
            && self.cursor.col >= self.scroll_left
            && self.cursor.col <= self.scroll_right
    }

    fn wrap_if_needed(&mut self) {
        if self.pending_wrap {
            self.pending_wrap = false;
            // The row being left overflowed the right edge: mark it soft-wrapped so reflow
            // can re-join it with its continuation.
            if let Some(row) = self.screen.grid.row_mut(self.cursor.row) {
                row.wrapped = true;
            }
            self.cursor.col = carriage_return_col(self.cursor.col, self.scroll_left);
            self.cursor.row += 1;
            if self.cursor.row > self.scroll_bottom {
                self.cursor.row = self.scroll_bottom;
                self.scroll_up_fast();
            }
        }
    }

    fn put_char_fast(&mut self, c: char) {
        let width = printable_width(c);
        if width == 0 {
            return;
        }

        self.wrap_if_needed();
        let cols = self.screen.grid.cols();
        if width == 2 && cols < 2 {
            return;
        }
        let (right_edge, _) =
            wrap_bounds(self.cursor.col, cols, self.scroll_left, self.scroll_right);
        if width == 2 && self.cursor.col + 1 > right_edge {
            if self.autowrap {
                self.pending_wrap = true;
                self.wrap_if_needed();
            } else {
                return;
            }
        }

        let row = self.cursor.row;
        let col = self.cursor.col;
        write_cell(
            &mut self.screen,
            row,
            col,
            c,
            self.current_style_id,
            CellFlags::empty(),
        );

        if width == 2 {
            write_cell(
                &mut self.screen,
                row,
                col + 1,
                ' ',
                self.current_style_id,
                CellFlags::WIDE_SPACER_TAIL,
            );
            if let Some(cell) = self.screen.grid.cell_mut(row, col) {
                cell.flags.insert(CellFlags::WIDE);
            }
        }

        let (right_edge, _) =
            wrap_bounds(self.cursor.col, cols, self.scroll_left, self.scroll_right);
        if self.cursor.col + width <= right_edge {
            self.cursor.col += width;
        } else if self.autowrap {
            self.pending_wrap = true;
        }
    }

    /// Write a run of printable ASCII bytes (all width-1) starting at the cursor, bulk-writing
    /// one row-segment at a time and wrapping between segments. Mirrors the semantics of
    /// calling [`Terminal::put_char_fast`] for each byte, but amortizes the per-character
    /// overhead across the whole run.
    fn put_ascii_run(&mut self, mut run: &[u8]) {
        while !run.is_empty() {
            self.wrap_if_needed();
            let cols = self.screen.grid.cols();
            if cols == 0 {
                return;
            }
            let row = self.cursor.row;
            let col = self.cursor.col;
            if col >= cols {
                // Defensive: cursor parked past the last column without pending_wrap. Let the
                // per-char path re-establish a valid position, then resume bulk writing.
                self.put_char_fast(run[0] as char);
                run = &run[1..];
                continue;
            }
            let (right_edge, _) = wrap_bounds(col, cols, self.scroll_left, self.scroll_right);
            let capacity = right_edge + 1 - col;
            let n = capacity.min(run.len());
            write_ascii_cells(&mut self.screen, row, col, &run[..n], self.current_style_id);

            if col + n - 1 < right_edge {
                // Run ended before the wrap column: advance and stop (no pending wrap).
                self.cursor.col = col + n;
            } else if self.autowrap {
                // Filled through the wrap column: park at the edge and arm autowrap, exactly
                // as the per-char path does after writing the last fitting cell.
                self.cursor.col = right_edge;
                self.pending_wrap = true;
            } else if run.len() > n {
                // No autowrap: every further character overwrites the last column, so only
                // the final byte of the run survives there.
                let last = run[run.len() - 1];
                write_ascii_cells(&mut self.screen, row, right_edge, &[last], self.current_style_id);
                self.cursor.col = right_edge;
                return;
            } else {
                self.cursor.col = right_edge;
            }
            run = &run[n..];
        }
    }

    fn line_feed_fast(&mut self) {
        if self.pending_wrap {
            self.pending_wrap = false;
            self.cursor.col = carriage_return_col(self.cursor.col, self.scroll_left);
        }
        let rows = self.screen.grid.rows();
        if self.cursor.row == self.scroll_bottom {
            self.scroll_up_fast();
            if self.screen.grid.viewport_offset() > 0 {
                self.screen.grid.set_needs_auto_scroll();
            }
        } else if self.cursor.row + 1 >= rows {
            self.cursor.row = rows.saturating_sub(1);
        } else {
            self.cursor.row += 1;
        }
    }

    fn scroll_up_fast(&mut self) {
        self.screen.scroll_region_up_within(
            self.scroll_top,
            self.scroll_bottom,
            self.scroll_left,
            self.scroll_right,
            1,
        );
        if self.screen.grid.viewport_offset() > 0 {
            self.screen.grid.set_needs_auto_scroll();
        }
    }

    fn process_plain_text(&mut self, bytes: &[u8]) {
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            match b {
                0x20..=0x7E => {
                    // Bulk-write the maximal run of printable ASCII (all width-1) instead of
                    // dispatching one character at a time. This is the dominant plain-text
                    // case and the per-char path's overhead (width lookup, wide-cell scan,
                    // double wrap_bounds, repeated bounds checks) dwarfs the actual cell write.
                    let start = i;
                    while i < bytes.len() && matches!(bytes[i], 0x20..=0x7E) {
                        i += 1;
                    }
                    self.put_ascii_run(&bytes[start..i]);
                }
                0x0A..=0x0C => {
                    self.line_feed_fast();
                    i += 1;
                }
                0x0D => {
                    self.pending_wrap = false;
                    self.cursor.col = carriage_return_col(self.cursor.col, self.scroll_left);
                    i += 1;
                }
                0x08 => {
                    self.pending_wrap = false;
                    self.cursor.col = self.cursor.col.saturating_sub(1);
                    i += 1;
                }
                0x09 => {
                    self.pending_wrap = false;
                    let next_tab = ((self.cursor.col / 8) + 1) * 8;
                    self.cursor.col = next_tab.min(self.screen.grid.cols() - 1);
                    i += 1;
                }
                0x00..=0x07 | 0x0E..=0x1F => {
                    i += 1;
                }
                0x7F => {
                    i += 1;
                }
                _ => {
                    let start = i;
                    while i < bytes.len() && bytes[i] >= 0x80 {
                        i += 1;
                    }
                    let run = &bytes[start..i];
                    // Inline UTF-8 decode replaces vte on the multibyte text path. The diff
                    // harness flips `force_vte` to route the same run through the vte oracle
                    // for byte-for-byte comparison (see `dispatch_delimited` for the pattern).
                    #[cfg(test)]
                    if self.force_vte {
                        self.advance_vte(run);
                    } else {
                        self.put_utf8_run(run);
                    }
                    #[cfg(not(test))]
                    self.put_utf8_run(run);
                }
            }
        }
    }

    /// Decode a maximal run of bytes `>= 0x80` (gathered by [`Self::process_plain_text`]) as
    /// UTF-8 and emit each `char` through the shared [`Performer::put_char`] width/wrap logic
    /// — no vte. This is a faithful port of vte 0.15's ground-state UTF-8 decode
    /// (`advance_ground` / `advance_partial_utf8`), specialised to a run that contains no
    /// ASCII/ESC bytes (those are framed out before this is called). Parity with the oracle
    /// must hold byte-for-byte, so the surprising-but-real vte behaviors are reproduced:
    ///
    /// * **Invalid (non-incomplete) UTF-8**: each maximal invalid subpart — as defined by
    ///   std's `from_utf8` + `Utf8Error::{valid_up_to, error_len}` (the same algorithm as
    ///   `String::from_utf8_lossy`) — becomes exactly one `U+FFFD`, *except*:
    /// * **A single invalid byte in the C1 range (`0x80..=0x9F`)** is treated by vte as a C1
    ///   control and routed to `execute`, NOT printed. `Performer::execute` is a no-op for
    ///   every C1 code, so the byte is simply dropped (no cell written) — matching the oracle.
    /// * **An incomplete codepoint at the tail of the run** is buffered in `partial_utf8`
    ///   (emitting nothing now) and resumed on the next run, exactly like vte buffering a
    ///   codepoint split across `advance` calls — so a multibyte char split across an ASCII
    ///   gap or a read boundary still decodes to one char rather than two replacements.
    ///
    /// One `Performer` is built per run (matching the old per-run `advance_vte` cost) and
    /// reused across every `char`. `put_utf8_run` only needs `partial_utf8*` and the
    /// `performer()` borrow set (never `self.parser`), so the fields are split out first.
    fn put_utf8_run(&mut self, run: &[u8]) {
        // The partial-codepoint state is just the 4-byte buffer plus its length; copy it out so it can be
        // mutated freely while `performer()` holds a disjoint borrow of every other field,
        // then write it back at the end. (Reborrowing the two fields out of `self` would
        // clash with `performer()`'s whole-`self` reborrow.)
        let mut partial_utf8 = self.partial_utf8;
        let mut partial_utf8_len = self.partial_utf8_len;

        // Scope the `Performer` borrow of `self` so it ends before the partial state is
        // written back below.
        {
            let mut performer = self.performer();
            let mut rest = run;

            // Resume an incomplete codepoint carried over from the previous run, if any.
            if partial_utf8_len != 0 {
                let consumed = Self::drain_partial_utf8(
                    &mut performer,
                    &mut partial_utf8,
                    &mut partial_utf8_len,
                    rest,
                );
                rest = &rest[consumed..];
            }

            while !rest.is_empty() {
                match std::str::from_utf8(rest) {
                    Ok(valid) => {
                        for c in valid.chars() {
                            performer.put_char(c);
                        }
                        break;
                    }
                    Err(err) => {
                        let valid_up_to = err.valid_up_to();
                        // The leading valid prefix is real text; decode it directly.
                        // SAFETY: `valid_up_to()` is by definition a valid-UTF-8 boundary.
                        let valid =
                            unsafe { std::str::from_utf8_unchecked(&rest[..valid_up_to]) };
                        for c in valid.chars() {
                            performer.put_char(c);
                        }
                        match err.error_len() {
                            Some(len) => {
                                // A complete invalid subpart. A lone C1 byte is a control (vte
                                // routes it to `execute`, a no-op here) — everything else is
                                // one replacement char. The 0x80 lower bound of the C1 range is
                                // implicit: this arm only ever sees a `>= 0x80` run (the framing
                                // guarantees it), so any single invalid byte is already >= 0x80.
                                const C1_MAX: u8 = 0x9F;
                                if !(len == 1 && rest[valid_up_to] <= C1_MAX) {
                                    performer.put_char('\u{FFFD}');
                                }
                                rest = &rest[valid_up_to + len..];
                            }
                            None => {
                                // Incomplete codepoint at the run's tail: buffer it (no run
                                // byte is ESC, so vte never short-circuits to U+FFFD here) and
                                // resume next run. The run is `>= 0x80`-only, so the tail is at
                                // most 3 bytes; copy them into the 4-byte partial buffer.
                                let tail = &rest[valid_up_to..];
                                partial_utf8[..tail.len()].copy_from_slice(tail);
                                partial_utf8_len = tail.len();
                                break;
                            }
                        }
                    }
                }
            }
        }

        // Persist any carried-over partial state for the next run.
        self.partial_utf8 = partial_utf8;
        self.partial_utf8_len = partial_utf8_len;
    }

    /// Resume decoding an incomplete UTF-8 codepoint stashed in `partial_utf8` by appending
    /// more bytes from `bytes`. Returns the number of `bytes` consumed. Faithful port of
    /// vte's `advance_partial_utf8`: completes and prints the codepoint when enough bytes
    /// arrive, prints `U+FFFD` if the completed sequence is invalid, or leaves the buffer
    /// partially filled (consuming all of `bytes`) if it is still incomplete.
    fn drain_partial_utf8(
        performer: &mut Performer<'_>,
        partial_utf8: &mut [u8; 4],
        partial_utf8_len: &mut usize,
        bytes: &[u8],
    ) -> usize {
        let old_bytes = *partial_utf8_len;
        let to_copy = bytes.len().min(partial_utf8.len() - old_bytes);
        partial_utf8[old_bytes..old_bytes + to_copy].copy_from_slice(&bytes[..to_copy]);
        *partial_utf8_len += to_copy;

        match std::str::from_utf8(&partial_utf8[..*partial_utf8_len]) {
            // The whole buffer is now valid: print the (single) codepoint and continue.
            Ok(parsed) => {
                let c = parsed.chars().next().expect("non-empty partial buffer");
                performer.put_char(c);
                *partial_utf8_len = 0;
                c.len_utf8() - old_bytes
            }
            Err(err) => {
                let valid_bytes = err.valid_up_to();
                // Some valid bytes means a second codepoint started inside the buffer; we
                // only care about the first, so print it and drop the rest.
                if valid_bytes > 0 {
                    let c = {
                        // SAFETY: `valid_up_to()` is a valid-UTF-8 boundary.
                        let parsed =
                            unsafe { std::str::from_utf8_unchecked(&partial_utf8[..valid_bytes]) };
                        parsed.chars().next().expect("non-empty valid prefix")
                    };
                    performer.put_char(c);
                    *partial_utf8_len = 0;
                    return valid_bytes - old_bytes;
                }
                match err.error_len() {
                    // The completed partial codepoint is invalid: one replacement char.
                    Some(invalid_len) => {
                        performer.put_char('\u{FFFD}');
                        *partial_utf8_len = 0;
                        invalid_len - old_bytes
                    }
                    // Still incomplete: we consumed every byte we were given.
                    None => to_copy,
                }
            }
        }
    }

    /// Differential-test oracle only: the production text/escape paths no longer route
    /// through vte. Kept until Phase 3 removes vte entirely.
    #[cfg_attr(not(test), allow(dead_code))]
    fn advance_vte(&mut self, bytes: &[u8]) {
        // `performer()` borrows every field *except* `parser`, so split `parser` out of
        // `self` first and build the Performer from the disjoint remainder — keeping the
        // borrow set in a single place (`performer()`) while satisfying the borrow checker.
        let parser = &mut self.parser;
        let mut performer = Self::performer_from(
            &mut self.screen,
            &mut self.cursor,
            &mut self.saved_cursor,
            &mut self.current_style,
            &mut self.current_style_id,
            &mut self.pending_wrap,
            &mut self.autowrap,
            &mut self.alt_screen,
            &mut self.alt_saved_cursor,
            &mut self.alt_origin_mode,
            &mut self.alt_application_cursor_mode,
            &mut self.bracketed_paste,
            &mut self.pending_responses,
            &mut self.pending_events,
            &mut self.title,
            &mut self.working_directory,
            &mut self.scroll_top,
            &mut self.scroll_bottom,
            &mut self.scroll_left,
            &mut self.scroll_right,
            &mut self.left_right_margin_mode,
            &mut self.origin_mode,
            &mut self.application_cursor_mode,
            &mut self.synchronized_output,
            &mut self.mouse_mode,
            &mut self.sgr_mouse,
            &mut self.urxvt_mouse,
            &mut self.focus_reporting,
            &mut self.keyboard_enhancement_flags,
            &mut self.keyboard_enhancement_stack,
            &mut self.modify_other_keys,
            &mut self.hyperlinks,
        );
        parser.advance(&mut performer, bytes);
    }

    /// Dispatch one complete, already-framed delimited escape sequence. Routes to the
    /// hand-written [`Terminal::parse_sequence`] in production; the differential test
    /// harness can flip `force_vte` to send it through the vte oracle instead.
    fn dispatch_delimited(&mut self, seq: &[u8]) {
        #[cfg(test)]
        if self.force_vte {
            self.advance_vte(seq);
            return;
        }
        self.parse_sequence(seq);
    }

    /// Hand-written replacement for vte on a complete delimited escape sequence. `seq[0]`
    /// is ESC (0x1B) and the slice is exactly one whole sequence (framing already done by
    /// [`escape_seq_len`]/[`string_control_seq_len`]). Classifies on `seq[1]` and routes to
    /// the shared `*_dispatch_*` bodies on [`Performer`], so behavior matches the vte path.
    fn parse_sequence(&mut self, seq: &[u8]) {
        let Some(&kind) = seq.get(1) else {
            // Lone ESC with no type byte: nothing dispatchable (vte would stay mid-state).
            return;
        };
        match kind {
            b'[' => self.parse_csi(seq),
            b']' | b'P' | b'X' | b'^' | b'_' => self.parse_string_control(seq),
            // ESC with an intermediate (0x20–0x2F) followed by a final byte, or a bare
            // ESC + final byte (e.g. `ESC c` = RIS).
            _ => self.parse_esc(seq),
        }
    }

    /// Parse and dispatch a CSI sequence (`ESC [ … final`). `seq[seq.len()-1]` is the final
    /// byte (0x40–0x7E). The region in between splits into a leading private marker plus
    /// intermediates (collected into `intermediates`) and a numeric parameter region
    /// (digits, `;`, `:`), mirroring vte's grammar.
    fn parse_csi(&mut self, seq: &[u8]) {
        debug_assert!(seq.len() >= 2);
        let final_byte = seq[seq.len() - 1];
        let body = &seq[2..seq.len() - 1];

        // Faithful reproduction of vte's CSI sub-states (CsiEntry / CsiParam /
        // CsiIntermediate / CsiIgnore). Params and subparams are merged into one flat list
        // (vte's `;`/`:` both push into a shared 32-slot buffer); intermediates (0x20–0x2F)
        // plus a *leading* private marker (`< = > ?`, 0x3C–0x3F) go into a 2-slot buffer.
        // A private marker after the first byte, or any param byte after an intermediate,
        // sends the whole sequence to CsiIgnore — which vte drops without dispatching.
        #[derive(PartialEq, Eq)]
        enum St {
            Entry,
            Param,
            Intermediate,
            Ignore,
        }
        const MAX_PARAMS: usize = 32;
        const MAX_INTERMEDIATES: usize = 2;
        let mut intermediates = [0u8; MAX_INTERMEDIATES];
        let mut int_count = 0usize;
        let mut params = [0u16; MAX_PARAMS];
        let mut count = 0usize;
        let mut val: u16 = 0;
        let mut state = St::Entry;

        // Push the pending value as a parameter (`;`/`:` boundary). Mirrors vte's
        // push/extend, which set `ignoring` when the buffer is full but still flatten the
        // same — so for our flat view both separators behave identically.
        macro_rules! push_param {
            () => {{
                if count < MAX_PARAMS {
                    params[count] = val;
                    count += 1;
                }
                val = 0;
            }};
        }
        macro_rules! collect {
            ($b:expr) => {{
                if int_count < MAX_INTERMEDIATES {
                    intermediates[int_count] = $b;
                    int_count += 1;
                }
            }};
        }

        for &b in body {
            match state {
                St::Entry => match b {
                    0x20..=0x2F => {
                        collect!(b);
                        state = St::Intermediate;
                    }
                    0x30..=0x39 => {
                        val = val.saturating_mul(10).saturating_add((b - b'0') as u16);
                        state = St::Param;
                    }
                    0x3A | 0x3B => {
                        push_param!();
                        state = St::Param;
                    }
                    0x3C..=0x3F => {
                        collect!(b);
                        state = St::Param;
                    }
                    _ => {}
                },
                St::Param => match b {
                    0x20..=0x2F => {
                        collect!(b);
                        state = St::Intermediate;
                    }
                    0x30..=0x39 => {
                        val = val.saturating_mul(10).saturating_add((b - b'0') as u16);
                    }
                    0x3A | 0x3B => push_param!(),
                    // A private-marker byte mid-parameter is invalid: vte ignores the rest.
                    0x3C..=0x3F => state = St::Ignore,
                    _ => {}
                },
                St::Intermediate => match b {
                    0x20..=0x2F => collect!(b),
                    // Any param byte after an intermediate is invalid → ignore the sequence.
                    0x30..=0x3F => state = St::Ignore,
                    _ => {}
                },
                St::Ignore => {}
            }
        }

        // A sequence that fell into CsiIgnore is dropped entirely (vte returns to Ground on
        // the final byte without dispatching).
        if state == St::Ignore {
            return;
        }

        // vte's CSI dispatch *always* pushes the pending parameter (0 if no digits were seen
        // since the last separator), so even an empty parameter region yields a single `0`.
        if count < MAX_PARAMS {
            params[count] = val;
            count += 1;
        }

        let mut performer = self.performer();
        performer.csi_dispatch_flat(
            &params[..count],
            &intermediates[..int_count],
            final_byte as char,
        );
    }

    /// Parse and dispatch a string-control sequence. Only OSC (`]`) carries a payload we
    /// act on; DCS/SOS/PM/APC (`P`/`X`/`^`/`_`) are swallowed, matching vte.
    fn parse_string_control(&mut self, seq: &[u8]) {
        if seq[1] != b']' {
            // DCS / SOS / PM / APC: no-op (vte has no hooks wired for these here).
            return;
        }
        // Strip the introducer (`ESC ]`) and the trailing terminator (BEL, or ST = ESC `\`).
        let mut payload = &seq[2..];
        if payload.last() == Some(&0x07) {
            payload = &payload[..payload.len() - 1];
        } else if payload.len() >= 2 && payload[payload.len() - 2] == 0x1B && payload[payload.len() - 1] == b'\\' {
            payload = &payload[..payload.len() - 2];
        }

        // Split on `;` into &[&[u8]] without heap allocation. vte caps OSC at MAX_OSC_PARAMS
        // (16) total fields and discards everything once full — including the bytes of any
        // 17th+ field — so we mirror that: collect up to 16 `;`-delimited fields, then drop
        // the remainder. (OSC 0/2/8 handlers re-join their trailing fields, so a title or URI
        // containing `;` survives intact as long as it fits within the 16-field budget.)
        const MAX_OSC_PARAMS: usize = 16;
        let mut parts: [&[u8]; MAX_OSC_PARAMS] = [b""; MAX_OSC_PARAMS];
        let mut nparts = 0usize;
        let mut start = 0usize;
        let mut full = false;
        for (idx, &b) in payload.iter().enumerate() {
            if b == b';' {
                parts[nparts] = &payload[start..idx];
                nparts += 1;
                start = idx + 1;
                if nparts == MAX_OSC_PARAMS {
                    // Buffer full: vte ignores the rest of the string entirely.
                    full = true;
                    break;
                }
            }
        }
        if !full {
            parts[nparts] = &payload[start..];
            nparts += 1;
        }

        let mut performer = self.performer();
        performer.osc_dispatch_impl(&parts[..nparts]);
    }

    /// Parse and dispatch an ESC sequence: optional intermediates (0x20–0x2F) followed by a
    /// final byte (e.g. `ESC c` = RIS, or `ESC ( B` style designators we currently ignore).
    fn parse_esc(&mut self, seq: &[u8]) {
        // `seq` is `ESC <intermediates…> <final>`. The framing guarantees the final byte
        // is the last byte; everything between it and ESC is intermediates (0x20–0x2F).
        let final_byte = seq[seq.len() - 1];
        let inter = &seq[1..seq.len() - 1];
        let mut intermediates = [0u8; 2];
        let mut int_count = 0usize;
        for &b in inter {
            if int_count < intermediates.len() {
                intermediates[int_count] = b;
                int_count += 1;
            } else {
                // Overflowed intermediates: vte would ignore the dispatch.
                return;
            }
        }
        // RIS (`ESC c`) invalidates any buffered partial UTF-8 codepoint, matching vte
        // (which drops its own `partial_utf8` on reset). The partial fields are Terminal
        // state, not in the `Performer` borrow set, so clear them here — at the layer that
        // owns them — rather than inside `reset_state`. Mirror `esc_dispatch_impl`'s RIS
        // condition exactly; a normal CSI/SGR/OSC escape must NOT clear the partial.
        if int_count == 0 && final_byte == b'c' {
            self.partial_utf8 = [0; 4];
            self.partial_utf8_len = 0;
        }
        let mut performer = self.performer();
        performer.esc_dispatch_impl(&intermediates[..int_count], final_byte);
    }

    /// Build a [`Performer`] borrowing every field this Terminal exposes to the dispatch
    /// bodies *except* `parser`. Used by the hand-written parser paths (which never touch
    /// `parser`); `advance_vte` splits `parser` out first and calls [`Self::performer_from`]
    /// directly so the field/borrow set lives in exactly one place.
    fn performer(&mut self) -> Performer<'_> {
        let Self {
            screen,
            cursor,
            saved_cursor,
            current_style,
            current_style_id,
            pending_wrap,
            autowrap,
            alt_screen,
            alt_saved_cursor,
            alt_origin_mode,
            alt_application_cursor_mode,
            bracketed_paste,
            pending_responses,
            pending_events,
            title,
            working_directory,
            scroll_top,
            scroll_bottom,
            scroll_left,
            scroll_right,
            left_right_margin_mode,
            origin_mode,
            application_cursor_mode,
            synchronized_output,
            mouse_mode,
            sgr_mouse,
            urxvt_mouse,
            focus_reporting,
            keyboard_enhancement_flags,
            keyboard_enhancement_stack,
            modify_other_keys,
            hyperlinks,
            ..
        } = self;
        Self::performer_from(
            screen,
            cursor,
            saved_cursor,
            current_style,
            current_style_id,
            pending_wrap,
            autowrap,
            alt_screen,
            alt_saved_cursor,
            alt_origin_mode,
            alt_application_cursor_mode,
            bracketed_paste,
            pending_responses,
            pending_events,
            title,
            working_directory,
            scroll_top,
            scroll_bottom,
            scroll_left,
            scroll_right,
            left_right_margin_mode,
            origin_mode,
            application_cursor_mode,
            synchronized_output,
            mouse_mode,
            sgr_mouse,
            urxvt_mouse,
            focus_reporting,
            keyboard_enhancement_flags,
            keyboard_enhancement_stack,
            modify_other_keys,
            hyperlinks,
        )
    }

    /// The single source of truth for the `Performer` borrow set: assembles a [`Performer`]
    /// from individual `&mut` field refs. Taking the fields as separate args (rather than
    /// `&mut self`) lets `advance_vte` reborrow `parser` disjointly from these fields without
    /// duplicating the struct literal.
    #[allow(clippy::too_many_arguments)]
    fn performer_from<'a>(
        screen: &'a mut Screen,
        cursor: &'a mut Cursor,
        saved_cursor: &'a mut Cursor,
        current_style: &'a mut Style,
        current_style_id: &'a mut u16,
        pending_wrap: &'a mut bool,
        autowrap: &'a mut bool,
        alt_screen: &'a mut Option<Screen>,
        alt_saved_cursor: &'a mut Option<Cursor>,
        alt_origin_mode: &'a mut Option<bool>,
        alt_application_cursor_mode: &'a mut Option<bool>,
        bracketed_paste: &'a mut bool,
        pending_responses: &'a mut Vec<u8>,
        pending_events: &'a mut Vec<TerminalEvent>,
        title: &'a mut Option<String>,
        working_directory: &'a mut Option<String>,
        scroll_top: &'a mut usize,
        scroll_bottom: &'a mut usize,
        scroll_left: &'a mut usize,
        scroll_right: &'a mut usize,
        left_right_margin_mode: &'a mut bool,
        origin_mode: &'a mut bool,
        application_cursor_mode: &'a mut bool,
        synchronized_output: &'a mut bool,
        mouse_mode: &'a mut MouseMode,
        sgr_mouse: &'a mut bool,
        urxvt_mouse: &'a mut bool,
        focus_reporting: &'a mut bool,
        keyboard_enhancement_flags: &'a mut u8,
        keyboard_enhancement_stack: &'a mut Vec<u8>,
        modify_other_keys: &'a mut bool,
        hyperlinks: &'a mut HyperlinkTable,
    ) -> Performer<'a> {
        Performer {
            screen,
            cursor,
            saved_cursor,
            current_style,
            current_style_id,
            pending_wrap,
            autowrap,
            alt_screen,
            alt_saved_cursor,
            alt_origin_mode,
            alt_application_cursor_mode,
            bracketed_paste,
            pending_responses,
            pending_events,
            title,
            working_directory,
            scroll_top,
            scroll_bottom,
            scroll_left,
            scroll_right,
            left_right_margin_mode,
            origin_mode,
            application_cursor_mode,
            synchronized_output,
            mouse_mode,
            sgr_mouse,
            urxvt_mouse,
            focus_reporting,
            keyboard_enhancement_flags,
            keyboard_enhancement_stack,
            modify_other_keys,
            hyperlinks,
        }
    }
}

fn printable_width(c: char) -> usize {
    c.width().unwrap_or(0).min(2)
}

fn write_cell(
    screen: &mut Screen,
    row: usize,
    col: usize,
    character: char,
    style_id: u16,
    flags: CellFlags,
) {
    erase_overlapped_wide_cells(screen, row, col, 1);
    screen.set_cell_style(row, col, character, style_id);
    if let Some(cell) = screen.grid.cell_mut(row, col) {
        cell.flags = flags;
    }
}

/// Bulk-write a run of printable ASCII cells, clearing any wide-cell pair that straddles the
/// run's boundaries first (the interior is fully overwritten, so only the two edges can leave
/// an orphaned wide head or tail).
fn write_ascii_cells(screen: &mut Screen, row: usize, col: usize, bytes: &[u8], style_id: u16) {
    let n = bytes.len();
    if n == 0 {
        return;
    }
    let cols = screen.grid.cols();
    // Left edge: overwriting a wide-spacer tail orphans its head one cell to the left.
    if col > 0
        && screen
            .grid
            .cell(row, col)
            .is_some_and(|c| c.flags.contains(CellFlags::WIDE_SPACER_TAIL))
    {
        screen.erase_range(row, row + 1, col - 1, col);
    }
    // Right edge: overwriting a wide head orphans its tail one cell to the right.
    let last = col + n - 1;
    if last + 1 < cols
        && screen
            .grid
            .cell(row, last)
            .is_some_and(|c| c.flags.contains(CellFlags::WIDE))
    {
        screen.erase_range(row, row + 1, last + 1, last + 2);
    }
    screen.set_ascii_cells(row, col, bytes, style_id);
}

fn erase_overlapped_wide_cells(screen: &mut Screen, row: usize, col: usize, width: usize) {
    let cols = screen.grid.cols();
    if cols == 0 || col >= cols {
        return;
    }

    let mut start = col;
    let mut end = col.saturating_add(width).min(cols);
    let mut changed = true;
    while changed {
        changed = false;
        let scan_start = start;
        let scan_end = end;
        let mut c = scan_start;
        while c < scan_end {
            if let Some(cell) = screen.grid.cell(row, c) {
                if cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) && c > 0 && c - 1 < start {
                    start = c - 1;
                    changed = true;
                }
                if cell.flags.contains(CellFlags::WIDE) && c + 2 > end {
                    end = (c + 2).min(cols);
                    changed = true;
                }
            }
            c += 1;
        }
    }

    screen.erase_range(row, row + 1, start, end);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OversizedEscape {
    Csi,
    EscIntermediate,
    StringControl { pending_esc: bool },
}

impl OversizedEscape {
    fn from_escape_tail(bytes: &[u8]) -> Option<Self> {
        match bytes.get(1).copied()? {
            b'[' => Some(Self::Csi),
            b']' | b'P' | b'X' | b'^' | b'_' => Some(Self::StringControl {
                pending_esc: bytes.last() == Some(&0x1B),
            }),
            introducer if introducer.wrapping_sub(0x20) < 0x10 => Some(Self::EscIntermediate),
            _ => None,
        }
    }
}

fn consume_oversized_escape(discarding: &mut OversizedEscape, bytes: &[u8]) -> Option<usize> {
    match discarding {
        OversizedEscape::Csi => bytes
            .iter()
            .position(|byte| (0x40..=0x7E).contains(byte))
            .map(|pos| pos + 1),
        OversizedEscape::EscIntermediate => bytes
            .iter()
            .position(|byte| (0x30..=0x7E).contains(byte))
            .map(|pos| pos + 1),
        OversizedEscape::StringControl { pending_esc } => {
            let mut i = 0;
            if *pending_esc {
                if bytes.first() == Some(&b'\\') {
                    return Some(1);
                }
                *pending_esc = false;
            }

            while i < bytes.len() {
                match bytes[i] {
                    0x07 => return Some(i + 1),
                    0x1B => match bytes.get(i + 1) {
                        Some(b'\\') => return Some(i + 2),
                        Some(_) => {}
                        None => {
                            *pending_esc = true;
                            return None;
                        }
                    },
                    _ => {}
                }
                i += 1;
            }
            None
        }
    }
}

/// Length of the escape sequence beginning at `bytes[0]` (which must be ESC), or `None`
/// if the sequence is not yet terminated within `bytes` — in which case the caller should
/// buffer the remainder and resume once more bytes arrive.
fn escape_seq_len(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 2 {
        return None; // lone ESC; the type byte hasn't arrived yet
    }
    match bytes[1] {
        b'[' => {
            for (i, byte) in bytes.iter().enumerate().skip(2) {
                if (0x40..=0x7E).contains(byte) {
                    return Some(i + 1);
                }
            }
            None
        }
        // OSC, DCS, SOS, PM, and APC are string controls. They consume an
        // arbitrary payload until BEL or ST (ESC \). If the terminator is split
        // across reads, buffer the whole sequence rather than letting the payload
        // leak through the plain-text fast path.
        b']' | b'P' | b'X' | b'^' | b'_' => string_control_seq_len(bytes),
        _ => {
            if bytes[1].wrapping_sub(0x20) < 0x10 {
                for (i, byte) in bytes.iter().enumerate().skip(2) {
                    if (0x30..=0x7E).contains(byte) {
                        return Some(i + 1);
                    }
                }
                None
            } else {
                Some(2)
            }
        }
    }
}

fn string_control_seq_len(bytes: &[u8]) -> Option<usize> {
    let mut i = 2;
    while i < bytes.len() {
        match bytes[i] {
            0x07 => return Some(i + 1), // BEL terminator
            0x1B => match bytes.get(i + 1) {
                Some(b'\\') => return Some(i + 2), // ST terminator (ESC \)
                Some(_) => {}                      // stray ESC in the string; keep scanning
                None => return None,               // ST may be split across reads
            },
            _ => {}
        }
        i += 1;
    }
    None
}

fn erase_display_impl(screen: &mut Screen, cursor: &Cursor, mode: u16) {
    let row = cursor.row;
    let col = cursor.col;
    let cols = screen.grid.cols();
    let rows = screen.grid.rows();
    match mode {
        0 => {
            screen.erase_range(row, row + 1, col, cols);
            for r in (row + 1)..rows {
                screen.erase_range(r, r + 1, 0, cols);
            }
        }
        1 => {
            for r in 0..row {
                screen.erase_range(r, r + 1, 0, cols);
            }
            screen.erase_range(row, row + 1, 0, col + 1);
        }
        2 => {
            for r in 0..rows {
                screen.erase_range(r, r + 1, 0, cols);
            }
        }
        _ => {}
    }
}

fn erase_line_impl(screen: &mut Screen, cursor: &Cursor, mode: u16) {
    let row = cursor.row;
    let col = cursor.col;
    match mode {
        0 => screen.erase_range(row, row + 1, col, screen.grid.cols()),
        1 => screen.erase_range(row, row + 1, 0, col + 1),
        2 => screen.erase_range(row, row + 1, 0, screen.grid.cols()),
        _ => {}
    }
}

/// Target column for cursor-forward (CUF), honoring the right margin when the
/// cursor sits at or left of it; otherwise it stops at the screen edge.
fn cursor_forward_col(col: usize, n: usize, cols: usize, right: usize) -> usize {
    let target = col.saturating_add(n);
    if col <= right {
        target.min(right)
    } else {
        target.min(cols.saturating_sub(1))
    }
}

/// Target column for cursor-back (CUB), honoring the left margin when the
/// cursor sits at or right of it; otherwise it stops at column 0.
fn cursor_back_col(col: usize, n: usize, left: usize) -> usize {
    let target = col.saturating_sub(n);
    if col >= left {
        target.max(left)
    } else {
        target
    }
}

/// Column the cursor returns to on carriage return: the left margin when the
/// cursor is at or past it, otherwise column 0.
fn carriage_return_col(col: usize, left: usize) -> usize {
    if col >= left { left } else { 0 }
}

/// Right edge at which autowrap triggers, and the column to wrap to. Within the
/// horizontal margins this is `(right_margin, left_margin)`; outside them it is
/// `(screen_edge, 0)`.
fn wrap_bounds(col: usize, cols: usize, left: usize, right: usize) -> (usize, usize) {
    if col <= right {
        (right, left)
    } else {
        (cols.saturating_sub(1), 0)
    }
}

/// Apply DECSLRM (`CSI Pl ; Pr s`), setting the left/right margins. Returns
/// whether a valid region was applied. Parameters are 1-based; 0/absent means
/// the respective screen edge. A region narrower than two columns is rejected.
fn decslrm_apply(
    params: &[u16],
    cols: usize,
    scroll_left: &mut usize,
    scroll_right: &mut usize,
) -> bool {
    if cols == 0 {
        return false;
    }
    let left_param = params.first().copied().unwrap_or(0) as usize;
    let right_param = params.get(1).copied().unwrap_or(0) as usize;
    let left = left_param.saturating_sub(1);
    let right = if right_param == 0 {
        cols - 1
    } else {
        (right_param - 1).min(cols - 1)
    };
    if left < right && right < cols {
        *scroll_left = left;
        *scroll_right = right;
        true
    } else {
        false
    }
}

fn sgr_apply_impl(current_style: &mut Style, params: &[u16]) {
    let mut i = 0;
    while i < params.len() {
        match params[i] {
            0 => {
                // SGR reset clears text attributes but not the OSC 8 hyperlink, which
                // is opened/closed only via OSC 8 and spans whatever SGR runs occur.
                let link = current_style.hyperlink_id;
                *current_style = Style::default();
                current_style.hyperlink_id = link;
            }
            1 => current_style.attributes |= Attributes::BOLD,
            2 => current_style.attributes |= Attributes::DIM,
            3 => current_style.attributes |= Attributes::ITALIC,
            4 => current_style.attributes |= Attributes::UNDERLINE,
            7 => current_style.attributes |= Attributes::INVERSE,
            9 => current_style.attributes |= Attributes::STRIKETHROUGH,
            // SGR 22 clears both bold and dim per ECMA-48 (they share the
            // intensity attribute).
            22 => current_style
                .attributes
                .remove(Attributes::BOLD | Attributes::DIM),
            23 => current_style.attributes.remove(Attributes::ITALIC),
            24 => current_style.attributes.remove(Attributes::UNDERLINE),
            27 => current_style.attributes.remove(Attributes::INVERSE),
            29 => current_style.attributes.remove(Attributes::STRIKETHROUGH),
            30..=37 => {
                current_style.foreground = Color::Indexed((params[i] - 30) as u8);
            }
            90..=97 => {
                current_style.foreground = Color::Indexed((params[i] - 90 + 8) as u8);
            }
            38 if i + 1 < params.len() => match params[i + 1] {
                5 if i + 2 < params.len() => {
                    current_style.foreground = Color::Indexed(params[i + 2] as u8);
                    i += 2;
                }
                2 if i + 4 < params.len() => {
                    current_style.foreground = Color::Rgb(
                        params[i + 2] as u8,
                        params[i + 3] as u8,
                        params[i + 4] as u8,
                    );
                    i += 4;
                }
                _ => {}
            },
            39 => current_style.foreground = Color::Default,
            40..=47 => {
                current_style.background = Color::Indexed((params[i] - 40) as u8);
            }
            100..=107 => {
                current_style.background = Color::Indexed((params[i] - 100 + 8) as u8);
            }
            48 if i + 1 < params.len() => match params[i + 1] {
                5 if i + 2 < params.len() => {
                    current_style.background = Color::Indexed(params[i + 2] as u8);
                    i += 2;
                }
                2 if i + 4 < params.len() => {
                    current_style.background = Color::Rgb(
                        params[i + 2] as u8,
                        params[i + 3] as u8,
                        params[i + 4] as u8,
                    );
                    i += 4;
                }
                _ => {}
            },
            49 => current_style.background = Color::Default,
            // SGR 58: set underline color (same sub-parameter grammar as 38/48).
            58 if i + 1 < params.len() => match params[i + 1] {
                5 if i + 2 < params.len() => {
                    current_style.underline_color = Color::Indexed(params[i + 2] as u8);
                    i += 2;
                }
                2 if i + 4 < params.len() => {
                    current_style.underline_color = Color::Rgb(
                        params[i + 2] as u8,
                        params[i + 3] as u8,
                        params[i + 4] as u8,
                    );
                    i += 4;
                }
                _ => {}
            },
            // SGR 59: reset underline color to follow the foreground.
            59 => current_style.underline_color = Color::Default,
            53 => current_style.attributes |= Attributes::OVERLINE,
            55 => current_style.attributes.remove(Attributes::OVERLINE),
            _ => {}
        }
        i += 1;
    }
}

struct Performer<'a> {
    screen: &'a mut Screen,
    cursor: &'a mut Cursor,
    saved_cursor: &'a mut Cursor,
    current_style: &'a mut Style,
    current_style_id: &'a mut u16,
    pending_wrap: &'a mut bool,
    autowrap: &'a mut bool,
    alt_screen: &'a mut Option<Screen>,
    alt_saved_cursor: &'a mut Option<Cursor>,
    alt_origin_mode: &'a mut Option<bool>,
    alt_application_cursor_mode: &'a mut Option<bool>,
    bracketed_paste: &'a mut bool,
    pending_responses: &'a mut Vec<u8>,
    pending_events: &'a mut Vec<TerminalEvent>,
    title: &'a mut Option<String>,
    working_directory: &'a mut Option<String>,
    scroll_top: &'a mut usize,
    scroll_bottom: &'a mut usize,
    scroll_left: &'a mut usize,
    scroll_right: &'a mut usize,
    left_right_margin_mode: &'a mut bool,
    origin_mode: &'a mut bool,
    application_cursor_mode: &'a mut bool,
    synchronized_output: &'a mut bool,
    mouse_mode: &'a mut MouseMode,
    sgr_mouse: &'a mut bool,
    urxvt_mouse: &'a mut bool,
    focus_reporting: &'a mut bool,
    keyboard_enhancement_flags: &'a mut u8,
    keyboard_enhancement_stack: &'a mut Vec<u8>,
    modify_other_keys: &'a mut bool,
    hyperlinks: &'a mut HyperlinkTable,
}

fn push_response(buf: &mut Vec<u8>, response: &[u8]) {
    buf.extend_from_slice(response);
}

impl Performer<'_> {
    fn cursor_in_scroll_region(&self) -> bool {
        self.cursor.row >= *self.scroll_top
            && self.cursor.row <= *self.scroll_bottom
            && self.cursor.col >= *self.scroll_left
            && self.cursor.col <= *self.scroll_right
    }

    fn wrap_if_needed(&mut self) {
        if *self.pending_wrap {
            *self.pending_wrap = false;
            // The row being left overflowed the right edge: mark it soft-wrapped so reflow
            // can re-join it with its continuation.
            if let Some(row) = self.screen.grid.row_mut(self.cursor.row) {
                row.wrapped = true;
            }
            self.cursor.col = carriage_return_col(self.cursor.col, *self.scroll_left);
            self.cursor.row += 1;
            if self.cursor.row > *self.scroll_bottom {
                self.cursor.row = *self.scroll_bottom;
                self.scroll_up();
            }
        }
    }

    fn put_char(&mut self, c: char) {
        let width = printable_width(c);
        if width == 0 {
            return;
        }

        self.wrap_if_needed();
        let cols = self.screen.grid.cols();
        if width == 2 && cols < 2 {
            return;
        }
        let (right_edge, _) =
            wrap_bounds(self.cursor.col, cols, *self.scroll_left, *self.scroll_right);
        if width == 2 && self.cursor.col + 1 > right_edge {
            if *self.autowrap {
                *self.pending_wrap = true;
                self.wrap_if_needed();
            } else {
                return;
            }
        }

        let row = self.cursor.row;
        let col = self.cursor.col;
        write_cell(
            self.screen,
            row,
            col,
            c,
            *self.current_style_id,
            CellFlags::empty(),
        );

        if width == 2 {
            write_cell(
                self.screen,
                row,
                col + 1,
                ' ',
                *self.current_style_id,
                CellFlags::WIDE_SPACER_TAIL,
            );
            if let Some(cell) = self.screen.grid.cell_mut(row, col) {
                cell.flags.insert(CellFlags::WIDE);
            }
        }

        let (right_edge, _) =
            wrap_bounds(self.cursor.col, cols, *self.scroll_left, *self.scroll_right);
        if self.cursor.col + width <= right_edge {
            self.cursor.col += width;
        } else if *self.autowrap {
            *self.pending_wrap = true;
        }
    }

    fn line_feed(&mut self) {
        if *self.pending_wrap {
            *self.pending_wrap = false;
            self.cursor.col = carriage_return_col(self.cursor.col, *self.scroll_left);
        }
        let rows = self.screen.grid.rows();
        if self.cursor.row == *self.scroll_bottom {
            self.scroll_up();
        } else if self.cursor.row + 1 >= rows {
            self.cursor.row = rows.saturating_sub(1);
        } else {
            self.cursor.row += 1;
        }
    }

    fn scroll_up(&mut self) {
        let top = *self.scroll_top;
        let bottom = *self.scroll_bottom;
        let left = *self.scroll_left;
        let right = *self.scroll_right;
        self.screen
            .scroll_region_up_within(top, bottom, left, right, 1);
        if self.screen.grid.viewport_offset() > 0 {
            self.screen.grid.set_needs_auto_scroll();
        }
    }

    fn reset_state(&mut self) {
        let rows = self.screen.grid.rows();
        let cols = self.screen.grid.cols();
        self.screen.release_all_cells();
        *self.screen = Screen::new(rows, cols);
        *self.cursor = Cursor::default();
        *self.saved_cursor = Cursor::default();
        *self.current_style = Style::default();
        *self.current_style_id = 0;
        *self.pending_wrap = false;
        *self.autowrap = true;
        *self.alt_screen = None;
        *self.alt_saved_cursor = None;
        *self.alt_origin_mode = None;
        *self.alt_application_cursor_mode = None;
        *self.bracketed_paste = false;
        *self.scroll_top = 0;
        *self.scroll_bottom = rows.saturating_sub(1);
        *self.scroll_left = 0;
        *self.scroll_right = cols.saturating_sub(1);
        *self.left_right_margin_mode = false;
        *self.origin_mode = false;
        *self.application_cursor_mode = false;
        *self.synchronized_output = false;
        *self.mouse_mode = MouseMode::None;
        *self.sgr_mouse = false;
        *self.urxvt_mouse = false;
        *self.focus_reporting = false;
        *self.keyboard_enhancement_flags = 0;
        self.keyboard_enhancement_stack.clear();
        *self.modify_other_keys = false;
        // RIS returns to power-on state, so drop the tracked title/cwd. Already-queued
        // host events (pending_events) are left intact — they were requested before the
        // reset and dropping them would surprise the program.
        *self.title = None;
        *self.working_directory = None;
    }

    fn save_cursor_state(&mut self) {
        *self.saved_cursor = self.cursor.clone();
    }

    fn restore_cursor_state(&mut self) {
        self.cursor.row = self.saved_cursor.row.min(self.screen.grid.rows() - 1);
        self.cursor.col = self.saved_cursor.col.min(self.screen.grid.cols() - 1);
        self.cursor.visible = self.saved_cursor.visible;
        self.cursor.shape = self.saved_cursor.shape;
        self.cursor.blink = self.saved_cursor.blink;
        *self.pending_wrap = false;
    }

    fn enter_alternate_screen(&mut self) {
        self.enter_alternate_screen_impl(true);
    }

    fn enter_alternate_screen_without_cursor_save(&mut self) {
        self.enter_alternate_screen_impl(false);
    }

    fn enter_alternate_screen_impl(&mut self, save_cursor: bool) {
        if self.alt_screen.is_some() {
            return;
        }
        if save_cursor {
            *self.alt_saved_cursor = Some(self.cursor.clone());
            *self.alt_origin_mode = Some(*self.origin_mode);
            *self.alt_application_cursor_mode = Some(*self.application_cursor_mode);
        } else {
            *self.alt_saved_cursor = None;
            *self.alt_origin_mode = None;
            *self.alt_application_cursor_mode = None;
        }
        let rows = self.screen.grid.rows();
        let cols = self.screen.grid.cols();
        let mut fresh = Screen::new(rows, cols);
        fresh.disable_scrollback();
        let old_screen = std::mem::replace(self.screen, fresh);
        *self.current_style_id = self
            .screen
            .styles
            .lookup_or_insert(self.current_style.clone());
        *self.alt_screen = Some(old_screen);
        *self.cursor = Cursor::default();
        *self.pending_wrap = false;
        *self.scroll_top = 0;
        *self.scroll_bottom = rows.saturating_sub(1);
        *self.scroll_left = 0;
        *self.scroll_right = cols.saturating_sub(1);
        *self.origin_mode = false;
        *self.application_cursor_mode = false;
    }

    fn leave_alternate_screen(&mut self) {
        self.leave_alternate_screen_impl(true);
    }

    fn leave_alternate_screen_without_cursor_restore(&mut self) {
        self.leave_alternate_screen_impl(false);
    }

    fn leave_alternate_screen_impl(&mut self, restore_cursor: bool) {
        if let Some(alt) = self.alt_screen.take() {
            self.screen.release_all_cells();
            *self.screen = alt;
            *self.current_style_id = self
                .screen
                .styles
                .lookup_or_insert(self.current_style.clone());
            if restore_cursor {
                if let Some(saved) = self.alt_saved_cursor.take() {
                    *self.cursor = saved;
                }
                if let Some(saved) = self.alt_origin_mode.take() {
                    *self.origin_mode = saved;
                }
                if let Some(saved) = self.alt_application_cursor_mode.take() {
                    *self.application_cursor_mode = saved;
                }
            } else {
                self.alt_saved_cursor.take();
                self.alt_origin_mode.take();
                self.alt_application_cursor_mode.take();
                self.cursor.row = self.cursor.row.min(self.screen.grid.rows() - 1);
                self.cursor.col = self.cursor.col.min(self.screen.grid.cols() - 1);
            }
            *self.pending_wrap = false;
        }
    }

    fn set_private_mode(&mut self, mode: u16, enabled: bool) {
        match mode {
            1 => *self.application_cursor_mode = enabled,
            6 => {
                *self.origin_mode = enabled;
                if enabled {
                    self.cursor.row = *self.scroll_top;
                    self.cursor.col = *self.scroll_left;
                }
            }
            7 => *self.autowrap = enabled,
            12 => self.cursor.blink = enabled,
            25 => self.cursor.visible = enabled,
            1000 if enabled => {
                *self.mouse_mode = MouseMode::Normal;
            }
            1002 if enabled => {
                *self.mouse_mode = MouseMode::ButtonEvent;
            }
            1003 if enabled => {
                *self.mouse_mode = MouseMode::AnyEvent;
            }
            1000 if !enabled && *self.mouse_mode == MouseMode::Normal => {
                *self.mouse_mode = MouseMode::None;
            }
            1002 if !enabled && *self.mouse_mode == MouseMode::ButtonEvent => {
                *self.mouse_mode = MouseMode::None;
            }
            1003 if !enabled && *self.mouse_mode == MouseMode::AnyEvent => {
                *self.mouse_mode = MouseMode::None;
            }
            1004 => *self.focus_reporting = enabled,
            1006 => *self.sgr_mouse = enabled,
            1015 => *self.urxvt_mouse = enabled,
            // DECLRMM (mode 69): enable/disable left/right margin support. Turning
            // it off resets the margins to the full screen width.
            69 => {
                *self.left_right_margin_mode = enabled;
                if !enabled {
                    *self.scroll_left = 0;
                    *self.scroll_right = self.screen.grid.cols().saturating_sub(1);
                }
            }
            // Legacy alternate screen (mode 47): switch buffers without saving or
            // restoring the cursor, the same behavior as 1047 in this model.
            47 if enabled => self.enter_alternate_screen_without_cursor_save(),
            47 => self.leave_alternate_screen_without_cursor_restore(),
            1047 if enabled => self.enter_alternate_screen_without_cursor_save(),
            1047 => self.leave_alternate_screen_without_cursor_restore(),
            1048 if enabled => self.save_cursor_state(),
            1048 => self.restore_cursor_state(),
            1049 if enabled => self.enter_alternate_screen(),
            1049 => self.leave_alternate_screen(),
            2004 => *self.bracketed_paste = enabled,
            2026 => *self.synchronized_output = enabled,
            _ => {}
        }
    }

    fn report_private_mode(&mut self, mode: u16) {
        let value = match mode {
            1 if *self.application_cursor_mode => 1,
            6 if *self.origin_mode => 1,
            7 if *self.autowrap => 1,
            25 if self.cursor.visible => 1,
            1000 if *self.mouse_mode == MouseMode::Normal => 1,
            1002 if *self.mouse_mode == MouseMode::ButtonEvent => 1,
            1003 if *self.mouse_mode == MouseMode::AnyEvent => 1,
            1004 if *self.focus_reporting => 1,
            1006 if *self.sgr_mouse => 1,
            1015 if *self.urxvt_mouse => 1,
            69 if *self.left_right_margin_mode => 1,
            47 if self.alt_screen.is_some() => 1,
            1047 if self.alt_screen.is_some() => 1,
            1049 if self.alt_screen.is_some() => 1,
            2004 if *self.bracketed_paste => 1,
            2026 if *self.synchronized_output => 1,
            _ => 2,
        };
        push_response(
            self.pending_responses,
            format!("\x1b[?{mode};{value}$y").as_bytes(),
        );
    }

    fn set_keyboard_enhancement_flags(&mut self, flags: u16, mode: u16) {
        let flags = (flags & 0xff) as u8;
        match mode {
            2 => *self.keyboard_enhancement_flags |= flags,
            3 => *self.keyboard_enhancement_flags &= !flags,
            _ => *self.keyboard_enhancement_flags = flags,
        }
    }

    fn push_keyboard_enhancement_flags(&mut self, flags: u16) {
        const MAX_KEYBOARD_STACK_DEPTH: usize = 32;
        if self.keyboard_enhancement_stack.len() == MAX_KEYBOARD_STACK_DEPTH {
            self.keyboard_enhancement_stack.remove(0);
        }
        self.keyboard_enhancement_stack
            .push(*self.keyboard_enhancement_flags);
        *self.keyboard_enhancement_flags = (flags & 0xff) as u8;
    }

    fn pop_keyboard_enhancement_flags(&mut self, count: u16) {
        let count = count.max(1) as usize;
        let mut restored = None;
        for _ in 0..count {
            restored = self.keyboard_enhancement_stack.pop();
            if restored.is_none() {
                break;
            }
        }
        *self.keyboard_enhancement_flags = restored.unwrap_or(0);
    }

    fn handle_keyboard_protocol(
        &mut self,
        params: &[u16],
        intermediates: &[u8],
        action: char,
    ) -> bool {
        match (intermediates, action) {
            (b"=", 'u') => {
                let flags = params.first().copied().unwrap_or(0);
                let mode = params.get(1).copied().unwrap_or(1);
                self.set_keyboard_enhancement_flags(flags, mode);
                true
            }
            (b">", 'u') => {
                let flags = params.first().copied().unwrap_or(0);
                self.push_keyboard_enhancement_flags(flags);
                true
            }
            (b"<", 'u') => {
                let count = params.first().copied().unwrap_or(1);
                self.pop_keyboard_enhancement_flags(count);
                true
            }
            (b"?", 'u') => {
                push_response(
                    self.pending_responses,
                    format!("\x1b[?{}u", *self.keyboard_enhancement_flags).as_bytes(),
                );
                true
            }
            (b">", 'm') if params.first() == Some(&4) => {
                *self.modify_other_keys = params.get(1).copied().unwrap_or(0) != 0;
                true
            }
            _ => false,
        }
    }

    fn handle_query(&mut self, params: &[u16], intermediates: &[u8], action: char) {
        match action {
            'n' if intermediates.is_empty() => {
                let ps = params.first().copied().unwrap_or(0);
                match ps {
                    5 => push_response(self.pending_responses, b"\x1b[0n"),
                    6 => {
                        let row = self.cursor.row + 1;
                        let col = self.cursor.col + 1;
                        push_response(
                            self.pending_responses,
                            format!("\x1b[{row};{col}R").as_bytes(),
                        );
                    }
                    _ => {}
                }
            }
            'c' => match intermediates {
                [] if params.first().copied().unwrap_or(0) == 0 => {
                    push_response(self.pending_responses, b"\x1b[?1;2c")
                }
                [b'?'] => push_response(self.pending_responses, b"\x1b[?1;2c"),
                [b'>'] => push_response(self.pending_responses, b"\x1b[>1;2;3c"),
                _ => {}
            },
            't' if intermediates.is_empty() && params.first() == Some(&18) => {
                let rows = self.screen.grid.rows();
                let cols = self.screen.grid.cols();
                push_response(
                    self.pending_responses,
                    format!("\x1b[8;{rows};{cols}t").as_bytes(),
                );
            }
            'p' if intermediates == [b'?', b'$'] => {
                let mode = params.first().copied().unwrap_or(0);
                self.report_private_mode(mode);
            }
            _ => {}
        }
    }
}

impl vte::Perform for Performer<'_> {
    fn print(&mut self, c: char) {
        self.put_char(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x0A..=0x0C => self.line_feed(),
            0x0D => {
                *self.pending_wrap = false;
                self.cursor.col = carriage_return_col(self.cursor.col, *self.scroll_left);
            }
            0x08 => {
                *self.pending_wrap = false;
                self.cursor.col = self.cursor.col.saturating_sub(1);
            }
            0x09 => {
                *self.pending_wrap = false;
                let next_tab = ((self.cursor.col / 8) + 1) * 8;
                self.cursor.col = next_tab.min(self.screen.grid.cols() - 1);
            }
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        // Flatten vte's `;`-params and `:`-subparams into one list, exactly as the
        // hand-written parser does, then route through the shared dispatch body.
        let params: Vec<u16> = params.iter().flat_map(|sub| sub.iter().copied()).collect();
        self.csi_dispatch_flat(&params, intermediates, action);
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        self.osc_dispatch_impl(params);
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        self.esc_dispatch_impl(intermediates, byte);
    }
}

impl Performer<'_> {
    /// Dispatch a CSI sequence from a FLAT param list (subparams already merged into
    /// the single list, empty fields as 0). Shared by the vte `Perform` impl and the
    /// hand-written [`Terminal::parse_sequence`].
    fn csi_dispatch_flat(&mut self, params: &[u16], intermediates: &[u8], action: char) {
        *self.pending_wrap = false;
        if self.handle_keyboard_protocol(params, intermediates, action) {
            return;
        }

        if intermediates == b"?" {
            match action {
                'h' => {
                    for mode in params {
                        self.set_private_mode(*mode, true);
                    }
                }
                'l' => {
                    for mode in params {
                        self.set_private_mode(*mode, false);
                    }
                }
                _ => self.handle_query(params, intermediates, action),
            }
            return;
        }

        // DECSCUSR — set cursor style: `CSI Ps SP q` (final 'q' with a space intermediate).
        if action == 'q' && intermediates == b" " {
            let (shape, blink) = match params.first().copied().unwrap_or(0) {
                0 | 1 => (CursorShape::Block, true),
                2 => (CursorShape::Block, false),
                3 => (CursorShape::Underline, true),
                4 => (CursorShape::Underline, false),
                5 => (CursorShape::Beam, true),
                6 => (CursorShape::Beam, false),
                _ => return,
            };
            self.cursor.shape = shape;
            self.cursor.blink = blink;
            return;
        }

        if matches!(action, 'n' | 'c' | 't') {
            self.handle_query(params, intermediates, action);
            return;
        }
        if action == 'p' && intermediates == [b'?', b'$'] {
            self.handle_query(params, intermediates, action);
            return;
        }

        match action {
            'A' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                if *self.origin_mode {
                    self.cursor.row = self.cursor.row.saturating_sub(n).max(*self.scroll_top);
                } else {
                    self.cursor.row = self.cursor.row.saturating_sub(n);
                }
            }
            'B' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                let max_row = if *self.origin_mode {
                    *self.scroll_bottom
                } else {
                    self.screen.grid.rows() - 1
                };
                self.cursor.row = (self.cursor.row + n).min(max_row);
            }
            'C' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                let cols = self.screen.grid.cols();
                self.cursor.col = cursor_forward_col(self.cursor.col, n, cols, *self.scroll_right);
            }
            'D' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                self.cursor.col = cursor_back_col(self.cursor.col, n, *self.scroll_left);
            }
            'H' => {
                let row = params.first().copied().unwrap_or(1).max(1) as usize;
                let col = params.get(1).copied().unwrap_or(1).max(1) as usize;
                if *self.origin_mode {
                    let abs_row = *self.scroll_top + row.saturating_sub(1);
                    self.cursor.row = abs_row.min(*self.scroll_bottom);
                    self.cursor.col =
                        (*self.scroll_left + col.saturating_sub(1)).min(*self.scroll_right);
                } else {
                    self.cursor.row = (row.saturating_sub(1)).min(self.screen.grid.rows() - 1);
                    self.cursor.col = (col.saturating_sub(1)).min(self.screen.grid.cols() - 1);
                }
            }
            'J' => {
                let mode = params.first().copied().unwrap_or(0);
                erase_display_impl(self.screen, self.cursor, mode);
            }
            'K' => {
                let mode = params.first().copied().unwrap_or(0);
                erase_line_impl(self.screen, self.cursor, mode);
            }
            'm' => {
                sgr_apply_impl(self.current_style, params);
                *self.current_style_id = self
                    .screen
                    .styles
                    .lookup_or_insert(self.current_style.clone());
            }
            's' => {
                if *self.left_right_margin_mode {
                    // DECSLRM: set left/right margins and home the cursor.
                    let cols = self.screen.grid.cols();
                    if decslrm_apply(params, cols, self.scroll_left, self.scroll_right) {
                        self.cursor.row = if *self.origin_mode {
                            *self.scroll_top
                        } else {
                            0
                        };
                        self.cursor.col = if *self.origin_mode {
                            *self.scroll_left
                        } else {
                            0
                        };
                    }
                } else {
                    *self.saved_cursor = self.cursor.clone();
                }
            }
            'u' => {
                self.cursor.row = self.saved_cursor.row.min(self.screen.grid.rows() - 1);
                self.cursor.col = self.saved_cursor.col.min(self.screen.grid.cols() - 1);
                self.cursor.visible = self.saved_cursor.visible;
            }
            'r' => {
                let top_param = params.first().copied().unwrap_or(0);
                let bottom_param = params.get(1).copied().unwrap_or(0);
                let rows = self.screen.grid.rows();
                let top_raw = if top_param == 0 {
                    0
                } else {
                    top_param as usize
                };
                let bottom_raw = if bottom_param == 0 {
                    rows
                } else {
                    bottom_param as usize
                };
                if top_raw == 0 || top_raw < bottom_raw {
                    let top = top_raw.saturating_sub(1).min(rows.saturating_sub(2));
                    let bottom = (bottom_raw.saturating_sub(1))
                        .max(top.saturating_add(1))
                        .min(rows.saturating_sub(1));
                    if top < bottom && bottom < rows {
                        *self.scroll_top = top;
                        *self.scroll_bottom = bottom;
                        self.cursor.row = if *self.origin_mode { top } else { 0 };
                        self.cursor.col = if *self.origin_mode {
                            *self.scroll_left
                        } else {
                            0
                        };
                    }
                }
            }
            'S' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen.scroll_region_up_within(
                    *self.scroll_top,
                    *self.scroll_bottom,
                    *self.scroll_left,
                    *self.scroll_right,
                    n,
                );
                if self.screen.grid.viewport_offset() > 0 {
                    self.screen.grid.set_needs_auto_scroll();
                }
            }
            'T' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen.scroll_region_down_within(
                    *self.scroll_top,
                    *self.scroll_bottom,
                    *self.scroll_left,
                    *self.scroll_right,
                    n,
                );
            }
            'L' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                if self.cursor_in_scroll_region() {
                    let cursor_row = self.cursor.row;
                    let max_n = *self.scroll_bottom - cursor_row + 1;
                    let n = n.min(max_n);
                    self.screen.scroll_region_down_within(
                        cursor_row,
                        *self.scroll_bottom,
                        *self.scroll_left,
                        *self.scroll_right,
                        n,
                    );
                }
            }
            'M' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                if self.cursor_in_scroll_region() {
                    let cursor_row = self.cursor.row;
                    let max_n = *self.scroll_bottom - cursor_row + 1;
                    let n = n.min(max_n);
                    self.screen.scroll_region_up_within(
                        cursor_row,
                        *self.scroll_bottom,
                        *self.scroll_left,
                        *self.scroll_right,
                        n,
                    );
                    if self.screen.grid.viewport_offset() > 0 {
                        self.screen.grid.set_needs_auto_scroll();
                    }
                }
            }
            '@' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .insert_chars(self.cursor.row, self.cursor.col, n, *self.scroll_right);
            }
            'P' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .delete_chars(self.cursor.row, self.cursor.col, n, *self.scroll_right);
            }
            'X' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen.erase_chars(self.cursor.row, self.cursor.col, n);
            }
            _ => {}
        }
    }

    /// Dispatch an OSC sequence from its already-split params. Shared by the vte
    /// `Perform` impl and the hand-written [`Terminal::parse_sequence`].
    fn osc_dispatch_impl(&mut self, params: &[&[u8]]) {
        if params.is_empty() {
            return;
        }
        let code = match std::str::from_utf8(params[0])
            .ok()
            .and_then(|s| s.parse::<u16>().ok())
        {
            Some(c) => c,
            None => return,
        };
        match code {
            // OSC 0 = set icon name + window title; OSC 2 = set window title.
            // The title text may itself contain `;`, which vte splits into separate
            // params, so rejoin everything after the code.
            0 | 2 if params.len() > 1 => {
                let title = join_osc_params(&params[1..]);
                *self.title = Some(title.clone());
                self.pending_events.push(TerminalEvent::SetTitle(title));
            }
            // OSC 7 = report working directory as a `file://host/path` URI.
            7 => {
                if let Some(uri) = params.get(1).and_then(|p| std::str::from_utf8(p).ok())
                    && let Some(path) = parse_osc7_path(uri)
                {
                    *self.working_directory = Some(path.clone());
                    self.pending_events
                        .push(TerminalEvent::SetWorkingDirectory(path));
                }
            }
            // OSC 8 = hyperlink (VTE/iTerm2 spec). Form: `8 ; params ; URI`.
            // `params` is a colon-separated key=value list (we read `id=`); an empty
            // URI closes the active link. The URI may itself contain `;`, which vte
            // splits, so rejoin everything after the params field.
            8 => {
                let params_field = params.get(1).map(|p| String::from_utf8_lossy(p));
                let id_param = params_field
                    .as_deref()
                    .and_then(parse_hyperlink_id)
                    .unwrap_or("");
                let uri = if params.len() > 2 {
                    join_osc_params(&params[2..])
                } else {
                    String::new()
                };
                let link_id = self.hyperlinks.intern(id_param, &uri);
                self.current_style.hyperlink_id = link_id;
                *self.current_style_id =
                    self.screen.styles.lookup_or_insert(self.current_style.clone());
            }
            // OSC 52 = clipboard. Form: `52 ; <selection> ; <base64 | ?>`.
            // We honor writes; read requests (`?`) are ignored, since exposing the host
            // clipboard to the program is an exfiltration vector (deny-by-default, as in
            // Ghostty's `clipboard-read = deny`).
            52 => {
                if let Some(&data) = params.get(2)
                    && data != b"?"
                    && let Some(text) = decode_base64(data).and_then(|b| String::from_utf8(b).ok())
                {
                    // params[1] is the selection target: `p`/`s` = primary, anything else
                    // (commonly `c` or empty) = clipboard.
                    let selection = params.get(1).copied().unwrap_or(b"");
                    let primary = selection == b"p" || selection == b"s";
                    self.pending_events
                        .push(TerminalEvent::ClipboardWrite { primary, text });
                }
            }
            _ => {}
        }
    }

    /// Dispatch an ESC sequence. Shared by the vte `Perform` impl and the
    /// hand-written [`Terminal::parse_sequence`]. Today only `ESC c` (RIS) does anything.
    fn esc_dispatch_impl(&mut self, intermediates: &[u8], byte: u8) {
        if intermediates.is_empty() && byte == b'c' {
            self.reset_state();
        }
    }
}

/// Rejoin OSC parameters that vte split on `;` back into a single string (used for
/// titles, which may legitimately contain semicolons).
fn join_osc_params(params: &[&[u8]]) -> String {
    let mut out = String::new();
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        out.push_str(&String::from_utf8_lossy(p));
    }
    out
}

/// Extract the `id=` value from an OSC 8 params field (`key=value` pairs separated
/// by `:`, e.g. `id=foo:bar=baz`). Returns `None` if no `id` key is present.
fn parse_hyperlink_id(params: &str) -> Option<&str> {
    params
        .split(':')
        .find_map(|kv| kv.strip_prefix("id="))
}

/// Parse an OSC 7 `file://host/path` URI into a percent-decoded filesystem path.
/// Returns `None` if the URI is not a `file://` URI.
fn parse_osc7_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    // `rest` is `host/path`; the path starts at the first `/` (an empty host is common).
    let path = match rest.find('/') {
        Some(idx) => &rest[idx..],
        None => "/",
    };
    Some(percent_decode(path))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Minimal standard-alphabet base64 decoder (RFC 4648). Skips padding and whitespace;
/// returns `None` on any invalid character. Avoids pulling in a base64 dependency.
fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    fn sextet(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &c in input {
        // Skip padding and any ASCII whitespace — multiplexers (e.g. tmux) wrap long
        // OSC 52 payloads with embedded newlines/spaces.
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        acc = (acc << 6) | sextet(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod parser_diff_tests {
    //! Differential harness: feed identical input through the hand-written
    //! [`Terminal::parse_sequence`] and through the vte oracle (`force_vte`), then assert
    //! the resulting [`Terminal`] state is byte-for-byte identical. Any divergence is a
    //! bug in the hand-written parser.
    use super::*;

    /// Compare every observable piece of state between two terminals processed from the
    /// same input. Panics with a descriptive message on the first mismatch.
    fn assert_terminals_equal(a: &Terminal, b: &Terminal, label: &str) {
        let rows = a.screen.grid.rows();
        let cols = a.screen.grid.cols();
        assert_eq!(
            (rows, cols),
            (b.screen.grid.rows(), b.screen.grid.cols()),
            "{label}: grid dimensions differ"
        );

        // Every live grid cell: character, flags, and the *resolved* style (style ids are
        // per-screen table indices, so compare the styles they point at, not the raw ids).
        for r in 0..rows {
            for c in 0..cols {
                let ca = a.screen.grid.cell(r, c).unwrap();
                let cb = b.screen.grid.cell(r, c).unwrap();
                assert_eq!(
                    ca.character, cb.character,
                    "{label}: cell ({r},{c}) char differs: {:?} vs {:?}",
                    ca.character, cb.character
                );
                assert_eq!(
                    ca.flags, cb.flags,
                    "{label}: cell ({r},{c}) flags differ"
                );
                assert_eq!(
                    a.style(ca.style_id),
                    b.style(cb.style_id),
                    "{label}: cell ({r},{c}) style differs"
                );
            }
        }

        // Cursor.
        assert_eq!(a.cursor.row, b.cursor.row, "{label}: cursor.row");
        assert_eq!(a.cursor.col, b.cursor.col, "{label}: cursor.col");
        assert_eq!(a.cursor.visible, b.cursor.visible, "{label}: cursor.visible");
        assert_eq!(a.cursor.shape, b.cursor.shape, "{label}: cursor.shape");
        assert_eq!(a.cursor.blink, b.cursor.blink, "{label}: cursor.blink");

        // Saved cursor (DECSC / CSI s) — affects later restores.
        assert_eq!(
            a.saved_cursor.row, b.saved_cursor.row,
            "{label}: saved_cursor.row"
        );
        assert_eq!(
            a.saved_cursor.col, b.saved_cursor.col,
            "{label}: saved_cursor.col"
        );

        // Current SGR style.
        assert_eq!(
            a.current_style, b.current_style,
            "{label}: current_style"
        );

        // Host-facing buffers: PTY replies (DSR/DA/…) and host events (title/cwd/clipboard).
        assert_eq!(
            a.pending_responses, b.pending_responses,
            "{label}: pending_responses (PTY replies) differ"
        );
        assert_eq!(
            a.pending_events, b.pending_events,
            "{label}: pending_events differ"
        );

        // Title / working directory.
        assert_eq!(a.title, b.title, "{label}: title");
        assert_eq!(
            a.working_directory, b.working_directory,
            "{label}: working_directory"
        );

        // Scroll region (vertical + horizontal margins) and margin mode.
        assert_eq!(a.scroll_top, b.scroll_top, "{label}: scroll_top");
        assert_eq!(a.scroll_bottom, b.scroll_bottom, "{label}: scroll_bottom");
        assert_eq!(a.scroll_left, b.scroll_left, "{label}: scroll_left");
        assert_eq!(a.scroll_right, b.scroll_right, "{label}: scroll_right");
        assert_eq!(
            a.left_right_margin_mode, b.left_right_margin_mode,
            "{label}: left_right_margin_mode"
        );

        // Mode flags.
        assert_eq!(a.autowrap, b.autowrap, "{label}: autowrap");
        assert_eq!(a.origin_mode, b.origin_mode, "{label}: origin_mode");
        assert_eq!(
            a.application_cursor_mode, b.application_cursor_mode,
            "{label}: application_cursor_mode"
        );
        assert_eq!(
            a.synchronized_output, b.synchronized_output,
            "{label}: synchronized_output"
        );
        assert_eq!(a.bracketed_paste, b.bracketed_paste, "{label}: bracketed_paste");
        assert_eq!(a.mouse_mode, b.mouse_mode, "{label}: mouse_mode");
        assert_eq!(a.sgr_mouse, b.sgr_mouse, "{label}: sgr_mouse");
        assert_eq!(a.urxvt_mouse, b.urxvt_mouse, "{label}: urxvt_mouse");
        assert_eq!(a.focus_reporting, b.focus_reporting, "{label}: focus_reporting");
        assert_eq!(a.pending_wrap, b.pending_wrap, "{label}: pending_wrap");

        // Keyboard protocol state.
        assert_eq!(
            a.keyboard_enhancement_flags, b.keyboard_enhancement_flags,
            "{label}: keyboard_enhancement_flags"
        );
        assert_eq!(
            a.keyboard_enhancement_stack, b.keyboard_enhancement_stack,
            "{label}: keyboard_enhancement_stack"
        );
        assert_eq!(
            a.modify_other_keys, b.modify_other_keys,
            "{label}: modify_other_keys"
        );

        // Alternate-screen presence (full alt-grid contents are exercised when the input
        // writes to it before switching back).
        assert_eq!(
            a.alt_screen.is_some(),
            b.alt_screen.is_some(),
            "{label}: alt_screen presence"
        );
    }

    /// Run `input` through a fresh hand-parser Terminal and a fresh vte-oracle Terminal and
    /// assert their resulting state matches.
    fn check(input: &[u8], label: &str) {
        let mut hand = Terminal::new(24, 80);
        let mut oracle = Terminal::new(24, 80);
        oracle.set_force_vte(true);
        hand.process(input);
        oracle.process(input);
        assert_terminals_equal(&hand, &oracle, label);
    }

    #[test]
    fn fixture_mixed_output_matches_oracle() {
        check(
            include_bytes!("../tests/fixtures/mixed-output.ansi"),
            "fixture: mixed-output.ansi",
        );
    }

    #[test]
    fn handcrafted_csi_with_intermediates_match_oracle() {
        let cases: &[&[u8]] = &[
            b"\x1b[?25h",
            b"\x1b[?25l",
            b"\x1b[?1049h",
            b"\x1b[?1049l",
            b"\x1b[?1000;1006h",
            b"\x1b[?1000;1006l",
            b"\x1b[?2004h",
            b"\x1b[?69h\x1b[3;40s",
            b"\x1b[ q",
            b"\x1b[2 q",
            b"\x1b[6 q",
            b"\x1b[6n",
            b"\x1b[5n",
            b"\x1b[0c",
            b"\x1b[c",
            b"\x1b[>c",
            b"\x1b[?c",
            b"\x1b[18t",
            b"\x1b[?6$p",
            b"\x1b[?25$p",
            b"\x1b[>1u",
            b"\x1b[=5u",
            b"\x1b[=5;3u",
            b"\x1b[<u",
            b"\x1b[?u",
            b"\x1b[>4;1m",
            b"\x1b[>4;2m",
            b"\x1b[3;5H",
            b"\x1b[H",
            b"\x1b[;5H",
            b"\x1b[10;20r",
            // CsiIgnore transitions: vte drops these entirely.
            b"\x1b[ 5q",  // intermediate then digit → ignore
            b"\x1b[2>m",  // param then non-leading private marker → ignore
            b"\x1b[?2>h", // leading marker, param, then second marker → ignore
            b"\x1b[$ p",  // intermediate run with no param/marker
        ];
        for case in cases {
            check(case, &format!("csi: {:?}", String::from_utf8_lossy(case)));
        }
    }

    #[test]
    fn handcrafted_sgr_match_oracle() {
        let cases: &[&[u8]] = &[
            b"\x1b[1;31m",
            b"\x1b[0m",
            b"\x1b[38;2;255;0;0m",
            b"\x1b[38:2:255:0:0m",
            b"\x1b[48;5;200m",
            b"\x1b[38;5;42mX\x1b[0m",
            b"\x1b[1;2;3;4;7;9mhello\x1b[22;24m",
            b"\x1b[58:2:10:20:30m",
            b"\x1b[90;107mbright\x1b[m",
            b"\x1b[mplain",
            // Colon and semicolon forms producing the same color.
            b"\x1b[38;2;1;2;3mA\x1b[38:2:1:2:3mB",
        ];
        for case in cases {
            check(case, &format!("sgr: {:?}", String::from_utf8_lossy(case)));
        }
    }

    #[test]
    fn handcrafted_osc_match_oracle() {
        let cases: &[&[u8]] = &[
            b"\x1b]0;title;with;semicolons\x07",
            b"\x1b]2;t\x1b\\",
            b"\x1b]2;plain title\x07",
            b"\x1b]7;file:///home/u\x07",
            b"\x1b]7;file://host/some/path\x1b\\",
            b"\x1b]8;id=x;https://e.com\x07hello\x1b]8;;\x07",
            b"\x1b]8;;https://no-id.example\x07link\x1b]8;;\x07",
            // OSC 52 clipboard write ("hi" base64).
            b"\x1b]52;c;aGk=\x07",
            b"\x1b]52;p;aGk=\x07",
            // OSC 52 read request (ignored).
            b"\x1b]52;c;?\x07",
            // Unknown OSC code (ignored).
            b"\x1b]9;notification\x07",
            // Many semicolons in a title: exercises the field-split cap; the re-join must
            // reproduce vte's full title regardless of how the fields are bucketed.
            b"\x1b]2;a;b;c;d;e;f;g;h;i;j;k;l;m;n;o;p;q;r;s\x07",
        ];
        for case in cases {
            check(case, &format!("osc: {:?}", String::from_utf8_lossy(case)));
        }
    }

    #[test]
    fn handcrafted_esc_and_mixed_match_oracle() {
        let cases: &[&[u8]] = &[
            b"\x1bc",
            b"hello\x1bcworld",
            b"\x1b[31mred\x1bcdefault",
            // String controls that are swallowed (DCS/APC/PM/SOS).
            b"\x1bP1;2|stuff\x1b\\after",
            b"\x1b^private message\x1b\\after",
            b"\x1b_application\x1b\\after",
            // A dense realistic stream mixing text, SGR, cursor moves, modes, OSC.
            b"\x1b[2J\x1b[H\x1b[1;32mPROMPT\x1b[0m $ \x1b]0;shell\x07\x1b[?25l\
              ls -la\r\n\x1b[?25h\x1b[38;2;100;150;200mfile.txt\x1b[m\r\n",
        ];
        for case in cases {
            check(case, &format!("esc/mixed: {:?}", String::from_utf8_lossy(case)));
        }
    }

    #[test]
    fn handcrafted_utf8_text_match_oracle() {
        let cases: &[&[u8]] = &[
            // CJK (3-byte each) — width-2 wide chars.
            "你好世界".as_bytes(),
            "日本語テスト".as_bytes(),
            // Emoji (4-byte).
            "😀🎉🚀".as_bytes(),
            // Emoji with variation selector and ZWJ family sequence.
            "👨‍👩‍👧".as_bytes(),
            "❤️ \u{2764}\u{FE0F}".as_bytes(),
            // Combining marks (zero-width) on base letters.
            "e\u{0301}a\u{0300}o\u{0302}".as_bytes(),
            // Standalone zero-width chars (ZWJ, ZWNJ, ZW space).
            "a\u{200D}b\u{200C}c\u{200B}d".as_bytes(),
            // Mixed ASCII + wide + emoji interleaved.
            "hi 你好 :) 🎉 end".as_bytes(),
            // 2-byte sequences (Latin-1 supplement, Cyrillic, Greek).
            "café Ω Привет".as_bytes(),
        ];
        for case in cases {
            check(case, &format!("utf8: {:?}", String::from_utf8_lossy(case)));
        }
    }

    #[test]
    fn handcrafted_utf8_wide_autowrap_match_oracle() {
        // Position wide (width-2) chars so the run crosses the right edge of an 80-col grid,
        // exercising the WIDE + pending_wrap boundary. Pad ASCII so a wide char lands on the
        // last column (odd/even offsets) and just past it.
        let mut cases: Vec<Vec<u8>> = Vec::new();
        for pad in 76..=80 {
            let mut s = vec![b'x'; pad];
            s.extend_from_slice("你好世界".as_bytes());
            cases.push(s);
        }
        // A long wide-char run with no ASCII, forcing multiple autowrap boundaries.
        cases.push("漢字".repeat(60).into_bytes());
        for case in &cases {
            check(case, &format!("utf8-wrap: len {}", case.len()));
        }
    }

    #[test]
    fn handcrafted_invalid_utf8_match_oracle() {
        // Each maximal invalid subpart must become exactly one U+FFFD, matching vte.
        let cases: &[&[u8]] = &[
            // Lone continuation byte.
            b"\x80",
            b"a\x80b",
            // Truncated multibyte at end of run (no following byte).
            b"\xE6\x97",
            b"abc\xE6\x97",
            // Truncated multibyte followed by ASCII (run ends at the ASCII boundary, so the
            // truncated head is its own subpart; ASCII is processed separately).
            b"\xE6\x97Z",
            // Truncated 4-byte sequence.
            b"\xF0\x9F",
            b"\xF0\x9F\x98",
            // Overlong encodings (invalid).
            b"\xC0\x80",
            b"\xE0\x80\x80",
            b"\xF0\x80\x80\x80",
            // Invalid lead bytes.
            b"\xFF",
            b"\xFE",
            b"\xFF\xFE",
            // Surrogate range (not valid UTF-8).
            b"\xED\xA0\x80",
            // Invalid bytes interleaved with valid multibyte text ("你" = E4 BD A0).
            b"\x80\xE4\xBD\xA0\xFF",
            // Valid emoji, then a lone continuation, then valid CJK.
            b"\xF0\x9F\x98\x80\x80\xE4\xBD\xA0",
            // Sequence of several bad bytes (each a separate subpart).
            b"\xFF\xFF\xFF",
            // Continuation byte after a valid 2-byte char (extra trailing continuation).
            b"\xC3\xA9\xA9",
        ];
        for case in cases {
            check(case, &format!("invalid-utf8: {:02x?}", case));
        }
    }

    #[test]
    fn handcrafted_split_utf8_across_runs_match_oracle() {
        // A multibyte codepoint whose bytes are separated by an ASCII gap or an escape
        // sequence is split into separate `>= 0x80` runs by the plain-text framing. The vte
        // oracle buffers the partial codepoint across `advance` calls; `put_utf8_run` must
        // reproduce that via its own `partial_utf8` carry-over (else it would emit two
        // replacements instead of one decoded char). These all flow through a single
        // `process` call so the carry-over happens run-to-run within one parse.
        let cases: &[&[u8]] = &[
            // "你" (E4 BD A0) split by a literal ASCII byte between the 2nd and 3rd byte.
            b"\xE4\xBDx\xA0",
            // Split by an escape sequence (SGR) mid-codepoint.
            b"\xE4\xBD\x1b[1m\xA0",
            // 4-byte emoji split: first 2 bytes, ASCII, last 2 bytes.
            b"\xF0\x9Fok\x98\x80",
            // Partial head that, once resumed, turns out invalid → one replacement.
            b"\xE4\xBDx\x28",
        ];
        for case in cases {
            check(case, &format!("split-utf8: {:02x?}", case));
        }
    }

    #[test]
    fn handcrafted_split_utf8_across_process_calls_match_oracle() {
        // The same carry-over, but split across separate `process` calls (real PTY reads),
        // so the partial buffer must survive between calls just like vte's parser state.
        let chunks: &[&[&[u8]]] = &[
            &[b"\xE4\xBD", b"\xA0"],            // "你" in two reads
            &[b"\xF0\x9F", b"\x98", b"\x80"],   // "😀" in three reads
            &[b"a\xE6\x97", b"b"],              // truncated head, then unrelated ASCII
            &[b"\xC3", b"\xA9end"],             // "é" split, then more text
        ];
        for chunk_set in chunks {
            let mut hand = Terminal::new(24, 80);
            let mut oracle = Terminal::new(24, 80);
            oracle.set_force_vte(true);
            for chunk in *chunk_set {
                hand.process(chunk);
                oracle.process(chunk);
            }
            assert_terminals_equal(&hand, &oracle, &format!("split-process: {chunk_set:02x?}"));
        }
    }

    #[test]
    fn handcrafted_ris_mid_codepoint_drops_partial_match_oracle() {
        // RIS (`ESC c`) invalidates any buffered partial UTF-8 codepoint, matching vte:
        // the resuming continuation byte is then a lone continuation (one U+FFFD) instead of
        // completing the dropped head. Contrast with a CSI/SGR escape, which does NOT reset
        // parser state and so lets the partial survive and complete (covered separately
        // below and in `handcrafted_split_utf8_across_runs_match_oracle`).
        let cases: &[&[u8]] = &[
            // "你" (E4 BD A0) head, RIS, then the completing byte 0xA0 (a lone continuation
            // above the C1 range → U+FFFD on both paths since the partial is dropped).
            b"\xE4\xBD\x1bc\xA0",
            // Same, but the resuming byte is in the 0x80..=0x9F C1 range (a control vte
            // routes to `execute`, a no-op — nothing printed).
            b"\xE4\xBD\x1bc\x90",
            // 4-byte emoji (F0 9F 98 80) truncated to its first two bytes, RIS, then resume.
            b"\xF0\x9F\x1bc\x98\x80",
            // RIS with the partial fully buffered, then valid ASCII after reset.
            b"\xE4\xBD\x1bcOK",
        ];
        for case in cases {
            check(case, &format!("ris-mid-codepoint: {:02x?}", case));
        }
    }

    #[test]
    fn handcrafted_csi_mid_codepoint_keeps_partial_match_oracle() {
        // Guard: a normal CSI/SGR escape mid-codepoint must NOT clear the partial — the head
        // survives and completes into a single decoded char on both paths. (Pins that the RIS
        // fix above is RIS-specific and does not regress the CSI case.)
        check(b"\xE4\xBD\x1b[1m\xA0", "csi-mid-codepoint: keeps partial");
    }

    #[test]
    fn handcrafted_ris_mid_codepoint_across_process_calls_match_oracle() {
        // The partial is buffered in one `process` call; the next call delivers RIS + the
        // resuming byte. The dropped-partial behavior must survive across `process` calls
        // (real PTY reads), just like the carry-over does.
        let chunks: &[&[&[u8]]] = &[
            &[b"\xE4\xBD", b"\x1bc\xA0"], // head, then RIS + resume in the next read
            &[b"\xF0\x9F", b"\x1bc", b"\x98\x80"], // emoji head, RIS, then resume bytes
        ];
        for chunk_set in chunks {
            let mut hand = Terminal::new(24, 80);
            let mut oracle = Terminal::new(24, 80);
            oracle.set_force_vte(true);
            for chunk in *chunk_set {
                hand.process(chunk);
                oracle.process(chunk);
            }
            assert_terminals_equal(
                &hand,
                &oracle,
                &format!("ris-mid-codepoint-process: {chunk_set:02x?}"),
            );
        }
    }

    #[test]
    fn handcrafted_invalid_utf8_with_escapes_match_oracle() {
        // Invalid bytes interleaved with escape sequences and ASCII — exercises the
        // framing/plain-text split together with the U+FFFD replacement parity.
        let cases: &[&[u8]] = &[
            b"\x1b[31m\xFFred\x1b[0m",
            b"hi\x80\x1b[1mbold\x1b[m\xE6\x97",
            b"\x1b[H\xF0\x9F\x98\x80\x80done",
            b"\xE4\xBD\xA0\x1b[32m\xFF\x1b[m",
        ];
        for case in cases {
            check(
                case,
                &format!("invalid-utf8+esc: {:02x?}", case),
            );
        }
    }
}
