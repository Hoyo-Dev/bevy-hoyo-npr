//! CPU tests for `MAT-07` runtime texture diagnostics and `.meta` templates.
//!
//! Covers `docs/asset_spec.md` §4/§4.1 hard constraints, Bevy 0.20 `.meta`
//! template parsing, and real Bevy asset loads of the golden fixture textures
//! validated against all eight material configurations.

mod common;

use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bevy::{
    app::{App, PluginsState, TaskPoolPlugin},
    asset::{
        AssetApp, AssetPlugin, AssetServer, Assets, LoadState, RenderAssetUsages,
        meta::{AssetAction, AssetMeta},
    },
    image::{
        CompressedImageFormats, Image, ImageAddressMode, ImageFilterMode, ImageFormatSetting,
        ImageLoader, ImagePlugin, ImageSampler, ImageSamplerDescriptor,
    },
    log::tracing::{
        self, Event as TracingEvent, Subscriber,
        field::{Field, Visit},
    },
    log::tracing_subscriber::prelude::*,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use bevy_hoyo_npr::{
    AnimeAssetDiagnosticEvent, AnimeAssetDiagnosticsPlugin, AnimeMaterialConfig, AnimeMaterialKind,
    AnimePreset, AnimeTextureSlot, AssetDiagnostic, AssetDiagnosticCode, ChannelSwizzle,
    MaterialTextures, PackedMapBRole, TextureDescriptorInfo, TextureValidationOptions,
    parse_preset_with_diagnostics, validate_material_config, validate_material_textures,
    validate_smooth_normal_accessor, validate_smooth_normal_value, validate_texture_descriptor,
    write_diagnostic_message,
};
use common::golden_gen::json::{JsonValue, parse_json};

// ---------------------------------------------------------------------------
// Test fixtures
// ---------------------------------------------------------------------------

fn strict_sampler() -> ImageSamplerDescriptor {
    ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        address_mode_w: ImageAddressMode::ClampToEdge,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Nearest,
        lod_min_clamp: 0.0,
        lod_max_clamp: 0.0,
        ..Default::default()
    }
}

fn linear_sampler() -> ImageSamplerDescriptor {
    ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        address_mode_w: ImageAddressMode::ClampToEdge,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        lod_min_clamp: 0.0,
        lod_max_clamp: 32.0,
        ..Default::default()
    }
}

fn image_with(
    width: u32,
    height: u32,
    array_layers: u32,
    dimension: TextureDimension,
    format: TextureFormat,
    mip_level_count: u32,
    sampler: ImageSamplerDescriptor,
) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width,
            height,
            depth_or_array_layers: array_layers,
        },
        dimension,
        format,
        RenderAssetUsages::default(),
    );
    image.texture_descriptor.mip_level_count = mip_level_count;
    image.sampler = ImageSampler::Descriptor(sampler);
    image
}

fn image_2d(format: TextureFormat, sampler: ImageSamplerDescriptor) -> Image {
    image_with(64, 64, 1, TextureDimension::D2, format, 1, sampler)
}

fn ramp_image(preset: AnimePreset, format: TextureFormat) -> Image {
    let (width, height) = match preset {
        AnimePreset::GenshinClassic => (256, 10),
        AnimePreset::ZzzHybridPbr => (256, 25),
    };
    image_with(
        width,
        height,
        1,
        TextureDimension::D2,
        format,
        1,
        strict_sampler(),
    )
}

/// Baseline images that satisfy every slot constraint for their configured role.
struct ValidImages {
    base_color: Image,
    normal: Image,
    packed_map_a: Image,
    face_sdf: Image,
    packed_map_b: Image,
    ramp_genshin: Image,
    ramp_zzz: Image,
    matcap: Image,
}

impl ValidImages {
    fn new() -> Self {
        Self {
            base_color: image_2d(TextureFormat::Rgba8UnormSrgb, linear_sampler()),
            normal: image_2d(TextureFormat::Rgba8Unorm, linear_sampler()),
            packed_map_a: image_2d(TextureFormat::Rgba8Unorm, linear_sampler()),
            face_sdf: image_2d(TextureFormat::R16Unorm, strict_sampler()),
            packed_map_b: image_2d(TextureFormat::Rgba8Unorm, linear_sampler()),
            ramp_genshin: ramp_image(AnimePreset::GenshinClassic, TextureFormat::Rgba8Unorm),
            ramp_zzz: ramp_image(AnimePreset::ZzzHybridPbr, TextureFormat::Rgba8Unorm),
            matcap: image_with(
                64,
                64,
                4,
                TextureDimension::D2,
                TextureFormat::Rgba8Unorm,
                1,
                strict_sampler(),
            ),
        }
    }

    fn textures_for<'a>(
        &'a self,
        preset: AnimePreset,
        config: &AnimeMaterialConfig,
    ) -> MaterialTextures<'a> {
        let role = config.resolved_packed_map_b_role(preset);
        let packed_map_b = match role {
            PackedMapBRole::Unused => None,
            PackedMapBRole::FaceSdf => Some(&self.face_sdf),
            PackedMapBRole::MetalMap | PackedMapBRole::HairSpec | PackedMapBRole::Mix0 => {
                Some(&self.packed_map_b)
            }
            PackedMapBRole::Auto => unreachable!("Auto resolves to a concrete role"),
        };
        let ramp_lut = match preset {
            AnimePreset::GenshinClassic => &self.ramp_genshin,
            AnimePreset::ZzzHybridPbr => &self.ramp_zzz,
        };
        let matcap_array = if preset == AnimePreset::ZzzHybridPbr
            && config.material_kind != AnimeMaterialKind::Face
        {
            Some(&self.matcap)
        } else {
            None
        };
        MaterialTextures {
            base_color: Some(&self.base_color),
            normal: Some(&self.normal),
            packed_map_a: Some(&self.packed_map_a),
            packed_map_b,
            ramp_lut: Some(ramp_lut),
            matcap_array,
        }
    }
}

fn genshin_body_config() -> AnimeMaterialConfig {
    AnimeMaterialConfig {
        material_kind: AnimeMaterialKind::Body,
        packed_map_b_role: PackedMapBRole::Unused,
        ..Default::default()
    }
}

fn genshin_face_config() -> AnimeMaterialConfig {
    AnimeMaterialConfig {
        material_kind: AnimeMaterialKind::Face,
        packed_map_b_role: PackedMapBRole::FaceSdf,
        ..Default::default()
    }
}

fn zzz_body_config() -> AnimeMaterialConfig {
    AnimeMaterialConfig {
        material_kind: AnimeMaterialKind::Body,
        packed_map_b_role: PackedMapBRole::Mix0,
        ..Default::default()
    }
}

