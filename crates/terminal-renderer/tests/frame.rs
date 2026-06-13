use terminal_core::{Attributes, Terminal};
use terminal_font::FontSystem;
use terminal_renderer::palette::TerminalPalette;
use terminal_renderer::{FrameBuilder, GlyphInstance, PanelChromeInstance, PreparedFrame};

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
fn block_cursor_recolors_glyph_under_cursor_to_palette_background() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"X\x1b[1;1H");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let expected_cursor_text_color = palette.background;
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full(&terminal, &mut fonts);

    assert!(frame.cursor.is_some());
    assert_eq!(frame.glyphs.len(), 1);
    assert_eq!(frame.glyphs[0].color, expected_cursor_text_color);
}

#[test]
fn disabled_cursor_visual_does_not_emit_cursor_or_recolor_glyph() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"X\x1b[1;1H");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let expected_text_color = palette.foreground;
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full_with_cursor(&terminal, &mut fonts, false, None);

    assert!(frame.cursor.is_none());
    assert_eq!(frame.glyphs.len(), 1);
    assert_eq!(frame.glyphs[0].color, expected_text_color);
}

#[test]
fn disabling_cursor_visual_after_active_frame_restores_normal_glyph_color() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"X\x1b[1;1H");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let expected_text_color = palette.foreground;
    let mut builder = FrameBuilder::new(palette);
    let _active_frame = builder.prepare_full(&terminal, &mut fonts);

    terminal.grid_mut().clear_dirty();
    let inactive_frame = builder.prepare_dirty_with_cursor(&terminal, &mut fonts, false, None);

    assert!(inactive_frame.cursor.is_none());
    assert_eq!(inactive_frame.glyphs.len(), 1);
    assert_eq!(inactive_frame.glyphs[0].color, expected_text_color);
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
fn strikethrough_adds_decoration_background() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[9mX\x1b[0m");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full(&terminal, &mut fonts);

    let cell = terminal.grid().cell(0, 0).unwrap();
    let style = terminal.style(cell.style_id);
    assert!(style.attributes.contains(Attributes::STRIKETHROUGH));
    assert_eq!(frame.glyphs.len(), 1);
    assert_eq!(frame.backgrounds.len(), 1);
}

#[test]
fn overline_adds_decoration_background() {
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"\x1b[53mX\x1b[0m");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full(&terminal, &mut fonts);

    let cell = terminal.grid().cell(0, 0).unwrap();
    let style = terminal.style(cell.style_id);
    assert!(style.attributes.contains(Attributes::OVERLINE));
    assert_eq!(frame.glyphs.len(), 1);
    assert_eq!(frame.backgrounds.len(), 1);
}

#[test]
fn colored_underline_uses_its_own_color() {
    let mut terminal = Terminal::new(1, 1);
    // Underline with an explicit RGB underline color distinct from the fg.
    terminal.process(b"\x1b[4;58;2;255;0;0m_\x1b[0m");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full(&terminal, &mut fonts);

    assert_eq!(frame.backgrounds.len(), 1);
    // The underline decoration is drawn in the requested red, not the fg color.
    assert_eq!(frame.backgrounds[0].color, [1.0, 0.0, 0.0, 1.0]);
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

#[test]
fn glyph_instance_carries_absolute_atlas_pixel_coordinates() {
    // The growable atlas relies on glyph instances storing *absolute* atlas
    // pixels (normalized in the shader against the live atlas size), not
    // pre-divided UVs. Assert the emitted rect matches the rasterizer's pixel
    // coordinates exactly, with no division by the atlas size.
    let mut terminal = Terminal::new(1, 1);
    terminal.process(b"X");

    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    // The expected pixel rect comes straight from the atlas entry.
    let glyph = fonts.rasterize('X').unwrap();
    let atlas = glyph.atlas;
    let (atlas_w, atlas_h) = fonts.atlas_size();

    let palette = TerminalPalette::nord();
    let mut builder = FrameBuilder::new(palette);
    let frame = builder.prepare_full_with_cursor(&terminal, &mut fonts, false, None);

    assert_eq!(frame.glyphs.len(), 1);
    let g = frame.glyphs[0];
    assert_eq!(g.atlas_min, [atlas.x as f32, atlas.y as f32]);
    assert_eq!(
        g.atlas_max,
        [
            (atlas.x + atlas.width) as f32,
            (atlas.y + atlas.height) as f32
        ]
    );
    // Sanity: the coordinates are in pixel space (>1 for any real glyph), not the
    // 0..1 range a normalized UV would occupy in a 1024-wide atlas.
    assert!(g.atlas_max[0] > 1.0 && g.atlas_max[1] > 1.0);
    assert!(atlas_w >= 1024 && atlas_h >= 1024);
}

#[test]
fn prepared_frame_defaults_with_empty_panel_chrome() {
    let frame = PreparedFrame::default();
    assert!(frame.panel_chrome.is_empty());
}

#[test]
fn glyph_instance_is_pod_layout_safe() {
    // The glyph vertex attributes in gpu.rs (locations 1..=5) hardcode these
    // offsets/stride; lock them so a field reorder cannot silently corrupt the
    // instance stream. 48 bytes = 2+2+2+2 f32 vecs + one f32x4 color.
    let instance = GlyphInstance {
        position: [1.0, 2.0],
        size: [3.0, 4.0],
        atlas_min: [5.0, 6.0],
        atlas_max: [7.0, 8.0],
        color: [0.1, 0.2, 0.3, 0.4],
    };

    let bytes = bytemuck::bytes_of(&instance);
    assert_eq!(bytes.len(), std::mem::size_of::<GlyphInstance>());
    assert_eq!(std::mem::size_of::<GlyphInstance>(), 48);
    assert_eq!(std::mem::offset_of!(GlyphInstance, position), 0);
    assert_eq!(std::mem::offset_of!(GlyphInstance, size), 8);
    assert_eq!(std::mem::offset_of!(GlyphInstance, atlas_min), 16);
    assert_eq!(std::mem::offset_of!(GlyphInstance, atlas_max), 24);
    assert_eq!(std::mem::offset_of!(GlyphInstance, color), 32);
}

#[test]
fn panel_chrome_instance_is_pod_layout_safe() {
    let instance = PanelChromeInstance {
        position: [1.0, 2.0],
        size: [100.0, 50.0],
        radius: 10.0,
        border_width: 1.0,
        fill_color: [0.1, 0.2, 0.3, 0.4],
        border_color: [1.0, 1.0, 1.0, 0.45],
    };

    let bytes = bytemuck::bytes_of(&instance);
    assert_eq!(bytes.len(), std::mem::size_of::<PanelChromeInstance>());
    assert_eq!(std::mem::size_of::<PanelChromeInstance>(), 56);
    assert_eq!(std::mem::offset_of!(PanelChromeInstance, position), 0);
    assert_eq!(std::mem::offset_of!(PanelChromeInstance, size), 8);
    assert_eq!(std::mem::offset_of!(PanelChromeInstance, radius), 16);
    assert_eq!(std::mem::offset_of!(PanelChromeInstance, border_width), 20);
    assert_eq!(std::mem::offset_of!(PanelChromeInstance, fill_color), 24);
    assert_eq!(std::mem::offset_of!(PanelChromeInstance, border_color), 40);
}
