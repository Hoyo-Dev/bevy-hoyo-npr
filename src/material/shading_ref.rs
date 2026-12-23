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
/// Genshin hard-edge Blinn-Phong shininess exponent (matches `anime_material.wesl`).
pub const GENSHIN_SPEC_SHININESS: f32 = 32.0;
/// Default Genshin analytic hair highlight exponent (matches
/// `anime_material.wesl` and `AnimeMaterialConfig::default().hair_shininess`).
///
/// The runtime exponent comes from `AnimeMaterialUniform.hair_shininess`; this
/// constant is the fallback used when that value is `<= 0.0` or non-finite.
pub const GENSHIN_HAIR_SHININESS: f32 = 16.0;
/// MetalMap diffuse gain: `MetalMap.G = 0.5` maps to a neutral multiplier of `1.0`.
pub const GENSHIN_METAL_DIFFUSE_GAIN: f32 = 2.0;
/// MetalMap view-space UV offset scale (matches `anime_material.wesl`).
pub const GENSHIN_METAL_VIEW_SHIFT: f32 = 0.1;
/// Default ZZZ analytic hair highlight exponent (matches
/// `anime_material.wesl`). Runtime value comes from
/// `AnimeMaterialUniform.hair_shininess` with the same `<= 0.0` fallback.
pub const ZZZ_HAIR_SHININESS: f32 = 16.0;

/// Resolve `config.hair_shininess` into the effective analytic exponent.
///
/// Non-finite or `<= 0.0` values fall back to [`GENSHIN_HAIR_SHININESS`]
/// (`16.0`). Positive values below `1.0` are clamped to `1.0`, mirroring
/// `analytic_hair_highlight`'s `exponent.max(1.0)`.
pub fn resolve_hair_shininess(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value.max(1.0)
    } else {
        GENSHIN_HAIR_SHININESS
    }
}

/// Soft independent `Face` shadow tint factor.
///
/// Mirrors the shader logic for `face_shadow_day_tint` /
/// `face_shadow_night_tint`:
/// - both `None` returns `[1, 1, 1]` (disabled, old `ramp_lut` path);
/// - each `Some` tint is Linear RGB; an unset side stays `[1, 1, 1]`;
/// - day/night tints are blended by `day_night_weight` (clamped to `[0, 1]`);
/// - the blended `shadow_tint` is interpolated from `[1, 1, 1]` by the
///   clamped FaceSDF `face_shadow` factor (`0` = lit, `1` = shadow).
pub fn face_shadow_tint_factor(
    face_shadow: f32,
    day_tint: Option<[f32; 3]>,
    night_tint: Option<[f32; 3]>,
    day_night_weight: f32,
) -> [f32; 3] {
    if day_tint.is_none() && night_tint.is_none() {
        return [1.0, 1.0, 1.0];
    }
    let day = day_tint.unwrap_or([1.0, 1.0, 1.0]);
    let night = night_tint.unwrap_or([1.0, 1.0, 1.0]);
    let shadow_tint = blend_day_night(day, night, day_night_weight);
    let s = saturate(face_shadow);
    [
        1.0 + (shadow_tint[0] - 1.0) * s,
        1.0 + (shadow_tint[1] - 1.0) * s,
        1.0 + (shadow_tint[2] - 1.0) * s,
    ]
}
/// ZZZ dielectric base reflectance used by `F0 = lerp(0.04, BaseColor, Metallic)`.
pub const ZZZ_DIELECTRIC_F0: f32 = 0.04;
/// Soft FaceSDF threshold transition width (matches `anime_material.wesl`).
pub const FACE_SDF_SOFTNESS: f32 = 0.1;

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
    (0.386036 + 0.0734998 * (5.555_556 * x + 0.047996).log2()).clamp(0.0, 1.0)
}

/// Fixed linear outline palette for the five Genshin `LightMap.a` zones.
///
/// Mirrors `genshin_outline_color` in `src/shaders/anime_outline.wesl`.
pub const GENSHIN_OUTLINE_PALETTE: [[f32; 3]; 5] = [
    [0.16, 0.04, 0.04],
    [0.14, 0.08, 0.03],
    [0.09, 0.06, 0.10],
    [0.04, 0.08, 0.12],
    [0.04, 0.06, 0.16],
];

/// ZZZ outline darkening base value multiplier (non-metallic, backlit).
pub const ZZZ_OUTLINE_VALUE_SCALE: f32 = 0.55;
/// Extra value reduction applied at `Metallic = 1`.
pub const ZZZ_OUTLINE_METALLIC_VALUE_REDUCTION: f32 = 0.15;
/// Saturation gain applied at `Metallic = 1`.
pub const ZZZ_OUTLINE_METALLIC_SATURATION_GAIN: f32 = 0.25;
/// Backlit (`NoL = -1`) outline lighting factor.
pub const ZZZ_OUTLINE_BACKLIGHT_FACTOR: f32 = 0.7;
/// Additional outline lighting factor at full lighting (`NoL = +1`).
pub const ZZZ_OUTLINE_LIT_FACTOR: f32 = 0.3;

/// Resolve `Auto` outline weight channel from the material preset.
///
/// `GenshinClassic` uses vertex color alpha, `ZzzHybridPbr` uses vertex color
/// red; explicit channels always win.
pub fn resolve_outline_weight_channel(
    preset: crate::AnimePreset,
    requested: crate::AnimeOutlineWeightChannel,
) -> crate::AnimeOutlineWeightChannel {
    use crate::{AnimeOutlineWeightChannel, AnimePreset};
    match requested {
        AnimeOutlineWeightChannel::Auto => match preset {
            AnimePreset::GenshinClassic => AnimeOutlineWeightChannel::VertexColorAlpha,
            AnimePreset::ZzzHybridPbr => AnimeOutlineWeightChannel::VertexColorRed,
        },
        explicit => explicit,
    }
}

/// Encode a resolved outline weight channel for the shader uniform
/// (`0 = Alpha`, `1 = Red`).
pub fn outline_weight_channel_code(channel: crate::AnimeOutlineWeightChannel) -> u32 {
    use crate::AnimeOutlineWeightChannel;
    match channel {
        AnimeOutlineWeightChannel::VertexColorRed => 1,
        AnimeOutlineWeightChannel::VertexColorAlpha | AnimeOutlineWeightChannel::Auto => 0,
    }
}

/// Outline weight sampled from a vertex color with the resolved channel.
///
/// The selected channel is clamped to `[0, 1]`; a weight of `0.0` collapses
/// the outline width to zero (no outline).
pub fn outline_weight_from_vertex_color(
    preset: crate::AnimePreset,
    requested: crate::AnimeOutlineWeightChannel,
    vertex_color: [f32; 4],
) -> f32 {
    use crate::AnimeOutlineWeightChannel;
    let channel = resolve_outline_weight_channel(preset, requested);
    let raw = match channel {
        AnimeOutlineWeightChannel::VertexColorRed => vertex_color[0],
        AnimeOutlineWeightChannel::VertexColorAlpha | AnimeOutlineWeightChannel::Auto => {
            vertex_color[3]
        }
    };
    raw.clamp(0.0, 1.0)
}

/// Perspective projection Y scale `1 / tan(fov_y / 2)` (the `[1][1]` entry
/// of `clip_from_view`).
pub fn outline_projection_y_scale(vertical_fov_radians: f32) -> f32 {
    let half_fov = (vertical_fov_radians * 0.5).max(1e-6);
    1.0 / half_fov.tan()
}

/// Recover the vertical FOV (radians) from the projection `[1][1]` scale.
pub fn outline_vertical_fov_from_projection_y_scale(projection_y_scale: f32) -> f32 {
    2.0 * (1.0 / projection_y_scale.abs().max(1e-6)).atan()
}

/// Clamp view-space depth (`-view_z`, positive in front of the camera) to
/// `[depth_min, depth_max]`.
pub fn outline_clamped_depth(view_z: f32, depth_min: f32, depth_max: f32) -> f32 {
    let lo = depth_min.min(depth_max).max(1e-4);
    let hi = depth_min.max(depth_max).max(lo);
    (-view_z).clamp(lo, hi)
}

/// World-space size of one screen pixel at `clamped_depth`.
///
/// `2 * clamped_depth / (viewport_height * projection_y_scale)`.
pub fn outline_pixel_world_size(
    clamped_depth: f32,
    viewport_height: f32,
    projection_y_scale: f32,
) -> f32 {
    let height = viewport_height.max(1.0);
    let scale = projection_y_scale.abs().max(1e-6);
    2.0 * clamped_depth / (height * scale)
}

/// View-space outline expansion width for a desired screen-pixel width.
///
/// Applies the depth clamp, projection scale (derived from the vertical FOV),
/// viewport height and vertex-color weight. Returns `0.0` when the pixel width
/// or vertex weight is non-positive.
#[allow(clippy::too_many_arguments)]
pub fn outline_view_space_width(
    width_pixels: f32,
    view_z: f32,
    depth_min: f32,
    depth_max: f32,
    viewport_height: f32,
    projection_y_scale: f32,
    vertex_weight: f32,
) -> f32 {
    if width_pixels <= 0.0 || vertex_weight <= 0.0 {
        return 0.0;
    }
    let clamped_depth = outline_clamped_depth(view_z, depth_min, depth_max);
    width_pixels
        * vertex_weight.clamp(0.0, 1.0)
        * outline_pixel_world_size(clamped_depth, viewport_height, projection_y_scale)
}

