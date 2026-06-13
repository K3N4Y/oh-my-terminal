use terminal_core::{CellFlags, Color, CursorShape, MouseMode, Terminal};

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
fn sgr_reset_codes_clear_only_targeted_attributes() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"[1;3;4;7mA[22mB[23mC[24;27mD");

    let style_a = terminal.style(terminal.grid().cell(0, 0).unwrap().style_id);
    assert!(style_a.attributes.contains(terminal_core::Attributes::BOLD));
    assert!(
        style_a
            .attributes
            .contains(terminal_core::Attributes::ITALIC)
    );
    assert!(
        style_a
            .attributes
            .contains(terminal_core::Attributes::UNDERLINE)
    );
    assert!(
        style_a
            .attributes
            .contains(terminal_core::Attributes::INVERSE)
    );

    let style_b = terminal.style(terminal.grid().cell(0, 1).unwrap().style_id);
    assert!(!style_b.attributes.contains(terminal_core::Attributes::BOLD));
    assert!(
        style_b
            .attributes
            .contains(terminal_core::Attributes::ITALIC)
    );
    assert!(
        style_b
            .attributes
            .contains(terminal_core::Attributes::UNDERLINE)
    );
    assert!(
        style_b
            .attributes
            .contains(terminal_core::Attributes::INVERSE)
    );

    let style_c = terminal.style(terminal.grid().cell(0, 2).unwrap().style_id);
    assert!(!style_c.attributes.contains(terminal_core::Attributes::BOLD));
    assert!(
        !style_c
            .attributes
            .contains(terminal_core::Attributes::ITALIC)
    );
    assert!(
        style_c
            .attributes
            .contains(terminal_core::Attributes::UNDERLINE)
    );
    assert!(
        style_c
            .attributes
            .contains(terminal_core::Attributes::INVERSE)
    );

    let style_d = terminal.style(terminal.grid().cell(0, 3).unwrap().style_id);
    assert!(style_d.attributes.is_empty());
}

#[test]
fn sgr_dim_strikethrough_overline_are_applied_and_reset() {
    let mut terminal = Terminal::new(1, 5);
    // A: dim, B: strikethrough, C: overline, D: dim reset (22), E: strike+overline reset.
    terminal.process(b"\x1b[2mA\x1b[9mB\x1b[53mC\x1b[22mD\x1b[29;55mE");

    let style_a = terminal.style(terminal.grid().cell(0, 0).unwrap().style_id);
    assert!(style_a.attributes.contains(terminal_core::Attributes::DIM));

    let style_b = terminal.style(terminal.grid().cell(0, 1).unwrap().style_id);
    assert!(
        style_b
            .attributes
            .contains(terminal_core::Attributes::STRIKETHROUGH)
    );

    let style_c = terminal.style(terminal.grid().cell(0, 2).unwrap().style_id);
    assert!(
        style_c
            .attributes
            .contains(terminal_core::Attributes::OVERLINE)
    );

    // SGR 22 clears dim (and bold) but leaves strikethrough/overline intact.
    let style_d = terminal.style(terminal.grid().cell(0, 3).unwrap().style_id);
    assert!(!style_d.attributes.contains(terminal_core::Attributes::DIM));
    assert!(
        style_d
            .attributes
            .contains(terminal_core::Attributes::STRIKETHROUGH)
    );
    assert!(
        style_d
            .attributes
            .contains(terminal_core::Attributes::OVERLINE)
    );

    // SGR 29 and 55 clear strikethrough and overline respectively.
    let style_e = terminal.style(terminal.grid().cell(0, 4).unwrap().style_id);
    assert!(style_e.attributes.is_empty());
}

#[test]
fn sgr_underline_color_indexed_and_rgb_and_reset() {
    let mut terminal = Terminal::new(1, 3);
    // A: indexed underline color, B: rgb underline color, C: reset (59).
    terminal.process(b"\x1b[4;58;5;200mA\x1b[58;2;1;2;3mB\x1b[59mC");

    let style_a = terminal.style(terminal.grid().cell(0, 0).unwrap().style_id);
    assert!(
        style_a
            .attributes
            .contains(terminal_core::Attributes::UNDERLINE)
    );
    assert_eq!(style_a.underline_color, Color::Indexed(200));

    let style_b = terminal.style(terminal.grid().cell(0, 1).unwrap().style_id);
    assert_eq!(style_b.underline_color, Color::Rgb(1, 2, 3));

    let style_c = terminal.style(terminal.grid().cell(0, 2).unwrap().style_id);
    assert_eq!(style_c.underline_color, Color::Default);
}

#[test]
fn sgr_bright_foreground_and_background_colors_are_preserved() {
    let mut terminal = Terminal::new(1, 2);
    terminal.process(b"[90;100mA[97;107mB");

    let style_a = terminal.style(terminal.grid().cell(0, 0).unwrap().style_id);
    assert_eq!(style_a.foreground, Color::Indexed(8));
    assert_eq!(style_a.background, Color::Indexed(8));

    let style_b = terminal.style(terminal.grid().cell(0, 1).unwrap().style_id);
    assert_eq!(style_b.foreground, Color::Indexed(15));
    assert_eq!(style_b.background, Color::Indexed(15));
}

#[test]
fn save_and_restore_cursor() {
    let mut terminal = Terminal::new(3, 3);
    terminal.process(b"ab\x1b[s\x1b[2;2Hcd\x1b[uX");
    assert_eq!(terminal.text(), ["abX", " cd", "   "]);
}

#[test]
fn decscusr_sets_cursor_shape_and_blink() {
    let mut terminal = Terminal::new(2, 4);
    // Defaults: steady block.
    assert_eq!(terminal.cursor().shape, CursorShape::Block);
    assert!(!terminal.cursor().blink);

    terminal.process(b"\x1b[5 q"); // blinking beam
    assert_eq!(terminal.cursor().shape, CursorShape::Beam);
    assert!(terminal.cursor().blink);

    terminal.process(b"\x1b[4 q"); // steady underline
    assert_eq!(terminal.cursor().shape, CursorShape::Underline);
    assert!(!terminal.cursor().blink);

    terminal.process(b"\x1b[2 q"); // steady block
    assert_eq!(terminal.cursor().shape, CursorShape::Block);
    assert!(!terminal.cursor().blink);
}

