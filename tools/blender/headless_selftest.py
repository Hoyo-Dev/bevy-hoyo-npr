# SPDX-License-Identifier: MIT OR Apache-2.0
# Copyright (c) 2026 bevy_hoyo_npr contributors
#
# This file is dual-licensed under MIT OR Apache-2.0 (see LICENSE-MIT and
# LICENSE-APACHE at the repository root).
#
# Clean-room self-test written for TOOL-02; no code or assets copied from GPL
# or community projects.
"""Blender 5.2 headless self-test for tools/blender/bake_smooth_normals.py.

Run on a machine with Blender 5.2 available:

    blender --background --factory-startup \
        --python tools/blender/headless_selftest.py

The script exits with a non-zero status (via os._exit on failure so Blender's
embedded Python cannot mask the failure code) when any check fails.
"""

from __future__ import annotations

import json
import math
import os
import shutil
import sys
import tempfile
import traceback
from typing import Callable, List, Optional, Sequence, Tuple

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
if SCRIPT_DIR not in sys.path:
    sys.path.insert(0, SCRIPT_DIR)

import bake_smooth_normals as bake  # noqa: E402

try:
    import bpy  # type: ignore[import-not-found]
except ImportError as exc:  # pragma: no cover - expected only inside Blender
    raise SystemExit(
        "headless_selftest.py must be run inside Blender 5.2: "
        "blender --background --factory-startup --python "
        "tools/blender/headless_selftest.py"
    ) from exc


# ---------------------------------------------------------------------------
# Small assertion and math helpers
# ---------------------------------------------------------------------------


def check(condition: bool, message: str) -> None:
    if not condition:
        raise AssertionError(message)


def expect_error(
    function: Callable[[], object],
    expected_type: type,
    message: str,
) -> Exception:
    try:
        function()
    except expected_type as exc:
        return exc
    except Exception as exc:  # pragma: no cover - diagnostic path
        raise AssertionError(
            f"{message}: expected {expected_type.__name__}, got "
            f"{type(exc).__name__}: {exc}"
        ) from exc
    raise AssertionError(f"{message}: expected {expected_type.__name__}, no error")


def vec_distance(a: Sequence[float], b: Sequence[float]) -> float:
    check(len(a) == len(b), f"vec_distance dimension mismatch: {a!r} vs {b!r}")
    return math.sqrt(
        sum((float(x) - float(y)) ** 2 for x, y in zip(a, b))
    )


def assert_vec_close(
    actual: Sequence[float],
    expected: Sequence[float],
    tolerance: float,
    message: str,
) -> None:
    distance = vec_distance(actual, expected)
    check(
        distance <= tolerance,
        f"{message}: actual={tuple(actual)!r}, expected={tuple(expected)!r}, "
        f"error={distance!r} > {tolerance!r}",
    )


def assert_close(actual: float, expected: float, tolerance: float, message: str) -> None:
    error = abs(float(actual) - float(expected))
    check(
        error <= tolerance,
        f"{message}: actual={actual!r}, expected={expected!r}, "
        f"error={error!r} > {tolerance!r}",
    )


def _normalize3(x: float, y: float, z: float) -> Tuple[float, float, float]:
    result = bake.vec_normalize((x, y, z))
    check(result is not None, f"cannot normalize test vector {(x, y, z)!r}")
    assert result is not None
    return result


# ---------------------------------------------------------------------------
# Pure algorithm tests (no bpy dependency)
# ---------------------------------------------------------------------------


