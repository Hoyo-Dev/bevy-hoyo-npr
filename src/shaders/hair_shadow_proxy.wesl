// Optional `AnimeHairShadowProxy` multiply-blend shadow shader (FACE-02).
//
// Independently draws proxy meshes marked `AnimeHairShadowProxy` over the main
// color target with multiply blending (configured by the Rust pipeline) and
// the shared main depth buffer. `HAIR_SHADOW_PROXY_COLOR` mirrors
// `HAIR_SHADOW_PROXY_COLOR` in `src/face/hair_shadow.rs`.

import bevy_pbr::render::mesh_bindings::mesh;
import bevy_pbr::render::mesh_functions;
import bevy_pbr::render::skinning;
import bevy_pbr::render::morph;
import bevy_pbr::render::forward_io::{Vertex, UncompressedVertex, VertexOutput, decompress_vertex};
import bevy_pbr::render::view_transformations::position_world_to_clip;

const HAIR_SHADOW_PROXY_COLOR: vec3<f32> = vec3<f32>(0.52, 0.50, 0.62);

@if(MORPH_TARGETS)
fn hair_shadow_proxy_morph_vertex(
    vertex_in: UncompressedVertex,
    instance_index: u32,
) -> UncompressedVertex {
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

@vertex
fn vertex(vertex_no_morph: Vertex) -> VertexOutput {
    var out: VertexOutput;
    let uncompressed = decompress_vertex(vertex_no_morph, vertex_no_morph.instance_index);
    var vertex_data = uncompressed;
    @if(MORPH_TARGETS)
    vertex_data = hair_shadow_proxy_morph_vertex(uncompressed, vertex_no_morph.instance_index);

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
        vertex_no_morph.instance_index,
    );
    @if(!SKINNED)
    world_from_local = mesh_functions::get_world_from_local(vertex_no_morph.instance_index);

    var world_normal = vec3<f32>(0.0, 0.0, 1.0);
    @if(VERTEX_NORMALS && SKINNED)
    world_normal = skinning::skin_normals(world_from_local, vertex_data.normal);
    @if(VERTEX_NORMALS && !SKINNED)
    world_normal = mesh_functions::mesh_normal_local_to_world(
        vertex_data.normal,
        vertex_no_morph.instance_index,
    );

    var world_position = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    @if(VERTEX_POSITIONS)
    world_position = mesh_functions::mesh_position_local_to_world(
        world_from_local,
        vec4<f32>(vertex_data.position, 1.0),
    );

    out.world_position = world_position;
    out.world_normal = world_normal;
    out.position = position_world_to_clip(world_position.xyz);

    @if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = vertex_no_morph.instance_index;

    return out;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let _proxy_frag_coord = in.position;
    return vec4<f32>(HAIR_SHADOW_PROXY_COLOR, 1.0);
}
