//! Tangent-space smooth normal encoding, validation and runtime fallback
//! generation for the `_SMOOTH_NORMAL` custom vertex attribute (`OUT-01`).
//!
//! This module implements the frozen contract in `docs/asset_spec.md` §6:
//!
//! - §6.1 octahedral encode/decode (`sign_oct(x) = if x >= 0 { 1 } else { -1 }`)
//!   and the `Float32x4` stored layout `(x, y, z = 0, w = 0|1)`;
//! - §6.2 Gram-Schmidt TBN basis construction, including deriving tangents from
//!   `TEXCOORD_0` triangle derivatives when `TANGENT` is absent and emitting
//!   `ANIME_SMOOTH_NORMAL_NO_BASIS` when neither is available;
//! - §6.3 runtime fallback generation (quantized position welding, area-weighted
//!   face-normal accumulation, tangent-space projection) written to an
//!   independent `_SMOOTH_NORMAL` attribute without touching `NORMAL`/`TANGENT`.
//!
//! The module is a sibling of [`super::gltf`], which owns the attribute
//! registration constants, and [`super::diagnostics`], which owns the frozen
//! diagnostic types and the single-value validation helper.

use std::collections::HashMap;

use bevy::log::warn;
use bevy::math::{Vec2, Vec3};
use bevy::mesh::{Indices, Mesh, VertexAttributeValues};

use super::diagnostics::{
    AssetDiagnostic, AssetDiagnosticCode, SMOOTH_NORMAL_TOLERANCE, log_diagnostic,
    validate_smooth_normal_value,
};
use super::gltf::smooth_normal_attribute;

/// Quantized position welding size (`docs/asset_spec.md` §6.3).
pub const SMOOTH_NORMAL_QUANT: f32 = 1e-4;

/// Stable warning code emitted when no tangent basis can be constructed.
pub const SMOOTH_NORMAL_NO_BASIS_WARNING: &str = "ANIME_SMOOTH_NORMAL_NO_BASIS";

/// Structured log target for smooth-normal warnings.
pub const SMOOTH_NORMAL_LOG_TARGET: &str = "bevy_hoyo_npr::assets::smooth_normals";

const VECTOR_EPSILON: f32 = 1e-12;
const AREA_EPSILON: f32 = 1e-12;

/// Frozen `sign_oct` helper: zero (including `-0.0`) takes the positive sign.
#[inline]
pub fn sign_oct(x: f32) -> f32 {
    if x >= 0.0 { 1.0 } else { -1.0 }
}

fn normalize_vec(v: Vec3) -> Option<Vec3> {
    if !v.is_finite() {
        return None;
    }
    let length = v.length();
    if !length.is_finite() || length <= VECTOR_EPSILON {
        None
    } else {
        Some(v / length)
    }
}

/// Checked octahedral encode: returns `None` for zero-length/non-finite input.
pub fn try_encode_oct(normal: Vec3) -> Option<[f32; 2]> {
    if !normal.is_finite() {
        return None;
    }
    let l1 = normal.x.abs() + normal.y.abs() + normal.z.abs();
    if !l1.is_finite() || l1 <= 0.0 {
        return None;
    }
    let px = normal.x / l1;
    let py = normal.y / l1;
    let (px, py) = if normal.z < 0.0 {
        (
            (1.0 - py.abs()) * sign_oct(px),
            (1.0 - px.abs()) * sign_oct(py),
        )
    } else {
        (px, py)
    };
    Some([
        (px * 0.5 + 0.5).clamp(0.0, 1.0),
        (py * 0.5 + 0.5).clamp(0.0, 1.0),
    ])
}

/// Octahedrally encode a tangent-space direction into the stored `[0, 1]^2`
/// domain (`docs/asset_spec.md` §6.1).
///
/// A zero-length or non-finite input is invalid (`InvalidSmoothNormal` in the
/// runtime); callers that must distinguish it use [`try_encode_oct`]. This
/// infallible form maps such input to the neutral `[0.5, 0.5]` encoding so it
/// can never produce NaN bytes or panic.
pub fn encode_oct(normal: Vec3) -> [f32; 2] {
    try_encode_oct(normal).unwrap_or([0.5, 0.5])
}

