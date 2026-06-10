# Window Blur and Rounded Pane Chrome Design

## Overview

Add a polished “glass terminal” visual theme as the default look for Oh My Terminal. The window should request blur/transparency where the platform supports it, while split panes should look like separated rounded panels with subtle borders. Focus should be visible through a brighter white translucent border around the active pane.

This is a visual-system change, not a terminal parser change. The PTY, VT parser, scrollback, selection semantics, and glyph atlas should remain unchanged. The feature should be configurable, enabled by default, and graceful when platform blur is unavailable.

## Goals

1. Enable window blur as part of the default theme when supported by the compositor/window system.
2. Keep blur configurable and enabled by default.
3. Render every split pane with rounded corners.
4. Render every split pane with a subtle inactive border.
5. Render the focused split pane with a brighter white translucent border.
6. Preserve the existing compact terminal feel with a subtle `6px` pane gap.
7. Ensure terminal text, cursor, selection, and mouse coordinates use the pane content area and do not sit underneath the chrome border.
8. Keep the application usable when blur is not supported.

## Non-goals

- Do not implement animated focus transitions. Terminal focus changes should be instant.
- Do not change VT parsing, terminal grid behavior, scrollback storage, or style-table behavior.
- Do not require compositor-specific blur support for the app to launch.
- Do not introduce platform-specific hard failures if blur setup fails.
- Do not redesign the color palette system beyond adding chrome/window config.

## User-facing Behavior

With no config file, Oh My Terminal should launch with the new main theme:

- Window blur requested best-effort.
- Window/background opacity around `0.88`.
- Split panes separated by `6px`.
- Pane corner radius `10px`.
- Pane border width `1px`.
- Inactive pane border: white at alpha `0.12`.
- Focused pane border: white at alpha `0.45`.

When multiple panes exist, all panes should have a border. The active pane should be visually distinguishable by its focused border. When only one pane exists, it should still render as a rounded panel so the default theme is consistent.

If blur is unsupported, the app should still render the translucent rounded panel theme over the configured clear color.

## Configuration

Extend `crates/terminal-app/src/config.rs` with window and pane chrome configuration.

Example `~/.config/oh-my-terminal/config.toml`:

```toml
[window]
blur = true
opacity = 0.88

[panes]
gap = 6
radius = 10
border_width = 1

[panes.border]
inactive = "#FFFFFF"
inactive_alpha = 0.12
focused = "#FFFFFF"
focused_alpha = 0.45
```

All keys are optional. Missing keys fall back to defaults.

### Config structs

```rust
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub palette: TerminalPalette,
    pub font_family: String,
    pub font_size: f32,
    pub window: WindowChromeConfig,
    pub panes: PaneChromeConfig,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowChromeConfig {
    pub blur: bool,
    pub opacity: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaneChromeConfig {
    pub gap: u32,
    pub radius: f32,
    pub border_width: f32,
    pub inactive_border: [f32; 4],
    pub focused_border: [f32; 4],
}
```

### Defaults

```rust
impl Default for WindowChromeConfig {
    fn default() -> Self {
        Self {
            blur: true,
            opacity: 0.88,
        }
    }
}

impl Default for PaneChromeConfig {
    fn default() -> Self {
        Self {
            gap: 6,
            radius: 10.0,
            border_width: 1.0,
            inactive_border: [1.0, 1.0, 1.0, 0.12],
            focused_border: [1.0, 1.0, 1.0, 0.45],
        }
    }
}
```

### Parsing rules

- `window.blur`: boolean, default `true`.
- `window.opacity`: finite float in `0.0..=1.0`, default `0.88`.
- `panes.gap`: integer in `0..=64`, default `6`.
- `panes.radius`: finite float in `0.0..=64.0`, default `10.0`.
- `panes.border_width`: finite float in `0.0..=8.0`, default `1.0`.
- `panes.border.inactive`: hex RGB string, default `#FFFFFF`.
- `panes.border.inactive_alpha`: finite float in `0.0..=1.0`, default `0.12`.
- `panes.border.focused`: hex RGB string, default `#FFFFFF`.
- `panes.border.focused_alpha`: finite float in `0.0..=1.0`, default `0.45`.

Invalid values should fall back individually and emit a warning, matching the current palette parsing behavior.

## Architecture

### Current state

