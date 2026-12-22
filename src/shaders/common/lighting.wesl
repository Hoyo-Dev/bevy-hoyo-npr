// Lighting and specular helpers shared by both presets (MAT-03).
//
// CPU reference mirror: `src/material/shading_ref.rs`.

import super::math::{GGX_MIN_ROUGHNESS, fresnel_schlick, ggx_ndf, ggx_visibility, safe_normalize, saturate};

// Genshin hard-edged Blinn-Phong specular.
// `threshold` is `LightMap.B` (ILM B channel); returns 0 or 1.
fn genshin_hard_specular(n_dot_h: f32, shininess: f32, threshold: f32) -> f32 {
    let base = max(n_dot_h, 0.0);
    return step(1.0 - threshold, pow(base, shininess));
}

// ZZZ stylized GGX highlight term.
// `f0` is the metallic-aware fresnel base color, `spec_mask` comes from
// `Mix1.B`. Roughness is clamped to >= 0.04 inside the GGX helpers.
fn zzz_stylized_ggx(
    n_dot_l: f32,
    n_dot_v: f32,
    n_dot_h: f32,
    roughness: f32,
    f0: vec3<f32>,
    spec_mask: f32,
) -> vec3<f32> {
    let nl = max(n_dot_l, 0.0);
    let nv = max(n_dot_v, 0.0);
    let nh = max(n_dot_h, 0.0);
    let r = max(roughness, GGX_MIN_ROUGHNESS);
    let distribution = ggx_ndf(nh, r);
    let visibility = ggx_visibility(nl, nv, r);
    let fresnel = fresnel_schlick(nv, f0);
    let scale = distribution * visibility * nl * saturate(spec_mask);
    return fresnel * scale;
}

// Screen-space depth edge light modulation (OUT-02).
// `edge` is the 0..1 depth discontinuity weight, `n_dot_l` / `n_dot_v` are the
// world-space light and view dot products. Mirrors `edge_light_falloff` in
// `src/outline/edge_light.rs`.
fn depth_edge_light_falloff(edge: f32, n_dot_l: f32, n_dot_v: f32) -> f32 {
    let lit_mask = 0.35 + 0.65 * saturate(n_dot_l * 0.5 + 0.5);
    let fresnel = pow(1.0 - saturate(n_dot_v), 3.0);
    return saturate(edge) * lit_mask * (0.25 + 0.75 * fresnel);
}

// Analytic hair highlight (anisotropic Kajiya-Kay style) shared by Genshin
// HairSpec and ZZZ hair shading. `shift` offsets the tangent along the normal
// (e.g. `HairSpec.G - 0.5`), `main_mask` / `secondary_mask` gate the primary
// and secondary lobes. Returns a scalar highlight multiplier.
fn analytic_hair_highlight(
    tangent: vec3<f32>,
    normal: vec3<f32>,
    half_dir: vec3<f32>,
    exponent: f32,
    shift: f32,
    main_mask: f32,
    secondary_mask: f32,
) -> f32 {
    let h = safe_normalize(half_dir);
    let shifted_tangent = safe_normalize(tangent + normal * shift);
    let t_dot_h = dot(shifted_tangent, h);
    let sin_th = sqrt(max(1.0 - t_dot_h * t_dot_h, 0.0));
    let exp = max(exponent, 1.0);
    let primary = pow(sin_th, exp) * saturate(main_mask);
    let secondary = pow(sin_th, max(exp * 0.5, 1.0)) * saturate(secondary_mask) * 0.5;
    return primary + secondary;
}
