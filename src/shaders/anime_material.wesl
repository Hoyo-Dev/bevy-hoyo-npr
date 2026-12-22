// Formal AnimeCharacterMaterial WESL shader (MAT-01 / MAT-04).
//
// Shared entry for the main forward pass and the prepass:
// - `PREPASS_PIPELINE` selects the prepass fragment entry (writes view-space
//   normals for NormalPrepass / deferred prepass).
// - `PRESET_GENSHIN` implements the GenshinClassic shading path (ILM +
//   10-row day/night Ramp + hard-edge Blinn-Phong specular + MetalMap/HairSpec).
// - `PRESET_ZZZ` keeps the MAT-01 placeholder skeleton until MAT-05 lands.
// - `HAS_NORMAL_MAP`, `HAS_MATCAP_ARRAY`, `FACE_SDF_ENABLED`,
//   `DEPTH_EDGE_LIGHT_ENABLED` and `HAIR_SHADOW_ENABLED` gate optional slots
//   and screen-space features statically.

@if(PREPASS_PIPELINE)
import bevy_pbr::prepass::io::VertexOutput;
@if(!PREPASS_PIPELINE)
import bevy_pbr::render::forward_io::VertexOutput;

// Shared shading math library (MAT-03).
import super::common::math::{apply_swizzle, swizzle_channel, safe_normalize, saturate, half_lambert};
import super::common::lighting::{genshin_hard_specular, analytic_hair_highlight};
import super::common::ramp::{
    genshin_ramp_u, genshin_zone, genshin_ramp_row_v, blend_day_night,
};
// View uniforms and the scene directional light list (group 0, Bevy built-in).
import bevy_pbr::render::mesh_view_bindings::{view, lights};

const GENSHIN_SPEC_SHININESS: f32 = 32.0;
const GENSHIN_HAIR_SHININESS: f32 = 16.0;
const GENSHIN_METAL_DIFFUSE_GAIN: f32 = 2.0;
const GENSHIN_METAL_VIEW_SHIFT: f32 = 0.1;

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
// 0=R, 1=G, 2=B, 3=A, 4=One, 5=Zero. The single-channel selector comes from
// `common::math`; this wrapper keeps the MAT-01 helper name for callers.
fn apply_channel_swizzle(texel: vec4<f32>, swizzle: vec4<u32>) -> vec4<f32> {
    return vec4<f32>(
        swizzle_channel(texel, swizzle.x),
        swizzle_channel(texel, swizzle.y),
        swizzle_channel(texel, swizzle.z),
        swizzle_channel(texel, swizzle.w)
    );
}

// Main directional light direction pointing from the surface towards the light.
// Falls back to a fixed +Z direction when the view has no directional light or
// the light direction is degenerate, so there is never a NaN / black frame.
fn genshin_light_direction() -> vec3<f32> {
    var direction = vec3<f32>(0.0, 0.0, 1.0);
    if (lights.n_directional_lights > 0u) {
        let candidate = safe_normalize(lights.directional_lights[0].direction_to_light);
        if (dot(candidate, candidate) > 0.5) {
            direction = candidate;
        }
    }
    return direction;
}

