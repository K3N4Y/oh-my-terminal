# Window Blur and Rounded Pane Chrome Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement the approved glass-terminal theme with best-effort window blur and rounded, separated, focus-aware split pane chrome.

**Architecture:** Add configurable window/pane chrome to `terminal-app`, split each pane into `outer_rect` for chrome/focus hit testing and `content_rect` for terminal rendering/input, and add a dedicated `PanelChromeInstance` render path in `terminal-renderer`. The renderer draws rounded panel chrome before terminal backgrounds and glyphs; blur is requested through isolated `winit` window APIs and remains best-effort.

**Tech Stack:** Rust 2024, winit 0.30, wgpu 29, WGSL, bytemuck, toml.

---

## File Structure

- `crates/terminal-app/src/config.rs` — parse/default `[window]`, `[panes]`, and `[panes.border]` config.
- `crates/terminal-app/src/geometry.rs` — add `PaneRect::inset`, `PaneRects`, and `pane_content_rect`.
- `crates/terminal-app/src/pane.rs` — store `outer_rect` and `content_rect` explicitly on each pane.
- `crates/terminal-app/src/window_chrome.rs` — isolate best-effort transparent/blur window side effects.
- `crates/terminal-app/src/lib.rs` — export the new `window_chrome` module.
- `crates/terminal-app/src/main.rs` — use configurable pane gap, draw panel chrome, offset terminal content by `content_rect`, and use content rects for mouse cell conversion.
- `crates/terminal-renderer/src/frame.rs` — add `PanelChromeInstance` and carry panel chrome through `PreparedFrame`.
- `crates/terminal-renderer/src/lib.rs` — re-export `PanelChromeInstance`.
- `crates/terminal-renderer/src/shader.wgsl` — add rounded-rectangle panel shader.
- `crates/terminal-renderer/src/gpu.rs` — add panel pipeline, instance buffer, upload, and draw path.
- `crates/terminal-renderer/tests/frame.rs` — verify new frame defaults and POD upload layout.

---

### Task 1: Add window and pane chrome config

**Files:**
- Modify: `crates/terminal-app/src/config.rs`

- [ ] **Step 1: Add failing config tests**

Append these tests inside the existing `#[cfg(test)] mod tests` in `crates/terminal-app/src/config.rs`:

```rust
#[test]
fn defaults_include_window_and_pane_chrome() {
    let config = Config::default();
    assert!(config.window.blur);
    assert_eq!(config.window.opacity, 0.88);
    assert_eq!(config.panes.gap, 6);
    assert_eq!(config.panes.radius, 10.0);
    assert_eq!(config.panes.border_width, 1.0);
    assert_eq!(config.panes.inactive_border, [1.0, 1.0, 1.0, 0.12]);
    assert_eq!(config.panes.focused_border, [1.0, 1.0, 1.0, 0.45]);
}

#[test]
fn parse_window_and_pane_chrome() {
    let toml = r##"
[window]
blur = false
opacity = 0.72

[panes]
gap = 10
radius = 14.5
border_width = 2.0

[panes.border]
inactive = "#112233"
inactive_alpha = 0.2
focused = "#FFFFFF"
focused_alpha = 0.6
"##;

    let config = Config::parse(toml);
    assert!(!config.window.blur);
    assert_eq!(config.window.opacity, 0.72);
    assert_eq!(config.panes.gap, 10);
    assert_eq!(config.panes.radius, 14.5);
    assert_eq!(config.panes.border_width, 2.0);
    assert_eq!(config.panes.inactive_border, [17.0 / 255.0, 34.0 / 255.0, 51.0 / 255.0, 0.2]);
    assert_eq!(config.panes.focused_border, [1.0, 1.0, 1.0, 0.6]);
}

#[test]
fn invalid_chrome_values_fall_back_individually() {
    let toml = r##"
[window]
blur = true
opacity = 2.0

[panes]
gap = 999
radius = -1.0
border_width = 99.0

[panes.border]
inactive = "#ABCDEF"
inactive_alpha = -0.1
focused = "not-a-color"
focused_alpha = 1.2
"##;

    let config = Config::parse(toml);
    assert!(config.window.blur);
    assert_eq!(config.window.opacity, 0.88);
    assert_eq!(config.panes.gap, 6);
    assert_eq!(config.panes.radius, 10.0);
    assert_eq!(config.panes.border_width, 1.0);
    assert_eq!(config.panes.inactive_border, [171.0 / 255.0, 205.0 / 255.0, 239.0 / 255.0, 0.12]);
    assert_eq!(config.panes.focused_border, [1.0, 1.0, 1.0, 0.45]);
}
```

