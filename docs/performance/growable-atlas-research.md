# Growable Font Atlas — Research Notes

## Ghostty Implementation

**Source:** `src/font/Atlas.zig`, `src/font/SharedGrid.zig`, `src/renderer/generic.zig`

### Algorithm

Shelf-based bin packing based on "A Thousand Ways to Pack the Bin" by Jukka Jylänki. Uses best-fit heuristic with height-then-width tiebreaking.

### Data Structures

```zig
const Atlas = struct {
    data: []u8,          // raw pixel data
    size: u32,           // square texture size
    nodes: ArrayList(Node), // available shelf regions
    format: Format,
    modified: atomic(usize),
    resized: atomic(usize),
};

const Node = struct {
    x: u32,
    y: u32,
    width: u32,  // height derived from next node's y
};

const Region = struct {
    x: u32, y: u32, width: u32, height: u32,
};
```

### Grow Strategy

1. Triggered by `Error.AtlasFull` in `SharedGrid.renderGlyph()`
2. Doubles size: `atlas.grow(alloc, atlas.size * 2)`
3. Exponential: 1024 → 2048 → 4096 → 8192
4. `grow()` steps:
   - Allocates new larger pixel buffer (`size_new * size_new * format.depth()`)
   - Block-copies old pixel data to **same absolute positions** in new buffer
   - Adds a new shelf node covering the expanded area: `{x: old_size - 1, y: 1, width: new_size - old_size}`
   - Increments `modified` and `resized` atomic counters
   - Old buffer freed after swap

### UV Stability — Key Design Decision

Ghostty uses **absolute pixel coordinates** in shaders, NOT normalized UVs:

- **OpenGL:** `sampler2DRect` — textures addressed in pixel coordinates
- **Metal:** `sampler(coord::pixel, ...)` — textures addressed in pixel coordinates

Glyph positions stored as `atlas_x`, `atlas_y` (u32 pixel offsets). These are passed directly to GPU vertex buffers. Since pixel positions don't change when the texture is resized (old data stays at same pixel offset), **no glyph cache invalidation is needed** after growth.

### GPU Sync

```zig
fn syncAtlasTexture(atlas, texture) {
    if (atlas.size > texture.width) {
        texture.deinit();
        texture = try initAtlasTexture(atlas); // reallocate GPU texture at new size
    }
    texture.replaceRegion(0, 0, atlas.size, atlas.size, atlas.data);
}
```

The `resized` atomic counter signals GPU texture recreation needed; `modified` signals data upload needed.

---

## Our Current Implementation

### Atlas Allocator
**File:** `crates/terminal-font/src/atlas.rs`

Simple shelf allocator. Fixed 1024x1024. `allocate()` returns `None` when full — no grow mechanism.

```rust
struct Shelf { y: u32, height: u32, cursor_x: u32 }
struct AtlasAllocator { width: u32, height: u32, shelves: Vec<Shelf> }
```

### UV Handling
**File:** `crates/terminal-renderer/src/frame.rs` (lines 86-127)

Uses **normalized UVs** (0.0–1.0): `uv = atlas_pixel / atlas_size`. Computed per-frame in `build_frame()`.

### Shader
**File:** `crates/terminal-renderer/src/shader.wgsl`

WGSL `texture_2d<f32>` with `textureSample()` — requires normalized coordinates. No equivalent to `sampler2DRect`.

### GPU Texture
**File:** `crates/terminal-renderer/src/gpu.rs` (lines 182-195)

Fixed 1024x1024 `R8Unorm` texture. `upload_atlas()` writes full 1024×1024 every frame.

---

## Approach for Implementation

### Problem
When atlas grows, normalized UVs break: `512/1024 = 0.5` becomes `512/2048 = 0.25`. All cached glyph UVs invalidate.

### Solution
Store pixel coordinates in `GlyphInstance` instead of normalized UVs. Pass `atlas_size` as a shader uniform. Compute `uv = pixel / atlas_size` in the vertex shader. When atlas grows, only the uniform changes — pixel coordinates remain valid.

### Steps
1. `AtlasAllocator`: mutable size, return `AtlasFull` error variant
2. `FontSystem`: `grow_atlas()` method — double size, realloc pixel buffer, copy old data to same positions
3. `GlyphInfo`: store pixel coords instead of pre-computed UVs
4. Shader: add `atlas_size` uniform to glyph bind group, compute UV in vertex shader
5. `Renderer`: recreate GPU texture on resize, update `atlas_size` uniform
6. `FrameBuilder`: pass pixel coords, not UVs, to `GlyphInstance`

### Not Worth It?
This optimization only matters when the atlas fills up (rare with mostly-ASCII terminal usage). It's a robustness fix, not a throughput improvement. Impact: **medium**, labeled P1-Medio in the roadmap.

---

## References
- Ghostty `src/font/Atlas.zig` — full implementation (~340 lines)
- Ghostty `src/font/SharedGrid.zig` — growth trigger
- Ghostty `src/renderer/generic.zig` — GPU sync
- Jylänki paper: "A Thousand Ways to Pack the Bin" + https://github.com/juj/RectangleBinPack
