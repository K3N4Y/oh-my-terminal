use terminal_app::geometry::terminal_size;
use terminal_app::input::*;
use terminal_core::KeyboardEncodingMode;
use terminal_font::FontMetrics;
use terminal_pty::PtySize;
use winit::dpi::PhysicalSize;
use winit::keyboard::{ModifiersState, NamedKey};

#[test]
fn encodes_printable_text() {
    assert_eq!(encode_text("a"), b"a");
}

#[test]
fn encodes_printable_text_multi() {
    assert_eq!(encode_text("hello"), b"hello");
}

#[test]
fn encodes_enter() {
    assert_eq!(
        encode_named(NamedKey::Enter, ModifiersState::empty(), false),
        Some(b"\r".to_vec())
    );
}

#[test]
fn encodes_backspace() {
    assert_eq!(
        encode_named(NamedKey::Backspace, ModifiersState::empty(), false),
        Some(b"\x7f".to_vec())
    );
}

#[test]
fn encodes_tab() {
    assert_eq!(
        encode_named(NamedKey::Tab, ModifiersState::empty(), false),
        Some(b"\t".to_vec())
    );
}

#[test]
fn encodes_space() {
    assert_eq!(
        encode_named(NamedKey::Space, ModifiersState::empty(), false),
        Some(b" ".to_vec())
    );
}

#[test]
fn encodes_escape() {
    assert_eq!(
        encode_named(NamedKey::Escape, ModifiersState::empty(), false),
        Some(b"\x1b".to_vec())
    );
}

#[test]
fn encodes_arrow_up() {
    assert_eq!(
        encode_named(NamedKey::ArrowUp, ModifiersState::empty(), false),
        Some(b"\x1b[A".to_vec())
    );
}

#[test]
fn encodes_arrow_down() {
    assert_eq!(
        encode_named(NamedKey::ArrowDown, ModifiersState::empty(), false),
        Some(b"\x1b[B".to_vec())
    );
}

#[test]
fn encodes_arrow_right() {
    assert_eq!(
        encode_named(NamedKey::ArrowRight, ModifiersState::empty(), false),
        Some(b"\x1b[C".to_vec())
    );
}

#[test]
fn encodes_arrow_left() {
    assert_eq!(
        encode_named(NamedKey::ArrowLeft, ModifiersState::empty(), false),
        Some(b"\x1b[D".to_vec())
    );
}

#[test]
fn encodes_arrows_in_application_cursor_mode() {
    assert_eq!(
        encode_named(NamedKey::ArrowUp, ModifiersState::empty(), true),
        Some(b"\x1bOA".to_vec())
    );
    assert_eq!(
        encode_named(NamedKey::ArrowDown, ModifiersState::empty(), true),
        Some(b"\x1bOB".to_vec())
    );
    assert_eq!(
        encode_named(NamedKey::ArrowRight, ModifiersState::empty(), true),
        Some(b"\x1bOC".to_vec())
    );
    assert_eq!(
        encode_named(NamedKey::ArrowLeft, ModifiersState::empty(), true),
        Some(b"\x1bOD".to_vec())
    );
    assert_eq!(
        encode_named(NamedKey::Home, ModifiersState::empty(), true),
        Some(b"\x1bOH".to_vec())
    );
    assert_eq!(
        encode_named(NamedKey::End, ModifiersState::empty(), true),
        Some(b"\x1bOF".to_vec())
    );
}

#[test]
fn application_cursor_mode_does_not_affect_modified_arrows() {
    // Modifiers always force the CSI `1 ; <mod> <letter>` form, regardless of mode.
    assert_eq!(
        encode_named(NamedKey::ArrowLeft, ModifiersState::CONTROL, true),
        Some(b"\x1b[1;5D".to_vec())
    );
}

#[test]
fn encodes_home() {
    assert_eq!(
        encode_named(NamedKey::Home, ModifiersState::empty(), false),
        Some(b"\x1b[H".to_vec())
    );
}

#[test]
fn encodes_end() {
    assert_eq!(
        encode_named(NamedKey::End, ModifiersState::empty(), false),
        Some(b"\x1b[F".to_vec())
    );
}

#[test]
fn encodes_page_up() {
    assert_eq!(
        encode_named(NamedKey::PageUp, ModifiersState::empty(), false),
        Some(b"\x1b[5~".to_vec())
    );
}