/// Genshin outline color from the swizzled `LightMap` (`packed_map_a`) texel:
/// `zone = clamp(floor(A * 5), 0, 4)` selects the fixed palette entry.
pub fn genshin_outline_color(swizzled_packed_map_a: [f32; 4]) -> [f32; 3] {
    let zone = genshin_zone(swizzled_packed_map_a[3]) as usize;
    GENSHIN_OUTLINE_PALETTE[zone.min(4)]
}

/// ZZZ dynamic HSV outline darkening.
///
/// `Metallic` boosts saturation and reduces value; half-Lambert `NoL` produces
/// the lit vs backlit value difference. Mirrors `zzz_outline_color` in
/// `src/shaders/anime_outline.wesl`.
pub fn zzz_outline_color(base_color: [f32; 3], metallic: f32, n_dot_l: f32) -> [f32; 3] {
    let hsv = rgb_to_hsv(base_color);
    let metallic = saturate(metallic);
    let lit = half_lambert(n_dot_l);
    let saturation = saturate(hsv[1] * (1.0 + ZZZ_OUTLINE_METALLIC_SATURATION_GAIN * metallic));
    let value_scale = ZZZ_OUTLINE_VALUE_SCALE - ZZZ_OUTLINE_METALLIC_VALUE_REDUCTION * metallic;
    let lighting = ZZZ_OUTLINE_BACKLIGHT_FACTOR + ZZZ_OUTLINE_LIT_FACTOR * lit;
    let value = saturate(hsv[2] * value_scale * lighting);
    hsv_to_rgb([hsv[0], saturation, value])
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

/// Horizontal-projected light direction in XZ (`[x, z]`) with optional XZ
/// rotation, matching `common::sdf::face_sdf_light_xz`.
///
/// The Y component is ignored; degenerate horizontal input falls back to
/// `+Z` before rotation.
pub fn face_sdf_light_xz(light_dir: [f32; 3], light_xz_rotation: f32) -> [f32; 2] {
    let len_sq = light_dir[0] * light_dir[0] + light_dir[2] * light_dir[2];
    let projected = if len_sq <= 1e-12 || !len_sq.is_finite() {
        [0.0, 1.0]
    } else {
        let len = len_sq.sqrt();
        [light_dir[0] / len, light_dir[2] / len]
    };
    rotate_xz(projected, light_xz_rotation)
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

/// Inputs for [`eval_genshin_pixel`], mirroring the `PRESET_GENSHIN` fragment
/// path in `src/shaders/anime_material.wesl`.
///
/// `packed_map_a` / `packed_map_b` are the already-swizzled texels, and
/// `ramp_day` / `ramp_night` are the separately sampled Ramp row colors (day
/// row `zone`, night row `5 + zone`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GenshinPixelInput {
    /// Encoded `AnimeMaterialKind` (`0=Body, 1=Face, 2=Hair, 3=Metal`).
    pub material_kind: u32,
    /// Encoded `PackedMapBRole` (`0=Auto, 1=FaceSdf, 2=MetalMap, 3=HairSpec, 4=Mix0, 5=Unused`).
    pub packed_map_b_role: u32,
    /// Linear base color RGB.
    pub base_color: [f32; 3],
    /// Swizzled ILM (`LightMap`) texel: R highlight/metal, G AO/shadow, B threshold, A zone.
    pub packed_map_a: [f32; 4],
    /// Swizzled `packed_map_b` texel (`MetalMap` or `HairSpec` depending on branch).
    pub packed_map_b: [f32; 4],
    /// Ramp day-row color sampled at `(ramp_u, v_center(zone))`.
    pub ramp_day: [f32; 3],
    /// Ramp night-row color sampled at `(ramp_u, v_center(5 + zone))`.
    pub ramp_night: [f32; 3],
    /// Vertex color (`COLOR_0`); `.r` weights the Ramp shadow term. Use `1.0` when absent.
    pub vertex_color: [f32; 4],
    /// World-space shading normal.
    pub normal: [f32; 3],
    /// World-space tangent (HairSpec analytic highlight).
    pub tangent: [f32; 3],
    /// Direction from surface towards the main directional light.
    pub light_dir: [f32; 3],
    /// Direction from surface towards the view/camera.
    pub view_dir: [f32; 3],
    /// Linear `specular_color` RGB.
    pub specular_color: [f32; 3],
    /// `specular_intensity` multiplier.
    pub specular_intensity: f32,
    /// `AnimeDayNight.weight` (clamped to `[0, 1]`).
    pub day_night_weight: f32,
    /// `AnimeMaterialConfig.ramp_shadow_range`.
    pub ramp_shadow_range: f32,
    /// `AnimeMaterialConfig.hair_shininess` (`<= 0.0` falls back to `16.0`).
    pub hair_shininess: f32,
    /// FaceSDF shadow factor in `[0, 1]` (`0` = lit, `1` = shadow). Only
    /// consumed when `material_kind == 1` and a face shadow tint is enabled.
    pub face_shadow: f32,
    /// `AnimeMaterialConfig.face_shadow_day_tint` (Linear RGB).
    pub face_shadow_day_tint: Option<[f32; 3]>,
    /// `AnimeMaterialConfig.face_shadow_night_tint` (Linear RGB).
    pub face_shadow_night_tint: Option<[f32; 3]>,
}

impl Default for GenshinPixelInput {
    fn default() -> Self {
        Self {
            material_kind: 0,
            packed_map_b_role: 5,
            base_color: [1.0; 3],
            packed_map_a: [1.0, 1.0, 0.0, 0.1],
            packed_map_b: [1.0; 4],
            ramp_day: [1.0; 3],
            ramp_night: [1.0; 3],
            vertex_color: [1.0; 4],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0],
            light_dir: [0.0, 0.0, 1.0],
            view_dir: [0.0, 0.0, 1.0],
            specular_color: [1.0; 3],
            specular_intensity: 1.0,
            day_night_weight: 0.0,
            ramp_shadow_range: 0.5,
            hair_shininess: GENSHIN_HAIR_SHININESS,
            face_shadow: 0.0,
            face_shadow_day_tint: None,
            face_shadow_night_tint: None,
        }
    }
}

/// Outputs for [`eval_genshin_pixel`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GenshinPixelOutput {
    /// Ramp-blended diffuse color before MetalMap/HairSpec modulation.
    pub diffuse: [f32; 3],
    /// Specular contribution (hard Blinn-Phong + Metal/Hair branches).
    pub specular: [f32; 3],
    /// Final linear color (`diffuse + specular`).
    pub color: [f32; 3],
    /// The day/night blended Ramp color.
    pub ramp_color: [f32; 3],
    /// Computed Ramp U coordinate (`genshin_ramp_u`).
    pub ramp_u: f32,
    /// Ramp zone from `LightMap.a`.
    pub zone: f32,
    /// Hard-edge Blinn-Phong specular mask (`0` or `1`).
    pub hard_specular: f32,
    /// Analytic hair highlight scalar (0 unless the Hair branch is active).
    pub hair_highlight: f32,
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// CPU reference for the `PRESET_GENSHIN` fragment path (MAT-04).
///
/// Mirrors `src/shaders/anime_material.wesl`:
/// - shadow weight = `half_lambert(N·L) * saturate(vColor.r) * saturate(ilm.g)`
/// - `ramp_u = genshin_ramp_u(shadow_weight, ramp_shadow_range)`
/// - day/night Ramp colors are blended with `day_night_weight`
/// - hard-edge specular via [`genshin_hard_specular`] scaled by
///   `specular_color * specular_intensity * ilm.r`
/// - `Metal` (`kind == 3` or `role == 2`) multiplies diffuse by
///   `MetalMap.G * GENSHIN_METAL_DIFFUSE_GAIN` and specular by `MetalMap.R`
/// - `Hair` (`kind == 2` or `role == 3`) adds [`analytic_hair_highlight`]
///   driven by `HairSpec` R/G/B (`shift = G - 0.5`)
pub fn eval_genshin_pixel(input: &GenshinPixelInput) -> GenshinPixelOutput {
    let normal = safe_normalize(input.normal);
    let light_dir = safe_normalize(input.light_dir);
    let view_dir = safe_normalize(input.view_dir);
    let half_raw = [
        light_dir[0] + view_dir[0],
        light_dir[1] + view_dir[1],
        light_dir[2] + view_dir[2],
    ];
    let half_dir = safe_normalize(half_raw);

    let n_dot_l = dot3(normal, light_dir);
    let shadow_weight =
        half_lambert(n_dot_l) * saturate(input.vertex_color[0]) * saturate(input.packed_map_a[1]);
    let ramp_u = genshin_ramp_u(shadow_weight, input.ramp_shadow_range);
    let zone = genshin_zone(input.packed_map_a[3]);
    let mut ramp_color = blend_day_night(input.ramp_day, input.ramp_night, input.day_night_weight);
    if input.material_kind == 1
        && (input.face_shadow_day_tint.is_some() || input.face_shadow_night_tint.is_some())
    {
        ramp_color = face_shadow_tint_factor(
            input.face_shadow,
            input.face_shadow_day_tint,
            input.face_shadow_night_tint,
            input.day_night_weight,
        );
    }

    let base = [
        input.base_color[0],
        input.base_color[1],
        input.base_color[2],
    ];
    let mut diffuse = [
        base[0] * ramp_color[0],
        base[1] * ramp_color[1],
        base[2] * ramp_color[2],
    ];

    let spec_base = [
        input.specular_color[0] * input.specular_intensity,
        input.specular_color[1] * input.specular_intensity,
        input.specular_color[2] * input.specular_intensity,
    ];
    let hard_specular = genshin_hard_specular(
        dot3(normal, half_dir),
        GENSHIN_SPEC_SHININESS,
        input.packed_map_a[2],
    );
    let spec_scale = input.packed_map_a[0] * hard_specular;
    let mut specular = [
        spec_base[0] * spec_scale,
        spec_base[1] * spec_scale,
        spec_base[2] * spec_scale,
    ];

    let is_metal = input.material_kind == 3 || input.packed_map_b_role == 2;
    let is_hair = input.material_kind == 2 || input.packed_map_b_role == 3;
    let mut hair_highlight = 0.0;

    if is_metal {
        let metal_diffuse = input.packed_map_b[1] * GENSHIN_METAL_DIFFUSE_GAIN;
        let metal_spec = input.packed_map_b[0];
        diffuse = [
            diffuse[0] * metal_diffuse,
            diffuse[1] * metal_diffuse,
            diffuse[2] * metal_diffuse,
        ];
        specular = [
            specular[0] * metal_spec,
            specular[1] * metal_spec,
            specular[2] * metal_spec,
        ];
    }

    if is_hair {
        hair_highlight = analytic_hair_highlight(
            input.tangent,
            normal,
            half_dir,
            resolve_hair_shininess(input.hair_shininess),
            input.packed_map_b[1] - 0.5,
            input.packed_map_b[0],
            input.packed_map_b[2],
        );
        let hair_scale = input.packed_map_a[0] * hair_highlight;
        specular = [
            specular[0] + spec_base[0] * hair_scale,
            specular[1] + spec_base[1] * hair_scale,
            specular[2] + spec_base[2] * hair_scale,
        ];
    }

    let color = [
        diffuse[0] + specular[0],
        diffuse[1] + specular[1],
        diffuse[2] + specular[2],
    ];
    GenshinPixelOutput {
        diffuse,
        specular,
        color,
        ramp_color,
        ramp_u,
        zone,
        hard_specular,
        hair_highlight,
    }
}

