// LogC LUT color grading post-process shader (POST-01).
//
// Fullscreen fragment shader for `LogcLutPass` (see `src/post/logc_lut.rs`):
//   1. sample the HDR linear scene color from the view target;
//   2. encode each channel to ARRI LogC via the shared `common::math`
//      `linear_to_logc` helper (clamped to [0, 1]);
//   3. grade through the supplied 3D LUT: `@if(LOG_LUT_3D)` samples a
//      `texture_3d` with hardware trilinear filtering, otherwise the default
//      path samples the WebGL2-compatible packed 2D strip (two bilinear slices
//      blended by the blue fraction);
//   4. apply the monotonic per-channel highlight compression and output the
//      graded linear color for `Tonemapping::Linear` (or the sRGB target).
//
// The CPU reference in `src/post/logc_lut.rs` mirrors every formula here.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import super::common::math::linear_to_logc;

struct AnimeLogcLutUniform {
    lut_size: u32,
    tiles_per_row: u32,
    flags: u32,
    reserved: u32,
    highlight_strength: f32,
    highlight_knee: f32,
    padding0: f32,
    padding1: f32,
}

@group(0) @binding(0) var hdr_texture: texture_2d<f32>;
@group(0) @binding(1) var hdr_sampler: sampler;
@group(0) @binding(2) var<uniform> lut_params: AnimeLogcLutUniform;
@if(LOG_LUT_3D)
@group(0) @binding(3) var lut_texture: texture_3d<f32>;
@if(!LOG_LUT_3D)
@group(0) @binding(3) var lut_texture: texture_2d<f32>;
@group(0) @binding(4) var lut_sampler: sampler;

// Monotonic highlight compression shared with `highlight_compress_channel`:
// `x / (1 + strength * max(x - knee, 0))`.
fn logc_lut_compress_channel(x: f32) -> f32 {
    let over = max(x - lut_params.highlight_knee, 0.0);
    return x / (1.0 + lut_params.highlight_strength * over);
}

@if(!LOG_LUT_3D)
// Pixel-center UV inside the packed 2D strip for one blue slice.
// Tiles are `lut_size x lut_size` and laid out left-to-right, wrapping after
// `tiles_per_row` tiles.
fn logc_lut_strip_slice_uv(uv: vec2<f32>, slice: f32) -> vec2<f32> {
    let size = max(f32(lut_params.lut_size), 1.0);
    let tiles = max(f32(lut_params.tiles_per_row), 1.0);
    let rows = max(ceil(size / tiles), 1.0);
    let tex_w = tiles * size;
    let tex_h = rows * size;
    let row = floor(slice / tiles);
    let col = slice - row * tiles;
    let px = col * size + uv.x * (size - 1.0) + 0.5;
    let py = row * size + uv.y * (size - 1.0) + 0.5;
    return vec2<f32>(px / tex_w, py / tex_h);
}

@if(!LOG_LUT_3D)
fn sample_logc_lut(uvw: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(uvw, vec3<f32>(0.0), vec3<f32>(1.0));
    let size = max(f32(lut_params.lut_size), 1.0);
    let max_index = max(size - 1.0, 1.0);
    let coord = clamped * max_index;
    let lower = floor(coord);
    let frac = coord - lower;
    let z0 = lower.z;
    let z1 = min(z0 + 1.0, max_index);
    let c0 = textureSampleLevel(
        lut_texture,
        lut_sampler,
        logc_lut_strip_slice_uv(clamped.xy, z0),
        0.0,
    ).rgb;
    let c1 = textureSampleLevel(
        lut_texture,
        lut_sampler,
        logc_lut_strip_slice_uv(clamped.xy, z1),
        0.0,
    ).rgb;
    return mix(c0, c1, frac.z);
}

@if(LOG_LUT_3D)
fn sample_logc_lut(uvw: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(uvw, vec3<f32>(0.0), vec3<f32>(1.0));
    let size = max(f32(lut_params.lut_size), 1.0);
    let coord = (clamped * (size - 1.0) + 0.5) / size;
    return textureSampleLevel(lut_texture, lut_sampler, coord, 0.0).rgb;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let hdr = textureSampleLevel(hdr_texture, hdr_sampler, in.uv, 0.0);
    let logc = vec3<f32>(
        linear_to_logc(hdr.r),
        linear_to_logc(hdr.g),
        linear_to_logc(hdr.b),
    );
    let graded = sample_logc_lut(logc);
    let compressed = vec3<f32>(
        logc_lut_compress_channel(graded.r),
        logc_lut_compress_channel(graded.g),
        logc_lut_compress_channel(graded.b),
    );
    return vec4<f32>(compressed, hdr.a);
}
