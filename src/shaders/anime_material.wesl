// Formal AnimeCharacterMaterial WESL shader (MAT-01 / MAT-04 / MAT-05).
//
// Shared entry for the main forward pass and the prepass:
// - `PREPASS_PIPELINE` selects the prepass fragment entry (writes view-space
//   normals for NormalPrepass / deferred prepass).
// - `PRESET_GENSHIN` implements the GenshinClassic shading path (ILM +
//   10-row day/night Ramp + hard-edge Blinn-Phong specular + MetalMap/HairSpec).
// - `PRESET_ZZZ` implements the ZzzHybridPbr shading path (Mix1 + Mix0 +
//   5x5 Ramp atlas + MatCap array + stylized GGX + analytic hair highlight).
// - `HAS_NORMAL_MAP`, `HAS_MATCAP_ARRAY`, `FACE_SDF_ENABLED`,
//   `DEPTH_EDGE_LIGHT_ENABLED` and `HAIR_SHADOW_ENABLED` gate optional slots
//   and screen-space features statically.

@if(PREPASS_PIPELINE)
import bevy_pbr::prepass::io::VertexOutput;
@if(!PREPASS_PIPELINE)
import bevy_pbr::render::forward_io::VertexOutput;

// Shared shading math library (MAT-03).
import super::common::math::{
    apply_swizzle, swizzle_channel, safe_normalize, saturate, half_lambert,
    decode_mix0_masks, matcap_layer_index,
};
import super::common::lighting::{
    genshin_hard_specular, analytic_hair_highlight, zzz_stylized_ggx,
    depth_edge_light_falloff,
};
import super::common::ramp::{
    genshin_ramp_u, genshin_zone, genshin_ramp_row_v, blend_day_night,
    zzz_shading_id, zzz_ramp_u, zzz_ramp_row_v,
};
import super::common::sdf::{
    face_sdf_project_xz, face_sdf_light_xz, face_sdf_sample_coords,
    face_sdf_light_factor, face_sdf_shadow,
};
// View uniforms and the scene directional light list (group 0, Bevy built-in).
import bevy_pbr::render::mesh_view_bindings::{view, lights};
// Bindless path (PERF-01): per-mesh instance metadata carries the material slab
// slot, and Bevy's global bindless arrays hold textures/samplers.
@if(BINDLESS)
import bevy_pbr::render::mesh_bindings::mesh;
@if(BINDLESS)
import bevy_render::bindless::{
    bindless_samplers_filtering,
    bindless_textures_2d,
    bindless_textures_2d_array,
};
// Scene directional shadow sampling (FACE-03). The view bind group always
// exposes the directional shadow map + comparison sampler, so the face branch
// can receive external StandardMaterial shadows independently of the
// character's own NotShadowCaster self-shadow mask.
@if(!PREPASS_PIPELINE)
import bevy_pbr::render::shadows;
@if(!PREPASS_PIPELINE)
import bevy_pbr::render::mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT;
// Screen-space contact shadows (FACE-03). Mirrors Bevy's PBR
// `calculate_contact_shadow` raymarch over the shared depth prepass.
@if(CONTACT_SHADOWS && DEPTH_PREPASS && !PREPASS_PIPELINE)
import bevy_pbr::render::mesh_view_bindings::{contact_shadows_settings, globals, depth_prepass_texture};
@if(CONTACT_SHADOWS && DEPTH_PREPASS && !PREPASS_PIPELINE)
import bevy_pbr::render::utils::interleaved_gradient_noise;
@if(CONTACT_SHADOWS && DEPTH_PREPASS && !PREPASS_PIPELINE)
import bevy_pbr::ssr::raymarch;

// Screen-space depth edge light helpers (OUT-02). `prepass_depth` /
// `prepass_normal` are only defined when DEPTH_PREPASS / NORMAL_PREPASS are
// active; the calls below are additionally guarded by those shader-defs.
@if(!PREPASS_PIPELINE)
import bevy_pbr::prepass::utils as prepass_utils;
@if(!PREPASS_PIPELINE)
import bevy_pbr::render::view_transformations::{depth_ndc_to_view_z, position_world_to_ndc};
// Screen-space hair mask (FACE-02). The R8Unorm mask shares the view
// transmission texture slot (view bind group bindings 24/25), keeping the
// frozen material 1..=12 texture/sampler layout intact.
@if(HAIR_SHADOW_ENABLED && DEPTH_PREPASS && VIEW_TRANSMISSION_TEXTURE && !PREPASS_PIPELINE)
import bevy_pbr::render::mesh_view_bindings::{view_transmission_texture, view_transmission_sampler};

const GENSHIN_SPEC_SHININESS: f32 = 32.0;
// Fallback used when `material.hair_shininess <= 0.0` (or non-finite).
const HAIR_SHININESS_FALLBACK: f32 = 16.0;
const GENSHIN_METAL_DIFFUSE_GAIN: f32 = 2.0;
const GENSHIN_METAL_VIEW_SHIFT: f32 = 0.1;
const FACE_SDF_SOFTNESS: f32 = 0.1;