#[test]
fn dec_mode_12_toggles_cursor_blink() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process(b"\x1b[?12h");
    assert!(terminal.cursor().blink);
    terminal.process(b"\x1b[?12l");
    assert!(!terminal.cursor().blink);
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
fn reflow_rewraps_soft_wrapped_line_on_shrink() {
    let mut terminal = Terminal::new(4, 6);
    terminal.process(b"abcdefghij"); // soft-wraps at col 6: "abcdef" + "ghij"
    terminal.resize(4, 4);
    assert_eq!(terminal.text(), ["abcd", "efgh", "ij  ", "    "]);
    assert_eq!((terminal.cursor().row, terminal.cursor().col), (2, 2));
}

#[test]
fn reflow_rejoins_soft_wrapped_line_on_grow() {
    let mut terminal = Terminal::new(4, 4);
    terminal.process(b"abcdefghij"); // soft-wraps at col 4: "abcd"+"efgh"+"ij"
    terminal.resize(4, 8);
    assert_eq!(
        terminal.text(),
        ["abcdefgh", "ij      ", "        ", "        "]
    );
    assert_eq!((terminal.cursor().row, terminal.cursor().col), (1, 2));
}

#[test]
fn reflow_keeps_hard_line_breaks_separate() {
    let mut terminal = Terminal::new(2, 6);
    terminal.process(b"ab\r\ncd"); // two distinct hard lines, neither soft-wrapped
    terminal.resize(2, 3);
    assert_eq!(terminal.text(), ["ab ", "cd "]);
    assert_eq!((terminal.cursor().row, terminal.cursor().col), (1, 2));
}

#[test]
fn reflow_does_not_split_wide_char_across_wrap() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process("ab世".as_bytes()); // 世 is double-width, occupying cols 2-3
    terminal.resize(2, 3);
    // 世 cannot fit in the last column of a 3-wide row, so it moves to the next row whole.
    assert_eq!(terminal.text(), ["ab ", "世  "]);
    let tail = terminal.grid().cell(1, 1).unwrap();
    assert!(tail.flags.contains(CellFlags::WIDE_SPACER_TAIL));
}

#[test]
fn link_at_detects_url_under_cell() {
    let mut terminal = Terminal::new(2, 40);
    terminal.process(b"see https://example.com here");
    let link = terminal.link_at(0, 6).expect("cell is inside the url");
    assert_eq!(link.url, "https://example.com");
    assert!(terminal.link_at(0, 0).is_none()); // 's' of "see" is not a link
}

#[test]
fn link_at_detects_soft_wrapped_url() {
    let mut terminal = Terminal::new(3, 10);
    terminal.process(b"https://example.com/page"); // 24 chars, soft-wraps over 3 rows
    let link = terminal
        .link_at(1, 2)
        .expect("cell on the wrapped row is inside the url");
    assert_eq!(link.url, "https://example.com/page");
    assert!(link.spans.len() >= 2); // the link spans multiple visible rows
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
fn kitty_keyboard_protocol_enables_csi_u_key_encoding() {
    let mut terminal = Terminal::new(1, 1);
    assert_eq!(
        terminal.keyboard_encoding_mode(),
        terminal_core::KeyboardEncodingMode::Legacy
    );

    terminal.process(b"\x1b[>1u");
    assert_eq!(
        terminal.keyboard_encoding_mode(),
        terminal_core::KeyboardEncodingMode::CsiU
    );

    terminal.process(b"\x1b[<u");
    assert_eq!(
        terminal.keyboard_encoding_mode(),
        terminal_core::KeyboardEncodingMode::Legacy
    );
}

#[test]
fn modify_other_keys_enables_xterm_key_encoding() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[>4;2m");
    assert_eq!(
        terminal.keyboard_encoding_mode(),
        terminal_core::KeyboardEncodingMode::ModifyOtherKeys
    );

    terminal.process(b"\x1b[>4;0m");
    assert_eq!(
        terminal.keyboard_encoding_mode(),
        terminal_core::KeyboardEncodingMode::Legacy
    );
}

#[test]
fn autowrap_mode_can_be_disabled_and_reenabled() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"\x1b[?7labcd");
    assert_eq!(terminal.text(), ["abd", "   "]);

    terminal.process(b"\x1b[?7h\x1b[2J\x1b[Habcd");
    assert_eq!(terminal.text(), ["abc", "d  "]);
}

#[test]
fn autowrap_mode_reports_state_and_resets_on_ris() {
    let mut terminal = Terminal::new(1, 3);
    terminal.process(b"\x1b[?7$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?7;1$y");

    terminal.process(b"\x1b[?7l\x1b[?7$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?7;2$y");

    terminal.process(b"\x1bc\x1b[?7$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?7;1$y");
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
fn dec_private_1048_saves_and_restores_cursor_without_alt_screen() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process(b"ab\x1b[?1048h\x1b[2;4H\x1b[?1048lX");

    assert_eq!(terminal.text(), ["abX ", "    "]);
    assert_eq!(terminal.cursor().row, 0);
    assert_eq!(terminal.cursor().col, 3);
}

#[test]
fn dec_private_1048_does_not_switch_or_clear_screen() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process(b"main\x1b[?1048h\x1b[2;1Hzz\x1b[?1048l");

    assert_eq!(terminal.text(), ["main", "zz  "]);
}

#[test]
fn dec_private_1047_switches_alt_screen_without_restoring_cursor() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process(b"ab\x1b[?1047hxy\x1b[2;4H\x1b[?1047lZ");

    assert_eq!(terminal.text(), ["ab  ", "   Z"]);
    assert_eq!(terminal.cursor().row, 1);
    assert_eq!(terminal.cursor().col, 3);
}

