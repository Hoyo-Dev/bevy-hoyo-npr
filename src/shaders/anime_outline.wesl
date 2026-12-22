// Formal AnimeOutlinePhase WESL shader skeleton (OUT-03).
//
// Reuses Bevy's built-in mesh/skinning/morph WESL modules and bind group
// layout through `MeshPipeline` specialization. The vertex stage:
// - reconstructs the built-in `forward_io::Vertex` input and runs
//   `decompress_vertex`;
// - applies the `MeshPipeline` morph target and skinning deformation;
// - prefers the octahedral `_SMOOTH_NORMAL` custom attribute (tangent-space
//   decode + transformed TBN) when `HAS_SMOOTH_NORMAL` is defined and safe-
//   falls back to `NORMAL` otherwise;
// - expands the vertex along the smooth/normal direction for an inverted-hull
//   debug shell.
//
// The fragment stage outputs a high-contrast debug color per preset
// (`PRESET_GENSHIN`: magenta, `PRESET_ZZZ`: cyan). FOV-constant expansion and
// the production outline color formulas are implemented by OUT-04.

import bevy_pbr::render::mesh_bindings::mesh;
import bevy_pbr::render::mesh_functions;
import bevy_pbr::render::skinning;
import bevy_pbr::render::morph;
import bevy_pbr::render::forward_io::{Vertex, UncompressedVertex, VertexOutput, decompress_vertex};
import bevy_pbr::render::view_transformations::position_world_to_clip;

// Simple world-space expansion for the OUT-03 skeleton. OUT-04 replaces this
// with FOV-constant screen-space expansion and per-mesh settings.
const OUTLINE_EXPANSION: f32 = 0.08;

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

@vertex
fn vertex(vertex_in: OutlineVertex) -> VertexOutput {
    var out: VertexOutput;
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
    world_position = vec4<f32>(
        world_position.xyz + outline_safe_normalize(world_normal) * OUTLINE_EXPANSION,
        1.0,
    );

    out.world_position = world_position;
    out.world_normal = world_normal;
    out.position = position_world_to_clip(world_position.xyz);

    @if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = vertex_in.instance_index;

    return out;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let _outline_frag_coord = in.position;
    @if(PRESET_GENSHIN)
    return vec4<f32>(1.0, 0.0, 1.0, 1.0);
    @if(PRESET_ZZZ)
    return vec4<f32>(0.0, 1.0, 1.0, 1.0);
    @if(!PRESET_GENSHIN && !PRESET_ZZZ)
    return vec4<f32>(1.0, 0.0, 1.0, 1.0);
}
