# SPDX-License-Identifier: MIT OR Apache-2.0
# Copyright (c) 2026 bevy_hoyo_npr contributors
#
# This file is dual-licensed under MIT OR Apache-2.0 (see LICENSE-MIT and
# LICENSE-APACHE at the repository root).
#
# Clean-room implementation written for TOOL-02 against
# docs/asset_spec.md section 6 and docs/architecture.md section 8.2.  No code,
# shader graph, mesh or texture from GPL projects or community repositories
# (such as PaoloESAN/gacha-setup) was copied.
"""Bake tangent-space smooth normals for outline extrusion into glTF.

Pure-algorithm helpers (octahedral encode/decode, welding/area weighting,
Gram-Schmidt TBN construction and tangent-space projection) do not depend on
``bpy`` and can be imported and statically reviewed with plain Python.

Run inside Blender 5.2, for example::

    blender --background --factory-startup \
        --python tools/blender/bake_smooth_normals.py -- \
        --input character.blend --output character.gltf

or import this file as a module from a Blender script and call
``bake_object(obj, write_uv1=False)``.
"""

from __future__ import annotations

import argparse
import math
import os
import sys
from typing import Dict, List, Optional, Sequence, Tuple

try:  # Keep the pure algorithm section importable outside Blender.
    import bpy  # type: ignore[import-not-found]
except ImportError:  # pragma: no cover - exercised outside Blender
    bpy = None


# Frozen constants from docs/asset_spec.md sections 6.1 and 6.3.
QUANT = 1e-4
SMOOTH_NORMAL_ATTRIBUTE_NAME = "_SMOOTH_NORMAL"
TEXCOORD1_LAYER_NAME = "TexCoord1"
SMOOTH_NORMAL_COMPONENT_COUNT = 4
SMOOTH_NORMAL_VALID_W = 1.0
SMOOTH_NORMAL_TOLERANCE = 1e-5

# Blender stores our four-component custom attribute as a 4D vector on face
# corners.  Blender's glTF exporter splits mesh corners into glTF vertices and
# exports this attribute as a glTF custom vertex attribute named
# ``_SMOOTH_NORMAL`` with accessor type VEC4 / componentType FLOAT (5126).
# Corner domain is intentional: hard edges and UV seams have different TBNs
# per corner, so the tangent-space encoding must be computed per corner even
# though the underlying smoothed object-space normal is welded per position.
BLENDER_SMOOTH_NORMAL_ATTRIBUTE_TYPE = "FLOAT4"
BLENDER_SMOOTH_NORMAL_ATTRIBUTE_DOMAIN = "CORNER"

VECTOR_EPSILON = 1e-12
AREA_EPSILON = 1e-12

Vec2 = Tuple[float, float]
Vec3 = Tuple[float, float, float]
Vec4 = Tuple[float, float, float, float]
WeldKey = Tuple[int, int, int]


class SmoothNormalError(ValueError):
    """Base error for invalid smooth-normal inputs or baking failures."""


class SmoothNormalBakeError(SmoothNormalError):
    """Blender-side baking/export failure."""


class NgonsRejected(SmoothNormalError):
    """Raised when a mesh contains an N-gon (face with more than 4 edges)."""

    def __init__(
        self,
        message: str,
        face_indices: Sequence[int] = (),
    ) -> None:
        super().__init__(message)
        self.face_indices = tuple(int(index) for index in face_indices)


# ---------------------------------------------------------------------------
# Pure algorithm (no bpy dependency)
# ---------------------------------------------------------------------------


def _all_finite(values: Sequence[float]) -> bool:
    return all(math.isfinite(float(value)) for value in values)


def _ensure_vec2(value: Sequence[float], name: str) -> Vec2:
    if len(value) != 2:
        raise SmoothNormalError(f"{name} must have 2 components, got {len(value)}")
    x, y = float(value[0]), float(value[1])
    if not _all_finite((x, y)):
        raise SmoothNormalError(f"{name} contains a non-finite component: {(x, y)!r}")
    return (x, y)


def _ensure_vec3(value: Sequence[float], name: str) -> Vec3:
    if len(value) != 3:
        raise SmoothNormalError(f"{name} must have 3 components, got {len(value)}")
    x, y, z = float(value[0]), float(value[1]), float(value[2])
    if not _all_finite((x, y, z)):
        raise SmoothNormalError(
            f"{name} contains a non-finite component: {(x, y, z)!r}"
        )
    return (x, y, z)


def vec_add(a: Vec3, b: Vec3) -> Vec3:
    return (a[0] + b[0], a[1] + b[1], a[2] + b[2])


