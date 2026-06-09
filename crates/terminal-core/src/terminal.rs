use crate::cell::{Attributes, Color};
use crate::screen::Screen;
use crate::style::Style;
use memchr::memchr_iter;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseMode {
    None,
    Normal,
    ButtonEvent,
    AnyEvent,
}

#[derive(Clone, Debug)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
    pub visible: bool,
}

impl Default for Cursor {
    fn default() -> Self {
        Cursor {
            row: 0,
            col: 0,
            visible: true,
        }
    }
}

pub struct Terminal {
    parser: vte::Parser,
    screen: Screen,
    cursor: Cursor,
    saved_cursor: Cursor,
    current_style: Style,
    current_style_id: u16,
    pending_responses: Vec<u8>,
    pending_wrap: bool,
    alt_screen: Option<Screen>,
    alt_saved_cursor: Option<Cursor>,
    alt_origin_mode: Option<bool>,
    alt_application_cursor_mode: Option<bool>,
    bracketed_paste: bool,
    scroll_top: usize,
    scroll_bottom: usize,
    origin_mode: bool,
    application_cursor_mode: bool,
    synchronized_output: bool,
    mouse_mode: MouseMode,
    sgr_mouse: bool,
    focus_reporting: bool,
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
            pending_wrap: false,
            alt_screen: None,
            alt_saved_cursor: None,
            alt_origin_mode: None,
            alt_application_cursor_mode: None,
            bracketed_paste: false,
            scroll_top: 0,
            scroll_bottom: rows.saturating_sub(1),
            origin_mode: false,
            application_cursor_mode: false,
            synchronized_output: false,
            mouse_mode: MouseMode::None,
            sgr_mouse: false,
            focus_reporting: false,
        }
    }

    pub fn take_redraw_request(&mut self) -> bool {
        !self.synchronized_output
    }

    pub fn process(&mut self, bytes: &[u8]) {
        let mut prev = 0;
        for esc_pos in memchr_iter(0x1B, bytes) {
            if esc_pos > prev {
                self.process_plain_text(&bytes[prev..esc_pos]);
            }
            let seq_end = esc_pos + escape_seq_len(&bytes[esc_pos..]);
            let seq = &bytes[esc_pos..seq_end.min(bytes.len())];
            if !self.try_csi_fast_path(seq) {
                self.advance_vte(seq);
            }
            prev = seq_end.min(bytes.len());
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
                self.cursor.col = (self.cursor.col + n).min(self.screen.grid.cols() - 1);
                true
            }
            b'D' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                self.cursor.col = self.cursor.col.saturating_sub(n);
                true
            }
            b'H' => {
                let row = params.first().copied().unwrap_or(1).max(1) as usize;
                let col = params.get(1).copied().unwrap_or(1).max(1) as usize;
                if self.origin_mode {
                    let abs_row = self.scroll_top + row.saturating_sub(1);
                    self.cursor.row = abs_row.min(self.scroll_bottom);
                } else {
                    self.cursor.row = (row.saturating_sub(1)).min(self.screen.grid.rows() - 1);
                }
                self.cursor.col = (col.saturating_sub(1)).min(self.screen.grid.cols() - 1);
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
                self.saved_cursor = self.cursor.clone();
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
                        if self.origin_mode {
                            self.cursor.row = top;
                            self.cursor.col = 0;
                        }
                    }
                }
                true
            }
            b'S' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .scroll_region_up(self.scroll_top, self.scroll_bottom, n);
                if self.screen.grid.viewport_offset() > 0 {
                    self.screen.grid.set_needs_auto_scroll();
                }
                true
            }
            b'T' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .scroll_region_down(self.scroll_top, self.scroll_bottom, n);
                true
            }
            b'L' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                let cursor_row = self.cursor.row;
                if n > 0 && cursor_row >= self.scroll_top && cursor_row <= self.scroll_bottom {
                    let max_n = self.scroll_bottom - cursor_row + 1;
                    let n = n.min(max_n);
                    self.screen
                        .scroll_region_down(cursor_row, self.scroll_bottom, n);
                }
                true
            }
            b'M' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                let cursor_row = self.cursor.row;
                if n > 0 && cursor_row >= self.scroll_top && cursor_row <= self.scroll_bottom {
                    let max_n = self.scroll_bottom - cursor_row + 1;
                    let n = n.min(max_n);
                    self.screen
                        .scroll_region_up(cursor_row, self.scroll_bottom, n);
                    if self.screen.grid.viewport_offset() > 0 {
                        self.screen.grid.set_needs_auto_scroll();
                    }
                }
                true
            }
            b'@' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .insert_chars(self.cursor.row, self.cursor.col, n);
                true
            }
            b'P' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .delete_chars(self.cursor.row, self.cursor.col, n);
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
        self.screen.resize(rows, cols);
        if let Some(ref mut alt) = self.alt_screen {
            alt.resize(rows, cols);
        }
        if self.cursor.row >= rows {
            self.cursor.row = rows.saturating_sub(1);
        }
        if self.cursor.col >= cols {
            self.cursor.col = cols.saturating_sub(1);
        }
        self.scroll_top = 0;
        self.scroll_bottom = rows.saturating_sub(1);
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

    pub fn mouse_mode(&self) -> MouseMode {
        self.mouse_mode
    }

    pub fn sgr_mouse(&self) -> bool {
        self.sgr_mouse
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

    fn wrap_if_needed(&mut self) {
        if self.pending_wrap {
            self.pending_wrap = false;
            self.cursor.col = 0;
            self.cursor.row += 1;
            if self.cursor.row > self.scroll_bottom {
                self.cursor.row = self.scroll_bottom;
                self.scroll_up_fast();
            }
        }
    }

    fn put_char_fast(&mut self, c: char) {
        self.wrap_if_needed();
        let row = self.cursor.row;
        let col = self.cursor.col;
        self.screen
            .set_cell_style(row, col, c, self.current_style_id);
        if self.cursor.col + 1 < self.screen.grid.cols() {
            self.cursor.col += 1;
        } else {
            self.pending_wrap = true;
        }
    }

    fn line_feed_fast(&mut self) {
        if self.pending_wrap {
            self.pending_wrap = false;
            self.cursor.col = 0;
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
        self.screen
            .scroll_region_up(self.scroll_top, self.scroll_bottom, 1);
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
                    self.put_char_fast(b as char);
                    i += 1;
                }
                0x0A | 0x0B | 0x0C => {
                    self.line_feed_fast();
                    i += 1;
                }
                0x0D => {
                    self.pending_wrap = false;
                    self.cursor.col = 0;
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
                    self.advance_vte(&bytes[start..i]);
                }
            }
        }
    }

    fn advance_vte(&mut self, bytes: &[u8]) {
        let mut performer = Performer {
            screen: &mut self.screen,
            cursor: &mut self.cursor,
            saved_cursor: &mut self.saved_cursor,
            current_style: &mut self.current_style,
            current_style_id: &mut self.current_style_id,
            pending_wrap: &mut self.pending_wrap,
            alt_screen: &mut self.alt_screen,
            alt_saved_cursor: &mut self.alt_saved_cursor,
            alt_origin_mode: &mut self.alt_origin_mode,
            alt_application_cursor_mode: &mut self.alt_application_cursor_mode,
            bracketed_paste: &mut self.bracketed_paste,
            pending_responses: &mut self.pending_responses,
            scroll_top: &mut self.scroll_top,
            scroll_bottom: &mut self.scroll_bottom,
            origin_mode: &mut self.origin_mode,
            application_cursor_mode: &mut self.application_cursor_mode,
            synchronized_output: &mut self.synchronized_output,
            mouse_mode: &mut self.mouse_mode,
            sgr_mouse: &mut self.sgr_mouse,
            focus_reporting: &mut self.focus_reporting,
        };
        self.parser.advance(&mut performer, bytes);
    }
}