`crates/terminal-app/src/main.rs` currently uses:

- `const PANE_GAP: u32 = 6` for layout spacing.
- `push_border()` to draw a focused border using four rectangular `BackgroundInstance` quads.
- Pane rectangles directly as both visual panel bounds and terminal content bounds.

That approach cannot produce rounded borders and risks painting borders over terminal content.

### Target state

Introduce a dedicated pane chrome render path in `terminal-renderer` and a content-rect calculation in `terminal-app`.

High-level frame composition:

```text
Window clear color / transparent surface
    ↓
Panel chrome instances: rounded fill + rounded border
    ↓
Terminal cell backgrounds
    ↓
Cursor background
    ↓
Glyphs
```

Pane layout should distinguish between:

- `outer_rect`: full rounded panel bounds, used for chrome and focus hit testing.
- `content_rect`: inset terminal bounds, used for grid sizing, rendering terminal content, selection, and mouse coordinate conversion.

## Renderer Design

### New instance type

Add to `crates/terminal-renderer/src/frame.rs`:

```rust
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
```

Update `PreparedFrame`:

```rust
#[derive(Clone, Debug, Default)]
pub struct PreparedFrame {
    pub panel_chrome: Vec<PanelChromeInstance>,
    pub backgrounds: Vec<BackgroundInstance>,
    pub cursor: Option<BackgroundInstance>,
    pub glyphs: Vec<GlyphInstance>,
}
```

### WGSL rounded rectangle shader

Add a panel chrome vertex/fragment pair to `crates/terminal-renderer/src/shader.wgsl`.

The fragment shader should use a signed-distance rounded-rectangle function. The instance draws a quad covering the panel bounds; alpha is computed from distance to the rounded rect.

Conceptual shader behavior:

```wgsl
fn rounded_rect_sdf(local: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let q = abs(local) - half_size + vec2<f32>(radius);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}
```

Fragment rules:

- Outside rounded rect: alpha `0`.
- Inside fill: use `fill_color`.
- Border band: mix/overlay `border_color` where distance is within `border_width` of the edge.
- Use a `1px` antialias band via `smoothstep` or equivalent.
- Convert RGB from sRGB to linear before output, consistent with existing background/glyph fragments.

### GPU pipeline

Update `crates/terminal-renderer/src/gpu.rs`:

- Add a `panel_chrome_pipeline`.
- Add a `panel_chrome_instance_buffer`.
- Add `ensure_panel_chrome_capacity()`.
- Upload `frame.panel_chrome` before rendering.
- Draw panel chrome before `backgrounds`.

Render order inside `Renderer::render()`:

```rust
// 1. Begin pass with clear color.
// 2. Draw frame.panel_chrome using panel_chrome_pipeline.
// 3. Draw frame.backgrounds + optional cursor using bg_pipeline.
// 4. Draw frame.glyphs using glyph_pipeline.
```

`Renderer::new(window, size, clear_color)` should continue to accept clear color. The clear color alpha should come from `config.window.opacity` or a derived background clear color.

## App Design

### Pane rect model

Add helper types/functions in `crates/terminal-app/src/geometry.rs` or a new focused module if preferred:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneRects {
    pub outer: PaneRect,
    pub content: PaneRect,
}

