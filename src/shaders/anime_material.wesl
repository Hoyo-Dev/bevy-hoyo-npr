// Probe-level anime character material WESL (FND-06).
//
// This is the shared entry used for both the main forward pass and the prepass.
// Full Genshin/ZZZ shading math lands in MAT-03..MAT-06; this probe samples the
// base color and Ramp LUT and safely accesses every optional slot gated by an
// AnimeMaterialKey shader-def so the full specialization matrix stays valid.

@if(PREPASS_PIPELINE)
import bevy_pbr::prepass::io::VertexOutput;
@if(!PREPASS_PIPELINE)
import bevy_pbr::render::forward_io::VertexOutput;

struct AnimeMaterialUniform {
    material_kind: u32,
    flags: u32,
    specular_color: vec4<f32>,
    matcap_tint: vec4<f32>,
    swizzle_packed_map_a: vec4<u32>,
    swizzle_packed_map_b: vec4<u32>,
    packed_map_b_role: u32,
    ramp_shadow_range: f32,
    reserved: vec3<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> material: AnimeMaterialUniform;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var base_color_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var base_color_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var normal_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(4) var normal_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(5) var packed_map_a_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(6) var packed_map_a_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(7) var packed_map_b_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(8) var packed_map_b_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(9) var ramp_lut_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(10) var ramp_lut_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(11) var matcap_array_texture: texture_2d_array<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(12) var matcap_array_sampler: sampler;

@if(PREPASS_PIPELINE)
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    var normal = vec3<f32>(0.0, 0.0, 1.0);
    @if(NORMAL_PREPASS_OR_DEFERRED_PREPASS)
    normal = in.world_normal;
    return vec4<f32>(normalize(normal) * 0.5 + vec3<f32>(0.5), 1.0);
}

@if(!PREPASS_PIPELINE)
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    // Fixed texel-center probe coordinates keep results deterministic without
    // depending on optional vertex UV attributes.
    let probe_uv = vec2<f32>(16.5 / 64.0, 16.5 / 64.0);
    let base_color = textureSample(base_color_texture, base_color_sampler, probe_uv);

    // Genshin 10-row Ramp row 0 center vs. ZZZ 5x5 curve atlas row 0 center.
    var ramp_uv = vec2<f32>(128.5 / 256.0, 0.05);
    @if(PRESET_ZZZ)
    ramp_uv = vec2<f32>(128.5 / 256.0, 0.02);
    let ramp = textureSample(ramp_lut_texture, ramp_lut_sampler, ramp_uv);

    var color = base_color.rgb * ramp.rgb;

    @if(PRESET_GENSHIN)
    color = color * vec3<f32>(1.0, 1.0, 1.0);
    @if(PRESET_ZZZ)
    color = color * vec3<f32>(1.0, 1.0, 1.0);

    @if(HAS_NORMAL_MAP) {
        let normal_sample = textureSample(normal_texture, normal_sampler, probe_uv);
        // Golden normal map B=1.0: probe-level neutral multiplier.
        color = color * normal_sample.b;
    }

    @if(HAS_MATCAP_ARRAY) {
        let matcap_sample = textureSample(matcap_array_texture, matcap_array_sampler, probe_uv, 0);
        // Golden MatCap A=1.0: exercises the 2D array slot without altering the probe color.
        color = color * matcap_sample.a;
    }

    @if(FACE_SDF_ENABLED) {
        let sdf_sample = textureSample(packed_map_b_texture, packed_map_b_sampler, probe_uv);
        // Single-channel FaceSDF returns alpha 1.0; full SDF math lands in MAT-06.
        color = color * sdf_sample.a;
    }

    @if(DEPTH_EDGE_LIGHT_ENABLED)
    color = color * (1.0 + material.reserved.x);
    @if(HAIR_SHADOW_ENABLED)
    color = color * (1.0 + material.reserved.x);

    let _unused_probe_input = in.position;
    return vec4<f32>(color, 1.0);
}
