// Custom multi-phase probe shader (FND-07).
//
// Reuses Bevy's built-in mesh/skinning/morph WESL modules and bind group
// layout. The vertex stage applies the `MeshPipeline` skinning and morph
// deformation, expands the vertex along its world normal for an inverted-hull
// debug shell, and the fragment stage outputs a high-contrast magenta color.
// Depth testing shares the main pass depth buffer; the probe pipeline does not
// write depth.

import bevy_pbr::render::mesh_bindings::mesh;
import bevy_pbr::render::mesh_functions;
import bevy_pbr::render::skinning;
import bevy_pbr::render::morph;
import bevy_pbr::render::forward_io::{Vertex, UncompressedVertex, VertexOutput, decompress_vertex};
import bevy_pbr::render::view_transformations::position_world_to_clip;

const PROBE_OUTLINE_EXPANSION: f32 = 0.08;

@if(MORPH_TARGETS)
fn probe_morph_vertex(vertex_in: UncompressedVertex, instance_index: u32) -> UncompressedVertex {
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
    vertex_data = probe_morph_vertex(uncompressed, vertex_no_morph.instance_index);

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
    @if(VERTEX_NORMALS)
    world_position = vec4<f32>(
        world_position.xyz + normalize(world_normal) * PROBE_OUTLINE_EXPANSION,
        1.0,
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
    let _probe_frag_coord = in.position;
    return vec4<f32>(1.0, 0.0, 1.0, 1.0);
}