def test_oct_encode_decode_roundtrip() -> None:
    check(bake.QUANT == 1e-4, f"QUANT must be 1e-4, got {bake.QUANT!r}")
    check(
        bake.SMOOTH_NORMAL_ATTRIBUTE_NAME == "_SMOOTH_NORMAL",
        "attribute name must be exactly _SMOOTH_NORMAL",
    )

    # Frozen sign_oct: zero (including -0.0) maps to +1.0.
    check(bake.sign_oct(0.0) == 1.0, "sign_oct(0.0) must be +1.0")
    check(bake.sign_oct(-0.0) == 1.0, "sign_oct(-0.0) must be +1.0")
    check(bake.sign_oct(-1e-9) == -1.0, "sign_oct(negative) must be -1.0")
    check(bake.sign_oct(1e-9) == 1.0, "sign_oct(positive) must be +1.0")

    # Known anchors from the frozen formula.
    assert_close(bake.oct_encode((0.0, 0.0, 1.0))[0], 0.5, 1e-12, "+Z x")
    assert_close(bake.oct_encode((0.0, 0.0, 1.0))[1], 0.5, 1e-12, "+Z y")
    assert_vec_close(bake.oct_decode((0.5, 0.5)), (0.0, 0.0, 1.0), 1e-12, "+Z decode")
    assert_vec_close(
        bake.oct_decode(bake.oct_encode((1.0, 0.0, 0.0))),
        (1.0, 0.0, 0.0),
        1e-12,
        "+X roundtrip",
    )
    assert_vec_close(
        bake.oct_decode(bake.oct_encode((0.0, 0.0, -1.0))),
        (0.0, 0.0, -1.0),
        1e-12,
        "-Z roundtrip",
    )
    assert_vec_close(
        bake.oct_decode(bake.oct_encode((-1.0, 0.0, 0.0))),
        (-1.0, 0.0, 0.0),
        1e-12,
        "-X roundtrip",
    )

    expect_error(
        lambda: bake.oct_encode((0.0, 0.0, 0.0)),
        bake.SmoothNormalError,
        "oct_encode must reject zero-length normals",
    )

    # Dense deterministic set of unit directions.
    directions: List[Tuple[float, float, float]] = [
        (1.0, 0.0, 0.0),
        (-1.0, 0.0, 0.0),
        (0.0, 1.0, 0.0),
        (0.0, -1.0, 0.0),
        (0.0, 0.0, 1.0),
        (0.0, 0.0, -1.0),
        _normalize3(1.0, 1.0, 1.0),
        _normalize3(-1.0, 1.0, -1.0),
        _normalize3(1.0, -1.0, -1.0),
    ]
    for theta_index in range(1, 8):
        theta = math.pi * theta_index / 8.0
        for phi_index in range(8):
            phi = 2.0 * math.pi * phi_index / 8.0
            directions.append(
                (
                    math.sin(theta) * math.cos(phi),
                    math.sin(theta) * math.sin(phi),
                    math.cos(theta),
                )
            )

    for direction in directions:
        encoded = bake.oct_encode(direction)
        x, y = encoded
        check(0.0 <= x <= 1.0, f"encoded x out of [0,1]: {encoded!r}")
        check(0.0 <= y <= 1.0, f"encoded y out of [0,1]: {encoded!r}")
        decoded = bake.oct_decode(encoded)
        assert_close(bake.vec_length(decoded), 1.0, 1e-6, "decoded normal must be unit")
        assert_vec_close(
            decoded,
            direction,
            1e-4,
            f"oct roundtrip error must be <= 1e-4 for {direction!r}",
        )

    vec4 = bake.pack_smooth_normal_vec4(bake.oct_encode((0.0, 1.0, 0.0)))
    check(vec4 == (0.5, 1.0, 0.0, 1.0), f"unexpected Vec4 layout: {vec4!r}")
    bake.validate_smooth_normal_vec4(vec4)
    expect_error(
        lambda: bake.validate_smooth_normal_vec4((0.5, 0.5, 0.1, 1.0)),
        bake.SmoothNormalError,
        "_SMOOTH_NORMAL validator must reject non-zero z",
    )
    expect_error(
        lambda: bake.validate_smooth_normal_vec4((1.1, 0.5, 0.0, 1.0)),
        bake.SmoothNormalError,
        "_SMOOTH_NORMAL validator must reject xy outside [0,1]",
    )
    expect_error(
        lambda: bake.validate_smooth_normal_vec4((0.5, 0.5, 0.0, 0.5)),
        bake.SmoothNormalError,
        "_SMOOTH_NORMAL validator must reject w other than 0/1",
    )


def _cube_face_definitions() -> List[
    Tuple[Tuple[float, float, float], Tuple[Tuple[float, float, float], ...]]
]:
    """Hard-edge cube: 6 faces, each with its own 4 vertices and outward normal."""
    return [
        (
            (1.0, 0.0, 0.0),
            ((1.0, -1.0, -1.0), (1.0, 1.0, -1.0), (1.0, 1.0, 1.0), (1.0, -1.0, 1.0)),
        ),
        (
            (-1.0, 0.0, 0.0),
            ((-1.0, -1.0, -1.0), (-1.0, -1.0, 1.0), (-1.0, 1.0, 1.0), (-1.0, 1.0, -1.0)),
        ),
        (
            (0.0, 1.0, 0.0),
            ((-1.0, 1.0, -1.0), (-1.0, 1.0, 1.0), (1.0, 1.0, 1.0), (1.0, 1.0, -1.0)),
        ),
        (
            (0.0, -1.0, 0.0),
            ((-1.0, -1.0, -1.0), (1.0, -1.0, -1.0), (1.0, -1.0, 1.0), (-1.0, -1.0, 1.0)),
        ),
        (
            (0.0, 0.0, 1.0),
            ((-1.0, -1.0, 1.0), (1.0, -1.0, 1.0), (1.0, 1.0, 1.0), (-1.0, 1.0, 1.0)),
        ),
        (
            (0.0, 0.0, -1.0),
            ((-1.0, -1.0, -1.0), (-1.0, 1.0, -1.0), (1.0, 1.0, -1.0), (1.0, -1.0, -1.0)),
        ),
    ]


