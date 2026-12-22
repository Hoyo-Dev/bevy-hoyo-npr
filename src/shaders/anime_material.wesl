// Formal AnimeCharacterMaterial WESL skeleton (MAT-01).
//
// Shared entry for the main forward pass and the prepass:
// - `PREPASS_PIPELINE` selects the prepass fragment entry (writes view-space
//   normals for NormalPrepass / deferred prepass).
// - `PRESET_GENSHIN` and `PRESET_ZZZ` select mutually-exclusive preset
//   skeletons.
// - `HAS_NORMAL_MAP`, `HAS_MATCAP_ARRAY`, `FACE_SDF_ENABLED`,
//   `DEPTH_EDGE_LIGHT_ENABLED` and `HAIR_SHADOW_ENABLED` gate optional slots
//   and screen-space features statically.
//
// Full Genshin/ZZZ lighting formulas land in MAT-03..MAT-06. This skeleton
// wires the frozen uniform fields, the six texture slots and the ChannelSwizzle
// placeholder helpers while keeping probe output deterministic.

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

// Binding layout frozen by docs/architecture.md §3.3:
// uniform 0, six texture2d slots at 1/3/5/7/9/11 (matcap_array at 11 is a
// texture_2d_array) and six sampler slots at 2/4/6/8/10/12.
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

// Channel selector encoding matches `ChannelSwizzle::to_uniform`:
// 0=R, 1=G, 2=B, 3=A, 4=One, 5=Zero.
fn swizzle_channel(texel: vec4<f32>, selector: u32) -> f32 {
    var value: f32 = 0.0;
    if selector == 0u {
        value = texel.r;
    } else if selector == 1u {
        value = texel.g;
    } else if selector == 2u {
        value = texel.b;
    } else if selector == 3u {
        value = texel.a;
    } else if selector == 4u {
        value = 1.0;
    } else {
        value = 0.0;
    }
    return value;
}

// Applied to sampled `packed_map_a` / `packed_map_b` texels before semantic
// unpacking (ILM/LightMap, Mix1, Mix0, FaceSDF, MetalMap, HairSpec).
fn apply_channel_swizzle(texel: vec4<f32>, swizzle: vec4<u32>) -> vec4<f32> {
    return vec4<f32>(
        swizzle_channel(texel, swizzle.x),
        swizzle_channel(texel, swizzle.y),
        swizzle_channel(texel, swizzle.z),
        swizzle_channel(texel, swizzle.w)
    );
}

@if(PREPASS_PIPELINE)
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    // Prepass writes view-space normals (DepthPrepass / NormalPrepass).
    // Material preset and lighting branches stay in the main entry below.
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

    // Swizzle placeholder: sample both packed maps and pass them through the
    // same ChannelSwizzle helper used by the future ILM/Mix* unpacking.
    let packed_map_a_texel = textureSample(packed_map_a_texture, packed_map_a_sampler, probe_uv);
    let packed_map_a = apply_channel_swizzle(packed_map_a_texel, material.swizzle_packed_map_a);
    let packed_map_b_texel = textureSample(packed_map_b_texture, packed_map_b_sampler, probe_uv);
    let packed_map_b = apply_channel_swizzle(packed_map_b_texel, material.swizzle_packed_map_b);
    // Neutral probe-level placeholders (exact identity until MAT-04/MAT-05).
    let packed_map_a_neutral = packed_map_a * 0.0 + vec4<f32>(1.0);
    let packed_map_b_neutral = packed_map_b * 0.0 + vec4<f32>(1.0);

    // Genshin 10-row Ramp row 0 center vs. ZZZ 5x5 curve atlas row 0 center.
    var ramp_uv = vec2<f32>(128.5 / 256.0, 0.5 / 10.0);
    @if(PRESET_GENSHIN) {
        ramp_uv = vec2<f32>(128.5 / 256.0, 0.5 / 10.0);
    }
    @if(PRESET_ZZZ) {
        ramp_uv = vec2<f32>(128.5 / 256.0, 0.5 / 25.0);
    }
    let ramp = textureSample(ramp_lut_texture, ramp_lut_sampler, ramp_uv);

    // Uniform skeleton: frozen fields are consumed by MAT-03..MAT-06.
    // All placeholder terms multiply by 0.0, so the probe path stays
    // base_color * ramp while every field is wired into the static branches.
    var preset_neutral = 1.0;
    @if(PRESET_GENSHIN) {
        // Genshin Classic skeleton: ILM (`packed_map_a`) + 10-row day/night
        // Ramp; hard-edge Blinn-Phong specular and MetalMap marginal in MAT-04.
        preset_neutral = 1.0 + 0.0 * (
            f32(material.flags) +
            f32(material.material_kind) +
            f32(material.packed_map_b_role) +
            material.ramp_shadow_range +
            material.specular_color.r + material.specular_color.g +
            material.specular_color.b + material.specular_color.a
        );
    }
    @if(PRESET_ZZZ) {
        // ZZZ Hybrid PBR skeleton: Mix1 (`packed_map_a`) + Mix0 (`packed_map_b`)
        // + 5x5 curve atlas + optional MatCap array; stylized GGX in MAT-05.
        preset_neutral = 1.0 + 0.0 * (
            f32(material.flags) +
            f32(material.material_kind) +
            f32(material.packed_map_b_role) +
            material.ramp_shadow_range +
            material.matcap_tint.r + material.matcap_tint.g +
            material.matcap_tint.b + material.matcap_tint.a
        );
    }

    var color = base_color.rgb * ramp.rgb * packed_map_a_neutral.rgb *
        packed_map_b_neutral.rgb * preset_neutral;

    @if(PRESET_GENSHIN) {
        color = color * vec3<f32>(1.0, 1.0, 1.0);
    }
    @if(PRESET_ZZZ) {
        color = color * vec3<f32>(1.0, 1.0, 1.0);
    }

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
        // FaceSDF threshold is the swizzled R channel (single-channel 16-bit
        // texture); full horizontal-projected SDF math lands in MAT-06.
        color = color * packed_map_b.a;
    }

    @if(DEPTH_EDGE_LIGHT_ENABLED)
    color = color * (1.0 + material.reserved.x);
    @if(HAIR_SHADOW_ENABLED)
    color = color * (1.0 + material.reserved.x);

    let _unused_probe_input = in.position;
    return vec4<f32>(color, 1.0);
}