#[test]
fn dec_private_1047_alt_screen_does_not_preserve_alt_content() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process(b"main\x1b[?1047halt\x1b[?1047l");

    assert_eq!(terminal.text(), ["main", "    "]);
}

#[test]
fn dec_private_47_switches_alt_screen_without_restoring_cursor() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process(b"ab\x1b[?47hxy\x1b[2;4H\x1b[?47lZ");

    assert_eq!(terminal.text(), ["ab  ", "   Z"]);
    assert_eq!(terminal.cursor().row, 1);
    assert_eq!(terminal.cursor().col, 3);
}

#[test]
fn dec_private_47_alt_screen_does_not_preserve_alt_content() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process(b"main\x1b[?47halt\x1b[?47l");

    assert_eq!(terminal.text(), ["main", "    "]);
}

#[test]
fn dec_private_47_reports_active_while_in_alt_screen() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process(b"\x1b[?47$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?47;2$y");

    terminal.process(b"\x1b[?47h");
    terminal.process(b"\x1b[?47$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?47;1$y");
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
fn resize_in_alt_screen_clamps_restored_main_cursor() {
    // Park the main-screen cursor in the bottom-right, enter the alt screen (which
    // saves it), then shrink the grid. On leaving the alt screen the restored cursor
    // must be clamped into the new bounds rather than pointing off-grid.
    let mut terminal = Terminal::new(4, 6);
    terminal.process(b"\x1b[4;5H");
    terminal.process(b"\x1b[?1049h");
    terminal.resize(2, 3);
    terminal.process(b"\x1b[?1049l");
    assert!(terminal.cursor().row < 2);
    assert!(terminal.cursor().col < 3);
}

#[test]
fn scroll_margins_home_cursor_when_origin_mode_is_off() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"[5;3HX");
    terminal.process(b"[2;4rY");

    assert_eq!(terminal.text(), ["Y  ", "   ", "   ", "   ", "  X"]);
}