def vec_sub(a: Vec3, b: Vec3) -> Vec3:
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def vec_scale(v: Vec3, scalar: float) -> Vec3:
    return (v[0] * scalar, v[1] * scalar, v[2] * scalar)


def vec_dot(a: Vec3, b: Vec3) -> float:
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def vec_cross(a: Vec3, b: Vec3) -> Vec3:
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def vec_length(v: Vec3) -> float:
    return math.sqrt(vec_dot(v, v))


def vec_normalize(v: Sequence[float], epsilon: float = VECTOR_EPSILON) -> Optional[Vec3]:
    """Return a unit vector, or None when the input length is <= epsilon."""
    vector = _ensure_vec3(v, "vector")
    length = vec_length(vector)
    if not math.isfinite(length):
        raise SmoothNormalError(f"vector length is not finite: {vector!r}")
    if length <= epsilon:
        return None
    return (vector[0] / length, vector[1] / length, vector[2] / length)


def _round_half_away_from_zero(value: float) -> int:
    """Round like Rust's f64::round (ties away from zero) for weld keys."""
    if not math.isfinite(value):
        raise SmoothNormalError(f"cannot quantize non-finite weld coordinate: {value!r}")
    if value >= 0.0:
        return int(math.floor(value + 0.5))
    return int(math.ceil(value - 0.5))


def quantize_weld_key(position: Sequence[float], quant: float = QUANT) -> WeldKey:
    """Quantize an object-space position into the frozen weld key."""
    if not math.isfinite(quant) or quant <= 0.0:
        raise SmoothNormalError(f"quant must be a positive finite value, got {quant!r}")
    px, py, pz = _ensure_vec3(position, "position")
    return (
        _round_half_away_from_zero(px / quant),
        _round_half_away_from_zero(py / quant),
        _round_half_away_from_zero(pz / quant),
    )


def compute_weld_keys(
    positions: Sequence[Sequence[float]], quant: float = QUANT
) -> List[WeldKey]:
    return [quantize_weld_key(position, quant) for position in positions]


def sign_oct(x: float) -> float:
    """Frozen sign_oct: zero (including -0.0) takes the positive sign."""
    if not math.isfinite(x):
        raise SmoothNormalError(f"sign_oct received a non-finite value: {x!r}")
    return 1.0 if x >= 0.0 else -1.0


def _clamp01(value: float) -> float:
    if value < 0.0:
        return 0.0
    if value > 1.0:
        return 1.0
    return value


def oct_encode(normal: Sequence[float]) -> Vec2:
    """Octahedrally encode a tangent-space direction into [0, 1]^2.

    Implements the frozen formula in docs/asset_spec.md section 6.1.  A zero
    length or non-finite input is invalid (InvalidSmoothNormal in the runtime).
    """
    nx, ny, nz = _ensure_vec3(normal, "tangent-space normal")
    l1 = abs(nx) + abs(ny) + abs(nz)
    if l1 <= 0.0:
        raise SmoothNormalError("cannot octahedrally encode a zero-length normal")

    px = nx / l1
    py = ny / l1
    if nz < 0.0:
        px, py = (
            (1.0 - abs(py)) * sign_oct(px),
            (1.0 - abs(px)) * sign_oct(py),
        )

    stored_x = _clamp01(px * 0.5 + 0.5)
    stored_y = _clamp01(py * 0.5 + 0.5)
    return (stored_x, stored_y)


def oct_decode(xy: Sequence[float]) -> Vec3:
    """Decode stored octahedral coordinates in [0, 1]^2 to a unit Vec3."""
    x, y = _ensure_vec2(xy, "octahedral coordinates")
    px = x * 2.0 - 1.0
    py = y * 2.0 - 1.0
    z = 1.0 - abs(px) - abs(py)
    if z < 0.0:
        px, py = (
            (1.0 - abs(py)) * sign_oct(px),
            (1.0 - abs(px)) * sign_oct(py),
        )
    decoded = vec_normalize((px, py, z))
    if decoded is None:
        raise SmoothNormalError("octahedral decode produced a zero-length normal")
    return decoded


def triangle_normal_and_area(
    p0: Sequence[float], p1: Sequence[float], p2: Sequence[float]
) -> Tuple[Optional[Vec3], float]:
    """Return ``(unit_face_normal, area)``; degenerate triangles yield None."""
    a = _ensure_vec3(p0, "p0")
    b = _ensure_vec3(p1, "p1")
    c = _ensure_vec3(p2, "p2")
    cross = vec_cross(vec_sub(b, a), vec_sub(c, a))
    double_area = vec_length(cross)
    if not math.isfinite(double_area):
        raise SmoothNormalError("triangle cross product length is not finite")
    if double_area <= AREA_EPSILON:
        return (None, 0.0)
    area = 0.5 * double_area
    face_normal = (
        cross[0] / double_area,
        cross[1] / double_area,
        cross[2] / double_area,
    )
    return (face_normal, area)


