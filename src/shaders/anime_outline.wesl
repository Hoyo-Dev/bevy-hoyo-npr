// AnimeOutlinePhase WESL shader (OUT-03 skeleton + OUT-04 production look).
//
// Reuses Bevy's built-in mesh/skinning/morph WESL modules and bind group
// layout through `MeshPipeline` specialization, plus the main
// `AnimeCharacterMaterial` bind group (group 3) for `base_color` /
// `packed_map_a` sampling. A small per-settings uniform at group 4 carries
// `AnimeOutlineSettings` (width, depth clamp, vertex weight channel, z bias).
//
// Vertex stage:
// - reconstructs the built-in `forward_io::Vertex` input and runs
//   `decompress_vertex`;
// - applies the `MeshPipeline` morph target and skinning deformation;
// - prefers the octahedral `_SMOOTH_NORMAL` custom attribute (tangent-space
//   decode + transformed TBN) when `HAS_SMOOTH_NORMAL` is defined and safe-
//   falls back to `NORMAL` otherwise;
// - expands the vertex in view space with a width that projects to a constant
//   screen-pixel thickness derived from the view projection Y scale (vertical
//   FOV) and viewport height, with view-space depth clamped to
//   `[depth_min, depth_max]`;
// - zeroes the width when the resolved vertex color weight channel is 0 and
//   discards such outline fragments in the fragment stage;
// - applies the clip-space Z bias in Bevy's reverse-Z convention (`-z_bias *
//   w` in clip Z pushes the shell away from the camera) to avoid self-
//   penetration against the main surface.
//
// Fragment stage:
// - `PRESET_GENSHIN`: `LightMap.a` (after `swizzle_packed_map_a`) selects one
//   of five fixed outline colors via `clamp(floor(A * 5), 4)`.
// - `PRESET_ZZZ`: dynamic HSV darkening from `base_color`, `Metallic`
//   (`packed_map_a.g` after swizzle) and half-Lambert `NoL`.

import bevy_pbr::render::mesh_bindings::mesh;
import bevy_pbr::render::mesh_functions;
import bevy_pbr::render::skinning;
import bevy_pbr::render::morph;
import bevy_pbr::render::forward_io::{Vertex, UncompressedVertex, decompress_vertex};
import bevy_pbr::render::mesh_view_bindings::{view, lights};
@if(BINDLESS)
import bevy_render::bindless::{bindless_samplers_filtering, bindless_textures_2d};

import super::common::math::{
    apply_swizzle, half_lambert, hsv_to_rgb, rgb_to_hsv, safe_normalize, saturate,
};
import super::common::ramp::genshin_zone;

const ZZZ_OUTLINE_VALUE_SCALE: f32 = 0.55;
const ZZZ_OUTLINE_METALLIC_VALUE_REDUCTION: f32 = 0.15;
const ZZZ_OUTLINE_METALLIC_SATURATION_GAIN: f32 = 0.25;
const ZZZ_OUTLINE_BACKLIGHT_FACTOR: f32 = 0.7;
const ZZZ_OUTLINE_LIT_FACTOR: f32 = 0.3;

// Mirrors the `AnimeMaterialUniform` layout from `anime_material.wesl` so the
// same material bind group layout can be reused (group = MATERIAL_BIND_GROUP).
// Must stay layout-identical to `AnimeMaterialUniform` in
// `anime_material.wesl` (160 bytes) so bindless storage-array stride matches
// `bevy_hoyo_npr::AnimeMaterialUniform`. The outline shader only reads the
// leading fields, but trailing fields participate in the array stride.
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
    hair_shininess: f32,
    face_shadow_day: vec4<f32>,
    face_shadow_night: vec4<f32>,
    alpha_cutoff: f32,
    alpha_multiplier: f32,
}