#[test]
fn scroll_margins_home_cursor_to_scroll_top_when_origin_mode_is_on() {
    let mut terminal = Terminal::new(5, 3);
    terminal.process(b"[5;3HX");
    terminal.process(b"[?6h");
    terminal.process(b"[2;4rY");

    assert_eq!(terminal.text(), ["   ", "Y  ", "   ", "   ", "  X"]);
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
fn declrmm_mode_69_can_be_enabled_and_queried() {
    let mut terminal = Terminal::new(2, 8);
    terminal.process(b"\x1b[?69$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?69;2$y");
    terminal.process(b"\x1b[?69h");
    terminal.process(b"\x1b[?69$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?69;1$y");
}

#[test]
fn csi_s_saves_cursor_when_margin_mode_off() {
    let mut terminal = Terminal::new(3, 6);
    terminal.process(b"\x1b[2;3H"); // cursor at (1, 2)
    terminal.process(b"\x1b[s"); // save cursor (DECLRMM off → not DECSLRM)
    terminal.process(b"\x1b[1;1H"); // move away
    terminal.process(b"\x1b[u"); // restore
    assert_eq!(terminal.cursor().row, 1);
    assert_eq!(terminal.cursor().col, 2);
}

#[test]
fn decslrm_clamps_cursor_forward_and_back_to_margins() {
    let mut terminal = Terminal::new(3, 10);
    terminal.process(b"\x1b[?69h");
    terminal.process(b"\x1b[3;7s"); // left margin idx2, right margin idx6
    assert_eq!(terminal.cursor().col, 0); // DECSLRM homes the cursor
    terminal.process(b"\x1b[100C"); // CUF clamps to right margin
    assert_eq!(terminal.cursor().col, 6);
    terminal.process(b"\x1b[100D"); // CUB clamps to left margin
    assert_eq!(terminal.cursor().col, 2);
}

#[test]
fn carriage_return_moves_to_left_margin() {
    let mut terminal = Terminal::new(2, 10);
    terminal.process(b"\x1b[?69h\x1b[4;8s"); // left idx3, right idx7
    terminal.process(b"\x1b[1;6H"); // absolute column idx5
    terminal.process(b"\r");
    assert_eq!(terminal.cursor().col, 3);
}

#[test]
fn autowrap_respects_left_right_margins() {
    let mut terminal = Terminal::new(3, 10);
    terminal.process(b"\x1b[?69h\x1b[3;6s"); // left idx2, right idx5
    terminal.process(b"\x1b[1;3H"); // cursor to left margin (idx2)
    terminal.process(b"ABCDE");
    assert_eq!(terminal.grid().cell(0, 2).unwrap().character, 'A');
    assert_eq!(terminal.grid().cell(0, 5).unwrap().character, 'D'); // right margin
    assert_eq!(terminal.grid().cell(1, 2).unwrap().character, 'E'); // wrapped to left margin
}

#[test]
fn scroll_up_within_left_right_margins_preserves_outside_columns() {
    let mut terminal = Terminal::new(3, 6);
    terminal.process(b"\x1b[?69h\x1b[2;4s"); // left idx1, right idx3
    terminal.process(b"\x1b[1;1HX"); // (0,0) outside band
    terminal.process(b"\x1b[1;2HY"); // (0,1) inside band
    terminal.process(b"\x1b[2;2HZ"); // (1,1) inside band
    terminal.process(b"\x1b[S"); // scroll region up 1 within band
    assert_eq!(terminal.grid().cell(0, 0).unwrap().character, 'X'); // untouched
    assert_eq!(terminal.grid().cell(0, 1).unwrap().character, 'Z'); // shifted up
    assert_eq!(terminal.grid().cell(1, 1).unwrap().character, ' '); // vacated
}

#[test]
fn insert_line_shifts_only_within_left_right_margins() {
    let mut terminal = Terminal::new(3, 6);
    terminal.process(b"\x1b[?69h\x1b[2;4s"); // left idx1, right idx3
    terminal.process(b"\x1b[1;1HA"); // (0,0) outside band
    terminal.process(b"\x1b[1;2HB"); // (0,1) inside band
    terminal.process(b"\x1b[1;2H"); // cursor inside band
    terminal.process(b"\x1b[L"); // insert line
    assert_eq!(terminal.grid().cell(0, 0).unwrap().character, 'A'); // untouched
    assert_eq!(terminal.grid().cell(0, 1).unwrap().character, ' '); // cleared
    assert_eq!(terminal.grid().cell(1, 1).unwrap().character, 'B'); // pushed down
}

#[test]
fn insert_line_is_noop_outside_horizontal_margins() {
    let mut terminal = Terminal::new(3, 6);
    terminal.process(b"\x1b[?69h\x1b[2;4s");
    terminal.process(b"\x1b[1;2HB"); // (0,1) inside band
    terminal.process(b"\x1b[1;1H"); // cursor at (0,0), left of left margin
    terminal.process(b"\x1b[L"); // insert line → no-op
    assert_eq!(terminal.grid().cell(0, 1).unwrap().character, 'B');
}

#[test]
fn insert_chars_bounded_by_right_margin() {
    let mut terminal = Terminal::new(1, 8);
    terminal.process(b"\x1b[?69h\x1b[1;5s"); // left idx0, right idx4
    terminal.process(b"\x1b[1;6HZ"); // Z beyond the right margin (idx5)
    terminal.process(b"\x1b[1;1Habcde"); // a..e fill idx0..4
    terminal.process(b"\x1b[1;2H\x1b[@"); // insert one cell at idx1
    assert_eq!(terminal.grid().cell(0, 0).unwrap().character, 'a');
    assert_eq!(terminal.grid().cell(0, 1).unwrap().character, ' ');
    assert_eq!(terminal.grid().cell(0, 2).unwrap().character, 'b');
    assert_eq!(terminal.grid().cell(0, 4).unwrap().character, 'd'); // 'e' pushed out
    assert_eq!(terminal.grid().cell(0, 5).unwrap().character, 'Z'); // untouched
}

#[test]
fn delete_chars_bounded_by_right_margin() {
    let mut terminal = Terminal::new(1, 8);
    terminal.process(b"\x1b[?69h\x1b[1;5s"); // left idx0, right idx4
    terminal.process(b"\x1b[1;6HZ"); // Z beyond the right margin (idx5)
    terminal.process(b"\x1b[1;1Habcde"); // a..e fill idx0..4
    terminal.process(b"\x1b[1;1H\x1b[P"); // delete one cell at idx0
    assert_eq!(terminal.grid().cell(0, 0).unwrap().character, 'b');
    assert_eq!(terminal.grid().cell(0, 3).unwrap().character, 'e');
    assert_eq!(terminal.grid().cell(0, 4).unwrap().character, ' '); // filled at right margin
    assert_eq!(terminal.grid().cell(0, 5).unwrap().character, 'Z'); // untouched
}

#[test]
fn origin_mode_cup_column_relative_to_left_margin() {
    let mut terminal = Terminal::new(4, 10);
    terminal.process(b"\x1b[?69h\x1b[3;7s"); // left idx2, right idx6
    terminal.process(b"\x1b[?6h"); // origin mode
    terminal.process(b"\x1b[1;1H"); // home → (scroll_top, left margin)
    assert_eq!(terminal.cursor().row, 0);
    assert_eq!(terminal.cursor().col, 2);
    terminal.process(b"\x1b[1;3H"); // column 3 → left margin + 2
    assert_eq!(terminal.cursor().col, 4);
    terminal.process(b"\x1b[1;100H"); // clamps to right margin
    assert_eq!(terminal.cursor().col, 6);
}

#[test]
fn disabling_margin_mode_resets_margins_to_full_width() {
    let mut terminal = Terminal::new(2, 10);
    terminal.process(b"\x1b[?69h\x1b[3;7s");
    terminal.process(b"\x1b[?69l"); // disabling DECLRMM resets margins
    terminal.process(b"\x1b[100C");
    assert_eq!(terminal.cursor().col, 9);
}

#[test]
fn left_right_margins_reset_on_ris() {
    let mut terminal = Terminal::new(2, 10);
    terminal.process(b"\x1b[?69h\x1b[3;7s");
    terminal.process(b"\x1bc"); // RIS
    terminal.process(b"\x1b[100C");
    assert_eq!(terminal.cursor().col, 9);
    terminal.process(b"\x1b[?69$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?69;2$y");
}

#[test]
fn left_right_margins_reset_on_resize() {
    let mut terminal = Terminal::new(3, 10);
    terminal.process(b"\x1b[?69h\x1b[3;7s");
    terminal.resize(3, 8);
    terminal.process(b"\x1b[100C");
    assert_eq!(terminal.cursor().col, 7);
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
fn urxvt_mouse_mode_can_be_enabled_and_queried() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1015h");
    terminal.process(b"\x1b[?1015$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1015;1$y");
    assert!(terminal.urxvt_mouse());
}

#[test]
fn urxvt_mouse_mode_can_be_disabled() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1015h");
    terminal.process(b"\x1b[?1015l");
    assert!(!terminal.urxvt_mouse());
}

#[test]
fn urxvt_mouse_mode_disabled_reports_2() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[?1015$p");
    assert_eq!(terminal.take_responses(), b"\x1b[?1015;2$y");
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
    terminal.process(b"\x1b[?1015h");
    terminal.process(b"\x1b[?1004h");
    terminal.process(b"\x1bc");
    assert_eq!(terminal.mouse_mode(), MouseMode::None);
    assert!(!terminal.sgr_mouse());
    assert!(!terminal.urxvt_mouse());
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

// Unicode width and grapheme clusters.
// See docs/superpowers/plans/2026-06-08-unicode-width-graphemes.md for the plan.

#[test]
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
fn combining_mark_merges_with_base_character() {
    let mut terminal = Terminal::new(1, 4);
    // 'e' followed by combining acute accent U+0301 → should be é in one cell
    terminal.process("e\u{0301}".as_bytes());
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 0).unwrap().character, '\u{00e9}');
    assert_eq!(grid.cell(0, 1).unwrap().character, ' ');
}