def compute_welded_group_normals(
    positions: Sequence[Sequence[float]],
    triangles: Sequence[Sequence[int]],
    quant: float = QUANT,
) -> Dict[WeldKey, Optional[Vec3]]:
    """Compute area-weighted smooth normals per welded position group.

    Determinism follows docs/asset_spec.md section 6.3: positions are welded
    with quant=1e-4 and round-half-away-from-zero (matching Rust f64::round);
    triangles are accumulated in the given index order (Blender polygon order,
    ascending) and each triangle's three vertices are visited in order.
    Degenerate triangles contribute zero area.  A weld group whose accumulated
    vector is degenerate maps to None so the caller can apply the original
    NORMAL fallback per vertex/corner.
    """
    keys = compute_weld_keys(positions, quant)
    accum: Dict[WeldKey, List[float]] = {}
    for key in keys:
        if key not in accum:
            accum[key] = [0.0, 0.0, 0.0]

    vertex_count = len(keys)
    for triangle_index, triangle in enumerate(triangles):
        if len(triangle) != 3:
            raise SmoothNormalError(
                f"triangle {triangle_index} must have exactly 3 indices, "
                f"got {len(triangle)}"
            )
        indices = (int(triangle[0]), int(triangle[1]), int(triangle[2]))
        for vertex_index in indices:
            if vertex_index < 0 or vertex_index >= vertex_count:
                raise SmoothNormalError(
                    f"triangle {triangle_index} references vertex index "
                    f"{vertex_index}, but the mesh has {vertex_count} vertices"
                )

        face_normal, area = triangle_normal_and_area(
            positions[indices[0]], positions[indices[1]], positions[indices[2]]
        )
        if face_normal is None:
            continue

        weighted = (
            face_normal[0] * area,
            face_normal[1] * area,
            face_normal[2] * area,
        )
        for vertex_index in indices:
            bucket = accum[keys[vertex_index]]
            bucket[0] += weighted[0]
            bucket[1] += weighted[1]
            bucket[2] += weighted[2]

    group_normals: Dict[WeldKey, Optional[Vec3]] = {}
    for key, bucket in accum.items():
        group_normals[key] = vec_normalize((bucket[0], bucket[1], bucket[2]))
    return group_normals


def resolve_welded_smooth_normals(
    positions: Sequence[Sequence[float]],
    triangles: Sequence[Sequence[int]],
    fallback_normals: Sequence[Sequence[float]],
    quant: float = QUANT,
) -> List[Vec3]:
    """Return one object-space smooth normal per vertex index.

    Used by pure tests and callers that have a single NORMAL per mesh vertex.
    The Blender adapter uses :func:`compute_welded_group_normals` directly so a
    degenerate group can fall back to the original per-corner NORMAL.
    """
    if len(fallback_normals) != len(positions):
        raise SmoothNormalError(
            "fallback_normals length must match positions length "
            f"({len(fallback_normals)} != {len(positions)})"
        )

    keys = compute_weld_keys(positions, quant)
    group_normals = compute_welded_group_normals(positions, triangles, quant)
    result: List[Vec3] = []
    for vertex_index, key in enumerate(keys):
        smooth = group_normals[key]
        if smooth is None:
            smooth = vec_normalize(fallback_normals[vertex_index])
            if smooth is None:
                raise SmoothNormalError(
                    f"vertex {vertex_index} has a degenerate weld group and "
                    "its original NORMAL is zero-length or invalid"
                )
        result.append(smooth)
    return result


def gram_schmidt_tbn(
    normal: Sequence[float],
    tangent: Sequence[float],
    tangent_w: float,
) -> Tuple[Vec3, Vec3, Vec3]:
    """Build the frozen tangent-space basis ``(T, B, N)``.

    N = normalize(NORMAL)
    T = normalize(TANGENT.xyz - N * dot(N, TANGENT.xyz))
    B = cross(N, T) * sign(TANGENT.w)
    """
    n_raw = _ensure_vec3(normal, "NORMAL")
    t_raw = _ensure_vec3(tangent, "TANGENT.xyz")
    if not math.isfinite(float(tangent_w)):
        raise SmoothNormalError(f"TANGENT.w is not finite: {tangent_w!r}")

    n = vec_normalize(n_raw)
    if n is None:
        raise SmoothNormalError("NORMAL is zero-length")

    orthogonal = vec_sub(t_raw, vec_scale(n, vec_dot(n, t_raw)))
    t = vec_normalize(orthogonal)
    if t is None:
        raise SmoothNormalError(
            "TANGENT.xyz is zero-length or parallel to NORMAL after "
            "Gram-Schmidt orthogonalization"
        )

    w_sign = 1.0 if float(tangent_w) >= 0.0 else -1.0
    b = vec_scale(vec_cross(n, t), w_sign)
    return (t, b, n)