// Mirrors `src/outline/edge_light.rs` (OUT-02 CPU reference).
const EDGE_LIGHT_BASE_PIXELS: f32 = 1.5;
const EDGE_LIGHT_REFERENCE_DEPTH: f32 = 5.0;
const EDGE_LIGHT_MIN_PIXEL_SCALE: f32 = 0.5;
const EDGE_LIGHT_MAX_PIXEL_SCALE: f32 = 3.0;
const EDGE_LIGHT_RELATIVE_DEPTH_THRESHOLD: f32 = 0.02;
const EDGE_LIGHT_MIN_DEPTH_THRESHOLD: f32 = 0.01;
const EDGE_LIGHT_STRENGTH: f32 = 0.65;
const MAY_DISCARD_ALPHA_THRESHOLD: f32 = 0.5;

// Mirrors `src/face/contact_shadow.rs` (FACE-03 CPU reference).
const FACE_SHADOW_MAX_DARKENING: f32 = 0.55;
const CONTACT_SHADOW_MIN_MULTIPLIER: f32 = 0.55;

// Mirrors `src/face/hair_shadow.rs` (FACE-02 CPU reference).
const HAIR_SHADOW_REFERENCE_DEPTH: f32 = 5.0;
const HAIR_SHADOW_BASE_PIXELS: f32 = 16.0;
const HAIR_SHADOW_MIN_PIXEL_SCALE: f32 = 0.5;
const HAIR_SHADOW_MAX_PIXEL_SCALE: f32 = 2.0;
const HAIR_SHADOW_DEPTH_BIAS: f32 = 0.0001;
const HAIR_SHADOW_STRENGTH: f32 = 0.65;
const HAIR_SHADOW_MIN_COVERAGE: f32 = 0.25;
const HAIR_SHADOW_FULL_COVERAGE: f32 = 0.75;
const HAIR_SHADOW_TINT: vec3<f32> = vec3<f32>(0.35, 0.32, 0.45);

struct AnimeMaterialUniform {
    material_kind: u32,
    flags: u32,
    specular_color: vec4<f32>,
    matcap_tint: vec4<f32>,
    swizzle_packed_map_a: vec4<u32>,
    swizzle_packed_map_b: vec4<u32>,
    packed_map_b_role: u32,
    ramp_shadow_range: f32,
    // `.x` = clamped day/night weight (0 = day, 1 = night); `.y` = Blend
    // alpha pass-through flag (1 = AnimeAlphaMode::Blend); `.z` reserved.
    reserved: vec3<f32>,
    // Analytic hair highlight exponent (`SP Shininess`); <= 0 falls back to 16.
    hair_shininess: f32,
    // Linear RGB day shadow tint + `.w` enable flag (1 = enabled, 0 = off).
    face_shadow_day: vec4<f32>,
    // Linear RGB night shadow tint + `.w` enable flag (1 = enabled, 0 = off).
    face_shadow_night: vec4<f32>,
    // Alpha-mask cutoff (Mask mode) and material alpha multiplier (Mask/Blend).
    alpha_cutoff: f32,
    alpha_multiplier: f32,
}

// Facial lighting uniform (MAT-06): head world axes plus optional horizontal
// light rotation. Bound independently at binding 13.
struct AnimeFaceUniform {
    face_forward: vec4<f32>,
    face_right: vec4<f32>,
    light_xz_rotation: f32,
    reserved: vec3<f32>,
}