fn escape_seq_len(bytes: &[u8]) -> usize {
    if bytes.len() < 2 {
        return bytes.len();
    }
    match bytes[1] {
        b'[' => {
            for i in 2..bytes.len() {
                if (0x40..=0x7E).contains(&bytes[i]) {
                    return i + 1;
                }
            }
            bytes.len()
        }
        b']' => {
            let mut i = 2;
            while i < bytes.len() {
                if bytes[i] == 0x07 {
                    return i + 1;
                }
                if bytes[i] == 0x1B && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                    return i + 2;
                }
                i += 1;
            }
            bytes.len()
        }
        _ => {
            if bytes[1].wrapping_sub(0x20) < 0x10 {
                for i in 2..bytes.len() {
                    if (0x30..=0x7E).contains(&bytes[i]) {
                        return i + 1;
                    }
                }
                bytes.len()
            } else {
                2
            }
        }
    }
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

fn sgr_apply_impl(current_style: &mut Style, params: &[u16]) {
    let mut i = 0;
    while i < params.len() {
        match params[i] {
            0 => *current_style = Style::default(),
            1 => current_style.attributes |= Attributes::BOLD,
            3 => current_style.attributes |= Attributes::ITALIC,
            4 => current_style.attributes |= Attributes::UNDERLINE,
            7 => current_style.attributes |= Attributes::INVERSE,
            30..=37 => {
                current_style.foreground = Color::Indexed((params[i] - 30) as u8);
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
    alt_screen: &'a mut Option<Screen>,
    alt_saved_cursor: &'a mut Option<Cursor>,
    alt_origin_mode: &'a mut Option<bool>,
    alt_application_cursor_mode: &'a mut Option<bool>,
    bracketed_paste: &'a mut bool,
    pending_responses: &'a mut Vec<u8>,
    scroll_top: &'a mut usize,
    scroll_bottom: &'a mut usize,
    origin_mode: &'a mut bool,
    application_cursor_mode: &'a mut bool,
    synchronized_output: &'a mut bool,
    mouse_mode: &'a mut MouseMode,
    sgr_mouse: &'a mut bool,
    focus_reporting: &'a mut bool,
}

fn push_response(buf: &mut Vec<u8>, response: &[u8]) {
    buf.extend_from_slice(response);
}

impl Performer<'_> {
    fn wrap_if_needed(&mut self) {
        if *self.pending_wrap {
            *self.pending_wrap = false;
            self.cursor.col = 0;
            self.cursor.row += 1;
            if self.cursor.row > *self.scroll_bottom {
                self.cursor.row = *self.scroll_bottom;
                self.scroll_up();
            }
        }
    }

    fn put_char(&mut self, c: char) {
        self.wrap_if_needed();
        let row = self.cursor.row;
        let col = self.cursor.col;
        self.screen
            .set_cell_style(row, col, c, *self.current_style_id);
        if self.cursor.col + 1 < self.screen.grid.cols() {
            self.cursor.col += 1;
        } else {
            *self.pending_wrap = true;
        }
    }

    fn line_feed(&mut self) {
        if *self.pending_wrap {
            *self.pending_wrap = false;
            self.cursor.col = 0;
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
        self.screen.scroll_region_up(top, bottom, 1);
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
        *self.alt_screen = None;
        *self.alt_saved_cursor = None;
        *self.alt_origin_mode = None;
        *self.alt_application_cursor_mode = None;
        *self.bracketed_paste = false;
        *self.scroll_top = 0;
        *self.scroll_bottom = rows.saturating_sub(1);
        *self.origin_mode = false;
        *self.application_cursor_mode = false;
        *self.synchronized_output = false;
        *self.mouse_mode = MouseMode::None;
        *self.sgr_mouse = false;
        *self.focus_reporting = false;
    }

    fn enter_alternate_screen(&mut self) {
        if self.alt_screen.is_some() {
            return;
        }
        *self.alt_saved_cursor = Some(self.cursor.clone());
        *self.alt_origin_mode = Some(*self.origin_mode);
        *self.alt_application_cursor_mode = Some(*self.application_cursor_mode);
        let rows = self.screen.grid.rows();
        let cols = self.screen.grid.cols();
        let fresh = Screen::new(rows, cols);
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
        *self.origin_mode = false;
        *self.application_cursor_mode = false;
    }

    fn leave_alternate_screen(&mut self) {
        if let Some(alt) = self.alt_screen.take() {
            self.screen.release_all_cells();
            *self.screen = alt;
            *self.current_style_id = self
                .screen
                .styles
                .lookup_or_insert(self.current_style.clone());
            if let Some(saved) = self.alt_saved_cursor.take() {
                *self.cursor = saved;
            }
            if let Some(saved) = self.alt_origin_mode.take() {
                *self.origin_mode = saved;
            }
            if let Some(saved) = self.alt_application_cursor_mode.take() {
                *self.application_cursor_mode = saved;
            }
        }
    }

    fn set_private_mode(&mut self, mode: u16, enabled: bool) {
        match mode {
            1 => *self.application_cursor_mode = enabled,
            6 => {
                *self.origin_mode = enabled;
                if enabled {
                    self.cursor.row = *self.scroll_top;
                    self.cursor.col = 0;
                }
            }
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
            1049 if enabled => self.enter_alternate_screen(),
            1049 => self.leave_alternate_screen(),
            2004 => *self.bracketed_paste = enabled,
            2026 => *self.synchronized_output = enabled,
            _ => {}
        }
    }

    fn report_private_mode(&mut self, mode: u16) {
        let value = match mode {
            1 => {
                if *self.application_cursor_mode {
                    1
                } else {
                    2
                }
            }
            6 => {
                if *self.origin_mode {
                    1
                } else {
                    2
                }
            }
            25 => {
                if self.cursor.visible {
                    1
                } else {
                    2
                }
            }
            1000 => {
                if *self.mouse_mode == MouseMode::Normal {
                    1
                } else {
                    2
                }
            }
            1002 => {
                if *self.mouse_mode == MouseMode::ButtonEvent {
                    1
                } else {
                    2
                }
            }
            1003 => {
                if *self.mouse_mode == MouseMode::AnyEvent {
                    1
                } else {
                    2
                }
            }
            1004 => {
                if *self.focus_reporting {
                    1
                } else {
                    2
                }
            }
            1006 => {
                if *self.sgr_mouse {
                    1
                } else {
                    2
                }
            }
            1049 => {
                if self.alt_screen.is_some() {
                    1
                } else {
                    2
                }
            }
            2004 => {
                if *self.bracketed_paste {
                    1
                } else {
                    2
                }
            }
            2026 => {
                if *self.synchronized_output {
                    1
                } else {
                    2
                }
            }
            _ => 2,
        };
        push_response(
            self.pending_responses,
            format!("\x1b[?{mode};{value}$y").as_bytes(),
        );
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
                self.cursor.col = 0;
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
        *self.pending_wrap = false;
        let params: Vec<u16> = params.iter().flat_map(|sub| sub.iter().copied()).collect();
        if intermediates == b"?" {
            match action {
                'h' => {
                    for mode in &params {
                        self.set_private_mode(*mode, true);
                    }
                }
                'l' => {
                    for mode in &params {
                        self.set_private_mode(*mode, false);
                    }
                }
                _ => self.handle_query(&params, intermediates, action),
            }
            return;
        }

        if matches!(action, 'n' | 'c' | 't') {
            self.handle_query(&params, intermediates, action);
            return;
        }
        if action == 'p' && intermediates == [b'?', b'$'] {
            self.handle_query(&params, intermediates, action);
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
                self.cursor.col = (self.cursor.col + n).min(self.screen.grid.cols() - 1);
            }
            'D' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                self.cursor.col = self.cursor.col.saturating_sub(n);
            }
            'H' => {
                let row = params.first().copied().unwrap_or(1).max(1) as usize;
                let col = params.get(1).copied().unwrap_or(1).max(1) as usize;
                if *self.origin_mode {
                    let abs_row = *self.scroll_top + row.saturating_sub(1);
                    self.cursor.row = abs_row.min(*self.scroll_bottom);
                } else {
                    self.cursor.row = (row.saturating_sub(1)).min(self.screen.grid.rows() - 1);
                }
                self.cursor.col = (col.saturating_sub(1)).min(self.screen.grid.cols() - 1);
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
                sgr_apply_impl(self.current_style, &params);
                *self.current_style_id = self
                    .screen
                    .styles
                    .lookup_or_insert(self.current_style.clone());
            }
            's' => {
                *self.saved_cursor = self.cursor.clone();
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
                        if *self.origin_mode {
                            self.cursor.row = top;
                            self.cursor.col = 0;
                        }
                    }
                }
            }
            'S' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .scroll_region_up(*self.scroll_top, *self.scroll_bottom, n);
                if self.screen.grid.viewport_offset() > 0 {
                    self.screen.grid.set_needs_auto_scroll();
                }
            }
            'T' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .scroll_region_down(*self.scroll_top, *self.scroll_bottom, n);
            }
            'L' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                let cursor_row = self.cursor.row;
                if n > 0 && cursor_row >= *self.scroll_top && cursor_row <= *self.scroll_bottom {
                    let max_n = *self.scroll_bottom - cursor_row + 1;
                    let n = n.min(max_n);
                    self.screen
                        .scroll_region_down(cursor_row, *self.scroll_bottom, n);
                }
            }
            'M' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                let cursor_row = self.cursor.row;
                if n > 0 && cursor_row >= *self.scroll_top && cursor_row <= *self.scroll_bottom {
                    let max_n = *self.scroll_bottom - cursor_row + 1;
                    let n = n.min(max_n);
                    self.screen
                        .scroll_region_up(cursor_row, *self.scroll_bottom, n);
                    if self.screen.grid.viewport_offset() > 0 {
                        self.screen.grid.set_needs_auto_scroll();
                    }
                }
            }
            '@' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .insert_chars(self.cursor.row, self.cursor.col, n);
            }
            'P' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen
                    .delete_chars(self.cursor.row, self.cursor.col, n);
            }
            'X' => {
                let n = params.first().copied().unwrap_or(1) as usize;
                self.screen.erase_chars(self.cursor.row, self.cursor.col, n);
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        if intermediates.is_empty() && byte == b'c' {
            self.reset_state();
        }
    }
}