fn zzz_face_config() -> AnimeMaterialConfig {
    AnimeMaterialConfig {
        material_kind: AnimeMaterialKind::Face,
        packed_map_b_role: PackedMapBRole::FaceSdf,
        ..Default::default()
    }
}

fn validate_material(
    preset: AnimePreset,
    config: &AnimeMaterialConfig,
    textures: &MaterialTextures<'_>,
) -> Vec<AssetDiagnostic> {
    validate_material_textures(
        preset,
        config,
        textures,
        "fixtures/test.png",
        Some("test_material"),
        TextureValidationOptions::default(),
    )
}

fn assert_has(
    diagnostics: &[AssetDiagnostic],
    code: AssetDiagnosticCode,
    slot: Option<AnimeTextureSlot>,
) {
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == code && diagnostic.slot == slot),
        "expected diagnostic {code:?} at slot {slot:?}, got:\n{diagnostics:#?}"
    );
}

fn assert_lacks(diagnostics: &[AssetDiagnostic], code: AssetDiagnosticCode) {
    assert!(
        diagnostics.iter().all(|diagnostic| diagnostic.code != code),
        "unexpected diagnostic {code:?}, got:\n{diagnostics:#?}"
    );
}

fn assert_clean(diagnostics: &[AssetDiagnostic], context: &str) {
    assert!(
        diagnostics.is_empty(),
        "{context}: expected zero diagnostics, got:\n{diagnostics:#?}"
    );
}

// ---------------------------------------------------------------------------
// Colour space / mipmap / address mode / compression / channels / dimensions
// ---------------------------------------------------------------------------

#[test]
fn colour_space_is_srgb_only_for_base_color() {
    let images = ValidImages::new();
    let config = genshin_face_config();

    // Linear base_color is rejected.
    let linear_base = image_2d(TextureFormat::Rgba8Unorm, linear_sampler());
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &config);
    textures.base_color = Some(&linear_base);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::ColorSpaceMismatch,
        Some(AnimeTextureSlot::BaseColor),
    );

    // sRGB on a Linear auxiliary slot is rejected.
    let srgb_normal = image_2d(TextureFormat::Rgba8UnormSrgb, linear_sampler());
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &config);
    textures.normal = Some(&srgb_normal);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::ColorSpaceMismatch,
        Some(AnimeTextureSlot::Normal),
    );

    let srgb_ilm = image_2d(TextureFormat::Rgba8UnormSrgb, linear_sampler());
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &config);
    textures.packed_map_a = Some(&srgb_ilm);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::ColorSpaceMismatch,
        Some(AnimeTextureSlot::PackedMapA),
    );

    let srgb_ramp = ramp_image(AnimePreset::GenshinClassic, TextureFormat::Rgba8UnormSrgb);
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &config);
    textures.ramp_lut = Some(&srgb_ramp);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::ColorSpaceMismatch,
        Some(AnimeTextureSlot::RampLut),
    );

    // The valid baseline is clean.
    let textures = images.textures_for(AnimePreset::GenshinClassic, &config);
    assert_clean(
        &validate_material(AnimePreset::GenshinClassic, &config, &textures),
        "valid Genshin face baseline",
    );
}

#[test]
fn mipmaps_are_forbidden_for_ramp_face_sdf_and_matcap() {
    let images = ValidImages::new();
    let zzz = zzz_body_config();
    let genshin_face = genshin_face_config();

    // Multiple mip levels on ramp.
    let mut multi_mip_ramp = ramp_image(AnimePreset::ZzzHybridPbr, TextureFormat::Rgba8Unorm);
    multi_mip_ramp.texture_descriptor.mip_level_count = 3;
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &zzz);
    textures.ramp_lut = Some(&multi_mip_ramp);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &zzz, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MipmapForbidden,
        Some(AnimeTextureSlot::RampLut),
    );

    // Linear mip filter on ramp.
    let mut linear_mip_ramp = ramp_image(AnimePreset::ZzzHybridPbr, TextureFormat::Rgba8Unorm);
    sampler_mut(&mut linear_mip_ramp).mipmap_filter = ImageFilterMode::Linear;
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &zzz);
    textures.ramp_lut = Some(&linear_mip_ramp);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &zzz, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MipmapForbidden,
        Some(AnimeTextureSlot::RampLut),
    );

    // Non-zero LOD clamp on FaceSDF.
    let mut lod_face_sdf = image_2d(TextureFormat::R16Unorm, strict_sampler());
    sampler_mut(&mut lod_face_sdf).lod_max_clamp = 32.0;
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.packed_map_b = Some(&lod_face_sdf);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MipmapForbidden,
        Some(AnimeTextureSlot::PackedMapB),
    );

    // Default sampler (linear mip, lod_max 32) on FaceSDF is forbidden.
    let mut default_sampler_face_sdf = image_2d(TextureFormat::R16Unorm, strict_sampler());
    default_sampler_face_sdf.sampler = ImageSampler::Default;
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.packed_map_b = Some(&default_sampler_face_sdf);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MipmapForbidden,
        Some(AnimeTextureSlot::PackedMapB),
    );

    // MatCap array with mip levels.
    let mut multi_mip_matcap = image_with(
        64,
        64,
        4,
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        2,
        strict_sampler(),
    );
    sampler_mut(&mut multi_mip_matcap).mipmap_filter = ImageFilterMode::Linear;
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &zzz);
    textures.matcap_array = Some(&multi_mip_matcap);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &zzz, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MipmapForbidden,
        Some(AnimeTextureSlot::MatcapArray),
    );

    // Mipmaps remain allowed on base_color and packed maps.
    let mut mipmapped_base = image_2d(TextureFormat::Rgba8UnormSrgb, linear_sampler());
    mipmapped_base.texture_descriptor.mip_level_count = 7;
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.base_color = Some(&mipmapped_base);
    assert_clean(
        &validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures),
        "mipmapped base_color is allowed",
    );
}

fn sampler_mut(image: &mut Image) -> &mut ImageSamplerDescriptor {
    match &mut image.sampler {
        ImageSampler::Descriptor(descriptor) => descriptor,
        ImageSampler::Default => panic!("test image must use a descriptor sampler"),
    }
}

