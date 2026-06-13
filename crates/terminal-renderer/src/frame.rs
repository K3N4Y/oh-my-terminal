use std::cell::RefCell;
use std::rc::Rc;

use terminal_core::{Color, CursorShape, Selection, Terminal};
use terminal_font::FontSystem;

use crate::palette::TerminalPalette;

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct BackgroundInstance {
    pub position: [f32; 2],
    pub size: [f32; 2],
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PanelChromeInstance {
    pub position: [f32; 2],
    pub size: [f32; 2],
    pub radius: f32,
    pub border_width: f32,
    pub fill_color: [f32; 4],
    pub border_color: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GlyphInstance {
    pub position: [f32; 2],
    pub size: [f32; 2],
    /// Top-left of the glyph in the atlas, in **absolute pixels** (not normalized
    /// UVs). The shader divides by the `atlas_size` uniform to obtain the sample
    /// coordinate. Storing pixels — instead of `pixel / atlas_size` — is what lets
    /// the atlas grow without touching cached glyphs: a grow only changes the
    /// uniform, leaving every glyph's pixel rect valid (see `terminal_font`'s
    /// growable atlas). With normalized UVs, doubling the atlas would halve every
    /// cached UV and require re-uploading the whole instance stream.
    pub atlas_min: [f32; 2],
    /// Bottom-right of the glyph in the atlas, in absolute pixels.
    pub atlas_max: [f32; 2],
    pub color: [f32; 4],
}

/// A run of cells on one logical row to highlight as an overlay (hovered hyperlink,
/// search match). Coordinates are absolute logical rows (not viewport-relative) so the
/// highlight stays anchored to its content as the user scrolls, exactly like the
/// selection overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverSpan {
    pub logical_row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

#[derive(Default)]
pub struct PreparedFrame {
    pub panel_chrome: Vec<PanelChromeInstance>,
    pub backgrounds: Vec<BackgroundInstance>,
    pub glyphs: Vec<GlyphInstance>,
    pub cursor: Option<BackgroundInstance>,
    /// Chrome quads drawn *after* the glyph pass, so they cover terminal content
    /// (e.g. the search bar). Regular `backgrounds` render beneath glyphs.
    pub overlay_backgrounds: Vec<BackgroundInstance>,
    /// Text drawn after `overlay_backgrounds`, on top of everything else.
    pub overlay_glyphs: Vec<GlyphInstance>,
    recycle: Option<FrameRecycle>,
}

impl Drop for PreparedFrame {
    fn drop(&mut self) {
        // Returning frame-owned Vecs on drop lets the next frame reuse their
        // allocation without requiring terminal-app to opt into dirty rendering.
        let Some(recycle) = self.recycle.take() else {
            return;
        };

        let mut buffers = recycle.buffers.borrow_mut();
        let mut backgrounds = std::mem::take(&mut self.backgrounds);
        let mut glyphs = std::mem::take(&mut self.glyphs);
        backgrounds.clear();
        glyphs.clear();

        if backgrounds.capacity() > buffers.backgrounds.capacity() {
            buffers.backgrounds = backgrounds;
        }
        if glyphs.capacity() > buffers.glyphs.capacity() {
            buffers.glyphs = glyphs;
        }
    }
}

struct FrameRecycle {
    buffers: Rc<RefCell<FrameBuffers>>,
}

#[derive(Default)]
struct FrameBuffers {
    backgrounds: Vec<BackgroundInstance>,
    glyphs: Vec<GlyphInstance>,
}

#[derive(Default)]
struct CachedFrameRow {
    backgrounds: Vec<BackgroundInstance>,
    glyphs: Vec<GlyphInstance>,
}

pub struct FrameBuilder {
    palette: TerminalPalette,
    backgrounds: Vec<BackgroundInstance>,
    glyphs: Vec<GlyphInstance>,
    row_backgrounds: Vec<BackgroundInstance>,
    row_glyphs: Vec<GlyphInstance>,
    row_cache: Vec<CachedFrameRow>,
    cache_cols: usize,
    cache_valid: bool,
    recycled: Rc<RefCell<FrameBuffers>>,
    /// Cells of the currently hovered hyperlink, drawn as an underline overlay each frame.
    /// Set per-frame by the app; empty when nothing is hovered.
    hover: Vec<HoverSpan>,
    /// Cells of every search match, tinted each frame. Empty when search is closed.
    search: Vec<HoverSpan>,
    /// Cells of the focused search match, tinted more strongly over `search`.
    search_focus: Vec<HoverSpan>,
}

enum RowsToRender {
    Full,
    Dirty,
}

impl FrameBuilder {
    pub fn new(palette: TerminalPalette) -> Self {
        Self {
            palette,
            backgrounds: Vec::new(),
            glyphs: Vec::new(),
            row_backgrounds: Vec::new(),
            row_glyphs: Vec::new(),
            row_cache: Vec::new(),
            cache_cols: 0,
            cache_valid: false,
            recycled: Rc::new(RefCell::new(FrameBuffers::default())),
            hover: Vec::new(),
            search: Vec::new(),
            search_focus: Vec::new(),
        }
    }

    /// Set the hovered-hyperlink cells to underline this frame (and subsequent frames until
    /// changed). Drawn as an overlay, so it does not touch the per-row glyph cache.
    pub fn set_hover(&mut self, hover: Vec<HoverSpan>) {
        self.hover = hover;
    }

    /// Set the search-match cells to tint this frame (and subsequent frames until changed):
    /// `matches` covers every match, `focused` the current one. Drawn as overlays like the
    /// selection, so they track viewport scrolling without touching the per-row cache.
    pub fn set_search(&mut self, matches: Vec<HoverSpan>, focused: Vec<HoverSpan>) {
        self.search = matches;
        self.search_focus = focused;
    }

    pub fn prepare_full(&mut self, terminal: &Terminal, fonts: &mut FontSystem) -> PreparedFrame {
        self.prepare_full_with_cursor(terminal, fonts, true, None)
    }

    pub fn prepare_full_with_cursor(
        &mut self,
        terminal: &Terminal,
        fonts: &mut FontSystem,
        cursor_visual: bool,
        selection: Option<&Selection>,
    ) -> PreparedFrame {
        self.build_frame(
            terminal,
            fonts,
            RowsToRender::Full,
            cursor_visual,
            selection,
        )
    }

    pub fn prepare_dirty(&mut self, terminal: &Terminal, fonts: &mut FontSystem) -> PreparedFrame {
        self.prepare_dirty_with_cursor(terminal, fonts, true, None)
    }

    pub fn prepare_dirty_with_cursor(
        &mut self,
        terminal: &Terminal,
        fonts: &mut FontSystem,
        cursor_visual: bool,
        selection: Option<&Selection>,
    ) -> PreparedFrame {
        self.build_frame(
            terminal,
            fonts,
            RowsToRender::Dirty,
            cursor_visual,
            selection,
        )
    }

    /// Invalidate the per-row cache so the next frame rebuilds every row. Call when the
    /// shared `FontSystem` is replaced (e.g. DPI scale change) but the grid dimensions are
    /// unchanged, since the cache-validity check keys only on row/col counts.
    pub fn invalidate_cache(&mut self) {
        self.cache_valid = false;
    }

    fn build_frame(
        &mut self,
        terminal: &Terminal,
        fonts: &mut FontSystem,
        rows_to_render: RowsToRender,
        cursor_visual: bool,
        selection: Option<&Selection>,
    ) -> PreparedFrame {
        self.reclaim_recycled_buffers();
        self.backgrounds.clear();
        self.glyphs.clear();

        let grid = terminal.grid();
        let rows = grid.rows();
        let cols = grid.cols();
        let scrollback = terminal.scrollback();
        let sb_len = scrollback.total_rows();
        let viewport_offset = grid.viewport_offset();
        let metrics = *fonts.metrics();
        let cell_w = metrics.cell_width;
        let cell_h = metrics.cell_height;
        let baseline = metrics.baseline;

        let default_bg = self.resolve_color(&Color::Default, false);

        let underline_height = (cell_h * 0.1).max(1.0);

        if self.row_cache.len() != rows {
            self.row_cache.resize_with(rows, CachedFrameRow::default);
            self.cache_valid = false;
        }

        let rebuild_all = matches!(rows_to_render, RowsToRender::Full)
            || viewport_offset > 0
            || !self.cache_valid
            || self.cache_cols != cols;

        if rebuild_all {
            for row in 0..rows {
                self.rebuild_cached_row(
                    terminal,
                    fonts,
                    row,
                    cols,
                    sb_len,
                    viewport_offset,
                    cell_w,
                    cell_h,
                    baseline,
                    default_bg,
                    underline_height,
                );
            }
            self.cache_cols = cols;
            self.cache_valid = true;
        } else {
            for row in grid.dirty_rows() {
                if row < self.row_cache.len() {
                    self.rebuild_cached_row(
                        terminal,
                        fonts,
                        row,
                        cols,
                        sb_len,
                        viewport_offset,
                        cell_w,
                        cell_h,
                        baseline,
                        default_bg,
                        underline_height,
                    );
                }
            }
        }

        for row in &self.row_cache {
            self.backgrounds.extend_from_slice(&row.backgrounds);
            self.glyphs.extend_from_slice(&row.glyphs);
        }

        // Selection highlight: a translucent overlay drawn over the cell backgrounds (and
        // beneath the glyphs, which the renderer draws in a later pass). Recomputed every
        // frame from the current viewport mapping, so it stays anchored as the user scrolls
        // without touching the per-row glyph cache.
        if let Some(selection) = selection.filter(|s| !s.is_empty()) {
            let sel_color = self.palette.selection;
            let base = sb_len.saturating_sub(viewport_offset);
            for row in 0..rows {
                let logical_row = base + row;
                if let Some((first, last)) = selection.row_span(logical_row, cols) {
                    let x = first as f32 * cell_w;
                    let w = (last - first + 1) as f32 * cell_w;
                    let y = row as f32 * cell_h;
                    self.backgrounds.push(BackgroundInstance {
                        position: [x, y],
                        size: [w, cell_h],
                        color: sel_color,
                    });
                }
            }
        }

        // Search matches: a translucent tint over every match, with a stronger tint over
        // the focused one layered on top. Same per-frame viewport mapping as the selection.
        if !self.search.is_empty() || !self.search_focus.is_empty() {
            let base = sb_len.saturating_sub(viewport_offset);
            push_span_fills(
                &mut self.backgrounds,
                &self.search,
                base,
                rows,
                cols,
                cell_w,
                cell_h,
                self.palette.search_match,
            );
            push_span_fills(
                &mut self.backgrounds,
                &self.search_focus,
                base,
                rows,
                cols,
                cell_w,
                cell_h,
                self.palette.search_focus,
            );
        }

        // Hovered hyperlink: an underline drawn over the cached rows, recomputed every frame
        // from the viewport mapping so it tracks scrolling without invalidating the cache.
        if !self.hover.is_empty() {
            let hover_color = self.palette.foreground;
            let base = sb_len.saturating_sub(viewport_offset);
            for span in &self.hover {
                if span.logical_row < base {
                    continue;
                }
                let row = span.logical_row - base;
                if row >= rows || span.start_col >= cols {
                    continue;
                }
                let last_col = span.end_col.min(cols - 1);
                if last_col < span.start_col {
                    continue;
                }
                let x = span.start_col as f32 * cell_w;
                let w = (last_col - span.start_col + 1) as f32 * cell_w;
                let y = row as f32 * cell_h + cell_h - underline_height;
                self.backgrounds.push(BackgroundInstance {
                    position: [x, y],
                    size: [w, underline_height],
                    color: hover_color,
                });
            }
        }

        let cursor = terminal.cursor();
        let cursor_visible_row = cursor.row;
        let cursor_is_drawn =
            cursor_visual && cursor.visible && cursor_visible_row < rows && cursor.col < cols;
        let cursor_instance = if cursor_is_drawn {
            let cursor_color = self.palette.cursor;
            let cursor_x = cursor.col as f32 * cell_w;
            let cursor_y = cursor_visible_row as f32 * cell_h;
            // Block fills the cell and recolors the glyph beneath it so it stays legible;
            // beam and underline are thin bars that leave the glyph untouched.
            let (position, size) = match cursor.shape {
                CursorShape::Block => {
                    recolor_glyphs_in_cell(
                        &mut self.glyphs,
                        cursor_x,
                        cursor_y,
                        cell_w,
                        cell_h,
                        self.palette.background,
                    );
                    ([cursor_x, cursor_y], [cell_w, cell_h])
                }
                CursorShape::Underline => {
                    let h = (cell_h * 0.15).max(1.0);
                    ([cursor_x, cursor_y + cell_h - h], [cell_w, h])
                }
                CursorShape::Beam => {
                    let w = (cell_w * 0.15).max(1.0);
                    ([cursor_x, cursor_y], [w, cell_h])
                }
            };
            Some(BackgroundInstance {
                position,
                size,
                color: cursor_color,
            })
        } else {
            None
        };

        PreparedFrame {
            panel_chrome: Vec::new(),
            backgrounds: std::mem::take(&mut self.backgrounds),
            glyphs: std::mem::take(&mut self.glyphs),
            cursor: cursor_instance,
            overlay_backgrounds: Vec::new(),
            overlay_glyphs: Vec::new(),
            recycle: Some(FrameRecycle {
                buffers: Rc::clone(&self.recycled),
            }),
        }
    }

    fn reclaim_recycled_buffers(&mut self) {
        let mut recycled = self.recycled.borrow_mut();
        if self.backgrounds.capacity() == 0 {
            self.backgrounds = std::mem::take(&mut recycled.backgrounds);
        }
        if self.glyphs.capacity() == 0 {
            self.glyphs = std::mem::take(&mut recycled.glyphs);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn rebuild_cached_row(
        &mut self,
        terminal: &Terminal,
        fonts: &mut FontSystem,
        row: usize,
        cols: usize,
        sb_len: usize,
        viewport_offset: usize,
        cell_w: f32,
        cell_h: f32,
        baseline: f32,
        default_bg: [f32; 4],
        underline_height: f32,
    ) {
        self.row_backgrounds.clear();
        self.row_glyphs.clear();
        self.append_row(
            terminal,
            fonts,
            row,
            cols,
            sb_len,
            viewport_offset,
            cell_w,
            cell_h,
            baseline,
            default_bg,
            underline_height,
        );

        let cached_row = &mut self.row_cache[row];
        std::mem::swap(&mut cached_row.backgrounds, &mut self.row_backgrounds);
        std::mem::swap(&mut cached_row.glyphs, &mut self.row_glyphs);
    }

    #[allow(clippy::too_many_arguments)]
    fn append_row(
        &mut self,
        terminal: &Terminal,
        fonts: &mut FontSystem,
        row: usize,
        cols: usize,
        sb_len: usize,
        viewport_offset: usize,
        cell_w: f32,
        cell_h: f32,
        baseline: f32,
        default_bg: [f32; 4],
        underline_height: f32,
    ) {
        let grid = terminal.grid();
        let scrollback = terminal.scrollback();

        // `viewport_offset` is how many rows the viewport is scrolled up into
        // history (0 = pinned to the bottom). Subtracting it first keeps the
        // arithmetic in range: the invariant `viewport_offset <= sb_len` means
        // `sb_len - viewport_offset` never underflows, and `saturating_sub`
        // guards against the degenerate case where it briefly exceeds `sb_len`.
        let logical_row = sb_len.saturating_sub(viewport_offset) + row;
        let Some(row_cells) = (if logical_row < sb_len {
            scrollback.row(logical_row).map(|row| row.cells.as_slice())
        } else {
            grid.row(logical_row - sb_len)
                .map(|row| row.cells.as_slice())
        }) else {
            return;
        };

        for col in 0..cols {
            let cell = match row_cells.get(col) {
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
                self.row_backgrounds.push(BackgroundInstance {
                    position: [cell_x, cell_y],
                    size: [cell_w, cell_h],
                    color: bg_color,
                });
            }

            if cell.character != ' ' && !cell.character.is_control() {
                let bold = style.attributes.contains(terminal_core::Attributes::BOLD);
                let italic = style.attributes.contains(terminal_core::Attributes::ITALIC);
                if let Ok(glyph) = fonts.rasterize_styled(cell.character, bold, italic) {
                    let atlas = glyph.atlas;
                    let x = cell_x + glyph.left as f32;
                    let y = cell_y + baseline - glyph.top as f32;
                    let w = atlas.width as f32;
                    let h = atlas.height as f32;

                    // Absolute atlas pixel coordinates; the shader divides by the
                    // (possibly grown) atlas size. See `GlyphInstance::atlas_min`.
                    self.row_glyphs.push(GlyphInstance {
                        position: [x, y],
                        size: [w, h],
                        atlas_min: [atlas.x as f32, atlas.y as f32],
                        atlas_max: [
                            (atlas.x + atlas.width) as f32,
                            (atlas.y + atlas.height) as f32,
                        ],
                        color: fg_color,
                    });
                }
            }

            if style
                .attributes
                .contains(terminal_core::Attributes::UNDERLINE)
            {
                // Underline color (SGR 58) overrides the foreground; a default
                // underline color falls back to the glyph's resolved fg.
                let underline_color = match style.underline_color {
                    Color::Default => fg_color,
                    ref c => self.resolve_color(c, true),
                };
                self.row_backgrounds.push(BackgroundInstance {
                    position: [cell_x, cell_y + cell_h - underline_height],
                    size: [cell_w, underline_height],
                    color: underline_color,
                });
            }

            if style
                .attributes
                .contains(terminal_core::Attributes::STRIKETHROUGH)
            {
                // Centered bar across the cell, roughly through the x-height of
                // the glyph.
                let strike_y = cell_y + (cell_h - underline_height) * 0.5;
                self.row_backgrounds.push(BackgroundInstance {
                    position: [cell_x, strike_y],
                    size: [cell_w, underline_height],
                    color: fg_color,
                });
            }

            if style
                .attributes
                .contains(terminal_core::Attributes::OVERLINE)
            {
                self.row_backgrounds.push(BackgroundInstance {
                    position: [cell_x, cell_y],
                    size: [cell_w, underline_height],
                    color: fg_color,
                });
            }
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

        // Dim darkens the foreground. When both bold and dim are set, bold's
        // brightening is applied first, so dim still visibly attenuates it.
        if style.attributes.contains(terminal_core::Attributes::DIM) {
            fg = dim_rgba(fg);
        }

        (fg, bg)
    }
}

/// Emit a full-cell-height fill for each span's visible portion, mapping absolute logical
/// rows to the viewport via `base` (the logical row at the top of the viewport).
#[allow(clippy::too_many_arguments)]
fn push_span_fills(
    backgrounds: &mut Vec<BackgroundInstance>,
    spans: &[HoverSpan],
    base: usize,
    rows: usize,
    cols: usize,
    cell_w: f32,
    cell_h: f32,
    color: [f32; 4],
) {
    for span in spans {
        if span.logical_row < base {
            continue;
        }
        let row = span.logical_row - base;
        if row >= rows || span.start_col >= cols {
            continue;
        }
        let last_col = span.end_col.min(cols - 1);
        if last_col < span.start_col {
            continue;
        }
        let x = span.start_col as f32 * cell_w;
        let w = (last_col - span.start_col + 1) as f32 * cell_w;
        backgrounds.push(BackgroundInstance {
            position: [x, row as f32 * cell_h],
            size: [w, cell_h],
            color,
        });
    }
}

fn recolor_glyphs_in_cell(
    glyphs: &mut [GlyphInstance],
    cell_x: f32,
    cell_y: f32,
    cell_w: f32,
    cell_h: f32,
    color: [f32; 4],
) {
    let cell_right = cell_x + cell_w;
    let cell_bottom = cell_y + cell_h;
    for glyph in glyphs {
        let glyph_right = glyph.position[0] + glyph.size[0];
        let glyph_bottom = glyph.position[1] + glyph.size[1];
        if glyph.position[0] < cell_right
            && glyph_right > cell_x
            && glyph.position[1] < cell_bottom
            && glyph_bottom > cell_y
        {
            glyph.color = color;
        }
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

/// Attenuate a color toward black for the SGR dim/faint attribute.
fn dim_rgba(color: [f32; 4]) -> [f32; 4] {
    const DIM_FACTOR: f32 = 0.6;
    [
        color[0] * DIM_FACTOR,
        color[1] * DIM_FACTOR,
        color[2] * DIM_FACTOR,
        color[3],
    ]
}