def _cube_arrays() -> Tuple[
    List[Tuple[float, float, float]],
    List[Tuple[float, float, float]],
    List[Tuple[int, int, int, int]],
    List[Tuple[int, int, int]],
]:
    positions: List[Tuple[float, float, float]] = []
    normals: List[Tuple[float, float, float]] = []
    quads: List[Tuple[int, int, int, int]] = []
    triangles: List[Tuple[int, int, int]] = []
    base = 0
    for face_normal, corners in _cube_face_definitions():
        for corner in corners:
            positions.append(corner)
            normals.append(face_normal)
        quads.append((base, base + 1, base + 2, base + 3))
        # Matches Blender's deterministic 'FIXED' quad split: (0,1,2),(0,2,3).
        triangles.append((base, base + 1, base + 2))
        triangles.append((base, base + 2, base + 3))
        base += 4
    return positions, normals, quads, triangles


def test_weld_key_and_hard_edge_cube() -> None:
    # quant=1e-4 frozen; tie-breaking matches Rust f64::round (away from zero).
    check(
        bake.quantize_weld_key((0.02, -0.03, 0.0)) == (200, -300, 0),
        "weld key quantization for quant=1e-4 mismatch",
    )
    check(
        bake.quantize_weld_key((0.5, 0.0, 0.0), quant=1.0) == (1, 0, 0),
        "positive half tie must round away from zero",
    )
    check(
        bake.quantize_weld_key((-0.5, 0.0, 0.0), quant=1.0) == (-1, 0, 0),
        "negative half tie must round away from zero",
    )

    positions, normals, quads, triangles = _cube_arrays()
    check(len(positions) == 24, "hard-edge cube should have 24 split vertices")
    check(len(quads) == 6, "hard-edge cube should have 6 quads")
    check(len(triangles) == 12, "hard-edge cube should have 12 triangles")

    smooth_normals = bake.resolve_welded_smooth_normals(
        positions, triangles, normals, bake.QUANT
    )
    check(len(smooth_normals) == len(positions), "one smooth normal per vertex")

    keys = bake.compute_weld_keys(positions)
    check(len(set(keys)) == 8, f"cube should weld to 8 position groups, got {len(set(keys))}")

    seen: dict = {}
    for vertex_index, smooth in enumerate(smooth_normals):
        assert_close(
            bake.vec_length(smooth),
            1.0,
            1e-6,
            f"welded smooth normal at vertex {vertex_index} must be unit",
        )
        key = keys[vertex_index]
        if key in seen:
            assert_vec_close(
                smooth,
                seen[key],
                1e-6,
                "hard-edge duplicated vertices sharing a weld key must be continuous",
            )
        else:
            seen[key] = smooth
    check(len(seen) == 8, "all 8 positions must be welded deterministically")


def test_tbn_and_tangent_space_projection() -> None:
    tangent, bitangent, normal = bake.gram_schmidt_tbn(
        (0.0, 0.0, 2.0), (2.0, 0.0, 0.0), 1.0
    )
    assert_vec_close(normal, (0.0, 0.0, 1.0), 1e-12, "NORMAL normalized")
    assert_vec_close(tangent, (1.0, 0.0, 0.0), 1e-12, "TANGENT normalized")
    assert_vec_close(bitangent, (0.0, 1.0, 0.0), 1e-12, "B = cross(N,T) for w=+1")
    assert_close(bake.vec_dot(normal, tangent), 0.0, 1e-12, "N dot T == 0")
    assert_close(bake.vec_dot(normal, bitangent), 0.0, 1e-12, "N dot B == 0")
    assert_close(bake.vec_dot(tangent, bitangent), 0.0, 1e-12, "T dot B == 0")

    _, negative_bitangent, _ = bake.gram_schmidt_tbn(
        (0.0, 0.0, 1.0), (1.0, 0.0, 0.0), -1.0
    )
    assert_vec_close(
        negative_bitangent,
        (0.0, -1.0, 0.0),
        1e-12,
        "B flips with TANGENT.w = -1",
    )

    # Gram-Schmidt removes the component of TANGENT along NORMAL.
    orthogonal_tangent, _, _ = bake.gram_schmidt_tbn(
        (0.0, 0.0, 1.0), (1.0, 0.0, 0.5), 1.0
    )
    assert_vec_close(
        orthogonal_tangent,
        (1.0, 0.0, 0.0),
        1e-12,
        "Gram-Schmidt must orthogonalize T against N",
    )

    # Object-space diagonal projects to tangent space and round-trips.
    smooth_object = _normalize3(1.0, 1.0, 1.0)
    encoded = bake.encode_tangent_space_smooth_normal(
        smooth_object, (0.0, 0.0, 1.0), (1.0, 0.0, 0.0), 1.0
    )
    decoded_ts = bake.oct_decode(encoded)
    t, b, n = bake.gram_schmidt_tbn((0.0, 0.0, 1.0), (1.0, 0.0, 0.0), 1.0)
    reconstructed = bake.vec_add(
        bake.vec_add(
            bake.vec_scale(t, decoded_ts[0]),
            bake.vec_scale(b, decoded_ts[1]),
        ),
        bake.vec_scale(n, decoded_ts[2]),
    )
    normalized_reconstructed = bake.vec_normalize(reconstructed)
    check(normalized_reconstructed is not None, "reconstructed normal must be valid")
    assert normalized_reconstructed is not None
    assert_vec_close(
        normalized_reconstructed,
        smooth_object,
        1e-4,
        "tangent-space projection + oct encode/decode must round-trip",
    )

    # Exact orthogonal anchors and TANGENT.w sign handling.
    assert_vec_close(
        bake.encode_tangent_space_smooth_normal(
            (0.0, 1.0, 0.0), (0.0, 0.0, 1.0), (1.0, 0.0, 0.0), 1.0
        ),
        (0.5, 1.0),
        1e-12,
        "(T,B,N) projection of +B encodes to (0.5,1.0)",
    )
    assert_vec_close(
        bake.encode_tangent_space_smooth_normal(
            (0.0, 1.0, 0.0), (0.0, 0.0, 1.0), (1.0, 0.0, 0.0), -1.0
        ),
        (0.5, 0.0),
        1e-12,
        "TANGENT.w=-1 flips B component to -1",
    )

    expect_error(
        lambda: bake.gram_schmidt_tbn((0.0, 0.0, 1.0), (0.0, 0.0, 2.0), 1.0),
        bake.SmoothNormalError,
        "tangent parallel to normal must be rejected",
    )


