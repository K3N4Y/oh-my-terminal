use crate::config::PaneChromeConfig;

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

    /// Return this rectangle inset by `inset` physical pixels on each side.
    pub fn inset(self, inset: u32) -> Self {
        let doubled = inset.saturating_mul(2);
        Self {
            x: self.x.saturating_add(inset),
            y: self.y.saturating_add(inset),
            width: self.width.saturating_sub(doubled),
            height: self.height.saturating_sub(doubled),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneRects {
    pub outer: PaneRect,
    pub content: PaneRect,
}

pub fn pane_content_rect(outer: PaneRect, chrome: &PaneChromeConfig) -> PaneRect {
    let inset = chrome.border_width.ceil() as u32 + 3;
    outer.inset(inset)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PaneChromeConfig;

    #[test]
    fn pane_rect_inset_shrinks_rect() {
        let rect = PaneRect {
            x: 10,
            y: 20,
            width: 100,
            height: 50,
        };

        assert_eq!(
            rect.inset(4),
            PaneRect {
                x: 14,
                y: 24,
                width: 92,
                height: 42,
            }
        );
    }

    #[test]
    fn pane_rect_inset_saturates_tiny_rect() {
        let rect = PaneRect {
            x: 0,
            y: 0,
            width: 3,
            height: 3,
        };

        assert_eq!(
            rect.inset(4),
            PaneRect {
                x: 4,
                y: 4,
                width: 0,
                height: 0,
            }
        );
    }

    #[test]
    fn pane_content_rect_uses_border_plus_padding() {
        let chrome = PaneChromeConfig::default();
        let outer = PaneRect {
            x: 0,
            y: 0,
            width: 80,
            height: 40,
        };

        assert_eq!(
            pane_content_rect(outer, &chrome),
            PaneRect {
                x: 4,
                y: 4,
                width: 72,
                height: 32,
            }
        );
    }
}
