//! Search-bar geometry, labeling, and quad generation.
//!
//! While scrollback search is active, `App` draws a small floating bar in the top-right
//! corner of the searched pane showing the query and the match counter, vim-style:
//! `/query  3/17`. The bar is emitted as *overlay* instances (drawn after the glyph
//! pass) so it covers the terminal content beneath it instead of being painted under
//! the pane's glyphs. The pure helpers — bar text, capacity fitting, and placement —
//! live here and are unit-tested without a real font; [`build_search_bar`] turns them
//! into renderer instances and is exercised through the running app (mirroring
//! `tabbar::build_tab_bar`).

use crate::geometry::PaneRect;

use terminal_font::{FontMetrics, FontSystem};
use terminal_renderer::palette::TerminalPalette;
use terminal_renderer::{BackgroundInstance, GlyphInstance};

/// Top + bottom breathing room added around the cell height to size the bar.
pub const SEARCH_BAR_VPAD: u32 = 6;

/// Gap between the bar and the pane's top/right edges, in physical pixels.
pub const SEARCH_BAR_MARGIN: u32 = 8;

/// Height of the search bar in physical pixels. Matches the tab bar's sizing rule so the
/// two pieces of chrome read consistently.
pub fn search_bar_height(metrics: &FontMetrics) -> u32 {
    metrics.cell_height.ceil() as u32 + SEARCH_BAR_VPAD
}

/// The bar's display text: the query with a vim-style `/` prompt and the 1-based match
/// counter (`0/0` when nothing matches yet).
pub fn search_bar_text(query: &str, current: usize, total: usize) -> String {
    let shown = if total == 0 { 0 } else { current + 1 };
    format!("/{query}  {shown}/{total}")
}

/// Fit `text` into `capacity_cells` character cells, keeping the *tail* when it
/// overflows (the end of the query and the counter are the informative part), with a
/// leading ellipsis marking the cut.
pub fn fit_bar_text(text: &str, capacity_cells: usize) -> String {
    if capacity_cells == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= capacity_cells {
        return text.to_string();
    }
    let mut fitted = String::from("…");
    fitted.extend(&chars[chars.len() - (capacity_cells - 1)..]);
    fitted
}

/// Where the bar sits within `pane`: anchored to the top-right corner, inset by
/// [`SEARCH_BAR_MARGIN`], and never wider than the pane allows. Returns `None` when the
/// pane is too small to show anything useful (under ~4 cells of text).
pub fn search_bar_rect(
    pane: PaneRect,
    text_cells: usize,
    metrics: &FontMetrics,
) -> Option<PaneRect> {
    let cell_w = metrics.cell_width.ceil() as u32;
    if cell_w == 0 {
        return None;
    }
    let height = search_bar_height(metrics);
    if pane.height < height + SEARCH_BAR_MARGIN || pane.width <= 2 * SEARCH_BAR_MARGIN {
        return None;
    }
    // One cell of horizontal padding on each side of the text.
    let desired = (text_cells as u32 + 2) * cell_w;
    let max_width = pane.width - 2 * SEARCH_BAR_MARGIN;
    let width = desired.min(max_width);
    if width < 4 * cell_w {
        return None;
    }
    Some(PaneRect {
        x: pane.x + pane.width - SEARCH_BAR_MARGIN - width,
        y: pane.y + SEARCH_BAR_MARGIN,
        width,
        height,
    })
}