#[test]
fn encodes_page_down() {
    assert_eq!(
        encode_named(NamedKey::PageDown, ModifiersState::empty(), false),
        Some(b"\x1b[6~".to_vec())
    );
}

#[test]
fn encodes_delete() {
    assert_eq!(
        encode_named(NamedKey::Delete, ModifiersState::empty(), false),
        Some(b"\x1b[3~".to_vec())
    );
}

#[test]
fn encodes_insert() {
    assert_eq!(
        encode_named(NamedKey::Insert, ModifiersState::empty(), false),
        Some(b"\x1b[2~".to_vec())
    );
}

#[test]
fn encodes_ctrl_a() {
    assert_eq!(
        encode_text_with_modifiers("a", ModifiersState::CONTROL),
        b"\x01"
    );
}

#[test]
fn encodes_ctrl_c() {
    assert_eq!(
        encode_text_with_modifiers("c", ModifiersState::CONTROL),
        b"\x03"
    );
}

#[test]
fn encodes_ctrl_z() {
    assert_eq!(
        encode_text_with_modifiers("z", ModifiersState::CONTROL),
        b"\x1a"
    );
}

#[test]
fn encodes_ctrl_uppercase() {
    assert_eq!(
        encode_text_with_modifiers("A", ModifiersState::CONTROL),
        b"\x01"
    );
}

#[test]
fn encodes_alt_printable() {
    assert_eq!(
        encode_text_with_modifiers("x", ModifiersState::ALT),
        b"\x1bx"
    );
}

#[test]
fn encodes_nothing_for_unsupported_key() {
    assert_eq!(
        encode_named(NamedKey::F13, ModifiersState::empty(), false),
        None
    );
}

#[test]
fn default_modified_enter_uses_legacy_encoding_instead_of_unnegotiated_csi_u() {
    assert_eq!(
        encode_named(NamedKey::Enter, ModifiersState::SHIFT, false),
        Some(b"\r".to_vec())
    );
}

#[test]
fn default_modified_backspace_uses_legacy_encoding_instead_of_unnegotiated_csi_u() {
    assert_eq!(
        encode_named(NamedKey::Backspace, ModifiersState::CONTROL, false),
        Some(b"\x08".to_vec())
    );
}

#[test]
fn default_alt_enter_uses_escape_prefixed_legacy_encoding() {
    assert_eq!(
        encode_named(NamedKey::Enter, ModifiersState::ALT, false),
        Some(b"\x1b\r".to_vec())
    );
}

#[test]
fn negotiated_csi_u_mode_encodes_modified_enter_and_backspace() {
    assert_eq!(
        encode_named_with_mode(
            NamedKey::Enter,
            ModifiersState::SHIFT,
            false,
            KeyboardEncodingMode::CsiU,
        ),
        Some(b"\x1b[13;2u".to_vec())
    );
    assert_eq!(
        encode_named_with_mode(
            NamedKey::Backspace,
            ModifiersState::CONTROL,
            false,
            KeyboardEncodingMode::CsiU,
        ),
        Some(b"\x1b[127;5u".to_vec())
    );
}

#[test]
fn modify_other_keys_mode_encodes_modified_enter_with_xterm_sequence() {
    assert_eq!(
        encode_named_with_mode(
            NamedKey::Enter,
            ModifiersState::SHIFT,
            false,
            KeyboardEncodingMode::ModifyOtherKeys,
        ),
        Some(b"\x1b[27;2;13~".to_vec())
    );
}

#[test]
fn default_shift_tab_uses_legacy_backtab_sequence() {
    assert_eq!(
        encode_named(NamedKey::Tab, ModifiersState::SHIFT, false),
        Some(b"\x1b[Z".to_vec())
    );
}

#[test]
fn encodes_ctrl_left_arrow() {
    assert_eq!(
        encode_named(NamedKey::ArrowLeft, ModifiersState::CONTROL, false),
        Some(b"\x1b[1;5D".to_vec())
    );
}

#[test]
fn encodes_alt_delete() {
    assert_eq!(
        encode_named(NamedKey::Delete, ModifiersState::ALT, false),
        Some(b"\x1b[3;3~".to_vec())
    );
}