#[test]
fn strict_slots_require_clamp_to_edge_addressing() {
    let images = ValidImages::new();
    let genshin_face = genshin_face_config();
    let zzz = zzz_body_config();

    let mut ramp_repeat = ramp_image(AnimePreset::GenshinClassic, TextureFormat::Rgba8Unorm);
    sampler_mut(&mut ramp_repeat).address_mode_u = ImageAddressMode::Repeat;
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.ramp_lut = Some(&ramp_repeat);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::AddressModeNotClamp,
        Some(AnimeTextureSlot::RampLut),
    );

    let mut face_sdf_border = image_2d(TextureFormat::R16Unorm, strict_sampler());
    sampler_mut(&mut face_sdf_border).address_mode_w = ImageAddressMode::ClampToBorder;
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.packed_map_b = Some(&face_sdf_border);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::AddressModeNotClamp,
        Some(AnimeTextureSlot::PackedMapB),
    );

    let mut matcap_mirror = images.matcap.clone();
    let mut mirror = strict_sampler();
    mirror.address_mode_v = ImageAddressMode::MirrorRepeat;
    matcap_mirror.sampler = ImageSampler::Descriptor(mirror);
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &zzz);
    textures.matcap_array = Some(&matcap_mirror);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &zzz, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::AddressModeNotClamp,
        Some(AnimeTextureSlot::MatcapArray),
    );

    // Strict slots: W is checked as well as U/V.
    let mut face_sdf_w_repeat = image_2d(TextureFormat::R16Unorm, strict_sampler());
    sampler_mut(&mut face_sdf_w_repeat).address_mode_w = ImageAddressMode::Repeat;
    let info = TextureDescriptorInfo::from_image(&face_sdf_w_repeat);
    let diagnostics = validate_texture_descriptor(
        AnimePreset::GenshinClassic,
        &genshin_face,
        AnimeTextureSlot::PackedMapB,
        &info,
        "face_sdf.png",
        Some("genshin_face"),
    );
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::AddressModeNotClamp,
        Some(AnimeTextureSlot::PackedMapB),
    );
}

#[test]
fn allowed_address_modes_and_prohibited_modes_for_relaxed_slots() {
    let images = ValidImages::new();
    let zzz = zzz_body_config();
    let genshin_face = genshin_face_config();

    // Repeat and ClampToEdge are both allowed for base_color/normal/packed maps.
    let mut repeat_base = images.base_color.clone();
    let mut repeat = linear_sampler();
    repeat.address_mode_u = ImageAddressMode::Repeat;
    repeat.address_mode_v = ImageAddressMode::Repeat;
    repeat.address_mode_w = ImageAddressMode::Repeat;
    repeat_base.sampler = ImageSampler::Descriptor(repeat);
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &zzz);
    textures.base_color = Some(&repeat_base);
    assert_clean(
        &validate_material(AnimePreset::ZzzHybridPbr, &zzz, &textures),
        "Repeat is allowed on base_color",
    );

    // MirrorRepeat / ClampToBorder are prohibited even on relaxed slots.
    let mut mirror_base = images.base_color.clone();
    let mut mirror = linear_sampler();
    mirror.address_mode_u = ImageAddressMode::MirrorRepeat;
    mirror_base.sampler = ImageSampler::Descriptor(mirror);
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.base_color = Some(&mirror_base);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::AddressModeNotClamp,
        Some(AnimeTextureSlot::BaseColor),
    );

    let mut border_ilm = images.packed_map_a.clone();
    let mut border = linear_sampler();
    border.address_mode_v = ImageAddressMode::ClampToBorder;
    border_ilm.sampler = ImageSampler::Descriptor(border);
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.packed_map_a = Some(&border_ilm);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::AddressModeNotClamp,
        Some(AnimeTextureSlot::PackedMapA),
    );
}

#[test]
fn compression_rules_match_slot_policies() {
    let images = ValidImages::new();
    let genshin_face = genshin_face_config();
    let zzz = zzz_body_config();

    // Lossless-only slots reject any block compression.
    let mut compressed_ilm = image_2d(TextureFormat::Bc7RgbaUnorm, linear_sampler());
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.packed_map_a = Some(&compressed_ilm);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::CompressionForbidden,
        Some(AnimeTextureSlot::PackedMapA),
    );

    compressed_ilm = image_2d(TextureFormat::Bc7RgbaUnorm, linear_sampler());
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.packed_map_b = Some(&compressed_ilm);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::CompressionForbidden,
        Some(AnimeTextureSlot::PackedMapB),
    );

    let compressed_ramp = ramp_image(AnimePreset::ZzzHybridPbr, TextureFormat::Bc7RgbaUnorm);
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &zzz);
    textures.ramp_lut = Some(&compressed_ramp);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &zzz, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::CompressionForbidden,
        Some(AnimeTextureSlot::RampLut),
    );

    let compressed_matcap = image_with(
        64,
        64,
        4,
        TextureDimension::D2,
        TextureFormat::Bc7RgbaUnorm,
        1,
        strict_sampler(),
    );
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &zzz);
    textures.matcap_array = Some(&compressed_matcap);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &zzz, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::CompressionForbidden,
        Some(AnimeTextureSlot::MatcapArray),
    );

    // base_color: BC7/ETC2 RGBA8/ASTC 4x4 are allowed, BC1/ETC2 RGB are not.
    let bc1_base = image_2d(TextureFormat::Bc1RgbaUnormSrgb, linear_sampler());
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.base_color = Some(&bc1_base);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::CompressionForbidden,
        Some(AnimeTextureSlot::BaseColor),
    );

    let etc2_rgb_base = image_2d(TextureFormat::Etc2Rgb8UnormSrgb, linear_sampler());
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.base_color = Some(&etc2_rgb_base);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::CompressionForbidden,
        Some(AnimeTextureSlot::BaseColor),
    );

    for allowed in [
        TextureFormat::Bc7RgbaUnormSrgb,
        TextureFormat::Etc2Rgba8UnormSrgb,
    ] {
        let base = image_2d(allowed, linear_sampler());
        let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
        textures.base_color = Some(&base);
        assert_clean(
            &validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures),
            &format!("base_color with {allowed:?}"),
        );
    }

    // normal: BC5/EAC RG11/ASTC Linear allowed; sRGB and colour formats rejected.
    let bc5_normal = image_2d(TextureFormat::Bc5RgUnorm, linear_sampler());
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.normal = Some(&bc5_normal);
    assert_clean(
        &validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures),
        "normal with BC5 linear compression",
    );

    let bc7_normal = image_2d(TextureFormat::Bc7RgbaUnorm, linear_sampler());
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.normal = Some(&bc7_normal);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::CompressionForbidden,
        Some(AnimeTextureSlot::Normal),
    );

    let srgb_bc7_normal = image_2d(TextureFormat::Bc7RgbaUnormSrgb, linear_sampler());
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &genshin_face);
    textures.normal = Some(&srgb_bc7_normal);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &genshin_face, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::CompressionForbidden,
        Some(AnimeTextureSlot::Normal),
    );
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::ColorSpaceMismatch,
        Some(AnimeTextureSlot::Normal),
    );
}

