use terminal_core::{Color, Terminal};

#[test]
fn prints_wraps_and_moves_to_next_row() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"abcd");
    assert_eq!(terminal.text(), ["abc", "d  "]);
}

#[test]
fn applies_sgr_foreground_and_reset() {
    let mut terminal = Terminal::new(1, 2);
    terminal.process(b"\x1b[31mR\x1b[0mN");
    let style0 = terminal.style(terminal.grid().cell(0, 0).unwrap().style_id);
    assert_eq!(style0.foreground, Color::Indexed(1));
    let style1 = terminal.style(terminal.grid().cell(0, 1).unwrap().style_id);
    assert_eq!(style1.foreground, Color::Default);
}

#[test]
fn cursor_position_and_erase_display_are_bounded() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process(b"abcdefgh\x1b[1;2H\x1b[J");
    assert_eq!(terminal.text(), ["a   ", "    "]);
}

#[test]
fn carriage_return_moves_to_column_zero() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"abc\rX");
    assert_eq!(terminal.text(), ["Xbc "]);
}

#[test]
fn line_feed_advances_and_scrolls() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"a\nb");
    assert_eq!(terminal.text(), ["a  ", " b "]);
}

#[test]
fn line_feed_at_bottom_scrolls_up() {
    let mut terminal = Terminal::new(3, 1);
    terminal.process(b"a\nb\nc\nd");
    assert_eq!(terminal.text(), ["b", "c", "d"]);
}

#[test]
fn backspace_moves_cursor_left() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"ab\x08X");
    assert_eq!(terminal.text(), ["aX  "]);
}

#[test]
fn backspace_stops_at_column_zero() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"\x08X");
    assert_eq!(terminal.text(), ["X   "]);
}

#[test]
fn tab_advances_to_next_tab_stop() {
    let mut terminal = Terminal::new(1, 16);
    terminal.process(b"a\tb");
    assert_eq!(terminal.text(), ["a       b       "]);
}

#[test]
fn tab_at_end_stays_in_bounds() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"a\t");
    assert_eq!(terminal.text(), ["a   "]);
}

#[test]
fn cursor_up_is_bounded() {
    let mut terminal = Terminal::new(3, 3);
    terminal.process(b"\x1b[10AX");
    assert_eq!(terminal.text(), ["X  ", "   ", "   "]);
}

#[test]
fn cursor_down_is_bounded() {
    let mut terminal = Terminal::new(3, 3);
    terminal.process(b"\x1b[10BX");
    assert_eq!(terminal.text(), ["   ", "   ", "X  "]);
}

#[test]
fn cursor_right_is_bounded() {
    let mut terminal = Terminal::new(1, 3);
    terminal.process(b"\x1b[10CX");
    assert_eq!(terminal.text(), ["  X"]);
}

#[test]
fn cursor_left_is_bounded() {
    let mut terminal = Terminal::new(1, 3);
    terminal.process(b"ab\x1b[10DX");
    assert_eq!(terminal.text(), ["Xb "]);
}

#[test]
fn erase_line_right() {
    let mut terminal = Terminal::new(1, 5);
    terminal.process(b"abcde\x1b[1;2H\x1b[K");
    assert_eq!(terminal.text(), ["a    "]);
}

#[test]
fn erase_line_left() {
    let mut terminal = Terminal::new(1, 5);
    terminal.process(b"abcde\x1b[1;4H\x1b[1K");
    assert_eq!(terminal.text(), ["    e"]);
}

#[test]
fn erase_line_all() {
    let mut terminal = Terminal::new(1, 5);
    terminal.process(b"abcde\x1b[2K");
    assert_eq!(terminal.text(), ["     "]);
}

#[test]
fn sgr_256_color_foreground() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[38;5;42mX");
    let style = terminal.style(terminal.grid().cell(0, 0).unwrap().style_id);
    assert_eq!(style.foreground, Color::Indexed(42));
}

#[test]
fn sgr_rgb_foreground() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[38;2;10;20;30mX");
    let style = terminal.style(terminal.grid().cell(0, 0).unwrap().style_id);
    assert_eq!(style.foreground, Color::Rgb(10, 20, 30));
}