def test_degenerate_triangle_fallback() -> None:
    positions = [
        (0.0, 0.0, 0.0),
        (1.0, 0.0, 0.0),
        (2.0, 0.0, 0.0),
        (5.0, 5.0, 5.0),
    ]
    triangles = [(0, 1, 2)]
    fallback = [
        (0.0, 0.0, 2.0),
        (0.0, 0.0, 1.0),
        (0.0, 0.0, 1.0),
        (0.0, 1.0, 0.0),
    ]
    smooth = bake.resolve_welded_smooth_normals(positions, triangles, fallback)
    check(len(smooth) == 4, "one fallback normal per vertex")
    for index in (0, 1, 2):
        assert_vec_close(
            smooth[index],
            (0.0, 0.0, 1.0),
            1e-12,
            f"collinear vertex {index} must fall back to normalized original NORMAL",
        )
    assert_vec_close(
        smooth[3],
        (0.0, 1.0, 0.0),
        1e-12,
        "isolated vertex must fall back to normalized original NORMAL",
    )

    # Mixed valid + degenerate triangles.
    positions2 = [
        (0.0, 0.0, 0.0),
        (1.0, 0.0, 0.0),
        (2.0, 0.0, 0.0),
        (0.0, 1.0, 0.0),
    ]
    triangles2 = [(0, 1, 2), (0, 1, 3)]
    fallback2 = [
        (0.0, 0.0, 1.0),
        (0.0, 0.0, 1.0),
        (0.0, -1.0, 0.0),
        (0.0, 0.0, 1.0),
    ]
    smooth2 = bake.resolve_welded_smooth_normals(positions2, triangles2, fallback2)
    assert_vec_close(smooth2[0], (0.0, 0.0, 1.0), 1e-12, "valid triangle vertex 0")
    assert_vec_close(smooth2[1], (0.0, 0.0, 1.0), 1e-12, "valid triangle vertex 1")
    assert_vec_close(
        smooth2[2],
        (0.0, -1.0, 0.0),
        1e-12,
        "degenerate-only vertex 2 must fall back to original NORMAL",
    )
    assert_vec_close(smooth2[3], (0.0, 0.0, 1.0), 1e-12, "valid triangle vertex 3")

    expect_error(
        lambda: bake.resolve_welded_smooth_normals(
            [(0.0, 0.0, 0.0)], [], [(0.0, 0.0, 0.0)]
        ),
        bake.SmoothNormalError,
        "zero-length original NORMAL fallback must be rejected",
    )


def test_ngon_rejection() -> None:
    check(
        bake.find_ngon_face_indices([3, 4, 5, 6]) == [2, 3],
        "find_ngon_face_indices must flag faces with >4 edges",
    )
    bake.assert_no_ngons([3, 4])
    exc = expect_error(
        lambda: bake.assert_no_ngons([3, 5, 4, 6], "unit-test-mesh"),
        bake.NgonsRejected,
        "N-gon faces (5 and 6 edges) must be rejected",
    )
    check(
        isinstance(exc, bake.NgonsRejected) and exc.face_indices == (1, 3),
        f"NgonsRejected must carry flagged face indices, got {getattr(exc, 'face_indices', None)!r}",
    )
    check(
        "N-gon" in str(exc) and "unit-test-mesh" in str(exc),
        f"NgonsRejected message must identify N-gon and context: {exc}",
    )


