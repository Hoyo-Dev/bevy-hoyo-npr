// Face SDF helpers shared by both presets (MAT-03, docs/asset_spec.md §3.5).
//
// CPU reference mirror: `src/material/shading_ref.rs`.
//
// XZ-plane vectors are stored as vec2(x, z). `rotate_xz` only adjusts the
// projected light direction; it never changes the sampled SDF threshold.

// Rotate an XZ-plane direction by `angle_rad` (standard 2D rotation, x/z).
fn rotate_xz(dir_xz: vec2<f32>, angle_rad: f32) -> vec2<f32> {
    let c = cos(angle_rad);
    let s = sin(angle_rad);
    return vec2<f32>(dir_xz.x * c - dir_xz.y * s, dir_xz.x * s + dir_xz.y * c);
}

// Horizontal projection of a world-space axis/direction onto XZ (`vec2(x, z)`),
// normalized with a deterministic fallback for degenerate input.
fn face_sdf_project_xz(dir: vec3<f32>, fallback: vec2<f32>) -> vec2<f32> {
    let xz = vec2<f32>(dir.x, dir.z);
    let len = length(xz);
    if len <= 1e-6 {
        return fallback;
    }
    return xz / len;
}

// Main light direction projected onto XZ and normalized, then rotated by
// `AnimeFaceUniform.light_xz_rotation`. The Y component is ignored.
fn face_sdf_light_xz(light_dir: vec3<f32>, light_xz_rotation: f32) -> vec2<f32> {
    let projected = face_sdf_project_xz(light_dir, vec2<f32>(0.0, 1.0));
    return rotate_xz(projected, light_xz_rotation);
}

// Face SDF sample UV with horizontal flip when the light comes from the right:
// `u = if dot(R, L) > 0 { 1 - uv.x } else { uv.x }`, `v = uv.y`.
fn face_sdf_sample_coords(
    uv: vec2<f32>,
    face_right: vec2<f32>,
    light_dir_xz: vec2<f32>,
) -> vec2<f32> {
    var u = uv.x;
    if dot(face_right, light_dir_xz) > 0.0 {
        u = 1.0 - uv.x;
    }
    return vec2<f32>(u, uv.y);
}

// Horizontal-projected face lighting factor:
// `s = clamp((-dot(F, L) + 1) * 0.5, 0, 1)`; 0 = front-lit, 1 = back-lit.
fn face_sdf_light_factor(face_forward: vec2<f32>, light_dir_xz: vec2<f32>) -> f32 {
    return clamp((-dot(face_forward, light_dir_xz) + 1.0) * 0.5, 0.0, 1.0);
}

// Soft threshold comparison: `s > threshold` enters shadow.
// Smoothly ramps from 0 at `s <= threshold` to 1 at `s >= threshold + softness`.
fn face_sdf_shadow(s: f32, threshold: f32, softness: f32) -> f32 {
    let width = max(softness, 1e-5);
    let t = clamp((s - threshold) / width, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}