#[test]
fn sgr_background_and_reset() {
    let mut terminal = Terminal::new(1, 2);
    terminal.process(b"\x1b[44mA\x1b[0mB");
    let style0 = terminal.style(terminal.grid().cell(0, 0).unwrap().style_id);
    assert_eq!(style0.background, Color::Indexed(4));
    let style1 = terminal.style(terminal.grid().cell(0, 1).unwrap().style_id);
    assert_eq!(style1.background, Color::Default);
}

#[test]
fn save_and_restore_cursor() {
    let mut terminal = Terminal::new(3, 3);
    terminal.process(b"ab\x1b[s\x1b[2;2Hcd\x1b[uX");
    assert_eq!(terminal.text(), ["abX", " cd", "   "]);
}

#[test]
fn resize_clamps_cursor() {
    let mut terminal = Terminal::new(3, 5);
    terminal.process(b"abcde\nfghij\nklmno");
    terminal.resize(2, 3);
    assert!(terminal.cursor().row < 2);
    assert!(terminal.cursor().col < 3);
    assert_eq!(terminal.grid().rows(), 2);
    assert_eq!(terminal.grid().cols(), 3);
}

#[test]
fn erase_display_above() {
    let mut terminal = Terminal::new(3, 3);
    terminal.process(b"abcdefghi\x1b[3;2H\x1b[1J");
    assert_eq!(terminal.text(), ["   ", "   ", "  i"]);
}

#[test]
fn erase_display_all() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"abcdef\x1b[2J");
    assert_eq!(terminal.text(), ["   ", "   "]);
}

#[test]
fn alternate_screen_save_and_restore() {
    let mut terminal = Terminal::new(3, 5);
    terminal.process(b"main1\nmain2");
    let main_text_before = terminal.text();
    terminal.process(b"\x1b[?1049h");
    assert_eq!(terminal.text(), ["     ", "     ", "     "]);
    terminal.process(b"altXX");
    assert_eq!(terminal.text(), ["altXX", "     ", "     "]);
    terminal.process(b"\x1b[?1049l");
    assert_eq!(terminal.text(), main_text_before);
}

#[test]
fn device_status_report_responds_ok() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"\x1b[5n");
    assert_eq!(terminal.take_responses(), b"\x1b[0n");
}

#[test]
fn cursor_position_report_uses_one_based_coordinates() {
    let mut terminal = Terminal::new(3, 5);
    terminal.process(b"\x1b[2;3H\x1b[6n");
    assert_eq!(terminal.take_responses(), b"\x1b[2;3R");
}

#[test]
fn primary_device_attributes_responds_like_xterm() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[c");
    assert_eq!(terminal.take_responses(), b"\x1b[?1;2c");
}

#[test]
fn reports_text_area_size_in_characters() {
    let mut terminal = Terminal::new(24, 80);
    terminal.process(b"\x1b[18t");
    assert_eq!(terminal.take_responses(), b"\x1b[8;24;80t");
}

#[test]
fn reports_private_mode_state() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?25l\x1b[?25$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?25;2$y");
    assert!(!terminal.cursor().visible);
}

#[test]
fn bracketed_paste_mode_can_be_enabled_and_queried() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?2004h\x1b[?2004$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?2004;1$y");
}

#[test]
fn full_reset_clears_screen_and_modes() {
    let mut terminal = Terminal::new(2, 2);
    terminal.process(b"\x1b[31mAB\x1b[?2004h\x1b[?25l\x1bc");
    assert_eq!(terminal.text(), ["  ", "  "]);
    assert!(terminal.cursor().visible);
    assert_eq!(terminal.take_responses(), b"");
}

#[test]
fn resize_while_in_alt_screen_preserves_both_grids() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"main");
    terminal.process(b"\x1b[?1049h");
    terminal.process(b"alt");
    terminal.resize(3, 4);
    terminal.process(b"\x1b[?1049l");
    assert_eq!(terminal.grid().rows(), 3);
    assert_eq!(terminal.grid().cols(), 4);
}