# ---------------------------------------------------------------------------
# Blender 5.2 runtime tests
# ---------------------------------------------------------------------------


def _link_object(name: str, mesh) -> object:
    obj = bpy.data.objects.new(name, mesh)
    bpy.context.scene.collection.objects.link(obj)
    return obj


def _create_cube_mesh(name: str):
    mesh = bpy.data.meshes.new(name)
    positions: List[Tuple[float, float, float]] = []
    faces: List[Tuple[int, int, int, int]] = []
    base = 0
    for _, corners in _cube_face_definitions():
        for corner in corners:
            positions.append(corner)
        faces.append((base, base + 1, base + 2, base + 3))
        base += 4

    mesh.from_pydata(positions, [], faces)
    mesh.update()
    for polygon in mesh.polygons:
        polygon.use_smooth = False

    uv_layer = mesh.uv_layers.new(name="UVMap", do_init=False)
    check(uv_layer is not None, "failed to create UVMap layer on test cube")
    uv_pattern = ((0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0))
    flat_uv = [0.0] * (len(mesh.loops) * 2)
    for polygon in mesh.polygons:
        loop_indices = list(polygon.loop_indices)
        check(
            len(loop_indices) == 4,
            f"test cube face should be a quad, got {len(loop_indices)} loops",
        )
        for corner_index, loop_index in enumerate(loop_indices):
            u, v = uv_pattern[corner_index]
            flat_uv[loop_index * 2] = u
            flat_uv[loop_index * 2 + 1] = v
    uv_layer.uv.foreach_set("vector", flat_uv)
    mesh.update()
    return mesh


def _create_pentagon_mesh(name: str):
    mesh = bpy.data.meshes.new(name)
    positions = [
        (0.0, 0.0, 0.0),
        (1.0, 0.0, 0.0),
        (1.2, 1.0, 0.0),
        (0.5, 1.3, 0.0),
        (-0.2, 1.0, 0.0),
    ]
    mesh.from_pydata(positions, [], [(0, 1, 2, 3, 4)])
    mesh.update()
    return mesh


def _find_uv_layer(mesh, name: str):
    for layer in mesh.uv_layers:
        if layer.name == name:
            return layer
    return None


def _read_loop_normals_flat(mesh) -> List[float]:
    loop_count = len(mesh.loops)
    values = [0.0] * (loop_count * 3)
    try:
        mesh.corner_normals.foreach_get("vector", values)
    except AttributeError:
        mesh.loops.foreach_get("normal", values)
    return values


def _read_tangents_flat(mesh) -> Tuple[List[float], List[float]]:
    loop_count = len(mesh.loops)
    tangents = [0.0] * (loop_count * 3)
    signs = [0.0] * loop_count
    mesh.loops.foreach_get("tangent", tangents)
    mesh.loops.foreach_get("bitangent_sign", signs)
    return tangents, signs


def _read_uv_flat(layer, loop_count: int) -> List[float]:
    values = [0.0] * (loop_count * 2)
    layer.uv.foreach_get("vector", values)
    return values


def _read_smooth_normal_attribute(mesh) -> Tuple[str, str, List[float]]:
    attribute = mesh.attributes.get(bake.SMOOTH_NORMAL_ATTRIBUTE_NAME)
    check(attribute is not None, "_SMOOTH_NORMAL attribute must exist")
    data_type = attribute.data_type
    domain = attribute.domain
    values = [0.0] * (len(attribute.data) * 4)
    if data_type == "FLOAT4":
        attribute.data.foreach_get("vector", values)
    elif data_type == "FLOAT_COLOR":
        attribute.data.foreach_get("color", values)
    else:
        raise AssertionError(
            f"_SMOOTH_NORMAL has unexpected Blender attribute type {data_type!r}"
        )
    return data_type, domain, values