/// Inputs for [`eval_zzz_pixel`], mirroring the `PRESET_ZZZ` fragment path in
/// `src/shaders/anime_material.wesl` (MAT-05).
///
/// `packed_map_a` / `packed_map_b` are the already-swizzled texels. The caller
/// samples the 5x5 Ramp atlas at `(ramp_u, zzz_ramp_row_v(shading_id, level))`
/// (both coordinates are also returned in [`ZzzPixelOutput`]) and the MatCap
/// array at the view-normal XY UV for the computed layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZzzPixelInput {
    /// Encoded `AnimeMaterialKind` (`0=Body, 1=Face, 2=Hair, 3=Metal`).
    pub material_kind: u32,
    /// Linear base color RGB.
    pub base_color: [f32; 3],
    /// Swizzled Mix1 texel: R ShadingID, G Metallic, B SpecularMask.
    pub packed_map_a: [f32; 4],
    /// Swizzled Mix0 texel: R AO, G Roughness, B composite mask, A layer.
    pub packed_map_b: [f32; 4],
    /// Ramp color sampled from the 5x5 atlas at `(ramp_u, row center)`.
    pub ramp_color: [f32; 3],
    /// World-space shading normal.
    pub normal: [f32; 3],
    /// World-space tangent (used by the Hair analytic highlight).
    pub tangent: [f32; 3],
    /// Direction from surface towards the main directional light.
    pub light_dir: [f32; 3],
    /// Direction from surface towards the view/camera.
    pub view_dir: [f32; 3],
    /// Linear `specular_color` RGB.
    pub specular_color: [f32; 3],
    /// `specular_intensity` multiplier.
    pub specular_intensity: f32,
    /// Linear `matcap_tint` RGB.
    pub matcap_tint: [f32; 3],
    /// `AnimeMaterialConfig.matcap_layers`.
    pub matcap_layers: u32,
    /// Sampled MatCap RGB for [`ZzzPixelOutput::matcap_layer`] (used only when
    /// `has_matcap_array` is true).
    pub matcap_sample: [f32; 3],
    /// Whether `HAS_MATCAP_ARRAY` is active (false falls back to neutral `[1,1,1]`).
    pub has_matcap_array: bool,
    /// `AnimeMaterialConfig.hair_shininess` (`<= 0.0` falls back to `16.0`).
    pub hair_shininess: f32,
    /// `AnimeDayNight.weight` clamped to `[0, 1]` (only used by Face tint).
    pub day_night_weight: f32,
    /// FaceSDF shadow factor in `[0, 1]` (only used by Face tint).
    pub face_shadow: f32,
    /// `AnimeMaterialConfig.face_shadow_day_tint` (Linear RGB).
    pub face_shadow_day_tint: Option<[f32; 3]>,
    /// `AnimeMaterialConfig.face_shadow_night_tint` (Linear RGB).
    pub face_shadow_night_tint: Option<[f32; 3]>,
}

impl Default for ZzzPixelInput {
    fn default() -> Self {
        Self {
            material_kind: 0,
            base_color: [1.0; 3],
            packed_map_a: [0.1, 0.0, 1.0, 1.0],
            packed_map_b: [1.0, 0.5, 0.0, 0.0],
            ramp_color: [1.0; 3],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0],
            light_dir: [0.0, 0.0, 1.0],
            view_dir: [0.0, 0.0, 1.0],
            specular_color: [1.0; 3],
            specular_intensity: 1.0,
            matcap_tint: [1.0; 3],
            matcap_layers: 4,
            matcap_sample: [1.0; 3],
            has_matcap_array: false,
            hair_shininess: ZZZ_HAIR_SHININESS,
            day_night_weight: 0.0,
            face_shadow: 0.0,
            face_shadow_day_tint: None,
            face_shadow_night_tint: None,
        }
    }
}

/// Outputs for [`eval_zzz_pixel`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZzzPixelOutput {
    /// AO-weighted Ramp diffuse (`base_color * ramp_color * ao`).
    pub diffuse: [f32; 3],
    /// GGX highlight plus analytic hair highlight, before the MatCap factor.
    pub specular: [f32; 3],
    /// Emissive contribution (`base_color * emissive_mask`).
    pub emissive: [f32; 3],
    /// Multiplicative MatCap factor (`mix(1, matcap_sample * tint, mask)`).
    pub matcap_factor: [f32; 3],
    /// Final linear color (`(diffuse + specular) * matcap_factor + emissive`).
    pub color: [f32; 3],
    /// Computed Ramp U coordinate (`zzz_ramp_u`).
    pub ramp_u: f32,
    /// Shading curve ID from `Mix1.R` (`zzz_shading_id`).
    pub shading_id: f32,
    /// Ramp level `floor(half_lambert(N·L) * 5)` clamped to `0..=4`.
    pub level: f32,
    /// Clamped roughness (`max(Mix0.G, 0.04)`).
    pub roughness: f32,
    /// `Mix1.G` Metallic.
    pub metallic: f32,
    /// Metallic-aware `F0 = lerp(0.04, base_color, metallic)`.
    pub f0: [f32; 3],
    /// MatCap layer selected by `Mix0.A` (`matcap_layer_index`).
    pub matcap_layer: u32,
    /// MatCap mask from `Mix0.B < 0.2` branch.
    pub matcap_mask: f32,
    /// Emissive mask from `Mix0.B >= 0.2` branch.
    pub emissive_mask: f32,
    /// Analytic hair highlight scalar (0 unless `material_kind == 2`).
    pub hair_highlight: f32,
}

/// Decode a sampled linear normal-map RGB into a tangent-space normal.
///
/// Matches `zzz_apply_normal_map` in `anime_material.wesl`: `xy * 2 - 1`,
/// reconstruct `z = sqrt(max(1 - x² - y², 0))`, and treat near-neutral
/// components (`|xy| < 0.01`, including `[128,128,255]`) as exactly zero so
/// flat normal maps preserve the existing ZZZ baseline pixel-identically.
pub fn zzz_decode_normal_sample(sample_rgb: [f32; 3]) -> [f32; 3] {
    let mut x = sample_rgb[0] * 2.0 - 1.0;
    let mut y = sample_rgb[1] * 2.0 - 1.0;
    if x.abs() < 0.01 {
        x = 0.0;
    }
    if y.abs() < 0.01 {
        y = 0.0;
    }
    let z = (1.0 - (x * x + y * y)).max(0.0).sqrt();
    safe_normalize([x, y, z])
}