// Deterministic tangent fallback when the mesh has no TANGENT attribute.
fn genshin_fallback_tangent(normal: vec3<f32>) -> vec3<f32> {
    let candidate = cross(normal, vec3<f32>(0.0, 1.0, 0.0));
    if (dot(candidate, candidate) < 1e-4) {
        return vec3<f32>(1.0, 0.0, 0.0);
    }
    return safe_normalize(candidate);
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
    var color = vec3<f32>(1.0);

    @if(PRESET_ZZZ) {
        // MAT-01 ZzzHybridPbr placeholder skeleton (MAT-05 replaces it).
        // Fixed texel-center probe coordinates keep results deterministic.
        let probe_uv = vec2<f32>(16.5 / 64.0, 16.5 / 64.0);
        let base_color = textureSample(base_color_texture, base_color_sampler, probe_uv);

        let packed_map_a_texel = textureSample(packed_map_a_texture, packed_map_a_sampler, probe_uv);
        let packed_map_a = apply_swizzle(packed_map_a_texel, material.swizzle_packed_map_a);
        let packed_map_b_texel = textureSample(packed_map_b_texture, packed_map_b_sampler, probe_uv);
        let packed_map_b = apply_channel_swizzle(packed_map_b_texel, material.swizzle_packed_map_b);
        let packed_map_a_neutral = packed_map_a * 0.0 + vec4<f32>(1.0);
        let packed_map_b_neutral = packed_map_b * 0.0 + vec4<f32>(1.0);

        let ramp_uv = vec2<f32>(128.5 / 256.0, 0.5 / 25.0);
        let ramp = textureSample(ramp_lut_texture, ramp_lut_sampler, ramp_uv);

        let preset_neutral = 1.0 + 0.0 * (
            f32(material.flags) +
            f32(material.material_kind) +
            f32(material.packed_map_b_role) +
            material.ramp_shadow_range +
            material.matcap_tint.r + material.matcap_tint.g +
            material.matcap_tint.b + material.matcap_tint.a
        );

        color = base_color.rgb * ramp.rgb * packed_map_a_neutral.rgb *
            packed_map_b_neutral.rgb * preset_neutral;

        @if(HAS_NORMAL_MAP) {
            let normal_sample = textureSample(normal_texture, normal_sampler, probe_uv);
            color = color * normal_sample.b;
        }
        @if(HAS_MATCAP_ARRAY) {
            let matcap_sample = textureSample(matcap_array_texture, matcap_array_sampler, probe_uv, 0);
            color = color * matcap_sample.a;
        }
        @if(FACE_SDF_ENABLED) {
            color = color * packed_map_b.a;
        }
    }

    @if(PRESET_GENSHIN) {
        // Real GenshinClassic shading (MAT-04).
        var uv = vec2<f32>(0.5, 0.5);
        @if(VERTEX_UVS_A) {
            uv = in.uv;
        }
        var vertex_color = vec4<f32>(1.0);
        @if(VERTEX_COLORS) {
            vertex_color = in.color;
        }
        var world_tangent = vec3<f32>(0.0);
        @if(VERTEX_TANGENTS) {
            world_tangent = in.world_tangent.xyz;
        }

        let base_color = textureSample(base_color_texture, base_color_sampler, uv).rgb;
        // ILM (LightMap): R highlight/metal multiplier, G shadow AO/weight,
        // B hard-edge specular threshold, A material zone id.
        let ilm = apply_swizzle(
            textureSample(packed_map_a_texture, packed_map_a_sampler, uv),
            material.swizzle_packed_map_a,
        );
        let packed_map_b = apply_swizzle(
            textureSample(packed_map_b_texture, packed_map_b_sampler, uv),
            material.swizzle_packed_map_b,
        );

        let normal = safe_normalize(in.world_normal);
        let light_dir = genshin_light_direction();
        let to_view = safe_normalize(view.world_position - in.world_position.xyz);
        let half_dir = safe_normalize(light_dir + to_view);

        // Half-Lambert * vertex color R * ILM.G drives the Ramp U coordinate.
        let shadow_weight = half_lambert(dot(normal, light_dir)) *
            saturate(vertex_color.r) * saturate(ilm.g);
        let ramp_u = genshin_ramp_u(shadow_weight, material.ramp_shadow_range);
        let zone = genshin_zone(ilm.a);
        // Day and night rows are sampled independently to avoid row bleeding.
        let ramp_day = textureSample(
            ramp_lut_texture,
            ramp_lut_sampler,
            vec2<f32>(ramp_u, genshin_ramp_row_v(zone, false)),
        ).rgb;
        let ramp_night = textureSample(
            ramp_lut_texture,
            ramp_lut_sampler,
            vec2<f32>(ramp_u, genshin_ramp_row_v(zone, true)),
        ).rgb;
        let day_night_weight = clamp(material.reserved.x, 0.0, 1.0);
        let ramp_color = blend_day_night(ramp_day, ramp_night, day_night_weight);

        let kind = material.material_kind;
        let role = material.packed_map_b_role;
        let is_metal = kind == 3u || role == 2u;
        let is_hair = kind == 2u || role == 3u;

        var diffuse = base_color * ramp_color;
        let spec_base = material.specular_color.rgb * material.specular_color.a;
        let hard_spec = genshin_hard_specular(
            dot(normal, half_dir),
            GENSHIN_SPEC_SHININESS,
            ilm.b,
        );
        var specular = spec_base * ilm.r * hard_spec;

        if (is_metal) {
            // Offset the MetalMap lookup by view-space normal XY scaled by
            // (MetalMap.B - 0.5) and drive metal diffuse/specular masquerade.
            let view_normal = safe_normalize(
                (view.view_from_world * vec4<f32>(normal, 0.0)).xyz
            );
            let metal_uv = uv + view_normal.xy *
                (packed_map_b.b - 0.5) * GENSHIN_METAL_VIEW_SHIFT;
            let metal_map = apply_swizzle(
                textureSample(packed_map_b_texture, packed_map_b_sampler, metal_uv),
                material.swizzle_packed_map_b,
            );
            diffuse = diffuse * (metal_map.g * GENSHIN_METAL_DIFFUSE_GAIN);
            specular = specular * metal_map.r;
        }
        if (is_hair) {
            var tangent = world_tangent;
            if (dot(tangent, tangent) < 1e-6) {
                tangent = genshin_fallback_tangent(normal);
            }
            let tangent_n = safe_normalize(tangent);
            let hair_highlight = analytic_hair_highlight(
                tangent_n,
                normal,
                half_dir,
                GENSHIN_HAIR_SHININESS,
                packed_map_b.g - 0.5,
                packed_map_b.r,
                packed_map_b.b,
            );
            specular = specular + spec_base * ilm.r * hair_highlight;
        }

        color = diffuse + specular;

        @if(HAS_NORMAL_MAP) {
            let normal_sample = textureSample(normal_texture, normal_sampler, uv);
            color = color * normal_sample.b;
        }
        @if(HAS_MATCAP_ARRAY) {
            let matcap_sample = textureSample(matcap_array_texture, matcap_array_sampler, uv, 0);
            color = color * matcap_sample.a;
        }
        @if(FACE_SDF_ENABLED) {
            // Face SDF threshold texture is single-channel; full SDF shading
            // lands in MAT-06 (neutral here).
            color = color * packed_map_b.a;
        }
    }

    @if(DEPTH_EDGE_LIGHT_ENABLED)
    color = color * (1.0 + 0.0 * material.reserved.y);
    @if(HAIR_SHADOW_ENABLED)
    color = color * (1.0 + 0.0 * material.reserved.y);

    let _unused_probe_input = in.position;
    return vec4<f32>(color, 1.0);
}