#[test]
fn zero_width_characters_do_not_advance_cursor() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process("a\u{200b}b".as_bytes()); // a + ZWSP + b
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 0).unwrap().character, 'a');
    assert_eq!(grid.cell(0, 1).unwrap().character, 'b');
    assert_eq!(grid.cell(0, 2).unwrap().character, ' ');
}

#[test]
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

#[test]
fn combining_mark_with_no_previous_cell_is_dropped() {
    // A mark with nothing to attach to (column 0 of a fresh screen) is discarded,
    // like any other zero-width codepoint — no cell is invented for it.
    let mut terminal = Terminal::new(1, 4);
    terminal.process("\u{0301}b".as_bytes());
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 0).unwrap().character, 'b');
    assert!(grid.cell(0, 0).unwrap().flags.is_empty());
}

#[test]
fn combining_mark_after_wide_char_merges_into_wide_base() {
    // 中 occupies cols 0-1 (head + spacer tail). A mark must join the WIDE base cell,
    // not the spacer, and must not change the occupied width.
    let mut terminal = Terminal::new(1, 4);
    terminal.process("\u{4e2d}\u{0301}a".as_bytes());
    let grid = terminal.grid();
    let head = grid.cell(0, 0).unwrap();
    assert_eq!(head.character, '\u{4e2d}');
    assert!(head.flags.contains(CellFlags::WIDE));
    assert!(head.flags.contains(CellFlags::HAS_GRAPHEME));
    assert_eq!(
        grid.row(0).unwrap().cluster_continuation(0),
        Some(&['\u{0301}'][..])
    );
    assert!(
        grid.cell(0, 1)
            .unwrap()
            .flags
            .contains(CellFlags::WIDE_SPACER_TAIL)
    );
    assert_eq!(grid.cell(0, 2).unwrap().character, 'a');
}

#[test]
fn combining_mark_with_pending_wrap_joins_last_column() {
    // 'e' fills the last column and arms pending_wrap; the mark must merge into that
    // cell (the cursor has not actually wrapped yet), not force a wrap.
    let mut terminal = Terminal::new(2, 4);
    terminal.process("abce\u{0301}X".as_bytes());
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 3).unwrap().character, '\u{00e9}'); // NFC-composed é
    assert!(grid.cell(0, 3).unwrap().flags.is_empty()); // composed: no cluster left
    assert_eq!(grid.cell(1, 0).unwrap().character, 'X'); // wrap happened after, as usual
}

#[test]
fn wide_cluster_in_last_columns_keeps_pending_wrap() {
    // 中 lands on cols 2-3 (the right edge) and arms pending_wrap; a mark joins its
    // base, and the next printable still wraps to the next row.
    let mut terminal = Terminal::new(2, 4);
    terminal.process("ab\u{4e2d}\u{0301}z".as_bytes());
    let grid = terminal.grid();
    let head = grid.cell(0, 2).unwrap();
    assert_eq!(head.character, '\u{4e2d}');
    assert!(
        head.flags
            .contains(CellFlags::WIDE | CellFlags::HAS_GRAPHEME)
    );
    assert_eq!(grid.cell(1, 0).unwrap().character, 'z');
}

#[test]
fn skin_tone_modifier_merges_with_emoji_base() {
    // 👍 (width 2) + medium skin tone U+1F3FD: one WIDE cell holding the full cluster.
    let mut terminal = Terminal::new(1, 6);
    terminal.process("\u{1f44d}\u{1f3fd}a".as_bytes());
    let grid = terminal.grid();
    let head = grid.cell(0, 0).unwrap();
    assert_eq!(head.character, '\u{1f44d}');
    assert!(
        head.flags
            .contains(CellFlags::WIDE | CellFlags::HAS_GRAPHEME)
    );
    assert_eq!(
        grid.row(0).unwrap().cluster_continuation(0),
        Some(&['\u{1f3fd}'][..])
    );
    assert_eq!(grid.cell(0, 2).unwrap().character, 'a');
}

#[test]
fn vs16_joins_cluster_without_widening() {
    // ☂ (width 1) + VS16: the variation selector joins the cell's cluster but does NOT
    // widen it to 2 columns — wcwidth-legacy behavior; apps using wcwidth keep their
    // cursor math. (Widening on VS16 is mode-2027 territory.)
    let mut terminal = Terminal::new(1, 4);
    terminal.process("\u{2602}\u{fe0f}x".as_bytes());
    let grid = terminal.grid();
    let cell = grid.cell(0, 0).unwrap();
    assert_eq!(cell.character, '\u{2602}');
    assert!(cell.flags.contains(CellFlags::HAS_GRAPHEME));
    assert!(!cell.flags.contains(CellFlags::WIDE));
    assert_eq!(
        grid.row(0).unwrap().cluster_continuation(0),
        Some(&['\u{fe0f}'][..])
    );
    assert_eq!(grid.cell(0, 1).unwrap().character, 'x');
}

#[test]
fn regional_indicator_pair_stays_as_two_narrow_cells() {
    // Documented limitation: regional-indicator pairs (flags) are NOT clustered; each RI
    // keeps its own width-1 cell, per wcwidth-legacy semantics. Selection still copies
    // both codepoints because both cells survive.
    let mut terminal = Terminal::new(1, 4);
    terminal.process("\u{1f1ea}\u{1f1f8}".as_bytes()); // 🇪🇸
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 0).unwrap().character, '\u{1f1ea}');
    assert_eq!(grid.cell(0, 1).unwrap().character, '\u{1f1f8}');
    assert!(grid.cell(0, 0).unwrap().flags.is_empty());
    assert!(grid.cell(0, 1).unwrap().flags.is_empty());
}

