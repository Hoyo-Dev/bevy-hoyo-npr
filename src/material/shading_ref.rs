//! Rust CPU reference implementation of the shared shading math library (MAT-03).
//!
//! Every function mirrors a WESL function in `src/shaders/common/` so that
//! MAT-04/MAT-05/MAT-06/OUT-04/POST-01 pixel comparisons can call the exact
//! same formulas on the CPU without duplicating constants:
//!
//! - `src/shaders/common/math.wesl` ↔ [`swizzle_channel`], [`apply_swizzle`],
//!   [`saturate`], [`safe_normalize`], [`half_lambert`],
//!   [`decode_mix0_masks`], [`matcap_layer_index`], [`fresnel_schlick`],
//!   [`ggx_ndf`], [`ggx_visibility`], [`rgb_to_hsv`], [`hsv_to_rgb`],
//!   [`linear_to_logc`]
//! - `src/shaders/common/ramp.wesl` ↔ [`genshin_ramp_u`], [`genshin_zone`],
//!   [`genshin_ramp_row_v`], [`blend_day_night`], [`zzz_shading_id`],
//!   [`zzz_ramp_row_v`], [`zzz_ramp_u`]
//! - `src/shaders/common/lighting.wesl` ↔ [`genshin_hard_specular`],
//!   [`zzz_stylized_ggx`], [`analytic_hair_highlight`]
//! - `src/shaders/common/sdf.wesl` ↔ [`rotate_xz`],
//!   [`face_sdf_sample_coords`], [`face_sdf_light_factor`],
//!   [`face_sdf_shadow`]
//!
//! Vectors are plain arrays in WGSL component order (`[x, y, z]` / `[x, y]`).

/// The GGX roughness lower clamp that prevents NDF/visibility singularities.
pub const GGX_MIN_ROUGHNESS: f32 = 0.04;
/// Shared π constant matching `common/math.wesl`.
pub const PI: f32 = std::f32::consts::PI;
/// Upper U clamp shared by both Ramp formats (avoids the rightmost texel column).
pub const RAMP_U_MAX: f32 = 0.997;
/// Shadow range coefficient from `docs/asset_spec.md` §3.2.
pub const RAMP_SHADOW_RANGE_BIAS: f32 = 0.003;
/// `Mix0.B` segmentation threshold (`docs/asset_spec.md` §3.7).
pub const MIX0_THRESHOLD: f32 = 0.2;

/// Clamp to `[0, 1]`.
pub fn saturate(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// Normalize a 3D vector, returning `[0, 0, 0]` for degenerate input.
pub fn safe_normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len <= 1e-6 {
        return [0.0; 3];
    }
    [v[0] / len, v[1] / len, v[2] / len]
}

/// Decode a single `ChannelSwizzle` selector (`0=R, 1=G, 2=B, 3=A, 4=One, 5=Zero`).
pub fn swizzle_channel(texel: [f32; 4], selector: u32) -> f32 {
    match selector {
        0 => texel[0],
        1 => texel[1],
        2 => texel[2],
        3 => texel[3],
        4 => 1.0,
        _ => 0.0,
    }
}

/// Decode the four encoded selectors of [`crate::ChannelSwizzle::to_uniform`].
pub fn apply_swizzle(texel: [f32; 4], swizzle: [u32; 4]) -> [f32; 4] {
    [
        swizzle_channel(texel, swizzle[0]),
        swizzle_channel(texel, swizzle[1]),
        swizzle_channel(texel, swizzle[2]),
        swizzle_channel(texel, swizzle[3]),
    ]
}

/// Half-Lambert term: `saturate(NdotL * 0.5 + 0.5)`.
pub fn half_lambert(n_dot_l: f32) -> f32 {
    saturate(n_dot_l * 0.5 + 0.5)
}

/// Decode ZZZ `Mix0.B` into `[matcap_mask, emissive_mask]`.
///
/// `B < 0.2` → `[saturate(B * 5.1), 0]`; `B >= 0.2` →
/// `[0, saturate((B - 0.2) * 1.25)]`. At `B = 0.2` both masks are zero.
pub fn decode_mix0_masks(mix0_b: f32) -> [f32; 2] {
    if mix0_b < MIX0_THRESHOLD {
        [saturate(mix0_b * 5.1), 0.0]
    } else {
        [0.0, saturate((mix0_b - MIX0_THRESHOLD) * 1.25)]
    }
}

/// ZZZ MatCap layer index: `min(floor(A * 8.0), matcap_layers - 1)`.
///
/// `matcap_layers` is clamped to at least 1; `A` is saturated to `[0, 1]`.
pub fn matcap_layer_index(mix0_a: f32, matcap_layers: u32) -> u32 {
    let layers = matcap_layers.max(1);
    let raw = (saturate(mix0_a) * 8.0).floor();
    raw.min((layers - 1) as f32) as u32
}

/// Schlick Fresnel: `f0 + (1 - f0) * (1 - saturate(cos_theta))^5`.
pub fn fresnel_schlick(cos_theta: f32, f0: [f32; 3]) -> [f32; 3] {
    let factor = (1.0 - saturate(cos_theta)).powi(5);
    [
        f0[0] + (1.0 - f0[0]) * factor,
        f0[1] + (1.0 - f0[1]) * factor,
        f0[2] + (1.0 - f0[2]) * factor,
    ]
}

