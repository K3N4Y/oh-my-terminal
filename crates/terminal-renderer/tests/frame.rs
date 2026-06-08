use terminal_core::Terminal;
use terminal_font::FontSystem;
use terminal_renderer::FrameBuilder;

#[test]
fn full_frame_counts() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"\x1b[41mA\x1b[49mB\x1b[44mC");

    let fonts = FontSystem::load_default(14.0).unwrap();
    let mut builder = FrameBuilder::new(fonts);
    let frame = builder.prepare_full(&terminal);

    assert_eq!(frame.backgrounds.len(), 2);
    assert_eq!(frame.glyphs.len(), 3);
    assert!(frame.cursor.is_some());
}

#[test]
fn dirty_frame_only_includes_changed_rows() {
    let mut terminal = Terminal::new(3, 10);
    terminal.process(b"Row 0\nRow 1\nRow 2");

    let fonts = FontSystem::load_default(14.0).unwrap();
    let mut builder = FrameBuilder::new(fonts);
    let _ = builder.prepare_full(&terminal);

    terminal.grid_mut().clear_dirty();
    terminal.process(b"\x1b[2;1HModified");

    let frame = builder.prepare_dirty(&terminal);
    assert_eq!(frame.dirty_rows, vec![1]);
}
