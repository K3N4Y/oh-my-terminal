use terminal_app::geometry::terminal_size;
use terminal_app::input::*;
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
        encode_named(NamedKey::Enter, ModifiersState::empty()),
        Some(b"\r".to_vec())
    );
}

#[test]
fn encodes_backspace() {
    assert_eq!(
        encode_named(NamedKey::Backspace, ModifiersState::empty()),
        Some(b"\x7f".to_vec())
    );
}

#[test]
fn encodes_tab() {
    assert_eq!(
        encode_named(NamedKey::Tab, ModifiersState::empty()),
        Some(b"\t".to_vec())
    );
}

#[test]
fn encodes_space() {
    assert_eq!(
        encode_named(NamedKey::Space, ModifiersState::empty()),
        Some(b" ".to_vec())
    );
}

#[test]
fn encodes_escape() {
    assert_eq!(
        encode_named(NamedKey::Escape, ModifiersState::empty()),
        Some(b"\x1b".to_vec())
    );
}

#[test]
fn encodes_arrow_up() {
    assert_eq!(
        encode_named(NamedKey::ArrowUp, ModifiersState::empty()),
        Some(b"\x1b[A".to_vec())
    );
}

#[test]
fn encodes_arrow_down() {
    assert_eq!(
        encode_named(NamedKey::ArrowDown, ModifiersState::empty()),
        Some(b"\x1b[B".to_vec())
    );
}

#[test]
fn encodes_arrow_right() {
    assert_eq!(
        encode_named(NamedKey::ArrowRight, ModifiersState::empty()),
        Some(b"\x1b[C".to_vec())
    );
}

#[test]
fn encodes_arrow_left() {
    assert_eq!(
        encode_named(NamedKey::ArrowLeft, ModifiersState::empty()),
        Some(b"\x1b[D".to_vec())
    );
}

#[test]
fn encodes_home() {
    assert_eq!(
        encode_named(NamedKey::Home, ModifiersState::empty()),
        Some(b"\x1b[H".to_vec())
    );
}

#[test]
fn encodes_end() {
    assert_eq!(
        encode_named(NamedKey::End, ModifiersState::empty()),
        Some(b"\x1b[F".to_vec())
    );
}

#[test]
fn encodes_page_up() {
    assert_eq!(
        encode_named(NamedKey::PageUp, ModifiersState::empty()),
        Some(b"\x1b[5~".to_vec())
    );
}

#[test]
fn encodes_page_down() {
    assert_eq!(
        encode_named(NamedKey::PageDown, ModifiersState::empty()),
        Some(b"\x1b[6~".to_vec())
    );
}

#[test]
fn encodes_delete() {
    assert_eq!(
        encode_named(NamedKey::Delete, ModifiersState::empty()),
        Some(b"\x1b[3~".to_vec())
    );
}

#[test]
fn encodes_insert() {
    assert_eq!(
        encode_named(NamedKey::Insert, ModifiersState::empty()),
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
    assert_eq!(encode_named(NamedKey::F13, ModifiersState::empty()), None);
}

#[test]
fn encodes_shift_enter() {
    assert_eq!(
        encode_named(NamedKey::Enter, ModifiersState::SHIFT),
        Some(b"\x1b[13;2u".to_vec())
    );
}

#[test]
fn encodes_ctrl_backspace() {
    assert_eq!(
        encode_named(NamedKey::Backspace, ModifiersState::CONTROL),
        Some(b"\x1b[127;5u".to_vec())
    );
}

#[test]
fn encodes_ctrl_left_arrow() {
    assert_eq!(
        encode_named(NamedKey::ArrowLeft, ModifiersState::CONTROL),
        Some(b"\x1b[1;5D".to_vec())
    );
}

#[test]
fn encodes_alt_delete() {
    assert_eq!(
        encode_named(NamedKey::Delete, ModifiersState::ALT),
        Some(b"\x1b[3;3~".to_vec())
    );
}

#[test]
fn encodes_ctrl_space() {
    assert_eq!(
        encode_named(NamedKey::Space, ModifiersState::CONTROL),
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
