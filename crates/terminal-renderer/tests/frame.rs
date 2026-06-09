use terminal_core::{Attributes, Terminal};
use terminal_font::FontSystem;
use terminal_renderer::FrameBuilder;
use terminal_renderer::palette::TerminalPalette;

#[test]
fn full_frame_counts() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"\x1b[41mA\x1b[49mB\x1b[44mC");

    let fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(fonts, palette);
    let frame = builder.prepare_full(&terminal);

    assert_eq!(frame.backgrounds.len(), 2);
    assert_eq!(frame.glyphs.len(), 3);
    assert!(frame.cursor.is_some());
}

#[test]
fn inverse_swaps_background_and_foreground() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[7mX\x1b[0m");

    let fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(fonts, palette);
    let frame = builder.prepare_full(&terminal);

    let cell = terminal.grid().cell(0, 0).unwrap();
    let style = terminal.style(cell.style_id);
    assert!(style.attributes.contains(Attributes::INVERSE));
    assert_eq!(frame.backgrounds.len(), 1);
    assert_eq!(frame.glyphs.len(), 1);
}

#[test]
fn underline_adds_decoration_background() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[4m_\x1b[0m");

    let fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(fonts, palette);
    let frame = builder.prepare_full(&terminal);

    let cell = terminal.grid().cell(0, 0).unwrap();
    let style = terminal.style(cell.style_id);
    assert!(style.attributes.contains(Attributes::UNDERLINE));
    assert_eq!(frame.glyphs.len(), 1);
    assert_eq!(frame.backgrounds.len(), 1);
}

#[test]
fn bold_renders_glyph() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[1mB\x1b[0m");

    let fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(fonts, palette);
    let frame = builder.prepare_full(&terminal);

    let cell = terminal.grid().cell(0, 0).unwrap();
    let style = terminal.style(cell.style_id);
    assert!(style.attributes.contains(Attributes::BOLD));
    assert_eq!(frame.glyphs.len(), 1);
}

#[test]
fn dirty_frame_only_includes_changed_rows() {
    let mut terminal = Terminal::new(3, 10);
    terminal.process(b"Row 0\nRow 1\nRow 2");

    let fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(fonts, palette);
    let _ = builder.prepare_full(&terminal);

    terminal.grid_mut().clear_dirty();
    terminal.process(b"\x1b[2;1HModified");

    let frame = builder.prepare_dirty(&terminal);
    assert_eq!(frame.dirty_rows, vec![1]);
}