#[test]
fn encodes_ctrl_space() {
    assert_eq!(
        encode_named(NamedKey::Space, ModifiersState::CONTROL, false),
        Some(b"\x00".to_vec())
    );
}

#[test]
fn computes_terminal_dimensions() {
    assert_eq!(
        terminal_size(
            PhysicalSize::new(803, 609),
            FontMetrics {
                cell_width: 8.0,
                cell_height: 16.0,
                baseline: 12.0,
            }
        ),
        PtySize {
            rows: 38,
            cols: 100,
        }
    );
}

#[test]
fn clamps_minimum_dimensions() {
    assert_eq!(
        terminal_size(
            PhysicalSize::new(1, 1),
            FontMetrics {
                cell_width: 8.0,
                cell_height: 16.0,
                baseline: 12.0,
            }
        ),
        PtySize { rows: 1, cols: 1 }
    );
}

#[test]
fn encodes_sgr_mouse_press_left_button() {
    let result = encode_sgr_mouse(0, 10, 5, false);
    assert_eq!(result, b"\x1b[<0;11;6M");
}

#[test]
fn encodes_sgr_mouse_release() {
    let result = encode_sgr_mouse(3, 10, 5, true);
    assert_eq!(result, b"\x1b[<3;11;6m");
}

#[test]
fn encodes_sgr_mouse_one_based_coordinates() {
    let result = encode_sgr_mouse(0, 0, 0, false);
    assert_eq!(result, b"\x1b[<0;1;1M");
}

#[test]
fn encodes_sgr_mouse_right_button() {
    let result = encode_sgr_mouse(2, 20, 15, false);
    assert_eq!(result, b"\x1b[<2;21;16M");
}

#[test]
fn encodes_sgr_mouse_wheel_up() {
    let result = encode_sgr_mouse(64, 10, 5, false);
    assert_eq!(result, b"\x1b[<64;11;6M");
}

#[test]
fn encodes_sgr_mouse_wheel_down() {
    let result = encode_sgr_mouse(65, 10, 5, true);
    assert_eq!(result, b"\x1b[<65;11;6m");
}

#[test]
fn encodes_x10_mouse_left_press() {
    let result = encode_x10_mouse(0, 10, 5);
    assert_eq!(result, b"\x1b[M +&");
}

#[test]
fn encodes_x10_mouse_release_code() {
    let result = encode_x10_mouse(3, 0, 0);
    assert_eq!(result, b"\x1b[M#!!");
}

#[test]
fn encodes_x10_mouse_clamps_button_and_coordinates_to_protocol_byte_limit() {
    let result = encode_x10_mouse(250, 500, 500);
    assert_eq!(result, vec![0x1b, b'[', b'M', 223, 255, 255]);
}

#[test]
fn encodes_x10_mouse_reports_cells_up_to_222() {
    let result = encode_x10_mouse(0, 222, 222);
    assert_eq!(result, vec![0x1b, b'[', b'M', 32, 255, 255]);
}

#[test]
fn encodes_urxvt_mouse_left_press() {
    // button 0 + 32 = 32, coords 1-based, terminator always 'M'.
    let result = encode_urxvt_mouse(0, 10, 5);
    assert_eq!(result, b"\x1b[32;11;6M");
}

#[test]
fn encodes_urxvt_mouse_release_button_code() {
    // button 3 (release sentinel) + 32 = 35.
    let result = encode_urxvt_mouse(3, 0, 0);
    assert_eq!(result, b"\x1b[35;1;1M");
}

#[test]
fn encodes_urxvt_mouse_reports_coordinates_beyond_x10_limit() {
    // Decimal text means large coordinates are not truncated as in X10.
    let result = encode_urxvt_mouse(0, 500, 400);
    assert_eq!(result, b"\x1b[32;501;401M");
}

#[test]
fn chooses_sgr_mouse_encoding_when_enabled() {
    let result = encode_mouse_report(true, false, 0, 10, 5, false);
    assert_eq!(result, b"\x1b[<0;11;6M");
}

#[test]
fn sgr_takes_precedence_over_urxvt_when_both_enabled() {
    let result = encode_mouse_report(true, true, 0, 10, 5, false);
    assert_eq!(result, b"\x1b[<0;11;6M");
}