/// Apply ZZZ tangent-space normal mapping using the vertex normal/tangent.
///
/// Mirrors `zzz_apply_normal_map` in `anime_material.wesl`: Gram-Schmidt TBN
/// with `tangent.w` handedness and a deterministic fallback tangent when the
/// mesh has no usable tangent attribute.
pub fn zzz_apply_normal_map(
    world_normal: [f32; 3],
    world_tangent: [f32; 3],
    tangent_w: f32,
    normal_sample: [f32; 3],
) -> [f32; 3] {
    let decoded_probe_x = normal_sample[0] * 2.0 - 1.0;
    let decoded_probe_y = normal_sample[1] * 2.0 - 1.0;
    if decoded_probe_x.abs() < 0.01 && decoded_probe_y.abs() < 0.01 {
        return safe_normalize(world_normal);
    }
    let n = safe_normalize(world_normal);
    let mut w_sign = if tangent_w >= 0.0 { 1.0 } else { -1.0 };
    let mut tangent = world_tangent;
    let dot_nt = dot3(n, tangent);
    let orthogonal = [
        tangent[0] - n[0] * dot_nt,
        tangent[1] - n[1] * dot_nt,
        tangent[2] - n[2] * dot_nt,
    ];
    if dot3(orthogonal, orthogonal) < 1e-8 {
        tangent = fallback_tangent(n);
        w_sign = 1.0;
    } else {
        tangent = safe_normalize(orthogonal);
    }
    let cross = [
        n[1] * tangent[2] - n[2] * tangent[1],
        n[2] * tangent[0] - n[0] * tangent[2],
        n[0] * tangent[1] - n[1] * tangent[0],
    ];
    let bitangent = [cross[0] * w_sign, cross[1] * w_sign, cross[2] * w_sign];
    let local = zzz_decode_normal_sample(normal_sample);
    let perturbed = safe_normalize([
        tangent[0] * local[0] + bitangent[0] * local[1] + n[0] * local[2],
        tangent[1] * local[0] + bitangent[1] * local[1] + n[1] * local[2],
        tangent[2] * local[0] + bitangent[2] * local[1] + n[2] * local[2],
    ]);
    if dot3(perturbed, perturbed) > 0.5 {
        perturbed
    } else {
        n
    }
}

fn fallback_tangent(normal: [f32; 3]) -> [f32; 3] {
    let candidate = [
        normal[1] * 0.0 - normal[2] * 1.0,
        normal[2] * 0.0 - normal[0] * 0.0,
        normal[0] * 1.0 - normal[1] * 0.0,
    ];
    let len_sq =
        candidate[0] * candidate[0] + candidate[1] * candidate[1] + candidate[2] * candidate[2];
    if len_sq < 1e-4 {
        return [1.0, 0.0, 0.0];
    }
    safe_normalize(candidate)
}