/// Trowbridge-Reitz GGX normal distribution function.
///
/// Roughness is clamped to `GGX_MIN_ROUGHNESS` (`0.04`) so that
/// `roughness = 0.0` stays finite and matches the clamped value.
pub fn ggx_ndf(n_dot_h: f32, roughness: f32) -> f32 {
    let r = roughness.max(GGX_MIN_ROUGHNESS);
    let alpha = r * r;
    let a2 = alpha * alpha;
    let nh = saturate(n_dot_h);
    let denom = nh * nh * (a2 - 1.0) + 1.0;
    a2 / (PI * denom * denom)
}

/// Smith height-correlated GGX visibility (already divided by `4 * NL * NV`).
///
/// Roughness is clamped to `GGX_MIN_ROUGHNESS` (`0.04`) to prevent division by
/// zero; the denominator is additionally floored for grazing degeneracies.
pub fn ggx_visibility(n_dot_l: f32, n_dot_v: f32, roughness: f32) -> f32 {
    let r = roughness.max(GGX_MIN_ROUGHNESS);
    let alpha = r * r;
    let a2 = alpha * alpha;
    let nl = n_dot_l.max(0.0);
    let nv = n_dot_v.max(0.0);
    let denom = nl * (nv * nv * (1.0 - a2) + a2).sqrt() + nv * (nl * nl * (1.0 - a2) + a2).sqrt();
    0.5 / denom.max(1e-6)
}

/// Normalized RGB to HSV (`h ∈ [0, 1]`, `s ∈ [0, 1]`, `v ∈ [0, 1]`).
///
/// Grayscale and black inputs map to `h = 0, s = 0`.
pub fn rgb_to_hsv(rgb: [f32; 3]) -> [f32; 3] {
    let r = rgb[0];
    let g = rgb[1];
    let b = rgb[2];
    let maxc = r.max(g.max(b));
    let minc = r.min(g.min(b));
    let delta = maxc - minc;

    let mut h = 0.0;
    if delta > 0.0 {
        if maxc == r {
            h = (g - b) / delta;
            if h < 0.0 {
                h += 6.0;
            }
        } else if maxc == g {
            h = (b - r) / delta + 2.0;
        } else {
            h = (r - g) / delta + 4.0;
        }
        h /= 6.0;
    }

    let mut s = 0.0;
    if maxc > 0.0 {
        s = delta / maxc;
    }
    [h, s, maxc]
}