@if(BINDLESS) {
// Bindless index table mirrors the 14 frozen material entries (0..14).
struct AnimeOutlineMaterialIndices {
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
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<storage> anime_outline_material_indices: array<AnimeOutlineMaterialIndices>;
@group(constants::MATERIAL_BIND_GROUP) @binding(10) var<storage> anime_outline_material_array: array<AnimeMaterialUniform>;
}
@if(!BINDLESS) {
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> material: AnimeMaterialUniform;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var base_color_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var base_color_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(5) var packed_map_a_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(6) var packed_map_a_sampler: sampler;
}

fn outline_material_uniform(slot: u32) -> AnimeMaterialUniform {
    @if(BINDLESS) {
        return anime_outline_material_array[anime_outline_material_indices[slot].material];
    }
    @if(!BINDLESS) {
        return material;
    }
}

fn outline_sample_base_color(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    @if(BINDLESS) {
        return textureSample(
            bindless_textures_2d[anime_outline_material_indices[slot].base_color_texture],
            bindless_samplers_filtering[anime_outline_material_indices[slot].base_color_sampler],
            uv,
        );
    }
    @if(!BINDLESS) {
        return textureSample(base_color_texture, base_color_sampler, uv);
    }
}

fn outline_sample_packed_map_a(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    @if(BINDLESS) {
        return textureSample(
            bindless_textures_2d[anime_outline_material_indices[slot].packed_map_a_texture],
            bindless_samplers_filtering[anime_outline_material_indices[slot].packed_map_a_sampler],
            uv,
        );
    }
    @if(!BINDLESS) {
        return textureSample(packed_map_a_texture, packed_map_a_sampler, uv);
    }
}

// Per-mesh outline settings uniform at group 4, binding 0.
// `params = (width, depth_min, depth_max, z_bias)`.
// `options.x = resolved vertex-color weight channel (0 = alpha, 1 = red)`.
struct AnimeOutlineUniform {
    params: vec4<f32>,
    options: vec4<u32>,
    // Optional per-material Genshin five-zone palette override. Only read when
    // `options.y == 1`; otherwise the built-in palette below is used.
    palette0: vec4<f32>,
    palette1: vec4<f32>,
    palette2: vec4<f32>,
    palette3: vec4<f32>,
    palette4: vec4<f32>,
}

@group(4) @binding(0) var<uniform> outline: AnimeOutlineUniform;

// Mirrors `bevy_pbr::render::forward_io::Vertex` and appends the optional
// `_SMOOTH_NORMAL` attribute at location 8. The attribute is only present in
// the pipeline vertex layout when `HAS_SMOOTH_NORMAL` is defined.
struct OutlineVertex {
    @builtin(instance_index) instance_index: u32,
    @if(VERTEX_POSITIONS && VERTEX_POSITIONS_COMPRESSED)
    @location(0) compressed_position: vec4<f32>,
    @if(VERTEX_POSITIONS && !VERTEX_POSITIONS_COMPRESSED)
    @location(0) position: vec3<f32>,
    @if(VERTEX_NORMALS && VERTEX_NORMALS_COMPRESSED)
    @location(1) compressed_normal: vec2<f32>,
    @if(VERTEX_NORMALS && !VERTEX_NORMALS_COMPRESSED)
    @location(1) normal: vec3<f32>,
    @if(VERTEX_UVS_A && VERTEX_UVS_A_COMPRESSED)
    @location(2) compressed_uv: vec2<f32>,
    @if(VERTEX_UVS_A && !VERTEX_UVS_A_COMPRESSED)
    @location(2) uv: vec2<f32>,
    @if(VERTEX_UVS_B && VERTEX_UVS_B_COMPRESSED)
    @location(3) compressed_uv_b: vec2<f32>,
    @if(VERTEX_UVS_B && !VERTEX_UVS_B_COMPRESSED)
    @location(3) uv_b: vec2<f32>,
    @if(VERTEX_TANGENTS && VERTEX_TANGENTS_COMPRESSED)
    @location(4) compressed_tangent: vec2<f32>,
    @if(VERTEX_TANGENTS && !VERTEX_TANGENTS_COMPRESSED)
    @location(4) tangent: vec4<f32>,
    @if(VERTEX_COLORS)
    @location(5) color: vec4<f32>,
    @if(SKINNED)
    @location(6) joint_indices: vec4<u32>,
    @if(SKINNED)
    @location(7) joint_weights: vec4<f32>,
    @if(HAS_SMOOTH_NORMAL)
    @location(8) smooth_normal: vec4<f32>,
    @if(MORPH_TARGETS)
    @builtin(vertex_index) vertex_index: u32,
}

struct OutlineOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) world_position: vec4<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) @interpolate(flat) outline_weight: f32,
    @location(4) @interpolate(flat) instance_index: u32,
}

