//! Tab-bar geometry, labeling, and quad generation.
//!
//! When more than one [`Tab`](crate::tab::Tab) is open, `App` draws a solid strip across the top
//! of the window with one labeled segment per tab and the active tab visually distinct. The pure
//! layout helpers — bar height, equal-width segment tiling, and label fitting — live here and are
//! unit-tested without a real font. [`build_tab_bar`] turns those into renderer instances and is
//! the only piece that touches the rasterizer, so it is exercised through the running app rather
//! than in a unit test (a `FontSystem` loads a system font and can't be built side-effect-free).

use crate::geometry::PaneRect;

use terminal_font::{FontMetrics, FontSystem};
use terminal_renderer::palette::TerminalPalette;
use terminal_renderer::{BackgroundInstance, GlyphInstance};

/// Top + bottom breathing room added around the cell height to size the bar.
pub const TAB_BAR_VPAD: u32 = 6;

/// Height of the tab bar in physical pixels. Scales with DPI because `cell_height` is physical px.
pub fn tab_bar_height(metrics: &FontMetrics) -> u32 {
    metrics.cell_height.ceil() as u32 + TAB_BAR_VPAD
}

/// `count` equal-width `(x, segment_width)` spans tiling `[0, width)`. The last segment absorbs
/// the rounding remainder so the spans exactly cover `width`. Empty when `count == 0`.
pub fn tab_segments(width: u32, count: usize) -> Vec<(u32, u32)> {
    if count == 0 {
        return Vec::new();
    }
    let base = width / count as u32;
    let mut segments = Vec::with_capacity(count);
    let mut x = 0;
    for i in 0..count {
        // The final segment runs to `width`, soaking up any remainder from integer division.
        let seg_width = if i == count - 1 { width - x } else { base };
        segments.push((x, seg_width));
        x += seg_width;
    }
    segments
}

/// The index of the segment containing horizontal position `x`, using the same tiling as
/// [`tab_segments`] so hit-testing matches what's drawn. Segments are half-open `[x, x + width)`
/// like [`PaneRect::contains`], so a boundary pixel belongs to the segment it starts. Returns
/// `None` when `count == 0` or `x` is past the bar's right edge (`x >= width`).
pub fn segment_at(width: u32, count: usize, x: u32) -> Option<usize> {
    if count == 0 || x >= width {
        return None;
    }
    // Walk the same spans `tab_segments` produces; the last absorbs the remainder, so `x < width`
    // always lands in a segment.
    tab_segments(width, count)
        .iter()
        .position(|&(seg_x, seg_w)| x >= seg_x && x < seg_x + seg_w)
}

/// The label to draw for `title` given a per-segment capacity in character cells. Returns the
/// title unchanged when it fits; otherwise truncates to `capacity_cells - 1` chars plus an
/// ellipsis. Operates on `char`s, so multi-byte titles truncate cleanly.
pub fn fit_label(title: &str, capacity_cells: usize) -> String {
    if capacity_cells == 0 {
        return String::new();
    }
    let char_count = title.chars().count();
    if char_count <= capacity_cells {
        return title.to_string();
    }
    let mut label: String = title.chars().take(capacity_cells - 1).collect();
    label.push('…');
    label
}

/// Build the tab-bar quads. `tabs` is each tab's `(title, is_active)` in display order. Emits, in
/// draw order (later quads layer on top): a full-bar fill, a distinct fill behind the active
/// segment, then the per-segment labels. All coordinates are absolute window pixels.
pub fn build_tab_bar(
    bar: PaneRect,
    tabs: &[(&str, bool)],
    metrics: &FontMetrics,
    fonts: &mut FontSystem,
    palette: &TerminalPalette,
) -> (Vec<BackgroundInstance>, Vec<GlyphInstance>) {
    let mut backgrounds = Vec::new();
    let mut glyphs = Vec::new();

    // 1. Full-bar fill: the palette background darkened slightly so the strip reads as chrome
    //    distinct from the panes below.
    backgrounds.push(BackgroundInstance {
        position: [bar.x as f32, bar.y as f32],
        size: [bar.width as f32, bar.height as f32],
        color: scale_rgb(palette.background, 0.85),
    });

    let segments = tab_segments(bar.width, tabs.len());
    let (atlas_w, atlas_h) = fonts.atlas_size();
    let atlas_w = atlas_w as f32;
    let atlas_h = atlas_h as f32;

    // Baseline so glyphs sit vertically centered within the bar.
    let cell_top = bar.y as f32 + (bar.height as f32 - metrics.cell_height) * 0.5;

    for (&(seg_x, seg_w), &(title, is_active)) in segments.iter().zip(tabs.iter()) {
        let seg_x_px = bar.x as f32 + seg_x as f32;

        // 2. Active segment fill: blend the background toward the foreground for a lighter tint.
        if is_active {
            backgrounds.push(BackgroundInstance {
                position: [seg_x_px, bar.y as f32],
                size: [seg_w as f32, bar.height as f32],
                color: blend(palette.background, palette.foreground, 0.13),
            });
        }

        // 3. Label. Leave ~1 cell of left padding; the usable inner width caps the capacity so
        //    `fit_label` never lets a glyph spill past the segment's right edge.
        let pad = metrics.cell_width;
        let inner = (seg_w as f32 - pad).max(0.0);
        let capacity = (inner / metrics.cell_width) as usize;
        let label = fit_label(title, capacity);

        let color = if is_active {
            palette.foreground
        } else {
            scale_rgb(palette.foreground, 0.6)
        };

        let mut pen_x = seg_x_px + pad;
        for ch in label.chars() {
            if ch != ' '
                && !ch.is_control()
                && let Ok(glyph) = fonts.rasterize_styled(ch, false, false)
            {
                let atlas = glyph.atlas;
                let x = pen_x + glyph.left as f32;
                let y = cell_top + metrics.baseline - glyph.top as f32;
                glyphs.push(GlyphInstance {
                    position: [x, y],
                    size: [atlas.width as f32, atlas.height as f32],
                    uv_min: [atlas.x as f32 / atlas_w, atlas.y as f32 / atlas_h],
                    uv_max: [
                        (atlas.x + atlas.width) as f32 / atlas_w,
                        (atlas.y + atlas.height) as f32 / atlas_h,
                    ],
                    color,
                });
            }
            pen_x += metrics.cell_width;
        }
    }

    (backgrounds, glyphs)
}

