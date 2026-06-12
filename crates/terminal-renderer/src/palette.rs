/// 256-color terminal palette: 16 ANSI + 216 cube + 24 grayscale.
/// All colors stored as normalized [r, g, b, a] with alpha=1.0.
#[derive(Clone, Debug)]
pub struct TerminalPalette {
    pub foreground: [f32; 4],
    pub background: [f32; 4],
    pub cursor: [f32; 4],
    /// Translucent overlay drawn over selected cells. Its alpha (< 1.0) lets the cell
    /// background and glyph show through, so it reads as a tint rather than a fill.
    pub selection: [f32; 4],
    /// Translucent overlay drawn over every search match (same layering as `selection`).
    pub search_match: [f32; 4],
    /// Stronger overlay for the focused search match, so it stands out from the rest.
    pub search_focus: [f32; 4],
    pub ansi_colors: [[f32; 4]; 16],
    pub cube_colors: [[f32; 4]; 216],
    pub gray_colors: [[f32; 4]; 24],
}

impl TerminalPalette {
    /// Build the full palette: 16 ANSI from provided hex values,
    /// 216-color cube and 24-level grayscale computed with standard xterm formulas.
    /// Default selection overlay: Nord "polar night" (#4C566A) at 50% alpha.
    pub const DEFAULT_SELECTION: [f32; 4] = [76.0 / 255.0, 86.0 / 255.0, 106.0 / 255.0, 0.5];

    /// Default search-match overlay: Nord yellow (#EBCB8B) at 35% alpha.
    pub const DEFAULT_SEARCH_MATCH: [f32; 4] = [235.0 / 255.0, 203.0 / 255.0, 139.0 / 255.0, 0.35];

    /// Default focused-match overlay: Nord orange (#D08770) at 60% alpha.
    pub const DEFAULT_SEARCH_FOCUS: [f32; 4] = [208.0 / 255.0, 135.0 / 255.0, 112.0 / 255.0, 0.6];

    pub fn new(
        foreground: [f32; 4],
        background: [f32; 4],
        cursor: [f32; 4],
        ansi_hex: &[&str; 16],
    ) -> Self {
        let mut ansi_colors = [[0.0f32; 4]; 16];
        for (i, hex) in ansi_hex.iter().enumerate() {
            ansi_colors[i] = hex_to_rgba(hex);
        }

        let mut cube_colors = [[0.0f32; 4]; 216];
        for r in 0..6u8 {
            for g in 0..6u8 {
                for b in 0..6u8 {
                    let idx = (r * 36 + g * 6 + b) as usize;
                    let to_val = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
                    let rf = to_val(r) as f32 / 255.0;
                    let gf = to_val(g) as f32 / 255.0;
                    let bf = to_val(b) as f32 / 255.0;
                    cube_colors[idx] = [rf, gf, bf, 1.0];
                }
            }
        }

        let mut gray_colors = [[0.0f32; 4]; 24];
        for i in 0..24u8 {
            let v = 8 + 10 * i;
            let vf = v as f32 / 255.0;
            gray_colors[i as usize] = [vf, vf, vf, 1.0];
        }

        Self {
            foreground,
            background,
            cursor,
            selection: Self::DEFAULT_SELECTION,
            search_match: Self::DEFAULT_SEARCH_MATCH,
            search_focus: Self::DEFAULT_SEARCH_FOCUS,
            ansi_colors,
            cube_colors,
            gray_colors,
        }
    }

    /// Nord theme defaults. Returns the full TerminalPalette.
    pub fn nord() -> Self {
        Self::new(
            hex_to_rgba("#D8DEE9"), // foreground
            hex_to_rgba("#2E3440"), // background
            hex_to_rgba("#81A1C1"), // cursor
            &[
                "#3B4252", // black
                "#BF616A", // red
                "#A3BE8C", // green
                "#EBCB8B", // yellow
                "#81A1C1", // blue
                "#B48EAD", // magenta
                "#88C0D0", // cyan
                "#E5E9F0", // white
                "#4C566A", // bright black
                "#BF616A", // bright red
                "#A3BE8C", // bright green
                "#EBCB8B", // bright yellow
                "#81A1C1", // bright blue
                "#B48EAD", // bright magenta
                "#8FBCBB", // bright cyan
                "#ECEFF4", // bright white
            ],
        )
    }
}

/// Parse a hex color like "#D8DEE9" into normalized [r, g, b, 1.0].
fn hex_to_rgba(hex: &str) -> [f32; 4] {
    let hex = hex.trim_start_matches('#');
    let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
    let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
    let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}
