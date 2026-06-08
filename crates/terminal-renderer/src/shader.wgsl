struct Uniforms {
    screen_size: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> uniforms: Uniforms;

struct VsBgOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

struct VsGlyphOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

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
    return VsBgOut {
        clip_position: clip,
        color: instance_color,
    };
}

@fragment
fn fs_bg(in: VsBgOut) -> @location(0) vec4<f32> {
    return in.color;
}

@vertex
fn vs_glyph(
    @location(0) vertex_pos: vec2<f32>,
    @location(1) instance_pos: vec2<f32>,
    @location(2) instance_size: vec2<f32>,
    @location(3) uv_min: vec2<f32>,
    @location(4) uv_max: vec2<f32>,
    @location(5) instance_color: vec4<f32>,
) -> VsGlyphOut {
    let world_pos = instance_pos + vertex_pos * instance_size;
    let clip = vec4<f32>(
        (world_pos.x / uniforms.screen_size.x) * 2.0 - 1.0,
        1.0 - (world_pos.y / uniforms.screen_size.y) * 2.0,
        0.0,
        1.0,
    );
    let uv = uv_min + vertex_pos * (uv_max - uv_min);
    return VsGlyphOut {
        clip_position: clip,
        uv: uv,
        color: instance_color,
    };
}

@group(1) @binding(0)
var atlas_texture: texture_2d<f32>;
@group(1) @binding(1)
var atlas_sampler: sampler;

@fragment
fn fs_glyph(in: VsGlyphOut) -> @location(0) vec4<f32> {
    let alpha = textureSample(atlas_texture, atlas_sampler, in.uv).r;
    return vec4<f32>(in.color.rgb, in.color.a * alpha);
}