def test_blender_bake_cube_and_attribute_range() -> None:
    obj = _link_object("SelfTestCube", _create_cube_mesh("SelfTestCubeMesh"))
    mesh = obj.data
    check(len(mesh.polygons) == 6, "test cube must start with 6 quads")
    check(len(mesh.loops) == 24, "test cube must start with 24 corner loops")

    triangle_count = bake.bake_object(obj, write_uv1=True)
    check(triangle_count == 12, f"triangulated cube must have 12 triangles, got {triangle_count}")
    check(len(mesh.polygons) == 12, "mesh must contain 12 polygons after triangulation")
    check(
        all(len(polygon.vertices) == 3 for polygon in mesh.polygons),
        "all polygons must be triangles after deterministic triangulation",
    )

    # Original flat NORMALs must remain flat face normals (not replaced by smooth).
    loop_normals = _read_loop_normals_flat(mesh)
    for polygon in mesh.polygons:
        p0 = tuple(mesh.vertices[polygon.vertices[0]].co)
        p1 = tuple(mesh.vertices[polygon.vertices[1]].co)
        p2 = tuple(mesh.vertices[polygon.vertices[2]].co)
        face_normal, _ = bake.triangle_normal_and_area(p0, p1, p2)
        check(face_normal is not None, "test cube triangle must be non-degenerate")
        assert face_normal is not None
        for loop_index in polygon.loop_indices:
            offset = loop_index * 3
            stored_loop_normal = (
                loop_normals[offset],
                loop_normals[offset + 1],
                loop_normals[offset + 2],
            )
            assert_vec_close(
                stored_loop_normal,
                face_normal,
                1e-4,
                f"original flat NORMAL at loop {loop_index} must not be overwritten",
            )

    # Inspect _SMOOTH_NORMAL storage type and value ranges.
    data_type, domain, values = _read_smooth_normal_attribute(mesh)
    check(
        data_type == "FLOAT4",
        f"_SMOOTH_NORMAL must use Blender FLOAT4 attributes, got {data_type!r}",
    )
    check(
        domain == "CORNER",
        f"_SMOOTH_NORMAL must be stored on CORNER domain, got {domain!r}",
    )
    check(len(values) == len(mesh.loops) * 4, "_SMOOTH_NORMAL must have one Vec4 per loop")

    for loop_index in range(len(mesh.loops)):
        offset = loop_index * 4
        x = values[offset]
        y = values[offset + 1]
        z = values[offset + 2]
        w = values[offset + 3]
        check(
            all(math.isfinite(component) for component in (x, y, z, w)),
            f"_SMOOTH_NORMAL at loop {loop_index} must be finite",
        )
        check(0.0 <= x <= 1.0, f"_SMOOTH_NORMAL.x at loop {loop_index} out of [0,1]: {x!r}")
        check(0.0 <= y <= 1.0, f"_SMOOTH_NORMAL.y at loop {loop_index} out of [0,1]: {y!r}")
        check(z == 0.0, f"_SMOOTH_NORMAL.z at loop {loop_index} must be exactly 0.0, got {z!r}")
        check(w == 1.0, f"_SMOOTH_NORMAL.w at loop {loop_index} must be exactly 1.0, got {w!r}")
        bake.validate_smooth_normal_vec4((x, y, z, w))

    # Optional TexCoord1 compatibility layer stores (x, 1-y) so the exporter's
    # standard V flip produces glTF TEXCOORD_1 == (x, y).
    uv1_layer = _find_uv_layer(mesh, bake.TEXCOORD1_LAYER_NAME)
    check(uv1_layer is not None, "write_uv1 must create a TexCoord1 UV layer")
    uv1_values = _read_uv_flat(uv1_layer, len(mesh.loops))
    for loop_index in range(len(mesh.loops)):
        x = values[loop_index * 4]
        y = values[loop_index * 4 + 1]
        stored_u = uv1_values[loop_index * 2]
        stored_v = uv1_values[loop_index * 2 + 1]
        assert_close(stored_u, x, 1e-6, f"TexCoord1 U at loop {loop_index} must match encoded x")
        assert_close(
            1.0 - stored_v,
            y,
            1e-6,
            f"TexCoord1 (1-V) at loop {loop_index} must match encoded y",
        )

    # Decode and reconstruct object-space smooth normals through each corner's
    # TBN: hard-edge split corners must agree and match the welded cube diagonal.
    uv0_layer = _find_uv_layer(mesh, "UVMap")
    check(uv0_layer is not None, "UV0 layer must be preserved")
    mesh.calc_tangents(uvmap=uv0_layer.name)
    loop_normals = _read_loop_normals_flat(mesh)
    loop_tangents, loop_signs = _read_tangents_flat(mesh)

    positions = [
        (float(vertex.co.x), float(vertex.co.y), float(vertex.co.z))
        for vertex in mesh.vertices
    ]
    triangles = [
        (int(polygon.vertices[0]), int(polygon.vertices[1]), int(polygon.vertices[2]))
        for polygon in mesh.polygons
    ]
    keys = bake.compute_weld_keys(positions)
    group_normals = bake.compute_welded_group_normals(positions, triangles)

    reconstructed_by_key: dict = {}
    for loop_index in range(len(mesh.loops)):
        vertex_index = int(mesh.loops[loop_index].vertex_index)
        offset = loop_index * 3
        loop_normal = (
            loop_normals[offset],
            loop_normals[offset + 1],
            loop_normals[offset + 2],
        )
        loop_tangent = (
            loop_tangents[offset],
            loop_tangents[offset + 1],
            loop_tangents[offset + 2],
        )
        tangent_w = float(loop_signs[loop_index])
        tbn = bake.gram_schmidt_tbn(loop_normal, loop_tangent, tangent_w)
        ts_normal = bake.oct_decode(
            (values[loop_index * 4], values[loop_index * 4 + 1])
        )
        reconstructed_raw = bake.vec_add(
            bake.vec_add(
                bake.vec_scale(tbn[0], ts_normal[0]),
                bake.vec_scale(tbn[1], ts_normal[1]),
            ),
            bake.vec_scale(tbn[2], ts_normal[2]),
        )
        reconstructed = bake.vec_normalize(reconstructed_raw)
        check(reconstructed is not None, "reconstructed smooth normal must be valid")
        assert reconstructed is not None

        key = keys[vertex_index]
        expected_group = group_normals[key]
        check(expected_group is not None, "cube weld group must not be degenerate")
        assert expected_group is not None
        assert_vec_close(
            reconstructed,
            expected_group,
            1e-4,
            f"decoded _SMOOTH_NORMAL at loop {loop_index} must reconstruct object normal",
        )
        assert_close(
            bake.vec_length(reconstructed),
            1.0,
            1e-4,
            f"reconstructed smooth normal at loop {loop_index} must be unit length",
        )
        if key in reconstructed_by_key:
            assert_vec_close(
                reconstructed,
                reconstructed_by_key[key],
                1e-4,
                "welded corners at a hard-edge position must stay continuous",
            )
        else:
            reconstructed_by_key[key] = reconstructed
    check(len(reconstructed_by_key) == 8, "cube corners must weld into 8 continuity groups")