def project_smooth_normal_to_tangent_space(
    smooth_object: Sequence[float],
    tbn: Tuple[Vec3, Vec3, Vec3],
) -> Vec3:
    """Project an object-space smooth normal into the orthonormal TBN basis."""
    smooth = vec_normalize(smooth_object)
    if smooth is None:
        raise SmoothNormalError("object-space smooth normal is zero-length")
    tangent, bitangent, normal = tbn
    tangent_space = (
        vec_dot(smooth, tangent),
        vec_dot(smooth, bitangent),
        vec_dot(smooth, normal),
    )
    normalized = vec_normalize(tangent_space)
    if normalized is None:
        raise SmoothNormalError("tangent-space projected normal is zero-length")
    return normalized


def encode_tangent_space_smooth_normal(
    smooth_object: Sequence[float],
    normal: Sequence[float],
    tangent: Sequence[float],
    tangent_w: float,
) -> Vec2:
    """Project object-space smooth normal to tangent space and oct-encode it."""
    tbn = gram_schmidt_tbn(normal, tangent, tangent_w)
    tangent_space = project_smooth_normal_to_tangent_space(smooth_object, tbn)
    return oct_encode(tangent_space)


def pack_smooth_normal_vec4(xy: Sequence[float]) -> Vec4:
    """Pack encoded ``(x, y)`` into the frozen ``(x, y, z=0, w=1)`` layout."""
    x, y = _ensure_vec2(xy, "encoded smooth normal")
    if not (-SMOOTH_NORMAL_TOLERANCE <= x <= 1.0 + SMOOTH_NORMAL_TOLERANCE):
        raise SmoothNormalError(f"encoded smooth normal x is outside [0,1]: {x!r}")
    if not (-SMOOTH_NORMAL_TOLERANCE <= y <= 1.0 + SMOOTH_NORMAL_TOLERANCE):
        raise SmoothNormalError(f"encoded smooth normal y is outside [0,1]: {y!r}")
    return (x, y, 0.0, SMOOTH_NORMAL_VALID_W)


def validate_smooth_normal_vec4(
    values: Sequence[float], tolerance: float = SMOOTH_NORMAL_TOLERANCE
) -> None:
    """Validate the stored layout against docs/asset_spec.md section 6.1."""
    if len(values) != SMOOTH_NORMAL_COMPONENT_COUNT:
        raise SmoothNormalError(
            "_SMOOTH_NORMAL must have 4 components, got "
            f"{len(values)}"
        )
    if not _all_finite(values):
        raise SmoothNormalError("_SMOOTH_NORMAL contains a non-finite component")
    x, y, z, w = (float(values[0]), float(values[1]), float(values[2]), float(values[3]))
    if not (-tolerance <= x <= 1.0 + tolerance):
        raise SmoothNormalError(f"_SMOOTH_NORMAL.x is outside [0,1]: {x!r}")
    if not (-tolerance <= y <= 1.0 + tolerance):
        raise SmoothNormalError(f"_SMOOTH_NORMAL.y is outside [0,1]: {y!r}")
    if abs(z) > tolerance:
        raise SmoothNormalError(f"_SMOOTH_NORMAL.z must be 0.0, got {z!r}")
    if not (abs(w) <= tolerance or abs(abs(w) - 1.0) <= tolerance):
        raise SmoothNormalError(f"_SMOOTH_NORMAL.w must be 0.0 or 1.0, got {w!r}")


def find_ngon_face_indices(polygon_loop_counts: Sequence[int]) -> List[int]:
    """Return indices of faces with more than 4 edges (N-gons)."""
    return [
        face_index
        for face_index, loop_count in enumerate(polygon_loop_counts)
        if int(loop_count) > 4
    ]


