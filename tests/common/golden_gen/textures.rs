//! Deterministic synthetic golden textures.
//!
//! Every pixel is produced from fixed integer formulas and a fixed-seed
//! xorshift32 PRNG (`SEED = 0x474F4C44`). No external images, game assets,
//! timestamps, locale or floating-point transcendental functions are used, so
//! output is byte-identical across repeated runs and platforms.

use super::png::{encode_gray16, encode_rgba8};

/// Fixed PRNG seed from the asset spec (`0x474F4C44`, ASCII "GOLD").
pub const SEED: u32 = 0x474F_4C44;

pub const ZONE_BYTES: [u8; 5] = [26, 77, 128, 179, 230];
pub const SHADING_ID_BYTES: [u8; 5] = ZONE_BYTES;
pub const MIX0_THRESHOLD_BYTES: [u8; 3] = [50, 51, 52];
pub const MIX0_LAYER3_A: u8 = 96;
pub const MATCAP_COUNT: usize = 4;

#[allow(clippy::enum_variant_names)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetaTemplate {
    /// Strict Linear + ClampToEdge + Nearest mip filter + lod_max_clamp 0.0 (no mipmaps).
    StrictLinearClamp,
    /// Linear + ClampToEdge + Linear mip filter + lod_max_clamp 32.0 (mipmaps allowed in production, golden meta still single-level PNG).
    LinearClamp,
    /// sRGB + ClampToEdge + Linear mip filter + lod_max_clamp 32.0.
    SrgbClamp,
}

impl MetaTemplate {
    pub const fn is_srgb(self) -> bool {
        matches!(self, Self::SrgbClamp)
    }

    pub const fn mipmap_filter(self) -> &'static str {
        match self {
            Self::StrictLinearClamp => "nearest",
            Self::LinearClamp | Self::SrgbClamp => "linear",
        }
    }

    pub const fn meta_mipmap_filter(self) -> &'static str {
        match self {
            Self::StrictLinearClamp => "Nearest",
            Self::LinearClamp | Self::SrgbClamp => "Linear",
        }
    }

    pub const fn lod_max_clamp(self) -> &'static str {
        match self {
            Self::StrictLinearClamp => "0.0",
            Self::LinearClamp | Self::SrgbClamp => "32.0",
        }
    }
}

/// One generated PNG texture with manifest/meta metadata and encoded bytes.
#[derive(Clone, Debug)]
pub struct TextureAsset {
    pub id: &'static str,
    /// POSIX path relative to `assets/fixtures/golden/`.
    pub path: &'static str,
    pub role: &'static str,
    pub width: u32,
    pub height: u32,
    pub png_color_type: &'static str,
    pub bit_depth: u8,
    pub channels: u8,
    pub template: MetaTemplate,
    pub expand_grayscale: bool,
    pub bytes: Vec<u8>,
}

impl TextureAsset {
    pub const fn color_space(&self) -> &'static str {
        if self.template.is_srgb() {
            "srgb"
        } else {
            "linear"
        }
    }

    pub const fn address_u(&self) -> &'static str {
        "clamp_to_edge"
    }

    pub const fn address_v(&self) -> &'static str {
        "clamp_to_edge"
    }

    pub const fn mag_filter(&self) -> &'static str {
        "linear"
    }

    pub const fn min_filter(&self) -> &'static str {
        "linear"
    }

    pub const fn mipmap_filter(&self) -> &'static str {
        self.template.mipmap_filter()
    }
}