#[test]
fn zwj_join_interrupted_by_escape_or_control_is_cancelled() {
    // A CSI between the ZWJ and the next emoji cancels the pending join: 👩 starts its
    // own cell instead of merging into 👨's cluster. (The ZWJ itself still joins 👨's
    // cluster — it is zero-width and faithful to the byte stream — so only the *next*
    // codepoint is affected by the cancellation.)
    let mut terminal = Terminal::new(1, 8);
    terminal.process("\u{1f468}\u{200d}\x1b[0m\u{1f469}".as_bytes());
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 0).unwrap().character, '\u{1f468}');
    assert_eq!(
        grid.row(0).unwrap().cluster_continuation(0),
        Some(&['\u{200d}'][..]),
        "the dangling ZWJ stays in the first cluster; 👩 must not join it"
    );
    assert_eq!(grid.cell(0, 2).unwrap().character, '\u{1f469}');
    assert!(grid.cell(0, 2).unwrap().flags.contains(CellFlags::WIDE));

    // Same with a C0 control (LF) in between: 👩 lands on the next row, un-joined.
    let mut terminal = Terminal::new(2, 8);
    terminal.process("\u{1f468}\u{200d}\n\r\u{1f469}".as_bytes());
    let grid = terminal.grid();
    assert_eq!(
        grid.row(0).unwrap().cluster_continuation(0),
        Some(&['\u{200d}'][..])
    );
    assert_eq!(grid.cell(1, 0).unwrap().character, '\u{1f469}');
}

#[test]
fn overwriting_cluster_cell_clears_the_cluster() {
    // x + U+0301 has no NFC composition, so it stays a stored cluster; overwriting the
    // cell must drop the sidecar entry along with the flag.
    let mut terminal = Terminal::new(1, 4);
    terminal.process("x\u{0301}".as_bytes());
    assert!(
        terminal
            .grid()
            .cell(0, 0)
            .unwrap()
            .flags
            .contains(CellFlags::HAS_GRAPHEME)
    );
    terminal.process(b"\ry");
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 0).unwrap().character, 'y');
    assert!(
        !grid
            .cell(0, 0)
            .unwrap()
            .flags
            .contains(CellFlags::HAS_GRAPHEME)
    );
    assert!(grid.row(0).unwrap().graphemes.is_empty());
}

#[test]
fn erase_line_clears_cluster_sidecar() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process("x\u{0301}".as_bytes());
    terminal.process(b"\x1b[2K");
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 0).unwrap().character, ' ');
    assert!(grid.row(0).unwrap().graphemes.is_empty());
}

#[test]
fn selection_text_returns_full_cluster() {
    use terminal_core::{Selection, SelectionPoint};
    // The family ZWJ sequence must round-trip through copy: all 7 codepoints.
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}";
    let mut terminal = Terminal::new(1, 8);
    terminal.process(family.as_bytes());
    let selection = Selection {
        anchor: SelectionPoint::new(0, 0),
        head: SelectionPoint::new(0, 7),
    };
    assert_eq!(terminal.selection_text(&selection), family);
}

#[test]
fn reflow_preserves_clusters() {
    // Shrinking the width re-distributes cells across rows; a cluster's sidecar entry
    // must travel with its cell to the new row.
    use terminal_core::{Selection, SelectionPoint};
    let mut terminal = Terminal::new(2, 4);
    terminal.process("abx\u{0301}".as_bytes());
    terminal.resize(2, 2);
    // "abx́" rewraps as "ab" / "x́". The cluster now lives at row 1 (absolute row may
    // include scrollback; selection over everything captures it either way).
    let selection = Selection {
        anchor: SelectionPoint::new(0, 0),
        head: SelectionPoint::new(terminal.scrollback().total_rows() + 1, 1),
    };
    assert!(terminal.selection_text(&selection).contains("x\u{0301}"));
}

#[test]
fn ascii_run_overwriting_wide_head_clears_orphan_tail() {
    // '中' occupies cols 0-1 (head at 0, tail at 1). Writing a single ASCII char over the
    // head must clear the now-orphaned tail so no WIDE_SPACER_TAIL is left behind.
    let mut terminal = Terminal::new(1, 4);
    terminal.process("\u{4e2d}".as_bytes());
    terminal.process(b"\x1b[1;1HX"); // home, overwrite the head
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 0).unwrap().character, 'X');
    assert!(grid.cell(0, 0).unwrap().flags.is_empty());
    assert_eq!(grid.cell(0, 1).unwrap().character, ' ');
    assert!(
        grid.cell(0, 1).unwrap().flags.is_empty(),
        "orphaned wide tail must be cleared"
    );
}

#[test]
fn ascii_run_overwriting_wide_tail_clears_orphan_head() {
    // Writing over the tail (col 1) must clear the orphaned head one cell to the left.
    let mut terminal = Terminal::new(1, 4);
    terminal.process("\u{4e2d}".as_bytes());
    terminal.process(b"\x1b[1;2HX"); // move to col 1 (the tail), overwrite it
    let grid = terminal.grid();
    assert_eq!(grid.cell(0, 1).unwrap().character, 'X');
    assert!(grid.cell(0, 1).unwrap().flags.is_empty());
    assert_eq!(grid.cell(0, 0).unwrap().character, ' ');
    assert!(
        grid.cell(0, 0).unwrap().flags.is_empty(),
        "orphaned wide head must be cleared"
    );
}

#[test]
fn ascii_run_autowraps_across_rows() {
    // A run longer than the row width wraps within the bulk path exactly like per-char output.
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"ABCDEF");
    let grid = terminal.grid();
    let row0: String = (0..3).map(|c| grid.cell(0, c).unwrap().character).collect();
    let row1: String = (0..3).map(|c| grid.cell(1, c).unwrap().character).collect();
    assert_eq!(row0, "ABC");
    assert_eq!(row1, "DEF");
}

#[test]
fn ascii_run_longer_than_screen_scrolls() {
    // Run spanning more rows than exist scrolls the top line away, matching per-char behavior.
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"ABCDEFGHI"); // 3 rows worth into a 2-row screen
    let grid = terminal.grid();
    let row0: String = (0..3).map(|c| grid.cell(0, c).unwrap().character).collect();
    let row1: String = (0..3).map(|c| grid.cell(1, c).unwrap().character).collect();
    assert_eq!(row0, "DEF");
    assert_eq!(row1, "GHI");
}