fn outline_to_mesh_vertex(vertex_in: OutlineVertex) -> Vertex {
    var out: Vertex;
    out.instance_index = vertex_in.instance_index;
    @if(VERTEX_POSITIONS && VERTEX_POSITIONS_COMPRESSED)
    out.compressed_position = vertex_in.compressed_position;
    @if(VERTEX_POSITIONS && !VERTEX_POSITIONS_COMPRESSED)
    out.position = vertex_in.position;
    @if(VERTEX_NORMALS && VERTEX_NORMALS_COMPRESSED)
    out.compressed_normal = vertex_in.compressed_normal;
    @if(VERTEX_NORMALS && !VERTEX_NORMALS_COMPRESSED)
    out.normal = vertex_in.normal;
    @if(VERTEX_UVS_A && VERTEX_UVS_A_COMPRESSED)
    out.compressed_uv = vertex_in.compressed_uv;
    @if(VERTEX_UVS_A && !VERTEX_UVS_A_COMPRESSED)
    out.uv = vertex_in.uv;
    @if(VERTEX_UVS_B && VERTEX_UVS_B_COMPRESSED)
    out.compressed_uv_b = vertex_in.compressed_uv_b;
    @if(VERTEX_UVS_B && !VERTEX_UVS_B_COMPRESSED)
    out.uv_b = vertex_in.uv_b;
    @if(VERTEX_TANGENTS && VERTEX_TANGENTS_COMPRESSED)
    out.compressed_tangent = vertex_in.compressed_tangent;
    @if(VERTEX_TANGENTS && !VERTEX_TANGENTS_COMPRESSED)
    out.tangent = vertex_in.tangent;
    @if(VERTEX_COLORS)
    out.color = vertex_in.color;
    @if(SKINNED)
    out.joint_indices = vertex_in.joint_indices;
    @if(SKINNED)
    out.joint_weights = vertex_in.joint_weights;
    @if(MORPH_TARGETS)
    out.index = vertex_in.vertex_index;
    return out;
}

@if(MORPH_TARGETS)
fn outline_morph_vertex(vertex_in: UncompressedVertex, instance_index: u32) -> UncompressedVertex {
    var vertex = vertex_in;
    let first_vertex = mesh[instance_index].first_vertex_index;
    let vertex_index = vertex.index - first_vertex;
    let morph_descriptor_index = mesh[instance_index].morph_descriptor_index;

    let weight_count = morph::layer_count(morph_descriptor_index);
    for (var i: u32 = 0u; i < weight_count; i = i + 1u) {
        let weight = morph::weight_at(i, morph_descriptor_index);
        if weight == 0.0 {
            continue;
        }
        vertex.position += weight * morph::morph_position(vertex_index, i, morph_descriptor_index);
        @if(VERTEX_NORMALS)
        vertex.normal += weight * morph::morph_normal(vertex_index, i, morph_descriptor_index);
        @if(VERTEX_TANGENTS)
        vertex.tangent += vec4<f32>(
            weight * morph::morph_tangent(vertex_index, i, morph_descriptor_index),
            0.0,
        );
    }
    return vertex;
}

fn outline_safe_normalize(value: vec3<f32>) -> vec3<f32> {
    let len_sq = dot(value, value);
    if len_sq > 1e-12 {
        return value / sqrt(len_sq);
    }
    return vec3<f32>(0.0, 0.0, 1.0);
}

// Octahedral decode matching `crate::assets::smooth_normals::decode_oct`:
// stored xy in [0, 1] -> unit tangent-space direction (T, B, N).
fn outline_decode_oct(xy: vec2<f32>) -> vec3<f32> {
    let p = xy * 2.0 - vec2<f32>(1.0, 1.0);
    var x = p.x;
    var y = p.y;
    let z = 1.0 - abs(x) - abs(y);
    if z < 0.0 {
        let sign_x = select(-1.0, 1.0, x >= 0.0);
        let sign_y = select(-1.0, 1.0, y >= 0.0);
        let unfolded_x = (1.0 - abs(y)) * sign_x;
        let unfolded_y = (1.0 - abs(x)) * sign_y;
        x = unfolded_x;
        y = unfolded_y;
    }
    return outline_safe_normalize(vec3<f32>(x, y, z));
}

// Decode `_SMOOTH_NORMAL` in tangent space and transform it with the skinned/
// morphed TBN basis. Falls back to `NORMAL` when tangent data is unavailable.
@if(HAS_SMOOTH_NORMAL)
fn outline_smooth_normal_local(
    vertex_in: UncompressedVertex,
    smooth_raw: vec4<f32>,
) -> vec3<f32> {
    @if(VERTEX_NORMALS && VERTEX_TANGENTS) {
        let decoded = outline_decode_oct(smooth_raw.xy);
        let normal = outline_safe_normalize(vertex_in.normal);
        let tangent_raw = vertex_in.tangent.xyz;
        let orthogonal = tangent_raw - normal * dot(normal, tangent_raw);
        var tangent = vec3<f32>(1.0, 0.0, 0.0);
        if dot(orthogonal, orthogonal) > 1e-10 {
            tangent = outline_safe_normalize(orthogonal);
        }
        let w_sign = select(-1.0, 1.0, vertex_in.tangent.w >= 0.0);
        let bitangent = cross(normal, tangent) * w_sign;
        let local_normal = tangent * decoded.x + bitangent * decoded.y + normal * decoded.z;
        return outline_safe_normalize(local_normal);
    }
    @if(VERTEX_NORMALS && !VERTEX_TANGENTS) {
        return outline_safe_normalize(vertex_in.normal);
    }
    @if(!VERTEX_NORMALS) {
        return vec3<f32>(0.0, 0.0, 1.0);
    }
}