#[test]
fn face_sdf_requires_16_bit_single_channel_gray() {
    let images = ValidImages::new();
    let config = zzz_face_config();

    // 8-bit single-channel grayscale: BitDepthMismatch only.
    let gray8 = image_2d(TextureFormat::R8Unorm, strict_sampler());
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    textures.packed_map_b = Some(&gray8);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::BitDepthMismatch,
        Some(AnimeTextureSlot::PackedMapB),
    );
    assert_lacks(&diagnostics, AssetDiagnosticCode::ChannelCountMismatch);

    // Four channels with 16-bit depth: ChannelCountMismatch only.
    let rgba16 = image_2d(TextureFormat::Rgba16Unorm, strict_sampler());
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    textures.packed_map_b = Some(&rgba16);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::ChannelCountMismatch,
        Some(AnimeTextureSlot::PackedMapB),
    );
    assert_lacks(&diagnostics, AssetDiagnosticCode::BitDepthMismatch);

    // RGBA8 violates both channel count and bit depth.
    let rgba8 = image_2d(TextureFormat::Rgba8Unorm, strict_sampler());
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    textures.packed_map_b = Some(&rgba8);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::ChannelCountMismatch,
        Some(AnimeTextureSlot::PackedMapB),
    );
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::BitDepthMismatch,
        Some(AnimeTextureSlot::PackedMapB),
    );

    // R16Unorm single-channel passes.
    let textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    assert_clean(
        &validate_material(AnimePreset::ZzzHybridPbr, &config, &textures),
        "valid FaceSDF R16Unorm",
    );
}

#[test]
fn ramp_dimensions_are_exact_per_preset() {
    let images = ValidImages::new();

    // Genshin material bound to the 256x25 ZZZ ramp.
    let config = genshin_face_config();
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &config);
    textures.ramp_lut = Some(&images.ramp_zzz);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::DimensionMismatch,
        Some(AnimeTextureSlot::RampLut),
    );

    // ZZZ material bound to the 256x10 Genshin ramp.
    let config = zzz_body_config();
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    textures.ramp_lut = Some(&images.ramp_genshin);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::DimensionMismatch,
        Some(AnimeTextureSlot::RampLut),
    );

    // Official Genshin 256x20 Ramps (each logical row duplicated over two
    // physical rows) are accepted as compatible.
    let ramp_20 = image_with(
        256,
        20,
        1,
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        1,
        strict_sampler(),
    );
    let cfg_genshin = genshin_face_config();
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &cfg_genshin);
    textures.ramp_lut = Some(&ramp_20);
    assert_clean(
        &validate_material(AnimePreset::GenshinClassic, &cfg_genshin, &textures),
        "Genshin 256x20 ramp compatibility",
    );

    // 256x20 is only a Genshin compatibility form, not a ZZZ ramp.
    let cfg_zzz = zzz_body_config();
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &cfg_zzz);
    textures.ramp_lut = Some(&ramp_20);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &cfg_zzz, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::DimensionMismatch,
        Some(AnimeTextureSlot::RampLut),
    );

    // Arbitrary heights such as 256x11 still fail.
    let ramp_11 = image_with(
        256,
        11,
        1,
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        1,
        strict_sampler(),
    );
    let mut textures = images.textures_for(AnimePreset::GenshinClassic, &cfg_genshin);
    textures.ramp_lut = Some(&ramp_11);
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &cfg_genshin, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::DimensionMismatch,
        Some(AnimeTextureSlot::RampLut),
    );

    // Correct preset/size pairs are clean.
    let cfg_genshin = genshin_face_config();
    assert_clean(
        &validate_material(
            AnimePreset::GenshinClassic,
            &cfg_genshin,
            &images.textures_for(AnimePreset::GenshinClassic, &cfg_genshin),
        ),
        "Genshin 256x10 ramp",
    );
    let cfg_zzz = zzz_body_config();
    assert_clean(
        &validate_material(
            AnimePreset::ZzzHybridPbr,
            &cfg_zzz,
            &images.textures_for(AnimePreset::ZzzHybridPbr, &cfg_zzz),
        ),
        "ZZZ 256x25 ramp",
    );
}

// ---------------------------------------------------------------------------
// Required slots / roles / config / quality tiers
// ---------------------------------------------------------------------------

#[test]
fn missing_required_slots_are_reported_per_preset_and_role() {
    let images = ValidImages::new();

    // Genshin Body: normal optional, packed_map_b role Unused, matcap forbidden
    // but absent; everything required is present => clean.
    let config = genshin_body_config();
    let textures = images.textures_for(AnimePreset::GenshinClassic, &config);
    assert_clean(
        &validate_material(AnimePreset::GenshinClassic, &config, &textures),
        "Genshin body baseline",
    );

    // Genshin Face: normal optional, packed_map_b required for FaceSdf.
    let config = genshin_face_config();
    let base = images.textures_for(AnimePreset::GenshinClassic, &config);
    let mut textures = MaterialTextures {
        normal: None,
        ..base
    };
    assert_clean(
        &validate_material(AnimePreset::GenshinClassic, &config, &textures),
        "Genshin face without optional normal",
    );

    textures.base_color = None;
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MissingSlot,
        Some(AnimeTextureSlot::BaseColor),
    );

    textures = MaterialTextures {
        packed_map_a: None,
        ..base
    };
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MissingSlot,
        Some(AnimeTextureSlot::PackedMapA),
    );

    textures = MaterialTextures {
        packed_map_b: None,
        ..base
    };
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MissingSlot,
        Some(AnimeTextureSlot::PackedMapB),
    );

    textures = MaterialTextures {
        ramp_lut: None,
        ..base
    };
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MissingSlot,
        Some(AnimeTextureSlot::RampLut),
    );

    // ZZZ Body: normal and matcap_array are required (MatCap enabled).
    let config = zzz_body_config();
    let base = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    let textures = MaterialTextures {
        normal: None,
        ..base
    };
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MissingSlot,
        Some(AnimeTextureSlot::Normal),
    );

    let textures = MaterialTextures {
        matcap_array: None,
        ..base
    };
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MissingSlot,
        Some(AnimeTextureSlot::MatcapArray),
    );

    // ZZZ Face: matcap_array is optional and never required.
    let config = zzz_face_config();
    let textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    assert_eq!(textures.matcap_array, None);
    assert_clean(
        &validate_material(AnimePreset::ZzzHybridPbr, &config, &textures),
        "ZZZ face without optional matcap_array",
    );
}