- [ ] **Step 2: Run config tests to verify failure**

Run:

```bash
cargo test -p terminal-app config::tests::defaults_include_window_and_pane_chrome config::tests::parse_window_and_pane_chrome config::tests::invalid_chrome_values_fall_back_individually
```

Expected: FAIL with errors that `Config` has no `window` or `panes` fields and the chrome config types do not exist.

- [ ] **Step 3: Add config structs and defaults**

In `crates/terminal-app/src/config.rs`, replace the current `Config` struct definition with:

```rust
/// Parsed application configuration with sensible Nord defaults.
#[derive(Clone, Debug)]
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

Below the existing `impl Default for Config`, add:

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

Update `impl Default for Config` to include the new fields:

```rust
impl Default for Config {
    fn default() -> Self {
        Self {
            palette: TerminalPalette::nord(),
            font_family: "Iosevka".to_string(),
            font_size: 14.0,
            window: WindowChromeConfig::default(),
            panes: PaneChromeConfig::default(),
        }
    }
}
```

- [ ] **Step 4: Parse chrome config**

In `Config::parse`, after `let palette = Self::parse_palette(&parsed);`, add:

```rust
let window = Self::parse_window_chrome(&parsed);
let panes = Self::parse_pane_chrome(&parsed);
```

Then return:

```rust
Self {
    palette,
    font_family,
    font_size,
    window,
    panes,
}
```

Add these helper methods inside `impl Config` after `parse_palette`:

```rust
fn parse_window_chrome(parsed: &toml::Value) -> WindowChromeConfig {
    let defaults = WindowChromeConfig::default();
    let window = parsed.get("window");

    let blur = window
        .and_then(|w| w.get("blur"))
        .and_then(|v| v.as_bool())
        .unwrap_or(defaults.blur);

    let opacity = parse_float_range(window, "opacity", defaults.opacity, 0.0, 1.0);

    WindowChromeConfig { blur, opacity }
}

fn parse_pane_chrome(parsed: &toml::Value) -> PaneChromeConfig {
    let defaults = PaneChromeConfig::default();
    let panes = parsed.get("panes");
    let border = panes.and_then(|p| p.get("border"));

    let gap = panes
        .and_then(|p| p.get("gap"))
        .and_then(|v| v.as_integer())
        .and_then(|v| u32::try_from(v).ok())
        .filter(|v| *v <= 64)
        .unwrap_or(defaults.gap);

    let radius = parse_float_range(panes, "radius", defaults.radius, 0.0, 64.0);
    let border_width = parse_float_range(panes, "border_width", defaults.border_width, 0.0, 8.0);

    let inactive_rgb = parse_hex(border, "inactive", "#FFFFFF");
    let inactive_alpha = parse_float_range(border, "inactive_alpha", defaults.inactive_border[3], 0.0, 1.0);
    let focused_rgb = parse_hex(border, "focused", "#FFFFFF");
    let focused_alpha = parse_float_range(border, "focused_alpha", defaults.focused_border[3], 0.0, 1.0);

    let inactive_border = [inactive_rgb[0], inactive_rgb[1], inactive_rgb[2], inactive_alpha];
    let focused_border = [focused_rgb[0], focused_rgb[1], focused_rgb[2], focused_alpha];

    PaneChromeConfig {
        gap,
        radius,
        border_width,
        inactive_border,
        focused_border,
    }
}
```

Add this free helper near `parse_hex`:

```rust
fn parse_float_range(
    table: Option<&toml::Value>,
    key: &str,
    default: f32,
    min: f32,
    max: f32,
) -> f32 {
    table
        .and_then(|t| t.get(key))
        .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
        .filter(|value| value.is_finite() && *value >= min as f64 && *value <= max as f64)
        .unwrap_or(default as f64) as f32
}
```

- [ ] **Step 5: Run config tests to verify pass**

Run:

```bash
cargo test -p terminal-app config::tests::defaults_include_window_and_pane_chrome config::tests::parse_window_and_pane_chrome config::tests::invalid_chrome_values_fall_back_individually
```

Expected: PASS.

- [ ] **Step 6: Commit config changes**

```bash
git add crates/terminal-app/src/config.rs
git commit -m "$(cat <<'MSG'
feat: add window and pane chrome config