/// Decode stored octahedral `[0, 1]^2` coordinates into a unit tangent-space
/// normal (`docs/asset_spec.md` §6.1).
pub fn decode_oct(xy: [f32; 2]) -> Vec3 {
    let px = xy[0] * 2.0 - 1.0;
    let py = xy[1] * 2.0 - 1.0;
    let z = 1.0 - px.abs() - py.abs();
    let (px, py) = if z < 0.0 {
        (
            (1.0 - py.abs()) * sign_oct(px),
            (1.0 - px.abs()) * sign_oct(py),
        )
    } else {
        (px, py)
    };
    normalize_vec(Vec3::new(px, py, z)).unwrap_or(Vec3::Z)
}

/// Frozen quantized weld key: `(round(x / 1e-4), round(y / 1e-4), round(z / 1e-4))`.
///
/// Rounding is performed in `f64` with round-half-away-from-zero, matching
/// both Rust's `f64::round` and `tools/blender/bake_smooth_normals.py`.
pub fn weld_key(position: Vec3, quant: f32) -> [i64; 3] {
    let quant = if quant.is_finite() && quant > 0.0 {
        quant as f64
    } else {
        SMOOTH_NORMAL_QUANT as f64
    };
    [
        (f64::from(position.x) / quant).round() as i64,
        (f64::from(position.y) / quant).round() as i64,
        (f64::from(position.z) / quant).round() as i64,
    ]
}

/// Build the frozen tangent-space basis `(T, B, N)` from `NORMAL` and `TANGENT`
/// (`docs/asset_spec.md` §6.2):
///
/// ```text
/// N = normalize(NORMAL)
/// T = normalize(TANGENT.xyz - N * dot(N, TANGENT.xyz))
/// B = cross(N, T) * sign(TANGENT.w)
/// ```
///
/// Returns `None` when `NORMAL` is degenerate or `TANGENT.xyz` is zero-length
/// or parallel to `NORMAL`.
pub fn gram_schmidt_tbn(normal: Vec3, tangent: Vec3, tangent_w: f32) -> Option<(Vec3, Vec3, Vec3)> {
    if !tangent_w.is_finite() {
        return None;
    }
    let n = normalize_vec(normal)?;
    let orthogonal = tangent - n * n.dot(tangent);
    let t = normalize_vec(orthogonal)?;
    let w_sign = if tangent_w >= 0.0 { 1.0 } else { -1.0 };
    let b = n.cross(t) * w_sign;
    Some((t, b, n))
}

/// Project an object-space smooth normal into the `(T, B, N)` basis, normalized.
pub fn project_to_tangent_space(smooth_object: Vec3, tbn: (Vec3, Vec3, Vec3)) -> Option<Vec3> {
    let smooth = normalize_vec(smooth_object)?;
    let (tangent, bitangent, normal) = tbn;
    let projected = Vec3::new(
        smooth.dot(tangent),
        smooth.dot(bitangent),
        smooth.dot(normal),
    );
    normalize_vec(projected)
}

/// Triangle geometry helper: returns `(unit_face_normal, area)` or `None` for
/// degenerate triangles.
fn triangle_normal_and_area(p0: Vec3, p1: Vec3, p2: Vec3) -> Option<(Vec3, f32)> {
    let cross = (p1 - p0).cross(p2 - p0);
    if !cross.is_finite() {
        return None;
    }
    let double_area = cross.length();
    if !double_area.is_finite() || double_area <= AREA_EPSILON {
        return None;
    }
    let area = 0.5 * double_area;
    let face_normal = cross / double_area;
    Some((face_normal, area))
}