#[test]
fn unsupported_packed_map_b_roles_fail_without_reinterpretation() {
    let images = ValidImages::new();

    // GenshinClassic Body explicitly requesting Mix0.
    let config = AnimeMaterialConfig {
        material_kind: AnimeMaterialKind::Body,
        packed_map_b_role: PackedMapBRole::Mix0,
        ..Default::default()
    };
    let textures = MaterialTextures {
        base_color: Some(&images.base_color),
        normal: Some(&images.normal),
        packed_map_a: Some(&images.packed_map_a),
        packed_map_b: Some(&images.packed_map_b),
        ramp_lut: Some(&images.ramp_genshin),
        matcap_array: None,
    };
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::UnsupportedSlotRole,
        Some(AnimeTextureSlot::PackedMapB),
    );

    // ZzzHybridPbr Metal explicitly requesting MetalMap.
    let config = AnimeMaterialConfig {
        material_kind: AnimeMaterialKind::Metal,
        packed_map_b_role: PackedMapBRole::MetalMap,
        ..Default::default()
    };
    let textures = images.textures_for(AnimePreset::ZzzHybridPbr, &zzz_body_config());
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::UnsupportedSlotRole,
        Some(AnimeTextureSlot::PackedMapB),
    );

    // Direct slot validator also rejects before applying another role's rules.
    let info = TextureDescriptorInfo::from_image(&images.packed_map_b);
    let diagnostics = validate_texture_descriptor(
        AnimePreset::ZzzHybridPbr,
        &config,
        AnimeTextureSlot::PackedMapB,
        &info,
        "packed_map_b.png",
        Some("zzz_metal_wrong_role"),
    );
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::UnsupportedSlotRole,
        Some(AnimeTextureSlot::PackedMapB),
    );
}

#[test]
fn genshin_classic_rejects_bound_matcap_array() {
    let images = ValidImages::new();
    let config = genshin_face_config();
    let textures = MaterialTextures {
        matcap_array: Some(&images.matcap),
        ..images.textures_for(AnimePreset::GenshinClassic, &config)
    };
    let diagnostics = validate_material(AnimePreset::GenshinClassic, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::UnsupportedSlotRole,
        Some(AnimeTextureSlot::MatcapArray),
    );
    assert_lacks(&diagnostics, AssetDiagnosticCode::MissingSlot);
}

#[test]
fn web_low_disabled_matcap_does_not_report_missing_slot() {
    let images = ValidImages::new();
    let config = zzz_body_config();
    let textures = MaterialTextures {
        matcap_array: None,
        ..images.textures_for(AnimePreset::ZzzHybridPbr, &config)
    };

    // PcHigh / MobileMedium (MatCap enabled): read-only matcap is required.
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::MissingSlot,
        Some(AnimeTextureSlot::MatcapArray),
    );

    // WebLow (MatCap disabled): no MissingSlot (or any other diagnostic).
    let diagnostics = validate_material_textures(
        AnimePreset::ZzzHybridPbr,
        &config,
        &textures,
        "fixtures/web_low.png",
        Some("zzz_body_web_low"),
        TextureValidationOptions {
            matcap_enabled: false,
        },
    );
    assert_clean(&diagnostics, "WebLow ZZZ body without MatCap");

    // A missing matcap never matters for ZZZ Face regardless of quality tier.
    let config = zzz_face_config();
    let textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    assert_clean(
        &validate_material(AnimePreset::ZzzHybridPbr, &config, &textures),
        "ZZZ Face matcap is optional",
    );
}

#[test]
fn invalid_config_reports_config_constraints() {
    let images = ValidImages::new();
    let base_config = zzz_body_config();

    for invalid_layers in [0_u32, 9, 255] {
        let config = AnimeMaterialConfig {
            matcap_layers: invalid_layers,
            ..base_config.clone()
        };
        let textures = MaterialTextures {
            matcap_array: None,
            ..images.textures_for(AnimePreset::ZzzHybridPbr, &base_config)
        };
        let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
        assert_has(&diagnostics, AssetDiagnosticCode::InvalidConfig, None);
    }

    for invalid_range in [0.0_f32, -0.5, 0.003, f32::NAN, f32::INFINITY] {
        let config = AnimeMaterialConfig {
            ramp_shadow_range: invalid_range,
            ..base_config.clone()
        };
        let textures = images.textures_for(AnimePreset::ZzzHybridPbr, &base_config);
        let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
        assert_has(&diagnostics, AssetDiagnosticCode::InvalidConfig, None);
    }

    // matcap_layers cannot exceed the actual array layer count.
    let config = AnimeMaterialConfig {
        matcap_layers: 5,
        ..base_config.clone()
    };
    let textures = images.textures_for(AnimePreset::ZzzHybridPbr, &base_config);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(&diagnostics, AssetDiagnosticCode::InvalidConfig, None);

    // Valid config boundaries pass.
    let config = AnimeMaterialConfig {
        matcap_layers: 8,
        ramp_shadow_range: 0.0031,
        ..base_config
    };
    let config_diagnostics = validate_material_config(
        AnimePreset::ZzzHybridPbr,
        &config,
        "fixtures/test.png",
        Some("zzz_body"),
    );
    assert_clean(&config_diagnostics, "valid config boundary values");
}

#[test]
fn matcap_array_dimensions_and_layers_are_validated() {
    let images = ValidImages::new();
    let config = zzz_body_config();

    let too_few_layers = image_with(
        64,
        64,
        2,
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        1,
        strict_sampler(),
    );
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    textures.matcap_array = Some(&too_few_layers);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(&diagnostics, AssetDiagnosticCode::InvalidConfig, None);

    let not_array = image_with(
        64,
        64,
        4,
        TextureDimension::D3,
        TextureFormat::Rgba8Unorm,
        1,
        strict_sampler(),
    );
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    textures.matcap_array = Some(&not_array);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::DimensionMismatch,
        Some(AnimeTextureSlot::MatcapArray),
    );

    let too_many_layers = image_with(
        64,
        64,
        9,
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        1,
        strict_sampler(),
    );
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    textures.matcap_array = Some(&too_many_layers);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::DimensionMismatch,
        Some(AnimeTextureSlot::MatcapArray),
    );

    let bad_channels = image_with(
        64,
        64,
        4,
        TextureDimension::D2,
        TextureFormat::Rg8Unorm,
        1,
        strict_sampler(),
    );
    let mut textures = images.textures_for(AnimePreset::ZzzHybridPbr, &config);
    textures.matcap_array = Some(&bad_channels);
    let diagnostics = validate_material(AnimePreset::ZzzHybridPbr, &config, &textures);
    assert_has(
        &diagnostics,
        AssetDiagnosticCode::ChannelCountMismatch,
        Some(AnimeTextureSlot::MatcapArray),
    );
}

#[test]
fn unknown_preset_produces_diagnostic() {
    for valid in ["GenshinClassic", "ZzzHybridPbr"] {
        let preset = parse_preset_with_diagnostics(valid, "manifest.json", Some("mat"))
            .unwrap_or_else(|diagnostic| panic!("{valid} must parse: {diagnostic:?}"));
        assert_eq!(preset.as_str(), valid);
    }
    for invalid in ["", "Genshin", "zzzhybridpbr", "GenshinClassic2", "WebLow"] {
        let diagnostic = parse_preset_with_diagnostics(invalid, "manifest.json", Some("mat"))
            .expect_err("invalid preset must report UnknownPreset");
        assert_eq!(diagnostic.code, AssetDiagnosticCode::UnknownPreset);
        assert_eq!(diagnostic.slot, None);
        assert_eq!(diagnostic.asset, "manifest.json");
        assert_eq!(diagnostic.material.as_deref(), Some("mat"));
    }
}

