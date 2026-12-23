//! CPU tests for `OUT-01`: `_SMOOTH_NORMAL` octahedral encoding, Gram-Schmidt
//! TBN, attribute validation and runtime fallback generation
//! (`docs/asset_spec.md` §6.1~§6.3).

use std::fs;
use std::path::PathBuf;

use bevy::app::App;
use bevy::asset::{AssetApp, AssetPlugin, Assets, RenderAssetUsages};
use bevy::math::Vec3;
use bevy::mesh::{Mesh, Mesh3d, VertexAttributeValues};
use bevy::prelude::MinimalPlugins;
use bevy::render::render_resource::PrimitiveTopology;
use bevy_hoyo_npr::smooth_normals::{
    SMOOTH_NORMAL_NO_BASIS_WARNING, SMOOTH_NORMAL_QUANT, apply_smooth_normals, decode_oct,
    encode_oct, generate_smooth_normals, gram_schmidt_tbn, project_to_tangent_space,
    validate_smooth_normal_values, weld_key,
};
use bevy_hoyo_npr::{AnimeOutline, AnimeOutlinePlugin};
use bevy_hoyo_npr::{
    AssetDiagnostic, AssetDiagnosticCode, parse_json, smooth_normal_attribute,
    validate_smooth_normal_accessor, validate_smooth_normal_value,
};

const TOLERANCE: f32 = 1e-4;

fn repo_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn has_code(diagnostics: &[AssetDiagnostic], code: AssetDiagnosticCode) -> bool {
    diagnostics.iter().any(|diagnostic| diagnostic.code == code)
}

fn smooth_values(mesh: &Mesh) -> Vec<[f32; 4]> {
    match mesh.attribute(smooth_normal_attribute()) {
        Some(VertexAttributeValues::Float32x4(values)) => values.clone(),
        other => panic!("expected Float32x4 _SMOOTH_NORMAL, got {other:?}"),
    }
}

fn vec3_values(mesh: &Mesh, attribute: bevy::mesh::MeshVertexAttribute) -> Vec<[f32; 3]> {
    match mesh.attribute(attribute) {
        Some(VertexAttributeValues::Float32x3(values)) => values.clone(),
        other => panic!("expected Float32x3 attribute, got {other:?}"),
    }
}

fn vec4_values(mesh: &Mesh, attribute: bevy::mesh::MeshVertexAttribute) -> Vec<[f32; 4]> {
    match mesh.attribute(attribute) {
        Some(VertexAttributeValues::Float32x4(values)) => values.clone(),
        other => panic!("expected Float32x4 attribute, got {other:?}"),
    }
}

/// Build a hard-edge cube with 24 duplicated-corner vertices (4 per face).
///
/// Each face has its own outward `NORMAL` and an orthonormal `TANGENT` with
/// `w = 1.0`; the three vertices sharing a spatial cube corner live in
/// different weld groups before fallback generation.
fn hard_edge_cube_mesh() -> Mesh {
    let half = 1.0_f32;
    // (normal, tangent, bitangent) with tangent x bitangent == normal.
    let faces = [
        (Vec3::X, Vec3::Y, Vec3::Z),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::Z, Vec3::X),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::X, Vec3::NEG_Y),
    ];
    let corners = [(-1.0_f32, -1.0_f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    let uvs = [(0.0_f32, 0.0_f32), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];

    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut tangents = Vec::with_capacity(24);
    let mut texcoords = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);

    for (face_index, (normal, tangent, bitangent)) in faces.into_iter().enumerate() {
        let base = (face_index * 4) as u32;
        for (corner, (u, v)) in corners.into_iter().zip(uvs) {
            let position = normal * half + tangent * corner.0 + bitangent * corner.1;
            positions.push(position.to_array());
            normals.push(normal.to_array());
            tangents.push([tangent.x, tangent.y, tangent.z, 1.0]);
            texcoords.push([u, v]);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_TANGENT, tangents);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, texcoords);
    mesh.insert_indices(bevy::mesh::Indices::U32(indices));
    mesh
}