/// Compute area-weighted object-space smooth normals per welded position group
/// (`docs/asset_spec.md` §6.3).
///
/// Triangles are accumulated in the given (ascending index) order and each
/// triangle's three vertices are visited in order. Vertices whose weld group
/// has a degenerate accumulated normal fall back to their own normalized
/// `NORMAL` (or `+Z` if that is also degenerate).
pub fn welded_smooth_object_normals(
    positions: &[Vec3],
    normals: &[Vec3],
    triangles: &[[u32; 3]],
) -> Vec<Vec3> {
    let vertex_count = positions.len();
    let keys: Vec<[i64; 3]> = positions
        .iter()
        .map(|position| weld_key(*position, SMOOTH_NORMAL_QUANT))
        .collect();

    let mut accum: HashMap<[i64; 3], Vec3> = HashMap::with_capacity(vertex_count);
    for key in &keys {
        accum.entry(*key).or_insert(Vec3::ZERO);
    }

    for triangle in triangles {
        let [i0, i1, i2] = *triangle;
        let (i0, i1, i2) = (i0 as usize, i1 as usize, i2 as usize);
        if i0 >= vertex_count || i1 >= vertex_count || i2 >= vertex_count {
            continue;
        }
        let Some((face_normal, area)) =
            triangle_normal_and_area(positions[i0], positions[i1], positions[i2])
        else {
            continue;
        };
        let weighted = face_normal * area;
        for index in [i0, i1, i2] {
            if let Some(bucket) = accum.get_mut(&keys[index]) {
                *bucket += weighted;
            }
        }
    }

    let mut group_normals: HashMap<[i64; 3], Option<Vec3>> = HashMap::with_capacity(accum.len());
    for (key, bucket) in &accum {
        group_normals.insert(*key, normalize_vec(*bucket));
    }

    let mut result = Vec::with_capacity(vertex_count);
    for (vertex_index, key) in keys.iter().enumerate() {
        let smooth = group_normals
            .get(key)
            .copied()
            .flatten()
            .or_else(|| normals.get(vertex_index).copied().and_then(normalize_vec))
            .unwrap_or(Vec3::Z);
        result.push(smooth);
    }
    result
}

/// Derive per-vertex tangents from `TEXCOORD_0` triangle derivatives.
///
/// Uses the standard `dP/du`, `dP/dv` solve; triangles with a degenerate UV
/// determinant are skipped. The returned `(tangent, bitangent)` accumulation
/// vectors are unnormalized and orthogonalized against `NORMAL` by the caller.
fn derive_tangents_from_uv(
    positions: &[Vec3],
    uvs: &[Vec2],
    triangles: &[[u32; 3]],
) -> Vec<Option<(Vec3, Vec3)>> {
    let vertex_count = positions.len();
    let mut tangent_accum = vec![Vec3::ZERO; vertex_count];
    let mut bitangent_accum = vec![Vec3::ZERO; vertex_count];
    let mut touched = vec![false; vertex_count];

    for triangle in triangles {
        let [i0, i1, i2] = *triangle;
        let (i0, i1, i2) = (i0 as usize, i1 as usize, i2 as usize);
        if i0 >= vertex_count
            || i1 >= vertex_count
            || i2 >= vertex_count
            || i0 >= uvs.len()
            || i1 >= uvs.len()
            || i2 >= uvs.len()
        {
            continue;
        }
        let p0 = positions[i0];
        let p1 = positions[i1];
        let p2 = positions[i2];
        let uv0 = uvs[i0];
        let uv1 = uvs[i1];
        let uv2 = uvs[i2];

        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let du1 = uv1.x - uv0.x;
        let dv1 = uv1.y - uv0.y;
        let du2 = uv2.x - uv0.x;
        let dv2 = uv2.y - uv0.y;
        let determinant = du1 * dv2 - du2 * dv1;
        if !determinant.is_finite() || determinant.abs() <= VECTOR_EPSILON {
            continue;
        }
        let inv = 1.0 / determinant;
        let tangent = (e1 * dv2 - e2 * dv1) * inv;
        let bitangent = (e2 * du1 - e1 * du2) * inv;
        if !tangent.is_finite() || !bitangent.is_finite() {
            continue;
        }
        for index in [i0, i1, i2] {
            tangent_accum[index] += tangent;
            bitangent_accum[index] += bitangent;
            touched[index] = true;
        }
    }

    (0..vertex_count)
        .map(|index| {
            if touched[index] {
                Some((tangent_accum[index], bitangent_accum[index]))
            } else {
                None
            }
        })
        .collect()
}

