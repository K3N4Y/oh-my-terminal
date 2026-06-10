use terminal_core::{Attributes, Terminal};
use terminal_font::FontSystem;
use terminal_renderer::FrameBuilder;
use terminal_renderer::palette::TerminalPalette;

#[test]
fn full_frame_counts() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"\x1b[41mA\x1b[49mB\x1b[44mC");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full(&terminal, &mut fonts);

    assert_eq!(frame.backgrounds.len(), 2);
    assert_eq!(frame.glyphs.len(), 3);
    assert!(frame.cursor.is_some());
}

#[test]
fn inverse_swaps_background_and_foreground() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[7mX\x1b[0m");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full(&terminal, &mut fonts);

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

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full(&terminal, &mut fonts);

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

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full(&terminal, &mut fonts);

    let cell = terminal.grid().cell(0, 0).unwrap();
    let style = terminal.style(cell.style_id);
    assert!(style.attributes.contains(Attributes::BOLD));
    assert_eq!(frame.glyphs.len(), 1);
}

#[test]
fn dirty_frame_reuses_cached_clean_rows_for_complete_render() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"ABC\nDEF");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let _ = builder.prepare_full(&terminal, &mut fonts);

    terminal.grid_mut().clear_dirty();
    terminal.process(b"\x1b[1;1HZ");

    let frame = builder.prepare_dirty(&terminal, &mut fonts);

    // Renderer clears the surface each frame, so dirty preparation must still
    // return a complete frame while only rebuilding changed rows internally.
    assert_eq!(frame.glyphs.len(), 6);
}

#[test]
fn dropped_frame_reuses_glyph_allocation_on_next_build() {
    let mut terminal = Terminal::new(1, 5);
    terminal.process(b"ABCDE");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);

    let first = builder.prepare_full(&terminal, &mut fonts);
    assert!(!first.glyphs.is_empty());
    let first_glyphs_ptr = first.glyphs.as_ptr();

    drop(first);

    let second = builder.prepare_full(&terminal, &mut fonts);
    assert_eq!(second.glyphs.as_ptr(), first_glyphs_ptr);
}

#[test]
fn full_frame_renders_scrolled_back_rows() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"ABC\nDEF\nGHI");
    terminal.grid_mut().scroll_viewport(1);

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full(&terminal, &mut fonts);

    assert_eq!(terminal.scrollback().total_rows(), 1);
    assert_eq!(terminal.grid().viewport_offset(), 1);
    assert_eq!(frame.glyphs.len(), 6);
}

#[test]
fn dirty_frame_updates_visible_grid_row_when_viewport_is_scrolled() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"ABC\nDEF\nGHI");
    terminal.grid_mut().scroll_viewport(1);

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let _ = builder.prepare_full(&terminal, &mut fonts);

    terminal.grid_mut().clear_dirty();
    terminal.process(b"\x1b[1;1H\x1b[41mZ");

    let frame = builder.prepare_dirty(&terminal, &mut fonts);

    assert!(
        frame
            .backgrounds
            .iter()
            .any(|bg| bg.position[0] == 0.0 && bg.position[1] > 0.0),
        "expected dirty physical grid row 0 to rebuild a non-top visible viewport row"
    );
}