/// Build a planar quad in the XY plane (normal +Z) without `TANGENT`; UVs map
/// directly to X/Y so UV-derived tangents reconstruct +X/+Y.
fn uv_only_quad_mesh() -> Mesh {
    let positions = vec![
        [0.0_f32, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    let normals = vec![[0.0_f32, 0.0, 1.0]; 4];
    let uvs = vec![[0.0_f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_indices(bevy::mesh::Indices::U32(vec![0, 1, 2, 0, 2, 3]));
    mesh
}

fn assert_valid_stored_value(value: [f32; 4]) {
    assert!(value.iter().all(|component| component.is_finite()));
    assert!((0.0..=1.0).contains(&value[0]), "x={}", value[0]);
    assert!((0.0..=1.0).contains(&value[1]), "x={}", value[1]);
    assert!(value[2].abs() <= 1e-5, "z={}", value[2]);
    assert!((value[3] - 1.0).abs() <= 1e-5, "w={}", value[3]);
    let decoded = decode_oct([value[0], value[1]]);
    assert!((decoded.length() - 1.0).abs() <= TOLERANCE);
}

// ---------------------------------------------------------------------------
// Octahedral encode/decode
// ---------------------------------------------------------------------------

#[test]
fn oct_encode_decode_roundtrip_within_tolerance() {
    let directions = [
        // Positive and negative axes.
        Vec3::X,
        Vec3::NEG_X,
        Vec3::Y,
        Vec3::NEG_Y,
        Vec3::Z,
        Vec3::NEG_Z,
        // Positive and negative hemispheres / diagonals.
        Vec3::new(1.0, 1.0, 1.0),
        Vec3::new(-1.0, 1.0, 1.0),
        Vec3::new(1.0, -1.0, 1.0),
        Vec3::new(1.0, 1.0, -1.0),
        Vec3::new(-1.0, -1.0, 1.0),
        Vec3::new(-1.0, 1.0, -1.0),
        Vec3::new(1.0, -1.0, -1.0),
        Vec3::new(-1.0, -1.0, -1.0),
        // Zero components and near-boundary directions.
        Vec3::new(0.0, 1.0, -1.0),
        Vec3::new(1.0, 0.0, -1.0),
        Vec3::new(-0.3, 0.7, -0.5),
        Vec3::new(0.25, -0.5, 0.8),
        Vec3::new(0.0, 0.0, 1.0),
    ];
    for direction in directions {
        let direction = direction.normalize();
        let encoded = encode_oct(direction);
        assert!(
            encoded
                .iter()
                .all(|component| component.is_finite() && (0.0..=1.0).contains(component)),
            "encoded {encoded:?} outside [0,1]"
        );
        let decoded = decode_oct(encoded);
        assert!(
            (decoded.length() - 1.0).abs() <= TOLERANCE,
            "decoded length {} for {direction:?}",
            decoded.length()
        );
        let dot = direction.dot(decoded);
        assert!(
            dot >= 1.0 - TOLERANCE,
            "direction {direction:?} encoded {encoded:?} decoded {decoded:?} (dot={dot})"
        );
    }
}

#[test]
fn oct_axis_encodings_match_frozen_layout() {
    assert!((decode_oct([0.5, 0.5]) - Vec3::Z).length() <= TOLERANCE);
    assert!((decode_oct(encode_oct(Vec3::NEG_Z)) - Vec3::NEG_Z).length() <= TOLERANCE);
    assert!((decode_oct(encode_oct(Vec3::NEG_X)) - Vec3::NEG_X).length() <= TOLERANCE);
    assert!((decode_oct(encode_oct(Vec3::NEG_Y)) - Vec3::NEG_Y).length() <= TOLERANCE);
    // Zero components keep the positive sign under the frozen sign_oct rule.
    let encoded = encode_oct(Vec3::new(0.0, 1.0, 0.0));
    assert!((encoded[0] - 0.5).abs() <= TOLERANCE);
    assert!((encoded[1] - 1.0).abs() <= TOLERANCE);
    assert!((encoded[0] - 0.5).abs() <= TOLERANCE);
}

// ---------------------------------------------------------------------------
// Hard-edge cube fallback generation
// ---------------------------------------------------------------------------

#[test]
fn hard_edge_cube_fallback_welds_corner_normals_and_preserves_original_attributes() {
    let mut mesh = hard_edge_cube_mesh();
    let original_normals = vec3_values(&mesh, Mesh::ATTRIBUTE_NORMAL);
    let original_tangents = vec4_values(&mesh, Mesh::ATTRIBUTE_TANGENT);

    let result = apply_smooth_normals(&mut mesh, "tests/smooth_normals/cube", None);
    assert!(result.generated, "missing attribute must trigger fallback");
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    assert_eq!(result.values.len(), 24);

    let stored = smooth_values(&mesh);
    assert_eq!(stored.len(), 24);
    for value in &stored {
        assert_valid_stored_value(*value);
    }

    let positions = vec3_values(&mesh, Mesh::ATTRIBUTE_POSITION);
    let normals = vec3_values(&mesh, Mesh::ATTRIBUTE_NORMAL);
    let tangents = vec4_values(&mesh, Mesh::ATTRIBUTE_TANGENT);

    // Decode each stored tangent-space normal and reconstruct the object-space
    // smooth normal with that vertex's TBN. All three face vertices sharing a
    // spatial cube corner must reconstruct the same unit corner normal.
    let mut reconstructed_by_corner: Vec<([i64; 3], Vec3)> = Vec::new();
    let mut per_vertex = Vec::with_capacity(24);
    for index in 0..24 {
        let decoded = decode_oct([stored[index][0], stored[index][1]]);
        assert!((decoded.length() - 1.0).abs() <= TOLERANCE);
        let normal = Vec3::from_array(normals[index]);
        let tangent = Vec3::new(tangents[index][0], tangents[index][1], tangents[index][2]);
        let tbn = gram_schmidt_tbn(normal, tangent, tangents[index][3])
            .expect("cube face tangent must be orthogonalizable");
        let (t, b, n) = tbn;
        let object = t * decoded.x + b * decoded.y + n * decoded.z;
        object_per_vertex_check(&mut per_vertex, index, object, positions[index]);
    }
    for (index, position) in positions.iter().enumerate() {
        let key = weld_key(Vec3::from_array(*position), SMOOTH_NORMAL_QUANT);
        let _ = index;
        match reconstructed_by_corner.iter_mut().find(|(k, _)| *k == key) {
            Some((_, existing)) => {
                assert!(
                    existing.dot(per_vertex[index]) >= 1.0 - 1e-3,
                    "shared corner {key:?} smooth normals differ across faces: {existing:?} vs {:?}",
                    per_vertex[index]
                );
            }
            None => reconstructed_by_corner.push((key, per_vertex[index])),
        }
    }
    assert_eq!(
        reconstructed_by_corner.len(),
        8,
        "cube has 8 spatial corners"
    );
    for (_, smooth) in &reconstructed_by_corner {
        assert!((smooth.length() - 1.0).abs() <= 1e-3);
    }

    // Original NORMAL and TANGENT are byte-for-byte unchanged.
    assert_eq!(vec3_values(&mesh, Mesh::ATTRIBUTE_NORMAL), original_normals);
    assert_eq!(
        vec4_values(&mesh, Mesh::ATTRIBUTE_TANGENT),
        original_tangents
    );
}

fn object_per_vertex_check(
    per_vertex: &mut Vec<Vec3>,
    index: usize,
    object: Vec3,
    _position: [f32; 3],
) {
    assert!(
        (object.length() - 1.0).abs() <= 1e-3,
        "reconstructed object normal at vertex {index} is not unit: {object:?} (len {})",
        object.length()
    );
    per_vertex.push(object.normalize());
}

// ---------------------------------------------------------------------------
// w == 0.0 and invalid value handling
// ---------------------------------------------------------------------------

#[test]
fn zero_w_marker_triggers_fallback_and_rewrites_to_valid_w() {
    let mut mesh = hard_edge_cube_mesh();
    mesh.insert_attribute(
        smooth_normal_attribute(),
        vec![[0.5_f32, 0.5, 0.0, 0.0]; 24],
    );
    let result = apply_smooth_normals(&mut mesh, "tests/cube_zero_w", None);
    assert!(result.generated, "w=0 marker must trigger fallback");
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert_eq!(result.values.len(), 24);

    let stored = smooth_values(&mesh);
    assert_eq!(stored, result.values);
    for value in &stored {
        assert_valid_stored_value(*value);
    }
    assert!(
        stored
            .iter()
            .any(|value| (value[0] - 0.5).abs() > 1e-2 || (value[1] - 0.5).abs() > 1e-2),
        "fallback should produce non-trivial generated normals"
    );

    // Re-running on the now-valid mesh is idempotent and does not regenerate.
    let rerun = generate_smooth_normals(&mesh, "tests/cube_zero_w", None);
    assert!(!rerun.generated);
    assert!(rerun.diagnostics.is_empty());
    assert_eq!(rerun.values, stored);
}

#[test]
fn invalid_z_xy_and_w_trigger_invalid_smooth_normal() {
    let cases = [
        [0.5_f32, 0.5, 0.25, 1.0],
        [1.25, 0.5, 0.0, 1.0],
        [-0.1, 0.5, 0.0, 1.0],
        [0.5, 0.5, 0.0, 0.5],
        [0.5, 0.5, 0.0, -1.0],
    ];
    for (case_index, invalid) in cases.into_iter().enumerate() {
        let asset = format!("tests/invalid_{case_index}");
        let direct = validate_smooth_normal_value(invalid, &asset, None);
        assert!(
            has_code(&direct, AssetDiagnosticCode::InvalidSmoothNormal),
            "value {invalid:?} must fail single-value validation"
        );
        assert!(has_code(
            &validate_smooth_normal_values(&[invalid], &asset, None),
            AssetDiagnosticCode::InvalidSmoothNormal
        ));

        let mut mesh = hard_edge_cube_mesh();
        mesh.insert_attribute(smooth_normal_attribute(), vec![invalid; 24]);
        let result = apply_smooth_normals(&mut mesh, &asset, None);
        assert!(result.generated, "invalid attribute must regenerate");
        assert!(
            has_code(
                &result.diagnostics,
                AssetDiagnosticCode::InvalidSmoothNormal
            ),
            "invalid {invalid:?} produced {:?}",
            result.diagnostics
        );
        let stored = smooth_values(&mesh);
        assert_eq!(stored.len(), 24);
        for value in &stored {
            assert_valid_stored_value(*value);
        }
    }

    // w == 0.0 is a legal marker, not an InvalidSmoothNormal diagnostic.
    assert!(validate_smooth_normal_values(&[[0.5, 0.5, 0.0, 0.0]], "tests/w0", None).is_empty());
}

// ---------------------------------------------------------------------------
// Missing TANGENT / degenerate triangles / missing basis fallback
// ---------------------------------------------------------------------------

#[test]
fn missing_tangent_derives_from_uv_and_handles_degenerate_triangles() {
    let mut mesh = uv_only_quad_mesh();
    // Add a degenerate collinear triangle with zero area and unique positions.
    {
        let mut positions = vec3_values(&mesh, Mesh::ATTRIBUTE_POSITION);
        positions.extend_from_slice(&[[2.0, 0.0, 0.0], [3.0, 0.0, 0.0], [4.0, 0.0, 0.0]]);
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
        let mut normals = vec3_values(&mesh, Mesh::ATTRIBUTE_NORMAL);
        normals.extend_from_slice(&[[0.0, 0.0, 1.0]; 3]);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
        let mut uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
            Some(VertexAttributeValues::Float32x2(values)) => values.clone(),
            other => panic!("unexpected UVs {other:?}"),
        };
        uvs.extend_from_slice(&[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]);
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
        mesh.insert_indices(bevy::mesh::Indices::U32(vec![0, 1, 2, 0, 2, 3, 4, 5, 6]));
    }
    assert!(
        mesh.attribute(Mesh::ATTRIBUTE_TANGENT).is_none(),
        "quad mesh must not have TANGENT"
    );

    let result = apply_smooth_normals(&mut mesh, "tests/uv_only_quad", None);
    assert!(result.generated);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(
        !result.warnings.contains(&SMOOTH_NORMAL_NO_BASIS_WARNING),
        "UV-derived tangents must avoid the NO_BASIS warning"
    );
    assert_eq!(result.values.len(), 7);
    for value in &result.values {
        assert_valid_stored_value(*value);
    }
    // For the planar quad the object-space smooth normal is +Z and the
    // UV-derived TBN is (X, Y, Z), so tangent-space encoding is [0.5, 0.5].
    for value in &result.values[..4] {
        assert!((value[0] - 0.5).abs() <= 1e-3, "encoded {value:?}");
        assert!((value[1] - 0.5).abs() <= 1e-3, "encoded {value:?}");
    }
    // Degenerate vertices fall back to their original NORMAL (+Z).
    for value in &result.values[4..] {
        let decoded = decode_oct([value[0], value[1]]);
        assert!(decoded.z > 1.0 - 1e-3, "decoded {decoded:?}");
    }
}

#[test]
fn missing_tangent_and_texcoord_warns_and_falls_back_safely() {
    let positions = vec![
        [0.0_f32, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 0.0, 1.0],
        [0.0, 0.0, 1.0],
    ];
    let normals = vec![[0.0_f32, 1.0, 0.0]; 4];
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_indices(bevy::mesh::Indices::U32(vec![0, 2, 1, 0, 3, 2]));
    assert!(mesh.attribute(Mesh::ATTRIBUTE_TANGENT).is_none());
    assert!(mesh.attribute(Mesh::ATTRIBUTE_UV_0).is_none());

    let result = apply_smooth_normals(&mut mesh, "tests/no_basis", None);
    assert!(result.generated);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(
        result.warnings.contains(&SMOOTH_NORMAL_NO_BASIS_WARNING),
        "expected NO_BASIS warning, got {:?}",
        result.warnings
    );
    assert_eq!(result.values.len(), 4);
    for value in &result.values {
        assert_valid_stored_value(*value);
    }
    // Object-space smooth normals (+Y from the original NORMALs) are encoded
    // directly when no tangent basis exists.
    let expected = encode_oct(Vec3::Y);
    for value in &result.values {
        assert!((value[0] - expected[0]).abs() <= 1e-4);
        assert!((value[1] - expected[1]).abs() <= 1e-4);
    }
    // The attribute is inserted even in the object-space fallback path.
    assert_eq!(smooth_values(&mesh).len(), 4);
}

#[test]
fn project_to_tangent_space_matches_manual_projection() {
    let tbn = gram_schmidt_tbn(Vec3::Z, Vec3::new(1.0, 0.2, 0.0), 1.0).unwrap();
    let smooth = Vec3::new(1.0, 1.0, 1.0).normalize();
    let projected = project_to_tangent_space(smooth, tbn).unwrap();
    let manual = Vec3::new(smooth.dot(tbn.0), smooth.dot(tbn.1), smooth.dot(tbn.2)).normalize();
    assert!((projected - manual).length() <= 1e-6);
}

// ---------------------------------------------------------------------------
// Golden fixtures: `_SMOOTH_NORMAL` accessor values
// ---------------------------------------------------------------------------

struct GltfPrimitiveSmoothNormal {
    primitive: String,
    accessor_type: String,
    component_type: u64,
    normalized: bool,
    sparse: bool,
    values: Vec<[f32; 4]>,
}

fn load_gltf_smooth_normals(gltf_file: &str, bin_file: &str) -> Vec<GltfPrimitiveSmoothNormal> {
    let gltf_path = repo_path(&format!("assets/fixtures/golden/meshes/{gltf_file}"));
    let gltf_text = fs::read_to_string(&gltf_path)
        .unwrap_or_else(|error| panic!("failed to read {gltf_path:?}: {error}"));
    let root = parse_json(&gltf_text).expect("glTF JSON must parse");
    let bin_path = repo_path(&format!("assets/fixtures/golden/meshes/{bin_file}"));
    let bin =
        fs::read(&bin_path).unwrap_or_else(|error| panic!("failed to read {bin_path:?}: {error}"));

    let accessors = root
        .get("accessors")
        .and_then(|value| value.as_arr())
        .expect("glTF accessors array");
    let buffer_views = root
        .get("bufferViews")
        .and_then(|value| value.as_arr())
        .expect("glTF bufferViews array");
    let meshes = root
        .get("meshes")
        .and_then(|value| value.as_arr())
        .expect("glTF meshes array");

    let mut results = Vec::new();
    for (mesh_index, mesh) in meshes.iter().enumerate() {
        let primitives = mesh
            .get("primitives")
            .and_then(|value| value.as_arr())
            .expect("mesh primitives array");
        for (primitive_index, primitive) in primitives.iter().enumerate() {
            let accessor_index = primitive
                .get("attributes")
                .and_then(|attributes| attributes.get("_SMOOTH_NORMAL"))
                .and_then(|value| value.as_u64())
                .unwrap_or_else(|| {
                    panic!("mesh {mesh_index} primitive {primitive_index} lacks _SMOOTH_NORMAL")
                }) as usize;
            let accessor = &accessors[accessor_index];
            let accessor_type = accessor
                .get("type")
                .and_then(|value| value.as_str())
                .expect("accessor type")
                .to_owned();
            let component_type = accessor
                .get("componentType")
                .and_then(|value| value.as_u64())
                .expect("accessor componentType");
            let normalized = accessor
                .get("normalized")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            let sparse = accessor.get("sparse").is_some();
            let count = accessor
                .get("count")
                .and_then(|value| value.as_u64())
                .expect("accessor count") as usize;
            let accessor_offset = accessor
                .get("byteOffset")
                .and_then(|value| value.as_u64())
                .unwrap_or(0) as usize;
            let buffer_view_index = accessor
                .get("bufferView")
                .and_then(|value| value.as_u64())
                .expect("accessor bufferView") as usize;
            let buffer_view = &buffer_views[buffer_view_index];
            let view_offset = buffer_view
                .get("byteOffset")
                .and_then(|value| value.as_u64())
                .unwrap_or(0) as usize;
            assert!(
                buffer_view.get("byteStride").is_none(),
                "golden _SMOOTH_NORMAL accessor must be tightly packed"
            );
            let start = view_offset + accessor_offset;
            let mut values = Vec::with_capacity(count);
            for vertex in 0..count {
                let base = start + vertex * 16;
                let mut components = [0.0_f32; 4];
                for (component, slot) in components.iter_mut().enumerate() {
                    let offset = base + component * 4;
                    *slot = f32::from_le_bytes(
                        bin[offset..offset + 4].try_into().expect("4-byte float"),
                    );
                }
                values.push(components);
            }
            results.push(GltfPrimitiveSmoothNormal {
                primitive: format!("{mesh_index}:{primitive_index}"),
                accessor_type,
                component_type,
                normalized,
                sparse,
                values,
            });
        }
    }
    results
}

#[test]
fn golden_fixture_smooth_normals_validate_and_decode_to_unit_normals() {
    for (gltf_file, bin_file, expected_primitives) in [
        ("character.gltf", "character.bin", 4usize),
        ("rigged_morph.gltf", "rigged_morph.bin", 4usize),
    ] {
        let asset = format!("assets/fixtures/golden/meshes/{gltf_file}");
        let primitives = load_gltf_smooth_normals(gltf_file, bin_file);
        assert_eq!(primitives.len(), expected_primitives);
        for primitive in &primitives {
            assert_eq!(primitive.accessor_type, "VEC4");
            assert_eq!(primitive.component_type, 5126);
            assert!(!primitive.normalized);
            assert!(!primitive.sparse);
            assert!(!primitive.values.is_empty());

            let diagnostics = validate_smooth_normal_accessor(
                &primitive.accessor_type,
                primitive.component_type as u32,
                primitive.normalized,
                primitive.sparse,
                &primitive.values,
                &asset,
                Some(&primitive.primitive),
            );
            assert!(
                diagnostics.is_empty(),
                "{gltf_file} {}: {diagnostics:?}",
                primitive.primitive
            );
            let value_diagnostics = validate_smooth_normal_values(
                &primitive.values,
                &asset,
                Some(&primitive.primitive),
            );
            assert!(
                value_diagnostics.is_empty(),
                "{gltf_file} {}: {value_diagnostics:?}",
                primitive.primitive
            );

            for (vertex, value) in primitive.values.iter().enumerate() {
                assert_valid_stored_value(*value);
                let decoded = decode_oct([value[0], value[1]]);
                assert!(decoded.is_finite());
                assert!(
                    (decoded.length() - 1.0).abs() <= TOLERANCE,
                    "{gltf_file} {} vertex {vertex}: decoded length {}",
                    primitive.primitive,
                    decoded.length()
                );
            }
        }
    }
}

#[test]
fn applying_valid_golden_smooth_normals_is_a_no_op() {
    // Build a mesh carrying a valid _SMOOTH_NORMAL copied from the fixture to
    // confirm valid data is preserved verbatim and never regenerated.
    let primitives = load_gltf_smooth_normals("character.gltf", "character.bin");
    let fixture_values = primitives[0].values.clone();
    let mut mesh = hard_edge_cube_mesh();
    let cube_count = 24;
    let mut values = fixture_values.clone();
    values.resize(cube_count, fixture_values[0]);
    mesh.insert_attribute(smooth_normal_attribute(), values.clone());
    let result = apply_smooth_normals(&mut mesh, "tests/valid_existing", None);
    assert!(!result.generated);
    assert!(result.diagnostics.is_empty());
    assert_eq!(result.values, values);
    assert_eq!(smooth_values(&mesh), values);
}

// ---------------------------------------------------------------------------
// Determinism
// ---------------------------------------------------------------------------

#[test]
fn outline_plugin_runtime_system_generates_smooth_normals_once_and_is_idempotent() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()));
    app.init_asset::<Mesh>();
    app.init_asset::<bevy::shader::Shader>();
    app.add_plugins(AnimeOutlinePlugin);

    let mesh_handle = {
        let mut meshes = app.world_mut().resource_mut::<Assets<Mesh>>();
        meshes.add(uv_only_quad_mesh())
    };
    app.world_mut()
        .spawn((Mesh3d(mesh_handle.clone()), AnimeOutline));
    app.update();
    let first = {
        let meshes = app.world().resource::<Assets<Mesh>>();
        let mesh = meshes.get(&mesh_handle).expect("mesh asset present");
        smooth_values(mesh)
    };
    assert_eq!(first.len(), 4);
    for value in &first {
        assert_valid_stored_value(*value);
    }

    // Running additional frames must be a no-op (idempotent, no regeneration).
    app.update();
    let second = {
        let meshes = app.world().resource::<Assets<Mesh>>();
        let mesh = meshes.get(&mesh_handle).expect("mesh asset present");
        smooth_values(mesh)
    };
    assert_eq!(second, first);

    // Existing valid attribute is untouched; missing tangent basis falls back
    // safely (object-space encoding) without panicking.
    let no_basis_handle = {
        let mut meshes = app.world_mut().resource_mut::<Assets<Mesh>>();
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
        );
        mesh.insert_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
        );
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0_f32, 0.0, 1.0]; 3]);
        meshes.add(mesh)
    };
    app.world_mut()
        .spawn((Mesh3d(no_basis_handle.clone()), AnimeOutline));
    app.update();
    {
        let meshes = app.world().resource::<Assets<Mesh>>();
        let mesh = meshes.get(&no_basis_handle).expect("mesh asset present");
        let stored = smooth_values(mesh);
        assert_eq!(stored.len(), 3);
        for value in &stored {
            assert_valid_stored_value(*value);
        }
    }
}