/// Result of inspecting or generating `_SMOOTH_NORMAL` for one mesh.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SmoothNormalResult {
    /// Final `Float32x4` values, one per vertex.
    pub values: Vec<[f32; 4]>,
    /// Whether the values were generated by the runtime fallback path.
    pub generated: bool,
    /// Stable warning codes emitted while generating (e.g.
    /// `ANIME_SMOOTH_NORMAL_NO_BASIS`).
    pub warnings: Vec<&'static str>,
    /// `InvalidSmoothNormal` diagnostics for malformed existing attributes.
    pub diagnostics: Vec<AssetDiagnostic>,
}

/// Read the `_SMOOTH_NORMAL` attribute values from a mesh if present with the
/// frozen `Float32x4` format.
pub fn read_smooth_normal_attribute(mesh: &Mesh) -> Option<Vec<[f32; 4]>> {
    match mesh.attribute(smooth_normal_attribute()) {
        Some(VertexAttributeValues::Float32x4(values)) => Some(values.clone()),
        _ => None,
    }
}

fn mesh_positions(mesh: &Mesh) -> Vec<Vec3> {
    match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
        Some(VertexAttributeValues::Float32x3(values)) => values
            .iter()
            .map(|value| Vec3::from_array(*value))
            .collect(),
        _ => Vec::new(),
    }
}

fn mesh_normals(mesh: &Mesh, vertex_count: usize) -> Vec<Vec3> {
    let mut normals = match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
        Some(VertexAttributeValues::Float32x3(values)) => values
            .iter()
            .map(|value| Vec3::from_array(*value))
            .collect(),
        Some(VertexAttributeValues::Float32x4(values)) => values
            .iter()
            .map(|value| Vec3::new(value[0], value[1], value[2]))
            .collect(),
        _ => Vec::new(),
    };
    normals.resize(vertex_count, Vec3::Z);
    normals
}

fn mesh_tangents(mesh: &Mesh) -> Option<Vec<[f32; 4]>> {
    match mesh.attribute(Mesh::ATTRIBUTE_TANGENT) {
        Some(VertexAttributeValues::Float32x4(values)) => Some(values.clone()),
        _ => None,
    }
}

fn mesh_uvs(mesh: &Mesh) -> Option<Vec<Vec2>> {
    match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
        Some(VertexAttributeValues::Float32x2(values)) => Some(
            values
                .iter()
                .map(|value| Vec2::from_array(*value))
                .collect(),
        ),
        _ => None,
    }
}

fn mesh_triangles(mesh: &Mesh, vertex_count: usize) -> Vec<[u32; 3]> {
    let triangles: Vec<[u32; 3]> = match mesh.indices() {
        Some(Indices::U16(values)) => values
            .as_chunks::<3>()
            .0
            .iter()
            .map(|chunk| {
                [
                    u32::from(chunk[0]),
                    u32::from(chunk[1]),
                    u32::from(chunk[2]),
                ]
            })
            .collect(),
        Some(Indices::U32(values)) => values
            .as_chunks::<3>()
            .0
            .iter()
            .map(|chunk| [chunk[0], chunk[1], chunk[2]])
            .collect(),
        None => (0..vertex_count / 3)
            .map(|triangle| {
                let base = (triangle * 3) as u32;
                [base, base + 1, base + 2]
            })
            .collect(),
    };
    triangles
        .into_iter()
        .filter(|triangle| {
            triangle
                .iter()
                .all(|index| (*index as usize) < vertex_count)
        })
        .collect()
}

/// Validate a sequence of `_SMOOTH_NORMAL` values, returning at most one
/// `InvalidSmoothNormal` diagnostic (the first offending value).
///
/// `w == 0.0` is a legal marker meaning "regenerate"; it is not a diagnostic.
pub fn validate_smooth_normal_values(
    values: &[[f32; 4]],
    asset: &str,
    material: Option<&str>,
) -> Vec<AssetDiagnostic> {
    for value in values {
        let diagnostics = validate_smooth_normal_value(*value, asset, material);
        if let Some(first) = diagnostics.into_iter().next() {
            return vec![first];
        }
    }
    Vec::new()
}