pub fn generate_textures() -> Vec<TextureAsset> {
    let mut textures = vec![
        make_rgba(
            "base_color",
            "textures/base_color.png",
            "base_color",
            64,
            64,
            MetaTemplate::SrgbClamp,
            gen_base_color(),
        ),
        make_rgba(
            "normal",
            "textures/normal.png",
            "normal",
            64,
            64,
            MetaTemplate::LinearClamp,
            gen_normal(),
        ),
        make_rgba(
            "genshin_ilm",
            "textures/genshin_ilm.png",
            "genshin_ilm",
            64,
            64,
            MetaTemplate::LinearClamp,
            gen_genshin_ilm(),
        ),
        make_rgba(
            "genshin_metal_map",
            "textures/genshin_metal_map.png",
            "genshin_metal_map",
            64,
            64,
            MetaTemplate::LinearClamp,
            gen_genshin_metal_map(),
        ),
        make_rgba(
            "genshin_hair_spec",
            "textures/genshin_hair_spec.png",
            "genshin_hair_spec",
            64,
            64,
            MetaTemplate::LinearClamp,
            gen_genshin_hair_spec(),
        ),
        make_gray16(
            "face_sdf",
            "textures/face_sdf.png",
            "face_sdf",
            64,
            64,
            gen_face_sdf(),
        ),
        make_rgba(
            "genshin_ramp_10row",
            "textures/genshin_ramp_10row.png",
            "genshin_ramp_10row",
            256,
            10,
            MetaTemplate::StrictLinearClamp,
            gen_genshin_ramp(),
        ),
        make_rgba(
            "zzz_mix1",
            "textures/zzz_mix1.png",
            "zzz_mix1",
            64,
            64,
            MetaTemplate::LinearClamp,
            gen_zzz_mix1(),
        ),
        make_rgba(
            "zzz_mix0",
            "textures/zzz_mix0.png",
            "zzz_mix0",
            64,
            64,
            MetaTemplate::LinearClamp,
            gen_zzz_mix0(),
        ),
        make_rgba(
            "zzz_ramp_5x5",
            "textures/zzz_ramp_5x5.png",
            "zzz_ramp_5x5",
            256,
            25,
            MetaTemplate::StrictLinearClamp,
            gen_zzz_ramp(),
        ),
    ];

    for layer in 0..MATCAP_COUNT {
        let id: &'static str = match layer {
            0 => "matcap_layer_00",
            1 => "matcap_layer_01",
            2 => "matcap_layer_02",
            _ => "matcap_layer_03",
        };
        let path: &'static str = match layer {
            0 => "textures/matcap/layer_00.png",
            1 => "textures/matcap/layer_01.png",
            2 => "textures/matcap/layer_02.png",
            _ => "textures/matcap/layer_03.png",
        };
        textures.push(make_rgba(
            id,
            path,
            "matcap_layer",
            64,
            64,
            MetaTemplate::StrictLinearClamp,
            gen_matcap_layer(layer),
        ));
    }

    textures
}

fn make_rgba(
    id: &'static str,
    path: &'static str,
    role: &'static str,
    width: u32,
    height: u32,
    template: MetaTemplate,
    pixels: Vec<u8>,
) -> TextureAsset {
    let bytes = encode_rgba8(width, height, &pixels);
    TextureAsset {
        id,
        path,
        role,
        width,
        height,
        png_color_type: "rgba8",
        bit_depth: 8,
        channels: 4,
        template,
        expand_grayscale: true,
        bytes,
    }
}

fn make_gray16(
    id: &'static str,
    path: &'static str,
    role: &'static str,
    width: u32,
    height: u32,
    samples: Vec<u16>,
) -> TextureAsset {
    let bytes = encode_gray16(width, height, &samples);
    TextureAsset {
        id,
        path,
        role,
        width,
        height,
        png_color_type: "gray16",
        bit_depth: 16,
        channels: 1,
        template: MetaTemplate::StrictLinearClamp,
        expand_grayscale: false,
        bytes,
    }
}

struct XorShift32 {
    state: u32,
}

impl XorShift32 {
    fn new(seed: u32) -> Self {
        assert!(seed != 0, "xorshift32 seed must be non-zero");
        Self { state: seed }
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        x
    }
}

fn round_div_i64(num: i64, den: i64) -> i64 {
    if num >= 0 {
        (num + den / 2) / den
    } else {
        (num - den / 2) / den
    }
}

fn lerp_u8(a: u8, b: u8, num: u32, den: u32) -> u8 {
    let value = i64::from(a)
        + round_div_i64(
            (i64::from(b) - i64::from(a)) * i64::from(num),
            i64::from(den),
        );
    value.clamp(0, 255) as u8
}

fn gen_base_color() -> Vec<u8> {
    let width = 64usize;
    let height = 64usize;
    let mut pixels = vec![0u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let rgb: [u8; 3] = if x < 32 && y < 32 {
                // Skin-tone quadrant with a gentle vertical shade.
                let shade = (y / 8) as u8;
                [242 - shade, 211 - shade, 190 - shade]
            } else if x >= 32 && y < 32 {
                // Hair-like warm horizontal gradient.
                let t = (x - 32) as u32;
                [(96 + t * 2) as u8, (62 + t) as u8, (48 + t / 2) as u8]
            } else if x < 32 {
                // Steel/metal-like cool gradient.
                let t = (x + (y - 32)) as u32;
                [
                    (100 + t / 3) as u8,
                    (112 + t / 3) as u8,
                    (136 + t / 4) as u8,
                ]
            } else {
                // Cloth-like 8x8 checker blocks.
                let cx = (x - 32) / 8;
                let cy = (y - 32) / 8;
                if (cx + cy) % 2 == 0 {
                    [72, 136, 224]
                } else {
                    [232, 220, 250]
                }
            };
            let offset = (y * width + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }

    // A deterministic 4x4 accent block driven by the fixed-seed PRNG.
    let mut rng = XorShift32::new(SEED);
    let accent_x = (rng.next_u32() % 57) as usize;
    let accent_y = (rng.next_u32() % 57) as usize;
    let accent_r = (160 + rng.next_u32() % 96) as u8;
    let accent_g = (120 + rng.next_u32() % 120) as u8;
    let accent_b = (40 + rng.next_u32() % 160) as u8;
    for y in accent_y..accent_y + 4 {
        for x in accent_x..accent_x + 4 {
            let offset = (y * width + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[accent_r, accent_g, accent_b, 255]);
        }
    }
    pixels
}

fn gen_normal() -> Vec<u8> {
    let mut pixels = Vec::with_capacity(64 * 64 * 4);
    for _ in 0..64 * 64 {
        pixels.extend_from_slice(&[128, 128, 255, 255]);
    }
    pixels
}

fn gen_genshin_ilm() -> Vec<u8> {
    let width = 64usize;
    let height = 64usize;
    let mut pixels = vec![0u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let zone = (x * 5) / 64;
            let r = 51 + (x * 179) / 63;
            let g = 64 + (y * 160) / 63;
            let saw = (x * 3 + y * 2) % 64;
            let b = 64 + saw * 2;
            let offset = (y * width + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[
                r as u8,
                g as u8,
                b as u8,
                ZONE_BYTES[zone],
            ]);
        }
    }
    pixels
}