def test_blender_ngon_rejected() -> None:
    obj = _link_object("SelfTestPentagon", _create_pentagon_mesh("SelfTestPentagonMesh"))
    mesh = obj.data
    check(len(mesh.polygons) == 1, "pentagon test mesh must have one face")
    check(len(mesh.polygons[0].vertices) == 5, "pentagon test face must have 5 edges")

    exc = expect_error(
        lambda: bake.bake_object(obj),
        bake.NgonsRejected,
        "Blender bake_object must reject N-gon (5-edge) faces",
    )
    check(
        "N-gon" in str(exc),
        f"N-gon rejection message must mention N-gon: {exc}",
    )
    check(
        len(mesh.polygons) == 1 and len(mesh.polygons[0].vertices) == 5,
        "N-gon rejection must happen before any mesh mutation/triangulation",
    )


def test_blender_original_normals_tangents_untouched() -> None:
    obj = _link_object("SelfTestUntouched", _create_cube_mesh("SelfTestUntouchedMesh"))
    mesh = obj.data

    # Triangulate once first so loop counts stay identical across bake_object.
    bake.triangulate_object_deterministically(obj)
    uv0_layer = _find_uv_layer(mesh, "UVMap")
    check(uv0_layer is not None, "UV0 must exist on test cube")
    mesh.calc_tangents(uvmap=uv0_layer.name)

    loop_count = len(mesh.loops)
    normals_before = _read_loop_normals_flat(mesh)
    tangents_before, signs_before = _read_tangents_flat(mesh)
    uv0_before = _read_uv_flat(uv0_layer, loop_count)
    polygons_before = [
        (int(polygon.vertices[0]), int(polygon.vertices[1]), int(polygon.vertices[2]))
        for polygon in mesh.polygons
    ]

    bake.bake_object(obj, write_uv1=False)
    check(len(mesh.loops) == loop_count, "bake must not change loop count on triangles")
    check(
        _find_uv_layer(mesh, bake.TEXCOORD1_LAYER_NAME) is None,
        "write_uv1=False must not create TexCoord1",
    )
    check(len(mesh.uv_layers) == 1, "bake must not add or remove UV layers by default")

    uv0_layer_after = _find_uv_layer(mesh, "UVMap")
    check(uv0_layer_after is not None, "UV0 must exist after bake")
    mesh.calc_tangents(uvmap=uv0_layer_after.name)
    normals_after = _read_loop_normals_flat(mesh)
    tangents_after, signs_after = _read_tangents_flat(mesh)
    uv0_after = _read_uv_flat(uv0_layer_after, loop_count)

    check(len(normals_before) == len(normals_after), "NORMAL array length changed")
    check(
        max(abs(a - b) for a, b in zip(normals_before, normals_after)) <= 1e-6,
        "original NORMAL values were modified by baking",
    )
    check(
        max(abs(a - b) for a, b in zip(tangents_before, tangents_after)) <= 1e-5,
        "original TANGENT values were modified by baking",
    )
    check(
        max(abs(a - b) for a, b in zip(signs_before, signs_after)) <= 1e-6,
        "original TANGENT.w (bitangent sign) values were modified by baking",
    )
    check(
        max(abs(a - b) for a, b in zip(uv0_before, uv0_after)) <= 1e-7,
        "original TEXCOORD_0 (UV0) values were modified by baking",
    )
    check(
        polygons_before == [
            (int(polygon.vertices[0]), int(polygon.vertices[1]), int(polygon.vertices[2]))
            for polygon in mesh.polygons
        ],
        "bake must not change triangle topology of an already triangulated mesh",
    )


