use terminal_core::{Color, MouseMode, Terminal};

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

#[test]
fn scroll_margins_restrict_scroll_region() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[2;4r");
    terminal.process(b"aaa\nbbb\nccc\nddd\neee\nfff");
    assert_eq!(terminal.text(), ["aaa", "ddd", "eee", "fff", "   "]);
}

#[test]
fn scroll_margins_top_line_remains_fixed() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[2;4r");
    terminal.process(b"111\n222\n333\n444\n555\naaa\nbbb\nccc");
    assert_eq!(terminal.text(), ["111", "aaa", "bbb", "ccc", "   "]);
}

#[test]
fn scroll_up_csi_s_scrolls_content_up_in_region() {
    let mut terminal = Terminal::new(4, 3);
    terminal.process(b"111\n222\n333\n444");
    terminal.process(b"\x1b[2;3r");
    terminal.process(b"\x1b[1S");
    assert_eq!(terminal.text(), ["111", "333", "   ", "444"]);
}

#[test]
fn scroll_up_csi_s_ignores_outside_region() {
    let mut terminal = Terminal::new(4, 3);
    terminal.process(b"\x1b[1;3r");
    terminal.process(b"111\n222\n333\n444");
    terminal.process(b"\x1b[2S");
    assert_eq!(terminal.text(), ["444", "   ", "   ", "   "]);
}

#[test]
fn scroll_down_csi_t_scrolls_content_down_in_region() {
    let mut terminal = Terminal::new(4, 3);
    terminal.process(b"111\n222\n333\n444");
    terminal.process(b"\x1b[2;3r");
    terminal.process(b"\x1b[1T");
    assert_eq!(terminal.text(), ["111", "   ", "222", "444"]);
}

#[test]
fn scroll_up_full_screen_when_no_margins_set() {
    let mut terminal = Terminal::new(3, 3);
    terminal.process(b"111\n222\n333");
    terminal.process(b"\x1b[1S");
    assert_eq!(terminal.text(), ["222", "333", "   "]);
}

#[test]
fn origin_mode_cup_relative_to_scroll_region() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[2;4r");
    terminal.process(b"\x1b[?6h");
    terminal.process(b"\x1b[HX");
    assert_eq!(terminal.text(), ["   ", "X  ", "   ", "   ", "   "]);
}

#[test]
fn origin_mode_cup_row_two_maps_to_scroll_top_plus_one() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[2;4r");
    terminal.process(b"\x1b[?6h");
    terminal.process(b"\x1b[2;1HX");
    assert_eq!(terminal.text(), ["   ", "   ", "X  ", "   ", "   "]);
}

#[test]
fn origin_mode_off_cup_uses_absolute_position() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[2;4r");
    terminal.process(b"\x1b[?6h");
    terminal.process(b"\x1b[?6l");
    terminal.process(b"\x1b[1;1HX");
    assert_eq!(terminal.text(), ["X  ", "   ", "   ", "   ", "   "]);
}

#[test]
fn origin_mode_line_feed_scrolls_within_region() {
    let mut terminal = Terminal::new(4, 3);
    terminal.process(b"000");
    terminal.process(b"\x1b[2;3r");
    terminal.process(b"\x1b[?6h");
    terminal.process(b"111\n222\n333\n");
    assert_eq!(terminal.text(), ["000", "333", "   ", "   "]);
}

#[test]
fn insert_lines_inserts_blanks_at_cursor_in_region() {
    let mut terminal = Terminal::new(4, 3);
    terminal.process(b"111\n222\n333\n444");
    terminal.process(b"\x1b[1;3r");
    terminal.process(b"\x1b[2;1H");
    terminal.process(b"\x1b[1L");
    assert_eq!(terminal.text(), ["111", "   ", "222", "444"]);
}

#[test]
fn insert_lines_outside_region_is_noop() {
    let mut terminal = Terminal::new(4, 3);
    terminal.process(b"111\n222\n333\n444");
    terminal.process(b"\x1b[2;3r");
    terminal.process(b"\x1b[4;1H");
    terminal.process(b"\x1b[1L");
    assert_eq!(terminal.text(), ["111", "222", "333", "444"]);
}

#[test]
fn delete_lines_deletes_lines_at_cursor_in_region() {
    let mut terminal = Terminal::new(4, 3);
    terminal.process(b"111\n222\n333\n444");
    terminal.process(b"\x1b[1;3r");
    terminal.process(b"\x1b[2;1H");
    terminal.process(b"\x1b[1M");
    assert_eq!(terminal.text(), ["111", "333", "   ", "444"]);
}

#[test]
fn delete_lines_multiple_deletes_n_lines() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"111\n222\n333\n444\n555");
    terminal.process(b"\x1b[2;4r");
    terminal.process(b"\x1b[2;1H");
    terminal.process(b"\x1b[2M");
    assert_eq!(terminal.text(), ["111", "444", "   ", "   ", "555"]);
}