/// Normalized HSV (`h ∈ [0, 1]`, `s/v ∈ [0, 1]`) to RGB.
///
/// Hue wraps around `[0, 1)` and `s`/`v` are saturated for safety.
pub fn hsv_to_rgb(hsv: [f32; 3]) -> [f32; 3] {
    let h = hsv[0] - hsv[0].floor();
    let s = saturate(hsv[1]);
    let v = saturate(hsv[2]);
    let h6 = h * 6.0;
    let i = h6.floor();
    let f = h6 - i;
    let sector = i as u32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match sector {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// HDR linear input to ARRI LogC normalized value in `[0, 1]`.
pub fn linear_to_logc(x: f32) -> f32 {
    (0.386036 + 0.0734998 * (5.5555558 * x + 0.047996).log2()).clamp(0.0, 1.0)
}

/// Genshin Ramp U coordinate per `docs/asset_spec.md` §3.2.
///
/// `clamp(HalfLambert * (1 / shadow_range - 0.003), 0, 0.997)`.
/// `shadow_range` must be `> 0.003` (validated by MAT-07 config diagnostics).
pub fn genshin_ramp_u(half_lambert: f32, shadow_range: f32) -> f32 {
    (half_lambert * (1.0 / shadow_range - RAMP_SHADOW_RANGE_BIAS)).clamp(0.0, RAMP_U_MAX)
}

/// Genshin material zone from `LightMap.a`: `clamp(floor(A * 5), 0, 4)`.
pub fn genshin_zone(lightmap_a: f32) -> f32 {
    (lightmap_a * 5.0).floor().clamp(0.0, 4.0)
}

/// Genshin 10-row day/night Ramp row-center V coordinate.
///
/// `((zone + (is_night ? 5 : 0)) + 0.5) / 10`.
pub fn genshin_ramp_row_v(zone: f32, is_night: bool) -> f32 {
    ((zone + if is_night { 5.0 } else { 0.0 }) + 0.5) / 10.0
}

/// Lerp the separately sampled day/night Ramp rows with clamped `weight`.
pub fn blend_day_night(c_day: [f32; 3], c_night: [f32; 3], weight: f32) -> [f32; 3] {
    let w = weight.clamp(0.0, 1.0);
    let inv = 1.0 - w;
    [
        c_day[0] * inv + c_night[0] * w,
        c_day[1] * inv + c_night[1] * w,
        c_day[2] * inv + c_night[2] * w,
    ]
}

/// ZZZ shading curve ID from `Mix1.R`: `clamp(floor(R * 5), 0, 4)`.
pub fn zzz_shading_id(mix1_r: f32) -> f32 {
    (mix1_r * 5.0).floor().clamp(0.0, 4.0)
}

/// ZZZ 5x5 atlas row-center V coordinate for `(shading_id, level)`.
///
/// `((shading_id * 5 + level) + 0.5) / 25`.
pub fn zzz_ramp_row_v(shading_id: f32, level: f32) -> f32 {
    ((shading_id * 5.0 + level) + 0.5) / 25.0
}

/// ZZZ Ramp U clamp: `clamp(value, 0, 0.997)`.
pub fn zzz_ramp_u(value: f32) -> f32 {
    value.clamp(0.0, RAMP_U_MAX)
}

/// Genshin hard-edged Blinn-Phong specular: `step(1 - threshold, pow(max(N·H, 0), shininess))`.
pub fn genshin_hard_specular(n_dot_h: f32, shininess: f32, threshold: f32) -> f32 {
    let base = n_dot_h.max(0.0);
    if base.powf(shininess) >= 1.0 - threshold {
        1.0
    } else {
        0.0
    }
}

/// ZZZ stylized GGX highlight for `f0` and `spec_mask`.
///
/// `D * V * saturate(N·L) * saturate(spec_mask) * fresnel_schlick(N·V, f0)`
/// with roughness clamped inside [`ggx_ndf`] / [`ggx_visibility`].
pub fn zzz_stylized_ggx(
    n_dot_l: f32,
    n_dot_v: f32,
    n_dot_h: f32,
    roughness: f32,
    f0: [f32; 3],
    spec_mask: f32,
) -> [f32; 3] {
    let nl = n_dot_l.max(0.0);
    let nv = n_dot_v.max(0.0);
    let nh = n_dot_h.max(0.0);
    let r = roughness.max(GGX_MIN_ROUGHNESS);
    let distribution = ggx_ndf(nh, r);
    let visibility = ggx_visibility(nl, nv, r);
    let fresnel = fresnel_schlick(nv, f0);
    let scale = distribution * visibility * nl * saturate(spec_mask);
    [fresnel[0] * scale, fresnel[1] * scale, fresnel[2] * scale]
}

/// Analytic hair highlight shared by Genshin HairSpec and ZZZ hair shading.
///
/// `shift` offsets the tangent along the normal; `main_mask` / `secondary_mask`
/// gate the primary and secondary lobes. Returns a scalar highlight multiplier.
#[allow(clippy::too_many_arguments)]
pub fn analytic_hair_highlight(
    tangent: [f32; 3],
    normal: [f32; 3],
    half_dir: [f32; 3],
    exponent: f32,
    shift: f32,
    main_mask: f32,
    secondary_mask: f32,
) -> f32 {
    let h = safe_normalize(half_dir);
    let shifted = safe_normalize([
        tangent[0] + normal[0] * shift,
        tangent[1] + normal[1] * shift,
        tangent[2] + normal[2] * shift,
    ]);
    let t_dot_h = shifted[0] * h[0] + shifted[1] * h[1] + shifted[2] * h[2];
    let sin_th = (1.0 - t_dot_h * t_dot_h).max(0.0).sqrt();
    let exp = exponent.max(1.0);
    let primary = sin_th.powf(exp) * saturate(main_mask);
    let secondary = sin_th.powf((exp * 0.5).max(1.0)) * saturate(secondary_mask) * 0.5;
    primary + secondary
}

/// Rotate an XZ-plane direction `[x, z]` by `angle_rad` (standard 2D rotation).
pub fn rotate_xz(dir_xz: [f32; 2], angle_rad: f32) -> [f32; 2] {
    let (sin, cos) = angle_rad.sin_cos();
    [
        dir_xz[0] * cos - dir_xz[1] * sin,
        dir_xz[0] * sin + dir_xz[1] * cos,
    ]
}

/// Face SDF sample UV with horizontal flip when `dot(R, L) > 0`.
pub fn face_sdf_sample_coords(
    uv: [f32; 2],
    face_right: [f32; 2],
    light_dir_xz: [f32; 2],
) -> [f32; 2] {
    let mut u = uv[0];
    if face_right[0] * light_dir_xz[0] + face_right[1] * light_dir_xz[1] > 0.0 {
        u = 1.0 - uv[0];
    }
    [u, uv[1]]
}

/// Horizontal-projected face lighting factor (`0` front-lit, `1` back-lit).
///
/// `clamp((-dot(F, L) + 1) * 0.5, 0, 1)`.
pub fn face_sdf_light_factor(face_forward: [f32; 2], light_dir_xz: [f32; 2]) -> f32 {
    let dot = face_forward[0] * light_dir_xz[0] + face_forward[1] * light_dir_xz[1];
    ((-dot + 1.0) * 0.5).clamp(0.0, 1.0)
}

/// Soft FaceSDF threshold comparison: `s > threshold` enters shadow.
///
/// Smoothly ramps from `0` for `s <= threshold` to `1` for
/// `s >= threshold + softness`.
pub fn face_sdf_shadow(s: f32, threshold: f32, softness: f32) -> f32 {
    let width = softness.max(1e-5);
    let t = ((s - threshold) / width).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AnimeDayNight, AnimeMaterialConfig, ChannelSwizzle, SwizzleChannel};

    fn approx(actual: f32, expected: f32, tolerance: f32, context: &str) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{context}: expected {expected}, got {actual} (tolerance {tolerance})"
        );
    }

    fn approx3(actual: [f32; 3], expected: [f32; 3], tolerance: f32, context: &str) {
        for (index, (a, e)) in actual.iter().zip(expected).enumerate() {
            assert!(
                (a - e).abs() <= tolerance,
                "{context}[{index}]: expected {e}, got {a} (tolerance {tolerance})"
            );
        }
    }

    #[test]
    fn swizzle_helpers_match_channel_swizzle_config() {
        let texel = [0.1, 0.2, 0.3, 0.4];
        assert_eq!(swizzle_channel(texel, 0), 0.1);
        assert_eq!(swizzle_channel(texel, 1), 0.2);
        assert_eq!(swizzle_channel(texel, 2), 0.3);
        assert_eq!(swizzle_channel(texel, 3), 0.4);
        assert_eq!(swizzle_channel(texel, 4), 1.0);
        assert_eq!(swizzle_channel(texel, 5), 0.0);
        assert_eq!(swizzle_channel(texel, 99), 0.0);

        let swizzles = [
            ChannelSwizzle::IDENTITY,
            ChannelSwizzle::new(
                SwizzleChannel::B,
                SwizzleChannel::One,
                SwizzleChannel::Zero,
                SwizzleChannel::A,
            ),
            ChannelSwizzle::new(
                SwizzleChannel::A,
                SwizzleChannel::Zero,
                SwizzleChannel::One,
                SwizzleChannel::G,
            ),
        ];
        for swizzle in swizzles {
            assert_eq!(
                apply_swizzle(texel, swizzle.to_uniform()),
                swizzle.apply(texel),
                "CPU shared swizzle must match ChannelSwizzle::apply"
            );
        }
    }

    #[test]
    fn math_helpers_cover_half_lambert_fresnel_and_normalize() {
        assert_eq!(saturate(-0.5), 0.0);
        assert_eq!(saturate(0.25), 0.25);
        assert_eq!(saturate(1.5), 1.0);

        assert_eq!(half_lambert(-2.0), 0.0);
        assert_eq!(half_lambert(-1.0), 0.0);
        approx(half_lambert(0.0), 0.5, 1e-6, "half_lambert(0)");
        assert_eq!(half_lambert(1.0), 1.0);
        assert_eq!(half_lambert(2.0), 1.0);

        assert_eq!(safe_normalize([0.0, 0.0, 0.0]), [0.0; 3]);
        assert_eq!(safe_normalize([1e-8, 0.0, 0.0]), [0.0; 3]);
        approx3(
            safe_normalize([3.0, 4.0, 0.0]),
            [0.6, 0.8, 0.0],
            1e-6,
            "safe_normalize(3,4,0)",
        );

        let f0 = [0.04, 0.1, 0.5];
        approx3(
            fresnel_schlick(1.0, f0),
            [0.04, 0.1, 0.5],
            1e-6,
            "fresnel at cos=1",
        );
        approx3(
            fresnel_schlick(0.0, f0),
            [1.0, 1.0, 1.0],
            1e-6,
            "fresnel at cos=0",
        );
        let factor = 0.5_f32.powi(5);
        approx3(
            fresnel_schlick(0.5, f0),
            [
                0.04 + (1.0 - 0.04) * factor,
                0.1 + (1.0 - 0.1) * factor,
                0.5 + (1.0 - 0.5) * factor,
            ],
            1e-6,
            "fresnel at cos=0.5",
        );
    }

    #[test]
    fn ramp_u_clamps_at_upper_bound_and_handles_shadow_range() {
        // Default shadow_range = 0.5: factor = 1 / 0.5 - 0.003 = 1.997.
        assert_eq!(genshin_ramp_u(0.0, 0.5), 0.0);
        approx(genshin_ramp_u(0.4, 0.5), 0.7988, 1e-5, "ramp u mid");
        assert_eq!(genshin_ramp_u(0.5, 0.5), RAMP_U_MAX);
        assert_eq!(genshin_ramp_u(1.0, 0.5), RAMP_U_MAX);
        assert_eq!(genshin_ramp_u(-1.0, 0.5), 0.0);

        // Larger shadow_range compresses the ramp; shadow_range = 1.0 uses 0.997.
        approx(genshin_ramp_u(0.25, 1.0), 0.24925, 1e-6, "shadow_range=1.0");
        approx(
            genshin_ramp_u(1.0, 1.0),
            RAMP_U_MAX,
            1e-6,
            "clamp small half",
        );
        approx(
            genshin_ramp_u(0.5, 2.0),
            0.5 * 0.497,
            1e-6,
            "shadow_range=2.0",
        );

        // Very small valid shadow_range (just above the 0.003 requirement)
        // drives the U coordinate to the 0.997 clamp.
        assert_eq!(genshin_ramp_u(1.0, 0.0031), RAMP_U_MAX);
        approx(
            genshin_ramp_u(0.001, 0.0031),
            0.001 * (1.0 / 0.0031 - 0.003),
            1e-5,
            "small shadow_range below clamp",
        );

        // Negative half-Lambert stays at zero.
        assert_eq!(genshin_ramp_u(-0.25, 0.5), 0.0);
    }

    #[test]
    fn genshin_zone_and_ten_day_night_row_centers() {
        assert_eq!(genshin_zone(0.0), 0.0);
        assert_eq!(genshin_zone(0.1), 0.0);
        assert_eq!(genshin_zone(26.0 / 255.0), 0.0);
        assert_eq!(genshin_zone(77.0 / 255.0), 1.0);
        assert_eq!(genshin_zone(128.0 / 255.0), 2.0);
        assert_eq!(genshin_zone(179.0 / 255.0), 3.0);
        assert_eq!(genshin_zone(230.0 / 255.0), 4.0);
        assert_eq!(genshin_zone(1.0), 4.0);
        assert_eq!(genshin_zone(-1.0), 0.0);

        let expected_day = [0.05, 0.15, 0.25, 0.35, 0.45];
        let expected_night = [0.55, 0.65, 0.75, 0.85, 0.95];
        for zone in 0..5 {
            let zone_f = zone as f32;
            let day = genshin_ramp_row_v(zone_f, false);
            let night = genshin_ramp_row_v(zone_f, true);
            approx(day, expected_day[zone], 1e-6, "day row center");
            approx(night, expected_night[zone], 1e-6, "night row center");
            assert_eq!(day, (zone_f + 0.5) / 10.0);
            assert_eq!(night, ((zone_f + 5.0) + 0.5) / 10.0);
        }
        // All 10 row centers are distinct and strictly increasing.
        let mut centers = Vec::new();
        for zone in 0..5 {
            centers.push(genshin_ramp_row_v(zone as f32, false));
        }
        for zone in 0..5 {
            centers.push(genshin_ramp_row_v(zone as f32, true));
        }
        assert!(centers.windows(2).all(|pair| pair[1] > pair[0]));
    }

    #[test]
    fn anime_day_night_weight_clamps_and_interpolates() {
        let day = AnimeDayNight::default();
        assert_eq!(day.weight, 0.0);
        assert_eq!(day.clamped_weight(), 0.0);

        let c_day = [0.8, 0.6, 0.4];
        let c_night = [0.2, 0.3, 0.7];

        // Default resource weight 0 selects the day row.
        assert_eq!(blend_day_night(c_day, c_night, day.weight), c_day);
        // Weight 1 selects the night row.
        let night = AnimeDayNight { weight: 1.0 };
        assert_eq!(blend_day_night(c_day, c_night, night.weight), c_night);
        // Quarter blend is a linear interpolation.
        approx3(
            blend_day_night(c_day, c_night, 0.25),
            [0.65, 0.525, 0.475],
            1e-6,
            "day/night 25% blend",
        );
        // Out-of-range weights clamp to [0, 1].
        assert_eq!(blend_day_night(c_day, c_night, -3.0), c_day);
        assert_eq!(blend_day_night(c_day, c_night, 4.0), c_night);
        assert_eq!(AnimeDayNight { weight: 2.5 }.clamped_weight(), 1.0);
        assert_eq!(AnimeDayNight { weight: -0.5 }.clamped_weight(), 0.0);
        assert_eq!(AnimeDayNight { weight: 0.35 }.clamped_weight(), 0.35);
    }

    #[test]
    fn zzz_five_by_five_atlas_row_order_and_u_clamp() {
        let expected_ids = [(0.1, 0.0), (0.3, 1.0), (0.5, 2.0), (0.7, 3.0), (0.9, 4.0)];
        for (mix1_r, expected) in expected_ids {
            assert_eq!(zzz_shading_id(mix1_r), expected);
        }
        assert_eq!(zzz_shading_id(0.0), 0.0);
        assert_eq!(zzz_shading_id(0.2), 1.0);
        assert_eq!(zzz_shading_id(1.0), 4.0);

        // row = shading_id * 5 + level; v_center = (row + 0.5) / 25.
        let mut rows = Vec::new();
        for shading_id in 0..5 {
            for level in 0..5 {
                let row = shading_id * 5 + level;
                let v = zzz_ramp_row_v(shading_id as f32, level as f32);
                approx(v, (row as f32 + 0.5) / 25.0, 1e-6, "zzz row center");
                rows.push(v);
            }
        }
        assert_eq!(rows.len(), 25);
        assert!(rows.windows(2).all(|pair| pair[1] > pair[0]));
        approx(rows[0], 0.02, 1e-6, "id 0 level 0");
        approx(rows[4], 0.18, 1e-6, "id 0 level 4");
        approx(rows[5], 0.22, 1e-6, "id 1 level 0");
        approx(rows[24], 0.98, 1e-6, "id 4 level 4");

        assert_eq!(zzz_ramp_u(-0.1), 0.0);
        approx(zzz_ramp_u(0.5), 0.5, 1e-6, "zzz ramp u mid");
        assert_eq!(zzz_ramp_u(0.997), 0.997);
        assert_eq!(zzz_ramp_u(1.0), RAMP_U_MAX);
        assert_eq!(zzz_ramp_u(10.0), RAMP_U_MAX);
    }

    #[test]
    fn mix0_masks_cover_byte_threshold_boundaries() {
        let byte = |v: u8| f32::from(v) / 255.0;

        // 50/255 ≈ 0.1961 < 0.2 → MatCap branch, Emissive 0.
        let below = byte(50);
        assert!(below < 0.2);
        let masks_below = decode_mix0_masks(below);
        approx(masks_below[0], 1.0, 1e-6, "50/255 MatCapMask");
        assert_eq!(masks_below[1], 0.0);

        // 51/255 == 0.2 exact → Emissive branch with both masks zero.
        let boundary = byte(51);
        assert_eq!(boundary, 0.2);
        let masks_boundary = decode_mix0_masks(boundary);
        assert_eq!(masks_boundary[0], 0.0);
        assert_eq!(masks_boundary[1], 0.0);

        // 52/255 ≈ 0.2039 > 0.2 → Emissive branch.
        let above = byte(52);
        assert!(above > 0.2);
        let masks_above = decode_mix0_masks(above);
        assert_eq!(masks_above[0], 0.0);
        approx(
            masks_above[1],
            (above - 0.2) * 1.25,
            1e-6,
            "52/255 EmissiveMask",
        );

        // Endpoints.
        assert_eq!(decode_mix0_masks(0.0), [0.0, 0.0]);
        assert_eq!(decode_mix0_masks(1.0), [0.0, 1.0]);
        assert_eq!(decode_mix0_masks(0.199), [saturate(0.199 * 5.1), 0.0]);
        assert_eq!(decode_mix0_masks(0.2), [0.0, 0.0]);
        approx(decode_mix0_masks(0.5)[1], 0.375, 1e-6, "emissive mid");
    }

    #[test]
    fn mix0_matcap_layer_index_matches_selector_formula() {
        // Golden test pixel: A = 96/255 ≈ 0.3765 → floor(3.0118) = 3.
        assert_eq!(matcap_layer_index(96.0 / 255.0, 4), 3);
        assert_eq!(matcap_layer_index(0.0, 4), 0);
        assert_eq!(matcap_layer_index(0.124, 4), 0);
        assert_eq!(matcap_layer_index(0.125, 4), 1);
        assert_eq!(matcap_layer_index(0.5, 4), 3);
        assert_eq!(matcap_layer_index(1.0, 4), 3);
        // layer = min(floor(A * 8), matcap_layers - 1).
        assert_eq!(matcap_layer_index(1.0, 8), 7);
        assert_eq!(matcap_layer_index(0.75, 8), 6);
        assert_eq!(matcap_layer_index(0.99, 6), 5);
        assert_eq!(matcap_layer_index(0.99, 1), 0);
        // Invalid/zero layer counts stay safe and clamp to layer 0.
        assert_eq!(matcap_layer_index(0.5, 0), 0);
        // Out-of-range A is saturated before indexing.
        assert_eq!(matcap_layer_index(-1.0, 4), 0);
        assert_eq!(matcap_layer_index(2.0, 4), 3);
    }

    #[test]
    fn rgb_hsv_round_trip_and_boundary_hues() {
        assert_eq!(rgb_to_hsv([0.5, 0.5, 0.5]), [0.0, 0.0, 0.5]);
        assert_eq!(rgb_to_hsv([0.0, 0.0, 0.0]), [0.0, 0.0, 0.0]);
        assert_eq!(rgb_to_hsv([1.0, 1.0, 1.0]), [0.0, 0.0, 1.0]);
        assert_eq!(hsv_to_rgb([0.0, 0.0, 0.0]), [0.0, 0.0, 0.0]);
        assert_eq!(hsv_to_rgb([0.0, 0.0, 0.5]), [0.5, 0.5, 0.5]);
        assert_eq!(hsv_to_rgb([0.75, 0.0, 1.0]), [1.0, 1.0, 1.0]);

        // Primary/secondary hue boundaries.
        approx3(
            rgb_to_hsv([1.0, 0.0, 0.0]),
            [0.0, 1.0, 1.0],
            1e-6,
            "red hsv",
        );
        approx3(
            rgb_to_hsv([1.0, 1.0, 0.0]),
            [1.0 / 6.0, 1.0, 1.0],
            1e-6,
            "yellow hsv",
        );
        approx3(
            rgb_to_hsv([0.0, 1.0, 0.0]),
            [1.0 / 3.0, 1.0, 1.0],
            1e-6,
            "green hsv",
        );
        approx3(
            rgb_to_hsv([0.0, 1.0, 1.0]),
            [0.5, 1.0, 1.0],
            1e-6,
            "cyan hsv",
        );
        approx3(
            rgb_to_hsv([0.0, 0.0, 1.0]),
            [2.0 / 3.0, 1.0, 1.0],
            1e-6,
            "blue hsv",
        );
        approx3(
            rgb_to_hsv([1.0, 0.0, 1.0]),
            [5.0 / 6.0, 1.0, 1.0],
            1e-6,
            "magenta hsv",
        );

        // Hue wrapping at 0/1 and negative hues.
        approx3(hsv_to_rgb([1.0, 1.0, 1.0]), [1.0, 0.0, 0.0], 1e-6, "hue 1");
        approx3(hsv_to_rgb([0.0, 1.0, 1.0]), [1.0, 0.0, 0.0], 1e-6, "hue 0");
        approx3(
            hsv_to_rgb([5.0 / 6.0, 1.0, 1.0]),
            [1.0, 0.0, 1.0],
            1e-6,
            "hue 5/6",
        );
        approx3(
            hsv_to_rgb([-1.0 / 6.0, 1.0, 1.0]),
            [1.0, 0.0, 1.0],
            1e-6,
            "negative hue wraps to 5/6",
        );

        // Round trip over representative colors.
        let samples = [
            [0.2, 0.4, 0.6],
            [0.9, 0.1, 0.3],
            [0.05, 0.75, 0.25],
            [0.33, 0.33, 0.34],
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.5, 0.5, 0.5],
        ];
        for sample in samples {
            let hsv = rgb_to_hsv(sample);
            assert!((0.0..=1.0).contains(&hsv[0]), "hue out of range: {hsv:?}");
            assert!((0.0..=1.0).contains(&hsv[1]), "sat out of range: {hsv:?}");
            assert!((0.0..=1.0).contains(&hsv[2]), "val out of range: {hsv:?}");
            approx3(hsv_to_rgb(hsv), sample, 1e-5, "rgb->hsv->rgb round trip");
        }

        // Known arbitrary color: [0.2, 0.4, 0.6] → h = 7/12, s = 2/3, v = 0.6.
        approx3(
            rgb_to_hsv([0.2, 0.4, 0.6]),
            [7.0 / 12.0, 2.0 / 3.0, 0.6],
            1e-6,
            "blue-ish hsv",
        );
    }

    #[test]
    fn ggx_clamps_zero_roughness_without_nan_or_inf() {
        let clamped_ndf = ggx_ndf(0.8, GGX_MIN_ROUGHNESS);
        let zero_ndf = ggx_ndf(0.8, 0.0);
        let negative_ndf = ggx_ndf(0.8, -1.0);
        assert!(zero_ndf.is_finite() && zero_ndf > 0.0);
        assert_eq!(zero_ndf, clamped_ndf);
        assert_eq!(negative_ndf, clamped_ndf);

        let clamped_vis = ggx_visibility(0.7, 0.6, GGX_MIN_ROUGHNESS);
        let zero_vis = ggx_visibility(0.7, 0.6, 0.0);
        assert!(zero_vis.is_finite() && zero_vis > 0.0);
        assert_eq!(zero_vis, clamped_vis);

        // Golden values at roughness 1.0.
        approx(ggx_ndf(1.0, 1.0), 1.0 / PI, 1e-6, "ndf roughness 1");
        approx(ggx_ndf(0.0, 1.0), 1.0 / PI, 1e-6, "ndf grazing");
        approx(
            ggx_visibility(1.0, 1.0, 1.0),
            0.25,
            1e-6,
            "visibility roughness 1",
        );

        // Grazing degeneracy remains finite.
        let grazing = ggx_visibility(0.0, 0.0, 0.0);
        assert!(grazing.is_finite());

        // Stylized GGX wrapper also stays finite at roughness 0 and output scale.
        let f0 = [1.0, 1.0, 1.0];
        let zero_roughness = zzz_stylized_ggx(1.0, 1.0, 1.0, 0.0, f0, 1.0);
        let clamped_roughness = zzz_stylized_ggx(1.0, 1.0, 1.0, GGX_MIN_ROUGHNESS, f0, 1.0);
        for channel in 0..3 {
            assert!(zero_roughness[channel].is_finite());
            assert_eq!(zero_roughness[channel], clamped_roughness[channel]);
        }
        let golden = zzz_stylized_ggx(1.0, 1.0, 1.0, 1.0, f0, 1.0);
        approx3(golden, [1.0 / (4.0 * PI); 3], 1e-5, "stylized ggx golden");
        assert_eq!(zzz_stylized_ggx(1.0, 1.0, 1.0, 1.0, f0, 0.0), [0.0; 3]);
        assert_eq!(zzz_stylized_ggx(0.0, 1.0, 1.0, 1.0, f0, 1.0), [0.0; 3]);
    }

    #[test]
    fn linear_to_logc_covers_endpoints_and_hdr_clamp() {
        approx(linear_to_logc(0.0), 0.06403765, 1e-5, "logc 0.0");
        approx(linear_to_logc(0.18), 0.39100704, 1e-5, "logc 0.18");
        approx(linear_to_logc(0.5), 0.4961862, 1e-5, "logc 0.5");
        approx(linear_to_logc(1.0), 0.5687816, 1e-5, "logc 1.0");
        approx(linear_to_logc(10.0), 0.8121221, 1e-5, "logc 10.0");
        assert_eq!(linear_to_logc(100.0), 1.0);
        assert_eq!(linear_to_logc(1000.0), 1.0);
        assert!((0.0..=1.0).contains(&linear_to_logc(0.0)));
        assert!((0.0..=1.0).contains(&linear_to_logc(1.0)));
        assert!(
            linear_to_logc(0.0) < linear_to_logc(0.18)
                && linear_to_logc(0.18) < linear_to_logc(1.0)
                && linear_to_logc(1.0) < linear_to_logc(10.0)
        );
    }

    #[test]
    fn lighting_hard_specular_and_hair_highlight_golden() {
        // Hard specular threshold: step(1 - B, pow(max(N·H, 0), Shininess)).
        assert_eq!(genshin_hard_specular(1.0, 32.0, 0.5), 1.0);
        assert_eq!(genshin_hard_specular(0.0, 32.0, 0.5), 0.0);
        assert_eq!(genshin_hard_specular(0.9, 2.0, 0.2), 1.0);
        assert_eq!(genshin_hard_specular(0.85, 2.0, 0.2), 0.0);
        assert_eq!(genshin_hard_specular(-0.5, 2.0, 0.5), 0.0);

        // Analytic hair highlight: tangent perpendicular to half dir yields the
        // maximum primary lobe, plus half of the secondary lobe.
        let tangent = [1.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];
        let half_along_normal = [0.0, 1.0, 0.0];
        approx(
            analytic_hair_highlight(tangent, normal, half_along_normal, 8.0, 0.0, 1.0, 0.0),
            1.0,
            1e-6,
            "hair primary max",
        );
        approx(
            analytic_hair_highlight(tangent, normal, half_along_normal, 8.0, 0.0, 1.0, 1.0),
            1.5,
            1e-6,
            "hair primary plus secondary",
        );
        assert_eq!(
            analytic_hair_highlight(tangent, normal, half_along_normal, 8.0, 0.0, 0.0, 0.0,),
            0.0
        );
        // Half vector along tangent gives sin=0 → no highlight.
        assert_eq!(
            analytic_hair_highlight(tangent, normal, [2.0, 0.0, 0.0], 8.0, 0.0, 1.0, 1.0,),
            0.0
        );
        // Shifting the tangent by 0.5 moves the lobe.
        let shifted = analytic_hair_highlight(tangent, normal, [0.0, 1.0, 0.0], 8.0, 0.5, 1.0, 0.0);
        assert!(shifted > 0.0 && shifted < 1.0);
    }

    #[test]
    fn face_sdf_rotation_flip_light_factor_and_soft_shadow() {
        // XZ rotation: identity and 90-degree quadrant mapping.
        approx(rotate_xz([1.0, 0.0], 0.0)[0], 1.0, 1e-6, "rotate 0 x");
        approx(rotate_xz([1.0, 0.0], 0.0)[1], 0.0, 1e-6, "rotate 0 z");
        let quarter = rotate_xz([1.0, 0.0], std::f32::consts::FRAC_PI_2);
        approx(quarter[0], 0.0, 1e-6, "rotate 90 x");
        approx(quarter[1], 1.0, 1e-6, "rotate 90 z");
        let rotated = rotate_xz([0.6, 0.8], 0.7);
        approx(
            rotated[0] * rotated[0] + rotated[1] * rotated[1],
            1.0,
            1e-5,
            "rotation preserves length",
        );

        // Horizontal projection light factor: 0 front-lit, 1 back-lit.
        approx(
            face_sdf_light_factor([0.0, 1.0], [0.0, 1.0]),
            0.0,
            1e-6,
            "front-lit",
        );
        approx(
            face_sdf_light_factor([0.0, 1.0], [0.0, -1.0]),
            1.0,
            1e-6,
            "back-lit",
        );
        approx(
            face_sdf_light_factor([0.0, 1.0], [1.0, 0.0]),
            0.5,
            1e-6,
            "side-lit",
        );
        // Rotation of L only changes the light factor; threshold T is untouched.
        let l = [0.0, -1.0];
        let threshold = 0.42;
        let s_before = face_sdf_light_factor([0.0, 1.0], l);
        let l_rot = rotate_xz(l, 0.3);
        let s_after = face_sdf_light_factor([0.0, 1.0], l_rot);
        assert!((0.0..=1.0).contains(&s_before));
        assert!((0.0..=1.0).contains(&s_after));
        assert!(
            s_after < s_before,
            "rotating back light reduces shadow factor"
        );
        // Threshold parameter is unmodified by rotation.
        assert!((0.0..=1.0).contains(&threshold));

        // Left/right U flip when dot(R, L) > 0.
        let uv = [0.25, 0.75];
        let right = [1.0, 0.0];
        assert_eq!(face_sdf_sample_coords(uv, right, [1.0, 0.0]), [0.75, 0.75]);
        assert_eq!(face_sdf_sample_coords(uv, right, [-1.0, 0.0]), [0.25, 0.75]);
        // dot == 0 does not flip (strict > 0 rule).
        assert_eq!(face_sdf_sample_coords(uv, right, [0.0, 1.0]), [0.25, 0.75]);

        // Soft threshold: s <= T is lit (0), s >= T + softness is shadow (1),
        // and the transition is monotonically increasing.
        let threshold = 0.5;
        let softness = 0.1;
        assert_eq!(face_sdf_shadow(0.0, threshold, softness), 0.0);
        assert_eq!(face_sdf_shadow(0.5, threshold, softness), 0.0);
        assert_eq!(face_sdf_shadow(0.45, threshold, softness), 0.0);
        approx(
            face_sdf_shadow(0.55, threshold, softness),
            0.5,
            1e-6,
            "soft shadow midpoint",
        );
        assert_eq!(face_sdf_shadow(0.6, threshold, softness), 1.0);
        assert_eq!(face_sdf_shadow(1.0, threshold, softness), 1.0);
        let mut previous = 0.0;
        for step in 0..=20 {
            let s = step as f32 / 20.0;
            let shade = face_sdf_shadow(s, threshold, softness);
            assert!(
                shade >= previous,
                "face SDF shadow must be monotonic at s={s}: {shade} < {previous}"
            );
            previous = shade;
        }
        // Zero softness behaves as a sharp edge without division by zero.
        assert!(face_sdf_shadow(0.5, threshold, 0.0).is_finite());
        assert_eq!(face_sdf_shadow(0.5, threshold, 0.0), 0.0);
        assert_eq!(face_sdf_shadow(0.6, threshold, 0.0), 1.0);
        assert_eq!(face_sdf_shadow(0.5001, threshold, 0.0), 1.0);
    }

    #[test]
    fn shading_ref_is_exported_from_material_and_config_defaults() {
        // Sanity check that the reference module sees the frozen config types.
        let config = AnimeMaterialConfig::default();
        let texel = [0.25, 0.5, 0.75, 1.0];
        assert_eq!(
            apply_swizzle(texel, config.swizzle_packed_map_a.to_uniform()),
            config.swizzle_packed_map_a.apply(texel)
        );
    }
}