/// CPU reference for the `PRESET_ZZZ` fragment path (MAT-05).
///
/// Mirrors `src/shaders/anime_material.wesl`:
/// - `Mix1` R/G/B → `shading_id`, `metallic`, `specular_mask`
/// - `Mix0` R/G/B/A → `ao`, clamped `roughness`, MatCap/Emissive masks
///   (`0.2` threshold) and MatCap layer selector
/// - 5x5 Ramp color from the caller-sampled `ramp_color`
/// - stylized GGX highlight via [`zzz_stylized_ggx`] scaled by
///   `specular_color * specular_intensity`
/// - analytic hair highlight when `material_kind == 2` (Hair)
/// - MatCap multiplied in with `matcap_tint` and the MatCap mask; neutral
///   `[1, 1, 1]` when `has_matcap_array` is false
/// - emissive `base_color * emissive_mask`
pub fn eval_zzz_pixel(input: &ZzzPixelInput) -> ZzzPixelOutput {
    let normal = safe_normalize(input.normal);
    let light_dir = safe_normalize(input.light_dir);
    let view_dir = safe_normalize(input.view_dir);
    let half_raw = [
        light_dir[0] + view_dir[0],
        light_dir[1] + view_dir[1],
        light_dir[2] + view_dir[2],
    ];
    let half_dir = safe_normalize(half_raw);

    let n_dot_l = dot3(normal, light_dir);
    let n_dot_v = dot3(normal, view_dir);
    let n_dot_h = dot3(normal, half_dir);
    let lit_half = half_lambert(n_dot_l);

    let shading_id = zzz_shading_id(input.packed_map_a[0]);
    let level = (lit_half * 5.0).floor().clamp(0.0, 4.0);
    let ramp_u = zzz_ramp_u(lit_half);

    let metallic = saturate(input.packed_map_a[1]);
    let spec_mask = saturate(input.packed_map_a[2]);
    let ao = saturate(input.packed_map_b[0]);
    let roughness = input.packed_map_b[1].max(GGX_MIN_ROUGHNESS);
    let masks = decode_mix0_masks(input.packed_map_b[2]);
    let matcap_mask = masks[0];
    let emissive_mask = masks[1];
    let matcap_layer = matcap_layer_index(input.packed_map_b[3], input.matcap_layers);

    let base = input.base_color;
    let f0 = [
        ZZZ_DIELECTRIC_F0 + (base[0] - ZZZ_DIELECTRIC_F0) * metallic,
        ZZZ_DIELECTRIC_F0 + (base[1] - ZZZ_DIELECTRIC_F0) * metallic,
        ZZZ_DIELECTRIC_F0 + (base[2] - ZZZ_DIELECTRIC_F0) * metallic,
    ];
    let spec_base = [
        input.specular_color[0] * input.specular_intensity,
        input.specular_color[1] * input.specular_intensity,
        input.specular_color[2] * input.specular_intensity,
    ];

    let mut ramp = input.ramp_color;
    if input.material_kind == 1
        && (input.face_shadow_day_tint.is_some() || input.face_shadow_night_tint.is_some())
    {
        ramp = face_shadow_tint_factor(
            input.face_shadow,
            input.face_shadow_day_tint,
            input.face_shadow_night_tint,
            input.day_night_weight,
        );
    }
    let diffuse = [
        base[0] * ramp[0] * ao,
        base[1] * ramp[1] * ao,
        base[2] * ramp[2] * ao,
    ];

    let ggx = zzz_stylized_ggx(n_dot_l, n_dot_v, n_dot_h, roughness, f0, spec_mask);
    let mut specular = [
        ggx[0] * spec_base[0],
        ggx[1] * spec_base[1],
        ggx[2] * spec_base[2],
    ];

    let mut hair_highlight = 0.0;
    if input.material_kind == 2 {
        let tangent = {
            let len_sq = input.tangent[0] * input.tangent[0]
                + input.tangent[1] * input.tangent[1]
                + input.tangent[2] * input.tangent[2];
            if len_sq < 1e-6 {
                fallback_tangent(normal)
            } else {
                safe_normalize(input.tangent)
            }
        };
        hair_highlight = analytic_hair_highlight(
            tangent,
            normal,
            half_dir,
            resolve_hair_shininess(input.hair_shininess),
            0.0,
            spec_mask,
            spec_mask,
        );
        specular = [
            specular[0] + spec_base[0] * hair_highlight,
            specular[1] + spec_base[1] * hair_highlight,
            specular[2] + spec_base[2] * hair_highlight,
        ];
    }

    let matcap_color = [
        input.matcap_sample[0] * input.matcap_tint[0],
        input.matcap_sample[1] * input.matcap_tint[1],
        input.matcap_sample[2] * input.matcap_tint[2],
    ];
    let matcap_factor = if input.has_matcap_array {
        [
            1.0 + (matcap_color[0] - 1.0) * matcap_mask,
            1.0 + (matcap_color[1] - 1.0) * matcap_mask,
            1.0 + (matcap_color[2] - 1.0) * matcap_mask,
        ]
    } else {
        [1.0, 1.0, 1.0]
    };

    let emissive = [
        base[0] * emissive_mask,
        base[1] * emissive_mask,
        base[2] * emissive_mask,
    ];
    let color = [
        (diffuse[0] + specular[0]) * matcap_factor[0] + emissive[0],
        (diffuse[1] + specular[1]) * matcap_factor[1] + emissive[1],
        (diffuse[2] + specular[2]) * matcap_factor[2] + emissive[2],
    ];

    ZzzPixelOutput {
        diffuse,
        specular,
        emissive,
        matcap_factor,
        color,
        ramp_u,
        shading_id,
        level,
        roughness,
        metallic,
        f0,
        matcap_layer,
        matcap_mask,
        emissive_mask,
        hair_highlight,
    }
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

    fn genshin_input() -> GenshinPixelInput {
        GenshinPixelInput {
            base_color: [0.5, 0.4, 0.3],
            packed_map_a: [0.6, 0.8, 0.25, 0.3],
            packed_map_b: [1.0, 1.0, 1.0, 1.0],
            ramp_day: [0.9, 0.7, 0.4],
            ramp_night: [0.2, 0.3, 0.8],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0],
            light_dir: [0.0, 0.0, 1.0],
            view_dir: [0.0, 0.0, 1.0],
            ..Default::default()
        }
    }

    #[test]
    fn eval_genshin_pixel_day_night_weights_blend_linearly() {
        let base = genshin_input();
        let day = eval_genshin_pixel(&GenshinPixelInput {
            day_night_weight: 0.0,
            ..base
        });
        let mid = eval_genshin_pixel(&GenshinPixelInput {
            day_night_weight: 0.5,
            ..base
        });
        let night = eval_genshin_pixel(&GenshinPixelInput {
            day_night_weight: 1.0,
            ..base
        });

        assert_eq!(day.ramp_color, base.ramp_day);
        assert_eq!(night.ramp_color, base.ramp_night);
        approx3(
            mid.ramp_color,
            [0.55, 0.5, 0.6],
            1e-6,
            "day/night 0.5 blend",
        );
        approx3(
            mid.color,
            blend_day_night(day.color, night.color, 0.5),
            1e-6,
            "final color midpoint",
        );
        // Out-of-range weights clamp to day/night.
        let clamped_low = eval_genshin_pixel(&GenshinPixelInput {
            day_night_weight: -2.0,
            ..base
        });
        let clamped_high = eval_genshin_pixel(&GenshinPixelInput {
            day_night_weight: 3.0,
            ..base
        });
        assert_eq!(clamped_low.color, day.color);
        assert_eq!(clamped_high.color, night.color);
        // Day and night output differ and follow distinct day/night row colors.
        assert_ne!(day.color, night.color);
        let day_red_bias = day.color[0] - day.color[2];
        let night_red_bias = night.color[0] - night.color[2];
        assert!(day_red_bias > night_red_bias);
    }

    #[test]
    fn eval_genshin_pixel_body_hair_metal_are_distinguishable() {
        let base = genshin_input();
        let body = eval_genshin_pixel(&GenshinPixelInput {
            material_kind: 0,
            packed_map_b_role: 5,
            ..base
        });
        let metal = eval_genshin_pixel(&GenshinPixelInput {
            material_kind: 3,
            packed_map_b_role: 2,
            packed_map_b: [0.5, 0.25, 0.5, 1.0],
            ..base
        });
        let hair = eval_genshin_pixel(&GenshinPixelInput {
            material_kind: 2,
            packed_map_b_role: 3,
            packed_map_b: [1.0, 0.25, 1.0, 1.0],
            ..base
        });

        // Metal: diffuse * (G * 2), specular * R.
        let expected_metal_diffuse = [
            body.diffuse[0] * 0.5,
            body.diffuse[1] * 0.5,
            body.diffuse[2] * 0.5,
        ];
        approx3(metal.diffuse, expected_metal_diffuse, 1e-6, "metal diffuse");
        approx3(
            metal.specular,
            [
                body.specular[0] * 0.5,
                body.specular[1] * 0.5,
                body.specular[2] * 0.5,
            ],
            1e-6,
            "metal specular",
        );
        assert_eq!(metal.hair_highlight, 0.0);

        // Hair: diffuse unchanged, analytic highlight adds specular energy.
        assert_eq!(hair.diffuse, body.diffuse);
        assert!(hair.hair_highlight > 0.0);
        assert!(hair.specular[0] > body.specular[0]);

        assert_ne!(body.color, metal.color);
        assert_ne!(body.color, hair.color);
        assert_ne!(metal.color, hair.color);

        // Branch activation also works via role or kind alone.
        let metal_by_role = eval_genshin_pixel(&GenshinPixelInput {
            material_kind: 0,
            packed_map_b_role: 2,
            packed_map_b: [0.5, 0.25, 0.5, 1.0],
            ..base
        });
        assert_eq!(metal_by_role.diffuse, metal.diffuse);
        let hair_by_role = eval_genshin_pixel(&GenshinPixelInput {
            material_kind: 0,
            packed_map_b_role: 3,
            packed_map_b: [1.0, 0.25, 1.0, 1.0],
            ..base
        });
        assert_eq!(hair_by_role.hair_highlight, hair.hair_highlight);
    }

    #[test]
    fn eval_genshin_pixel_hard_specular_sides_and_no_highlight() {
        // N·H = 1 at light == view == normal: specular fires as long as
        // ILM.B >= 0; grazing angles fall below the threshold.
        let lit = eval_genshin_pixel(&GenshinPixelInput {
            packed_map_a: [1.0, 1.0, 0.25, 0.1],
            ..genshin_input()
        });
        assert_eq!(lit.hard_specular, 1.0);
        approx3(lit.specular, [1.0, 1.0, 1.0], 1e-6, "lit hard specular");

        // N·H = 1 => pow(1, 32) = 1 >= 1 - B for any B >= 0, so B=0 still fires.
        let threshold_zero = eval_genshin_pixel(&GenshinPixelInput {
            packed_map_a: [1.0, 1.0, 0.0, 0.1],
            ..genshin_input()
        });
        assert_eq!(threshold_zero.hard_specular, 1.0);
        assert_eq!(genshin_hard_specular(1.0, GENSHIN_SPEC_SHININESS, 0.0), 1.0);

        // Grazing half-angle side: light at 90 degrees to view on the normal,
        // N·H = cos(45°) = 0.707, pow(0.707, 32) << 1 → no highlight for
        // any sensible positive threshold.
        let no_specular = eval_genshin_pixel(&GenshinPixelInput {
            packed_map_a: [1.0, 1.0, 0.25, 0.1],
            light_dir: [1.0, 0.0, 0.0],
            ..genshin_input()
        });
        assert_eq!(no_specular.hard_specular, 0.0);
        assert_eq!(no_specular.specular, [0.0; 3]);

        // Threshold boundary both sides: N·H = 0.9, shininess 2 → 0.81.
        // threshold 0.2 → 1 - 0.2 = 0.8 <= 0.81 (on); threshold 0.015 →
        // 1 - 0.015 = 0.985 > 0.81 (off).
        assert_eq!(genshin_hard_specular(0.9, 2.0, 0.2), 1.0);
        assert_eq!(genshin_hard_specular(0.9, 2.0, 0.015), 0.0);

        // ILM.R scales the specular multiplier.
        let dim = eval_genshin_pixel(&GenshinPixelInput {
            packed_map_a: [0.25, 1.0, 0.25, 0.1],
            ..genshin_input()
        });
        approx3(dim.specular, [0.25; 3], 1e-6, "ILM.R specular multiplier");
    }

    #[test]
    fn eval_genshin_pixel_ramp_right_end_clamps_and_handles_degenerate_light() {
        // Shadow weight saturates the Ramp U clamp at 0.997.
        let clamped = eval_genshin_pixel(&GenshinPixelInput {
            packed_map_a: [0.5, 1.0, 0.5, 0.9],
            vertex_color: [1.0, 1.0, 1.0, 1.0],
            light_dir: [0.0, 0.0, 1.0],
            ramp_shadow_range: 0.5,
            ..genshin_input()
        });
        assert_eq!(clamped.ramp_u, RAMP_U_MAX);
        assert_eq!(clamped.zone, 4.0);

        // Smallest valid shadow range still clamps rather than exceeding 0.997.
        let clamped_small_range = eval_genshin_pixel(&GenshinPixelInput {
            ramp_shadow_range: 0.0031,
            ..genshin_input()
        });
        assert_eq!(clamped_small_range.ramp_u, RAMP_U_MAX);

        // Vertex color fallback 1.0 and zero/degenerate light direction stay finite.
        let no_light = eval_genshin_pixel(&GenshinPixelInput {
            light_dir: [0.0, 0.0, 0.0],
            vertex_color: [1.0, 1.0, 1.0, 1.0],
            ..genshin_input()
        });
        assert!(no_light.ramp_u.is_finite());
        assert!(no_light.color.iter().all(|c| c.is_finite()));
        // Degenerate normal/view stay finite too.
        let degenerate = eval_genshin_pixel(&GenshinPixelInput {
            normal: [0.0, 0.0, 0.0],
            view_dir: [0.0, 0.0, 0.0],
            ..genshin_input()
        });
        assert!(degenerate.color.iter().all(|c| c.is_finite()));
    }

    fn zzz_input() -> ZzzPixelInput {
        ZzzPixelInput {
            base_color: [0.5, 0.4, 0.3],
            packed_map_a: [77.0 / 255.0, 0.0, 0.5, 1.0],
            packed_map_b: [1.0, 0.5, 0.0, 0.0],
            ramp_color: [0.9, 0.8, 0.7],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0],
            light_dir: [0.0, 0.0, 1.0],
            view_dir: [0.0, 0.0, 1.0],
            ..Default::default()
        }
    }

    #[test]
    fn eval_zzz_pixel_mix0_b_threshold_bytes() {
        let byte = |v: u8| f32::from(v) / 255.0;

        // 50/255 < 0.2 → MatCap branch (mask 1), Emissive 0.
        let below = eval_zzz_pixel(&ZzzPixelInput {
            packed_map_b: [1.0, 0.5, byte(50), 0.0],
            matcap_sample: [0.5, 0.25, 0.75],
            has_matcap_array: true,
            ..zzz_input()
        });
        assert_eq!(below.matcap_mask, 1.0);
        assert_eq!(below.emissive_mask, 0.0);
        assert_eq!(below.emissive, [0.0; 3]);
        assert_eq!(below.matcap_factor, [0.5, 0.25, 0.75]);

        // 51/255 == 0.2 exact → both masks zero, neutral MatCap factor.
        let boundary = eval_zzz_pixel(&ZzzPixelInput {
            packed_map_b: [1.0, 0.5, byte(51), 0.0],
            matcap_sample: [0.5, 0.25, 0.75],
            has_matcap_array: true,
            ..zzz_input()
        });
        assert_eq!(boundary.matcap_mask, 0.0);
        assert_eq!(boundary.emissive_mask, 0.0);
        assert_eq!(boundary.matcap_factor, [1.0; 3]);
        assert_eq!(boundary.emissive, [0.0; 3]);

        // 52/255 > 0.2 → Emissive branch, MatCap 0.
        let above = eval_zzz_pixel(&ZzzPixelInput {
            packed_map_b: [1.0, 0.5, byte(52), 0.0],
            matcap_sample: [0.5, 0.25, 0.75],
            has_matcap_array: true,
            ..zzz_input()
        });
        assert_eq!(above.matcap_mask, 0.0);
        approx(
            above.emissive_mask,
            (byte(52) - 0.2) * 1.25,
            1e-6,
            "52/255 emissive mask",
        );
        approx3(
            above.emissive,
            [
                0.5 * above.emissive_mask,
                0.4 * above.emissive_mask,
                0.3 * above.emissive_mask,
            ],
            1e-6,
            "emissive = mask * base_color",
        );
        // Threshold transition from 51 → 52 stays continuous (small step).
        assert!((above.color[0] - boundary.color[0]).abs() < 0.01);
    }

    #[test]
    fn eval_zzz_pixel_matcap_layers_zero_through_three() {
        let expected_layers = [
            (0.0, 0u32),
            (32.0 / 255.0, 1),
            (64.0 / 255.0, 2),
            (96.0 / 255.0, 3),
        ];
        for (selector_a, expected_layer) in expected_layers {
            let output = eval_zzz_pixel(&ZzzPixelInput {
                packed_map_b: [1.0, 0.5, 50.0 / 255.0, selector_a],
                matcap_sample: [0.25, 0.5, 0.75],
                has_matcap_array: true,
                ..zzz_input()
            });
            assert_eq!(output.matcap_layer, expected_layer);
            assert_eq!(output.matcap_mask, 1.0);
            approx3(
                output.matcap_factor,
                [0.25, 0.5, 0.75],
                1e-6,
                "matcap sample * tint",
            );
        }
        // Layer selection clamps at matcap_layers - 1.
        let clamped = eval_zzz_pixel(&ZzzPixelInput {
            packed_map_b: [1.0, 0.5, 50.0 / 255.0, 96.0 / 255.0],
            matcap_layers: 2,
            matcap_sample: [0.25, 0.5, 0.75],
            has_matcap_array: true,
            ..zzz_input()
        });
        assert_eq!(clamped.matcap_layer, 1);

        // Without HAS_MATCAP_ARRAY the fallback factor is neutral [1, 1, 1].
        let fallback = eval_zzz_pixel(&ZzzPixelInput {
            packed_map_b: [1.0, 0.5, 50.0 / 255.0, 96.0 / 255.0],
            matcap_sample: [0.25, 0.5, 0.75],
            has_matcap_array: false,
            ..zzz_input()
        });
        assert_eq!(fallback.matcap_factor, [1.0; 3]);
        assert_eq!(fallback.matcap_layer, 3);

        // Tinted MatCap scales linearly with the tint.
        let tinted = eval_zzz_pixel(&ZzzPixelInput {
            packed_map_b: [1.0, 0.5, 50.0 / 255.0, 0.0],
            matcap_tint: [0.5, 2.0, 1.0],
            matcap_sample: [0.25, 0.5, 0.75],
            has_matcap_array: true,
            ..zzz_input()
        });
        approx3(
            tinted.matcap_factor,
            [0.125, 1.0, 0.75],
            1e-6,
            "matcap tint",
        );
    }

    #[test]
    fn eval_zzz_pixel_body_hair_metal_are_distinguishable() {
        let base = zzz_input();
        let body = eval_zzz_pixel(&ZzzPixelInput {
            material_kind: 0,
            packed_map_a: [77.0 / 255.0, 0.0, 0.5, 1.0],
            ..base
        });
        let hair = eval_zzz_pixel(&ZzzPixelInput {
            material_kind: 2,
            packed_map_a: [77.0 / 255.0, 0.0, 0.5, 1.0],
            ..base
        });
        let metal = eval_zzz_pixel(&ZzzPixelInput {
            material_kind: 3,
            packed_map_a: [77.0 / 255.0, 1.0, 0.5, 1.0],
            ..base
        });

        // Hair keeps diffuse but adds the analytic highlight on top of GGX.
        assert_eq!(hair.diffuse, body.diffuse);
        assert!(hair.hair_highlight > 0.0);
        assert!(hair.specular[0] > body.specular[0]);
        assert_eq!(body.hair_highlight, 0.0);

        // Metal keeps the same diffuse/GGX pipeline with F0 = base color.
        approx(metal.metallic, 1.0, 1e-6, "metal metallic");
        approx3(metal.f0, base.base_color, 1e-6, "metal F0");
        approx3(body.f0, [ZZZ_DIELECTRIC_F0; 3], 1e-6, "body F0");
        assert!(metal.specular[0] > body.specular[0]);

        assert_ne!(body.color, hair.color);
        assert_ne!(body.color, metal.color);
        assert_ne!(hair.color, metal.color);
    }

    #[test]
    fn eval_zzz_pixel_clamps_zero_roughness_and_stays_finite() {
        let zero = eval_zzz_pixel(&ZzzPixelInput {
            packed_map_b: [1.0, 0.0, 0.0, 0.0],
            ..zzz_input()
        });
        let clamped = eval_zzz_pixel(&ZzzPixelInput {
            packed_map_b: [1.0, GGX_MIN_ROUGHNESS, 0.0, 0.0],
            ..zzz_input()
        });
        assert_eq!(zero.roughness, GGX_MIN_ROUGHNESS);
        assert!(zero.color.iter().all(|c| c.is_finite()));
        assert_eq!(zero.specular, clamped.specular);
        assert_eq!(zero.color, clamped.color);

        // Degenerate light/view/normal stays finite.
        let degenerate = eval_zzz_pixel(&ZzzPixelInput {
            normal: [0.0, 0.0, 0.0],
            light_dir: [0.0, 0.0, 0.0],
            view_dir: [0.0, 0.0, 0.0],
            tangent: [0.0, 0.0, 0.0],
            material_kind: 2,
            ..zzz_input()
        });
        assert!(degenerate.color.iter().all(|c| c.is_finite()));
    }

    #[test]
    fn outline_fov_depth_clamp_and_weight_width_formula() {
        use std::f32::consts::PI;

        // Recover vertical FOV from projection Y scale and round-trip.
        let fov = 60.0_f32 * PI / 180.0;
        let scale = outline_projection_y_scale(fov);
        approx(scale, 1.0 / (fov * 0.5).tan(), 1e-6, "proj y scale");
        approx(scale, 3.0_f32.sqrt(), 1e-5, "60 degree fov scale");
        approx(
            outline_vertical_fov_from_projection_y_scale(scale),
            fov,
            1e-6,
            "fov round trip",
        );
        approx(
            outline_vertical_fov_from_projection_y_scale(1.0),
            PI * 0.5,
            1e-6,
            "90 degree fov",
        );

        // View depth clamp uses positive -view_z and clamps near/far.
        approx(
            outline_clamped_depth(-5.0, 0.25, 40.0),
            5.0,
            1e-6,
            "mid depth",
        );
        approx(
            outline_clamped_depth(-0.05, 0.25, 40.0),
            0.25,
            1e-6,
            "near clamp",
        );
        approx(
            outline_clamped_depth(-100.0, 0.25, 40.0),
            40.0,
            1e-6,
            "far clamp",
        );
        // Reversed depth bounds still behave safely.
        approx(
            outline_clamped_depth(-5.0, 40.0, 0.25),
            5.0,
            1e-6,
            "unsorted depth bounds",
        );

        // A desired 2 px outline at depth 5 projects back to 2 px.
        let viewport_height = 512.0;
        let width_px = 2.0;
        let view_width =
            outline_view_space_width(width_px, -5.0, 0.25, 40.0, viewport_height, scale, 1.0);
        let expected_world = width_px * 2.0 * 5.0 / (viewport_height * scale);
        approx(view_width, expected_world, 1e-6, "view width");
        let projected_pixels = view_width * viewport_height * scale / (2.0 * 5.0);
        approx(projected_pixels, width_px, 1e-5, "constant pixel width");

        // Near and far sides of the depth clamp produce the same pixel width.
        let near_width = outline_view_space_width(3.0, -0.05, 1.0, 10.0, 256.0, scale, 1.0);
        let far_width = outline_view_space_width(3.0, -100.0, 1.0, 10.0, 256.0, scale, 1.0);
        approx(
            near_width,
            3.0 * 2.0 * 1.0 / (256.0 * scale),
            1e-6,
            "near clamped width",
        );
        approx(
            far_width,
            3.0 * 20.0 / (256.0 * scale),
            1e-6,
            "far clamped width",
        );
        approx(
            outline_view_space_width(3.0, -5.0, 1.0, 10.0, 256.0, scale, 0.0),
            0.0,
            0.0,
            "zero vertex weight collapses width",
        );
        approx(
            outline_view_space_width(0.0, -5.0, 1.0, 10.0, 256.0, scale, 1.0),
            0.0,
            0.0,
            "zero pixel width collapses width",
        );
        approx(
            outline_view_space_width(3.0, -5.0, 1.0, 10.0, 256.0, scale, 0.5),
            outline_view_space_width(3.0, -5.0, 1.0, 10.0, 256.0, scale, 1.0) * 0.5,
            1e-6,
            "vertex weight scales width",
        );
    }

    #[test]
    fn outline_weight_channel_resolution_and_vertex_color_weights() {
        use crate::{AnimeOutlineWeightChannel as Channel, AnimePreset};

        assert_eq!(
            resolve_outline_weight_channel(AnimePreset::GenshinClassic, Channel::Auto),
            Channel::VertexColorAlpha
        );
        assert_eq!(
            resolve_outline_weight_channel(AnimePreset::ZzzHybridPbr, Channel::Auto),
            Channel::VertexColorRed
        );
        assert_eq!(
            resolve_outline_weight_channel(AnimePreset::GenshinClassic, Channel::VertexColorRed),
            Channel::VertexColorRed,
            "explicit channel overrides Auto"
        );
        assert_eq!(
            resolve_outline_weight_channel(AnimePreset::ZzzHybridPbr, Channel::VertexColorAlpha),
            Channel::VertexColorAlpha
        );
        assert_eq!(outline_weight_channel_code(Channel::VertexColorAlpha), 0);
        assert_eq!(outline_weight_channel_code(Channel::VertexColorRed), 1);

        // Alpha and red channels are independent.
        let color = [0.25, 0.5, 0.75, 1.0];
        approx(
            outline_weight_from_vertex_color(AnimePreset::GenshinClassic, Channel::Auto, color),
            1.0,
            1e-6,
            "genshin auto reads alpha",
        );
        approx(
            outline_weight_from_vertex_color(AnimePreset::ZzzHybridPbr, Channel::Auto, color),
            0.25,
            1e-6,
            "zzz auto reads red",
        );
        approx(
            outline_weight_from_vertex_color(
                AnimePreset::ZzzHybridPbr,
                Channel::VertexColorAlpha,
                color,
            ),
            1.0,
            1e-6,
            "explicit alpha override",
        );
        approx(
            outline_weight_from_vertex_color(
                AnimePreset::GenshinClassic,
                Channel::VertexColorRed,
                color,
            ),
            0.25,
            1e-6,
            "explicit red override",
        );
        // Zero selected channel disables the outline; out-of-range clamps.
        assert_eq!(
            outline_weight_from_vertex_color(
                AnimePreset::GenshinClassic,
                Channel::Auto,
                [1.0, 1.0, 1.0, 0.0]
            ),
            0.0
        );
        assert_eq!(
            outline_weight_from_vertex_color(
                AnimePreset::ZzzHybridPbr,
                Channel::Auto,
                [0.0, 1.0, 1.0, 1.0]
            ),
            0.0
        );
        assert_eq!(
            outline_weight_from_vertex_color(
                AnimePreset::GenshinClassic,
                Channel::Auto,
                [0.0, 0.0, 0.0, 2.0]
            ),
            1.0
        );
    }

    #[test]
    fn genshin_outline_palette_uses_five_lightmap_a_zones() {
        assert_eq!(GENSHIN_OUTLINE_PALETTE.len(), 5);
        let centers = [0.1, 0.3, 0.5, 0.7, 0.9];
        for (zone, center) in centers.into_iter().enumerate() {
            let color = genshin_outline_color([1.0, 1.0, 1.0, center]);
            assert_eq!(color, GENSHIN_OUTLINE_PALETTE[zone]);
        }
        // Floor(A * 5) boundaries and clamping.
        assert_eq!(
            genshin_outline_color([0.0; 4])[0],
            GENSHIN_OUTLINE_PALETTE[0][0]
        );
        assert_eq!(
            genshin_outline_color([0.0, 0.0, 0.0, 0.2]),
            GENSHIN_OUTLINE_PALETTE[1]
        );
        assert_eq!(
            genshin_outline_color([0.0, 0.0, 0.0, 1.0]),
            GENSHIN_OUTLINE_PALETTE[4]
        );
        // Swizzle applies before the zone lookup (channel A remapped).
        let swizzle = ChannelSwizzle::new(
            SwizzleChannel::A,
            SwizzleChannel::G,
            SwizzleChannel::B,
            SwizzleChannel::R,
        );
        let swizzled = apply_swizzle([0.9, 0.0, 0.0, 0.0], swizzle.to_uniform());
        assert_eq!(
            genshin_outline_color(swizzled),
            GENSHIN_OUTLINE_PALETTE[4],
            "swizzled A = source R = 0.9 selects zone 4"
        );
    }

    #[test]
    fn zzz_outline_dynamic_hsv_darkening_differs_by_metallic_and_lighting() {
        let base = [0.8, 0.3, 0.2];

        let backlit = zzz_outline_color(base, 0.0, -1.0);
        let mid = zzz_outline_color(base, 0.0, 0.0);
        let lit = zzz_outline_color(base, 0.0, 1.0);
        // Lit outline is brighter than backlit; hue is preserved.
        assert!(lit[0] > mid[0] && mid[0] > backlit[0]);
        let base_hsv = rgb_to_hsv(base);
        for (color, n_dot_l) in [(backlit, -1.0), (mid, 0.0), (lit, 1.0)] {
            let hsv = rgb_to_hsv(color);
            approx(hsv[0], base_hsv[0], 1e-5, "hue preserved");
            let expected_v = base_hsv[2]
                * ZZZ_OUTLINE_VALUE_SCALE
                * (ZZZ_OUTLINE_BACKLIGHT_FACTOR + ZZZ_OUTLINE_LIT_FACTOR * half_lambert(n_dot_l));
            approx(hsv[2], expected_v, 1e-5, "value formula");
        }

        // Metallic lowers value and raises saturation.
        let nonmetal_lit = zzz_outline_color(base, 0.0, 1.0);
        let metal_lit = zzz_outline_color(base, 1.0, 1.0);
        let nonmetal_hsv = rgb_to_hsv(nonmetal_lit);
        let metal_hsv = rgb_to_hsv(metal_lit);
        assert!(
            metal_hsv[2] < nonmetal_hsv[2],
            "metallic outline must be darker"
        );
        assert!(
            metal_hsv[1] > nonmetal_hsv[1],
            "metallic outline must be more saturated"
        );
        approx(
            metal_hsv[1],
            saturate(base_hsv[1] * (1.0 + ZZZ_OUTLINE_METALLIC_SATURATION_GAIN)),
            1e-5,
            "metallic saturation",
        );
        approx(
            metal_hsv[2],
            base_hsv[2] * (ZZZ_OUTLINE_VALUE_SCALE - ZZZ_OUTLINE_METALLIC_VALUE_REDUCTION),
            1e-5,
            "metallic value",
        );

        // Metallic backlit vs lit still differs.
        let metal_backlit = zzz_outline_color(base, 1.0, -1.0);
        assert!(metal_lit[0] > metal_backlit[0]);
        // Grayscale input stays gray (zero saturation) and finite.
        let gray = zzz_outline_color([0.5, 0.5, 0.5], 0.0, 0.0);
        approx(gray[0], gray[1], 1e-6, "gray r=g");
        approx(gray[1], gray[2], 1e-6, "gray g=b");
        assert!(gray.iter().all(|c| c.is_finite() && *c <= 1.0));
    }

    #[test]
    fn resolve_hair_shininess_defaults_and_clamps() {
        assert_eq!(resolve_hair_shininess(16.0), 16.0);
        assert_eq!(resolve_hair_shininess(5.4), 5.4);
        assert_eq!(resolve_hair_shininess(0.25), 1.0);
        assert_eq!(resolve_hair_shininess(0.0), GENSHIN_HAIR_SHININESS);
        assert_eq!(resolve_hair_shininess(-2.0), GENSHIN_HAIR_SHININESS);
        assert_eq!(resolve_hair_shininess(f32::NAN), GENSHIN_HAIR_SHININESS);
        assert_eq!(
            resolve_hair_shininess(f32::INFINITY),
            GENSHIN_HAIR_SHININESS
        );
    }

    #[test]
    fn lower_hair_shininess_produces_a_wider_softer_highlight() {
        let tangent = [1.0, 0.0, 0.0];
        let normal = [0.0, 0.0, 1.0];
        let half_dir = safe_normalize([1.0, 0.0, 1.0]);
        let wide = analytic_hair_highlight(tangent, normal, half_dir, 5.4, 0.0, 1.0, 0.0);
        let narrow = analytic_hair_highlight(tangent, normal, half_dir, 16.0, 0.0, 1.0, 0.0);
        assert!(
            wide > narrow && wide > 0.0,
            "SP Shininess 5.4 must be wider than 16.0: wide={wide} narrow={narrow}"
        );

        // Monotonic decrease as exponent increases across the angular profile.
        let mut previous = f32::INFINITY;
        for exponent in [2.0_f32, 5.4, 10.0, 16.0, 32.0] {
            let value = analytic_hair_highlight(tangent, normal, half_dir, exponent, 0.0, 1.0, 0.0);
            assert!(value < previous, "highlight must shrink with exponent");
            previous = value;
        }

        // eval_genshin_pixel routes config.hair_shininess (with <=0 fallback).
        let make_input = |hair_shininess: f32| GenshinPixelInput {
            material_kind: 2,
            packed_map_b_role: 3,
            packed_map_b: [1.0, 0.5, 0.5, 1.0],
            tangent,
            normal,
            light_dir: safe_normalize([1.0, 0.0, 1.0]),
            view_dir: [0.0, 0.0, 1.0],
            hair_shininess,
            ..Default::default()
        };
        let wide_out = eval_genshin_pixel(&make_input(5.4));
        let narrow_out = eval_genshin_pixel(&make_input(16.0));
        let fallback_out = eval_genshin_pixel(&make_input(0.0));
        let default_out = eval_genshin_pixel(&GenshinPixelInput {
            material_kind: 2,
            packed_map_b_role: 3,
            packed_map_b: [1.0, 0.5, 0.5, 1.0],
            tangent,
            normal,
            light_dir: safe_normalize([1.0, 0.0, 1.0]),
            view_dir: [0.0, 0.0, 1.0],
            ..Default::default()
        });
        assert!(wide_out.hair_highlight > narrow_out.hair_highlight);
        assert_eq!(fallback_out.hair_highlight, narrow_out.hair_highlight);
        assert_eq!(default_out.hair_highlight, narrow_out.hair_highlight);

        // ZZZ hair branch also uses the uniform exponent.
        let zzz_input = |hair_shininess: f32| ZzzPixelInput {
            material_kind: 2,
            packed_map_a: [0.1, 0.0, 1.0, 1.0],
            tangent,
            normal,
            light_dir: safe_normalize([1.0, 0.0, 1.0]),
            view_dir: [0.0, 0.0, 1.0],
            hair_shininess,
            ..Default::default()
        };
        assert!(
            eval_zzz_pixel(&zzz_input(5.4)).hair_highlight
                > eval_zzz_pixel(&zzz_input(16.0)).hair_highlight
        );
        assert_eq!(
            eval_zzz_pixel(&zzz_input(0.0)).hair_highlight,
            eval_zzz_pixel(&zzz_input(16.0)).hair_highlight
        );
    }

    #[test]
    fn face_shadow_tint_factor_and_genshin_eval_follow_contract() {
        let day = [0.9765, 0.8027, 0.8027];
        let night = [0.9118, 0.7844, 0.7844];
        assert_eq!(face_shadow_tint_factor(0.5, None, None, 0.5), [1.0; 3]);
        // FaceSDF lit (0) -> white; shadow (1) -> blended tint.
        assert_eq!(
            face_shadow_tint_factor(0.0, Some(day), Some(night), 0.0),
            [1.0; 3]
        );
        assert_eq!(
            face_shadow_tint_factor(1.0, Some(day), Some(night), 0.0),
            day
        );
        assert_eq!(
            face_shadow_tint_factor(1.0, Some(day), Some(night), 1.0),
            night
        );
        approx3(
            face_shadow_tint_factor(1.0, Some(day), Some(night), 0.5),
            [
                (day[0] + night[0]) * 0.5,
                (day[1] + night[1]) * 0.5,
                (day[2] + night[2]) * 0.5,
            ],
            1e-6,
            "day/night tint midpoint",
        );
        // Soft interpolation between white and tint by FaceSDF factor.
        approx3(
            face_shadow_tint_factor(0.5, Some(day), Some(night), 0.0),
            [
                1.0 + (day[0] - 1.0) * 0.5,
                1.0 + (day[1] - 1.0) * 0.5,
                1.0 + (day[2] - 1.0) * 0.5,
            ],
            1e-6,
            "half shadow factor",
        );
        // Single-sided tint leaves the unset side white.
        assert_eq!(face_shadow_tint_factor(1.0, Some(day), None, 1.0), [1.0; 3]);
        assert_eq!(face_shadow_tint_factor(1.0, Some(day), None, 0.0), day);

        // Default None keeps the old ramp_lut color path untouched.
        let base = GenshinPixelInput {
            material_kind: 1,
            packed_map_b_role: 1,
            base_color: [0.8, 0.7, 0.6],
            ramp_day: [0.9, 0.8, 0.7],
            ramp_night: [0.7, 0.6, 0.5],
            day_night_weight: 0.25,
            ..Default::default()
        };
        let old = eval_genshin_pixel(&base);
        assert_eq!(
            old.ramp_color,
            blend_day_night(base.ramp_day, base.ramp_night, 0.25)
        );
        approx3(
            old.diffuse,
            [
                base.base_color[0] * old.ramp_color[0],
                base.base_color[1] * old.ramp_color[1],
                base.base_color[2] * old.ramp_color[2],
            ],
            1e-6,
            "default None diffuse uses ramp color",
        );

        // Enabled tint overrides only Face materials, preserving base_color.
        let mut tinted = base;
        tinted.face_shadow = 0.75;
        tinted.face_shadow_day_tint = Some(day);
        tinted.face_shadow_night_tint = Some(night);
        let out = eval_genshin_pixel(&tinted);
        let expected_factor = face_shadow_tint_factor(0.75, Some(day), Some(night), 0.25);
        approx3(out.ramp_color, expected_factor, 1e-6, "tinted ramp color");
        approx3(
            out.diffuse,
            [
                base.base_color[0] * expected_factor[0],
                base.base_color[1] * expected_factor[1],
                base.base_color[2] * expected_factor[2],
            ],
            1e-6,
            "tinted diffuse",
        );

        let mut body = tinted;
        body.material_kind = 0;
        let body_out = eval_genshin_pixel(&body);
        assert_eq!(
            body_out.ramp_color,
            blend_day_night(body.ramp_day, body.ramp_night, 0.25),
            "non-Face material must ignore face shadow tints"
        );

        // ZZZ Face tint path uses the same helper and day/night weight.
        let zzz = ZzzPixelInput {
            material_kind: 1,
            base_color: [0.5, 0.6, 0.7],
            ramp_color: [0.9, 0.8, 0.7],
            face_shadow: 1.0,
            day_night_weight: 1.0,
            face_shadow_day_tint: Some(day),
            face_shadow_night_tint: Some(night),
            ..Default::default()
        };
        let zzz_out = eval_zzz_pixel(&zzz);
        approx3(
            zzz_out.diffuse,
            [
                zzz.base_color[0] * night[0],
                zzz.base_color[1] * night[1],
                zzz.base_color[2] * night[2],
            ],
            1e-6,
            "zzz tinted diffuse",
        );
    }

    #[test]
    fn zzz_normal_map_neutral_is_identity_and_tilt_changes_shading() {
        let neutral_sample = [128.0 / 255.0, 128.0 / 255.0, 1.0];
        assert_eq!(
            zzz_decode_normal_sample(neutral_sample),
            [0.0, 0.0, 1.0],
            "[128,128,255] must decode exactly to (0,0,1)"
        );
        let tangent = [1.0, 0.0, 0.0];
        let normal = [0.0, 0.0, 1.0];
        assert_eq!(
            zzz_apply_normal_map(normal, tangent, 1.0, neutral_sample),
            [0.0, 0.0, 1.0],
            "neutral normal map must keep the vertex normal unchanged"
        );
        // Missing tangents fall back safely to a deterministic TBN.
        let fallback = zzz_apply_normal_map(normal, [0.0, 0.0, 0.0], 1.0, [0.75, 0.5, 0.8]);
        assert!(
            (fallback[0].powi(2) + fallback[1].powi(2) + fallback[2].powi(2) - 1.0).abs() < 1e-4
        );

        // A tilted map (x > 0) bends the normal and changes ZZZ shading under
        // side lighting relative to the untilted normal.
        let tilted_sample = [0.8, 0.5, 0.8];
        let tilted = zzz_apply_normal_map(normal, tangent, 1.0, tilted_sample);
        assert!(
            tilted[0] > 0.3,
            "tilted map must bend normal toward +X: {tilted:?}"
        );

        let make_input = |n: [f32; 3]| ZzzPixelInput {
            material_kind: 2,
            normal: n,
            tangent,
            light_dir: safe_normalize([1.0, 0.0, 0.2]),
            view_dir: [0.0, 0.0, 1.0],
            packed_map_a: [0.1, 0.0, 1.0, 1.0],
            ..Default::default()
        };
        let old = eval_zzz_pixel(&make_input(normal));
        let mapped = eval_zzz_pixel(&make_input(tilted));
        let delta = (0..3)
            .map(|c| (old.color[c] - mapped.color[c]).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            delta > 0.05,
            "tilted normal map must visibly change ZZZ shading: old={:?} mapped={:?}",
            old.color,
            mapped.color
        );
    }
}
