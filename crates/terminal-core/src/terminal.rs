use crate::cell::{Attributes, Cell, CellFlags, Color};
use crate::grid::PromptMark;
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
/// complete across reads. Beyond this the partial is dispatched as-is rather than buffered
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
    /// `put_utf8_run` (a multibyte sequence split across reads / across an ASCII gap),
    /// so a codepoint split across reads still decodes to one char rather than two
    /// replacements. Max codepoint length is 4 bytes.
    partial_utf8: [u8; 4],
    partial_utf8_len: usize,
    pending_wrap: bool,
    /// True right after a ZWJ (U+200D): the next printable codepoint joins the previous
    /// cell's grapheme cluster instead of starting a new cell. Any control byte or escape
    /// sequence cancels it.
    pending_zwj: bool,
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
}

impl Terminal {
    pub fn new(rows: usize, cols: usize) -> Self {
        Terminal {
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
            pending_zwj: false,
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
        }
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
        // An escape sequence between a ZWJ and the next codepoint cancels the join.
        self.pending_zwj = false;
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
        self.pending_zwj = false;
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

    /// Absolute logical rows (scrollback first, then the live grid) that begin a shell prompt
    /// (`OSC 133 ; A`), oldest first. Empty unless a shell-integration script is emitting OSC
    /// 133. Built in one O(total_rows) sweep; the result is tiny (one entry per prompt).
    fn prompt_rows(&self) -> Vec<usize> {
        let sb_len = self.screen.scrollback.total_rows();
        let mut rows = Vec::new();
        for (i, row) in self.screen.scrollback.iter_rows().enumerate() {
            if row.prompt == PromptMark::Prompt {
                rows.push(i);
            }
        }
        for r in 0..self.screen.grid.rows() {
            if self
                .screen
                .grid
                .row(r)
                .is_some_and(|row| row.prompt == PromptMark::Prompt)
            {
                rows.push(sb_len + r);
            }
        }
        rows
    }

    /// Scroll the viewport so the previous (older) shell prompt sits at the top of the screen.
    /// "Previous" is the nearest prompt strictly above the current top line, so repeated calls
    /// walk back through command history one prompt at a time. Returns whether the viewport
    /// moved (false when there is no older prompt, or it is already at the top).
    pub fn scroll_to_prev_prompt(&mut self) -> bool {
        let top = self.viewport_top_logical();
        let Some(&target) = self.prompt_rows().iter().rev().find(|&&r| r < top) else {
            return false;
        };
        self.scroll_viewport_to_logical_top(target)
    }

    /// Mirror of [`Self::scroll_to_prev_prompt`] toward newer prompts. The nearest prompt
    /// strictly below the current top is brought to the top (or as close as the bottom of the
    /// buffer allows). Returns whether the viewport moved.
    pub fn scroll_to_next_prompt(&mut self) -> bool {
        let top = self.viewport_top_logical();
        let Some(&target) = self.prompt_rows().iter().find(|&&r| r > top) else {
            return false;
        };
        self.scroll_viewport_to_logical_top(target)
    }

    /// Absolute logical row currently shown at the top of the viewport. The renderer maps
    /// visible row 0 to `scrollback_len - viewport_offset` (see [`Self::visible_row_cells`]).
    fn viewport_top_logical(&self) -> usize {
        self.screen
            .scrollback
            .total_rows()
            .saturating_sub(self.screen.grid.viewport_offset())
    }

    /// Scroll so absolute logical row `logical_row` is the top visible row, clamped to the
    /// scrollable range. Returns whether the offset changed.
    fn scroll_viewport_to_logical_top(&mut self, logical_row: usize) -> bool {
        let sb_len = self.screen.scrollback.total_rows();
        // offset measured up from the bottom; row `sb_len` (first grid row) is offset 0.
        let new_offset = sb_len.saturating_sub(logical_row);
        let current = self.screen.grid.viewport_offset();
        if new_offset == current {
            return false;
        }
        self.screen
            .grid
            .scroll_viewport(new_offset as isize - current as isize);
        // `scroll_viewport` clamps to the max offset; report movement against the real result.
        self.screen.grid.viewport_offset() != current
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
            let row_ref = if row < sb_len {
                self.screen.scrollback.row(row)
            } else {
                self.screen.grid.row(row - sb_len)
            };
            let Some(row_ref) = row_ref else {
                continue;
            };
            let mut line = String::new();
            for col in first..=last {
                let Some(cell) = row_ref.cells.get(col) else {
                    break;
                };
                if cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) {
                    continue;
                }
                line.push(cell.character);
                // A cluster cell contributes all of its codepoints, not just the
                // representative: copy/paste must round-trip the full grapheme.
                if cell.flags.contains(CellFlags::HAS_GRAPHEME)
                    && let Some(continuation) = row_ref.cluster_continuation(col)
                {
                    line.extend(continuation.iter().copied());
                }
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

    /// Find every occurrence of `query` in scrollback + the live grid, in buffer order
    /// (oldest first), case-insensitively. See [`crate::search::search_screen`].
    pub fn search(&self, query: &str) -> Vec<crate::search::SearchMatch> {
        crate::search::search_screen(&self.screen, query)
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
        // The head is written with its WIDE flag directly (any wide pair previously
        // overlapping the target was erased by `write_cell`'s slow path before the
        // write, so the flag cannot leak onto stale neighbors); re-fetching the cell
        // to OR the flag in afterwards cost a full row lookup per wide glyph.
        let head_flags = if width == 2 {
            CellFlags::WIDE
        } else {
            CellFlags::empty()
        };
        write_cell(
            &mut self.screen,
            row,
            col,
            c,
            self.current_style_id,
            head_flags,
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
        // An ASCII codepoint right after a ZWJ joins the previous cell's cluster
        // (degenerate, but mirrors the per-char path). One predictable branch per run.
        if self.pending_zwj {
            self.pending_zwj = false;
            if let Some(&first) = run.first() {
                if let Some(col) = cluster_target_col(&self.screen, &self.cursor, self.pending_wrap)
                {
                    self.screen
                        .append_grapheme(self.cursor.row, col, first as char);
                }
                run = &run[1..];
            }
        }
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
                write_ascii_cells(
                    &mut self.screen,
                    row,
                    right_edge,
                    &[last],
                    self.current_style_id,
                );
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
                    i += printable_ascii_run_len(&bytes[i..]);
                    self.put_ascii_run(&bytes[start..i]);
                }
                0x0A..=0x0C => {
                    self.pending_zwj = false;
                    self.line_feed_fast();
                    i += 1;
                }
                0x0D => {
                    self.pending_wrap = false;
                    self.pending_zwj = false;
                    self.cursor.col = carriage_return_col(self.cursor.col, self.scroll_left);
                    i += 1;
                }
                0x08 => {
                    self.pending_wrap = false;
                    self.pending_zwj = false;
                    self.cursor.col = self.cursor.col.saturating_sub(1);
                    i += 1;
                }
                0x09 => {
                    self.pending_wrap = false;
                    self.pending_zwj = false;
                    let next_tab = ((self.cursor.col / 8) + 1) * 8;
                    self.cursor.col = next_tab.min(self.screen.grid.cols() - 1);
                    i += 1;
                }
                0x00..=0x07 | 0x0E..=0x1F => {
                    // Any C0 control ends an in-progress ZWJ join.
                    self.pending_zwj = false;
                    i += 1;
                }
                0x7F => {
                    self.pending_zwj = false;
                    i += 1;
                }
                _ => {
                    // Gather the maximal run of bytes `>= 0x80` (the UTF-8 multibyte stretch).
                    // SWAR finds the boundary 8 bytes at a time; mirror of the printable-ASCII
                    // scan above.
                    let start = i;
                    i += non_ascii_run_len(&bytes[i..]);
                    let run = &bytes[start..i];
                    // Common case: no codepoint is carried over from a previous run and the
                    // whole run is valid UTF-8 (the dominant CJK/emoji streaming case). Decode
                    // once and bulk-write via `put_simple_str`, which batches stretches of
                    // simple same-width glyphs. Anything with a carried partial or an invalid
                    // byte falls back to the per-char `put_utf8_run`, which owns the exact
                    // U+FFFD / C1-drop / partial-carry semantics. `put_utf8_run` is left
                    // byte-identical to keep the hot ASCII path's codegen unperturbed.
                    if self.partial_utf8_len == 0
                        && let Ok(valid) = std::str::from_utf8(run)
                    {
                        self.performer().put_simple_str(valid);
                        continue;
                    }
                    self.put_utf8_run(run);
                }
            }
        }
    }