#[test]
fn invalid_smooth_normal_values_and_accessors_report_diagnostics() {
    // Valid octahedral encodings (including w=0 fallback marker).
    assert_clean(
        &validate_smooth_normal_value([0.5, 0.5, 0.0, 1.0], "mesh.gltf", Some("body")),
        "valid straight +Z smooth normal",
    );
    assert_clean(
        &validate_smooth_normal_value([0.5, 0.5, 0.0, 0.0], "mesh.gltf", Some("body")),
        "w=0 marks a runtime fallback normal",
    );

    for (value, reason) in [
        ([1.2, 0.5, 0.0, 1.0], "x outside [0,1]"),
        ([0.5, -0.2, 0.0, 1.0], "y outside [0,1]"),
        ([0.5, 0.5, 0.1, 1.0], "z != 0"),
        ([0.5, 0.5, 0.0, 0.5], "w not 0/1"),
        ([f32::NAN, 0.5, 0.0, 1.0], "NaN xy"),
    ] {
        let diagnostics = validate_smooth_normal_value(value, "mesh.gltf", Some("body"));
        assert_has(&diagnostics, AssetDiagnosticCode::InvalidSmoothNormal, None);
        assert!(
            diagnostics[0].message.contains(reason)
                || diagnostics[0].message.contains("outside")
                || diagnostics[0].message.contains("must be")
                || diagnostics[0].message.contains("invalid"),
            "diagnostic message should explain {reason}: {diagnostics:#?}"
        );
    }

    // Accessor metadata: must be VEC4, FLOAT (5126), not normalized, not sparse.
    let valid_values = [[0.5, 0.5, 0.0, 1.0], [0.5, 0.25, 0.0, 1.0]];
    assert_clean(
        &validate_smooth_normal_accessor(
            "VEC4",
            5126,
            false,
            false,
            &valid_values,
            "mesh.gltf",
            Some("body"),
        ),
        "valid _SMOOTH_NORMAL accessor",
    );
    for diagnostics in [
        validate_smooth_normal_accessor(
            "VEC3",
            5126,
            false,
            false,
            &valid_values,
            "mesh.gltf",
            Some("body"),
        ),
        validate_smooth_normal_accessor(
            "VEC4",
            5123,
            false,
            false,
            &valid_values,
            "mesh.gltf",
            Some("body"),
        ),
        validate_smooth_normal_accessor(
            "VEC4",
            5126,
            true,
            false,
            &valid_values,
            "mesh.gltf",
            Some("body"),
        ),
        validate_smooth_normal_accessor(
            "VEC4",
            5126,
            false,
            true,
            &valid_values,
            "mesh.gltf",
            Some("body"),
        ),
        validate_smooth_normal_accessor(
            "VEC4",
            5126,
            false,
            false,
            &[[0.5, 1.5, 0.0, 1.0]],
            "mesh.gltf",
            Some("body"),
        ),
    ] {
        assert_has(&diagnostics, AssetDiagnosticCode::InvalidSmoothNormal, None);
    }
}

// ---------------------------------------------------------------------------
// `.meta` templates
// ---------------------------------------------------------------------------

#[test]
fn meta_templates_parse_with_bevy_image_loader() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/templates");
    struct Expected {
        file: &'static str,
        is_srgb: bool,
        mipmap_filter: ImageFilterMode,
        lod_max_clamp: f32,
        address: ImageAddressMode,
        expand_grayscale: bool,
    }
    let cases = [
        Expected {
            file: "template_a_strict_linear.png.meta",
            is_srgb: false,
            mipmap_filter: ImageFilterMode::Nearest,
            lod_max_clamp: 0.0,
            address: ImageAddressMode::ClampToEdge,
            expand_grayscale: false,
        },
        Expected {
            file: "template_b_linear.png.meta",
            is_srgb: false,
            mipmap_filter: ImageFilterMode::Linear,
            lod_max_clamp: 32.0,
            address: ImageAddressMode::Repeat,
            expand_grayscale: true,
        },
        Expected {
            file: "template_c_srgb.png.meta",
            is_srgb: true,
            mipmap_filter: ImageFilterMode::Linear,
            lod_max_clamp: 32.0,
            address: ImageAddressMode::Repeat,
            expand_grayscale: true,
        },
    ];

    for case in cases {
        let path = root.join(case.file);
        let bytes = fs::read(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let meta = AssetMeta::<ImageLoader, ()>::deserialize(&bytes)
            .unwrap_or_else(|err| panic!("{} failed Bevy meta parse: {err:?}", case.file));
        assert_eq!(meta.meta_format_version, "1.0", "{}", case.file);
        let AssetAction::Load { loader, settings } = meta.asset else {
            panic!("{} must be a Load meta", case.file);
        };
        assert_eq!(
            loader, "bevy_image::image_loader::ImageLoader",
            "{}",
            case.file
        );
        assert!(
            matches!(settings.format, ImageFormatSetting::FromExtension),
            "{} must use FromExtension",
            case.file
        );
        assert!(
            settings.texture_format.is_none(),
            "{} must keep texture_format None",
            case.file
        );
        assert!(settings.array_layout.is_none(), "{}", case.file);
        assert_eq!(settings.is_srgb, case.is_srgb, "{}", case.file);
        assert_eq!(
            settings.expand_grayscale, case.expand_grayscale,
            "{}",
            case.file
        );
        assert!(
            settings
                .asset_usage
                .contains(bevy::asset::RenderAssetUsages::MAIN_WORLD)
                && settings
                    .asset_usage
                    .contains(bevy::asset::RenderAssetUsages::RENDER_WORLD),
            "{} must keep MAIN_WORLD | RENDER_WORLD",
            case.file
        );
        let ImageSampler::Descriptor(sampler) = settings.sampler else {
            panic!("{} must use a Descriptor sampler", case.file);
        };
        assert_eq!(sampler.address_mode_u, case.address, "{}", case.file);
        assert_eq!(sampler.address_mode_v, case.address, "{}", case.file);
        assert_eq!(sampler.address_mode_w, case.address, "{}", case.file);
        assert_eq!(sampler.mag_filter, ImageFilterMode::Linear, "{}", case.file);
        assert_eq!(sampler.min_filter, ImageFilterMode::Linear, "{}", case.file);
        assert_eq!(sampler.mipmap_filter, case.mipmap_filter, "{}", case.file);
        assert_eq!(sampler.lod_min_clamp, 0.0, "{}", case.file);
        assert_eq!(sampler.lod_max_clamp, case.lod_max_clamp, "{}", case.file);
        assert_eq!(sampler.anisotropy_clamp, 1, "{}", case.file);
        assert!(sampler.compare.is_none(), "{}", case.file);
        assert!(sampler.border_color.is_none(), "{}", case.file);
    }
}

