// Common shading math shared by both presets (MAT-03).
//
// CPU reference mirror: `src/material/shading_ref.rs`. Every function here has
// a formula-equivalent Rust counterpart used by the MAT-04..FACE/POST pixel
// comparison tests; keep both files in sync when changing formulas.

const PI: f32 = 3.141592653589793;
const GGX_MIN_ROUGHNESS: f32 = 0.04;

// Clamp to [0, 1].
fn saturate(x: f32) -> f32 {
    return clamp(x, 0.0, 1.0);
}

// Normalize a vector, returning zero instead of NaN for degenerate input.
fn safe_normalize(v: vec3<f32>) -> vec3<f32> {
    let len = length(v);
    if len <= 1e-6 {
        return vec3<f32>(0.0);
    }
    return v / len;
}

// Channel selector encoding matches `ChannelSwizzle::to_uniform`:
// 0=R, 1=G, 2=B, 3=A, 4=One, 5=Zero (unknown selectors behave as Zero).
fn swizzle_channel(texel: vec4<f32>, selector: u32) -> f32 {
    if selector == 0u {
        return texel.r;
    }
    if selector == 1u {
        return texel.g;
    }
    if selector == 2u {
        return texel.b;
    }
    if selector == 3u {
        return texel.a;
    }
    if selector == 4u {
        return 1.0;
    }
    return 0.0;
}

// Apply a packed four-channel `ChannelSwizzle` (r, g, b, a selectors).
fn apply_swizzle(texel: vec4<f32>, swizzle: vec4<u32>) -> vec4<f32> {
    return vec4<f32>(
        swizzle_channel(texel, swizzle.x),
        swizzle_channel(texel, swizzle.y),
        swizzle_channel(texel, swizzle.z),
        swizzle_channel(texel, swizzle.w),
    );
}

// Half-Lambert term: NdotL mapped from [-1, 1] to [0, 1].
fn half_lambert(n_dot_l: f32) -> f32 {
    return saturate(n_dot_l * 0.5 + 0.5);
}

// Decode ZZZ `Mix0.B` (docs/asset_spec.md §3.7).
//
// Returns vec2(matcap_mask, emissive_mask). `B = 0.2` takes the `>= 0.2`
// branch so both masks are zero at the boundary.
fn decode_mix0_masks(mix0_b: f32) -> vec2<f32> {
    if mix0_b < 0.2 {
        return vec2<f32>(saturate(mix0_b * 5.1), 0.0);
    }
    return vec2<f32>(0.0, saturate((mix0_b - 0.2) * 1.25));
}

// ZZZ MatCap layer selector: min(floor(A * 8.0), matcap_layers - 1).
// `matcap_layers` is clamped to at least 1 so layer 0 is always safe.
fn matcap_layer_index(mix0_a: f32, matcap_layers: u32) -> u32 {
    let layers = max(matcap_layers, 1u);
    let raw = floor(saturate(mix0_a) * 8.0);
    return u32(min(raw, f32(layers - 1u)));
}

// Schlick Fresnel with `f0` specular reflectance at normal incidence.
fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    let factor = pow(1.0 - saturate(cos_theta), 5.0);
    return f0 + (vec3<f32>(1.0) - f0) * factor;
}

// Trowbridge-Reitz GGX normal distribution function.
// Roughness is clamped to at least `GGX_MIN_ROUGHNESS` to avoid singularity.
fn ggx_ndf(n_dot_h: f32, roughness: f32) -> f32 {
    let r = max(roughness, GGX_MIN_ROUGHNESS);
    let alpha = r * r;
    let a2 = alpha * alpha;
    let nh = saturate(n_dot_h);
    let denom = nh * nh * (a2 - 1.0) + 1.0;
    return a2 / (PI * denom * denom);
}

// Smith height-correlated GGX visibility term, already divided by
// 4 * NdotL * NdotV for direct-light BRDF use.
fn ggx_visibility(n_dot_l: f32, n_dot_v: f32, roughness: f32) -> f32 {
    let r = max(roughness, GGX_MIN_ROUGHNESS);
    let alpha = r * r;
    let a2 = alpha * alpha;
    let nl = max(n_dot_l, 0.0);
    let nv = max(n_dot_v, 0.0);
    let denom = nl * sqrt(nv * nv * (1.0 - a2) + a2) +
        nv * sqrt(nl * nl * (1.0 - a2) + a2);
    return 0.5 / max(denom, 1e-6);
}

// Normalized RGB to HSV: h in [0, 1], s in [0, 1], v in [0, 1].
// Grayscale and black inputs map to h = 0, s = 0.
fn rgb_to_hsv(rgb: vec3<f32>) -> vec3<f32> {
    let r = rgb.r;
    let g = rgb.g;
    let b = rgb.b;
    let maxc = max(r, max(g, b));
    let minc = min(r, min(g, b));
    let delta = maxc - minc;

    var h = 0.0;
    if delta > 0.0 {
        if maxc == r {
            h = (g - b) / delta;
            if h < 0.0 {
                h = h + 6.0;
            }
        } else if maxc == g {
            h = (b - r) / delta + 2.0;
        } else {
            h = (r - g) / delta + 4.0;
        }
        h = h / 6.0;
    }

    var s = 0.0;
    if maxc > 0.0 {
        s = delta / maxc;
    }
    return vec3<f32>(h, s, maxc);
}

// Normalized HSV (h in [0, 1], s/v in [0, 1]) to RGB.
// Hue wraps around [0, 1); s and v are saturated for safety.
fn hsv_to_rgb(hsv: vec3<f32>) -> vec3<f32> {
    let h = hsv.x - floor(hsv.x);
    let s = saturate(hsv.y);
    let v = saturate(hsv.z);
    let h6 = h * 6.0;
    let i = floor(h6);
    let f = h6 - i;
    let sector = u32(i);
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    if sector == 0u {
        return vec3<f32>(v, t, p);
    }
    if sector == 1u {
        return vec3<f32>(q, v, p);
    }
    if sector == 2u {
        return vec3<f32>(p, v, t);
    }
    if sector == 3u {
        return vec3<f32>(p, q, v);
    }
    if sector == 4u {
        return vec3<f32>(t, p, v);
    }
    return vec3<f32>(v, p, q);
}

// HDR linear input to ARRI LogC normalized value in [0, 1].
fn linear_to_logc(x: f32) -> f32 {
    return clamp(0.386036 + 0.0734998 * log2(5.5555558 * x + 0.047996), 0.0, 1.0);
}