// --- OSC sequences (Phase 1) ---

use terminal_core::TerminalEvent;

#[test]
fn osc_window_title_sets_title_and_emits_event() {
    let mut terminal = Terminal::new(1, 4);
    // OSC 2 ; <title> BEL
    terminal.process(b"\x1b]2;hello\x07");
    assert_eq!(terminal.title(), Some("hello"));
    assert_eq!(
        terminal.take_events(),
        vec![TerminalEvent::SetTitle("hello".to_string())]
    );
    // events are drained
    assert!(terminal.take_events().is_empty());
}

#[test]
fn osc_title_with_semicolons_is_rejoined() {
    let mut terminal = Terminal::new(1, 4);
    // OSC 0 sets icon + title; title contains a semicolon, ST-terminated.
    terminal.process(b"\x1b]0;a;b\x1b\\");
    assert_eq!(terminal.title(), Some("a;b"));
}

#[test]
fn osc7_working_directory_is_percent_decoded() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"\x1b]7;file://host/home/user/my%20dir\x07");
    assert_eq!(terminal.working_directory(), Some("/home/user/my dir"));
    assert_eq!(
        terminal.take_events(),
        vec![TerminalEvent::SetWorkingDirectory(
            "/home/user/my dir".to_string()
        )]
    );
}

#[test]
fn osc52_write_decodes_base64_to_clipboard_event() {
    let mut terminal = Terminal::new(1, 4);
    // base64("hello") = aGVsbG8=
    terminal.process(b"\x1b]52;c;aGVsbG8=\x07");
    assert_eq!(
        terminal.take_events(),
        vec![TerminalEvent::ClipboardWrite {
            primary: false,
            text: "hello".to_string()
        }]
    );
}

#[test]
fn osc52_primary_selection_sets_primary_flag() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"\x1b]52;p;aGVsbG8=\x07");
    assert_eq!(
        terminal.take_events(),
        vec![TerminalEvent::ClipboardWrite {
            primary: true,
            text: "hello".to_string()
        }]
    );
}

#[test]
fn osc52_tolerates_whitespace_in_base64() {
    let mut terminal = Terminal::new(1, 4);
    // tmux-style wrapped payload with an embedded newline and spaces.
    terminal.process(b"\x1b]52;c;aGVs\n bG8=\x07");
    assert_eq!(
        terminal.take_events(),
        vec![TerminalEvent::ClipboardWrite {
            primary: false,
            text: "hello".to_string()
        }]
    );
}

#[test]
fn osc52_read_request_is_ignored() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"\x1b]52;c;?\x07");
    assert!(terminal.take_events().is_empty());
}

#[test]
fn unknown_osc_is_ignored() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process(b"\x1b]9;some notification\x07");
    assert!(terminal.take_events().is_empty());
    assert_eq!(terminal.title(), None);
}

#[test]
fn osc_split_across_process_calls_is_reassembled() {
    let mut terminal = Terminal::new(1, 20);
    // OSC 2 title split mid-sequence across two reads (BEL terminator).
    terminal.process(b"\x1b]2;hel");
    assert_eq!(
        terminal.title(),
        None,
        "incomplete sequence must not dispatch yet"
    );
    terminal.process(b"lo\x07");
    assert_eq!(terminal.title(), Some("hello"));
    // The continuation bytes must NOT have leaked onto the screen as literal text.
    assert_eq!(terminal.text(), ["                    "]);
}

#[test]
fn csi_split_across_process_calls_is_reassembled() {
    let mut terminal = Terminal::new(2, 8);
    terminal.process(b"X\x1b[2");
    terminal.process(b";3H");
    terminal.process(b"Y");
    // CSI 2;3H moves the cursor to row 2, col 3 (1-based); Y lands there.
    assert_eq!(terminal.text(), ["X       ", "  Y     "]);
}

#[test]
fn dcs_payload_is_consumed_until_st_bel_and_not_printed() {
    let mut terminal = Terminal::new(1, 12);
    terminal.process(b"A\x1bPignored\x1b\\B");
    terminal.process(b"C\x1bPignored\x07D");

    assert_eq!(terminal.text(), ["ABCD        "]);
}

#[test]
fn all_string_control_payloads_are_consumed_until_bel_or_st() {
    for introducer in [b'P', b'X', b'^', b'_'] {
        let mut terminal = Terminal::new(1, 12);
        terminal.process(&[b'A', 0x1b, introducer]);
        terminal.process(b"ignored\x07B");
        terminal.process(&[0x1b, introducer]);
        terminal.process(b"ignored\x1b\\C");

        assert_eq!(terminal.text(), ["ABC         "]);
    }
}

#[test]
fn string_controls_split_across_process_calls_are_reassembled() {
    for introducer in [b'P', b'X', b'^', b'_'] {
        let mut terminal = Terminal::new(1, 12);
        terminal.process(&[0x1b, introducer, b'i', b'g']);
        assert_eq!(
            terminal.text(),
            ["            "],
            "unterminated string control must not print its partial payload"
        );

        terminal.process(b"nored\x1b\\A");
        assert_eq!(
            terminal.text(),
            ["A           "],
            "string control {:?} must consume payload through ST",
            introducer as char
        );
    }
}
#[test]
fn oversized_unterminated_string_control_discards_until_terminator_without_leaking() {
    let mut terminal = Terminal::new(1, 12);
    let mut first = b"\x1b]2;".to_vec();
    first.extend(std::iter::repeat_n(b'a', (1 << 20) + 1));

    terminal.process(&first);
    terminal.process(b"LEAK\x07Z");

    assert_eq!(terminal.title(), None);
    assert_eq!(terminal.text(), ["Z           "]);
}