def assert_no_ngons(
    polygon_loop_counts: Sequence[int], context: str = ""
) -> None:
    """Reject any N-gon (face with > 4 edges) before triangulation."""
    counts = [int(count) for count in polygon_loop_counts]
    bad_indices = find_ngon_face_indices(counts)
    if not bad_indices:
        return

    details = ", ".join(
        f"face {index} has {counts[index]} edges" for index in bad_indices[:8]
    )
    if len(bad_indices) > 8:
        details += f", ... ({len(bad_indices)} N-gon faces total)"
    prefix = f"{context}: " if context else ""
    raise NgonsRejected(
        f"{prefix}N-gon (face with more than 4 edges) rejected; "
        f"triangulation refused ({details})",
        bad_indices,
    )


# ---------------------------------------------------------------------------
# Blender 5.2 adapter and glTF export flow
# ---------------------------------------------------------------------------


def _require_bpy() -> None:
    if bpy is None:
        raise RuntimeError(
            "bpy is unavailable; run this script inside Blender 5.2 "
            "(blender --background --python tools/blender/bake_smooth_normals.py -- ...)"
        )


def check_object_no_ngons(obj) -> None:
    """Validate one mesh object and raise NgonsRejected on any N-gon."""
    _require_bpy()
    if obj.type != "MESH" or obj.data is None:
        raise SmoothNormalBakeError(f"object '{obj.name}' is not a mesh object")
    mesh = obj.data
    loop_counts = [len(polygon.vertices) for polygon in mesh.polygons]
    assert_no_ngons(loop_counts, context=f"object '{obj.name}'")


def triangulate_object_deterministically(obj) -> None:
    """Triangulate quads/triangles with fixed parameters, preserving normals.

    N-gons must have been rejected first via check_object_no_ngons/assert_no_ngons.
    Quads are split on the first and third vertices (quad_method='FIXED') with
    ngon_method='EAR_CLIP', both fixed for deterministic topology.
    """
    _require_bpy()
    if obj.type != "MESH" or obj.data is None:
        raise SmoothNormalBakeError(f"object '{obj.name}' is not a mesh object")

    view_layer = bpy.context.view_layer
    if view_layer is None:
        raise SmoothNormalBakeError("Blender view layer is unavailable")

    for other in view_layer.objects:
        try:
            if other.select_get():
                other.select_set(False)
        except RuntimeError:
            # Hidden or unselectable objects do not need deselection.
            pass
    view_layer.objects.active = obj
    try:
        obj.select_set(True)
    except RuntimeError as exc:
        raise SmoothNormalBakeError(
            f"cannot select object '{obj.name}' for triangulation: {exc}"
        ) from exc

    if bpy.context.mode != "OBJECT":
        bpy.ops.object.mode_set(mode="OBJECT")

    try:
        bpy.ops.object.mode_set(mode="EDIT")
        bpy.ops.mesh.select_all(action="SELECT")
        bpy.ops.mesh.quads_convert_to_tris(
            quad_method="FIXED",
            ngon_method="EAR_CLIP",
        )
    finally:
        if bpy.context.mode != "OBJECT":
            bpy.ops.object.mode_set(mode="OBJECT")

    mesh = obj.data
    mesh.update()
    remaining = [
        (polygon.index, len(polygon.vertices))
        for polygon in mesh.polygons
        if len(polygon.vertices) != 3
    ]
    if remaining:
        raise SmoothNormalBakeError(
            f"object '{obj.name}': deterministic triangulation left non-triangle "
            f"faces: {remaining[:8]}"
        )


def _remove_attribute_if_present(mesh, name: str) -> None:
    existing = mesh.attributes.get(name)
    if existing is not None:
        mesh.attributes.remove(existing)


def _write_smooth_normal_attribute(mesh, flat_values: Sequence[float]) -> None:
    expected_count = len(mesh.loops) * SMOOTH_NORMAL_COMPONENT_COUNT
    if len(flat_values) != expected_count:
        raise SmoothNormalBakeError(
            f"internal error: _SMOOTH_NORMAL has {len(flat_values)} floats, "
            f"expected {expected_count}"
        )
    _remove_attribute_if_present(mesh, SMOOTH_NORMAL_ATTRIBUTE_NAME)
    attribute = mesh.attributes.new(
        name=SMOOTH_NORMAL_ATTRIBUTE_NAME,
        type=BLENDER_SMOOTH_NORMAL_ATTRIBUTE_TYPE,
        domain=BLENDER_SMOOTH_NORMAL_ATTRIBUTE_DOMAIN,
    )
    try:
        attribute.data.foreach_set("vector", list(flat_values))
    except Exception:
        _remove_attribute_if_present(mesh, SMOOTH_NORMAL_ATTRIBUTE_NAME)
        raise
    mesh.update()