/// Multiply the RGB channels by `factor`, leaving alpha untouched.
///
/// Does NOT clamp: callers must keep `factor <= 1.0` to stay in gamut.
fn scale_rgb(color: [f32; 4], factor: f32) -> [f32; 4] {
    [
        color[0] * factor,
        color[1] * factor,
        color[2] * factor,
        color[3],
    ]
}

/// Linear blend of `from` toward `to` by `t` (0..1) on RGB, keeping `from`'s alpha.
///
/// Does NOT clamp: callers must keep `t` in `0..=1` to stay in gamut.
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

    #[test]
    fn tab_bar_height_adds_vpad_to_ceiled_cell_height() {
        let m = metrics();
        assert_eq!(tab_bar_height(&m), 16 + TAB_BAR_VPAD);

        // Fractional cell heights round up before the pad is added.
        let frac = FontMetrics {
            cell_height: 16.2,
            ..m
        };
        assert_eq!(tab_bar_height(&frac), 17 + TAB_BAR_VPAD);
    }

    #[test]
    fn tab_segments_empty_for_zero_count() {
        assert!(tab_segments(100, 0).is_empty());
    }

    #[test]
    fn tab_segments_tile_contiguously_and_cover_width() {
        // 100 / 3 = 33 base; the last segment absorbs the remainder (34).
        let segs = tab_segments(100, 3);
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0], (0, 33));
        assert_eq!(segs[1], (33, 33));
        assert_eq!(segs[2], (66, 34));

        // Contiguous: each segment starts where the previous ends.
        for w in segs.windows(2) {
            assert_eq!(w[0].0 + w[0].1, w[1].0);
        }
        // Exact coverage.
        assert_eq!(segs.iter().map(|s| s.1).sum::<u32>(), 100);
    }

    #[test]
    fn tab_segments_divide_evenly() {
        let segs = tab_segments(120, 4);
        assert_eq!(segs, vec![(0, 30), (30, 30), (60, 30), (90, 30)]);
    }

    #[test]
    fn segment_at_finds_the_segment_for_an_interior_click() {
        // Mirrors `tab_segments(100, 3)` -> (0,33), (33,33), (66,34).
        assert_eq!(segment_at(100, 3, 10), Some(0));
        assert_eq!(segment_at(100, 3, 40), Some(1));
        assert_eq!(segment_at(100, 3, 80), Some(2));
    }

    #[test]
    fn segment_at_boundary_belongs_to_the_segment_it_starts() {
        // Half-open `[x, x + width)`: the first pixel of a segment maps to that segment, while
        // the last pixel of the previous one still maps to the previous.
        assert_eq!(segment_at(100, 3, 0), Some(0));
        assert_eq!(segment_at(100, 3, 32), Some(0));
        assert_eq!(segment_at(100, 3, 33), Some(1));
        assert_eq!(segment_at(100, 3, 65), Some(1));
        assert_eq!(segment_at(100, 3, 66), Some(2));
        // Last in-range pixel still hits the final segment.
        assert_eq!(segment_at(100, 3, 99), Some(2));
    }

    #[test]
    fn segment_at_out_of_range_is_none() {
        // At or past `width`.
        assert_eq!(segment_at(100, 3, 100), None);
        assert_eq!(segment_at(100, 3, 200), None);
        // No tabs -> no segment.
        assert_eq!(segment_at(100, 0, 10), None);
    }

    #[test]
    fn segment_at_matches_tab_segments_across_the_whole_width() {
        // Draw and hit-test must never disagree: every pixel maps to the span that contains it.
        let width = 100;
        let count = 7;
        let segs = tab_segments(width, count);
        for x in 0..width {
            let expected = segs
                .iter()
                .position(|&(sx, sw)| x >= sx && x < sx + sw)
                .unwrap();
            assert_eq!(segment_at(width, count, x), Some(expected), "x = {x}");
        }
    }

    #[test]
    fn fit_label_keeps_short_and_exact_titles() {
        assert_eq!(fit_label("zsh", 8), "zsh");
        assert_eq!(fit_label("exactlyok", 9), "exactlyok");
    }

    #[test]
    fn fit_label_truncates_with_ellipsis() {
        let label = fit_label("a very long tab title", 6);
        assert_eq!(label.chars().count(), 6);
        assert_eq!(label, "a ver…");
    }

    #[test]
    fn fit_label_zero_capacity_is_empty() {
        assert_eq!(fit_label("anything", 0), "");
    }

    #[test]
    fn fit_label_counts_chars_not_bytes() {
        // Five multi-byte chars; capacity 3 -> two kept + ellipsis.
        let label = fit_label("ééééé", 3);
        assert_eq!(label.chars().count(), 3);
        assert_eq!(label, "éé…");
    }
}