Generated-By: PostHog Code
Task-Id: 21c9e96c-7aab-42eb-bc08-ee08fa545ad0
MSG
)"
```

---

### Task 2: Add pane outer/content geometry

**Files:**
- Modify: `crates/terminal-app/src/geometry.rs`
- Modify: `crates/terminal-app/src/pane.rs`

- [ ] **Step 1: Add failing geometry tests**

Append these tests to `crates/terminal-app/src/geometry.rs`:

```rust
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
```

- [ ] **Step 2: Run geometry tests to verify failure**

Run:

```bash
cargo test -p terminal-app geometry::tests::pane_rect_inset_shrinks_rect geometry::tests::pane_rect_inset_saturates_tiny_rect geometry::tests::pane_content_rect_uses_border_plus_padding
```

Expected: FAIL because `PaneRect::inset` and `pane_content_rect` do not exist.

- [ ] **Step 3: Implement geometry helpers**

At the top of `crates/terminal-app/src/geometry.rs`, add:

```rust
use crate::config::PaneChromeConfig;
```

Inside `impl PaneRect`, after `contains`, add:

```rust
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
```

Below `impl PaneRect`, add:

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

- [ ] **Step 4: Update Pane to store outer/content rects**

In `crates/terminal-app/src/pane.rs`, replace the `pub rect: PaneRect,` field with:

```rust
pub outer_rect: PaneRect,
pub content_rect: PaneRect,
```

In `Pane::spawn`, replace the `rect,` struct field assignment with:

```rust
outer_rect: rect,
content_rect: rect,
```

Add this method inside `impl Pane` before `apply_size`:

```rust
pub fn set_rects(&mut self, outer_rect: PaneRect, content_rect: PaneRect) {
    self.outer_rect = outer_rect;
    self.content_rect = content_rect;
}
```

- [ ] **Step 5: Run geometry tests to verify pass**

Run:

```bash
cargo test -p terminal-app geometry::tests::pane_rect_inset_shrinks_rect geometry::tests::pane_rect_inset_saturates_tiny_rect geometry::tests::pane_content_rect_uses_border_plus_padding
```

Expected: PASS.

- [ ] **Step 6: Commit geometry and pane rect model**

```bash
git add crates/terminal-app/src/geometry.rs crates/terminal-app/src/pane.rs
git commit -m "$(cat <<'MSG'
feat: split pane chrome and content geometry

Generated-By: PostHog Code
Task-Id: 21c9e96c-7aab-42eb-bc08-ee08fa545ad0
MSG
)"
```

---

### Task 3: Add panel chrome instances to prepared frames

**Files:**
- Modify: `crates/terminal-renderer/src/frame.rs`
- Modify: `crates/terminal-renderer/src/lib.rs`
- Modify: `crates/terminal-renderer/tests/frame.rs`

- [ ] **Step 1: Add failing renderer frame tests**

Append these tests to `crates/terminal-renderer/tests/frame.rs`:

```rust
use terminal_renderer::{PanelChromeInstance, PreparedFrame};

#[test]
fn prepared_frame_defaults_with_empty_panel_chrome() {
    let frame = PreparedFrame::default();
    assert!(frame.panel_chrome.is_empty());
}