#[test]
fn insert_chars_shifts_right_and_fills_blanks() {
    let mut terminal = Terminal::new(1, 6);
    terminal.process(b"ABCDEF");
    terminal.process(b"\x1b[1;2H");
    terminal.process(b"\x1b[2@");
    assert_eq!(terminal.text(), ["A  BCD"]);
}

#[test]
fn insert_chars_clamps_n_to_available_space() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"ABCD");
    terminal.process(b"\x1b[1;3H");
    terminal.process(b"\x1b[5@");
    assert_eq!(terminal.text(), ["AB  "]);
}

#[test]
fn delete_chars_shifts_left_and_fills_blanks() {
    let mut terminal = Terminal::new(1, 6);
    terminal.process(b"ABCDEF");
    terminal.process(b"\x1b[1;2H");
    terminal.process(b"\x1b[2P");
    assert_eq!(terminal.text(), ["ADEF  "]);
}

#[test]
fn erase_chars_replaces_with_blanks_no_shift() {
    let mut terminal = Terminal::new(1, 6);
    terminal.process(b"ABCDEF");
    terminal.process(b"\x1b[1;2H");
    terminal.process(b"\x1b[3X");
    assert_eq!(terminal.text(), ["A   EF"]);
}

#[test]
fn application_cursor_mode_can_be_enabled_and_disabled() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1h");
    terminal.process(b"\x1b[?1$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1;1$y");
    terminal.process(b"\x1b[?1l");
    terminal.process(b"\x1b[?1$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1;2$y");
}

#[test]
fn origin_mode_can_be_enabled_and_queried() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?6h");
    terminal.process(b"\x1b[?6$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?6;1$y");
}

#[test]
fn scroll_margins_default_zero_is_full_screen() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[r");
    terminal.process(b"111\n222\n333\n444\n555\n666");
    assert_eq!(terminal.text(), ["222", "333", "444", "555", "666"]);
}

#[test]
fn scroll_up_n_lines_respects_region() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"111\n222\n333\n444\n555");
    terminal.process(b"\x1b[1;4r");
    terminal.process(b"\x1b[2S");
    assert_eq!(terminal.text(), ["333", "444", "   ", "   ", "555"]);
}

#[test]
fn scroll_down_n_lines_respects_region() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"111\n222\n333\n444\n555");
    terminal.process(b"\x1b[1;4r");
    terminal.process(b"\x1b[2T");
    assert_eq!(terminal.text(), ["   ", "   ", "111", "222", "555"]);
}

#[test]
fn margins_reset_on_resize() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[2;4r");
    terminal.resize(10, 3);
    terminal.process(b"111\n222\n333\n444\n555\n666\n777\n888\n999\naaa\nbbb");
    assert_eq!(
        terminal.text(),
        [
            "222", "333", "444", "555", "666", "777", "888", "999", "aaa", "bbb"
        ]
    );
}

#[test]
fn margins_reset_on_ris_full_reset() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[2;4r");
    terminal.process(b"\x1bc");
    terminal.process(b"111\n222\n333\n444\n555\n666");
    assert_eq!(terminal.text(), ["222", "333", "444", "555", "666"]);
}

#[test]
fn scroll_up_zero_is_noop() {
    let mut terminal = Terminal::new(3, 3);
    terminal.process(b"111\n222\n333");
    terminal.process(b"\x1b[0S");
    assert_eq!(terminal.text(), ["111", "222", "333"]);
}

#[test]
fn insert_lines_n_larger_than_region_clamps() {
    let mut terminal = Terminal::new(4, 3);
    terminal.process(b"111\n222\n333\n444");
    terminal.process(b"\x1b[2;3r");
    terminal.process(b"\x1b[2;1H");
    terminal.process(b"\x1b[5L");
    assert_eq!(terminal.text(), ["111", "   ", "   ", "444"]);
}

#[test]
fn delete_lines_n_larger_than_region_clamps() {
    let mut terminal = Terminal::new(4, 3);
    terminal.process(b"111\n222\n333\n444");
    terminal.process(b"\x1b[2;3r");
    terminal.process(b"\x1b[2;1H");
    terminal.process(b"\x1b[5M");
    assert_eq!(terminal.text(), ["111", "   ", "   ", "444"]);
}

#[test]
fn origin_mode_cursor_up_bounded_by_scroll_top() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[2;4r");
    terminal.process(b"\x1b[?6h");
    terminal.process(b"\x1b[3;1H");
    terminal.process(b"\x1b[10AX");
    assert_eq!(terminal.text(), ["   ", "X  ", "   ", "   ", "   "]);
}