#[test]
fn repeated_generation_is_byte_identical() {
    let mut mesh_a = hard_edge_cube_mesh();
    let mut mesh_b = hard_edge_cube_mesh();
    let result_a = apply_smooth_normals(&mut mesh_a, "tests/determinism", None);
    let result_b = apply_smooth_normals(&mut mesh_b, "tests/determinism", None);
    assert!(result_a.generated && result_b.generated);
    assert_eq!(result_a.values.len(), result_b.values.len());

    let bytes_a: Vec<u8> = result_a
        .values
        .iter()
        .flat_map(|value| value.iter().flat_map(|component| component.to_le_bytes()))
        .collect();
    let bytes_b: Vec<u8> = result_b
        .values
        .iter()
        .flat_map(|value| value.iter().flat_map(|component| component.to_le_bytes()))
        .collect();
    assert_eq!(
        bytes_a, bytes_b,
        "repeated generation must be byte-identical"
    );

    let stored_a = smooth_values(&mesh_a);
    let stored_b = smooth_values(&mesh_b);
    assert_eq!(stored_a, stored_b);

    // Repeated apply on the already generated mesh keeps identical bytes.
    let second = apply_smooth_normals(&mut mesh_a, "tests/determinism", None);
    assert!(!second.generated);
    assert_eq!(second.values, result_a.values);
}