#[test]
fn panel_chrome_instance_is_pod_layout_safe() {
    let instance = PanelChromeInstance {
        position: [1.0, 2.0],
        size: [100.0, 50.0],
        radius: 10.0,
        border_width: 1.0,
        fill_color: [0.1, 0.2, 0.3, 0.4],
        border_color: [1.0, 1.0, 1.0, 0.45],
    };

    let bytes = bytemuck::bytes_of(&instance);
    assert_eq!(bytes.len(), std::mem::size_of::<PanelChromeInstance>());
}
```

- [ ] **Step 2: Run renderer frame tests to verify failure**

Run:

```bash
cargo test -p terminal-renderer --test frame prepared_frame_defaults_with_empty_panel_chrome panel_chrome_instance_is_pod_layout_safe
```

Expected: FAIL because `PanelChromeInstance` and `PreparedFrame::panel_chrome` do not exist.

- [ ] **Step 3: Add PanelChromeInstance and PreparedFrame field**

In `crates/terminal-renderer/src/frame.rs`, add this after `BackgroundInstance`:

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

Update `PreparedFrame` to include the new vector before `backgrounds`:

```rust
pub struct PreparedFrame {
    pub panel_chrome: Vec<PanelChromeInstance>,
    pub backgrounds: Vec<BackgroundInstance>,
    pub glyphs: Vec<GlyphInstance>,
    pub cursor: Option<BackgroundInstance>,
    recycle: Option<FrameRecycle>,
}
```

Update `impl Default for PreparedFrame`:

```rust
impl Default for PreparedFrame {
    fn default() -> Self {
        Self {
            panel_chrome: Vec::new(),
            backgrounds: Vec::new(),
            glyphs: Vec::new(),
            cursor: None,
            recycle: None,
        }
    }
}
```

Update the `PreparedFrame` construction in `FrameBuilder::build_frame` to include an empty panel vector:

```rust
PreparedFrame {
    panel_chrome: Vec::new(),
    backgrounds: std::mem::take(&mut self.backgrounds),
    glyphs: std::mem::take(&mut self.glyphs),
    cursor: cursor_instance,
    recycle: Some(FrameRecycle {
        buffers: Rc::clone(&self.recycled),
    }),
}
```

- [ ] **Step 4: Re-export PanelChromeInstance**

In `crates/terminal-renderer/src/lib.rs`, replace:

```rust
pub use frame::{BackgroundInstance, FrameBuilder, GlyphInstance, PreparedFrame};
```

with:

```rust
pub use frame::{
    BackgroundInstance, FrameBuilder, GlyphInstance, PanelChromeInstance, PreparedFrame,
};
```

- [ ] **Step 5: Run renderer frame tests to verify pass**

Run:

```bash
cargo test -p terminal-renderer --test frame prepared_frame_defaults_with_empty_panel_chrome panel_chrome_instance_is_pod_layout_safe
```

Expected: PASS.

- [ ] **Step 6: Commit frame instance changes**

```bash
git add crates/terminal-renderer/src/frame.rs crates/terminal-renderer/src/lib.rs crates/terminal-renderer/tests/frame.rs
git commit -m "$(cat <<'MSG'
feat: add panel chrome frame instances

Generated-By: PostHog Code
Task-Id: 21c9e96c-7aab-42eb-bc08-ee08fa545ad0
MSG
)"
```

---

### Task 4: Add rounded panel chrome renderer pipeline

**Files:**
- Modify: `crates/terminal-renderer/src/shader.wgsl`
- Modify: `crates/terminal-renderer/src/gpu.rs`

- [ ] **Step 1: Add WGSL shader entries**

In `crates/terminal-renderer/src/shader.wgsl`, add this struct after `VsBgOut`:

```wgsl
struct VsPanelOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) half_size: vec2<f32>,
    @location(2) radius: f32,
    @location(3) border_width: f32,
    @location(4) fill_color: vec4<f32>,
    @location(5) border_color: vec4<f32>,
};
```

Add these shader functions before `vs_bg`:

```wgsl
@vertex
fn vs_panel(
    @location(0) vertex_pos: vec2<f32>,
    @location(1) instance_pos: vec2<f32>,
    @location(2) instance_size: vec2<f32>,
    @location(3) radius: f32,
    @location(4) border_width: f32,
    @location(5) fill_color: vec4<f32>,
    @location(6) border_color: vec4<f32>,
) -> VsPanelOut {
    let world_pos = instance_pos + vertex_pos * instance_size;
    let clip = vec4<f32>(
        (world_pos.x / uniforms.screen_size.x) * 2.0 - 1.0,
        1.0 - (world_pos.y / uniforms.screen_size.y) * 2.0,
        0.0,
        1.0,
    );
    let half_size = instance_size * 0.5;
    let local_pos = vertex_pos * instance_size - half_size;
    var out: VsPanelOut;
    out.clip_position = clip;
    out.local_pos = local_pos;
    out.half_size = half_size;
    out.radius = radius;
    out.border_width = border_width;
    out.fill_color = fill_color;
    out.border_color = border_color;
    return out;
}