fn gen_genshin_metal_map() -> Vec<u8> {
    let width = 64usize;
    let height = 64usize;
    let mut pixels = vec![0u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let r = 32 + (x * 200) / 63;
            let g = 64 + (y * 128) / 63;
            let b = 32 + ((x + y) * 192) / 126;
            let offset = (y * width + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[r as u8, g as u8, b as u8, 255]);
        }
    }
    pixels
}

fn gen_genshin_hair_spec() -> Vec<u8> {
    let width = 64usize;
    let height = 64usize;
    let mut pixels = vec![0u8; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let r = if y < 21 {
                0
            } else if y < 42 {
                128
            } else {
                255
            };
            let g = 64 + (x * 128) / 63;
            let b = 255 - (y * 192) / 63;
            let offset = (y * width + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[r, g as u8, b as u8, 255]);
        }
    }
    pixels
}

fn gen_face_sdf() -> Vec<u16> {
    let width = 64i32;
    let height = 64i32;
    let mut samples = Vec::with_capacity((width * height) as usize);
    // Symmetric distance from the center pair of columns (x = 31, 32 -> 0).
    // value = 65535 * (0.65 * dx_norm + 0.35 * y_norm)
    // All arithmetic is integer, so the two endpoints 0 and 65535 are exact.
    let denominator: u64 = 100 * 62 * 63;
    for y in 0..height {
        for x in 0..width {
            let dx = (((x * 2 - 63).abs()) - 1).max(0) as u64;
            let value_num = (65 * dx * 63 + 35 * (y as u64) * 62) * 65_535;
            let value = ((value_num + denominator / 2) / denominator) as u16;
            samples.push(value);
        }
    }
    samples
}