def test_blender_gltf_export_attribute() -> None:
    obj = _link_object(
        "SelfTestExportCube", _create_cube_mesh("SelfTestExportCubeMesh")
    )
    bake.bake_object(obj, write_uv1=True)

    for other in bpy.context.view_layer.objects:
        try:
            other.select_set(False)
        except RuntimeError:
            pass
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj

    temp_dir = tempfile.mkdtemp(prefix="hoyo_npr_smooth_normal_selftest_")
    try:
        gltf_path = os.path.join(temp_dir, "selftest.gltf")
        result = bpy.ops.export_scene.gltf(
            filepath=gltf_path,
            check_existing=False,
            export_format="GLTF_SEPARATE",
            use_selection=True,
            export_texcoords=True,
            export_normals=True,
            export_tangents=True,
            export_attributes=True,
            export_yup=True,
            export_apply=False,
        )
        check("FINISHED" in result, f"glTF export did not finish: {result!r}")
        check(os.path.isfile(gltf_path), f"glTF output missing: {gltf_path}")

        with open(gltf_path, "r", encoding="utf-8") as handle:
            document = json.load(handle)

        accessors = document.get("accessors", [])
        found_smooth_normal = False
        for mesh_def in document.get("meshes", []):
            for primitive in mesh_def.get("primitives", []):
                attributes = primitive.get("attributes", {})
                if bake.SMOOTH_NORMAL_ATTRIBUTE_NAME not in attributes:
                    continue
                found_smooth_normal = True
                check(
                    "NORMAL" in attributes,
                    "exported primitive must retain original NORMAL",
                )
                check(
                    "TANGENT" in attributes,
                    "exported primitive must retain original TANGENT",
                )
                check(
                    "TEXCOORD_0" in attributes,
                    "exported primitive must retain TEXCOORD_0",
                )
                check(
                    "TEXCOORD_1" in attributes,
                    "--write-uv1 must export compatibility TEXCOORD_1",
                )
                smooth_index = attributes[bake.SMOOTH_NORMAL_ATTRIBUTE_NAME]
                position_index = attributes["POSITION"]
                accessor = accessors[smooth_index]
                position_accessor = accessors[position_index]
                check(
                    accessor.get("type") == "VEC4",
                    f"_SMOOTH_NORMAL accessor type must be VEC4, got {accessor.get('type')!r}",
                )
                check(
                    accessor.get("componentType") == 5126,
                    "_SMOOTH_NORMAL accessor componentType must be 5126 (FLOAT), "
                    f"got {accessor.get('componentType')!r}",
                )
                check(
                    accessor.get("normalized", False) is False,
                    "_SMOOTH_NORMAL accessor must not be normalized",
                )
                check(
                    accessor.get("count") == position_accessor.get("count"),
                    "_SMOOTH_NORMAL must provide one entry per glTF vertex",
                )
        check(
            found_smooth_normal,
            "exported glTF must contain a primitive with _SMOOTH_NORMAL attribute",
        )
    finally:
        shutil.rmtree(temp_dir, ignore_errors=True)


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def run_all_tests() -> str:
    tests: List[Tuple[str, Callable[[], None]]] = [
        ("pure: octahedral encode/decode roundtrip", test_oct_encode_decode_roundtrip),
        ("pure: weld keys and hard-edge cube smooth normals", test_weld_key_and_hard_edge_cube),
        ("pure: Gram-Schmidt TBN and tangent-space projection", test_tbn_and_tangent_space_projection),
        ("pure: degenerate triangle fallback", test_degenerate_triangle_fallback),
        ("pure: N-gon rejection", test_ngon_rejection),
        ("blender: bake cube, _SMOOTH_NORMAL range, TBN continuity", test_blender_bake_cube_and_attribute_range),
        ("blender: reject N-gon mesh", test_blender_ngon_rejected),
        ("blender: original NORMAL/TANGENT/UV0 untouched", test_blender_original_normals_tangents_untouched),
        ("blender: glTF export contains VEC4 FLOAT _SMOOTH_NORMAL", test_blender_gltf_export_attribute),
    ]

    bpy.ops.wm.read_factory_settings(use_empty=True)
    passed = 0
    for name, test_function in tests:
        test_function()
        print(f"PASS: {name}")
        passed += 1
    return f"OK: {passed}/{len(tests)} TOOL-02 headless self-tests passed"


if __name__ == "__main__":
    try:
        summary = run_all_tests()
    except Exception:
        traceback.print_exc()
        try:
            sys.stdout.flush()
            sys.stderr.flush()
        except Exception:
            pass
        # Ensure headless CI sees a non-zero exit even if Blender ignores
        # SystemExit without --python-exit-code.
        os._exit(1)
    print(summary)
    try:
        sys.stdout.flush()
    except Exception:
        pass