def _write_texcoord1_layer(mesh, flat_uv1: Sequence[float]) -> None:
    expected_count = len(mesh.loops) * 2
    if len(flat_uv1) != expected_count:
        raise SmoothNormalBakeError(
            f"internal error: TexCoord1 has {len(flat_uv1)} floats, "
            f"expected {expected_count}"
        )

    previous_active_name = None
    previous_render_name = None
    if len(mesh.uv_layers) > 0:
        active_index = int(mesh.uv_layers.active_index)
        render_index = int(mesh.uv_layers.active_render_index)
        if 0 <= active_index < len(mesh.uv_layers):
            previous_active_name = mesh.uv_layers[active_index].name
        if 0 <= render_index < len(mesh.uv_layers):
            previous_render_name = mesh.uv_layers[render_index].name

    existing_layer = None
    for layer in mesh.uv_layers:
        if layer.name == TEXCOORD1_LAYER_NAME:
            existing_layer = layer
            break
    if existing_layer is not None:
        mesh.uv_layers.remove(existing_layer)

    layer = mesh.uv_layers.new(name=TEXCOORD1_LAYER_NAME, do_init=False)
    if layer is None:
        raise SmoothNormalBakeError("failed to create TexCoord1 UV layer")
    layer.uv.foreach_set("vector", list(flat_uv1))

    # Creating a UV layer can change the active/render UV selection.  Restore
    # it so TEXCOORD_0 remains the basis used for tangent computation/export.
    if previous_active_name is not None:
        for index, candidate in enumerate(mesh.uv_layers):
            if candidate.name == previous_active_name:
                try:
                    mesh.uv_layers.active_index = index
                except Exception:
                    pass
                break
    if previous_render_name is not None:
        for index, candidate in enumerate(mesh.uv_layers):
            if candidate.name == previous_render_name:
                try:
                    mesh.uv_layers.active_render_index = index
                except Exception:
                    pass
                break
    mesh.update()


def _read_loop_normals_flat(mesh) -> List[float]:
    loop_count = len(mesh.loops)
    values = [0.0] * (loop_count * 3)
    try:
        mesh.corner_normals.foreach_get("vector", values)
    except AttributeError:
        mesh.loops.foreach_get("normal", values)
    return values


def bake_object(obj, write_uv1: bool = False) -> int:
    """Bake ``_SMOOTH_NORMAL`` for one Blender mesh object.

    Pipeline aligned with docs/asset_spec.md section 6:
      1. reject N-gons (faces with > 4 edges) before any modification;
      2. triangulate deterministically;
      3. average face normals weighted by area per quantized position weld;
      4. project per-corner tangent space using the original NORMAL/TANGENT;
      5. write oct-encoded ``_SMOOTH_NORMAL`` (x, y, z=0, w=1);
      6. optionally write the compatibility ``TexCoord1`` UV map.

    Returns the number of triangles (post-triangulation polygons) in the mesh.
    """
    _require_bpy()
    if obj is None or obj.type != "MESH" or obj.data is None:
        raise SmoothNormalBakeError("bake_object requires a Blender mesh object")

    check_object_no_ngons(obj)
    triangulate_object_deterministically(obj)

    mesh = obj.data
    mesh.update()
    polygon_count = len(mesh.polygons)
    if polygon_count == 0:
        raise SmoothNormalBakeError(
            f"object '{obj.name}': mesh has no polygons to bake"
        )
    non_triangles = [
        (polygon.index, len(polygon.vertices))
        for polygon in mesh.polygons
        if len(polygon.vertices) != 3
    ]
    if non_triangles:
        raise SmoothNormalBakeError(
            f"object '{obj.name}': expected only triangles after triangulation, "
            f"got {non_triangles[:8]}"
        )

    positions: List[Vec3] = [
        (float(vertex.co.x), float(vertex.co.y), float(vertex.co.z))
        for vertex in mesh.vertices
    ]
    triangles: List[Tuple[int, int, int]] = [
        (
            int(polygon.vertices[0]),
            int(polygon.vertices[1]),
            int(polygon.vertices[2]),
        )
        for polygon in mesh.polygons
    ]

    weld_keys = compute_weld_keys(positions, QUANT)
    group_normals = compute_welded_group_normals(positions, triangles, QUANT)

    if len(mesh.uv_layers) == 0:
        raise SmoothNormalBakeError(
            f"object '{obj.name}': TEXCOORD_0 (a UV layer) is required to "
            "derive the TANGENT basis for _SMOOTH_NORMAL"
        )
    uv0_name = mesh.uv_layers[0].name
    try:
        mesh.calc_tangents(uvmap=uv0_name)
    except Exception as exc:
        raise SmoothNormalBakeError(
            f"object '{obj.name}': Blender could not calculate tangents from "
            f"UV layer '{uv0_name}': {exc}"
        ) from exc

    loop_count = len(mesh.loops)
    vertex_indices = [0] * loop_count
    mesh.loops.foreach_get("vertex_index", vertex_indices)

    loop_normals = _read_loop_normals_flat(mesh)
    loop_tangents = [0.0] * (loop_count * 3)
    mesh.loops.foreach_get("tangent", loop_tangents)
    loop_tangent_signs = [0.0] * loop_count
    mesh.loops.foreach_get("bitangent_sign", loop_tangent_signs)

    smooth_normal_values: List[float] = []
    texcoord1_values: List[float] = []

    for loop_index in range(loop_count):
        vertex_index = int(vertex_indices[loop_index])
        normal_offset = loop_index * 3
        loop_normal = (
            loop_normals[normal_offset],
            loop_normals[normal_offset + 1],
            loop_normals[normal_offset + 2],
        )
        loop_tangent = (
            loop_tangents[normal_offset],
            loop_tangents[normal_offset + 1],
            loop_tangents[normal_offset + 2],
        )
        tangent_w = float(loop_tangent_signs[loop_index])

        key = weld_keys[vertex_index]
        smooth_object = group_normals[key]
        if smooth_object is None:
            # Degenerate/isolated group fallback: use the original NORMAL of
            # this corner, normalized, exactly as the runtime fallback does.
            smooth_object = vec_normalize(loop_normal)
            if smooth_object is None:
                raise SmoothNormalBakeError(
                    f"object '{obj.name}' loop {loop_index}: degenerate weld "
                    "group and zero-length original NORMAL"
                )

        try:
            encoded = encode_tangent_space_smooth_normal(
                smooth_object,
                loop_normal,
                loop_tangent,
                tangent_w,
            )
        except SmoothNormalError as exc:
            raise SmoothNormalBakeError(
                f"object '{obj.name}' loop {loop_index}: {exc}"
            ) from exc

        vec4 = pack_smooth_normal_vec4(encoded)
        smooth_normal_values.extend(vec4)
        # Blender's glTF exporter flips V (v -> 1 - v).  Pre-flip here so the
        # exported TEXCOORD_1 equals the stored (x, y) compatibility pair.
        texcoord1_values.extend((encoded[0], 1.0 - encoded[1]))

    _write_smooth_normal_attribute(mesh, smooth_normal_values)
    if write_uv1:
        _write_texcoord1_layer(mesh, texcoord1_values)
    return polygon_count