// ---------------------------------------------------------------------------
// Real Bevy loading of the golden fixture textures + 8 materials
// ---------------------------------------------------------------------------

fn new_asset_app() -> App {
    let asset_plugin = AssetPlugin {
        watch_for_changes_override: Some(false),
        use_asset_processor_override: Some(false),
        ..AssetPlugin::default()
    };
    let mut app = App::new();
    app.add_plugins((
        TaskPoolPlugin::default(),
        asset_plugin,
        ImagePlugin::default(),
    ));
    app.register_asset_loader(ImageLoader::new(CompressedImageFormats::NONE));
    while app.plugins_state() == PluginsState::Adding {
        bevy::tasks::tick_global_task_pools_on_main_thread();
    }
    app.finish();
    app.cleanup();
    app
}

fn parse_swizzle(value: &JsonValue) -> ChannelSwizzle {
    ChannelSwizzle::parse_channels(
        value.str("r"),
        value.str("g"),
        value.str("b"),
        value.str("a"),
    )
    .unwrap_or_else(|| panic!("invalid swizzle object: {value:?}"))
}

fn parse_rgb(value: &JsonValue) -> [f32; 3] {
    let values = value
        .as_arr()
        .unwrap_or_else(|| panic!("expected RGB array, got {value:?}"));
    assert_eq!(values.len(), 3);
    [
        values[0].as_f64().expect("r") as f32,
        values[1].as_f64().expect("g") as f32,
        values[2].as_f64().expect("b") as f32,
    ]
}

fn parse_material_config(value: &JsonValue) -> AnimeMaterialConfig {
    AnimeMaterialConfig {
        swizzle_packed_map_a: parse_swizzle(value.obj("swizzle_packed_map_a")),
        swizzle_packed_map_b: parse_swizzle(value.obj("swizzle_packed_map_b")),
        packed_map_b_role: PackedMapBRole::parse(value.str("packed_map_b_role"))
            .unwrap_or_else(|| panic!("invalid packed_map_b_role")),
        material_kind: AnimeMaterialKind::parse(value.str("material_kind"))
            .unwrap_or_else(|| panic!("invalid material_kind")),
        specular_color: parse_rgb(value.key("specular_color")),
        specular_intensity: value.f64("specular_intensity") as f32,
        matcap_tint: parse_rgb(value.key("matcap_tint")),
        matcap_layers: u32::try_from(value.i64("matcap_layers")).expect("matcap_layers"),
        ramp_shadow_range: value.f64("ramp_shadow_range") as f32,
        hair_shininess: 16.0,
        face_shadow_day_tint: None,
        face_shadow_night_tint: None,
        alpha_mode: bevy_hoyo_npr::AnimeAlphaMode::Opaque,
        alpha_multiplier: 1.0,
    }
}

fn lookup_image<'a>(
    textures: &'a HashMap<String, Image>,
    matcap_arrays: &'a HashMap<String, Image>,
    slot: &JsonValue,
) -> Option<&'a Image> {
    match slot {
        JsonValue::Null => None,
        JsonValue::Str(id) => textures
            .get(id)
            .or_else(|| matcap_arrays.get(id))
            .or_else(|| panic!("slot references unknown texture id `{id}`")),
        other => panic!("slot reference must be a string or null, got {other:?}"),
    }
}