fn gen_genshin_ramp() -> Vec<u8> {
    let width = 256usize;
    let height = 10usize;
    let mut pixels = vec![0u8; width * height * 4];
    for row in 0..height {
        let day = row < 5;
        let zone = row % 5;
        let (shadow, lit) = if day {
            (
                [64 + 6 * zone, 36 + 4 * zone, 44 + 2 * zone],
                [255, 236 - 4 * zone, 200 - 6 * zone],
            )
        } else {
            (
                [16 + 4 * zone, 26 + 5 * zone, 56 + 6 * zone],
                [140 + 4 * zone, 184 + 4 * zone, 255],
            )
        };
        for x in 0..width {
            let r = lerp_u8(shadow[0] as u8, lit[0] as u8, x as u32, 255);
            let g = lerp_u8(shadow[1] as u8, lit[1] as u8, x as u32, 255);
            let b = lerp_u8(shadow[2] as u8, lit[2] as u8, x as u32, 255);
            let offset = (row * width + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    pixels
}

fn gen_zzz_mix1() -> Vec<u8> {
    let width = 64usize;
    let height = 64usize;
    let mut pixels = vec![0u8; width * height * 4];
    const METALLIC_BANDS: [u8; 3] = [0, 128, 255];
    const SPECULAR_QUADRANTS: [u8; 4] = [32, 96, 160, 224];
    for y in 0..height {
        for x in 0..width {
            let shading_zone = (x * 5) / 64;
            let metallic_band = (y * 3) / 64;
            let quadrant = usize::from(y >= 32) * 2 + usize::from(x >= 32);
            let offset = (y * width + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[
                SHADING_ID_BYTES[shading_zone],
                METALLIC_BANDS[metallic_band],
                SPECULAR_QUADRANTS[quadrant],
                255,
            ]);
        }
    }
    pixels
}

fn gen_zzz_mix0() -> Vec<u8> {
    let width = 64usize;
    let height = 64usize;
    let mut pixels = vec![0u8; width * height * 4];
    const LAYER_BANDS_A: [u8; 4] = [0, 32, 64, MIX0_LAYER3_A];
    for y in 0..height {
        let b = match y {
            0..=15 => 0,
            16..=31 => MIX0_THRESHOLD_BYTES[0],
            32..=39 => MIX0_THRESHOLD_BYTES[1],
            40..=47 => MIX0_THRESHOLD_BYTES[2],
            _ => 255,
        };
        for x in 0..width {
            let a = LAYER_BANDS_A[x / 16];
            let g = 11 + ((x + y) * 239) / 126;
            // R is AO (1.0 everywhere), G is roughness in [11/255, 250/255] (>= 0.04),
            // B carries the exact 50/51/52 threshold rows, A selects MatCap layers.
            let offset = (y * width + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[255, g as u8, b, a]);
        }
    }
    pixels
}

fn gen_zzz_ramp() -> Vec<u8> {
    const SHADOW: [[u32; 3]; 5] = [
        [70, 24, 24],
        [24, 64, 28],
        [20, 32, 72],
        [48, 24, 80],
        [64, 52, 16],
    ];
    const LIT: [[u32; 3]; 5] = [
        [255, 216, 160],
        [196, 255, 180],
        [164, 208, 255],
        [224, 180, 255],
        [255, 240, 160],
    ];
    let width = 256usize;
    let height = 25usize;
    let mut pixels = vec![0u8; width * height * 4];
    for row in 0..height {
        let shading_id = row / 5;
        let level = row % 5;
        let start_num = (4 + level) as u32;
        let end_num = (6 + level) as u32;
        let mut start = [0u8; 3];
        let mut end = [0u8; 3];
        for channel in 0..3 {
            // start = round(shadow * (4 + level) / 8)
            start[channel] = ((SHADOW[shading_id][channel] * start_num + 4) / 8) as u8;
            // end = round(lit * (6 + level) / 10)
            end[channel] = ((LIT[shading_id][channel] * end_num + 5) / 10) as u8;
        }
        for x in 0..width {
            let r = lerp_u8(start[0], end[0], x as u32, 255);
            let g = lerp_u8(start[1], end[1], x as u32, 255);
            let b = lerp_u8(start[2], end[2], x as u32, 255);
            let offset = (row * width + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    pixels
}

fn gen_matcap_layer(layer: usize) -> Vec<u8> {
    const CENTERS: [[i32; 2]; 4] = [[18, 18], [46, 16], [32, 46], [24, 32]];
    const BASE: [[u8; 3]; 4] = [[40, 50, 70], [60, 45, 25], [25, 60, 45], [60, 25, 50]];
    const TINT: [[u8; 3]; 4] = [
        [120, 180, 255],
        [255, 200, 110],
        [110, 255, 180],
        [255, 130, 210],
    ];
    let width = 64usize;
    let height = 64usize;
    let mut pixels = vec![0u8; width * height * 4];
    let radius_sq = 2600i32;
    for y in 0..height {
        for x in 0..width {
            let dx = x as i32 - CENTERS[layer][0];
            let dy = y as i32 - CENTERS[layer][1];
            let d2 = dx * dx + dy * dy;
            let highlight = if d2 >= radius_sq {
                0u32
            } else {
                ((radius_sq - d2) as u32 * 255) / radius_sq as u32
            };
            let r = lerp_u8(BASE[layer][0], TINT[layer][0], highlight, 255);
            let g = lerp_u8(BASE[layer][1], TINT[layer][1], highlight, 255);
            let b = lerp_u8(BASE[layer][2], TINT[layer][2], highlight, 255);
            let offset = (y * width + x) * 4;
            pixels[offset..offset + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::golden_gen::png::decode_png;

    #[test]
    fn all_pngs_stay_under_16_kib() {
        for texture in generate_textures() {
            assert!(
                texture.bytes.len() <= 16 * 1024,
                "{} is {} bytes, exceeds 16 KiB",
                texture.id,
                texture.bytes.len()
            );
            let decoded = decode_png(&texture.bytes).expect("generated PNG must decode");
            assert_eq!(
                (decoded.width, decoded.height),
                (texture.width, texture.height)
            );
        }
    }

    #[test]
    fn matcap_layers_are_distinct() {
        let textures = generate_textures();
        let layers: Vec<&TextureAsset> = textures
            .iter()
            .filter(|texture| texture.role == "matcap_layer")
            .collect();
        assert_eq!(layers.len(), MATCAP_COUNT);
        for i in 0..layers.len() {
            for j in i + 1..layers.len() {
                assert_ne!(
                    layers[i].bytes, layers[j].bytes,
                    "matcap layers {i} and {j} must differ"
                );
            }
        }
    }
}