fn outline_light_direction() -> vec3<f32> {
    var direction = vec3<f32>(0.0, 0.0, 1.0);
    if (lights.n_directional_lights > 0u) {
        let candidate = safe_normalize(lights.directional_lights[0].direction_to_light);
        if (dot(candidate, candidate) > 0.5) {
            direction = candidate;
        }
    }
    return direction;
}

// Fixed Genshin five-zone outline palette. Mirrors
// `GENSHIN_OUTLINE_PALETTE` in `src/material/shading_ref.rs`.
fn genshin_outline_color(lightmap_a: f32) -> vec3<f32> {
    let zone = i32(genshin_zone(lightmap_a));
    if zone == 0 {
        return vec3<f32>(0.16, 0.04, 0.04);
    }
    if zone == 1 {
        return vec3<f32>(0.14, 0.08, 0.03);
    }
    if zone == 2 {
        return vec3<f32>(0.09, 0.06, 0.10);
    }
    if zone == 3 {
        return vec3<f32>(0.04, 0.08, 0.12);
    }
    return vec3<f32>(0.04, 0.06, 0.16);
}

// Optional per-material palette override (`options.y == 1`).
fn genshin_outline_color_override(lightmap_a: f32) -> vec3<f32> {
    let zone = i32(genshin_zone(lightmap_a));
    if zone == 0 {
        return outline.palette0.rgb;
    }
    if zone == 1 {
        return outline.palette1.rgb;
    }
    if zone == 2 {
        return outline.palette2.rgb;
    }
    if zone == 3 {
        return outline.palette3.rgb;
    }
    return outline.palette4.rgb;
}

// ZZZ dynamic HSV darkening. Mirrors `zzz_outline_color` in
// `src/material/shading_ref.rs`.
fn zzz_outline_color(base_color: vec3<f32>, metallic: f32, n_dot_l: f32) -> vec3<f32> {
    let hsv = rgb_to_hsv(base_color);
    let m = saturate(metallic);
    let lit = half_lambert(n_dot_l);
    let saturation = saturate(hsv.y * (1.0 + ZZZ_OUTLINE_METALLIC_SATURATION_GAIN * m));
    let value_scale = ZZZ_OUTLINE_VALUE_SCALE - ZZZ_OUTLINE_METALLIC_VALUE_REDUCTION * m;
    let lighting = ZZZ_OUTLINE_BACKLIGHT_FACTOR + ZZZ_OUTLINE_LIT_FACTOR * lit;
    let value = saturate(hsv.z * value_scale * lighting);
    return hsv_to_rgb(vec3<f32>(hsv.x, saturation, value));
}