#[test]
fn golden_textures_load_with_meta_and_all_eight_materials_validate_clean() {
    let mut app = new_asset_app();
    let golden_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fixtures/golden");
    let manifest_text = fs::read_to_string(golden_root.join("manifest.json"))
        .expect("golden manifest.json must be readable");
    let manifest = parse_json(&manifest_text).expect("golden manifest.json must be valid JSON");
    let manifest_label = "assets/fixtures/golden/manifest.json";

    // Load every golden texture through Bevy's ImageLoader + committed .meta.
    let mut pending: Vec<(String, Handle<Image>)> = Vec::new();
    {
        let server = app.world().resource::<AssetServer>();
        for texture in manifest.arr("textures") {
            let id = texture.str("id").to_string();
            let path = format!("fixtures/golden/{}", texture.str("path"));
            pending.push((id, server.load::<Image>(path)));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut all_loaded = false;
    while Instant::now() < deadline {
        app.update();
        let server = app.world().resource::<AssetServer>();
        let mut loaded_count = 0usize;
        for (id, handle) in &pending {
            match server.load_state(handle.id()) {
                LoadState::Loaded => loaded_count += 1,
                LoadState::Failed(error) => panic!("failed to load golden texture {id}: {error}"),
                _ => {}
            }
        }
        if loaded_count == pending.len() {
            all_loaded = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        all_loaded,
        "timed out loading golden textures with .meta; states={:?}",
        pending
            .iter()
            .map(|(id, handle)| {
                (
                    id.clone(),
                    format!(
                        "{:?}",
                        app.world()
                            .resource::<AssetServer>()
                            .load_state(handle.id())
                    ),
                )
            })
            .collect::<Vec<_>>()
    );

    // Sanity-check loaded formats derived from `.meta`.
    let mut textures: HashMap<String, Image> = HashMap::new();
    {
        let assets = app.world().resource::<Assets<Image>>();
        for (id, handle) in &pending {
            let image = assets
                .get(handle)
                .unwrap_or_else(|| panic!("loaded golden texture {id} missing from Assets<Image>"))
                .clone();
            let manifest_entry = manifest
                .arr("textures")
                .iter()
                .find(|entry| entry.str("id") == id)
                .expect("manifest entry");
            let expected_format = match manifest_entry.str("role") {
                "base_color" => TextureFormat::Rgba8UnormSrgb,
                "face_sdf" => TextureFormat::R16Unorm,
                _ => TextureFormat::Rgba8Unorm,
            };
            assert_eq!(
                image.texture_descriptor.format, expected_format,
                "{id}: .meta must select the expected runtime format"
            );
            assert_eq!(
                image.texture_descriptor.size.width,
                manifest_entry.i64("width") as u32,
                "{id}: width"
            );
            assert_eq!(
                image.texture_descriptor.size.height,
                manifest_entry.i64("height") as u32,
                "{id}: height"
            );
            assert_eq!(image.texture_descriptor.mip_level_count, 1, "{id}");
            textures.insert(id.clone(), image);
        }
    }
    assert_eq!(textures.len(), 14);

    // Assemble the runtime 2D array image described by matcap_arrays[0].
    let array_entry = &manifest.arr("matcap_arrays")[0];
    let layer_ids: Vec<&str> = array_entry
        .arr("layers")
        .iter()
        .map(|value| value.as_str().expect("layer id"))
        .collect();
    let mut matcap_array_images: HashMap<String, Image> = HashMap::new();
    {
        let layer_images: Vec<&Image> = layer_ids
            .iter()
            .map(|id| {
                textures
                    .get(*id)
                    .unwrap_or_else(|| panic!("missing matcap layer {id}"))
            })
            .collect();
        let first = layer_images[0];
        let width = array_entry.i64("width") as u32;
        let height = array_entry.i64("height") as u32;
        let mut array_image = Image::new_uninit(
            Extent3d {
                width,
                height,
                depth_or_array_layers: layer_ids.len() as u32,
            },
            TextureDimension::D2,
            TextureFormat::Rgba8Unorm,
            RenderAssetUsages::default(),
        );
        array_image.sampler = first.sampler.clone();
        array_image.texture_descriptor.mip_level_count = 1;
        let mut data = Vec::new();
        for layer in &layer_images {
            if let Some(bytes) = &layer.data {
                data.extend_from_slice(bytes);
            }
        }
        array_image.data = Some(data);
        matcap_array_images.insert(array_entry.str("id").to_string(), array_image);
    }

    // Validate all eight manifest materials with resolved loaded Images.
    let materials = manifest.arr("materials");
    assert_eq!(materials.len(), 8);
    let mut seen_ids = Vec::new();
    for material in materials {
        let id = material.str("id");
        seen_ids.push(id.to_string());
        let preset = AnimePreset::parse(material.str("preset"))
            .unwrap_or_else(|| panic!("{id}: unknown preset string"));
        let config = parse_material_config(material.obj("config"));
        let slots = material.obj("slots");
        let material_textures = MaterialTextures {
            base_color: lookup_image(&textures, &matcap_array_images, slots.key("base_color")),
            normal: lookup_image(&textures, &matcap_array_images, slots.key("normal")),
            packed_map_a: lookup_image(&textures, &matcap_array_images, slots.key("packed_map_a")),
            packed_map_b: lookup_image(&textures, &matcap_array_images, slots.key("packed_map_b")),
            ramp_lut: lookup_image(&textures, &matcap_array_images, slots.key("ramp_lut")),
            matcap_array: lookup_image(&textures, &matcap_array_images, slots.key("matcap_array")),
        };
        let diagnostics = validate_material_textures(
            preset,
            &config,
            &material_textures,
            manifest_label,
            Some(id),
            TextureValidationOptions::default(),
        );
        assert_clean(&diagnostics, &format!("golden material {id}"));
        let config_diagnostics =
            validate_material_config(preset, &config, manifest_label, Some(id));
        assert_clean(&config_diagnostics, &format!("golden config {id}"));
    }
    assert_eq!(
        seen_ids,
        vec![
            "genshin_body",
            "genshin_face",
            "genshin_hair",
            "genshin_metal",
            "zzz_body",
            "zzz_face",
            "zzz_hair",
            "zzz_metal",
        ]
    );
}

// ---------------------------------------------------------------------------
// Plugin, message/event emission and structured logging
// ---------------------------------------------------------------------------

#[derive(Resource, Default)]
struct CollectedDiagnostics(Vec<AssetDiagnostic>);

#[test]
fn diagnostics_plugin_buffers_messages_and_logs_structured_fields() {
    #[derive(Clone, Default)]
    struct LogCapture(Arc<Mutex<Vec<String>>>);
    struct FieldVisitor(String);
    impl Visit for FieldVisitor {
        fn record_str(&mut self, field: &Field, value: &str) {
            if field.name() == "message" {
                self.0.push_str(value);
            } else {
                self.0.push_str(&format!(" {}={value}", field.name()));
            }
        }
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0.push_str(&format!("{value:?}"));
            } else {
                self.0.push_str(&format!(" {}={value:?}", field.name()));
            }
        }
    }
    impl<S> bevy::log::tracing_subscriber::Layer<S> for LogCapture
    where
        S: Subscriber + for<'a> bevy::log::tracing_subscriber::registry::LookupSpan<'a>,
    {
        fn on_event(
            &self,
            event: &TracingEvent<'_>,
            _context: bevy::log::tracing_subscriber::layer::Context<'_, S>,
        ) {
            let mut visitor = FieldVisitor(String::new());
            event.record(&mut visitor);
            if let Ok(mut records) = self.0.lock() {
                records.push(format!("[{}] {}", event.metadata().level(), visitor.0));
            }
        }
    }

    let capture = LogCapture::default();
    let subscriber = bevy::log::tracing_subscriber::registry().with(capture.clone());
    let _guard = tracing::subscriber::set_default(subscriber);

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AnimeAssetDiagnosticsPlugin));
    app.init_resource::<CollectedDiagnostics>();
    app.add_systems(
        Update,
        |mut reader: MessageReader<AnimeAssetDiagnosticEvent>,
         mut collected: ResMut<CollectedDiagnostics>| {
            for message in reader.read() {
                collected.0.push(message.diagnostic.clone());
            }
        },
    );

    let diagnostic = AssetDiagnostic::new(
        AssetDiagnosticCode::ColorSpaceMismatch,
        "fixtures/golden/textures/normal.png",
        Some(AnimeTextureSlot::Normal),
        Some("zzz_body"),
        "test diagnostic",
    );
    assert!(
        app.world()
            .contains_resource::<Messages<AnimeAssetDiagnosticEvent>>()
    );
    app.world_mut()
        .write_message(AnimeAssetDiagnosticEvent::from(diagnostic.clone()));
    app.update();

    let collected = app.world().resource::<CollectedDiagnostics>();
    assert_eq!(collected.0, vec![diagnostic.clone()]);

    // `emit_diagnostics` logs structured fields and triggers observer events.
    let observed = Arc::new(Mutex::new(0usize));
    let observed_clone = observed.clone();
    app.world_mut()
        .add_observer(move |_event: On<AnimeAssetDiagnosticEvent>| {
            if let Ok(mut count) = observed_clone.lock() {
                *count += 1;
            }
        });
    bevy_hoyo_npr::emit_diagnostics(app.world_mut(), std::slice::from_ref(&diagnostic));
    assert_eq!(*observed.lock().expect("observed mutex"), 1);

    // Direct message-buffer helper logs as well.
    let mut messages = Messages::<AnimeAssetDiagnosticEvent>::default();
    write_diagnostic_message(&mut messages, diagnostic.clone());
    assert_eq!(messages.len(), 1);

    let records = capture.0.lock().expect("log mutex");
    assert!(
        records.iter().any(|record| {
            record.contains("WARN")
                && record.contains("code=ColorSpaceMismatch")
                && record.contains("asset=fixtures/golden/textures/normal.png")
                && record.contains("slot=Normal")
                && record.contains("material=zzz_body")
        }),
        "expected structured warn log with code/asset/slot/material, got: {records:?}"
    );
}