/// Inspect the mesh's `_SMOOTH_NORMAL` attribute, or generate runtime fallback
/// values when it is missing, marked invalid (`w == 0.0`), or malformed.
///
/// The returned values are never written back to the mesh; use
/// [`apply_smooth_normals`] to insert them into the independent attribute.
/// `NORMAL` and `TANGENT` are only read.
pub fn generate_smooth_normals(
    mesh: &Mesh,
    asset: &str,
    material: Option<&str>,
) -> SmoothNormalResult {
    let positions = mesh_positions(mesh);
    let vertex_count = positions.len();

    let mut diagnostics = Vec::new();
    let mut existing_values: Option<Vec<[f32; 4]>> = None;
    let mut needs_fallback = true;

    match mesh.attribute(smooth_normal_attribute()) {
        Some(VertexAttributeValues::Float32x4(values)) => {
            let values = values.clone();
            if values.len() == vertex_count && vertex_count > 0 {
                let value_diagnostics = validate_smooth_normal_values(&values, asset, material);
                let has_zero_marker = values
                    .iter()
                    .any(|value| value[3].is_finite() && value[3].abs() <= SMOOTH_NORMAL_TOLERANCE);
                if value_diagnostics.is_empty() && !has_zero_marker {
                    existing_values = Some(values);
                    needs_fallback = false;
                } else {
                    diagnostics.extend(value_diagnostics);
                }
            } else if vertex_count > 0 {
                diagnostics.push(AssetDiagnostic::new(
                    AssetDiagnosticCode::InvalidSmoothNormal,
                    asset,
                    None,
                    material,
                    format!(
                        "_SMOOTH_NORMAL has {} values for {vertex_count} vertices",
                        values.len()
                    ),
                ));
            }
        }
        Some(_) => {
            diagnostics.push(AssetDiagnostic::new(
                AssetDiagnosticCode::InvalidSmoothNormal,
                asset,
                None,
                material,
                "_SMOOTH_NORMAL must be a Float32x4 vertex attribute",
            ));
        }
        None => {}
    }

    if let Some(values) = existing_values {
        return SmoothNormalResult {
            values,
            generated: false,
            warnings: Vec::new(),
            diagnostics,
        };
    }

    let mut result = SmoothNormalResult {
        generated: true,
        diagnostics,
        ..SmoothNormalResult::default()
    };

    if vertex_count == 0 || !needs_fallback {
        return result;
    }

    let normals = mesh_normals(mesh, vertex_count);
    let triangles = mesh_triangles(mesh, vertex_count);
    let smooth_object = welded_smooth_object_normals(&positions, &normals, &triangles);

    let tangents = mesh_tangents(mesh);
    let uvs = mesh_uvs(mesh);
    let derived_tangents = match &uvs {
        Some(uvs) => derive_tangents_from_uv(&positions, uvs, &triangles),
        None => vec![None; vertex_count],
    };

    let mut warnings = Vec::new();
    let mut object_space_fallback_used = false;
    let mut values = Vec::with_capacity(vertex_count);

    for vertex_index in 0..vertex_count {
        let raw_normal = normals.get(vertex_index).copied().unwrap_or(Vec3::Z);
        let normal = normalize_vec(raw_normal).unwrap_or(Vec3::Z);

        let mut basis: Option<(Vec3, Vec3, Vec3)> = None;
        if let Some(tangent_values) = &tangents
            && let Some(tangent) = tangent_values.get(vertex_index)
        {
            basis = gram_schmidt_tbn(
                normal,
                Vec3::new(tangent[0], tangent[1], tangent[2]),
                tangent[3],
            );
        }
        if basis.is_none()
            && let Some((tangent_accum, bitangent_accum)) =
                derived_tangents.get(vertex_index).copied().flatten()
        {
            let orthogonal = tangent_accum - normal * normal.dot(tangent_accum);
            if let Some(tangent) = normalize_vec(orthogonal) {
                let sign = if normal.cross(tangent).dot(bitangent_accum) < 0.0 {
                    -1.0
                } else {
                    1.0
                };
                let bitangent = normal.cross(tangent) * sign;
                basis = Some((tangent, bitangent, normal));
            }
        }

        let smooth_object_normal = smooth_object
            .get(vertex_index)
            .copied()
            .and_then(normalize_vec)
            .unwrap_or(Vec3::Z);

        let encoded = match basis {
            Some(tbn) => project_to_tangent_space(smooth_object_normal, tbn)
                .and_then(try_encode_oct)
                .unwrap_or([0.5, 0.5]),
            None => {
                object_space_fallback_used = true;
                try_encode_oct(smooth_object_normal).unwrap_or([0.5, 0.5])
            }
        };
        values.push([encoded[0], encoded[1], 0.0, 1.0]);
    }

    if object_space_fallback_used {
        warnings.push(SMOOTH_NORMAL_NO_BASIS_WARNING);
        warn!(
            target: SMOOTH_NORMAL_LOG_TARGET,
            code = SMOOTH_NORMAL_NO_BASIS_WARNING,
            asset, material = material.unwrap_or("None"),
            "unable to construct a tangent basis for _SMOOTH_NORMAL; falling back to object-space smooth normals"
        );
    }

    result.values = values;
    result.warnings = warnings;
    result
}