#[test]
fn origin_mode_cursor_down_bounded_by_scroll_bottom() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[2;4r");
    terminal.process(b"\x1b[?6h");
    terminal.process(b"\x1b[2;1H");
    terminal.process(b"\x1b[10BX");
    assert_eq!(terminal.text(), ["   ", "   ", "   ", "X  ", "   "]);
}

#[test]
fn scroll_margins_bottom_zero_uses_default() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[2;0r");
    terminal.process(b"111\n222\n333\n444\n555\naaa\nbbb");
    assert_eq!(terminal.text(), ["111", "444", "555", "aaa", "bbb"]);
}

#[test]
fn scroll_margins_invalid_top_greater_or_equal_bottom_is_ignored() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"\x1b[3;2r");
    terminal.process(b"111\n222\n333\n444\n555\naaa");
    assert_eq!(terminal.text(), ["222", "333", "444", "555", "aaa"]);
}

#[test]
fn delete_chars_clamps_n_to_available() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"ABCD");
    terminal.process(b"\x1b[1;3H");
    terminal.process(b"\x1b[5P");
    assert_eq!(terminal.text(), ["AB  "]);
}

#[test]
fn erase_chars_zero_is_noop() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"ABCD");
    terminal.process(b"\x1b[1;2H");
    terminal.process(b"\x1b[0X");
    assert_eq!(terminal.text(), ["ABCD"]);
}

#[test]
fn synchronized_output_can_be_enabled_and_queried() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?2026h");
    terminal.process(b"\x1b[?2026$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?2026;1$y");
    assert!(!terminal.take_redraw_request());
}

#[test]
fn synchronized_output_can_be_disabled() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?2026h");
    terminal.process(b"\x1b[?2026l");
    terminal.process(b"\x1b[?2026$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?2026;2$y");
}

#[test]
fn ris_resets_synchronized_output() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?2026h");
    terminal.process(b"\x1bc");
    assert!(terminal.take_redraw_request());
}

#[test]
fn take_redraw_request_returns_true_when_not_synchronized() {
    let mut terminal = Terminal::new(1, 1);
    assert!(terminal.take_redraw_request());
}

#[test]
fn take_redraw_request_returns_false_when_synchronized() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?2026h");
    assert!(!terminal.take_redraw_request());
}

#[test]
fn take_redraw_request_returns_true_after_sync_disabled() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?2026h");
    terminal.process(b"\x1b[?2026l");
    assert!(terminal.take_redraw_request());
}

#[test]
fn mouse_normal_mode_can_be_enabled_and_queried() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1000h");
    terminal.process(b"\x1b[?1000$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1000;1$y");
    assert_eq!(terminal.mouse_mode(), MouseMode::Normal);
}

#[test]
fn mouse_button_event_mode_can_be_enabled_and_queried() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1002h");
    terminal.process(b"\x1b[?1002$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1002;1$y");
    assert_eq!(terminal.mouse_mode(), MouseMode::ButtonEvent);
}

#[test]
fn mouse_any_event_mode_can_be_enabled_and_queried() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1003h");
    terminal.process(b"\x1b[?1003$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1003;1$y");
    assert_eq!(terminal.mouse_mode(), MouseMode::AnyEvent);
}

#[test]
fn mouse_modes_are_mutually_exclusive() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1000h");
    terminal.process(b"\x1b[?1003h");
    assert_eq!(terminal.mouse_mode(), MouseMode::AnyEvent);
}

#[test]
fn mouse_mode_can_be_disabled() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1003h");
    terminal.process(b"\x1b[?1003l");
    assert_eq!(terminal.mouse_mode(), MouseMode::None);
}

#[test]
fn disable_wrong_mouse_mode_does_nothing() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1003h");
    assert_eq!(terminal.mouse_mode(), MouseMode::AnyEvent);
    terminal.process(b"\x1b[?1000l");
    assert_eq!(terminal.mouse_mode(), MouseMode::AnyEvent);
    terminal.process(b"\x1b[?1002l");
    assert_eq!(terminal.mouse_mode(), MouseMode::AnyEvent);
}

#[test]
fn disable_matching_mode_only_resets_that_mode() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1002h");
    assert_eq!(terminal.mouse_mode(), MouseMode::ButtonEvent);
    terminal.process(b"\x1b[?1003l");
    assert_eq!(terminal.mouse_mode(), MouseMode::ButtonEvent);
    terminal.process(b"\x1b[?1002l");
    assert_eq!(terminal.mouse_mode(), MouseMode::None);
}

#[test]
fn sgr_mouse_mode_can_be_enabled_and_queried() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1006h");
    terminal.process(b"\x1b[?1006$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1006;1$y");
    assert!(terminal.sgr_mouse());
}