    /// Decode a maximal run of bytes `>= 0x80` (gathered by [`Self::process_plain_text`]) as
    /// UTF-8 and emit each `char` through the shared [`Performer::put_char`] width/wrap logic.
    /// The run contains no ASCII/ESC bytes (those are framed out before this is called).
    /// Decoding uses the same maximal-subpart *replacement* algorithm as
    /// `String::from_utf8_lossy` for invalid sequences, but differs in two ways: it is applied
    /// incrementally per run (with cross-run carry for split codepoints), and lone C1 bytes are
    /// dropped rather than replaced. Concretely:
    ///
    /// * **Invalid (non-incomplete) UTF-8**: each maximal invalid subpart — as defined by
    ///   std's `from_utf8` + `Utf8Error::{valid_up_to, error_len}` (the same algorithm as
    ///   `String::from_utf8_lossy`) — becomes exactly one `U+FFFD`, *except*:
    /// * **A single invalid byte in the C1 range (`0x80..=0x9F`)** is a C1 control, which is not
    ///   printable, so it is dropped — no `U+FFFD` and no cell written. (E.g. the surrogate
    ///   `ED A0 80` → 2×`U+FFFD`, not 3: `ED` and `A0` each replace, but the trailing lone `80`
    ///   is a C1 byte and is dropped.)
    /// * **An incomplete codepoint at the tail of the run** is buffered in `partial_utf8`
    ///   (emitting nothing now) and resumed on the next run, so a multibyte char split across
    ///   an ASCII gap or a read boundary still decodes to one char rather than two replacements.
    ///
    /// One `Performer` is built per run and reused across every `char`. `put_utf8_run` only
    /// needs `partial_utf8*` and the `performer()` borrow set, so the fields are split out
    /// first.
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
                        let valid = unsafe { std::str::from_utf8_unchecked(&rest[..valid_up_to]) };
                        for c in valid.chars() {
                            performer.put_char(c);
                        }
                        match err.error_len() {
                            Some(len) => {
                                // A complete invalid subpart. A lone C1 byte (0x80..=0x9F) is a
                                // control — not printable — so it is dropped rather than emitted
                                // as U+FFFD; everything else becomes one replacement char. The
                                // 0x80 lower bound of the C1 range is
                                // implicit: this arm only ever sees a `>= 0x80` run (the framing
                                // guarantees it), so any single invalid byte is already >= 0x80.
                                const C1_MAX: u8 = 0x9F;
                                if !(len == 1 && rest[valid_up_to] <= C1_MAX) {
                                    performer.put_char('\u{FFFD}');
                                }
                                rest = &rest[valid_up_to + len..];
                            }
                            None => {
                                // Incomplete codepoint at the run's tail: buffer it and resume
                                // next run. The run is `>= 0x80`-only, so the tail is at most
                                // 3 bytes; copy them into the 4-byte partial buffer.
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

    /// Test-only: write a valid `&str` via the bulk run-writer (`put_simple_str`).
    #[cfg(test)]
    fn put_str_bulk(&mut self, s: &str) {
        self.performer().put_simple_str(s);
    }

    /// Test-only oracle: write a valid `&str` strictly char-by-char through `put_char` — the
    /// reference semantics `put_simple_str` must reproduce exactly.
    #[cfg(test)]
    fn put_str_per_char(&mut self, s: &str) {
        let mut performer = self.performer();
        for c in s.chars() {
            performer.put_char(c);
        }
    }

    /// Resume decoding an incomplete UTF-8 codepoint stashed in `partial_utf8` by appending
    /// more bytes from `bytes`. Returns the number of `bytes` consumed: completes and prints
    /// the codepoint when enough bytes arrive, prints `U+FFFD` if the completed sequence is
    /// invalid, or leaves the buffer partially filled (consuming all of `bytes`) if it is
    /// still incomplete.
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

    /// Dispatch one complete, already-framed delimited escape sequence through the
    /// hand-written [`Terminal::parse_sequence`].
    fn dispatch_delimited(&mut self, seq: &[u8]) {
        self.parse_sequence(seq);
    }

    /// Parse a complete delimited escape sequence. `seq[0]` is ESC (0x1B) and the slice is
    /// exactly one whole sequence (framing already done by
    /// [`escape_seq_len`]/[`string_control_seq_len`]). Classifies on `seq[1]` and routes to
    /// the shared `*_dispatch_*` bodies on [`Performer`].
    fn parse_sequence(&mut self, seq: &[u8]) {
        // Any escape sequence between a ZWJ and the next codepoint cancels the join.
        self.pending_zwj = false;
        let Some(&kind) = seq.get(1) else {
            // Lone ESC with no type byte: nothing dispatchable.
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
    /// (digits, `;`, `:`), per the ECMA-48 CSI grammar.
    fn parse_csi(&mut self, seq: &[u8]) {
        debug_assert!(seq.len() >= 2);
        let final_byte = seq[seq.len() - 1];
        let body = &seq[2..seq.len() - 1];

        // CSI sub-states (Entry / Param / Intermediate / Ignore). Params and subparams are
        // merged into one flat list (`;`/`:` both push into a shared 32-slot buffer);
        // intermediates (0x20–0x2F) plus a *leading* private marker (`< = > ?`, 0x3C–0x3F)
        // go into a 2-slot buffer. A private marker after the first byte, or any param byte
        // after an intermediate, sends the whole sequence to Ignore — dropped without
        // dispatching.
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

        // Push the pending value as a parameter (`;`/`:` boundary). The buffer caps at
        // MAX_PARAMS; further fields are dropped. For our flat view both separators behave
        // identically.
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
                    // A private-marker byte mid-parameter is invalid: ignore the rest.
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

        // A sequence that fell into the Ignore state is dropped entirely (return to Ground on
        // the final byte without dispatching).
        if state == St::Ignore {
            return;
        }

        // CSI dispatch *always* pushes the pending parameter (0 if no digits were seen since
        // the last separator), so even an empty parameter region yields a single `0`.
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
    /// act on; DCS/SOS/PM/APC (`P`/`X`/`^`/`_`) are swallowed.
    fn parse_string_control(&mut self, seq: &[u8]) {
        if seq[1] != b']' {
            // DCS / SOS / PM / APC: no-op (no hooks wired for these).
            return;
        }
        // Strip the introducer (`ESC ]`) and the trailing terminator (BEL, or ST = ESC `\`).
        let mut payload = &seq[2..];
        if payload.last() == Some(&0x07) {
            payload = &payload[..payload.len() - 1];
        } else if payload.len() >= 2
            && payload[payload.len() - 2] == 0x1B
            && payload[payload.len() - 1] == b'\\'
        {
            payload = &payload[..payload.len() - 2];
        }

        // Split on `;` into &[&[u8]] without heap allocation. OSC is capped at MAX_OSC_PARAMS
        // (16) total fields; everything once full is discarded — including the bytes of any
        // 17th+ field. (OSC 0/2/8 handlers re-join their trailing fields, so a title or URI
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
                    // Buffer full: ignore the rest of the string entirely.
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
                // Overflowed intermediates: ignore the dispatch.
                return;
            }
        }
        // RIS (`ESC c`) invalidates any buffered partial UTF-8 codepoint (a reset drops the
        // decoder's partial state). The partial fields are Terminal state, not in the
        // `Performer` borrow set, so clear them here — at the layer that owns them — rather
        // than inside `reset_state`. Mirror `esc_dispatch_impl`'s RIS condition exactly; a
        // normal CSI/SGR/OSC escape must NOT clear the partial.
        if int_count == 0 && final_byte == b'c' {
            self.partial_utf8 = [0; 4];
            self.partial_utf8_len = 0;
        }
        let mut performer = self.performer();
        performer.esc_dispatch_impl(&intermediates[..int_count], final_byte);
    }

    /// Build a [`Performer`] borrowing every field this Terminal exposes to the dispatch
    /// bodies. Used by the hand-written parser paths.
    fn performer(&mut self) -> Performer<'_> {
        Performer {
            screen: &mut self.screen,
            cursor: &mut self.cursor,
            saved_cursor: &mut self.saved_cursor,
            current_style: &mut self.current_style,
            current_style_id: &mut self.current_style_id,
            pending_wrap: &mut self.pending_wrap,
            pending_zwj: &mut self.pending_zwj,
            autowrap: &mut self.autowrap,
            alt_screen: &mut self.alt_screen,
            alt_saved_cursor: &mut self.alt_saved_cursor,
            alt_origin_mode: &mut self.alt_origin_mode,
            alt_application_cursor_mode: &mut self.alt_application_cursor_mode,
            bracketed_paste: &mut self.bracketed_paste,
            pending_responses: &mut self.pending_responses,
            pending_events: &mut self.pending_events,
            title: &mut self.title,
            working_directory: &mut self.working_directory,
            scroll_top: &mut self.scroll_top,
            scroll_bottom: &mut self.scroll_bottom,
            scroll_left: &mut self.scroll_left,
            scroll_right: &mut self.scroll_right,
            left_right_margin_mode: &mut self.left_right_margin_mode,
            origin_mode: &mut self.origin_mode,
            application_cursor_mode: &mut self.application_cursor_mode,
            synchronized_output: &mut self.synchronized_output,
            mouse_mode: &mut self.mouse_mode,
            sgr_mouse: &mut self.sgr_mouse,
            urxvt_mouse: &mut self.urxvt_mouse,
            focus_reporting: &mut self.focus_reporting,
            keyboard_enhancement_flags: &mut self.keyboard_enhancement_flags,
            keyboard_enhancement_stack: &mut self.keyboard_enhancement_stack,
            modify_other_keys: &mut self.modify_other_keys,
            hyperlinks: &mut self.hyperlinks,
        }
    }
}

/// Length of the leading run of printable-ASCII bytes (`0x20..=0x7E`) in `s`: the index of
/// the first byte that is `< 0x20 || == 0x7F || >= 0x80`, or `s.len()` if all printable.
///
/// Byte-for-byte equivalent to `s.iter().take_while(|&&b| matches!(b, 0x20..=0x7E)).count()`;
/// callers in [`Terminal::process_plain_text`] depend on that exact semantics. Processes 8
/// bytes per step via SWAR so a long run (the dominant `cat largefile` / build-log case)
/// resolves its boundary without a per-byte branch; tiny slices (e.g. the 2-byte `"hi"`
/// payloads in TUI output) fall straight to the scalar loop and pay no word-setup cost.
///
/// The SWAR predicate is verified exhaustively against the scalar definition over all 256
/// byte values and all boundary-straddling words in `printable_ascii_run_len_*` tests.
#[inline]
fn printable_ascii_run_len(s: &[u8]) -> usize {
    let mut i = 0;
    // SWAR over full 8-byte words. The scalar tail handles the remainder; slices shorter than
    // 8 bytes skip the loop entirely and fall straight to the byte loop below (so the 2-byte
    // text payloads in TUI/CSI output pay no word-setup cost).
    while i + 8 <= s.len() {
        let word = u64::from_le_bytes(s[i..i + 8].try_into().unwrap());
        let bad = nonprintable_byte_mask(word);
        if bad != 0 {
            // First offending byte = lowest set flag; little-endian byte index = tz / 8.
            return i + (bad.trailing_zeros() as usize) / 8;
        }
        i += 8;
    }
    // Scalar tail (and the whole slice when len < 8).
    while i < s.len() && matches!(s[i], 0x20..=0x7E) {
        i += 1;
    }
    i
}

/// SWAR predicate: for each byte lane of `word`, set the lane's high bit (`0x80`) iff that
/// byte is NOT printable ASCII, i.e. `b < 0x20 || b == 0x7F || b >= 0x80` (equivalently
/// `b < 0x20 || b > 0x7E`). All other (non-high) bits of the result are unspecified. Returns
/// 0 iff all eight bytes are in `0x20..=0x7E`, so `trailing_zeros()/8` locates the first
/// non-printable byte (little-endian).
///
/// Per-lane independent (no cross-lane borrow): each lane's low 7 bits are isolated and a
/// guard high bit is set as a borrow sink before the two range subtractions, so a `b < 0x20`
/// lane can never contaminate its neighbour. `b >= 0x80` is read straight off the raw word.
/// Verified exhaustively, per lane against the scalar predicate over all 256 byte values and
/// all backgrounds, in `nonprintable_byte_mask_matches_scalar_per_lane`.
#[inline(always)]
fn nonprintable_byte_mask(word: u64) -> u64 {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    // Each lane: 0x80 | (b & 0x7F). The guard bit 7 (>= 0x80) keeps every lane >= the
    // subtrahends below, so neither subtract borrows out of its lane.
    let guarded = (word & !HIGH) | HIGH;
    // bit 7 set  <=> (b & 0x7F) >= 0x20  (lower-bound test on the low 7 bits).
    let ge_0x20 = guarded.wrapping_sub(ONES.wrapping_mul(0x20));
    // bit 7 set  <=> (b & 0x7F) == 0x7F  <=> (b & 0x7F) > 0x7E (upper-bound test).
    let gt_0x7e = guarded.wrapping_sub(ONES.wrapping_mul(0x7F));
    // Non-printable lane bit 7 = NOT(>=0x20) OR (>0x7E) OR (high bit set in the raw byte).
    (!ge_0x20 | gt_0x7e | word) & HIGH
}

/// Length of the leading run of non-ASCII bytes (`>= 0x80`) in `s`: the index of the first
/// byte that is `< 0x80`, or `s.len()` if every byte is `>= 0x80`.
///
/// Byte-for-byte equivalent to `s.iter().take_while(|&&b| b >= 0x80).count()`; the caller in
/// [`Terminal::process_plain_text`] (the multibyte run-gather in the `_` arm) depends on that
/// exact semantics. The mirror of [`printable_ascii_run_len`] for the opposite predicate, but
/// simpler: a byte is ASCII iff its high bit is clear, a pure per-lane high-bit test with no
/// cross-lane borrow, so the word step is a single mask. Processes 8 bytes per step via SWAR;
/// slices shorter than 8 bytes skip the loop and fall straight to the scalar tail.
///
/// Verified exhaustively against the scalar definition over all 256 first bytes and all
/// boundary-straddling words in the `non_ascii_run_len_*` tests.
#[inline]
fn non_ascii_run_len(s: &[u8]) -> usize {
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let mut i = 0;
    while i + 8 <= s.len() {
        let word = u64::from_le_bytes(s[i..i + 8].try_into().unwrap());
        // A byte is ASCII (`< 0x80`) iff its high bit is 0, i.e. set in `!word & HIGH`. The
        // first such set bit marks the first ASCII byte; little-endian byte index = tz / 8.
        let ascii = !word & HIGH;
        if ascii != 0 {
            return i + (ascii.trailing_zeros() as usize) / 8;
        }
        i += 8;
    }
    // Scalar tail (and the whole slice when len < 8).
    while i < s.len() && s[i] >= 0x80 {
        i += 1;
    }
    i
}

// Called once per character on the parser hot path. The explicit arms answer for the
// dominant streaming ranges (printable ASCII, CJK ideographs, Hangul syllables, kana,
// Arabic letters, the dense emoji blocks) with plain compares, because unicode-width's
// trie walk (`lookup_width`) is at LLVM's whim to inline — when `put_char` grew the
// grapheme-continuation gate it became an out-of-line call per char and cost ~10% of
// utf8_heavy. Every arm is verified exhaustively against unicode-width in
// `printable_width_matches_unicode_width`.
#[inline(always)]
fn printable_width(c: char) -> usize {
    match c as u32 {
        0x20..=0x7E => 1,                           // printable ASCII
        0x4E00..=0x9FFF | 0xAC00..=0xD7A3 => 2,     // CJK unified ideographs, Hangul
        0x3041..=0x3096 | 0x30A0..=0x30FF => 2,     // hiragana, katakana
        0x0620..=0x064A => 1,                       // Arabic letters
        0x1F300..=0x1F320 | 0x1F600..=0x1F64F => 2, // dense always-wide emoji blocks
        _ => c.width().unwrap_or(0).min(2),
    }
}

/// Emoji skin-tone modifiers: the only width-2 grapheme-cluster continuations. Checked
/// inline on the width-2 write path (a single range compare); all other continuations
/// are width 0 and take the cold zero-width path.
#[inline(always)]
fn is_skin_tone_modifier(c: char) -> bool {
    matches!(c as u32, 0x1F3FB..=0x1F3FF)
}

/// Whether `c` extends the grapheme cluster of the preceding cell rather than starting a
/// new one: combining marks (Mn/Me, plus the width-0 Mc), the zero-width joiner,
/// variation selectors, and emoji skin-tone modifiers. Other zero-width codepoints
/// (e.g. ZWSP U+200B) are *not* extenders and keep their current behavior (dropped).
///
/// Only consulted off the hot path (for zero-width codepoints, which real text streams
/// ~never contain), so the table lookup fallback is fine. Verified exhaustively against
/// the semantic definition in `grapheme_extender_matches_reference_predicate`.
fn is_grapheme_extender(c: char) -> bool {
    match c as u32 {
        0x0300..=0x036F => true,   // combining diacriticals (the most common marks)
        0x200D => true,            // zero width joiner
        0xFE00..=0xFE0F => true,   // variation selectors VS1–VS16
        0x1F3FB..=0x1F3FF => true, // emoji skin-tone modifiers
        0xE0100..=0xE01EF => true, // variation selectors supplement
        _ => unicode_normalization::char::is_combining_mark(c),
    }
}

/// Column of the base cell of the glyph most recently written before the cursor, i.e. the
/// cell a grapheme-cluster continuation should merge into. `None` when there is no such
/// cell on the current row (column 0 after an explicit move or a fresh wrap).
///
/// Two traps handled here: with `pending_wrap` the cursor still *points at* the last
/// written glyph (it has not wrapped yet), and a `WIDE_SPACER_TAIL` immediately left of
/// the cursor means the glyph's base is one column further left.
fn cluster_target_col(screen: &Screen, cursor: &Cursor, pending_wrap: bool) -> Option<usize> {
    if pending_wrap {
        return Some(cursor.col);
    }
    if cursor.col == 0 {
        return None;
    }
    let left = cursor.col - 1;
    if left > 0
        && screen
            .grid
            .cell(cursor.row, left)
            .is_some_and(|cell| cell.flags.contains(CellFlags::WIDE_SPACER_TAIL))
    {
        Some(left - 1)
    } else {
        Some(left)
    }
}

fn write_cell(
    screen: &mut Screen,
    row: usize,
    col: usize,
    character: char,
    style_id: u16,
    flags: CellFlags,
) {
    // Fast path: the target cell is not part of a wide pair, so the erase pass below
    // would touch exactly this one cell before it gets overwritten anyway. Fuse the
    // erase + style write + flag write into a single row lookup. Refcount-equivalent
    // to the slow path (`use_`/`release` ignore style id 0).
    if let Some(r) = screen.grid.row_mut(row)
        && let Some(cell) = r.cells.get_mut(col)
        && !cell
            .flags
            .intersects(CellFlags::WIDE | CellFlags::WIDE_SPACER_TAIL)
    {
        // Branch on the flags byte that was just loaded: only cells that actually held
        // a cluster pay for the sidecar removal; the common case costs nothing.
        let had_cluster = cell.flags.contains(CellFlags::HAS_GRAPHEME);
        cell.character = character;
        cell.flags = flags;
        let old_id = cell.style_id;
        if old_id != style_id {
            cell.style_id = style_id;
            r.styled = true;
            screen.styles.release(old_id);
            screen.styles.use_(style_id);
        }
        if had_cluster {
            r.remove_cluster_continuation(col);
        }
        return;
    }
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

/// Bulk-write a contiguous run of `count` simple chars of uniform `width` (1 or 2) starting at
/// `(row, col)`, clearing any wide-cell pair that straddles the run's boundaries first (the
/// interior is fully overwritten, so only the two edges can leave an orphaned wide head/tail).
/// The char-based counterpart of [`write_ascii_cells`]; mirrors its edge-clearing exactly.
fn write_run_cells(
    screen: &mut Screen,
    row: usize,
    col: usize,
    chars: impl Iterator<Item = char>,
    width: usize,
    count: usize,
    style_id: u16,
) {
    if count == 0 {
        return;
    }
    let cols = screen.grid.cols();
    let last = col + count * width - 1;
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
    if last + 1 < cols
        && screen
            .grid
            .cell(row, last)
            .is_some_and(|c| c.flags.contains(CellFlags::WIDE))
    {
        screen.erase_range(row, row + 1, last + 1, last + 2);
    }
    screen.set_run_cells(row, col, chars, width, count, style_id);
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
    pending_zwj: &'a mut bool,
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

    /// Write a run of valid UTF-8 text, bulk-writing maximal stretches of "simple" chars
    /// (uniform width 1 or 2, not a grapheme-cluster continuation, well clear of the wrap
    /// edge) one row-segment at a time and falling back to [`Performer::put_char`] for every
    /// tricky char (zero-width / cluster continuation, the post-ZWJ join, the autowrap-off
    /// case, and the single char that lands on the right edge). Observably identical to
    /// calling `put_char` for each char of `valid`, but amortizes the per-char machinery
    /// (width lookup, double `wrap_bounds`, per-cell row lookup) across the common stretch.
    /// Called from the `process_plain_text` multibyte fast path on fully-valid runs; the
    /// invalid / partial-carry cases stay on `put_utf8_run`'s per-char path.
    fn put_simple_str(&mut self, valid: &str) {
        let bytes = valid.as_bytes();
        let mut pos = 0;
        while pos < bytes.len() {
            // SAFETY: `pos` is always advanced to a char boundary (it starts at 0 and only
            // moves by whole-char byte counts), so the suffix is valid UTF-8.
            let rest = unsafe { std::str::from_utf8_unchecked(&bytes[pos..]) };
            let mut chars = rest.chars();
            let c = chars.next().expect("non-empty rest");

            // Anything that is not a plain advancing write goes through the per-char path,
            // which owns the exact ZWJ / zero-width / skin-tone / wrap-arming semantics.
            let width = printable_width(c);
            let simple =
                !*self.pending_zwj && width != 0 && !(width == 2 && is_skin_tone_modifier(c));
            if !simple || !*self.autowrap {
                self.put_char(c);
                pos += c.len_utf8();
                continue;
            }

            self.wrap_if_needed();
            let cols = self.screen.grid.cols();
            if width == 2 && cols < 2 {
                // A wide glyph can never be placed: `put_char` drops it (and any further
                // ones) exactly. Hand off this char and re-evaluate from the next.
                self.put_char(c);
                pos += c.len_utf8();
                continue;
            }
            let col = self.cursor.col;
            let (right_edge, _) = wrap_bounds(col, cols, *self.scroll_left, *self.scroll_right);
            if col > right_edge || col + width > right_edge + 1 {
                // No room for even one width-`w` char at the cursor: let `put_char` arm the
                // wrap (or drop, when autowrap is off — handled above) and re-evaluate.
                self.put_char(c);
                pos += c.len_utf8();
                continue;
            }

            // Gather the maximal stretch of same-width simple chars that strictly fits before
            // the wrap edge. The byte offset within `rest` bounds the bulk `&str` slice; the
            // char count drives the cell geometry.
            let capacity = right_edge + 1 - col;
            let fit = capacity / width;
            let mut count = 1usize;
            let mut byte_len = c.len_utf8();
            for nc in chars {
                if count == fit {
                    break;
                }
                let w = printable_width(nc);
                if w != width || (width == 2 && is_skin_tone_modifier(nc)) {
                    break;
                }
                count += 1;
                byte_len += nc.len_utf8();
            }
            // The last char of the segment ends at `col + count*width - 1`. If that is the
            // wrap column, defer that one char to `put_char` so its exact edge handling
            // (park-at-edge + arm `pending_wrap`) is preserved; every char we bulk-write
            // strictly fits and simply advances the cursor.
            let touches_edge = col + count * width - 1 == right_edge;
            let bulk = if touches_edge { count - 1 } else { count };
            if bulk > 0 {
                let seg = &rest[..byte_len];
                let seg_chars = seg.chars().take(bulk);
                write_run_cells(
                    self.screen,
                    self.cursor.row,
                    col,
                    seg_chars,
                    width,
                    bulk,
                    *self.current_style_id,
                );
                self.cursor.col = col + bulk * width;
                pos += seg
                    .char_indices()
                    .nth(bulk)
                    .map_or(byte_len, |(off, _)| off);
            }
            if touches_edge {
                // SAFETY: `pos` is a char boundary; the edge char is the next whole char.
                let edge = unsafe { std::str::from_utf8_unchecked(&bytes[pos..]) }
                    .chars()
                    .next()
                    .expect("edge char present");
                self.put_char(edge);
                pos += edge.len_utf8();
            }
        }
    }

    fn put_char(&mut self, c: char) {
        // A codepoint right after a ZWJ merges into the previous cell's cluster, whatever
        // its width (e.g. the woman/girl/boy of a family emoji). One predictable load.
        if *self.pending_zwj {
            self.extend_cluster(c);
            return;
        }

        // The remaining cluster continuations are gated by width, which the hot path
        // already computes: combining marks / variation selectors / ZWJ are width 0 and
        // branch into the cold zero-width handler (main also branched here, to drop);
        // emoji skin-tone modifiers are the only width-2 continuations and cost a single
        // extra range compare on the wide-glyph path. Width-1 spacing marks (Mc) keep
        // their own cell: merging them would desync the cursor from apps that lay text
        // out with wcwidth (which gives them width 1), so legacy width semantics win.
        let width = printable_width(c);
        if width == 0 {
            self.put_zero_width(c);
            return;
        }
        if width == 2 && is_skin_tone_modifier(c) {
            self.extend_cluster(c);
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
        // The head is written with its WIDE flag directly (any wide pair previously
        // overlapping the target was erased by `write_cell`'s slow path before the
        // write); re-fetching the cell to OR the flag in afterwards cost a full row
        // lookup per wide glyph.
        let head_flags = if width == 2 {
            CellFlags::WIDE
        } else {
            CellFlags::empty()
        };
        write_cell(self.screen, row, col, c, *self.current_style_id, head_flags);

        if width == 2 {
            write_cell(
                self.screen,
                row,
                col + 1,
                ' ',
                *self.current_style_id,
                CellFlags::WIDE_SPACER_TAIL,
            );
        }

        let (right_edge, _) =
            wrap_bounds(self.cursor.col, cols, *self.scroll_left, *self.scroll_right);
        if self.cursor.col + width <= right_edge {
            self.cursor.col += width;
        } else if *self.autowrap {
            *self.pending_wrap = true;
        }
    }

    /// Handle a zero-width codepoint: cluster extenders (combining marks, VS, ZWJ) merge
    /// into the previously written cell; everything else (ZWSP and friends) is dropped,
    /// exactly as before. Outlined and `#[cold]`: real text streams ~never hit this.
    #[cold]
    fn put_zero_width(&mut self, c: char) {
        if is_grapheme_extender(c) {
            self.extend_cluster(c);
        }
    }

    /// Merge `c` into the cluster of the most recently written cell. A continuation with
    /// no valid previous cell is dropped, mirroring the width-0 drop behavior — no cell
    /// is invented for it. Outlined from [`Performer::put_char`] to keep the hot
    /// per-character path small; continuations are vanishingly rare in real streams.
    #[cold]
    fn extend_cluster(&mut self, c: char) {
        if let Some(col) = cluster_target_col(self.screen, self.cursor, *self.pending_wrap) {
            self.screen.append_grapheme(self.cursor.row, col, c);
        }
        // A ZWJ primes the next codepoint to join the cluster; anything else ends the run.
        *self.pending_zwj = c == '\u{200D}';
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
        *self.pending_zwj = false;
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
        *self.pending_zwj = false;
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
            *self.pending_zwj = false;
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

impl Performer<'_> {
    /// Dispatch a CSI sequence from a FLAT param list (subparams already merged into
    /// the single list, empty fields as 0). Routed to by the hand-written
    /// [`Terminal::parse_sequence`].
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

    /// Dispatch an OSC sequence from its already-split params. Routed to by the hand-written
    /// [`Terminal::parse_sequence`].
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
            // The title text may itself contain `;`, which the splitter breaks into separate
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
            // URI closes the active link. The URI may itself contain `;`, which the
            // splitter breaks up, so rejoin everything after the params field.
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
                *self.current_style_id = self
                    .screen
                    .styles
                    .lookup_or_insert(self.current_style.clone());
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
            // OSC 133 = FinalTerm/iTerm2 semantic prompts. Form: `133 ; <letter> [; key=val …]`.
            // The subcommand is the first byte of the second field:
            //   A = prompt start  · B = prompt end / input start
            //   C = command output start  · D[;exit] = command end
            // We record A (prompt) and C (output) on the cursor's row so jump-to-prompt can
            // navigate them; the row mark rides into scrollback with the row. B and D carry no
            // row geometry we need yet, but are recognized so they are not treated as unknown.
            133 => {
                if let Some(&letter) = params.get(1).and_then(|p| p.first()) {
                    match letter {
                        b'A' => self.mark_prompt_row(PromptMark::Prompt),
                        b'C' => self.mark_prompt_row(PromptMark::Output),
                        b'B' | b'D' => {}
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// Tag the cursor's current row with a semantic prompt mark (OSC 133). Marking the row
    /// dirty is harmless and keeps any future prompt-aware rendering correct.
    ///
    /// `Prompt` is sticky: once a row is the jump-to-prompt anchor (`OSC 133 ; A`), a later
    /// `Output` (`; C`) landing on the same row must not clobber it, or `scroll_to_*_prompt`
    /// (which only finds `Prompt` rows) would lose the anchor. A later `A` may still upgrade an
    /// `Output` row to `Prompt` (the empty-command case, where `C` then `A` share a fresh row).
    fn mark_prompt_row(&mut self, mark: PromptMark) {
        let row = self.cursor.row;
        if let Some(r) = self.screen.grid.row_mut(row)
            && r.prompt != PromptMark::Prompt
        {
            r.prompt = mark;
        }
    }

    /// Dispatch an ESC sequence. Routed to by the hand-written
    /// [`Terminal::parse_sequence`]. Today only `ESC c` (RIS) does anything.
    fn esc_dispatch_impl(&mut self, intermediates: &[u8], byte: u8) {
        if intermediates.is_empty() && byte == b'c' {
            self.reset_state();
        }
    }
}

/// Rejoin OSC parameters that were split on `;` back into a single string (used for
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
    params.split(':').find_map(|kv| kv.strip_prefix("id="))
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
mod parser_regression_tests {
    //! Self-contained regression tests for the hand-written parser
    //! ([`Terminal::parse_sequence`] / [`Terminal::put_utf8_run`]). They pin the parser's
    //! behavior directly by asserting the resulting [`Terminal`] state (grid, cursor, modes,
    //! PTY responses, host events, title, partial-UTF-8 carry). These replaced an earlier
    //! differential harness that compared the hand-parser against a reference oracle.
    use super::*;

    /// Process `input` through a fresh 24x80 terminal and return it for inspection.
    fn run(input: &[u8]) -> Terminal {
        let mut t = Terminal::new(24, 80);
        t.process(input);
        t
    }

    /// The printable content of a grid row, with trailing blank cells trimmed.
    fn row(t: &Terminal, r: usize) -> String {
        t.text()[r].trim_end_matches(' ').to_string()
    }

    /// Like [`row`], but skips the spacer-tail cell of wide (width-2) chars so the result is
    /// the logical text without the placeholder space `text()` reports for each spacer.
    fn row_chars(t: &Terminal, r: usize) -> String {
        let cols = t.screen.grid.cols();
        let mut s = String::new();
        for c in 0..cols {
            let cell = t.screen.grid.cell(r, c).unwrap();
            if cell.flags.contains(CellFlags::WIDE_SPACER_TAIL) {
                continue;
            }
            s.push(cell.character);
        }
        s.trim_end_matches(' ').to_string()
    }

    /// The fast range arms of [`printable_width`] must agree exactly with unicode-width
    /// for every scalar value.
    #[test]
    fn printable_width_matches_unicode_width() {
        for u in 0..=0x10FFFFu32 {
            if let Some(c) = char::from_u32(u) {
                assert_eq!(
                    printable_width(c),
                    c.width().unwrap_or(0).min(2),
                    "mismatch at U+{u:04X}"
                );
            }
        }
    }

    /// The range arms of [`is_grapheme_extender`] must agree exactly with the semantic
    /// definition: ZWJ + variation selectors + skin-tone modifiers + combining marks
    /// (Mn/Mc/Me).
    #[test]
    fn grapheme_extender_matches_reference_predicate() {
        fn reference(c: char) -> bool {
            matches!(
                c,
                '\u{200D}' | '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}' | '\u{1F3FB}'..='\u{1F3FF}'
            ) || unicode_normalization::char::is_combining_mark(c)
        }
        for u in 0..=0x10FFFFu32 {
            if let Some(c) = char::from_u32(u) {
                assert_eq!(
                    is_grapheme_extender(c),
                    reference(c),
                    "mismatch at U+{u:04X}"
                );
            }
        }
    }

    #[test]
    fn fixture_mixed_output_does_not_panic() {
        // Smoke test: a dense, realistic ANSI stream must parse end-to-end without panicking.
        // (Full-state snapshotting of this fixture is impractical; the targeted cases below
        // pin the individual behaviors it exercises.)
        let mut t = Terminal::new(24, 80);
        t.process(include_bytes!("../tests/fixtures/mixed-output.ansi"));
        // Cursor must remain within bounds.
        assert!(t.cursor.row < 24);
        assert!(t.cursor.col <= 80);
    }

    // ----- CSI with intermediates: private modes, DECSCUSR, queries, keyboard protocol -----

    #[test]
    fn csi_private_modes_set_and_reset() {
        // DECTCEM (cursor visibility) 25.
        assert!(!run(b"\x1b[?25l").cursor.visible);
        assert!(run(b"\x1b[?25l\x1b[?25h").cursor.visible);

        // Alt screen 1049.
        assert!(run(b"\x1b[?1049h").alt_screen.is_some());
        assert!(run(b"\x1b[?1049h\x1b[?1049l").alt_screen.is_none());

        // Mouse modes 1000 (normal) + 1006 (SGR), set together then cleared together.
        let on = run(b"\x1b[?1000;1006h");
        assert_eq!(on.mouse_mode, MouseMode::Normal);
        assert!(on.sgr_mouse);
        let off = run(b"\x1b[?1000;1006l");
        assert_eq!(off.mouse_mode, MouseMode::None);
        assert!(!off.sgr_mouse);

        // Bracketed paste 2004.
        assert!(run(b"\x1b[?2004h").bracketed_paste);

        // Left/right margin mode 69 then set margins via DECSLRM (`CSI Pl ; Pr s`).
        let m = run(b"\x1b[?69h\x1b[3;40s");
        assert!(m.left_right_margin_mode);
        assert_eq!(m.scroll_left, 2);
        assert_eq!(m.scroll_right, 39);
    }

    #[test]
    fn csi_decscusr_sets_cursor_shape_and_blink() {
        // `CSI Ps SP q`: 0/1 = blinking block, 2 = steady block, 6 = steady bar.
        let d = run(b"\x1b[ q");
        assert_eq!(d.cursor.shape, CursorShape::Block);
        assert!(d.cursor.blink);

        let steady = run(b"\x1b[2 q");
        assert_eq!(steady.cursor.shape, CursorShape::Block);
        assert!(!steady.cursor.blink);

        let bar = run(b"\x1b[6 q");
        assert_eq!(bar.cursor.shape, CursorShape::Beam);
        assert!(!bar.cursor.blink);
    }

    #[test]
    fn csi_query_responses_written_to_pty() {
        // DSR cursor position (`CSI 6n`) → `CSI row ; col R` (1-based, at home = 1;1).
        let mut t = run(b"\x1b[6n");
        assert_eq!(t.take_responses(), b"\x1b[1;1R");

        // DSR status (`CSI 5n`) → terminal OK `CSI 0n`.
        let mut t = run(b"\x1b[5n");
        assert_eq!(t.take_responses(), b"\x1b[0n");

        // Primary DA (`CSI 0c` / `CSI c`) → a fixed device-attributes reply (both forms equal).
        let mut a = run(b"\x1b[0c");
        let mut b = run(b"\x1b[c");
        let ra = a.take_responses();
        assert!(!ra.is_empty(), "primary DA must reply");
        assert_eq!(ra, b.take_responses());

        // DECRQM private mode 6 (origin mode), reported via `CSI ? 6 ; Ps $ y`.
        let mut t = run(b"\x1b[?6$p");
        assert!(!t.take_responses().is_empty(), "DECRQM must reply");
    }

    #[test]
    fn csi_keyboard_protocol_stack() {
        // Push flags (`CSI > Ps u`) then query (`CSI ? u`) reports the active flags.
        let mut t = run(b"\x1b[>1u\x1b[?u");
        let resp = t.take_responses();
        assert!(
            resp.starts_with(b"\x1b[?") && resp.ends_with(b"u"),
            "keyboard query reply shape: {resp:02x?}"
        );

        // Set flags (`CSI = Ps u`).
        assert_eq!(run(b"\x1b[>1u").keyboard_enhancement_stack.len(), 1);

        // modifyOtherKeys (`CSI > 4 ; 2 m`) enables; `CSI > 4 ; 1 m` / `> 4 ; 0 m` toggles.
        assert!(run(b"\x1b[>4;2m").modify_other_keys);
        assert!(run(b"\x1b[>4;1m").modify_other_keys);
    }

    #[test]
    fn csi_cursor_position_forms() {
        // `CSI 3 ; 5 H` → row 3, col 5 (1-based input → 0-based state).
        let t = run(b"\x1b[3;5H");
        assert_eq!((t.cursor.row, t.cursor.col), (2, 4));
        // Bare `CSI H` homes to (0,0).
        let t = run(b"\x1b[H");
        assert_eq!((t.cursor.row, t.cursor.col), (0, 0));
        // Omitted first param defaults to 1 (`CSI ; 5 H` → row 1, col 5).
        let t = run(b"\x1b[;5H");
        assert_eq!((t.cursor.row, t.cursor.col), (0, 4));
        // DECSTBM scroll region (`CSI 10 ; 20 r`).
        let t = run(b"\x1b[10;20r");
        assert_eq!((t.scroll_top, t.scroll_bottom), (9, 19));
    }

    #[test]
    fn csi_ignore_sequences_are_dropped() {
        // Sequences that fall into the CSI Ignore state must be dropped entirely: no cursor
        // move, no mode change, no response. Each prefixes a visible 'Z' so we can confirm
        // only the literal text landed and the escape itself did nothing observable.
        let ignore_cases: &[&[u8]] = &[
            b"\x1b[ 5qZ",  // intermediate then digit → ignore
            b"\x1b[2>mZ",  // param then non-leading private marker → ignore
            b"\x1b[?2>hZ", // leading marker, param, then second marker → ignore
            b"\x1b[$ pZ",  // intermediate run, no param/marker → no DECRQM match
        ];
        for case in ignore_cases {
            let mut t = run(case);
            assert_eq!(
                row(&t, 0),
                "Z",
                "case {case:02x?}: only the 'Z' should print"
            );
            assert_eq!(
                (t.cursor.row, t.cursor.col),
                (0, 1),
                "case {case:02x?}: cursor"
            );
            assert!(
                t.take_responses().is_empty(),
                "case {case:02x?}: ignored CSI must not reply"
            );
        }
    }

    // ----- SGR -----

    #[test]
    fn sgr_colon_and_semicolon_truecolor_are_equivalent() {
        // The `:`-subparam and `;`-param truecolor forms must yield the same style.
        let semi = run(b"\x1b[38;2;1;2;3mA");
        let colon = run(b"\x1b[38:2:1:2:3mA");
        let s_semi = semi.style(semi.screen.grid.cell(0, 0).unwrap().style_id);
        let s_colon = colon.style(colon.screen.grid.cell(0, 0).unwrap().style_id);
        assert_eq!(s_semi, s_colon);
        assert_eq!(s_semi.foreground, Color::Rgb(1, 2, 3));
    }

    #[test]
    fn sgr_reset_clears_attributes() {
        // Bold then `CSI 0 m` reset: the char after reset must carry the default style.
        let t = run(b"\x1b[1mB\x1b[0mC");
        let bold = t.style(t.screen.grid.cell(0, 0).unwrap().style_id);
        let reset = t.style(t.screen.grid.cell(0, 1).unwrap().style_id);
        assert_ne!(bold, reset);
        assert_eq!(reset, &Style::default());
    }

    // ----- OSC: title with semicolons, OSC 7, OSC 8 hyperlinks, OSC 52 clipboard -----

    #[test]
    fn osc_title_preserves_embedded_semicolons() {
        // OSC 0/2 title text may contain `;`; the field-split + rejoin must reconstruct it.
        let mut t = run(b"\x1b]0;title;with;semicolons\x07");
        assert_eq!(t.title(), Some("title;with;semicolons"));
        assert_eq!(
            t.take_events(),
            vec![TerminalEvent::SetTitle("title;with;semicolons".into())]
        );

        // ST-terminated form (`ESC \`) instead of BEL.
        assert_eq!(run(b"\x1b]2;t\x1b\\").title(), Some("t"));

        // Many fields: the title exceeds the 16-field split budget but must still rejoin the
        // fields that fit (the first 16 `;`-separated chunks).
        let many = run(b"\x1b]2;a;b;c;d;e;f;g;h;i;j;k;l;m;n;o;p;q;r;s\x07");
        let title = many.title().unwrap();
        assert!(title.starts_with("a;b;c;d"), "got {title:?}");
    }

    #[test]
    fn osc7_reports_working_directory() {
        let mut t = run(b"\x1b]7;file:///home/u\x07");
        assert_eq!(t.working_directory(), Some("/home/u"));
        assert_eq!(
            t.take_events(),
            vec![TerminalEvent::SetWorkingDirectory("/home/u".into())]
        );
        // Host component is allowed and ignored; the path starts at its first `/`.
        assert_eq!(
            run(b"\x1b]7;file://host/some/path\x1b\\").working_directory(),
            Some("/some/path")
        );
    }

    #[test]
    fn osc7_percent_decodes_encoded_path() {
        // Shell hooks percent-encode the path (see bash/zsh/fish integration), so the decoder
        // must invert it for spaces, %, #, ?, and multibyte UTF-8. These inputs are exactly what
        // the `__omt_urlencode` hook emits for the commented paths.
        for (encoded, want) in [
            ("/srv/100%25%20full", "/srv/100% full"), // literal '%' and space
            ("/tmp/we%23ird%3F", "/tmp/we#ird?"),     // '#' and '?'
            ("/home/us%C3%A9r/na%C3%AFve", "/home/usér/naïve"), // UTF-8, per-byte
        ] {
            let seq = format!("\x1b]7;file://host{encoded}\x07");
            assert_eq!(
                run(seq.as_bytes()).working_directory(),
                Some(want),
                "round-trip failed for {encoded}"
            );
        }
    }

    #[test]
    fn osc8_hyperlink_opens_and_closes() {
        // Open a link with an id, print over it, then close with an empty-URI OSC 8.
        let t = run(b"\x1b]8;id=x;https://e.com\x07hi\x1b]8;;\x07more");
        // The two cells written while the link was open carry a link; the cells after the
        // close do not.
        let linked = t.hyperlink_at(0, 0);
        assert!(linked.is_some(), "cell under open link must be linked");
        assert_eq!(linked.unwrap().url, "https://e.com");
        assert!(
            t.hyperlink_at(0, 2).is_none(),
            "cells after the close must not be linked"
        );
    }

    #[test]
    fn osc52_clipboard_write_and_read_policy() {
        // Write: base64 "aGk=" decodes to "hi"; selection `c` → clipboard (not primary).
        let mut t = run(b"\x1b]52;c;aGk=\x07");
        assert_eq!(
            t.take_events(),
            vec![TerminalEvent::ClipboardWrite {
                primary: false,
                text: "hi".into()
            }]
        );
        // Selection `p` → primary.
        let mut t = run(b"\x1b]52;p;aGk=\x07");
        assert_eq!(
            t.take_events(),
            vec![TerminalEvent::ClipboardWrite {
                primary: true,
                text: "hi".into()
            }]
        );
        // Read request (`?`) is denied: no event emitted (clipboard-read = deny).
        let mut t = run(b"\x1b]52;c;?\x07");
        assert!(t.take_events().is_empty(), "OSC 52 read must be ignored");
    }

    #[test]
    fn osc_unknown_code_is_ignored() {
        let mut t = run(b"\x1b]9;notification\x07");
        assert!(t.take_events().is_empty());
        assert_eq!(t.title(), None);
    }

    // ----- OSC 133 semantic prompts + jump-to-prompt -----

    #[test]
    fn osc133_marks_prompt_and_output_rows() {
        // `133;A` marks the cursor's row as a prompt start.
        let t = run(b"\x1b]133;A\x07");
        assert_eq!(t.screen.grid.row(0).unwrap().prompt, PromptMark::Prompt);

        // `133;C` (after moving the cursor) marks the output start on that row.
        let mut t = Terminal::new(4, 10);
        t.process(b"\x1b[2;1H"); // cursor to logical row 1
        t.process(b"\x1b]133;C\x07");
        assert_eq!(t.screen.grid.row(1).unwrap().prompt, PromptMark::Output);
        // Untouched rows keep no mark.
        assert_eq!(t.screen.grid.row(0).unwrap().prompt, PromptMark::None);
    }

    #[test]
    fn osc133_output_does_not_clobber_prompt_on_same_row() {
        // `Prompt` is the jump-to-prompt anchor; a `C` (Output) landing on the same row as a
        // prior `A` must not overwrite it, or scroll_to_*_prompt would lose the prompt.
        let t = run(b"\x1b]133;A\x07\x1b]133;C\x07");
        assert_eq!(t.screen.grid.row(0).unwrap().prompt, PromptMark::Prompt);

        // The reverse still upgrades: a `C` then `A` sharing a fresh row (empty-command case)
        // ends as `Prompt`, since the row was only `Output` when `A` arrived.
        let t = run(b"\x1b]133;C\x07\x1b]133;A\x07");
        assert_eq!(t.screen.grid.row(0).unwrap().prompt, PromptMark::Prompt);
    }

    #[test]
    fn osc133_marks_prompt_with_extra_params() {
        // Other shell integrations (Ghostty/iTerm/starship) emit a richer A with parameters
        // such as `cl=line;aid=<pid>`. The subcommand is still the first param field, so the
        // extra `;`-separated fields must be ignored, not break the mark.
        let t = run(b"\x1b]133;A;redraw=last;cl=line;aid=12345\x07");
        assert_eq!(t.screen.grid.row(0).unwrap().prompt, PromptMark::Prompt);
        // ST-terminated form is equally accepted.
        let t = run(b"\x1b]133;A;k=i\x1b\\");
        assert_eq!(t.screen.grid.row(0).unwrap().prompt, PromptMark::Prompt);
    }

    #[test]
    fn osc133_prompt_end_and_command_end_are_recognized_noops() {
        // B (prompt end) and D (command end + exit code) parse without marking the row or
        // emitting an event — they are recognized, not "unknown".
        let mut t = run(b"\x1b]133;B\x07\x1b]133;D;0\x07");
        assert_eq!(t.screen.grid.row(0).unwrap().prompt, PromptMark::None);
        assert!(t.take_events().is_empty());
    }

    #[test]
    fn osc133_prompt_mark_rides_into_scrollback() {
        // A prompt-marked row that scrolls off the top keeps its mark in scrollback.
        let mut t = Terminal::new(2, 10);
        t.process(b"\x1b]133;A\x07first\r\n"); // row 0 marked, then advance
        t.process(b"second\r\n"); // scrolls row 0 ("first", Prompt) into scrollback
        t.process(b"third\r\n"); // and again
        assert!(t.screen.scrollback.total_rows() >= 1);
        let evicted = t.screen.scrollback.row(0).unwrap();
        assert_eq!(evicted.prompt, PromptMark::Prompt);
        assert_eq!(evicted.cells[0].character, 'f');
    }

    #[test]
    fn jump_to_prompt_walks_history() {
        // Three prompt lines on a 3-row grid: the oldest scrolls into scrollback.
        let mut t = Terminal::new(3, 10);
        for label in ["aaa", "bbb", "ccc"] {
            t.process(b"\x1b]133;A\x07");
            t.process(label.as_bytes());
            t.process(b"\r\n");
        }
        // One row evicted; "aaa" lives in scrollback, "bbb"/"ccc" still on the grid.
        assert_eq!(t.screen.scrollback.total_rows(), 1);
        assert_eq!(t.viewport_offset(), 0);

        // Previous prompt scrolls the scrollback "aaa" prompt to the top.
        assert!(t.scroll_to_prev_prompt());
        assert_eq!(t.viewport_offset(), 1);
        assert_eq!(top_visible_text(&t), "aaa");

        // Nothing older: a second call is a no-op.
        assert!(!t.scroll_to_prev_prompt());
        assert_eq!(t.viewport_offset(), 1);

        // Next prompt walks back down to "bbb" at the top.
        assert!(t.scroll_to_next_prompt());
        assert_eq!(t.viewport_offset(), 0);
        assert_eq!(top_visible_text(&t), "bbb");
    }

    #[test]
    fn jump_to_prompt_without_marks_is_noop() {
        let mut t = Terminal::new(4, 10);
        t.process(b"plain output\r\nno marks here\r\n");
        assert!(!t.scroll_to_prev_prompt());
        assert!(!t.scroll_to_next_prompt());
    }

    /// Trimmed text of the row currently shown at the top of the viewport.
    fn top_visible_text(t: &Terminal) -> String {
        let cells = t.visible_row_cells(0).unwrap();
        cells
            .iter()
            .map(|c| c.character)
            .collect::<String>()
            .trim_end_matches(' ')
            .to_string()
    }

    // ----- ESC / RIS / string controls -----

    #[test]
    fn esc_ris_resets_terminal() {
        // Set bold, move cursor, then RIS (`ESC c`): style and cursor return to defaults.
        let t = run(b"\x1b[5;5H\x1b[1m\x1bc");
        assert_eq!((t.cursor.row, t.cursor.col), (0, 0));
        assert_eq!(t.current_style, Style::default());
    }

    #[test]
    fn esc_string_controls_are_swallowed() {
        // DCS/PM/APC payloads are consumed and produce no output; the trailing ASCII prints.
        for case in [
            &b"\x1bP1;2|stuff\x1b\\after"[..],
            &b"\x1b^private\x1b\\after"[..],
            &b"\x1b_app\x1b\\after"[..],
        ] {
            assert_eq!(row(&run(case), 0), "after", "case {case:02x?}");
        }
    }

    // ----- UTF-8 text decoding -----

    #[test]
    fn utf8_text_decodes_to_expected_chars() {
        // Narrow chars (2-byte Latin/Greek/Cyrillic) decode 1:1 into consecutive cells.
        assert!(row(&run("café Ω Привет".as_bytes()), 0).starts_with("café Ω Привет"));

        // Wide (width-2) CJK each occupy a head cell + a spacer-tail cell; read the heads.
        let t = run("你好世界".as_bytes());
        let heads: String = (0..8)
            .step_by(2)
            .map(|c| t.screen.grid.cell(0, c).unwrap().character)
            .collect();
        assert_eq!(heads, "你好世界");

        // A single wide char advances the cursor by two columns and leaves a spacer tail.
        let t = run("你".as_bytes());
        assert_eq!(t.cursor.col, 2);
        let head = t.screen.grid.cell(0, 0).unwrap();
        assert_eq!(head.character, '你');
        assert!(head.flags.contains(CellFlags::WIDE));
        assert!(
            t.screen
                .grid
                .cell(0, 1)
                .unwrap()
                .flags
                .contains(CellFlags::WIDE_SPACER_TAIL)
        );
    }

    #[test]
    fn utf8_wide_autowrap_at_right_edge() {
        // A width-2 char that cannot fit in the last column wraps to the next row. Pad to
        // column 79 (last col index 79 on an 80-col grid) so a wide char must wrap.
        let mut input = vec![b'x'; 79];
        input.extend_from_slice("你".as_bytes());
        let t = run(&input);
        // The 79 'x's fill row 0 cols 0..79; the wide char wraps to row 1.
        assert_eq!(t.screen.grid.cell(1, 0).unwrap().character, '你');
        assert_eq!(t.cursor.row, 1);
    }

    // ----- Invalid UTF-8 → U+FFFD (with the C1-control exception) -----

    #[test]
    fn invalid_utf8_becomes_replacement_chars() {
        // Each maximal invalid subpart becomes exactly one U+FFFD, EXCEPT a lone byte in the
        // C1 range (0x80..=0x9F): a C1 control is not printable, so it is dropped rather than
        // emitted as U+FFFD — nothing is printed.
        let cases: &[(&[u8], &str)] = &[
            // Lone continuation byte 0x80 is in the C1 range → nothing printed.
            (b"\x80", ""),
            (b"a\x80b", "ab"),
            // 0xFF is not a C1 byte → one replacement.
            (b"\xFF", "\u{FFFD}"),
            (b"\xFF\xFE", "\u{FFFD}\u{FFFD}"),
            (b"\xFF\xFF\xFF", "\u{FFFD}\u{FFFD}\u{FFFD}"),
            // Overlong / surrogate encodings, bucketed by the same maximal-subpart algorithm
            // as std's from_utf8_lossy, except lone C1 bytes (0x80..=0x9F) are dropped instead
            // of replaced. `C0 80` is a single 2-byte invalid subpart → one replacement. The
            // surrogate `ED A0 80` splits into three 1-byte subparts: `ED` and `A0` each become
            // a replacement, while `80` is a lone C1 byte and is dropped → two replacements (a
            // bare from_utf8_lossy would yield three).
            (b"\xC0\x80", "\u{FFFD}"),
            (b"\xED\xA0\x80", "\u{FFFD}\u{FFFD}"),
            // Valid CJK with an invalid 0xFF after it ("你" = E4 BD A0).
            (b"\xE4\xBD\xA0\xFF", "你\u{FFFD}"),
            // Valid emoji, lone C1 continuation (dropped), then valid CJK.
            (b"\xF0\x9F\x98\x80\x80\xE4\xBD\xA0", "😀你"),
            // A truncated head 0xE6 0x97 followed by ASCII 'Z': the `>= 0x80` run is just the
            // head, which is INCOMPLETE (not invalid), so it is buffered as a partial and emits
            // nothing now; 'Z' (ASCII) prints and does not resume the partial.
            (b"\xE6\x97Z", "Z"),
        ];
        for (input, expected) in cases {
            // `row_chars` drops wide-char spacer cells so wide CJK/emoji compare cleanly.
            assert_eq!(row_chars(&run(input), 0), *expected, "case {input:02x?}");
        }
    }

    #[test]
    fn invalid_utf8_interleaved_with_escapes() {
        // Invalid bytes mixed with SGR/cursor escapes still produce exactly the expected text.
        assert_eq!(row(&run(b"\x1b[31m\xFFred\x1b[0m"), 0), "\u{FFFD}red");
        // 0x80 is a C1 control (dropped); the rest is text. The trailing "\xE6\x97" is an
        // incomplete codepoint at the end of input → buffered, emits nothing.
        assert_eq!(row(&run(b"hi\x80\x1b[1mbold\x1b[m\xE6\x97"), 0), "hibold");
        // Cursor-home, valid emoji (wide), lone C1 (dropped), text.
        assert_eq!(
            row_chars(&run(b"\x1b[H\xF0\x9F\x98\x80\x80done"), 0),
            "😀done"
        );
    }

    // ----- Split UTF-8 codepoints carried across runs and process() calls -----

    #[test]
    fn split_utf8_across_ascii_gap_decodes_to_one_char() {
        // A multibyte codepoint split by an ASCII byte or an escape mid-codepoint is delivered
        // as separate `>= 0x80` runs; the partial-UTF-8 carry must reassemble it into one char
        // rather than two replacements.
        //
        // "你" = E4 BD A0 split by an ASCII 'x' between bytes 2 and 3: 'x' prints first, then
        // the codepoint completes.
        let t = run(b"\xE4\xBDx\xA0");
        assert_eq!(row(&t, 0), "x你");

        // Split by an SGR escape mid-codepoint (a normal escape must NOT drop the partial).
        assert_eq!(row(&run(b"\xE4\xBD\x1b[1m\xA0"), 0), "你");

        // 4-byte emoji split: first 2 bytes, ASCII "ok", last 2 bytes.
        assert_eq!(row(&run(b"\xF0\x9Fok\x98\x80"), 0), "ok😀");

        // Head E4 BD, ASCII 'x', then ASCII '(' (0x28): the partial is only ever resumed by a
        // following `>= 0x80` run, so two ASCII bytes leave it buffered — "x(" prints and the
        // partial is silently dropped at end of input.
        assert_eq!(row(&run(b"\xE4\xBDx\x28"), 0), "x(");
    }

    #[test]
    fn split_utf8_across_process_calls_decodes_to_one_char() {
        // The same carry-over must survive across separate `process` calls (real PTY reads).
        let chunk_sets: &[(&[&[u8]], &str)] = &[
            (&[b"\xE4\xBD", b"\xA0"], "你"),
            (&[b"\xF0\x9F", b"\x98", b"\x80"], "😀"),
            // Truncated head buffered, then unrelated ASCII 'b' (which does not resume it):
            // the partial stays buffered and emits nothing, so just "ab" prints.
            (&[b"a\xE6\x97", b"b"], "ab"),
            (&[b"\xC3", b"\xA9end"], "éend"),
        ];
        for (chunks, expected) in chunk_sets {
            let mut t = Terminal::new(24, 80);
            for chunk in *chunks {
                t.process(chunk);
            }
            assert_eq!(row(&t, 0), *expected, "chunks {chunks:02x?}");
        }
    }

    // ----- Bulk multibyte run-writer: geometry must match the per-char path exactly -----

    /// Process `input` through a fresh `rows`x`cols` terminal.
    fn run_sized(input: &[u8], rows: usize, cols: usize) -> Terminal {
        let mut t = Terminal::new(rows, cols);
        t.process(input);
        t
    }

    #[test]
    fn bulk_wide_run_fills_consecutive_cells() {
        // A run of wide chars well clear of the edge: each becomes a WIDE head + spacer tail,
        // cursor advances by 2 per char. Bulk-written in one segment.
        let t = run("日本語中文".as_bytes());
        for (k, ch) in "日本語中文".chars().enumerate() {
            let head = t.screen.grid.cell(0, k * 2).unwrap();
            assert_eq!(head.character, ch, "head at col {}", k * 2);
            assert!(head.flags.contains(CellFlags::WIDE));
            assert!(!head.flags.contains(CellFlags::HAS_GRAPHEME));
            let tail = t.screen.grid.cell(0, k * 2 + 1).unwrap();
            assert_eq!(tail.character, ' ');
            assert!(tail.flags.contains(CellFlags::WIDE_SPACER_TAIL));
        }
        assert_eq!((t.cursor.row, t.cursor.col), (0, 10));
    }

    #[test]
    fn bulk_narrow_nonascii_run_fills_consecutive_cells() {
        // Width-1 non-ASCII (Arabic) bulk-writes 1:1 like ASCII, no wide flags.
        let t = run("العربية".as_bytes());
        assert_eq!(row(&t, 0), "العربية");
        for c in 0..7 {
            assert!(t.screen.grid.cell(0, c).unwrap().flags.is_empty());
        }
        assert_eq!(t.cursor.col, 7);
    }

    #[test]
    fn bulk_wide_run_wraps_at_right_edge() {
        // 6-col grid: 3 wide chars fill cols 0-5; the 4th wraps to row 1. The char landing on
        // the edge (3rd) is the one deferred to the per-char path, which arms pending_wrap.
        let t = run_sized("日本語中".as_bytes(), 4, 6);
        assert_eq!(t.screen.grid.cell(0, 0).unwrap().character, '日');
        assert_eq!(t.screen.grid.cell(0, 2).unwrap().character, '本');
        assert_eq!(t.screen.grid.cell(0, 4).unwrap().character, '語');
        assert_eq!(t.screen.grid.cell(1, 0).unwrap().character, '中');
        assert_eq!((t.cursor.row, t.cursor.col), (1, 2));
        // Row 0 was soft-wrapped.
        assert!(t.screen.grid.row(0).unwrap().wrapped);
    }

    #[test]
    fn bulk_wide_run_with_one_column_left_wraps_whole_char() {
        // 5-col grid: 2 wide chars fill cols 0-3, leaving 1 column. The 3rd wide char cannot
        // fit in col 4 and must wrap entirely (no half-write), matching `put_char`.
        let t = run_sized("日本語".as_bytes(), 4, 5);
        assert_eq!(t.screen.grid.cell(0, 0).unwrap().character, '日');
        assert_eq!(t.screen.grid.cell(0, 2).unwrap().character, '本');
        // col 4 stays blank (no half of 語), and 語 lands on row 1.
        assert_eq!(t.screen.grid.cell(0, 4).unwrap().character, ' ');
        assert_eq!(t.screen.grid.cell(1, 0).unwrap().character, '語');
        assert_eq!((t.cursor.row, t.cursor.col), (1, 2));
    }

    #[test]
    fn bulk_narrow_run_wraps_at_right_edge() {
        // Width-1 run longer than the row: fills the row, wraps, continues. Compared against
        // the documented per-char autowrap behavior (park at edge, then wrap).
        let t = run_sized("Привет".as_bytes(), 4, 4); // 6 Cyrillic chars, 4-col grid
        assert_eq!(row(&t, 0), "Прив");
        assert_eq!(row(&t, 1), "ет");
        assert_eq!((t.cursor.row, t.cursor.col), (1, 2));
        assert!(t.screen.grid.row(0).unwrap().wrapped);
    }

    #[test]
    fn bulk_mixed_width_run_transitions() {
        // One `>= 0x80` run mixing width-2 and width-1: 你 (2) ω (1) 好 (2). Each segment is a
        // distinct width, so the bulk writer flushes at every width change.
        let t = run("你ω好".as_bytes());
        assert_eq!(t.screen.grid.cell(0, 0).unwrap().character, '你');
        assert!(
            t.screen
                .grid
                .cell(0, 0)
                .unwrap()
                .flags
                .contains(CellFlags::WIDE)
        );
        assert_eq!(t.screen.grid.cell(0, 2).unwrap().character, 'ω');
        assert!(t.screen.grid.cell(0, 2).unwrap().flags.is_empty());
        assert_eq!(t.screen.grid.cell(0, 3).unwrap().character, '好');
        assert!(
            t.screen
                .grid
                .cell(0, 3)
                .unwrap()
                .flags
                .contains(CellFlags::WIDE)
        );
        assert_eq!(t.cursor.col, 5);
    }

    #[test]
    fn bulk_overwrite_clears_straddling_wide_pairs() {
        // Write a wide char at col 1-2, move home, then bulk-write narrow text starting at col
        // 0. Overwriting col 1 (the wide head) must clear the orphaned tail at col 2.
        let mut t = Terminal::new(4, 10);
        t.process("x你".as_bytes()); // x at col 0, 你 head col 1, tail col 2
        t.process(b"\x1b[H"); // cursor home
        t.process("αβ".as_bytes()); // narrow Greek over cols 0,1
        assert_eq!(t.screen.grid.cell(0, 0).unwrap().character, 'α');
        assert_eq!(t.screen.grid.cell(0, 1).unwrap().character, 'β');
        // The wide head at col 1 was overwritten; its tail at col 2 must no longer be a spacer.
        let tail = t.screen.grid.cell(0, 2).unwrap();
        assert!(
            !tail.flags.contains(CellFlags::WIDE_SPACER_TAIL),
            "orphan tail must be cleared"
        );
        assert_eq!(tail.character, ' ');
    }

    #[test]
    fn bulk_overwrite_clears_left_straddling_spacer_tail() {
        // Bulk-write narrow text starting on a wide char's spacer tail: the head one cell to
        // the left must be cleared so it does not survive as a lone WIDE.
        let mut t = Terminal::new(4, 10);
        t.process("你".as_bytes()); // head col 0, tail col 1
        t.process(b"\x1b[1;2H"); // cursor to col 1 (the spacer tail)
        t.process("αβ".as_bytes()); // narrow over cols 1,2
        let head = t.screen.grid.cell(0, 0).unwrap();
        assert!(
            !head.flags.contains(CellFlags::WIDE),
            "orphan wide head must be cleared"
        );
        assert_eq!(t.screen.grid.cell(0, 1).unwrap().character, 'α');
        assert_eq!(t.screen.grid.cell(0, 2).unwrap().character, 'β');
    }

    #[test]
    fn bulk_run_with_autowrap_off_does_not_wrap() {
        // With autowrap disabled (DECRST 7) the whole run is routed to the per-char path
        // (`put_simple_str` bails on `!autowrap`). 6-col grid, autowrap off, 4 wide chars:
        // 日 fills 0-1, 本 fills 2-3, then 語 and 中 both land at col 4 (the last fitting
        // position) overwriting each other — exactly the legacy per-char no-autowrap behavior.
        // No wrap occurs.
        let mut t = Terminal::new(4, 6);
        t.process(b"\x1b[?7l"); // autowrap off
        t.process("日本語中".as_bytes());
        assert_eq!(t.screen.grid.cell(0, 0).unwrap().character, '日');
        assert_eq!(t.screen.grid.cell(0, 2).unwrap().character, '本');
        // The last wide char written wins col 4-5.
        assert_eq!(t.screen.grid.cell(0, 4).unwrap().character, '中');
        // No wrap: row 1 stays blank, cursor parked on row 0.
        assert_eq!(t.screen.grid.cell(1, 0).unwrap().character, ' ');
        assert_eq!(t.cursor.row, 0);
    }

    #[test]
    fn bulk_run_preserves_zwj_and_combining_clusters() {
        // A run containing ZWJ family emoji and a combining mark must still cluster correctly:
        // the bulk path defers every continuation + post-ZWJ char to `put_char`.
        // "👨‍👩x́" : family pair (man ZWJ woman) then x + combining acute.
        let t = run("👨\u{200D}👩x\u{0301}".as_bytes());
        // The family emoji is one WIDE cluster at col 0 (man, ZWJ, woman appended).
        let head = t.screen.grid.cell(0, 0).unwrap();
        assert_eq!(head.character, '👨');
        assert!(head.flags.contains(CellFlags::WIDE));
        assert!(head.flags.contains(CellFlags::HAS_GRAPHEME));
        assert_eq!(
            t.screen.grid.row(0).unwrap().cluster_continuation(0),
            Some(['\u{200D}', '👩'].as_slice())
        );
        // x + combining acute → single cell at col 2 (x has no NFC composition with U+0301?
        // 'x' + U+0301 does not compose, so it stays a stored cluster).
        let xcell = t.screen.grid.cell(0, 2).unwrap();
        assert_eq!(xcell.character, 'x');
        assert!(xcell.flags.contains(CellFlags::HAS_GRAPHEME));
    }

    #[test]
    fn bulk_left_right_margins_respected() {
        // With left/right margins (DECSLRM) active, the wrap edge is the right margin, not the
        // last column. A wide run must wrap within the margin band exactly as per-char does.
        let mut t = Terminal::new(4, 20);
        t.process(b"\x1b[?69h"); // enable left/right margin mode
        t.process(b"\x1b[3;8s"); // left margin col 3 (idx 2), right margin col 8 (idx 7)
        t.process(b"\x1b[1;3H"); // move into the band at col 3 (idx 2)
        t.process("日本語中".as_bytes()); // band is cols 2..=7 (6 cols) → 3 wide fit, 4th wraps
        assert_eq!(t.screen.grid.cell(0, 2).unwrap().character, '日');
        assert_eq!(t.screen.grid.cell(0, 4).unwrap().character, '本');
        assert_eq!(t.screen.grid.cell(0, 6).unwrap().character, '語');
        // 4th wraps to next row at the left margin (col idx 2).
        assert_eq!(t.screen.grid.cell(1, 2).unwrap().character, '中');
    }

    /// Full observable state of a terminal's primary grid: per-cell `(char, flags, style)`,
    /// the per-row grapheme sidecars, then `(cursor_row, cursor_col, pending_wrap, pending_zwj)`.
    type GridSnapshot = (
        Vec<(char, CellFlags, u16)>,
        Vec<Vec<(u16, Box<[char]>)>>,
        usize,
        usize,
        bool,
        bool,
    );

    /// Full observable state of a terminal's primary grid: every cell's character + flags +
    /// style, the grapheme sidecars, and the cursor/wrap state. Two terminals fed equivalent
    /// input must have identical snapshots.
    fn grid_snapshot(t: &Terminal) -> GridSnapshot {
        let rows = t.screen.grid.rows();
        let cols = t.screen.grid.cols();
        let mut cells = Vec::with_capacity(rows * cols);
        let mut sidecars = Vec::with_capacity(rows);
        for r in 0..rows {
            for c in 0..cols {
                let cell = t.screen.grid.cell(r, c).unwrap();
                cells.push((cell.character, cell.flags, cell.style_id));
            }
            let mut g = t.screen.grid.row(r).unwrap().graphemes.clone();
            g.sort_by_key(|(col, _)| *col);
            sidecars.push(g);
        }
        (
            cells,
            sidecars,
            t.cursor.row,
            t.cursor.col,
            t.pending_wrap,
            t.pending_zwj,
        )
    }

    /// The bulk run-writer must be byte-identical to the per-char path for any valid string,
    /// at any grid width, regardless of how many runs the string is split into.
    #[test]
    fn bulk_str_matches_per_char_path_exhaustive() {
        // A palette spanning every relevant class: ASCII, width-1 non-ASCII (Greek/Cyrillic/
        // Arabic), width-2 CJK/emoji, skin-tone modifier, ZWJ, combining marks, VS16, ZWSP.
        let palette: &[char] = &[
            'a',
            'Z',
            ' ',
            'ω',
            'Ω',
            'П',
            'и',
            'ا',
            'ل', // narrow
            '你',
            '好',
            '日',
            '🚀',
            '🎉',
            '🦀',
            '👨',
            '👩',
            '👍',        // wide
            '\u{1F3FD}', // skin tone (width-2 continuation)
            '\u{200D}',  // ZWJ
            '\u{0301}',
            '\u{0308}', // combining marks (width 0)
            '\u{FE0F}', // VS16 (width 0)
            '\u{200B}', // ZWSP (width 0, dropped — not an extender)
            '☂',        // width-1 base that VS16 can follow
        ];
        // Exhaustively cover short strings (lengths 0..=3) plus assorted longer ones, across a
        // spread of grid widths that put the wrap edge in different places.
        let widths = [2usize, 3, 4, 5, 7, 8, 16, 80];
        // Deterministic pseudo-random longer strings.
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut strings: Vec<String> = Vec::new();
        // All length-1 and length-2 sequences over the palette.
        for &a in palette {
            strings.push(a.to_string());
            for &b in palette {
                strings.push([a, b].iter().collect());
            }
        }
        // A batch of longer random strings (length 3..=40).
        for _ in 0..2000 {
            let len = 3 + (next() as usize % 38);
            let s: String = (0..len)
                .map(|_| palette[next() as usize % palette.len()])
                .collect();
            strings.push(s);
        }

        for &cols in &widths {
            for s in &strings {
                // Only feed valid `>= 0x80`-or-ASCII text; `put_simple_str` is called on
                // already-decoded valid UTF-8, so any `&str` is a legitimate input.
                let mut a = Terminal::new(6, cols);
                a.put_str_per_char(s);
                let mut b = Terminal::new(6, cols);
                b.put_str_bulk(s);
                assert_eq!(
                    grid_snapshot(&a),
                    grid_snapshot(&b),
                    "mismatch at cols={cols} for {s:?} (chars {:04X?})",
                    s.chars().map(|c| c as u32).collect::<Vec<_>>()
                );
            }
        }
    }

    // ----- RIS drops a buffered partial codepoint; CSI keeps it -----

    #[test]
    fn ris_mid_codepoint_drops_partial() {
        // RIS (`ESC c`) invalidates any buffered partial UTF-8 head. The resuming byte is then
        // a lone subpart rather than completing the dropped head.
        //
        // Head E4 BD, RIS, then 0xA0 (a lone continuation above C1) → one U+FFFD.
        assert_eq!(row(&run(b"\xE4\xBD\x1bc\xA0"), 0), "\u{FFFD}");
        // Same, but the resuming byte 0x90 is in the C1 range (a control) → nothing printed.
        assert_eq!(row(&run(b"\xE4\xBD\x1bc\x90"), 0), "");
        // 4-byte emoji truncated to 2 bytes, RIS, then resume → both resuming bytes are lone
        // C1 continuations (dropped) since the head was reset.
        assert_eq!(row(&run(b"\xF0\x9F\x1bc\x98\x80"), 0), "");
        // RIS with the partial fully buffered, then valid ASCII after reset.
        assert_eq!(row(&run(b"\xE4\xBD\x1bcOK"), 0), "OK");
    }

    #[test]
    fn csi_mid_codepoint_keeps_partial() {
        // Guard: a normal CSI/SGR escape mid-codepoint must NOT clear the partial — the head
        // survives and completes into a single decoded char.
        assert_eq!(row(&run(b"\xE4\xBD\x1b[1m\xA0"), 0), "你");
    }

    #[test]
    fn ris_mid_codepoint_across_process_calls() {
        // The dropped-partial behavior must hold across `process` calls: head buffered in one
        // read, RIS + resume delivered in the next.
        let mut t = Terminal::new(24, 80);
        t.process(b"\xE4\xBD");
        t.process(b"\x1bc\xA0");
        assert_eq!(row(&t, 0), "\u{FFFD}");

        let mut t = Terminal::new(24, 80);
        t.process(b"\xF0\x9F");
        t.process(b"\x1bc");
        t.process(b"\x98\x80");
        assert_eq!(row(&t, 0), "");
    }

    // ----- printable_ascii_run_len: SWAR boundary scan vs the scalar definition -----

    /// The exact behavior the SWAR scan must reproduce: count leading bytes in `0x20..=0x7E`.
    fn scalar_run_len(s: &[u8]) -> usize {
        s.iter().take_while(|&&b| matches!(b, 0x20..=0x7E)).count()
    }

    #[test]
    fn printable_ascii_run_len_all_256_first_byte() {
        // Every possible first byte: a leading printable byte must be counted; any of the three
        // terminator classes (< 0x20, == 0x7F, >= 0x80) must give run length 0. We test the
        // byte both alone and followed by known-printable bytes (so the SWAR word path runs).
        for b in 0u16..=255 {
            let b = b as u8;
            let printable = matches!(b, 0x20..=0x7E);

            // Alone (len 1, scalar path).
            assert_eq!(
                printable_ascii_run_len(&[b]),
                scalar_run_len(&[b]),
                "byte {b:#04x} alone",
            );
            assert_eq!(printable_ascii_run_len(&[b]), usize::from(printable));

            // As the first byte of a full 8-byte word (exercises the SWAR word path and the
            // little-endian trailing_zeros() index).
            let mut w = [b'A'; 8];
            w[0] = b;
            let expected = if printable { 8 } else { 0 };
            assert_eq!(
                printable_ascii_run_len(&w),
                expected,
                "byte {b:#04x} at word[0]"
            );
            assert_eq!(printable_ascii_run_len(&w), scalar_run_len(&w));
        }
    }

    #[test]
    fn printable_ascii_run_len_terminator_at_every_position() {
        // A single terminator placed at every index of an otherwise-all-printable buffer, for
        // buffer lengths spanning the scalar path, exactly one word, multi-word, and word +
        // tail. The returned length must equal the terminator's index. Covers the three
        // canonical terminators 0x1F, 0x7F, 0x80 explicitly.
        for &term in &[0x1Fu8, 0x7F, 0x80, 0x00, 0xFF, 0x90] {
            for len in 1..=40usize {
                for pos in 0..len {
                    let mut buf = vec![b'x'; len];
                    buf[pos] = term;
                    assert_eq!(
                        printable_ascii_run_len(&buf),
                        pos,
                        "term {term:#04x} at pos {pos} in len {len}",
                    );
                    assert_eq!(printable_ascii_run_len(&buf), scalar_run_len(&buf));
                }
            }
        }
    }

    #[test]
    fn printable_ascii_run_len_all_printable_and_empty() {
        assert_eq!(printable_ascii_run_len(&[]), 0);
        // All-printable buffers of every length up to several words return the full length.
        for len in 0..=40usize {
            let buf = vec![b'#'; len];
            assert_eq!(
                printable_ascii_run_len(&buf),
                len,
                "all-printable len {len}"
            );
        }
        // The printable-range endpoints 0x20 and 0x7E must themselves count as printable.
        assert_eq!(printable_ascii_run_len(&[0x20; 8]), 8);
        assert_eq!(printable_ascii_run_len(&[0x7E; 8]), 8);
    }

    #[test]
    fn printable_ascii_run_len_straddling_word_boundary() {
        // Terminators landing right at and around the 8-byte word boundary (indices 6..=9),
        // i.e. in the last byte of the first word, the first byte of the second word, etc.
        for &term in &[0x1Fu8, 0x7F, 0x80] {
            for pos in 6..=9usize {
                let mut buf = vec![b'A'; 16];
                buf[pos] = term;
                assert_eq!(
                    printable_ascii_run_len(&buf),
                    pos,
                    "term {term:#04x} straddling at pos {pos}",
                );
            }
        }
        // Multiple terminators: the run must end at the FIRST one regardless of later bytes.
        let mut buf = vec![b'A'; 16];
        buf[10] = 0x80;
        buf[3] = 0x7F;
        assert_eq!(printable_ascii_run_len(&buf), 3);
    }

    #[test]
    fn nonprintable_byte_mask_matches_scalar_per_lane() {
        // The SWAR mask's per-lane verdict must match the scalar predicate for every byte, in
        // every lane position, against several backgrounds (so carry interactions between
        // lanes — e.g. a 0xFF lane's +1 carry — are exercised next to printable neighbours).
        for &bg in &[b'A', 0x20u8, 0x7E, 0x00, 0xFF, 0x7F] {
            for lane in 0..8 {
                for b in 0u16..=255 {
                    let b = b as u8;
                    let mut bytes = [bg; 8];
                    bytes[lane] = b;
                    let word = u64::from_le_bytes(bytes);
                    let mask = nonprintable_byte_mask(word);
                    let lane_flagged = (mask >> (lane * 8)) & 0x80 != 0;
                    let lane_nonprintable = !matches!(b, 0x20..=0x7E);
                    assert_eq!(
                        lane_flagged, lane_nonprintable,
                        "byte {b:#04x} in lane {lane} over bg {bg:#04x}",
                    );
                }
            }
        }
        // Mask is exactly zero iff the whole word is printable.
        assert_eq!(nonprintable_byte_mask(u64::from_le_bytes(*b"ABCDEFGH")), 0);
        assert_ne!(
            nonprintable_byte_mask(u64::from_le_bytes(*b"ABCD\x7FFGH")),
            0
        );
    }

    #[test]
    fn printable_ascii_run_len_matches_scalar_on_realistic_buffers() {
        // The scan must agree with the scalar definition on buffers shaped like real terminal
        // output: long printable runs, embedded controls/DEL/UTF-8 lead bytes, the short
        // "hi" payloads from csi_heavy, and bytes straddling word boundaries. We walk each
        // buffer the way process_plain_text does and assert every chosen split matches scalar.
        let buffers: &[&[u8]] = &[
            b"The quick brown fox jumps over the lazy dog 0123456789 and then some more text!\n",
            b"hi",
            b"\x1b[31m", // would never reach the scan whole, but exercises bytes
            b"a\nb\tc\rd\x08e",
            b"line with DEL\x7Fhere and a C1 \x90 byte then more",
            &[
                0x20, 0x7E, 0x1F, 0x7F, 0x80, 0x41, 0x00, 0xFF, 0x42, 0x43, 0x44, 0x45,
            ],
            b"",
            b" ",
            b"\x7F",
        ];
        for buf in buffers {
            let mut i = 0;
            while i < buf.len() {
                if matches!(buf[i], 0x20..=0x7E) {
                    let n = printable_ascii_run_len(&buf[i..]);
                    assert_eq!(n, scalar_run_len(&buf[i..]), "buf {buf:?} at {i}");
                    assert!(n >= 1);
                    i += n;
                } else {
                    i += 1;
                }
            }
        }
    }

    /// The exact behavior the SWAR non-ASCII scan must reproduce: count leading bytes `>= 0x80`.
    fn scalar_non_ascii_run_len(s: &[u8]) -> usize {
        s.iter().take_while(|&&b| b >= 0x80).count()
    }

    #[test]
    fn non_ascii_run_len_all_256_first_byte() {
        // Every possible first byte: a leading `>= 0x80` byte must be counted; any byte `< 0x80`
        // terminates the run at length 0. Tested both alone (scalar path) and as the first byte
        // of a full 8-byte word (SWAR word path + little-endian trailing_zeros() index).
        for b in 0u16..=255 {
            let b = b as u8;
            let non_ascii = b >= 0x80;

            // Alone (len 1, scalar path).
            assert_eq!(
                non_ascii_run_len(&[b]),
                scalar_non_ascii_run_len(&[b]),
                "byte {b:#04x} alone",
            );
            assert_eq!(non_ascii_run_len(&[b]), usize::from(non_ascii));

            // As the first byte of a full 8-byte word of non-ASCII bytes (0xE6 = a UTF-8 lead).
            let mut w = [0xE6u8; 8];
            w[0] = b;
            let expected = if non_ascii { 8 } else { 0 };
            assert_eq!(non_ascii_run_len(&w), expected, "byte {b:#04x} at word[0]");
            assert_eq!(non_ascii_run_len(&w), scalar_non_ascii_run_len(&w));
        }
    }

    #[test]
    fn non_ascii_run_len_terminator_at_every_position() {
        // A single ASCII (`< 0x80`) terminator placed at every index of an otherwise-all-non-ASCII
        // buffer, for buffer lengths spanning the scalar path, exactly one word, multi-word, and
        // word + tail. The returned length must equal the terminator's index. Covers the boundary
        // terminator 0x7F, the C1 control 0x00 / 0x20, and the all-ASCII-bits 0x41 explicitly.
        for &term in &[0x7Fu8, 0x00, 0x20, 0x41, 0x7E, 0x0A] {
            for len in 1..=40usize {
                for pos in 0..len {
                    let mut buf = vec![0xBFu8; len]; // 0xBF: a UTF-8 continuation byte, >= 0x80
                    buf[pos] = term;
                    assert_eq!(
                        non_ascii_run_len(&buf),
                        pos,
                        "term {term:#04x} at pos {pos} in len {len}",
                    );
                    assert_eq!(non_ascii_run_len(&buf), scalar_non_ascii_run_len(&buf));
                }
            }
        }
    }

    #[test]
    fn non_ascii_run_len_all_non_ascii_and_empty() {
        assert_eq!(non_ascii_run_len(&[]), 0);
        // All-non-ASCII buffers of every length up to several words return the full length.
        for len in 0..=40usize {
            let buf = vec![0x80u8; len];
            assert_eq!(non_ascii_run_len(&buf), len, "all-non-ascii len {len}");
        }
        // The non-ASCII range endpoints 0x80 and 0xFF must themselves count as non-ASCII; the
        // ASCII endpoint 0x7F must not.
        assert_eq!(non_ascii_run_len(&[0x80; 8]), 8);
        assert_eq!(non_ascii_run_len(&[0xFF; 8]), 8);
        assert_eq!(non_ascii_run_len(&[0x7F; 8]), 0);
    }

    #[test]
    fn non_ascii_run_len_straddling_word_boundary() {
        // ASCII terminators landing right at and around the 8-byte word boundary (indices 6..=9),
        // i.e. in the last byte of the first word, the first byte of the second word, etc.
        for &term in &[0x7Fu8, 0x00, 0x41] {
            for pos in 6..=9usize {
                let mut buf = vec![0xE2u8; 16]; // 0xE2: a UTF-8 lead byte, >= 0x80
                buf[pos] = term;
                assert_eq!(
                    non_ascii_run_len(&buf),
                    pos,
                    "term {term:#04x} straddling at pos {pos}",
                );
            }
        }
        // Multiple terminators: the run must end at the FIRST one regardless of later bytes.
        let mut buf = vec![0x90u8; 16];
        buf[10] = 0x00;
        buf[3] = 0x41;
        assert_eq!(non_ascii_run_len(&buf), 3);
    }

    #[test]
    fn non_ascii_run_len_matches_scalar_on_fixture_and_realistic_buffers() {
        // The scan must agree with the scalar definition on buffers shaped like real terminal
        // output, including the exact utf8_heavy bench fixture line (CJK, emoji, Arabic broken
        // by ASCII spaces and a newline). We walk each buffer the way process_plain_text does
        // (gathering maximal `>= 0x80` runs) and assert every chosen split matches scalar.
        let fixture_line = "日本語中文한국어 🚀🎉✨🔥💡 العربية 日本語中文한국어 🌍🦀🎯\n";
        let buffers: &[&[u8]] = &[
            fixture_line.as_bytes(),
            "café résumé naïve\n".as_bytes(),
            "🚀🎉✨🔥💡🌍🦀🎯".as_bytes(), // all-multibyte, no ASCII break
            b"ascii then \xE6\x97\xA5\xE6\x9C\xAC then ascii",
            &[0x80, 0x41, 0xFF, 0x42, 0x90, 0xBF, 0x20, 0xE2, 0x82, 0xAC],
            b"",
            b"\x80",
            b"plain ascii only no high bytes",
        ];
        for buf in buffers {
            let mut i = 0;
            while i < buf.len() {
                if buf[i] >= 0x80 {
                    let n = non_ascii_run_len(&buf[i..]);
                    assert_eq!(n, scalar_non_ascii_run_len(&buf[i..]), "buf {buf:?} at {i}");
                    assert!(n >= 1);
                    i += n;
                } else {
                    i += 1;
                }
            }
        }
    }
}