#[test]
fn chooses_urxvt_mouse_encoding_when_enabled() {
    let result = encode_mouse_report(false, true, 0, 10, 5, false);
    assert_eq!(result, b"\x1b[32;11;6M");
}

#[test]
fn urxvt_mouse_release_uses_release_button_code() {
    let result = encode_mouse_report(false, true, 0, 0, 0, true);
    assert_eq!(result, b"\x1b[35;1;1M");
}

#[test]
fn chooses_x10_mouse_encoding_when_sgr_disabled() {
    let result = encode_mouse_report(false, false, 0, 10, 5, false);
    assert_eq!(result, b"\x1b[M +&");
}

#[test]
fn x10_mouse_release_uses_release_button_code() {
    let result = encode_mouse_report(false, false, 0, 0, 0, true);
    assert_eq!(result, b"\x1b[M#!!");
}

#[test]
fn normal_mouse_reports_releases() {
    assert!(should_report_mouse_input(terminal_core::MouseMode::Normal));
}

#[test]
fn button_event_motion_requires_pressed_button() {
    assert_eq!(
        motion_report_button(terminal_core::MouseMode::ButtonEvent, None),
        None
    );
    assert_eq!(
        motion_report_button(terminal_core::MouseMode::ButtonEvent, Some(2)),
        Some(2)
    );
}

#[test]
fn any_event_motion_uses_pressed_button_or_no_button_code() {
    assert_eq!(
        motion_report_button(terminal_core::MouseMode::AnyEvent, None),
        Some(3)
    );
    assert_eq!(
        motion_report_button(terminal_core::MouseMode::AnyEvent, Some(1)),
        Some(1)
    );
}

#[test]
fn mouse_cell_position_clamps_to_grid_bounds() {
    assert_eq!(
        mouse_cell_position(999.0, 999.0, 8.0, 16.0, 80, 24),
        Some((79, 23))
    );
}

#[test]
fn mouse_cell_position_clamps_negative_to_origin() {
    assert_eq!(
        mouse_cell_position(-5.0, -7.0, 8.0, 16.0, 80, 24),
        Some((0, 0))
    );
}

#[test]
fn mouse_button_no_mods_left() {
    assert_eq!(mouse_button_with_mods(0, ModifiersState::empty(), false), 0);
}

#[test]
fn mouse_button_no_mods_middle() {
    assert_eq!(mouse_button_with_mods(1, ModifiersState::empty(), false), 1);
}

#[test]
fn mouse_button_no_mods_right() {
    assert_eq!(mouse_button_with_mods(2, ModifiersState::empty(), false), 2);
}

#[test]
fn mouse_button_with_shift() {
    assert_eq!(mouse_button_with_mods(0, ModifiersState::SHIFT, false), 4);
}

#[test]
fn mouse_button_with_alt() {
    assert_eq!(mouse_button_with_mods(0, ModifiersState::ALT, false), 8);
}

#[test]
fn mouse_button_with_control() {
    assert_eq!(
        mouse_button_with_mods(0, ModifiersState::CONTROL, false),
        16
    );
}

#[test]
fn mouse_button_with_motion() {
    assert_eq!(mouse_button_with_mods(0, ModifiersState::empty(), true), 32);
}

#[test]
fn mouse_button_all_modifiers() {
    assert_eq!(
        mouse_button_with_mods(
            2,
            ModifiersState::SHIFT | ModifiersState::ALT | ModifiersState::CONTROL,
            true
        ),
        2 | 4 | 8 | 16 | 32
    );
}

#[test]
fn encodes_bracketed_paste_empty() {
    let result = encode_bracketed_paste("");
    assert_eq!(result, b"\x1b[200~\x1b[201~");
}

#[test]
fn encodes_bracketed_paste_simple() {
    let result = encode_bracketed_paste("hello");
    assert_eq!(result, b"\x1b[200~hello\x1b[201~");
}

#[test]
fn encodes_bracketed_paste_newlines() {
    let result = encode_bracketed_paste("line1\nline2\n");
    assert_eq!(result, b"\x1b[200~line1\nline2\n\x1b[201~");
}

#[test]
fn encodes_bracketed_paste_special_chars() {
    let result = encode_bracketed_paste("\t\x1b");
    assert_eq!(result, b"\x1b[200~\t\x1b\x1b[201~");
}
