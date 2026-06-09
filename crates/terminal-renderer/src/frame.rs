use terminal_core::{Color, Terminal};
use terminal_font::{DirtyAtlasRegion, FontSystem};

use crate::palette::TerminalPalette;

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BackgroundInstance {
    pub position: [f32; 2],
    pub size: [f32; 2],
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GlyphInstance {
    pub position: [f32; 2],
    pub size: [f32; 2],
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub color: [f32; 4],
}

#[derive(Default)]
pub struct PreparedFrame {
    pub backgrounds: Vec<BackgroundInstance>,
    pub glyphs: Vec<GlyphInstance>,
    pub cursor: Option<BackgroundInstance>,
    pub dirty_rows: Vec<usize>,
}

pub struct FrameBuilder {
    fonts: FontSystem,
    palette: TerminalPalette,
    backgrounds: Vec<BackgroundInstance>,
    glyphs: Vec<GlyphInstance>,
}

impl FrameBuilder {
    pub fn new(fonts: FontSystem, palette: TerminalPalette) -> Self {
        Self {
            fonts,
            palette,
            backgrounds: Vec::new(),
            glyphs: Vec::new(),
        }
    }

    pub fn prepare_full(&mut self, terminal: &Terminal) -> PreparedFrame {
        let grid = terminal.grid();
        let rows = grid.rows();
        let cols = grid.cols();
        let all_rows: Vec<usize> = (0..rows).collect();
        self.build_frame(terminal, &all_rows, rows, cols)
    }

    pub fn prepare_dirty(&mut self, terminal: &Terminal) -> PreparedFrame {
        let grid = terminal.grid();
        let rows = grid.rows();
        let cols = grid.cols();
        let dirty_rows: Vec<usize> = grid.dirty_rows().collect();
        self.build_frame(terminal, &dirty_rows, rows, cols)
    }

    pub fn take_atlas_dirty(&mut self) -> bool {
        self.fonts.take_atlas_dirty()
    }

    pub fn atlas_pixels(&self) -> Vec<u8> {
        self.fonts.atlas_pixels()
    }

    pub fn take_atlas_dirty_regions(&mut self) -> Vec<DirtyAtlasRegion> {
        self.fonts.take_atlas_dirty_regions()
    }

    fn build_frame(
        &mut self,
        terminal: &Terminal,
        rows_to_process: &[usize],
        total_rows: usize,
        cols: usize,
    ) -> PreparedFrame {
        self.backgrounds.clear();
        self.glyphs.clear();

        let grid = terminal.grid();
        let scrollback = terminal.scrollback();
        let sb_len = scrollback.total_rows();
        let viewport_offset = grid.viewport_offset();
        let metrics = self.fonts.metrics();
        let cell_w = metrics.cell_width;
        let cell_h = metrics.cell_height;
        let baseline = metrics.baseline;

        let default_bg = self.resolve_color(&Color::Default, false);
        let (atlas_w, atlas_h) = self.fonts.atlas_size();
        let atlas_w = atlas_w as f32;
        let atlas_h = atlas_h as f32;

        let underline_height = (cell_h * 0.1).max(1.0);

        for &row in rows_to_process {
            for col in 0..cols {
                // `viewport_offset` is how many rows the viewport is scrolled up into
                // history (0 = pinned to the bottom). Subtracting it first keeps the
                // arithmetic in range: the invariant `viewport_offset <= sb_len` means
                // `sb_len - viewport_offset` never underflows, and `saturating_sub`
                // guards against the degenerate case where it briefly exceeds `sb_len`.
                let logical_row = sb_len.saturating_sub(viewport_offset) + row;
                let cell = if logical_row < sb_len {
                    scrollback.cell(logical_row, col)
                } else {
                    grid.cell(logical_row - sb_len, col)
                };
                let cell = match cell {
                    Some(c) => c,
                    None => continue,
                };
                let style = terminal.style(cell.style_id);
                let (fg_color, bg_color) = self.resolve_cell_colors(style);
                let cell_x = col as f32 * cell_w;
                let cell_y = row as f32 * cell_h;

                if bg_color != default_bg
                    || style
                        .attributes
                        .contains(terminal_core::Attributes::INVERSE)
                {
                    self.backgrounds.push(BackgroundInstance {
                        position: [cell_x, cell_y],
                        size: [cell_w, cell_h],
                        color: bg_color,
                    });
                }

                if cell.character != ' ' && !cell.character.is_control() {
                    let bold = style.attributes.contains(terminal_core::Attributes::BOLD);
                    let italic = style.attributes.contains(terminal_core::Attributes::ITALIC);
                    if let Ok(glyph) = self.fonts.rasterize_styled(cell.character, bold, italic) {
                        let atlas = glyph.atlas;
                        let x = cell_x + glyph.left as f32;
                        let y = cell_y + baseline - glyph.top as f32;
                        let w = atlas.width as f32;
                        let h = atlas.height as f32;

                        self.glyphs.push(GlyphInstance {
                            position: [x, y],
                            size: [w, h],
                            uv_min: [atlas.x as f32 / atlas_w, atlas.y as f32 / atlas_h],
                            uv_max: [
                                (atlas.x + atlas.width) as f32 / atlas_w,
                                (atlas.y + atlas.height) as f32 / atlas_h,
                            ],
                            color: fg_color,
                        });
                    }
                }

                if style
                    .attributes
                    .contains(terminal_core::Attributes::UNDERLINE)
                {
                    self.backgrounds.push(BackgroundInstance {
                        position: [cell_x, cell_y + cell_h - underline_height],
                        size: [cell_w, underline_height],
                        color: fg_color,
                    });
                }
            }
        }

        let cursor = terminal.cursor();
        let cursor_visible_row = cursor.row;
        let cursor_instance = if cursor.visible && cursor_visible_row < total_rows {
            let cursor_color = self.palette.cursor;
            Some(BackgroundInstance {
                position: [
                    cursor.col as f32 * cell_w,
                    cursor_visible_row as f32 * cell_h,
                ],
                size: [cell_w, cell_h],
                color: cursor_color,
            })
        } else {
            None
        };

        let cap_bg = self.backgrounds.capacity();
        let cap_gl = self.glyphs.capacity();
        let out_backgrounds = std::mem::replace(&mut self.backgrounds, Vec::with_capacity(cap_bg));
        let out_glyphs = std::mem::replace(&mut self.glyphs, Vec::with_capacity(cap_gl));

        PreparedFrame {
            backgrounds: out_backgrounds,
            glyphs: out_glyphs,
            cursor: cursor_instance,
            dirty_rows: rows_to_process.to_vec(),
        }
    }

    fn resolve_color(&self, color: &Color, is_fg: bool) -> [f32; 4] {
        match color {
            Color::Default => {
                if is_fg {
                    self.palette.foreground
                } else {
                    self.palette.background
                }
            }
            Color::Indexed(idx) => self.indexed_to_rgba(*idx),
            Color::Rgb(r, g, b) => [*r as f32 / 255.0, *g as f32 / 255.0, *b as f32 / 255.0, 1.0],
        }
    }

    fn indexed_to_rgba(&self, idx: u8) -> [f32; 4] {
        match idx {
            0..=15 => self.palette.ansi_colors[idx as usize],
            16..=231 => self.palette.cube_colors[(idx - 16) as usize],
            232..=255 => self.palette.gray_colors[(idx - 232) as usize],
        }
    }

    fn resolve_cell_colors(&self, style: &terminal_core::Style) -> ([f32; 4], [f32; 4]) {
        let mut fg = self.resolve_color(&style.foreground, true);
        let mut bg = self.resolve_color(&style.background, false);

        if style
            .attributes
            .contains(terminal_core::Attributes::INVERSE)
        {
            std::mem::swap(&mut fg, &mut bg);
        }

        if style.attributes.contains(terminal_core::Attributes::BOLD) {
            fg = brighten_rgba(fg);
        }

        (fg, bg)
    }
}

fn brighten_rgba(color: [f32; 4]) -> [f32; 4] {
    [
        (color[0] * 1.2 + 0.1).min(1.0),
        (color[1] * 1.2 + 0.1).min(1.0),
        (color[2] * 1.2 + 0.1).min(1.0),
        color[3],
    ]
}