#[test]
fn sgr_mouse_mode_can_be_disabled() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1006h");
    terminal.process(b"\x1b[?1006l");
    assert!(!terminal.sgr_mouse());
}

#[test]
fn focus_reporting_can_be_enabled_and_queried() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1004h");
    terminal.process(b"\x1b[?1004$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1004;1$y");
    assert!(terminal.focus_reporting());
}

#[test]
fn focus_reporting_can_be_disabled() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1004h");
    terminal.process(b"\x1b[?1004l");
    assert!(!terminal.focus_reporting());
}

#[test]
fn ris_resets_mouse_and_focus_modes() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1003h");
    terminal.process(b"\x1b[?1006h");
    terminal.process(b"\x1b[?1004h");
    terminal.process(b"\x1bc");
    assert_eq!(terminal.mouse_mode(), MouseMode::None);
    assert!(!terminal.sgr_mouse());
    assert!(!terminal.focus_reporting());
}

#[test]
fn mouse_mode_disabled_reports_2() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1000$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1000;2$y");
}

#[test]
fn sgr_mouse_mode_disabled_reports_2() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1006$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1006;2$y");
}

#[test]
fn focus_reporting_disabled_reports_2() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1004$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1004;2$y");
}

// Unicode width and grapheme cluster gaps.
// These tests are ignored because the implementation does not exist yet.
// See docs/superpowers/plans/2026-06-08-unicode-width-graphemes.md for the plan.

#[test]
#[ignore = "wide characters should occupy 2 columns (CellFlags::WIDE + WIDE_SPACER_TAIL)"]
fn wide_character_occupies_two_cells() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process("\u{4e2d}".as_bytes()); // CJK '中' has width 2
    terminal.process(b"ab");
    let grid = terminal.grid();
    assert!(
        grid.cell(0, 0)
            .unwrap()
            .flags
            .contains(terminal_core::cell::CellFlags::WIDE),
        "wide character should set WIDE flag"
    );
    assert!(
        grid.cell(0, 1)
            .unwrap()
            .flags
            .contains(terminal_core::cell::CellFlags::WIDE_SPACER_TAIL),
        "cell after wide char should be WIDE_SPACER_TAIL"
    );
    assert_eq!(grid.cell(0, 2).unwrap().character, 'a');
    assert_eq!(grid.cell(0, 3).unwrap().character, 'b');
}

#[test]
#[ignore = "emoji like 😀 has width 2 and should occupy two cells"]
fn emoji_wide_character_occupies_two_cells() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process("\u{1f600}".as_bytes()); // 😀 has width 2
    terminal.process(b"ab");
    let grid = terminal.grid();
    assert!(
        grid.cell(0, 0)
            .unwrap()
            .flags
            .contains(terminal_core::cell::CellFlags::WIDE)
    );
    assert!(
        grid.cell(0, 1)
            .unwrap()
            .flags
            .contains(terminal_core::cell::CellFlags::WIDE_SPACER_TAIL)
    );
    assert_eq!(grid.cell(0, 2).unwrap().character, 'a');
}

#[test]
#[ignore = "combining marks like e + combining acute should merge into the base cell"]
fn combining_mark_merges_with_base_character() {
    let mut terminal = Terminal::new(1, 4);
    // 'e' followed by combining acute accent U+0301 → should be é in one cell
    terminal.process("e\u{0301}".as_bytes());
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 0).unwrap().character, '\u{00e9}');
    assert_eq!(grid.cell(0, 1).unwrap().character, ' ');
}

#[test]
#[ignore = "zero-width characters like ZWJ and ZWNBS should not advance cursor"]
fn zero_width_characters_do_not_advance_cursor() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process("a\u{200b}b".as_bytes()); // a + ZWSP + b
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 0).unwrap().character, 'a');
    assert_eq!(grid.cell(0, 1).unwrap().character, 'b');
    assert_eq!(grid.cell(0, 2).unwrap().character, ' ');
}

#[test]
#[ignore = "grapheme clusters like 👨‍👩‍👧‍👦 should be treated as single unit and occupy width 2"]
fn grapheme_cluster_treated_as_single_unit() {
    let mut terminal = Terminal::new(1, 8);
    // family emoji ZWJ sequence: man + ZWJ + woman + ZWJ + girl + ZWJ + boy
    terminal.process("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}".as_bytes());
    terminal.process(b"ab");
    let grid = terminal.grid();
    assert!(
        grid.cell(0, 0)
            .unwrap()
            .flags
            .contains(terminal_core::cell::CellFlags::WIDE)
    );
    assert!(
        grid.cell(0, 1)
            .unwrap()
            .flags
            .contains(terminal_core::cell::CellFlags::WIDE_SPACER_TAIL)
    );
    assert_eq!(grid.cell(0, 2).unwrap().character, 'a');
}
