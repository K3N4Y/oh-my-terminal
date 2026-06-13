struct Uniforms {
    screen_size: vec2<f32>,
    // Current font-atlas dimensions in pixels. Glyph instances carry absolute
    // atlas pixel coordinates; dividing by this here (rather than baking
    // normalized UVs into each instance) keeps cached glyph coords valid when the
    // atlas grows — only this uniform changes on a resize.
    atlas_size: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> uniforms: Uniforms;

struct VsBgOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

struct VsPanelOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) half_size: vec2<f32>,
    @location(2) radius: f32,
    @location(3) border_width: f32,
    @location(4) fill_color: vec4<f32>,
    @location(5) border_color: vec4<f32>,
};

struct VsGlyphOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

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

@vertex
fn vs_bg(
    @location(0) vertex_pos: vec2<f32>,
    @location(1) instance_pos: vec2<f32>,
    @location(2) instance_size: vec2<f32>,
    @location(3) instance_color: vec4<f32>,
) -> VsBgOut {
    let world_pos = instance_pos + vertex_pos * instance_size;
    let clip = vec4<f32>(
        (world_pos.x / uniforms.screen_size.x) * 2.0 - 1.0,
        1.0 - (world_pos.y / uniforms.screen_size.y) * 2.0,
        0.0,
        1.0,
    );
    return VsBgOut(clip, instance_color);
}

// Convert sRGB-encoded color components to linear space. The surface is an
// sRGB format, so the hardware re-applies the sRGB curve on write; emitting
// linear values here keeps the displayed color matching the design palette
// and makes glyph alpha-blending happen in physically-correct linear space.
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let cutoff = vec3<f32>(0.04045);
    let lower = c / 12.92;
    let higher = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(higher, lower, c <= cutoff);
}

@fragment
fn fs_panel(in: VsPanelOut) -> @location(0) vec4<f32> {
    let distance = rounded_rect_sdf(in.local_pos, in.half_size, in.radius);
    let aa = 1.0;
    let shape_alpha = 1.0 - smoothstep(0.0, aa, distance);
    let border_width = max(in.border_width, 0.0);
    let distance_from_inner_border = -distance - border_width;
    let border_mix = select(
        0.0,
        1.0 - smoothstep(0.0, aa, distance_from_inner_border),
        border_width > 0.0,
    );
    let color = mix(in.fill_color, in.border_color, border_mix);
    return vec4<f32>(srgb_to_linear(color.rgb), color.a * shape_alpha);
}

@fragment
fn fs_bg(in: VsBgOut) -> @location(0) vec4<f32> {
    return vec4<f32>(srgb_to_linear(in.color.rgb), in.color.a);
}

@vertex
fn vs_glyph(
    @location(0) vertex_pos: vec2<f32>,
    @location(1) instance_pos: vec2<f32>,
    @location(2) instance_size: vec2<f32>,
    @location(3) atlas_min: vec2<f32>,
    @location(4) atlas_max: vec2<f32>,
    @location(5) instance_color: vec4<f32>,
) -> VsGlyphOut {
    let world_pos = instance_pos + vertex_pos * instance_size;
    let clip = vec4<f32>(
        (world_pos.x / uniforms.screen_size.x) * 2.0 - 1.0,
        1.0 - (world_pos.y / uniforms.screen_size.y) * 2.0,
        0.0,
        1.0,
    );
    // atlas_min/atlas_max are absolute pixels; normalize against the live atlas
    // size so the sample stays correct after the atlas grows.
    let atlas_pixel = atlas_min + vertex_pos * (atlas_max - atlas_min);
    let uv = atlas_pixel / uniforms.atlas_size;
    return VsGlyphOut(clip, uv, instance_color);
}

@group(1) @binding(0)
var atlas_texture: texture_2d<f32>;
@group(1) @binding(1)
var atlas_sampler: sampler;

@fragment
fn fs_glyph(in: VsGlyphOut) -> @location(0) vec4<f32> {
    let alpha = textureSample(atlas_texture, atlas_sampler, in.uv).r;
    return vec4<f32>(srgb_to_linear(in.color.rgb), in.color.a * alpha);
}