/// Build the search-bar quads for `pane`: a solid fill plus the bar text, in absolute
/// window pixels. Returns empty vectors when the pane is too small for the bar. The
/// caller routes these into the frame's *overlay* instance lists.
pub fn build_search_bar(
    pane: PaneRect,
    query: &str,
    current: usize,
    total: usize,
    metrics: &FontMetrics,
    fonts: &mut FontSystem,
    palette: &TerminalPalette,
) -> (Vec<BackgroundInstance>, Vec<GlyphInstance>) {
    let text = search_bar_text(query, current, total);
    let Some(bar) = search_bar_rect(pane, text.chars().count(), metrics) else {
        return (Vec::new(), Vec::new());
    };

    // Opaque fill, lightened from the terminal background so it reads as chrome floating
    // above the content (the inverse of the tab bar's darkened strip, which sits outside
    // the content area).
    let mut fill = blend(palette.background, palette.foreground, 0.13);
    fill[3] = 1.0;
    let mut backgrounds = vec![BackgroundInstance {
        position: [bar.x as f32, bar.y as f32],
        size: [bar.width as f32, bar.height as f32],
        color: fill,
    }];

    // Thin underline along the bar's bottom edge in the focus color, tying the chrome to
    // the focused-match highlight in the content below.
    let accent_h = 2.0f32;
    backgrounds.push(BackgroundInstance {
        position: [bar.x as f32, bar.y as f32 + bar.height as f32 - accent_h],
        size: [bar.width as f32, accent_h],
        color: palette.search_focus,
    });

    let cell_w = metrics.cell_width.ceil() as u32;
    let capacity = (bar.width / cell_w).saturating_sub(2) as usize;
    let label = fit_bar_text(&text, capacity);

    let (atlas_w, atlas_h) = fonts.atlas_size();
    let atlas_w = atlas_w as f32;
    let atlas_h = atlas_h as f32;
    let cell_top = bar.y as f32 + (bar.height as f32 - metrics.cell_height) * 0.5;

    let mut glyphs = Vec::new();
    let mut pen_x = bar.x as f32 + metrics.cell_width;
    for ch in label.chars() {
        if ch != ' '
            && !ch.is_control()
            && let Ok(glyph) = fonts.rasterize_styled(ch, false, false)
        {
            let atlas = glyph.atlas;
            glyphs.push(GlyphInstance {
                position: [
                    pen_x + glyph.left as f32,
                    cell_top + metrics.baseline - glyph.top as f32,
                ],
                size: [atlas.width as f32, atlas.height as f32],
                uv_min: [atlas.x as f32 / atlas_w, atlas.y as f32 / atlas_h],
                uv_max: [
                    (atlas.x + atlas.width) as f32 / atlas_w,
                    (atlas.y + atlas.height) as f32 / atlas_h,
                ],
                color: palette.foreground,
            });
        }
        pen_x += metrics.cell_width;
    }

    (backgrounds, glyphs)
}

/// Linear blend of `from` toward `to` by `t` (0..1) on RGB, keeping `from`'s alpha.
fn blend(from: [f32; 4], to: [f32; 4], t: f32) -> [f32; 4] {
    [
        from[0] + (to[0] - from[0]) * t,
        from[1] + (to[1] - from[1]) * t,
        from[2] + (to[2] - from[2]) * t,
        from[3],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics() -> FontMetrics {
        FontMetrics {
            cell_width: 8.0,
            cell_height: 16.0,
            baseline: 12.0,
        }
    }

    fn pane(width: u32, height: u32) -> PaneRect {
        PaneRect {
            x: 100,
            y: 50,
            width,
            height,
        }
    }

    #[test]
    fn bar_text_formats_counter_one_based() {
        assert_eq!(search_bar_text("foo", 2, 17), "/foo  3/17");
    }

    #[test]
    fn bar_text_empty_results_show_zero() {
        assert_eq!(search_bar_text("foo", 0, 0), "/foo  0/0");
        // The prompt alone, before any typing.
        assert_eq!(search_bar_text("", 0, 0), "/  0/0");
    }

    #[test]
    fn fit_bar_text_keeps_short_text() {
        assert_eq!(fit_bar_text("/abc  1/2", 20), "/abc  1/2");
    }

    #[test]
    fn fit_bar_text_keeps_tail_on_overflow() {
        // The counter at the tail survives; the cut is marked with a leading ellipsis.
        let fitted = fit_bar_text("/averylongquery  3/17", 10);
        assert_eq!(fitted.chars().count(), 10);
        assert_eq!(fitted, "…ery  3/17");
    }

    #[test]
    fn fit_bar_text_zero_capacity_is_empty() {
        assert_eq!(fit_bar_text("/abc", 0), "");
    }

    #[test]
    fn bar_rect_anchors_top_right() {
        let m = metrics();
        // Text of 10 cells -> desired width (10 + 2) * 8 = 96.
        let bar = search_bar_rect(pane(800, 600), 10, &m).unwrap();
        assert_eq!(bar.width, 96);
        assert_eq!(bar.height, search_bar_height(&m));
        assert_eq!(bar.x + bar.width + SEARCH_BAR_MARGIN, 100 + 800);
        assert_eq!(bar.y, 50 + SEARCH_BAR_MARGIN);
    }

    #[test]
    fn bar_rect_clamps_to_pane_width() {
        let m = metrics();
        // Pane fits at most 200 - 16 = 184 px of bar.
        let bar = search_bar_rect(pane(200, 600), 100, &m).unwrap();
        assert_eq!(bar.width, 200 - 2 * SEARCH_BAR_MARGIN);
    }

    #[test]
    fn bar_rect_rejects_tiny_panes() {
        let m = metrics();
        assert!(search_bar_rect(pane(40, 600), 10, &m).is_none());
        assert!(search_bar_rect(pane(800, 20), 10, &m).is_none());
    }
}
