// Ramp lookup helpers shared by both presets (MAT-03).
//
// CPU reference mirror: `src/material/shading_ref.rs`.
//
// Genshin 10-row day/night Ramp (docs/asset_spec.md §3.2):
//   row = zone + (is_night ? 5 : 0), row center v = (row + 0.5) / 10.
// ZZZ 5x5 curve atlas (docs/asset_spec.md §3.8):
//   row = shading_id * 5 + level, row center v = (row + 0.5) / 25.
// Both clamps avoid the rightmost texel column (`0.997`).

// Genshin Ramp U coordinate. `shadow_range` must be > 0.003 (validated by
// MAT-07 config diagnostics).
fn genshin_ramp_u(half_lambert: f32, shadow_range: f32) -> f32 {
    return clamp(half_lambert * (1.0 / shadow_range - 0.003), 0.0, 0.997);
}

// Genshin material zone from `LightMap.a`: floor(A * 5) clamped to 0..=4.
fn genshin_zone(lightmap_a: f32) -> f32 {
    return clamp(floor(lightmap_a * 5.0), 0.0, 4.0);
}

// Genshin Ramp row center V. `zone` is 0..=4; `is_night` selects rows 5..=9.
fn genshin_ramp_row_v(zone: f32, is_night: bool) -> f32 {
    return ((zone + select(0.0, 5.0, is_night)) + 0.5) / 10.0;
}

// Blend the separately sampled day row and night row by `AnimeDayNight.weight`
// (clamped to [0, 1]). Colors are sampled independently to avoid row bleeding.
fn blend_day_night(c_day: vec3<f32>, c_night: vec3<f32>, weight: f32) -> vec3<f32> {
    return mix(c_day, c_night, clamp(weight, 0.0, 1.0));
}

// ZZZ shading curve ID from `Mix1.R`: floor(R * 5) clamped to 0..=4.
fn zzz_shading_id(mix1_r: f32) -> f32 {
    return clamp(floor(mix1_r * 5.0), 0.0, 4.0);
}

// ZZZ 5x5 atlas row center V: ((shading_id * 5 + level) + 0.5) / 25.
// `shading_id` and `level` are in 0..=4.
fn zzz_ramp_row_v(shading_id: f32, level: f32) -> f32 {
    return ((shading_id * 5.0 + level) + 0.5) / 25.0;
}

// ZZZ Ramp U clamp avoiding the rightmost texel column.
fn zzz_ramp_u(value: f32) -> f32 {
    return clamp(value, 0.0, 0.997);
}