#[test]
fn ris_clears_title_and_working_directory() {
    let mut terminal = Terminal::new(1, 8);
    terminal.process(b"\x1b]2;hi\x07\x1b]7;file:///tmp\x07");
    assert_eq!(terminal.title(), Some("hi"));
    assert_eq!(terminal.working_directory(), Some("/tmp"));
    let _ = terminal.take_events();
    terminal.process(b"\x1bc"); // RIS
    assert_eq!(terminal.title(), None);
    assert_eq!(terminal.working_directory(), None);
}

#[test]
fn alternate_screen_scroll_does_not_add_scrollback() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"main");
    assert_eq!(terminal.scrollback().total_rows(), 0);

    terminal.process(b"\x1b[?1049h");
    terminal.process(b"111\n222\n333");

    assert_eq!(terminal.scrollback().total_rows(), 0);
    assert_eq!(terminal.text(), ["222", "333"]);
}

#[test]
fn insert_chars_on_wide_tail_does_not_leave_orphan_pair() {
    let mut terminal = Terminal::new(1, 6);
    terminal.process("A界B".as_bytes());
    terminal.process(b"\x1b[1;3H\x1b[1@");

    let grid = terminal.grid();
    for col in 0..grid.cols() {
        let flags = grid.cell(0, col).unwrap().flags;
        assert!(!flags.contains(CellFlags::WIDE));
        assert!(!flags.contains(CellFlags::WIDE_SPACER_TAIL));
    }
}

#[test]
fn insert_chars_does_not_leave_wide_head_when_tail_is_truncated() {
    let mut terminal = Terminal::new(1, 4);
    terminal.process("AB界".as_bytes());
    terminal.process(b"\x1b[1;1H\x1b[1@");

    let grid = terminal.grid();
    for col in 0..grid.cols() {
        let flags = grid.cell(0, col).unwrap().flags;
        assert!(!flags.contains(CellFlags::WIDE));
        assert!(!flags.contains(CellFlags::WIDE_SPACER_TAIL));
    }
}

#[test]
fn delete_chars_on_wide_tail_removes_whole_pair() {
    let mut terminal = Terminal::new(1, 6);
    terminal.process("A界BC".as_bytes());
    terminal.process(b"\x1b[1;3H\x1b[1P");

    let grid = terminal.grid();
    assert_eq!(terminal.text(), ["ABC   "]);
    for col in 0..grid.cols() {
        let flags = grid.cell(0, col).unwrap().flags;
        assert!(!flags.contains(CellFlags::WIDE));
        assert!(!flags.contains(CellFlags::WIDE_SPACER_TAIL));
    }
}

#[test]
fn erase_chars_on_wide_tail_removes_whole_pair() {
    let mut terminal = Terminal::new(1, 6);
    terminal.process("A界BC".as_bytes());
    terminal.process(b"\x1b[1;3H\x1b[1X");

    let grid = terminal.grid();
    assert_eq!(terminal.text(), ["A  BC "]);
    for col in 0..2 {
        let flags = grid.cell(0, col).unwrap().flags;
        assert!(!flags.contains(CellFlags::WIDE));
        assert!(!flags.contains(CellFlags::WIDE_SPACER_TAIL));
    }
}

#[test]
fn osc8_hyperlink_applies_id_to_printed_cells_and_closes() {
    let mut terminal = Terminal::new(1, 10);
    // Open a hyperlink, print "ab", close it, print "c".
    terminal.process(b"\x1b]8;;https://example.com\x1b\\ab\x1b]8;;\x1b\\c");

    let grid = terminal.grid();
    let id_a = terminal
        .style(grid.cell(0, 0).unwrap().style_id)
        .hyperlink_id;
    let id_b = terminal
        .style(grid.cell(0, 1).unwrap().style_id)
        .hyperlink_id;
    let id_c = terminal
        .style(grid.cell(0, 2).unwrap().style_id)
        .hyperlink_id;

    assert_ne!(id_a, 0);
    assert_eq!(id_a, id_b);
    assert_eq!(id_c, 0, "cells after the close should carry no link");
    assert_eq!(terminal.hyperlink_uri(id_a), Some("https://example.com"));
}

#[test]
fn osc8_hyperlink_survives_sgr_reset() {
    let mut terminal = Terminal::new(1, 10);
    // Link stays open across an SGR reset (SGR 0 only clears text attributes).
    terminal.process(b"\x1b]8;;https://example.com\x1b\\a\x1b[0mb");

    let grid = terminal.grid();
    let id_a = terminal
        .style(grid.cell(0, 0).unwrap().style_id)
        .hyperlink_id;
    let id_b = terminal
        .style(grid.cell(0, 1).unwrap().style_id)
        .hyperlink_id;
    assert_ne!(id_a, 0);
    assert_eq!(id_a, id_b);
}

#[test]
fn osc8_hyperlink_uri_may_contain_semicolons() {
    let mut terminal = Terminal::new(1, 10);
    terminal.process(b"\x1b]8;;https://example.com/a;b;c\x1b\\x");
    let id = terminal
        .style(terminal.grid().cell(0, 0).unwrap().style_id)
        .hyperlink_id;
    assert_eq!(
        terminal.hyperlink_uri(id),
        Some("https://example.com/a;b;c")
    );
}

#[test]
fn hyperlink_at_gathers_same_id_spans() {
    let mut terminal = Terminal::new(1, 10);
    terminal.process(b"\x1b]8;id=1;https://example.com\x1b\\hi\x1b]8;;\x1b\\");
    let link = terminal.hyperlink_at(0, 0).expect("cell 0 is a hyperlink");
    assert_eq!(link.url, "https://example.com");
    // "hi" occupies columns 0..=1 on the single visible row.
    assert_eq!(link.spans.len(), 1);
    assert_eq!(link.spans[0].row, 0);
    assert_eq!(link.spans[0].start_col, 0);
    assert_eq!(link.spans[0].end_col, 1);

    assert!(
        terminal.hyperlink_at(0, 5).is_none(),
        "blank cell has no link"
    );
}
