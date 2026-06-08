use crate::cell::{Attributes, Cell, Color};
use crate::grid::Grid;
use memchr::memchr_iter;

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
    grid: Grid,
    cursor: Cursor,
    saved_cursor: Cursor,
    current_cell: Cell,
    pending_responses: Vec<u8>,
    pending_wrap: bool,
    alt_grid: Option<Grid>,
    alt_saved_cursor: Option<Cursor>,
    bracketed_paste: bool,
}

impl Terminal {
    pub fn new(rows: usize, cols: usize) -> Self {
        Terminal {
            parser: vte::Parser::new(),
            grid: Grid::new(rows, cols),
            cursor: Cursor::default(),
            saved_cursor: Cursor::default(),
            current_cell: Cell::default(),
            pending_responses: Vec::new(),
            pending_wrap: false,
            alt_grid: None,
            alt_saved_cursor: None,
            bracketed_paste: false,
        }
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
                self.cursor.row = self.cursor.row.saturating_sub(n);
                true
            }
            b'B' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                self.cursor.row = (self.cursor.row + n).min(self.grid.rows() - 1);
                true
            }
            b'C' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                self.cursor.col = (self.cursor.col + n).min(self.grid.cols() - 1);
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
                self.cursor.row = (row.saturating_sub(1)).min(self.grid.rows() - 1);
                self.cursor.col = (col.saturating_sub(1)).min(self.grid.cols() - 1);
                true
            }
            b'J' => {
                let mode = params.first().copied().unwrap_or(0);
                erase_display_impl(&mut self.grid, &self.cursor, mode);
                true
            }
            b'K' => {
                let mode = params.first().copied().unwrap_or(0);
                erase_line_impl(&mut self.grid, &self.cursor, mode);
                true
            }
            b'm' => {
                sgr_apply_impl(&mut self.current_cell, params);
                true
            }
            b's' => {
                self.saved_cursor = self.cursor.clone();
                true
            }
            b'u' => {
                self.cursor.row = self.saved_cursor.row.min(self.grid.rows() - 1);
                self.cursor.col = self.saved_cursor.col.min(self.grid.cols() - 1);
                self.cursor.visible = self.saved_cursor.visible;
                true
            }
            _ => false,
        }
    }

    pub fn resize(&mut self, rows: usize, cols: usize) {
        self.grid.resize(rows, cols);
        if let Some(ref mut alt) = self.alt_grid {
            alt.resize(rows, cols);
        }
        if self.cursor.row >= rows {
            self.cursor.row = rows.saturating_sub(1);
        }
        if self.cursor.col >= cols {
            self.cursor.col = cols.saturating_sub(1);
        }
        self.pending_wrap = false;
    }

    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    pub fn grid_mut(&mut self) -> &mut Grid {
        &mut self.grid
    }

    pub fn cursor(&self) -> &Cursor {
        &self.cursor
    }

    pub fn take_responses(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending_responses)
    }

    pub fn text(&self) -> Vec<String> {
        let mut result = Vec::with_capacity(self.grid.rows());
        for r in 0..self.grid.rows() {
            let mut row = String::with_capacity(self.grid.cols());
            for c in 0..self.grid.cols() {
                row.push(self.grid.cell(r, c).unwrap().character);
            }
            result.push(row);
        }
        result
    }

    fn wrap_if_needed(&mut self) {
        if self.pending_wrap {
            self.pending_wrap = false;
            self.cursor.col = 0;
            self.cursor.row += 1;
            if self.cursor.row >= self.grid.rows() {
                self.cursor.row = self.grid.rows() - 1;
                self.scroll_up_fast();
            }
        }
    }

    fn put_char_fast(&mut self, c: char) {
        self.wrap_if_needed();
        let row = self.cursor.row;
        let col = self.cursor.col;
        if let Some(cell) = self.grid.cell_mut(row, col) {
            cell.character = c;
            cell.foreground = self.current_cell.foreground.clone();
            cell.background = self.current_cell.background.clone();
            cell.attributes = self.current_cell.attributes;
        }
        if self.cursor.col + 1 < self.grid.cols() {
            self.cursor.col += 1;
        } else {
            self.pending_wrap = true;
        }
    }

    fn line_feed_fast(&mut self) {
        self.pending_wrap = false;
        if self.cursor.row + 1 >= self.grid.rows() {
            self.scroll_up_fast();
        } else {
            self.cursor.row += 1;
        }
    }

    fn scroll_up_fast(&mut self) {
        let rows = self.grid.rows();
        let cols = self.grid.cols();
        for r in 0..rows - 1 {
            for c in 0..cols {
                let cell = self.grid.cell(r + 1, c).unwrap().clone();
                *self.grid.cell_mut(r, c).unwrap() = cell;
            }
        }
        for c in 0..cols {
            *self.grid.cell_mut(rows - 1, c).unwrap() = Cell::default();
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
                    self.cursor.col = next_tab.min(self.grid.cols() - 1);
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
            grid: &mut self.grid,
            cursor: &mut self.cursor,
            saved_cursor: &mut self.saved_cursor,
            current_cell: &mut self.current_cell,
            pending_wrap: &mut self.pending_wrap,
            alt_grid: &mut self.alt_grid,
            alt_saved_cursor: &mut self.alt_saved_cursor,
            bracketed_paste: &mut self.bracketed_paste,
            pending_responses: &mut self.pending_responses,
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

fn erase_display_impl(grid: &mut Grid, cursor: &Cursor, mode: u16) {
    let row = cursor.row;
    let col = cursor.col;
    match mode {
        0 => {
            for c in col..grid.cols() {
                *grid.cell_mut(row, c).unwrap() = Cell::default();
            }
            for r in (row + 1)..grid.rows() {
                for c in 0..grid.cols() {
                    *grid.cell_mut(r, c).unwrap() = Cell::default();
                }
            }
        }
        1 => {
            for r in 0..row {
                for c in 0..grid.cols() {
                    *grid.cell_mut(r, c).unwrap() = Cell::default();
                }
            }
            for c in 0..=col {
                *grid.cell_mut(row, c).unwrap() = Cell::default();
            }
        }
        2 => {
            for r in 0..grid.rows() {
                for c in 0..grid.cols() {
                    *grid.cell_mut(r, c).unwrap() = Cell::default();
                }
            }
        }
        _ => {}
    }
}

fn erase_line_impl(grid: &mut Grid, cursor: &Cursor, mode: u16) {
    let row = cursor.row;
    let col = cursor.col;
    match mode {
        0 => {
            for c in col..grid.cols() {
                *grid.cell_mut(row, c).unwrap() = Cell::default();
            }
        }
        1 => {
            for c in 0..=col {
                *grid.cell_mut(row, c).unwrap() = Cell::default();
            }
        }
        2 => {
            for c in 0..grid.cols() {
                *grid.cell_mut(row, c).unwrap() = Cell::default();
            }
        }
        _ => {}
    }
}

fn sgr_apply_impl(current_cell: &mut Cell, params: &[u16]) {
    let mut i = 0;
    while i < params.len() {
        match params[i] {
            0 => *current_cell = Cell::default(),
            1 => current_cell.attributes |= Attributes::BOLD,
            3 => current_cell.attributes |= Attributes::ITALIC,
            4 => current_cell.attributes |= Attributes::UNDERLINE,
            7 => current_cell.attributes |= Attributes::INVERSE,
            30..=37 => {
                current_cell.foreground = Color::Indexed((params[i] - 30) as u8);
            }
            38 if i + 1 < params.len() => match params[i + 1] {
                5 if i + 2 < params.len() => {
                    current_cell.foreground = Color::Indexed(params[i + 2] as u8);
                    i += 2;
                }
                2 if i + 4 < params.len() => {
                    current_cell.foreground =
                        Color::Rgb(params[i + 2] as u8, params[i + 3] as u8, params[i + 4] as u8);
                    i += 4;
                }
                _ => {}
            },
            39 => current_cell.foreground = Color::Default,
            40..=47 => {
                current_cell.background = Color::Indexed((params[i] - 40) as u8);
            }
            48 if i + 1 < params.len() => match params[i + 1] {
                5 if i + 2 < params.len() => {
                    current_cell.background = Color::Indexed(params[i + 2] as u8);
                    i += 2;
                }
                2 if i + 4 < params.len() => {
                    current_cell.background =
                        Color::Rgb(params[i + 2] as u8, params[i + 3] as u8, params[i + 4] as u8);
                    i += 4;
                }
                _ => {}
            },
            49 => current_cell.background = Color::Default,
            _ => {}
        }
        i += 1;
    }
}

struct Performer<'a> {
    grid: &'a mut Grid,
    cursor: &'a mut Cursor,
    saved_cursor: &'a mut Cursor,
    current_cell: &'a mut Cell,
    pending_wrap: &'a mut bool,
    alt_grid: &'a mut Option<Grid>,
    alt_saved_cursor: &'a mut Option<Cursor>,
    bracketed_paste: &'a mut bool,
    pending_responses: &'a mut Vec<u8>,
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
            if self.cursor.row >= self.grid.rows() {
                self.cursor.row = self.grid.rows() - 1;
                self.scroll_up();
            }
        }
    }

    fn put_char(&mut self, c: char) {
        self.wrap_if_needed();
        let row = self.cursor.row;
        let col = self.cursor.col;
        if let Some(cell) = self.grid.cell_mut(row, col) {
            cell.character = c;
            cell.foreground = self.current_cell.foreground.clone();
            cell.background = self.current_cell.background.clone();
            cell.attributes = self.current_cell.attributes;
        }
        if self.cursor.col + 1 < self.grid.cols() {
            self.cursor.col += 1;
        } else {
            *self.pending_wrap = true;
        }
    }

    fn line_feed(&mut self) {
        *self.pending_wrap = false;
        if self.cursor.row + 1 >= self.grid.rows() {
            self.scroll_up();
        } else {
            self.cursor.row += 1;
        }
    }

    fn scroll_up(&mut self) {
        let rows = self.grid.rows();
        let cols = self.grid.cols();
        for r in 0..rows - 1 {
            for c in 0..cols {
                let cell = self.grid.cell(r + 1, c).unwrap().clone();
                *self.grid.cell_mut(r, c).unwrap() = cell;
            }
        }
        for c in 0..cols {
            *self.grid.cell_mut(rows - 1, c).unwrap() = Cell::default();
        }
    }

    fn reset_state(&mut self) {
        let rows = self.grid.rows();
        let cols = self.grid.cols();
        *self.grid = Grid::new(rows, cols);
        *self.cursor = Cursor::default();
        *self.saved_cursor = Cursor::default();
        *self.current_cell = Cell::default();
        *self.pending_wrap = false;
        *self.alt_grid = None;
        *self.alt_saved_cursor = None;
        *self.bracketed_paste = false;
    }

    fn enter_alternate_screen(&mut self) {
        if self.alt_grid.is_some() {
            return;
        }
        *self.alt_saved_cursor = Some(self.cursor.clone());
        let rows = self.grid.rows();
        let cols = self.grid.cols();
        let fresh = Grid::new(rows, cols);
        let old_grid = std::mem::replace(self.grid, fresh);
        *self.alt_grid = Some(old_grid);
        *self.cursor = Cursor::default();
        *self.pending_wrap = false;
    }

    fn leave_alternate_screen(&mut self) {
        if let Some(alt) = self.alt_grid.take() {
            let _ = std::mem::replace(self.grid, alt);
            if let Some(saved) = self.alt_saved_cursor.take() {
                *self.cursor = saved;
            }
        }
    }

    fn set_private_mode(&mut self, mode: u16, enabled: bool) {
        match mode {
            25 => self.cursor.visible = enabled,
            1049 if enabled => self.enter_alternate_screen(),
            1049 => self.leave_alternate_screen(),
            2004 => *self.bracketed_paste = enabled,
            _ => {}
        }
    }

    fn report_private_mode(&mut self, mode: u16) {
        let value = match mode {
            25 => {
                if self.cursor.visible {
                    1
                } else {
                    2
                }
            }
            1049 => {
                if self.alt_grid.is_some() {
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
                let rows = self.grid.rows();
                let cols = self.grid.cols();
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
                self.cursor.col = next_tab.min(self.grid.cols() - 1);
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
                self.cursor.row = self.cursor.row.saturating_sub(n);
            }
            'B' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                self.cursor.row = (self.cursor.row + n).min(self.grid.rows() - 1);
            }
            'C' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                self.cursor.col = (self.cursor.col + n).min(self.grid.cols() - 1);
            }
            'D' => {
                let n = params.first().copied().unwrap_or(1).max(1) as usize;
                self.cursor.col = self.cursor.col.saturating_sub(n);
            }
            'H' => {
                let row = params.first().copied().unwrap_or(1).max(1) as usize;
                let col = params.get(1).copied().unwrap_or(1).max(1) as usize;
                self.cursor.row = (row.saturating_sub(1)).min(self.grid.rows() - 1);
                self.cursor.col = (col.saturating_sub(1)).min(self.grid.cols() - 1);
            }
            'J' => {
                let mode = params.first().copied().unwrap_or(0);
                erase_display_impl(self.grid, self.cursor, mode);
            }
            'K' => {
                let mode = params.first().copied().unwrap_or(0);
                erase_line_impl(self.grid, self.cursor, mode);
            }
            'm' => {
                sgr_apply_impl(self.current_cell, &params);
            }
            's' => {
                *self.saved_cursor = self.cursor.clone();
            }
            'u' => {
                self.cursor.row = self.saved_cursor.row.min(self.grid.rows() - 1);
                self.cursor.col = self.saved_cursor.col.min(self.grid.cols() - 1);
                self.cursor.visible = self.saved_cursor.visible;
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