// Binding layout frozen by docs/architecture.md §3.3:
// uniform 0, six texture2d slots at 1/3/5/7/9/11 (matcap_array at 11 is a
// texture_2d_array) and six sampler slots at 2/4/6/8/10/12. Binding 13 is the
// independent AnimeFaceUniform (MAT-06), unrelated to the texture budget.
//
// Bindless mode (PERF-01): Bevy replaces the per-material bindings with a
// bindless index table at binding 0 plus global bindless arrays (textures and
// samplers) and buffer binding arrays for the two uniforms at bindings 10/11.
// The index table keeps the same 0..14 field numbering as the frozen layout.
@if(BINDLESS) {
struct AnimeMaterialIndices {
    material: u32,
    base_color_texture: u32,
    base_color_sampler: u32,
    normal_texture: u32,
    normal_sampler: u32,
    packed_map_a_texture: u32,
    packed_map_a_sampler: u32,
    packed_map_b_texture: u32,
    packed_map_b_sampler: u32,
    ramp_lut_texture: u32,
    ramp_lut_sampler: u32,
    matcap_array_texture: u32,
    matcap_array_sampler: u32,
    face_uniform: u32,
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<storage> anime_material_indices: array<AnimeMaterialIndices>;
@group(constants::MATERIAL_BIND_GROUP) @binding(10) var<storage> anime_material_array: array<AnimeMaterialUniform>;
@group(constants::MATERIAL_BIND_GROUP) @binding(11) var<storage> anime_face_uniform_array: array<AnimeFaceUniform>;
}
@if(!BINDLESS) {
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
@group(constants::MATERIAL_BIND_GROUP) @binding(13) var<uniform> face_uniform: AnimeFaceUniform;
}

@if(BINDLESS)
fn anime_material_slot(instance_index: u32) -> u32 {
    return mesh[instance_index].material_and_lightmap_bind_group_slot & 0xffffu;
}

fn anime_material_uniform(slot: u32) -> AnimeMaterialUniform {
    @if(BINDLESS) {
        return anime_material_array[anime_material_indices[slot].material];
    }
    @if(!BINDLESS) {
        return material;
    }
}

fn anime_face_uniform_data(slot: u32) -> AnimeFaceUniform {
    @if(BINDLESS) {
        return anime_face_uniform_array[anime_material_indices[slot].face_uniform];
    }
    @if(!BINDLESS) {
        return face_uniform;
    }
}

// Analytic hair highlight exponent (`SP Shininess`). Non-positive/invalid
// values fall back to 16.0 so old configs and zeroed uniforms stay safe.
fn anime_hair_shininess(mat: AnimeMaterialUniform) -> f32 {
    if (mat.hair_shininess > 0.0) {
        return mat.hair_shininess;
    }
    return HAIR_SHININESS_FALLBACK;
}

// Whether the Face material uses independent day/night shadow tints instead of
// the generic `ramp_lut` color (any `.w` enable flag set).
fn anime_face_shadow_tint_enabled(mat: AnimeMaterialUniform) -> bool {
    return (mat.face_shadow_day.w + mat.face_shadow_night.w) > 0.0;
}

// Soft Face independent shadow tint factor mirroring
// `shading_ref::face_shadow_tint_factor`: interpolate day/night tint by
// `day_night_weight`, then lerp `[1,1,1]` -> shadow_tint by the FaceSDF factor.
fn anime_face_shadow_tint_factor(
    mat: AnimeMaterialUniform,
    face_shadow: f32,
    day_night_weight: f32,
) -> vec3<f32> {
    let day = mix(
        vec3<f32>(1.0),
        mat.face_shadow_day.rgb,
        clamp(mat.face_shadow_day.w, 0.0, 1.0),
    );
    let night = mix(
        vec3<f32>(1.0),
        mat.face_shadow_night.rgb,
        clamp(mat.face_shadow_night.w, 0.0, 1.0),
    );
    let shadow_tint = mix(day, night, clamp(day_night_weight, 0.0, 1.0));
    return mix(vec3<f32>(1.0), shadow_tint, clamp(face_shadow, 0.0, 1.0));
}

fn anime_sample_base_color(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    @if(BINDLESS) {
        return textureSample(
            bindless_textures_2d[anime_material_indices[slot].base_color_texture],
            bindless_samplers_filtering[anime_material_indices[slot].base_color_sampler],
            uv,
        );
    }
    @if(!BINDLESS) {
        return textureSample(base_color_texture, base_color_sampler, uv);
    }
}

fn anime_sample_normal(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    @if(BINDLESS) {
        return textureSample(
            bindless_textures_2d[anime_material_indices[slot].normal_texture],
            bindless_samplers_filtering[anime_material_indices[slot].normal_sampler],
            uv,
        );
    }
    @if(!BINDLESS) {
        return textureSample(normal_texture, normal_sampler, uv);
    }
}

fn anime_sample_packed_map_a(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    @if(BINDLESS) {
        return textureSample(
            bindless_textures_2d[anime_material_indices[slot].packed_map_a_texture],
            bindless_samplers_filtering[anime_material_indices[slot].packed_map_a_sampler],
            uv,
        );
    }
    @if(!BINDLESS) {
        return textureSample(packed_map_a_texture, packed_map_a_sampler, uv);
    }
}

fn anime_sample_packed_map_b(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    @if(BINDLESS) {
        return textureSample(
            bindless_textures_2d[anime_material_indices[slot].packed_map_b_texture],
            bindless_samplers_filtering[anime_material_indices[slot].packed_map_b_sampler],
            uv,
        );
    }
    @if(!BINDLESS) {
        return textureSample(packed_map_b_texture, packed_map_b_sampler, uv);
    }
}

fn anime_sample_ramp_lut(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    @if(BINDLESS) {
        return textureSample(
            bindless_textures_2d[anime_material_indices[slot].ramp_lut_texture],
            bindless_samplers_filtering[anime_material_indices[slot].ramp_lut_sampler],
            uv,
        );
    }
    @if(!BINDLESS) {
        return textureSample(ramp_lut_texture, ramp_lut_sampler, uv);
    }
}

fn anime_sample_matcap(slot: u32, uv: vec2<f32>, layer: u32) -> vec4<f32> {
    @if(BINDLESS) {
        return textureSample(
            bindless_textures_2d_array[anime_material_indices[slot].matcap_array_texture],
            bindless_samplers_filtering[anime_material_indices[slot].matcap_array_sampler],
            uv,
            i32(layer),
        );
    }
    @if(!BINDLESS) {
        return textureSample(matcap_array_texture, matcap_array_sampler, uv, i32(layer));
    }
}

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

// Screen-space bang shadow mask (FACE-02). Offsets the fragment screen
// coordinate toward the view-space projected main light, samples the R8Unorm
// hair mask, and compares the shared DepthPrepass (reverse-Z: closer samples
// have a greater depth value) to decide whether hair occludes this face pixel.
@if(HAIR_SHADOW_ENABLED && DEPTH_PREPASS && VIEW_TRANSMISSION_TEXTURE && !PREPASS_PIPELINE)
fn anime_hair_shadow_mask(frag_coord: vec4<f32>, viewport_size: vec2<f32>) -> f32 {
    let current_depth = frag_coord.z;
    let current_view_z = depth_ndc_to_view_z(current_depth);
    let view_depth = max(abs(current_view_z), 1e-4);
    let world_light = genshin_light_direction();
    let view_light = (view.view_from_world * vec4<f32>(world_light, 0.0)).xyz;
    // View space is +Y up; screen pixel space is +Y down.
    let screen_light = vec2<f32>(view_light.x, -view_light.y);
    var screen_dir = vec2<f32>(0.0, 1.0);
    let xy_len = length(screen_light);
    if (xy_len > 1e-4) {
        screen_dir = screen_light / xy_len;
    }
    let pixel_scale = clamp(
        view_depth / HAIR_SHADOW_REFERENCE_DEPTH,
        HAIR_SHADOW_MIN_PIXEL_SCALE,
        HAIR_SHADOW_MAX_PIXEL_SCALE,
    );
    let offset_pixels = screen_dir * (HAIR_SHADOW_BASE_PIXELS * pixel_scale);
    let max_coord = max(viewport_size - vec2<f32>(1.0), vec2<f32>(0.0));
    let sample_pixel = clamp(frag_coord.xy + offset_pixels, vec2<f32>(0.0), max_coord);
    let sample_uv = sample_pixel / max(viewport_size, vec2<f32>(1.0));
    let coverage = textureSampleLevel(
        view_transmission_texture,
        view_transmission_sampler,
        sample_uv,
        0.0,
    ).r;
    if (coverage <= HAIR_SHADOW_MIN_COVERAGE) {
        return 0.0;
    }
    let sample_depth = prepass_utils::prepass_depth(
        vec4<f32>(sample_pixel, 0.0, 0.0),
        0u,
    );
    if (!(sample_depth > current_depth + HAIR_SHADOW_DEPTH_BIAS)) {
        return 0.0;
    }
    let t = clamp(
        (coverage - HAIR_SHADOW_MIN_COVERAGE) /
            (HAIR_SHADOW_FULL_COVERAGE - HAIR_SHADOW_MIN_COVERAGE),
        0.0,
        1.0,
    );
    let falloff = t * t * (3.0 - 2.0 * t);
    return falloff * HAIR_SHADOW_STRENGTH;
}

// External scene directional shadow visibility for the main directional light
// (FACE-03): 1.0 = lit, 0.0 = fully shadowed. Returns 1.0 when shadows are
// disabled on the light, so scenes without shadow maps are pixel-identical to
// the pre-FACE-03 baseline.
@if(!PREPASS_PIPELINE)
fn anime_directional_shadow_visibility(
    world_position: vec4<f32>,
    world_normal: vec3<f32>,
    frag_coord: vec2<f32>,
) -> f32 {
    if (lights.n_directional_lights == 0u) {
        return 1.0;
    }
    let light = &lights.directional_lights[0u];
    if ((light.flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) == 0u) {
        return 1.0;
    }
    let view_z = dot(
        vec4<f32>(
            view.view_from_world[0].z,
            view.view_from_world[1].z,
            view.view_from_world[2].z,
            view.view_from_world[3].z,
        ),
        world_position,
    );
    return clamp(
        shadows::fetch_directional_shadow(
            0u,
            world_position,
            world_normal,
            view_z,
            frag_coord,
        ),
        0.0,
        1.0,
    );
}

// Screen-space contact shadow visibility (FACE-03), mirroring Bevy's PBR
// `calculate_contact_shadow`: 1.0 = lit, 0.0 = fully occluded. Only compiled
// when the camera has both `ContactShadows` and `DepthPrepass`.
@if(CONTACT_SHADOWS && DEPTH_PREPASS && !PREPASS_PIPELINE)
fn anime_contact_shadow_visibility(
    world_position: vec3<f32>,
    frag_coord: vec2<f32>,
    light_dir: vec3<f32>,
) -> f32 {
    let steps = contact_shadows_settings.linear_steps;
    if (steps == 0u) {
        return 1.0;
    }
    let noise = interleaved_gradient_noise(frag_coord, globals.frame_count);
    let depth_size = vec2<f32>(textureDimensions(depth_prepass_texture));
    var rm = raymarch::depth_ray_march_new_from_depth(depth_size);
    raymarch::depth_ray_march_from_cs(&rm, position_world_to_ndc(world_position));
    raymarch::depth_ray_march_to_ws(
        &rm,
        world_position + light_dir * contact_shadows_settings.length,
    );
    rm.linear_steps = steps;
    rm.depth_thickness_linear_z = contact_shadows_settings.thickness;
    rm.march_behind_surfaces = true;
    rm.jitter = noise;
    let rm_result = raymarch::depth_ray_march_march(&rm);
    if (rm_result.hit) {
        return clamp(
            (rm_result.hit_penetration_frac - 0.5) / (1.0 - 0.5),
            0.0,
            1.0,
        );
    }
    return 1.0;
}

// Deterministic tangent fallback when the mesh has no TANGENT attribute.
fn genshin_fallback_tangent(normal: vec3<f32>) -> vec3<f32> {
    let candidate = cross(normal, vec3<f32>(0.0, 1.0, 0.0));
    if (dot(candidate, candidate) < 1e-4) {
        return vec3<f32>(1.0, 0.0, 0.0);
    }
    return safe_normalize(candidate);
}

// ZZZ tangent-space normal-map perturbation. `normal_sample` is the raw linear
// normal texel; neutral [128,128,255] decodes to (0,0,1) so the existing ZZZ
// baseline (flat golden normal map) stays pixel-identical. Missing vertex
// tangents safely fall back to `genshin_fallback_tangent`.
fn zzz_apply_normal_map(
    world_normal: vec3<f32>,
    tangent_xyz: vec3<f32>,
    tangent_w: f32,
    normal_sample: vec3<f32>,
) -> vec3<f32> {
    var decoded_xy = normal_sample.xy * 2.0 - vec2<f32>(1.0, 1.0);
    if (abs(decoded_xy.x) < 0.01) {
        decoded_xy.x = 0.0;
    }
    if (abs(decoded_xy.y) < 0.01) {
        decoded_xy.y = 0.0;
    }
    // Flat/neutral normal maps are a bit-exact no-op (baseline preservation).
    if (decoded_xy.x == 0.0 && decoded_xy.y == 0.0) {
        return safe_normalize(world_normal);
    }
    let n = safe_normalize(world_normal);
    var tangent = tangent_xyz;
    var w_sign = select(-1.0, 1.0, tangent_w >= 0.0);
    let orthogonal = tangent - n * dot(n, tangent);
    if (dot(orthogonal, orthogonal) < 1e-8) {
        tangent = genshin_fallback_tangent(n);
        w_sign = 1.0;
    } else {
        tangent = safe_normalize(orthogonal);
    }
    let bitangent = cross(n, tangent) * w_sign;
    let z = sqrt(max(1.0 - dot(decoded_xy, decoded_xy), 0.0));
    let local = vec3<f32>(decoded_xy.x, decoded_xy.y, z);
    let perturbed = safe_normalize(tangent * local.x + bitangent * local.y + n * local.z);
    if (dot(perturbed, perturbed) > 0.5) {
        return perturbed;
    }
    return n;
}

// Shared FaceSDF evaluation for both presets (`docs/asset_spec.md` §3.5).
// Projects L onto XZ, rotates it by `light_xz_rotation`, flips U for
// `dot(R, L) > 0`, samples the threshold from `packed_map_b` and returns the
// soft shadow weight in [0, 1]. The threshold itself is never biased.
fn anime_face_sdf_shadow(uv: vec2<f32>, light_dir: vec3<f32>, slot: u32) -> f32 {
    let face_data = anime_face_uniform_data(slot);
    let mat = anime_material_uniform(slot);
    let face_forward_xz = face_sdf_project_xz(
        face_data.face_forward.xyz,
        vec2<f32>(0.0, 1.0),
    );
    let face_right_xz = face_sdf_project_xz(
        face_data.face_right.xyz,
        vec2<f32>(1.0, 0.0),
    );
    let light_xz = face_sdf_light_xz(light_dir, face_data.light_xz_rotation);
    let s = face_sdf_light_factor(face_forward_xz, light_xz);
    let sdf_uv = face_sdf_sample_coords(uv, face_right_xz, light_xz);
    let sdf_texel = apply_swizzle(
        anime_sample_packed_map_b(slot, sdf_uv),
        mat.swizzle_packed_map_b,
    );
    return face_sdf_shadow(s, sdf_texel.r, FACE_SDF_SOFTNESS);
}

@if(PREPASS_PIPELINE)
@fragment
fn fragment(
    in: VertexOutput,
    @builtin(front_facing) is_front_facing: bool,
) -> @location(0) vec4<f32> {
    var slot = 0u;
    @if(BINDLESS) {
        slot = anime_material_slot(in.instance_index);
    }
    // Alpha discard guard shared with the main pass so masked materials keep
    // their prepass depth/normal consistent (MAY_DISCARD shader-def).
    @if(MAY_DISCARD && VERTEX_UVS_A) {
        let prepass_mat = anime_material_uniform(slot);
        let prepass_alpha =
            anime_sample_base_color(slot, in.uv).a * prepass_mat.alpha_multiplier;
        if (prepass_alpha < prepass_mat.alpha_cutoff) {
            discard;
        }
    }
    // Prepass writes view-space normals (DepthPrepass / NormalPrepass).
    // Material preset and lighting branches stay in the main entry below.
    // Back faces of double-sided materials flip their normal so both the
    // depth-edge-light rim and the lit shading agree with the visible side.
    var normal = vec3<f32>(0.0, 0.0, 1.0);
    @if(NORMAL_PREPASS_OR_DEFERRED_PREPASS)
    normal = select(-in.world_normal, in.world_normal, is_front_facing);
    return vec4<f32>(normalize(normal) * 0.5 + vec3<f32>(0.5), 1.0);
}

@if(!PREPASS_PIPELINE)
@fragment
fn fragment(
    in: VertexOutput,
    @builtin(front_facing) is_front_facing: bool,
) -> @location(0) vec4<f32> {
    var slot = 0u;
    @if(BINDLESS) {
        slot = anime_material_slot(in.instance_index);
    }
    let mat = anime_material_uniform(slot);
    var base_alpha_uv = vec2<f32>(0.5, 0.5);
    @if(VERTEX_UVS_A) {
        base_alpha_uv = in.uv;
    }
    // Back faces of double-sided materials receive a flipped world normal so
    // lighting on the inner side of cloth/cape cards does not turn black.
    let world_normal = select(-in.world_normal, in.world_normal, is_front_facing);
    @if(MAY_DISCARD && VERTEX_UVS_A) {
        let discard_alpha =
            anime_sample_base_color(slot, in.uv).a * mat.alpha_multiplier;
        if (discard_alpha < mat.alpha_cutoff) {
            discard;
        }
    }
    var color = vec3<f32>(1.0);
    var hair_shadow = 0.0;
    var face_shadow = 0.0;
    @if(HAIR_SHADOW_ENABLED && DEPTH_PREPASS && VIEW_TRANSMISSION_TEXTURE && !PREPASS_PIPELINE) {
        @if(FACE_SDF_ENABLED) {
            if (mat.material_kind == 1u) {
                hair_shadow = anime_hair_shadow_mask(in.position, view.viewport.zw);
            }
        }
    }

    @if(PRESET_ZZZ) {
        // Real ZzzHybridPbr shading (MAT-05).
        var uv = vec2<f32>(0.5, 0.5);
        @if(VERTEX_UVS_A) {
            uv = in.uv;
        }
        var world_tangent = vec3<f32>(0.0);
        @if(VERTEX_TANGENTS) {
            world_tangent = in.world_tangent.xyz;
        }

        let base_color = anime_sample_base_color(slot, uv).rgb;

        // Mix1 (packed_map_a): R ShadingID, G Metallic, B SpecularMask.
        let mix1 = apply_swizzle(
            anime_sample_packed_map_a(slot, uv),
            mat.swizzle_packed_map_a,
        );

        // Mix0 (packed_map_b): R AO, G Roughness, B MatCap/Emissive mask,
        // A MatCap layer selector. Face uses the FaceSDF role instead and
        // keeps the neutral Mix0 payload until MAT-06 wires SDF shading.
        var mix0 = vec4<f32>(1.0, 1.0, 0.0, 0.0);
        @if(!FACE_SDF_ENABLED) {
            mix0 = apply_swizzle(
                anime_sample_packed_map_b(slot, uv),
                mat.swizzle_packed_map_b,
            );
        }

        var normal = safe_normalize(world_normal);
        @if(HAS_NORMAL_MAP) {
            let normal_sample = anime_sample_normal(slot, uv);
            var tangent_xyz = vec3<f32>(0.0);
            var tangent_w = 1.0;
            @if(VERTEX_TANGENTS) {
                tangent_xyz = in.world_tangent.xyz;
                tangent_w = in.world_tangent.w;
            }
            normal = zzz_apply_normal_map(
                normal,
                tangent_xyz,
                tangent_w,
                normal_sample.rgb,
            );
        }
        let light_dir = genshin_light_direction();
        let to_view = safe_normalize(view.world_position - in.world_position.xyz);
        let half_dir = safe_normalize(light_dir + to_view);

        @if(FACE_SDF_ENABLED) {
            face_shadow = anime_face_sdf_shadow(uv, light_dir, slot);
        }

        let n_dot_l = dot(normal, light_dir);
        let n_dot_v = dot(normal, to_view);
        let n_dot_h = dot(normal, half_dir);
        // Face SDF shadow weight drives the Ramp lookup; it is zero for
        // non-face materials so their shading stays unchanged.
        let lit_half = half_lambert(n_dot_l) * (1.0 - face_shadow) *
            (1.0 - hair_shadow * 0.35);

        // 5x5 curve atlas row center sampling avoids bleeding between rows.
        let shading_id = zzz_shading_id(mix1.r);
        let level = clamp(floor(lit_half * 5.0), 0.0, 4.0);
        let ramp_u = zzz_ramp_u(lit_half);
        var ramp_color = anime_sample_ramp_lut(
            slot,
            vec2<f32>(ramp_u, zzz_ramp_row_v(shading_id, level)),
        ).rgb;
        @if(FACE_SDF_ENABLED) {
            if (mat.material_kind == 1u && anime_face_shadow_tint_enabled(mat)) {
                ramp_color = anime_face_shadow_tint_factor(
                    mat,
                    face_shadow,
                    clamp(mat.reserved.x, 0.0, 1.0),
                );
            }
        }

        let metallic = saturate(mix1.g);
        let spec_mask = saturate(mix1.b);
        let ao = saturate(mix0.r);
        let roughness = max(mix0.g, 0.04);
        let masks = decode_mix0_masks(mix0.b);
        let matcap_mask = masks.x;
        let emissive_mask = masks.y;

        // Metallic-aware F0 = lerp(0.04, BaseColor, Metallic).
        let f0 = mix(vec3<f32>(0.04), base_color, metallic);
        let spec_base = mat.specular_color.rgb * mat.specular_color.a;

        let diffuse = base_color * ramp_color * ao;
        var specular = zzz_stylized_ggx(
            n_dot_l,
            n_dot_v,
            n_dot_h,
            roughness,
            f0,
            spec_mask,
        ) * spec_base;

        // Analytic hair highlight for Hair parts.
        if (mat.material_kind == 2u) {
            var tangent = world_tangent;
            if (dot(tangent, tangent) < 1e-6) {
                tangent = genshin_fallback_tangent(normal);
            }
            let hair_highlight = analytic_hair_highlight(
                safe_normalize(tangent),
                normal,
                half_dir,
                anime_hair_shininess(mat),
                0.0,
                spec_mask,
                spec_mask,
            );
            specular = specular + spec_base * hair_highlight;
        }

        var shaded = diffuse + specular;

        // MatCap array sampled with view-space normal XY; neutral [1,1,1]
        // fallback when the array slot is disabled (WebLow / unbound).
        @if(HAS_MATCAP_ARRAY) {
            let view_normal = safe_normalize(
                (view.view_from_world * vec4<f32>(normal, 0.0)).xyz
            );
            let matcap_uv = view_normal.xy * 0.5 + vec2<f32>(0.5);
            let layers = u32(clamp(mat.matcap_tint.a, 1.0, 8.0));
            let layer = matcap_layer_index(mix0.a, layers);
            let matcap_sample = anime_sample_matcap(slot, matcap_uv, layer).rgb;
            let matcap_color = matcap_sample * mat.matcap_tint.rgb;
            shaded = shaded * mix(vec3<f32>(1.0), matcap_color, matcap_mask);
        }

        // Emissive: EmissiveMask * base_color from the Mix0.B >= 0.2 branch.
        let emissive = base_color * emissive_mask;
        color = shaded + emissive;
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

        let base_color = anime_sample_base_color(slot, uv).rgb;
        // ILM (LightMap): R highlight/metal multiplier, G shadow AO/weight,
        // B hard-edge specular threshold, A material zone id.
        let ilm = apply_swizzle(
            anime_sample_packed_map_a(slot, uv),
            mat.swizzle_packed_map_a,
        );
        let packed_map_b = apply_swizzle(
            anime_sample_packed_map_b(slot, uv),
            mat.swizzle_packed_map_b,
        );

        let normal = safe_normalize(world_normal);
        let light_dir = genshin_light_direction();
        let to_view = safe_normalize(view.world_position - in.world_position.xyz);
        let half_dir = safe_normalize(light_dir + to_view);

        @if(FACE_SDF_ENABLED) {
            face_shadow = anime_face_sdf_shadow(uv, light_dir, slot);
        }

        // Half-Lambert * vertex color R * ILM.G drives the Ramp U coordinate;
        // the FaceSDF shadow weight attenuates it for facial materials.
        let shadow_weight = half_lambert(dot(normal, light_dir)) *
            saturate(vertex_color.r) * saturate(ilm.g) * (1.0 - face_shadow) *
            (1.0 - hair_shadow * 0.35);
        let ramp_u = genshin_ramp_u(shadow_weight, mat.ramp_shadow_range);
        let zone = genshin_zone(ilm.a);
        // Day and night rows are sampled independently to avoid row bleeding.
        let ramp_day = anime_sample_ramp_lut(
            slot,
            vec2<f32>(ramp_u, genshin_ramp_row_v(zone, false)),
        ).rgb;
        let ramp_night = anime_sample_ramp_lut(
            slot,
            vec2<f32>(ramp_u, genshin_ramp_row_v(zone, true)),
        ).rgb;
        let day_night_weight = clamp(mat.reserved.x, 0.0, 1.0);
        var ramp_color = blend_day_night(ramp_day, ramp_night, day_night_weight);
        @if(FACE_SDF_ENABLED) {
            if (mat.material_kind == 1u && anime_face_shadow_tint_enabled(mat)) {
                ramp_color = anime_face_shadow_tint_factor(mat, face_shadow, day_night_weight);
            }
        }

        let kind = mat.material_kind;
        let role = mat.packed_map_b_role;
        let is_metal = kind == 3u || role == 2u;
        let is_hair = kind == 2u || role == 3u;

        var diffuse = base_color * ramp_color;
        let spec_base = mat.specular_color.rgb * mat.specular_color.a;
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
                anime_sample_packed_map_b(slot, metal_uv),
                mat.swizzle_packed_map_b,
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
            // Genshin HairSpec channel contract (role = HairSpec):
            //   R = primary lobe mask (neutral 1.0; not a global multiplier)
            //   G = tangent shift (neutral 0.5; shader uses G - 0.5)
            //   B = secondary lobe mask (neutral 0.5)
            // Overall strength = specular_color.rgb * specular_intensity * ilm.r;
            // width = mat.hair_shininess (Blender SP Shininess; default 16.0).
            let hair_highlight = analytic_hair_highlight(
                tangent_n,
                normal,
                half_dir,
                anime_hair_shininess(mat),
                packed_map_b.g - 0.5,
                packed_map_b.r,
                packed_map_b.b,
            );
            specular = specular + spec_base * ilm.r * hair_highlight;
        }

        color = diffuse + specular;

        @if(HAS_NORMAL_MAP) {
            let normal_sample = anime_sample_normal(slot, uv);
            color = color * normal_sample.b;
        }
        @if(HAS_MATCAP_ARRAY) {
            let matcap_sample = anime_sample_matcap(slot, uv, 0);
            color = color * matcap_sample.a;
        }
    }

    // FACE-03: external scene directional/contact shadow on the face, with a
    // minimum multiplier floor so an already-shadowed FaceSDF/bang region is
    // not double-darkened to black. Only face materials (material_kind == 1)
    // consume scene shadows through this path.
    @if(FACE_SDF_ENABLED && !PREPASS_PIPELINE) {
        if (mat.material_kind == 1u) {
            var face_scene_visibility = anime_directional_shadow_visibility(
                in.world_position,
                safe_normalize(world_normal),
                in.position.xy,
            );
            @if(CONTACT_SHADOWS && DEPTH_PREPASS) {
                face_scene_visibility *= anime_contact_shadow_visibility(
                    in.world_position.xyz,
                    in.position.xy,
                    genshin_light_direction(),
                );
            }
            let scene_shadow = 1.0 - clamp(face_scene_visibility, 0.0, 1.0);
            let existing_shadow = max(
                clamp(face_shadow, 0.0, 1.0),
                clamp(hair_shadow, 0.0, 1.0),
            );
            let allowed_darkening = FACE_SHADOW_MAX_DARKENING * (1.0 - existing_shadow);
            let face_multiplier = 1.0 - scene_shadow * allowed_darkening;
            color = color * face_multiplier;
        }
    }

    // FACE-03: contact shadows on non-face anime surfaces (body/collar/feet)
    // with a safe minimum multiplier.
    @if(CONTACT_SHADOWS && DEPTH_PREPASS && !PREPASS_PIPELINE) {
        if (mat.material_kind != 1u) {
            let contact_visibility = anime_contact_shadow_visibility(
                in.world_position.xyz,
                in.position.xy,
                genshin_light_direction(),
            );
            let contact_multiplier = mix(
                CONTACT_SHADOW_MIN_MULTIPLIER,
                1.0,
                clamp(contact_visibility, 0.0, 1.0),
            );
            color = color * contact_multiplier;
        }
    }

    // Screen-space depth edge light (OUT-02): read DepthPrepass + NormalPrepass,
    // project the view-space normal onto screen XY, compare linear depths at a
    // depth-scaled fixed pixel offset, and add an illuminated rim.
    @if(DEPTH_EDGE_LIGHT_ENABLED && !PREPASS_PIPELINE && DEPTH_PREPASS && NORMAL_PREPASS) {
        // Transparent Blend materials are skipped by the depth/normal prepass,
        // so sampling prepass depth would misclassify the whole surface as a
        // silhouette edge; keep the depth edge rim for Opaque/Mask only.
        if (mat.reserved.y <= 0.5) {
        let edge_current_view_z = depth_ndc_to_view_z(in.position.z);
        let edge_view_depth = max(abs(edge_current_view_z), 1e-4);

        let edge_prepass_normal = prepass_utils::prepass_normal(in.position, 0u);
        let edge_view_normal = safe_normalize(
            (view.view_from_world * vec4<f32>(edge_prepass_normal, 0.0)).xyz
        );
        var edge_screen_dir = vec2<f32>(0.0, 1.0);
        let edge_screen_xy_len = length(edge_view_normal.xy);
        if (edge_screen_xy_len > 1e-4) {
            edge_screen_dir = edge_view_normal.xy / edge_screen_xy_len;
        }

        let edge_pixel_scale = clamp(
            edge_view_depth / EDGE_LIGHT_REFERENCE_DEPTH,
            EDGE_LIGHT_MIN_PIXEL_SCALE,
            EDGE_LIGHT_MAX_PIXEL_SCALE,
        );
        let edge_offset_pixels = EDGE_LIGHT_BASE_PIXELS * edge_pixel_scale;
        let edge_max_coord = max(view.viewport.zw - vec2<f32>(1.0), vec2<f32>(0.0));
        let edge_sample_coord = clamp(
            in.position.xy + edge_screen_dir * edge_offset_pixels,
            vec2<f32>(0.0),
            edge_max_coord,
        );
        let edge_sample_depth_ndc = prepass_utils::prepass_depth(
            vec4<f32>(edge_sample_coord, 0.0, 0.0),
            0u,
        );

        var edge_weight_01 = 1.0;
        if (edge_sample_depth_ndc > 1e-6) {
            let edge_sample_view_z = depth_ndc_to_view_z(edge_sample_depth_ndc);
            let edge_depth_delta = abs(edge_sample_view_z - edge_current_view_z);
            let edge_threshold = max(
                edge_view_depth * EDGE_LIGHT_RELATIVE_DEPTH_THRESHOLD,
                EDGE_LIGHT_MIN_DEPTH_THRESHOLD,
            );
            edge_weight_01 = smoothstep(
                edge_threshold,
                edge_threshold * 2.0,
                edge_depth_delta,
            );
        }

        let edge_light_dir = genshin_light_direction();
        let edge_to_view = safe_normalize(view.world_position - in.world_position.xyz);
        let edge_falloff = depth_edge_light_falloff(
            edge_weight_01,
            dot(edge_prepass_normal, edge_light_dir),
            dot(edge_prepass_normal, edge_to_view),
        );
        color = color + vec3<f32>(1.0, 0.97, 0.92) * (edge_falloff * EDGE_LIGHT_STRENGTH);
        }
    }
    @if(HAIR_SHADOW_ENABLED && DEPTH_PREPASS && VIEW_TRANSMISSION_TEXTURE && !PREPASS_PIPELINE) {
        color = color * mix(vec3<f32>(1.0), HAIR_SHADOW_TINT, hair_shadow);
    }

    let _unused_probe_input = in.position;
    @if(!MAY_DISCARD) {
        if (mat.reserved.y > 0.5) {
            let blend_alpha = saturate(
                anime_sample_base_color(slot, base_alpha_uv).a * mat.alpha_multiplier,
            );
            return vec4<f32>(color, blend_alpha);
        }
    }
    return vec4<f32>(color, 1.0);
}