fn rounded_rect_sdf(local: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let clamped_radius = min(radius, min(half_size.x, half_size.y));
    let q = abs(local) - half_size + vec2<f32>(clamped_radius);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - clamped_radius;
}
```

Add this fragment function after `srgb_to_linear`:

```wgsl
@fragment
fn fs_panel(in: VsPanelOut) -> @location(0) vec4<f32> {
    let distance = rounded_rect_sdf(in.local_pos, in.half_size, in.radius);
    let aa = 1.0;
    let shape_alpha = 1.0 - smoothstep(0.0, aa, distance);
    let inner_distance = distance + max(in.border_width, 0.0);
    let border_mix = 1.0 - smoothstep(0.0, aa, inner_distance);
    let color = mix(in.fill_color, in.border_color, border_mix);
    return vec4<f32>(srgb_to_linear(color.rgb), color.a * shape_alpha);
}
```

- [ ] **Step 2: Add GPU fields and buffer**

In `crates/terminal-renderer/src/gpu.rs`, change the import line to:

```rust
use crate::{BackgroundInstance, GlyphInstance, PanelChromeInstance, PreparedFrame};
```

In `struct Renderer`, add these fields:

```rust
panel_chrome_pipeline: wgpu::RenderPipeline,
panel_chrome_instance_buffer: wgpu::Buffer,
panel_chrome_instance_capacity: usize,
```

Place `panel_chrome_pipeline` next to `bg_pipeline`, `panel_chrome_instance_buffer` next to `bg_instance_buffer`, and `panel_chrome_instance_capacity` next to `bg_instance_capacity`.

After `let initial_capacity = 4096;`, create the panel instance buffer:

```rust
let panel_chrome_instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
    label: Some("panel_chrome_instance_buffer"),
    size: (initial_capacity * std::mem::size_of::<PanelChromeInstance>()) as u64,
    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
    mapped_at_creation: false,
});
```

- [ ] **Step 3: Add panel pipeline**

After `bg_pipeline_layout` is created and before `bg_pipeline`, add:

```rust
let panel_chrome_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
    label: Some("panel_chrome_pipeline"),
    layout: Some(&bg_pipeline_layout),
    vertex: wgpu::VertexState {
        module: &shader,
        entry_point: Some("vs_panel"),
        buffers: &[
            wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2],
            },
            wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<PanelChromeInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![
                    1 => Float32x2,
                    2 => Float32x2,
                    3 => Float32,
                    4 => Float32,
                    5 => Float32x4,
                    6 => Float32x4,
                ],
            },
        ],
        compilation_options: wgpu::PipelineCompilationOptions::default(),
    },
    fragment: Some(wgpu::FragmentState {
        module: &shader,
        entry_point: Some("fs_panel"),
        targets: &[Some(wgpu::ColorTargetState {
            format: surface_format,
            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        })],
        compilation_options: wgpu::PipelineCompilationOptions::default(),
    }),
    primitive: wgpu::PrimitiveState {
        topology: wgpu::PrimitiveTopology::TriangleList,
        strip_index_format: None,
        front_face: wgpu::FrontFace::Ccw,
        cull_mode: None,
        polygon_mode: wgpu::PolygonMode::Fill,
        unclipped_depth: false,
        conservative: false,
    },
    depth_stencil: None,
    multisample: wgpu::MultisampleState::default(),
    multiview_mask: None,
    cache: None,
});
```

In the `Ok(Self { ... })` initializer, add:

```rust
panel_chrome_pipeline,
panel_chrome_instance_buffer,
panel_chrome_instance_capacity: initial_capacity,
```

- [ ] **Step 4: Upload and draw panel chrome**

At the start of `Renderer::render`, before `ensure_bg_capacity`, add:

```rust
self.ensure_panel_chrome_capacity(frame.panel_chrome.len());
```

Before writing background instances, add:

```rust
if !frame.panel_chrome.is_empty() {
    self.queue.write_buffer(
        &self.panel_chrome_instance_buffer,
        0,
        bytemuck::cast_slice(&frame.panel_chrome),
    );
}
```

Inside the render pass, before drawing `total_bg`, add:

```rust
if !frame.panel_chrome.is_empty() {
    render_pass.set_pipeline(&self.panel_chrome_pipeline);
    render_pass.set_bind_group(0, &self.uniform_bind_group, &[]);
    render_pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
    render_pass.set_vertex_buffer(1, self.panel_chrome_instance_buffer.slice(..));
    render_pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
    render_pass.draw_indexed(0..6, 0, 0..frame.panel_chrome.len() as u32);
}
```

Add this method before `ensure_bg_capacity`:

```rust
fn ensure_panel_chrome_capacity(&mut self, count: usize) {
    if count <= self.panel_chrome_instance_capacity {
        return;
    }
    let new_cap = count.next_power_of_two();
    self.panel_chrome_instance_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("panel_chrome_instance_buffer"),
        size: (new_cap * std::mem::size_of::<PanelChromeInstance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    self.panel_chrome_instance_capacity = new_cap;
}
```

- [ ] **Step 5: Verify renderer compiles**

Run:

```bash
cargo check -p terminal-renderer --tests
```

Expected: PASS. This command compiles Rust-side pipeline setup and embeds WGSL source; shader entrypoint errors may still surface when the app starts, so Task 7 includes manual runtime verification.

- [ ] **Step 6: Commit renderer pipeline changes**

```bash
git add crates/terminal-renderer/src/shader.wgsl crates/terminal-renderer/src/gpu.rs
git commit -m "$(cat <<'MSG'
feat: render rounded pane chrome

Generated-By: PostHog Code
Task-Id: 21c9e96c-7aab-42eb-bc08-ee08fa545ad0
MSG
)"
```

---

### Task 5: Add best-effort window chrome module

**Files:**
- Create: `crates/terminal-app/src/window_chrome.rs`
- Modify: `crates/terminal-app/src/lib.rs`
- Modify: `crates/terminal-app/src/main.rs`

- [ ] **Step 1: Create window chrome module**

Create `crates/terminal-app/src/window_chrome.rs` with:

```rust
use crate::config::WindowChromeConfig;