def export_gltf(filepath: str) -> None:
    """Export the current scene to .gltf or .glb with custom attributes enabled."""
    _require_bpy()
    extension = os.path.splitext(filepath)[1].lower()
    if extension == ".glb":
        export_format = "GLB"
    elif extension == ".gltf":
        export_format = "GLTF_SEPARATE"
    else:
        raise SmoothNormalBakeError(
            f"unsupported output extension '{extension}'; use .gltf or .glb"
        )

    absolute_path = os.path.abspath(filepath)
    parent = os.path.dirname(absolute_path)
    if parent:
        os.makedirs(parent, exist_ok=True)

    # Blender's glTF exporter computes TANGENT with calc_tangents() using the
    # active UV map.  Point the active/render UV map at uv_layers[0]
    # (TEXCOORD_0) for the duration of export, matching the explicit uvmap used
    # during baking, and restore the original selection afterwards.
    uv_states: List[Tuple[object, Optional[str], Optional[str]]] = []
    for obj in bpy.context.scene.objects:
        if obj.type != "MESH" or obj.data is None:
            continue
        mesh = obj.data
        if len(mesh.uv_layers) == 0:
            continue
        active_name: Optional[str] = None
        render_name: Optional[str] = None
        active_index = int(mesh.uv_layers.active_index)
        render_index = int(mesh.uv_layers.active_render_index)
        if 0 <= active_index < len(mesh.uv_layers):
            active_name = mesh.uv_layers[active_index].name
        if 0 <= render_index < len(mesh.uv_layers):
            render_name = mesh.uv_layers[render_index].name
        uv_states.append((mesh, active_name, render_name))
        try:
            mesh.uv_layers.active_index = 0
            mesh.uv_layers.active_render_index = 0
        except Exception:
            pass

    try:
        result = bpy.ops.export_scene.gltf(
            filepath=absolute_path,
            check_existing=False,
            export_format=export_format,
            export_texcoords=True,
            export_normals=True,
            export_tangents=True,
            export_attributes=True,
            export_yup=True,
            export_apply=False,
            use_selection=False,
        )
    finally:
        for mesh, active_name, render_name in uv_states:
            if active_name is not None:
                for index, layer in enumerate(mesh.uv_layers):
                    if layer.name == active_name:
                        mesh.uv_layers.active_index = index
                        break
            if render_name is not None:
                for index, layer in enumerate(mesh.uv_layers):
                    if layer.name == render_name:
                        mesh.uv_layers.active_render_index = index
                        break
    if "FINISHED" not in result:
        raise SmoothNormalBakeError(
            f"glTF export did not finish (result={result!r}, path={absolute_path})"
        )