pub fn pane_content_rect(outer: PaneRect, chrome: &PaneChromeConfig) -> PaneRect {
    let inset = chrome.border_width.ceil() as u32 + 3;
    outer.inset(inset)
}
```

Add an inset method to `PaneRect`:

```rust
impl PaneRect {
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
```

The exact inset default is `border_width.ceil() + 3px`, so a `1px` border produces a `4px` content inset.

### Pane struct

Update `crates/terminal-app/src/pane.rs` so each pane can track outer and content rectangles.

Preferred shape:

```rust
pub struct Pane {
    pub id: PaneId,
    pub outer_rect: PaneRect,
    pub content_rect: PaneRect,
    // existing fields
}
```

If minimizing changes, keep `rect` as the content rect and add:

```rust
pub outer_rect: PaneRect,
```

But the spec preference is explicit names to avoid ambiguity.

### Layout flow

In `App::recompute_layout()`:

1. Read `config.panes.gap` instead of `PANE_GAP`.
2. Compute outer rects via `layout.compute_rects(area, config.panes.gap)`.
3. Compute content rects via `pane_content_rect(outer, &config.panes)`.
4. Store both on the pane.
5. Use `content_rect` for `pane_terminal_size(content_rect, metrics)`.

In `App::split_active()`:

- Use `config.panes.gap` instead of the constant.
- Spawn placeholder pane as today, then let `recompute_layout()` assign true outer/content rects.

### Rendering flow

In redraw handling in `crates/terminal-app/src/main.rs`:

1. Before terminal backgrounds/glyphs, push one `PanelChromeInstance` per pane into `combined.panel_chrome`.
2. Use `pane.outer_rect` for panel position and size.
3. Use `config.panes.radius` and `config.panes.border_width`.
4. Use `config.panes.focused_border` for the active pane, otherwise `config.panes.inactive_border`.
5. Use a translucent fill based on `config.palette.background` and `config.window.opacity`.
6. Offset terminal backgrounds/glyphs by `pane.content_rect.x/y`, not outer rect.
7. Remove `push_border()` and `BORDER_THICKNESS` once panel chrome replaces it.

Example panel fill construction:

```rust
let mut fill = config.palette.background;
fill[3] = config.window.opacity;
```

### Input flow

Hit testing should continue to be forgiving:

- `pane_index_at()` should use `outer_rect` so clicking in the panel padding/focus ring still focuses the pane.
- Mouse cell conversion should use `content_rect` so terminal coordinates are correct.
- Selection drag anchoring should use `content_rect`.
- PTY mouse reporting should use `content_rect`.

This ensures the chrome area is clickable/focusable without corrupting terminal row/column coordinates.

## Window Blur Design

Add `crates/terminal-app/src/window_chrome.rs`:

```rust
use crate::config::WindowChromeConfig;

pub fn apply_window_chrome(window: &winit::window::Window, config: &WindowChromeConfig) {
    if !config.blur {
        return;
    }

    // Best-effort platform blur/transparency request.
    // If unsupported, log at debug level and continue.
}
```

### Behavior requirements

- Call after creating the `winit::window::Window` and before/around renderer initialization.
- If blur succeeds, continue normally.
- If blur is unsupported or errors, continue normally and log `debug`.
- If `window.blur = false`, do not request blur.
- Window opacity/panel fill should still be applied whether blur succeeds or fails.

### Platform policy

The first implementation may be best-effort and conservative:

- Use stable `winit` APIs if available.
- If platform APIs require extra crates or unsafe platform calls, isolate them in `window_chrome.rs`.
- Gate platform-specific code with `#[cfg(...)]`.
- Keep unsupported platforms as no-op.

The spec intentionally treats blur as enhancement, not a correctness requirement, because Linux blur support depends on compositor and session type.

## File Changes

### `crates/terminal-app/src/config.rs`

- Add `WindowChromeConfig`.
- Add `PaneChromeConfig`.
- Add fields to `Config`.
- Parse `[window]`, `[panes]`, and `[panes.border]`.
- Add tests for defaults, overrides, and invalid fallback behavior.

### `crates/terminal-app/src/geometry.rs`

- Add `PaneRect::inset()`.
- Add `PaneRects` or equivalent helper.
- Add tests for inset behavior with normal and tiny rects.

### `crates/terminal-app/src/pane.rs`

- Store outer/content rects explicitly.
- Ensure existing pane construction works with placeholder rects.

### `crates/terminal-app/src/main.rs`

- Replace `PANE_GAP` with `config.panes.gap`.
- Replace focused `push_border()` rendering with `PanelChromeInstance` generation for every pane.
- Offset terminal content by `content_rect`.
- Use `outer_rect` for focus hit testing.
- Use `content_rect` for terminal mouse coordinates.
- Call `window_chrome::apply_window_chrome()` after window creation.
- Remove `push_border()` and `BORDER_THICKNESS` if unused.

### `crates/terminal-app/src/window_chrome.rs`

- New module for best-effort blur application.
- No-op gracefully on unsupported platforms.

### `crates/terminal-renderer/src/frame.rs`

- Add `PanelChromeInstance`.
- Add `panel_chrome` to `PreparedFrame`.

### `crates/terminal-renderer/src/gpu.rs`

- Add panel chrome pipeline and buffer.
- Upload/draw panel chrome before terminal backgrounds.
- Add capacity management for panel instances.

### `crates/terminal-renderer/src/shader.wgsl`

- Add rounded panel vertex and fragment shader functions.

### `crates/terminal-renderer/src/lib.rs`

- Re-export `PanelChromeInstance`.

## Tests

### Config tests

Add tests in `crates/terminal-app/src/config.rs`:

1. `defaults_include_window_and_pane_chrome`
   - `window.blur == true`
   - `window.opacity == 0.88`
   - `panes.gap == 6`
   - `panes.radius == 10.0`
   - `panes.border_width == 1.0`
   - inactive border alpha `0.12`
   - focused border alpha `0.45`

2. `parse_window_and_pane_chrome`
   - verifies all config keys override defaults.

3. `invalid_chrome_values_fall_back_individually`
   - invalid opacity/gap/radius/border width/alpha values fall back without affecting valid sibling values.

### Geometry tests

Add tests in `crates/terminal-app/src/geometry.rs`:

1. `pane_rect_inset_shrinks_rect`
   - `PaneRect { x: 10, y: 20, width: 100, height: 50 }.inset(4)` returns `x=14, y=24, width=92, height=42`.

2. `pane_rect_inset_saturates_tiny_rect`
   - `PaneRect { x: 0, y: 0, width: 3, height: 3 }.inset(4)` returns width/height `0` and does not underflow.

3. `pane_content_rect_uses_border_plus_padding`
   - with `border_width = 1.0`, inset is `4px`.

### Renderer tests

Add tests in `crates/terminal-renderer/tests/frame.rs` or existing frame tests:

1. `prepared_frame_defaults_with_empty_panel_chrome`
   - default frame has no panel instances.

2. `panel_chrome_instance_is_pod_layout_safe`
   - compile-time bytemuck usage ensures instance can be uploaded.

### Manual visual verification

Run:

```bash
cargo run -p terminal-app
```

Verify:

- Single-pane window shows rounded panel with subtle border.
- Split panes have visible `6px` separation.
- Active pane has brighter white translucent border.
- Inactive pane borders remain subtle.
- Text is not painted under the border.
- Clicking the padding/border focuses the pane.
- Mouse selection and mouse reporting use correct cell coordinates.
- App still launches if blur is unsupported.

## Verification Commands

Before considering implementation complete, run:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench --workspace --no-run
```

## Acceptance Criteria

- [ ] `Config::default()` enables blur and pane chrome with the approved defaults.
- [ ] `[window]`, `[panes]`, and `[panes.border]` parse from TOML.
- [ ] Invalid chrome config values fall back individually.
- [ ] Pane layout uses configurable gap instead of hard-coded `PANE_GAP`.
- [ ] Each pane has an outer rect for chrome and content rect for terminal rendering/input.
- [ ] Renderer supports rounded panel chrome instances.
- [ ] Panel chrome renders before terminal backgrounds/glyphs.
- [ ] All panes render a subtle inactive border.
- [ ] Active pane renders a brighter white translucent border.
- [ ] Terminal content is inset enough to avoid overlap with border/radius.
- [ ] Window blur is requested only when enabled and fails gracefully.
- [ ] Mouse hit testing remains correct: outer rect for focus, content rect for cell coordinates.
- [ ] Existing workspace tests pass.

## Risks and Mitigations

### Blur support varies across Linux environments

Mitigation: Treat blur as best-effort. Keep no-op fallback and debug logging. The pane chrome/translucent theme remains the primary visual surface even without compositor blur.

### Rounded shader may introduce subtle edge artifacts

Mitigation: Use SDF with a 1px antialias band. Keep border/fill in one shader to avoid seams between separate quads.

### Content inset can reduce terminal cells

Mitigation: Use subtle default inset (`4px`) and preserve compact `6px` pane gap. This trades a few pixels for avoiding visual overlap.

### Input coordinates may regress

Mitigation: Explicitly separate outer hit testing from content cell conversion and add geometry tests for inset behavior.

## Implementation Notes

- Prefer no animation for focus changes.
- Keep the panel shader minimal: one quad per pane.
- Do not use the existing `BackgroundInstance` for rounded borders; it only supports rectangles.
- Keep platform blur code isolated from app state and renderer logic.
- If `window.opacity` is `1.0`, the app should still render rounded borders; blur may be visually less noticeable but should not error.
