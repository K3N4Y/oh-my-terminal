# Modern Look — Design Spec

## Summary

Replace hardcoded terminal colors and font with a configurable system. Default theme: Nord palette + Iosevka font. Config via `~/.config/oh-my-terminal/config.toml` with fallback defaults.

## Architecture

New module `crates/terminal-app/src/config.rs` reads an optional TOML config file. The parsed `Config` struct flows into `FrameBuilder` (for palette/colors) and `FontSystem` (for font family and size).

```
config.toml --> Config struct --> FrameBuilder (palette)
                              --> FontSystem (family, size)
```

No changes to `terminal-core` (Color, Style, StyleTable, VT parser), GPU pipeline, or shaders.

## Config File Format

`~/.config/oh-my-terminal/config.toml`:

```toml
[theme]
name = "nord"

[palette]
foreground = "#D8DEE9"
background = "#2E3440"
cursor = "#81A1C1"
black = "#3B4252"
red = "#BF616A"
green = "#A3BE8C"
yellow = "#EBCB8B"
blue = "#81A1C1"
magenta = "#B48EAD"
cyan = "#88C0D0"
white = "#E5E9F0"
bright_black = "#4C566A"
bright_red = "#BF616A"
bright_green = "#A3BE8C"
bright_yellow = "#EBCB8B"
bright_blue = "#81A1C1"
bright_magenta = "#B48EAD"
bright_cyan = "#8FBCBB"
bright_white = "#ECEFF4"

[font]
family = "Iosevka"
size = 14.0
```

All keys optional — missing values fall back to the Nord defaults shown above. If the file doesn't exist, everything defaults to Nord + Iosevka 14pt.

## Data Structures

```rust
pub struct Config {
    pub palette: TerminalPalette,
    pub font: FontConfig,
}

pub struct TerminalPalette {
    pub foreground: [f32; 4],
    pub background: [f32; 4],
    pub cursor: [f32; 4],
    pub ansi_colors: [[f32; 4]; 16],
    pub cube_colors: [[f32; 4]; 216],
    pub gray_colors: [[f32; 4]; 24],
}

pub struct FontConfig {
    pub family: String,
    pub size: f32,
}
```

Hex strings (`"#D8DEE9"`) parsed to `[f32; 4]` normalized 0.0-1.0.

## Files Changed

| File | Change |
|---|---|
| `crates/terminal-app/Cargo.toml` | Add `toml = "0.8"`, `dirs = "5"` |
| `crates/terminal-app/src/config.rs` | **New** — Config module, TOML parser, Nord defaults |
| `crates/terminal-app/src/main.rs` | Instantiate `Config` at start, pass to `FontSystem` and `FrameBuilder` |
| `crates/terminal-renderer/src/frame.rs` | `FrameBuilder` holds `&TerminalPalette`; `indexed_to_rgba()` and `resolve_color()` read from palette instead of hardcoded values; cursor color from palette |
| `crates/terminal-font/src/lib.rs` | `load_default()` accepts `family: &str, size: f32`; queries fontdb for specific family with monospace fallback |

## What Does NOT Change

- `terminal-core`: `Color` enum, `Style` struct, `StyleTable`, VT parser
- GPU rendering pipeline: wgpu surface, shaders (`shader.wgsl`), atlas, instancing
- Input handling, PTY management, scrollback, runtime I/O threads

## Color Resolution Flow

`resolve_color(color, is_foreground)`:
- `Color::Default` → `palette.foreground` (fg) or `palette.background` (bg)
- `Color::Indexed(0..=15)` → `palette.ansi_colors[idx]`
- `Color::Indexed(16..=231)` → `palette.cube_colors[idx - 16]` (6x6x6 cube, computed at config load)
- `Color::Indexed(232..=255)` → `palette.gray_colors[idx - 232]` (grayscale ramp, computed at config load)
- `Color::Rgb(r,g,b)` → direct `[r/255, g/255, b/255, 1.0]`

`resolve_cell_colors()` still applies INVERSE swap and BOLD brightening on top of resolved colors.

## Font Loading

`FontSystem::load_default(family, size)`:
1. Query `fontdb` for family by name (case-insensitive)
2. If found, use that face for regular/bold/italic/bold-italic variants
3. If not found, fall back to first available monospace font
4. Print a warning to stderr when falling back

## Error Handling

- Missing config file → silent, use defaults
- Malformed TOML → print warning to stderr, use defaults
- Missing individual keys → use default for that key
- Invalid hex color → print warning, use that color's Nord default
- Font not found → print warning, use first monospace available

## Testing

- Unit tests for hex parsing (`"#D8DEE9"` → `[0.847, 0.871, 0.914, 1.0]`)
- Unit tests for config parsing with missing keys
- Manual verification: run terminal, verify Nord colors render, verify Iosevka renders
- Manual verification: delete config file, verify defaults still work