def _load_input(path: str) -> None:
    _require_bpy()
    absolute_path = os.path.abspath(path)
    if not os.path.isfile(absolute_path):
        raise SmoothNormalBakeError(f"input file does not exist: {absolute_path}")
    extension = os.path.splitext(absolute_path)[1].lower()
    if extension == ".blend":
        result = bpy.ops.wm.open_mainfile(filepath=absolute_path)
        if "FINISHED" not in result:
            raise SmoothNormalBakeError(
                f"failed to open .blend file: {absolute_path}"
            )
    elif extension in (".gltf", ".glb"):
        bpy.ops.wm.read_factory_settings(use_empty=True)
        result = bpy.ops.import_scene.gltf(filepath=absolute_path)
        if "FINISHED" not in result:
            raise SmoothNormalBakeError(
                f"failed to import glTF file: {absolute_path}"
            )
    else:
        raise SmoothNormalBakeError(
            f"unsupported input extension '{extension}'; "
            "use .blend, .gltf or .glb"
        )


def _collect_mesh_objects() -> List[object]:
    _require_bpy()
    if bpy.context.scene is None:
        raise SmoothNormalBakeError("no active Blender scene")
    return [
        obj
        for obj in bpy.context.scene.objects
        if obj.type == "MESH" and obj.data is not None
    ]


def _extract_cli_args(argv: Sequence[str]) -> List[str]:
    args = list(argv)
    if "--" in args:
        return args[args.index("--") + 1 :]
    if bpy is not None:
        # Invoked inside Blender without the standard `--` separator: the
        # remaining sys.argv entries belong to Blender, not this script.
        return []
    return args[1:]


def parse_args(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="bake_smooth_normals.py",
        description=(
            "Triangulate meshes deterministically and bake tangent-space "
            "smooth normals into the glTF custom attribute _SMOOTH_NORMAL."
        ),
    )
    parser.add_argument(
        "--input",
        default=None,
        help=(
            "Optional .blend, .gltf or .glb input file. When omitted, the "
            "current Blender scene is processed."
        ),
    )
    parser.add_argument(
        "--output",
        default=None,
        help=(
            "Optional .gltf or .glb output path. When omitted, attributes are "
            "baked in the loaded/current scene without exporting."
        ),
    )
    parser.add_argument(
        "--write-uv1",
        action="store_true",
        dest="write_uv1",
        help=(
            "Also write encoded (x, y) into the TexCoord1 compatibility UV "
            "layer. Runtime reads _SMOOTH_NORMAL only."
        ),
    )
    return parser.parse_args(list(argv))


def main(argv: Optional[Sequence[str]] = None) -> int:
    cli_args = _extract_cli_args(sys.argv) if argv is None else list(argv)
    args = parse_args(cli_args)
    if bpy is None:
        print(
            "ERROR: bpy is unavailable; run inside Blender 5.2 "
            "(blender --background --factory-startup --python ... -- ...)",
            file=sys.stderr,
        )
        return 2

    try:
        if args.input is not None:
            _load_input(args.input)
        meshes = _collect_mesh_objects()
        if not meshes:
            raise SmoothNormalBakeError("no mesh objects found in the scene")

        # Validate N-gons before mutating any mesh so one invalid object aborts
        # the whole bake with a non-zero exit code.
        for obj in meshes:
            check_object_no_ngons(obj)
        for obj in meshes:
            triangle_count = bake_object(obj, write_uv1=bool(args.write_uv1))
            print(
                f"Baked {SMOOTH_NORMAL_ATTRIBUTE_NAME} for '{obj.name}' "
                f"({triangle_count} triangles)"
            )
        if args.output is not None:
            export_gltf(args.output)
            print(f"Exported glTF to {os.path.abspath(args.output)}")
    except Exception as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    _exit_code = main()
    if _exit_code != 0:
        # Blender's embedded Python does not reliably propagate SystemExit as
        # the process exit code without --python-exit-code, so make the
        # required non-zero failure exit explicit after flushing output.
        try:
            sys.stdout.flush()
            sys.stderr.flush()
        except Exception:
            pass
        os._exit(_exit_code)