/// Apply best-effort visual window effects.
///
/// `winit` exposes blur as a no-op on unsupported platforms, so this function never
/// reports failure. Transparency is enabled whenever opacity is below full opacity or
/// blur is requested, because blur only has visible effect through a transparent surface.
pub fn apply_window_chrome(window: &winit::window::Window, config: &WindowChromeConfig) {
    let transparent = config.blur || config.opacity < 1.0;
    window.set_transparent(transparent);

    if config.blur {
        window.set_blur(true);
        tracing::debug!("requested window blur");
    } else {
        window.set_blur(false);
        tracing::debug!("window blur disabled by config");
    }
}
```

- [ ] **Step 2: Export module**

In `crates/terminal-app/src/lib.rs`, add:

```rust
pub mod window_chrome;
```

- [ ] **Step 3: Apply transparency at window creation and request blur**

In `crates/terminal-app/src/main.rs`, add this import near the other `terminal_app` imports:

```rust
use terminal_app::window_chrome::apply_window_chrome;
```

In `App::resumed`, move `let config = Config::load();` before `let window_attrs = ...`. Then change the window attributes to include transparency:

```rust
let config = Config::load();

let window_attrs = Window::default_attributes()
    .with_title("Terminal")
    .with_inner_size(winit::dpi::PhysicalSize::new(800u32, 600u32))
    .with_transparent(config.window.blur || config.window.opacity < 1.0);
```

After successfully creating `window`, add:

```rust
apply_window_chrome(&window, &config.window);
```

Remove the old later `let config = Config::load();` line so config is loaded once.

- [ ] **Step 4: Use opacity in renderer clear color**

In `App::resumed`, replace:

```rust
let background = config.palette.background;
```

with:

```rust
let mut background = config.palette.background;
background[3] = config.window.opacity;
```

- [ ] **Step 5: Verify app compiles**

Run:

```bash
cargo check -p terminal-app --tests
```

Expected: PASS.

- [ ] **Step 6: Commit window chrome module**

```bash
git add crates/terminal-app/src/window_chrome.rs crates/terminal-app/src/lib.rs crates/terminal-app/src/main.rs
git commit -m "$(cat <<'MSG'
feat: request transparent blurred windows

