use terminal_font::FontMetrics;
use terminal_pty::PtySize;
use winit::dpi::PhysicalSize;

pub fn terminal_size(pixel_size: PhysicalSize<u32>, metrics: FontMetrics) -> PtySize {
    let cols = (pixel_size.width as f32 / metrics.cell_width)
        .floor()
        .max(1.0)
        .min(u16::MAX as f32) as u16;
    let rows = (pixel_size.height as f32 / metrics.cell_height)
        .floor()
        .max(1.0)
        .min(u16::MAX as f32) as u16;
    PtySize { rows, cols }
}
