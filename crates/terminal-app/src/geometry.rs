use terminal_font::FontMetrics;
use terminal_pty::PtySize;
use winit::dpi::PhysicalSize;

/// A pixel sub-rectangle of the window, used to position and size a single pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PaneRect {
    /// Whether the given physical pixel position falls inside this rectangle.
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x as f64
            && px < (self.x + self.width) as f64
            && py >= self.y as f64
            && py < (self.y + self.height) as f64
    }
}

pub fn terminal_size(pixel_size: PhysicalSize<u32>, metrics: FontMetrics) -> PtySize {
    rows_cols(pixel_size.width as f32, pixel_size.height as f32, metrics)
}

/// Convert a pane's pixel rectangle (not the whole window) into a PTY row/col size.
pub fn pane_terminal_size(rect: PaneRect, metrics: FontMetrics) -> PtySize {
    rows_cols(rect.width as f32, rect.height as f32, metrics)
}

fn rows_cols(width: f32, height: f32, metrics: FontMetrics) -> PtySize {
    let cols = (width / metrics.cell_width)
        .floor()
        .max(1.0)
        .min(u16::MAX as f32) as u16;
    let rows = (height / metrics.cell_height)
        .floor()
        .max(1.0)
        .min(u16::MAX as f32) as u16;
    PtySize { rows, cols }
}