Generated-By: PostHog Code
Task-Id: 21c9e96c-7aab-42eb-bc08-ee08fa545ad0
MSG
)"
```

---

### Task 6: Integrate pane chrome into app layout, render, and input

**Files:**
- Modify: `crates/terminal-app/src/main.rs`

- [ ] **Step 1: Update imports and constants**

In `crates/terminal-app/src/main.rs`, replace the geometry import with:

```rust
use terminal_app::geometry::{PaneRect, pane_content_rect, pane_terminal_size, terminal_size};
```

Replace the renderer import with:

```rust
use terminal_renderer::{PanelChromeInstance, PreparedFrame, RenderError, Renderer};
```

Delete these constants:

```rust
/// Gap in physical pixels between adjacent panes. The window clear color shows through it.
const PANE_GAP: u32 = 6;
/// Thickness in physical pixels of the focused pane's highlight border.
const BORDER_THICKNESS: f32 = 2.0;
```

- [ ] **Step 2: Use outer rects for hit testing**

Replace `pane_index_at` with:

```rust
fn pane_index_at(&self, x: f64, y: f64) -> Option<usize> {
    self.panes.iter().position(|p| p.outer_rect.contains(x, y))
}
```

- [ ] **Step 3: Use configurable gap and content rects in recompute_layout**

Replace the body of `recompute_layout` after the `metrics` check with:

```rust
let Some(config) = self.config.as_ref() else {
    return;
};
for (id, outer_rect) in self.layout.compute_rects(area, config.panes.gap) {
    if let Some(pane) = self.panes.iter_mut().find(|p| p.id == id) {
        let content_rect = pane_content_rect(outer_rect, &config.panes);
        pane.set_rects(outer_rect, content_rect);
        pane.apply_size(pane_terminal_size(content_rect, metrics));
        // The grid is reshaped on resize, invalidating absolute-row selection coords.
        pane.selection = None;
        pane.redraw_pending = true;
        pane.full_redraw_pending = true;
    }
}
self.request_redraw();
```

- [ ] **Step 4: Use configurable gap in split_active**

In `split_active`, replace:

```rust
if !self.layout.split(self.active, new_id, area, PANE_GAP) {
```

with:

```rust
if !self.layout.split(self.active, new_id, area, config.panes.gap) {
```

- [ ] **Step 5: Use content rect for selection logical cell conversion**

In `logical_cell_at`, replace:

```rust
let rect = self.panes[pi].rect;
```

with:

```rust
let rect = self.panes[pi].content_rect;
```

- [ ] **Step 6: Push panel chrome instances before terminal content**

In redraw handling, immediately after:

```rust
let mut combined = PreparedFrame::default();
```

add:

```rust
if let Some(config) = self.config.as_ref() {
    let mut fill = config.palette.background;
    fill[3] = config.window.opacity;
    for pane in &self.panes {
        let border_color = if pane.id == self.active {
            config.panes.focused_border
        } else {
            config.panes.inactive_border
        };
        combined.panel_chrome.push(PanelChromeInstance {
            position: [pane.outer_rect.x as f32, pane.outer_rect.y as f32],
            size: [pane.outer_rect.width as f32, pane.outer_rect.height as f32],
            radius: config.panes.radius,
            border_width: config.panes.border_width,
            fill_color: fill,
            border_color,
        });
    }
}
```

- [ ] **Step 7: Offset terminal content by content_rect**

In the pane render loop, replace:

```rust
let ox = pane.rect.x as f32;
let oy = pane.rect.y as f32;
```

with:

```rust
let ox = pane.content_rect.x as f32;
let oy = pane.content_rect.y as f32;
```

- [ ] **Step 8: Remove old focus border drawing**

Delete the entire focused-border block:

```rust
// Highlight border around the focused pane (only when more than one pane).
if self.panes.len() > 1
    && let (Some(pane), Some(config)) = (
        self.panes.iter().find(|p| p.id == self.active),
        self.config.as_ref(),
    )
{
    push_border(&mut combined.backgrounds, pane.rect, config.palette.cursor);
}
```

Delete the `push_border` function at the bottom of `main.rs`.

- [ ] **Step 9: Replace all remaining mouse coordinate rects with content_rect**

In `WindowEvent::CursorMoved`, `WindowEvent::MouseInput`, and `WindowEvent::MouseWheel`, replace each local binding that currently reads:

```rust
let rect = self.panes[pi].rect;
```

with:

```rust
let rect = self.panes[pi].content_rect;
```

There are four occurrences in input paths after `logical_cell_at` is updated. Keep `pane_index_at` on `outer_rect` from Step 2.

- [ ] **Step 10: Update initial pane spawn to use content size**

In `App::resumed`, after creating `area`, add:

```rust
let content_area = pane_content_rect(area, &config.panes);
```

Replace:

```rust
let pty_size = terminal_size(size, metrics);
```

with:

```rust
let pty_size = pane_terminal_size(content_area, metrics);
```

Replace:

```rust
let pane = match Pane::spawn(id, palette, Self::default_shell(), pty_size, area) {
```

with:

```rust
let mut pane = match Pane::spawn(id, palette, Self::default_shell(), pty_size, area) {
```

After the match succeeds and before assigning `self.window`, add:

```rust
pane.set_rects(area, content_area);
```

If the `terminal_size` import is now unused, remove it from the geometry import list.

- [ ] **Step 11: Verify no stale pane rect references remain**

Run:

```bash
grep -R "\.rect\|PANE_GAP\|BORDER_THICKNESS\|push_border" -n crates/terminal-app/src/main.rs crates/terminal-app/src/pane.rs
```

Expected: no matches for `.rect`, `PANE_GAP`, `BORDER_THICKNESS`, or `push_border`.

- [ ] **Step 12: Verify app tests compile and pass**

Run:

```bash
cargo test -p terminal-app
```

Expected: PASS.

- [ ] **Step 13: Commit app integration**

```bash
git add crates/terminal-app/src/main.rs
git commit -m "$(cat <<'MSG'
feat: integrate rounded pane chrome

Generated-By: PostHog Code
Task-Id: 21c9e96c-7aab-42eb-bc08-ee08fa545ad0
MSG
)"
```

---

### Task 7: Full verification and manual runtime check

**Files:**
- No source edits expected unless verification finds a defect.

- [ ] **Step 1: Format check**

Run:

```bash
cargo fmt --all --check
```

Expected: PASS. If it fails, run `cargo fmt --all`, inspect the diff, and repeat `cargo fmt --all --check` until it passes.

- [ ] **Step 2: Clippy check**

Run:

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

Expected: PASS.

- [ ] **Step 3: Workspace tests**

Run:

```bash
cargo test --workspace
```

Expected: PASS.

- [ ] **Step 4: Bench compile check**

Run:

```bash
cargo bench --workspace --no-run
```

Expected: PASS.

- [ ] **Step 5: Manual app launch**

Run:

```bash
cargo run -p terminal-app
```

Expected visual result:

- The app launches without renderer or WGSL errors.
- A single pane displays inside a rounded panel.
- The panel has a subtle white translucent border.
- The window background is transparent enough for blur/transparency to be visible on supported compositors.
- Splitting panes shows `6px` gaps, rounded corners, inactive borders, and a brighter focused border.
- Text starts inside the panel content inset and does not overlap the border.
- Clicking a pane's border/padding focuses that pane.
- Mouse selection starts at the expected terminal cell.
- Mouse wheel scroll over a pane still scrolls that pane.

- [ ] **Step 6: Commit verification fixes if any were needed**

If formatting or verification required source edits, commit them:

```bash
git add crates/terminal-app crates/terminal-renderer
git commit -m "$(cat <<'MSG'
fix: polish pane chrome verification issues

Generated-By: PostHog Code
Task-Id: 21c9e96c-7aab-42eb-bc08-ee08fa545ad0
MSG
)"
```

If no edits were needed, skip this commit.

---

## Self-Review

- Spec coverage: The plan covers config defaults/parsing, best-effort blur, configurable pane gap, rounded panel chrome, focused/inactive borders, outer/content rects, renderer order, input coordinate separation, tests, and final verification.
- Placeholder scan: No deferred implementation markers are present; each task contains explicit paths, code snippets, commands, and expected results.
- Type consistency: `WindowChromeConfig`, `PaneChromeConfig`, `PanelChromeInstance`, `PaneRect::inset`, `pane_content_rect`, `outer_rect`, and `content_rect` names are used consistently across tasks.