@vertex
fn vertex(vertex_in: OutlineVertex) -> OutlineOutput {
    var out: OutlineOutput;
    let mesh_vertex = outline_to_mesh_vertex(vertex_in);
    let uncompressed = decompress_vertex(mesh_vertex, vertex_in.instance_index);
    var vertex_data = uncompressed;
    @if(MORPH_TARGETS)
    vertex_data = outline_morph_vertex(uncompressed, vertex_in.instance_index);

    var world_from_local = mat4x4<f32>(
        vec4<f32>(1.0, 0.0, 0.0, 0.0),
        vec4<f32>(0.0, 1.0, 0.0, 0.0),
        vec4<f32>(0.0, 0.0, 1.0, 0.0),
        vec4<f32>(0.0, 0.0, 0.0, 1.0),
    );
    @if(SKINNED)
    world_from_local = skinning::skin_model(
        vertex_data.joint_indices,
        vertex_data.joint_weights,
        vertex_in.instance_index,
    );
    @if(!SKINNED)
    world_from_local = mesh_functions::get_world_from_local(vertex_in.instance_index);

    var local_normal = vec3<f32>(0.0, 0.0, 1.0);
    @if(VERTEX_NORMALS)
    local_normal = outline_safe_normalize(vertex_data.normal);
    @if(HAS_SMOOTH_NORMAL)
    local_normal = outline_smooth_normal_local(vertex_data, vertex_in.smooth_normal);

    var world_normal = vec3<f32>(0.0, 0.0, 1.0);
    @if(SKINNED)
    world_normal = skinning::skin_normals(world_from_local, local_normal);
    @if(!SKINNED)
    world_normal = mesh_functions::mesh_normal_local_to_world(
        local_normal,
        vertex_in.instance_index,
    );

    var world_position = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    @if(VERTEX_POSITIONS)
    world_position = mesh_functions::mesh_position_local_to_world(
        world_from_local,
        vec4<f32>(vertex_data.position, 1.0),
    );

    // Vertex color outline weight (resolved channel: 0 = alpha, 1 = red).
    var outline_weight = 1.0;
    @if(VERTEX_COLORS) {
        if (outline.options.x == 1u) {
            outline_weight = clamp(vertex_data.color.r, 0.0, 1.0);
        } else {
            outline_weight = clamp(vertex_data.color.a, 0.0, 1.0);
        }
    }

    // Constant screen-pixel expansion derived from the projection Y scale
    // (vertical FOV) and viewport height, with view-space depth clamped.
    let view_position = (view.view_from_world * vec4<f32>(world_position.xyz, 1.0)).xyz;
    let view_normal = outline_safe_normalize(
        (view.view_from_world * vec4<f32>(world_normal, 0.0)).xyz,
    );
    let depth_lo = min(outline.params.y, outline.params.z);
    let depth_hi = max(outline.params.y, outline.params.z);
    let clamped_depth = clamp(-view_position.z, max(depth_lo, 1e-4), max(depth_hi, max(depth_lo, 1e-4)));
    let projection_y_scale = max(abs(view.clip_from_view[1][1]), 1e-6);
    let viewport_height = max(view.viewport.w, 1.0);
    let is_orthographic = abs(view.clip_from_view[3][3] - 1.0) < 1e-4;
    var pixel_world_size = 2.0 * clamped_depth / (viewport_height * projection_y_scale);
    if (is_orthographic) {
        pixel_world_size = 2.0 / (viewport_height * projection_y_scale);
    }
    var width_world = outline.params.x * outline_weight * pixel_world_size;
    if (outline.params.x <= 0.0 || outline_weight <= 0.0) {
        width_world = 0.0;
    }
    let expanded_view = vec4<f32>(view_position + view_normal * width_world, 1.0);
    var clip_position = view.clip_from_view * expanded_view;
    // Bevy 0.20 uses reverse-Z (near = 1, far = 0): subtracting from clip Z
    // decreases NDC Z and pushes the outline shell away from the camera.
    clip_position.z = clip_position.z - outline.params.w * clip_position.w;

    var uv = vec2<f32>(0.5, 0.5);
    @if(VERTEX_UVS_A) {
        uv = vertex_data.uv;
    }

    out.position = clip_position;
    out.world_position = world_position;
    out.world_normal = world_normal;
    out.uv = uv;
    out.outline_weight = outline_weight;
    out.instance_index = vertex_in.instance_index;
    return out;
}

@fragment
fn fragment(in: OutlineOutput) -> @location(0) vec4<f32> {
    let uv = in.uv;
    var slot = 0u;
    @if(BINDLESS) {
        slot = mesh[in.instance_index].material_and_lightmap_bind_group_slot & 0xffffu;
    }
    let mat = outline_material_uniform(slot);
    let base_color = outline_sample_base_color(slot, uv).rgb;
    let packed_map_a = apply_swizzle(
        outline_sample_packed_map_a(slot, uv),
        mat.swizzle_packed_map_a,
    );
    if (in.outline_weight <= 0.0) {
        discard;
    }

    @if(PRESET_GENSHIN) {
        if (outline.options.y == 1u) {
            return vec4<f32>(genshin_outline_color_override(packed_map_a.a), 1.0);
        }
        return vec4<f32>(genshin_outline_color(packed_map_a.a), 1.0);
    }
    @if(PRESET_ZZZ) {
        // Optional per-material fixed outline color override (`options.y == 1`).
        // `outline_palette` is Linear RGB and forwarded unchanged. Without an
        // override, keep the dynamic HSV darkening formula unchanged.
        if (outline.options.y == 1u) {
            return vec4<f32>(outline.palette0.rgb, 1.0);
        }
        let normal = safe_normalize(in.world_normal);
        let light_dir = outline_light_direction();
        let n_dot_l = dot(normal, light_dir);
        return vec4<f32>(zzz_outline_color(base_color, packed_map_a.g, n_dot_l), 1.0);
    }
    @if(!PRESET_GENSHIN && !PRESET_ZZZ) {
        return vec4<f32>(1.0, 0.0, 1.0, 1.0);
    }
}