/// Inspect or generate `_SMOOTH_NORMAL` for `mesh` and, when generation ran,
/// insert the result as the independent `Float32x4` `_SMOOTH_NORMAL` attribute.
///
/// `NORMAL` and `TANGENT` are never modified. Any `InvalidSmoothNormal`
/// diagnostics are logged via [`log_diagnostic`] and returned in the result.
pub fn apply_smooth_normals(
    mesh: &mut Mesh,
    asset: &str,
    material: Option<&str>,
) -> SmoothNormalResult {
    let result = generate_smooth_normals(mesh, asset, material);
    for diagnostic in &result.diagnostics {
        log_diagnostic(diagnostic);
    }
    if result.generated && !result.values.is_empty() {
        mesh.insert_attribute(smooth_normal_attribute(), result.values.clone());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oct_roundtrip_axes_and_diagonals() {
        let directions = [
            Vec3::X,
            Vec3::NEG_X,
            Vec3::Y,
            Vec3::NEG_Y,
            Vec3::Z,
            Vec3::NEG_Z,
            Vec3::new(1.0, 1.0, 1.0).normalize(),
            Vec3::new(1.0, -1.0, 1.0).normalize(),
            Vec3::new(-1.0, 1.0, 1.0).normalize(),
            Vec3::new(1.0, 1.0, -1.0).normalize(),
            Vec3::new(-1.0, -1.0, -1.0).normalize(),
            Vec3::new(0.0, 1.0, -1.0).normalize(),
        ];
        for direction in directions {
            let encoded = encode_oct(direction);
            assert!(
                encoded
                    .iter()
                    .all(|component| (0.0..=1.0).contains(component))
            );
            let decoded = decode_oct(encoded);
            assert!((decoded.length() - 1.0).abs() <= 1e-4);
            assert!(
                direction.dot(decoded) >= 1.0 - 1e-4,
                "direction {direction:?} decoded to {decoded:?}"
            );
        }
    }

    #[test]
    fn decode_oct_matches_frozen_formula() {
        assert!((decode_oct([0.5, 0.5]) - Vec3::Z).length() <= 1e-5);
        assert!((decode_oct([0.0, 0.5]) - Vec3::NEG_X).length() <= 1e-5);
        assert!((decode_oct([1.0, 0.5]) - Vec3::X).length() <= 1e-5);
        assert!((decode_oct([0.5, 0.0]) - Vec3::NEG_Y).length() <= 1e-5);
        assert!((decode_oct([0.5, 1.0]) - Vec3::Y).length() <= 1e-5);
    }
}
