//! Runtime asset diagnostics (`MAT-07`).
//!
//! This module is the single runtime enforcement point for
//! `docs/asset_spec.md` §4 (texture colour space, mipmap, address mode,
//! compression, channel/bit-depth and dimension constraints) and §4.1 (frozen
//! diagnostic codes and structures).
//!
//! The validators are pure functions over descriptor data so they can be
//! tested on CPU and reused by the offline asset tooling; [`TextureDescriptorInfo`]
//! captures the relevant fields of a Bevy [`Image`]. Callers emit the returned
//! diagnostics through [`emit_diagnostic`] / [`emit_diagnostics`], which log
//! structured `warn!`/`error!` records and send [`AnimeAssetDiagnosticEvent`]
//! messages and observer events. [`AnimeAssetDiagnosticsPlugin`] registers the
//! message type and is mounted by `MAT-02` (`AnimeAssetPlugin` /
//! `AnimeCharacterPlugin`) and `MAT-08`.

use bevy::{
    image::{Image, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor},
    log::{error, warn},
    prelude::*,
    render::render_resource::{AstcBlock, AstcChannel, TextureDimension, TextureFormat},
};

use crate::{AnimeMaterialConfig, AnimePreset, AnimeTextureSlot, PackedMapBRole};

/// Maximum supported MatCap layer count (`docs/asset_spec.md` §3.9).
pub const MATCAP_LAYERS_RANGE: core::ops::RangeInclusive<u32> = 1..=8;

/// Minimum `ramp_shadow_range` required by the Genshin Ramp sampling formula
/// (`docs/asset_spec.md` §3.2; must also be finite).
pub const MIN_RAMP_SHADOW_RANGE: f32 = 0.003;

/// Floating-point tolerance for `_SMOOTH_NORMAL` bounds (`docs/asset_spec.md` §6.1).
pub const SMOOTH_NORMAL_TOLERANCE: f32 = 1e-5;

/// glTF accessor type required for `_SMOOTH_NORMAL` (`VEC4`).
pub const SMOOTH_NORMAL_ACCESSOR_TYPE: &str = "VEC4";

/// glTF `componentType` for FLOAT (`5126`).
pub const FLOAT_COMPONENT_TYPE: u32 = 5126;

/// Target for structured diagnostic logs.
pub const DIAGNOSTIC_LOG_TARGET: &str = "bevy_hoyo_npr::assets::diagnostics";

/// Frozen diagnostic code set from `docs/asset_spec.md` §4.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssetDiagnosticCode {
    ColorSpaceMismatch,
    MipmapForbidden,
    AddressModeNotClamp,
    CompressionForbidden,
    BitDepthMismatch,
    ChannelCountMismatch,
    DimensionMismatch,
    MissingSlot,
    UnsupportedSlotRole,
    UnknownPreset,
    InvalidConfig,
    InvalidSmoothNormal,
}

impl AssetDiagnosticCode {
    /// All diagnostic codes in the frozen declaration order.
    pub const ALL: [Self; 12] = [
        Self::ColorSpaceMismatch,
        Self::MipmapForbidden,
        Self::AddressModeNotClamp,
        Self::CompressionForbidden,
        Self::BitDepthMismatch,
        Self::ChannelCountMismatch,
        Self::DimensionMismatch,
        Self::MissingSlot,
        Self::UnsupportedSlotRole,
        Self::UnknownPreset,
        Self::InvalidConfig,
        Self::InvalidSmoothNormal,
    ];

    /// Canonical diagnostic code string (also used in logs and CLI JSON).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ColorSpaceMismatch => "ColorSpaceMismatch",
            Self::MipmapForbidden => "MipmapForbidden",
            Self::AddressModeNotClamp => "AddressModeNotClamp",
            Self::CompressionForbidden => "CompressionForbidden",
            Self::BitDepthMismatch => "BitDepthMismatch",
            Self::ChannelCountMismatch => "ChannelCountMismatch",
            Self::DimensionMismatch => "DimensionMismatch",
            Self::MissingSlot => "MissingSlot",
            Self::UnsupportedSlotRole => "UnsupportedSlotRole",
            Self::UnknownPreset => "UnknownPreset",
            Self::InvalidConfig => "InvalidConfig",
            Self::InvalidSmoothNormal => "InvalidSmoothNormal",
        }
    }

    /// Whether this diagnostic is logged at `error!` level instead of `warn!`.
    ///
    /// Structural failures (missing slots, unsupported roles/configs, unknown
    /// presets and invalid smooth normals) are errors; texture-format property
    /// mismatches are warnings.
    pub const fn is_error(self) -> bool {
        matches!(
            self,
            Self::MissingSlot
                | Self::UnsupportedSlotRole
                | Self::UnknownPreset
                | Self::InvalidConfig
                | Self::InvalidSmoothNormal
        )
    }
}

impl core::fmt::Display for AssetDiagnosticCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Frozen diagnostic record from `docs/asset_spec.md` §4.1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetDiagnostic {
    /// Frozen diagnostic code.
    pub code: AssetDiagnosticCode,
    /// Manifest-relative or logical asset path.
    pub asset: String,
    /// Offending material texture slot, when applicable.
    pub slot: Option<AnimeTextureSlot>,
    /// Material id / glTF material name, when applicable.
    pub material: Option<String>,
    /// Human-readable explanation.
    pub message: String,
}

impl AssetDiagnostic {
    /// Construct a diagnostic with the frozen five-field layout.
    pub fn new(
        code: AssetDiagnosticCode,
        asset: impl Into<String>,
        slot: Option<AnimeTextureSlot>,
        material: Option<&str>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            asset: asset.into(),
            slot,
            material: material.map(str::to_owned),
            message: message.into(),
        }
    }
}

/// Frozen diagnostic event/message wrapper from `docs/asset_spec.md` §4.1.
///
/// Bevy 0.20 renamed buffered `Event`s to [`Message`]s, while `Event` remains
/// the observer-trigger type. The type implements both so buffered readers
/// (`MessageReader`) and observers (`On<AnimeAssetDiagnosticEvent>`) can consume
/// the same payload with the documented field layout.
#[derive(Message, Event, Clone, Debug, PartialEq, Eq)]
pub struct AnimeAssetDiagnosticEvent {
    pub diagnostic: AssetDiagnostic,
}

impl From<AssetDiagnostic> for AnimeAssetDiagnosticEvent {
    fn from(diagnostic: AssetDiagnostic) -> Self {
        Self { diagnostic }
    }
}

/// Registers [`AnimeAssetDiagnosticEvent`] with the Bevy app.
///
/// Mounted by `MAT-02` (`AnimeAssetPlugin` / `AnimeCharacterPlugin`) and
/// `MAT-08`; standalone consumers may also add it directly.
#[derive(Clone, Copy, Debug, Default)]
pub struct AnimeAssetDiagnosticsPlugin;

impl Plugin for AnimeAssetDiagnosticsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<AnimeAssetDiagnosticEvent>();
    }
}

/// Emits a structured diagnostic log record without touching the ECS.
pub fn log_diagnostic(diagnostic: &AssetDiagnostic) {
    let code = diagnostic.code.as_str();
    let asset = diagnostic.asset.as_str();
    let slot = diagnostic
        .slot
        .map(AnimeTextureSlot::as_str)
        .unwrap_or("None");
    let material = diagnostic.material.as_deref().unwrap_or("None");
    let message = diagnostic.message.as_str();
    if diagnostic.code.is_error() {
        error!(
            target: DIAGNOSTIC_LOG_TARGET,
            code, asset, slot, material, message,
            "asset diagnostic"
        );
    } else {
        warn!(
            target: DIAGNOSTIC_LOG_TARGET,
            code, asset, slot, material, message,
            "asset diagnostic"
        );
    }
}

/// Logs `diagnostic`, sends it as an [`AnimeAssetDiagnosticEvent`] message
/// (when the message resource is installed) and triggers it for observers.
pub fn emit_diagnostic(world: &mut World, diagnostic: AssetDiagnostic) {
    log_diagnostic(&diagnostic);
    let event = AnimeAssetDiagnosticEvent { diagnostic };
    if world.contains_resource::<Messages<AnimeAssetDiagnosticEvent>>() {
        let _ = world.write_message(event.clone());
    }
    world.trigger(event);
}

/// Convenience wrapper that emits every diagnostic in order.
pub fn emit_diagnostics(world: &mut World, diagnostics: &[AssetDiagnostic]) {
    for diagnostic in diagnostics {
        emit_diagnostic(world, diagnostic.clone());
    }
}

/// Inserts a diagnostic message into a registered message buffer after logging.
pub fn write_diagnostic_message(
    messages: &mut Messages<AnimeAssetDiagnosticEvent>,
    diagnostic: AssetDiagnostic,
) {
    log_diagnostic(&diagnostic);
    messages.write(AnimeAssetDiagnosticEvent { diagnostic });
}

// ---------------------------------------------------------------------------
// Pure descriptor and validation types
// ---------------------------------------------------------------------------

/// Pure CPU snapshot of the Bevy [`Image`] fields relevant to diagnostics.
#[derive(Clone, Debug, PartialEq)]
pub struct TextureDescriptorInfo {
    /// Texture width in pixels.
    pub width: u32,
    /// Texture height in pixels.
    pub height: u32,
    /// Array layers / depth (`Extent3d::depth_or_array_layers`).
    pub array_layers: u32,
    /// Texture dimension (`D2` for regular and 2D array textures).
    pub dimension: TextureDimension,
    /// wgpu texture format (carries the sRGB suffix for colour space).
    pub format: TextureFormat,
    /// Number of mip levels in the runtime texture descriptor.
    pub mip_level_count: u32,
    /// Effective sampler settings. `ImageSampler::Default` is normalised to
    /// Bevy 0.20's `ImagePlugin::default()` sampler (`ImageSamplerDescriptor::linear()`).
    pub sampler: ImageSamplerDescriptor,
}

impl TextureDescriptorInfo {
    /// Build a single-layer, single-mip 2D descriptor snapshot.
    pub fn new(
        width: u32,
        height: u32,
        format: TextureFormat,
        sampler: ImageSamplerDescriptor,
    ) -> Self {
        Self {
            width,
            height,
            array_layers: 1,
            dimension: TextureDimension::D2,
            format,
            mip_level_count: 1,
            sampler,
        }
    }

    /// Capture the diagnostic-relevant fields of a Bevy [`Image`].
    pub fn from_image(image: &Image) -> Self {
        let descriptor = &image.texture_descriptor;
        let sampler = match &image.sampler {
            ImageSampler::Descriptor(sampler) => sampler.clone(),
            ImageSampler::Default => ImageSamplerDescriptor::linear(),
        };
        Self {
            width: descriptor.size.width,
            height: descriptor.size.height,
            array_layers: descriptor.size.depth_or_array_layers,
            dimension: descriptor.dimension,
            format: descriptor.format,
            mip_level_count: descriptor.mip_level_count,
            sampler,
        }
    }
}

/// Options that affect required-slot checks without changing the material config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureValidationOptions {
    /// Whether MatCap is enabled for this material/camera quality tier.
    ///
    /// `PcHigh`/`MobileMedium` keep this `true`; low tiers such as `WebLow`
    /// disable `matcap_array` and pass `false`, so a missing MatCap is never
    /// misreported as `MissingSlot`.
    pub matcap_enabled: bool,
}

impl Default for TextureValidationOptions {
    fn default() -> Self {
        Self {
            matcap_enabled: true,
        }
    }
}

/// Resolved per-slot runtime [`Image`] references for one material.
///
/// A `None` entry means the slot is unbound or its handle was not loaded yet;
/// required slots then produce `MissingSlot`.
#[derive(Clone, Copy, Debug, Default)]
pub struct MaterialTextures<'a> {
    pub base_color: Option<&'a Image>,
    pub normal: Option<&'a Image>,
    pub packed_map_a: Option<&'a Image>,
    pub packed_map_b: Option<&'a Image>,
    pub ramp_lut: Option<&'a Image>,
    pub matcap_array: Option<&'a Image>,
}

#[derive(Default)]
struct DiagnosticSink {
    diagnostics: Vec<AssetDiagnostic>,
}

impl DiagnosticSink {
    fn push(
        &mut self,
        code: AssetDiagnosticCode,
        asset: &str,
        slot: Option<AnimeTextureSlot>,
        material: Option<&str>,
        message: impl Into<String>,
    ) {
        let diagnostic = AssetDiagnostic::new(code, asset, slot, material, message);
        if !self.diagnostics.contains(&diagnostic) {
            self.diagnostics.push(diagnostic);
        }
    }

    fn extend(&mut self, diagnostics: Vec<AssetDiagnostic>) {
        for diagnostic in diagnostics {
            if !self.diagnostics.contains(&diagnostic) {
                self.diagnostics.push(diagnostic);
            }
        }
    }

    fn finish(self) -> Vec<AssetDiagnostic> {
        self.diagnostics
    }
}

// ---------------------------------------------------------------------------
// Configuration and preset validation
// ---------------------------------------------------------------------------

/// Parse a preset string into [`AnimePreset`], returning an `UnknownPreset`
/// diagnostic instead of panicking or silently defaulting.
pub fn parse_preset_with_diagnostics(
    value: &str,
    asset: &str,
    material: Option<&str>,
) -> Result<AnimePreset, AssetDiagnostic> {
    AnimePreset::parse(value).ok_or_else(|| {
        AssetDiagnostic::new(
            AssetDiagnosticCode::UnknownPreset,
            asset,
            None,
            material,
            format!("unknown preset `{value}`; expected `GenshinClassic` or `ZzzHybridPbr`"),
        )
    })
}

/// Validate preset-independent and preset-dependent [`AnimeMaterialConfig`]
/// constraints, including incompatible explicit `packed_map_b_role`.
pub fn validate_material_config(
    preset: AnimePreset,
    config: &AnimeMaterialConfig,
    asset: &str,
    material: Option<&str>,
) -> Vec<AssetDiagnostic> {
    let mut sink = DiagnosticSink::default();

    if !MATCAP_LAYERS_RANGE.contains(&config.matcap_layers) {
        sink.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            None,
            material,
            format!(
                "matcap_layers must be in 1..=8, got {}",
                config.matcap_layers
            ),
        );
    }

    if !config.ramp_shadow_range.is_finite() || config.ramp_shadow_range <= MIN_RAMP_SHADOW_RANGE {
        sink.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            None,
            material,
            format!(
                "ramp_shadow_range must be finite and greater than {MIN_RAMP_SHADOW_RANGE}, got {}",
                config.ramp_shadow_range
            ),
        );
    }

    if !config.has_compatible_packed_map_b_role(preset) {
        let expected = PackedMapBRole::Auto.resolve(preset, config.material_kind);
        sink.push(
            AssetDiagnosticCode::UnsupportedSlotRole,
            asset,
            Some(AnimeTextureSlot::PackedMapB),
            material,
            format!(
                "packed_map_b_role `{}` is incompatible with preset `{}` for material kind `{}` (expected `{}` or `Auto`)",
                config.packed_map_b_role.as_str(),
                preset.as_str(),
                config.material_kind.as_str(),
                expected.as_str(),
            ),
        );
    }

    sink.finish()
}

// ---------------------------------------------------------------------------
// Texture descriptor validation
// ---------------------------------------------------------------------------

fn is_color_safe_compression(format: TextureFormat) -> bool {
    matches!(
        format,
        TextureFormat::Bc7RgbaUnorm
            | TextureFormat::Bc7RgbaUnormSrgb
            | TextureFormat::Etc2Rgba8Unorm
            | TextureFormat::Etc2Rgba8UnormSrgb
    ) || matches!(
        format,
        TextureFormat::Astc {
            block: AstcBlock::B4x4,
            channel: AstcChannel::Unorm | AstcChannel::UnormSrgb,
        }
    )
}

fn is_normal_compression_allowed(format: TextureFormat) -> bool {
    matches!(
        format,
        TextureFormat::Bc5RgUnorm
            | TextureFormat::Bc5RgSnorm
            | TextureFormat::EacRg11Unorm
            | TextureFormat::EacRg11Snorm
    ) || matches!(
        format,
        TextureFormat::Astc {
            channel: AstcChannel::Unorm,
            ..
        }
    )
}

fn format_has_16_or_float_depth(format: TextureFormat) -> bool {
    matches!(
        format,
        TextureFormat::R16Unorm
            | TextureFormat::R16Snorm
            | TextureFormat::R16Uint
            | TextureFormat::R16Sint
            | TextureFormat::R16Float
            | TextureFormat::Rg16Unorm
            | TextureFormat::Rg16Snorm
            | TextureFormat::Rg16Uint
            | TextureFormat::Rg16Sint
            | TextureFormat::Rg16Float
            | TextureFormat::Rgba16Unorm
            | TextureFormat::Rgba16Snorm
            | TextureFormat::Rgba16Uint
            | TextureFormat::Rgba16Sint
            | TextureFormat::Rgba16Float
            | TextureFormat::R32Float
            | TextureFormat::Rg32Float
            | TextureFormat::Rgba32Float
    )
}

fn is_strict_sampling_slot(slot: AnimeTextureSlot, role: PackedMapBRole) -> bool {
    slot == AnimeTextureSlot::RampLut
        || slot == AnimeTextureSlot::MatcapArray
        || (slot == AnimeTextureSlot::PackedMapB && role == PackedMapBRole::FaceSdf)
}

/// Validate one texture slot descriptor against the frozen §4 constraints.
///
/// The function is pure: it reads only the descriptor snapshot, `preset` and
/// `config`, and returns diagnostics without logging or emitting. The asset
/// argument is the manifest-relative or logical texture path used in
/// diagnostics.
pub fn validate_texture_descriptor(
    preset: AnimePreset,
    config: &AnimeMaterialConfig,
    slot: AnimeTextureSlot,
    info: &TextureDescriptorInfo,
    asset: &str,
    material: Option<&str>,
) -> Vec<AssetDiagnostic> {
    let mut sink = DiagnosticSink::default();
    let role = config.resolved_packed_map_b_role(preset);

    // Incompatible explicit packed_map_b roles must fail without silently
    // reinterpreting the texture under another role.
    if slot == AnimeTextureSlot::PackedMapB && !config.has_compatible_packed_map_b_role(preset) {
        let expected = PackedMapBRole::Auto.resolve(preset, config.material_kind);
        sink.push(
            AssetDiagnosticCode::UnsupportedSlotRole,
            asset,
            Some(AnimeTextureSlot::PackedMapB),
            material,
            format!(
                "packed_map_b_role `{}` is incompatible with preset `{}` for material kind `{}` (expected `{}` or `Auto`)",
                config.packed_map_b_role.as_str(),
                preset.as_str(),
                config.material_kind.as_str(),
                expected.as_str(),
            ),
        );
        return sink.finish();
    }

    if slot == AnimeTextureSlot::MatcapArray && preset == AnimePreset::GenshinClassic {
        sink.push(
            AssetDiagnosticCode::UnsupportedSlotRole,
            asset,
            Some(AnimeTextureSlot::MatcapArray),
            material,
            "GenshinClassic materials must not bind a valid matcap_array (HAS_MATCAP_ARRAY is always false)",
        );
        return sink.finish();
    }

    // Colour space: only base_color is sRGB; every other slot/role is Linear.
    let expected_srgb = slot == AnimeTextureSlot::BaseColor;
    if info.format.is_srgb() != expected_srgb {
        sink.push(
            AssetDiagnosticCode::ColorSpaceMismatch,
            asset,
            Some(slot),
            material,
            format!(
                "slot `{}` requires a {} texture format, got {:?}",
                slot.as_str(),
                if expected_srgb { "sRGB" } else { "Linear" },
                info.format
            ),
        );
    }

    let strict_sampling = is_strict_sampling_slot(slot, role);

    // Address modes.
    let mut bad_axes = Vec::new();
    for (axis, mode) in [
        ("u", info.sampler.address_mode_u),
        ("v", info.sampler.address_mode_v),
        ("w", info.sampler.address_mode_w),
    ] {
        let allowed = if strict_sampling {
            mode == ImageAddressMode::ClampToEdge
        } else {
            matches!(
                mode,
                ImageAddressMode::ClampToEdge | ImageAddressMode::Repeat
            )
        };
        if !allowed {
            bad_axes.push(format!("address_mode_{axis}={mode:?}"));
        }
    }
    if !bad_axes.is_empty() {
        let requirement = if strict_sampling {
            "ClampToEdge"
        } else {
            "ClampToEdge or Repeat"
        };
        sink.push(
            AssetDiagnosticCode::AddressModeNotClamp,
            asset,
            Some(slot),
            material,
            format!(
                "slot `{}` requires {requirement} addressing, got {}",
                slot.as_str(),
                bad_axes.join(", ")
            ),
        );
    }

    // Mipmap constraints for Ramp / FaceSDF / MatCap.
    if strict_sampling {
        let mut reasons = Vec::new();
        if info.mip_level_count != 1 {
            reasons.push(format!(
                "mip_level_count={} (expected 1)",
                info.mip_level_count
            ));
        }
        if info.sampler.mipmap_filter != ImageFilterMode::Nearest {
            reasons.push(format!(
                "mipmap_filter={:?} (expected Nearest)",
                info.sampler.mipmap_filter
            ));
        }
        if info.sampler.lod_max_clamp != 0.0 {
            reasons.push(format!(
                "lod_max_clamp={} (expected 0.0)",
                info.sampler.lod_max_clamp
            ));
        }
        if !reasons.is_empty() {
            sink.push(
                AssetDiagnosticCode::MipmapForbidden,
                asset,
                Some(slot),
                material,
                format!(
                    "slot `{}` forbids mipmaps: {}",
                    slot.as_str(),
                    reasons.join(", ")
                ),
            );
        }
    }

    // Compression rules.
    if info.format.is_compressed() {
        let allowed = match slot {
            AnimeTextureSlot::BaseColor => is_color_safe_compression(info.format),
            AnimeTextureSlot::Normal => is_normal_compression_allowed(info.format),
            _ => false,
        };
        if !allowed {
            let detail = match slot {
                AnimeTextureSlot::BaseColor => {
                    "only BC7 / ETC2 RGBA8 / ASTC 4x4 colour-safe block compression is allowed"
                }
                AnimeTextureSlot::Normal => {
                    "only BC5 / ETC2 RG8 (EAC RG11) / ASTC Linear variants are allowed"
                }
                _ => "block-compressed formats are forbidden (lossless only)",
            };
            sink.push(
                AssetDiagnosticCode::CompressionForbidden,
                asset,
                Some(slot),
                material,
                format!(
                    "slot `{}` cannot use compressed format {:?}: {detail}",
                    slot.as_str(),
                    info.format
                ),
            );
        }
    }

    // Sampling filters: every slot samples with Linear mag/min filtering.
    if info.sampler.mag_filter != ImageFilterMode::Linear
        || info.sampler.min_filter != ImageFilterMode::Linear
    {
        sink.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            None,
            material,
            format!(
                "slot `{}` requires Linear mag/min filtering, got mag_filter={:?}, min_filter={:?}",
                slot.as_str(),
                info.sampler.mag_filter,
                info.sampler.min_filter
            ),
        );
    }

    validate_slot_channels_and_dimensions(
        preset, config, slot, role, info, asset, material, &mut sink,
    );

    sink.finish()
}

#[allow(clippy::too_many_arguments)]
fn validate_slot_channels_and_dimensions(
    preset: AnimePreset,
    config: &AnimeMaterialConfig,
    slot: AnimeTextureSlot,
    role: PackedMapBRole,
    info: &TextureDescriptorInfo,
    asset: &str,
    material: Option<&str>,
    sink: &mut DiagnosticSink,
) {
    let compressed = info.format.is_compressed();
    let channels = info.format.components();

    match slot {
        AnimeTextureSlot::BaseColor => {
            if !compressed && !(3..=4).contains(&channels) {
                sink.push(
                    AssetDiagnosticCode::ChannelCountMismatch,
                    asset,
                    Some(slot),
                    material,
                    format!(
                        "base_color requires 3 or 4 channels, got {channels} ({:?})",
                        info.format
                    ),
                );
            }
        }
        AnimeTextureSlot::Normal => {
            if !compressed && !(3..=4).contains(&channels) {
                sink.push(
                    AssetDiagnosticCode::ChannelCountMismatch,
                    asset,
                    Some(slot),
                    material,
                    format!(
                        "normal requires 3 or 4 channels (RGB tangent-space normal with A=1), got {channels} ({:?})",
                        info.format
                    ),
                );
            }
        }
        AnimeTextureSlot::PackedMapA => {
            if !compressed && channels != 4 {
                sink.push(
                    AssetDiagnosticCode::ChannelCountMismatch,
                    asset,
                    Some(slot),
                    material,
                    format!(
                        "packed_map_a requires RGBA8 (4 channels), got {channels} ({:?})",
                        info.format
                    ),
                );
            }
        }
        AnimeTextureSlot::PackedMapB => match role {
            PackedMapBRole::FaceSdf => {
                if !compressed {
                    if channels != 1 {
                        sink.push(
                            AssetDiagnosticCode::ChannelCountMismatch,
                            asset,
                            Some(slot),
                            material,
                            format!(
                                "FaceSDF requires a single-channel grayscale texture, got {channels} channel(s) ({:?})",
                                info.format
                            ),
                        );
                    }
                    if !format_has_16_or_float_depth(info.format) {
                        sink.push(
                            AssetDiagnosticCode::BitDepthMismatch,
                            asset,
                            Some(slot),
                            material,
                            format!(
                                "FaceSDF requires 16-bit grayscale (R16Unorm) or equivalent lossless 16-bit/float single-channel format, got {:?}",
                                info.format
                            ),
                        );
                    }
                }
            }
            PackedMapBRole::MetalMap | PackedMapBRole::HairSpec | PackedMapBRole::Mix0 => {
                if !compressed && channels != 4 {
                    sink.push(
                        AssetDiagnosticCode::ChannelCountMismatch,
                        asset,
                        Some(slot),
                        material,
                        format!(
                            "packed_map_b role `{}` requires RGBA8 (4 channels), got {channels} ({:?})",
                            role.as_str(),
                            info.format
                        ),
                    );
                }
            }
            PackedMapBRole::Unused | PackedMapBRole::Auto => {
                // Unused slots are ignored by Genshin Body materials; Auto is
                // resolved by `resolved_packed_map_b_role` above.
            }
        },
        AnimeTextureSlot::RampLut => {
            if !compressed && !(3..=4).contains(&channels) {
                sink.push(
                    AssetDiagnosticCode::ChannelCountMismatch,
                    asset,
                    Some(slot),
                    material,
                    format!(
                        "ramp_lut requires RGBA8/RGB8 (3 or 4 channels), got {channels} ({:?})",
                        info.format
                    ),
                );
            }
            // GenshinClassic accepts both the frozen 256x10 10-row day/night
            // Ramp and the official 256x20 texture (each logical row is stored
            // as two identical physical rows). The shader samples normalized
            // row centers `(row + 0.5) / 10`, which lands exactly between the
            // duplicate pair on a 256x20 ramp and linearly blends identical
            // colors, so 20-row sampling is identical to 10-row sampling.
            let size_ok = match preset {
                AnimePreset::GenshinClassic => info.width == 256 && matches!(info.height, 10 | 20),
                AnimePreset::ZzzHybridPbr => info.width == 256 && info.height == 25,
            };
            let expected = match preset {
                AnimePreset::GenshinClassic => "256x10 or 256x20",
                AnimePreset::ZzzHybridPbr => "256x25",
            };
            let mut reasons = Vec::new();
            if info.dimension != TextureDimension::D2 {
                reasons.push(format!("dimension={:?} (expected D2)", info.dimension));
            }
            if info.array_layers != 1 {
                reasons.push(format!("array_layers={} (expected 1)", info.array_layers));
            }
            if !size_ok {
                reasons.push(format!(
                    "size={}x{} (expected {expected} for `{}`)",
                    info.width,
                    info.height,
                    preset.as_str()
                ));
            }
            if !reasons.is_empty() {
                sink.push(
                    AssetDiagnosticCode::DimensionMismatch,
                    asset,
                    Some(slot),
                    material,
                    format!("ramp_lut dimensions invalid: {}", reasons.join(", ")),
                );
            }
        }
        AnimeTextureSlot::MatcapArray => {
            if !compressed && channels != 4 {
                sink.push(
                    AssetDiagnosticCode::ChannelCountMismatch,
                    asset,
                    Some(slot),
                    material,
                    format!(
                        "matcap_array requires RGBA8 (4 channels), got {channels} ({:?})",
                        info.format
                    ),
                );
            }
            let mut reasons = Vec::new();
            if info.dimension != TextureDimension::D2 {
                reasons.push(format!("dimension={:?} (expected D2)", info.dimension));
            }
            if !MATCAP_LAYERS_RANGE.contains(&info.array_layers) {
                reasons.push(format!(
                    "array_layers={} (expected 1..=8)",
                    info.array_layers
                ));
            }
            if !reasons.is_empty() {
                sink.push(
                    AssetDiagnosticCode::DimensionMismatch,
                    asset,
                    Some(slot),
                    material,
                    format!("matcap_array layout invalid: {}", reasons.join(", ")),
                );
            }
            if info.array_layers > 0 && config.matcap_layers > info.array_layers {
                sink.push(
                    AssetDiagnosticCode::InvalidConfig,
                    asset,
                    None,
                    material,
                    format!(
                        "matcap_layers ({}) exceeds matcap_array actual layer count ({})",
                        config.matcap_layers, info.array_layers
                    ),
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Material-level validation
// ---------------------------------------------------------------------------

fn validate_bound_slot(
    preset: AnimePreset,
    config: &AnimeMaterialConfig,
    slot: AnimeTextureSlot,
    image: &Image,
    asset: &str,
    material: Option<&str>,
) -> Vec<AssetDiagnostic> {
    let info = TextureDescriptorInfo::from_image(image);
    validate_texture_descriptor(preset, config, slot, &info, asset, material)
}

#[allow(clippy::too_many_arguments)]
fn require_slot(
    sink: &mut DiagnosticSink,
    preset: AnimePreset,
    config: &AnimeMaterialConfig,
    slot: AnimeTextureSlot,
    present: bool,
    required: bool,
    asset: &str,
    material: Option<&str>,
) {
    if required && !present {
        sink.push(
            AssetDiagnosticCode::MissingSlot,
            asset,
            Some(slot),
            material,
            format!(
                "required slot `{}` is missing or unloaded for preset `{}` (material `{}`)",
                slot.as_str(),
                preset.as_str(),
                config.material_kind.as_str()
            ),
        );
    }
}

/// Validate all six slots of a material against its preset and config.
///
/// Required slots follow `docs/asset_spec.md` §2.1/§2.2:
/// - `base_color`, `packed_map_a` and `ramp_lut` are always required;
/// - `normal` is optional in `GenshinClassic` and required in `ZzzHybridPbr`;
/// - `packed_map_b` is required whenever the resolved role is not `Unused`;
/// - `matcap_array` is forbidden on `GenshinClassic`, optional on ZZZ `Face`
///   (never required) and required for ZZZ `Body`/`Hair`/`Metal` only while
///   MatCap is enabled (`TextureValidationOptions::matcap_enabled`; low tiers
///   such as `WebLow` disable it without triggering `MissingSlot`).
pub fn validate_material_textures(
    preset: AnimePreset,
    config: &AnimeMaterialConfig,
    textures: &MaterialTextures<'_>,
    asset: &str,
    material: Option<&str>,
    options: TextureValidationOptions,
) -> Vec<AssetDiagnostic> {
    let mut sink = DiagnosticSink::default();
    sink.extend(validate_material_config(preset, config, asset, material));

    let role_compatible = config.has_compatible_packed_map_b_role(preset);
    let resolved_role = config.resolved_packed_map_b_role(preset);

    // BaseColor.
    let base_present = textures.base_color.is_some();
    require_slot(
        &mut sink,
        preset,
        config,
        AnimeTextureSlot::BaseColor,
        base_present,
        true,
        asset,
        material,
    );
    if let Some(image) = textures.base_color {
        sink.extend(validate_bound_slot(
            preset,
            config,
            AnimeTextureSlot::BaseColor,
            image,
            asset,
            material,
        ));
    }

    // Normal.
    let normal_present = textures.normal.is_some();
    require_slot(
        &mut sink,
        preset,
        config,
        AnimeTextureSlot::Normal,
        normal_present,
        preset == AnimePreset::ZzzHybridPbr,
        asset,
        material,
    );
    if let Some(image) = textures.normal {
        sink.extend(validate_bound_slot(
            preset,
            config,
            AnimeTextureSlot::Normal,
            image,
            asset,
            material,
        ));
    }

    // PackedMapA.
    let packed_a_present = textures.packed_map_a.is_some();
    require_slot(
        &mut sink,
        preset,
        config,
        AnimeTextureSlot::PackedMapA,
        packed_a_present,
        true,
        asset,
        material,
    );
    if let Some(image) = textures.packed_map_a {
        sink.extend(validate_bound_slot(
            preset,
            config,
            AnimeTextureSlot::PackedMapA,
            image,
            asset,
            material,
        ));
    }

    // PackedMapB. Incompatible roles were already reported by config
    // validation and must not be reinterpreted; Unused slots are ignored.
    if role_compatible && resolved_role != PackedMapBRole::Unused {
        let packed_b_present = textures.packed_map_b.is_some();
        require_slot(
            &mut sink,
            preset,
            config,
            AnimeTextureSlot::PackedMapB,
            packed_b_present,
            true,
            asset,
            material,
        );
        if let Some(image) = textures.packed_map_b {
            sink.extend(validate_bound_slot(
                preset,
                config,
                AnimeTextureSlot::PackedMapB,
                image,
                asset,
                material,
            ));
        }
    }

    // RampLut.
    let ramp_present = textures.ramp_lut.is_some();
    require_slot(
        &mut sink,
        preset,
        config,
        AnimeTextureSlot::RampLut,
        ramp_present,
        true,
        asset,
        material,
    );
    if let Some(image) = textures.ramp_lut {
        sink.extend(validate_bound_slot(
            preset,
            config,
            AnimeTextureSlot::RampLut,
            image,
            asset,
            material,
        ));
    }

    // MatcapArray.
    let matcap_required = preset == AnimePreset::ZzzHybridPbr
        && config.material_kind != crate::AnimeMaterialKind::Face
        && options.matcap_enabled
        && config.matcap_layers > 0;
    if let Some(image) = textures.matcap_array {
        sink.extend(validate_bound_slot(
            preset,
            config,
            AnimeTextureSlot::MatcapArray,
            image,
            asset,
            material,
        ));
    } else {
        require_slot(
            &mut sink,
            preset,
            config,
            AnimeTextureSlot::MatcapArray,
            false,
            matcap_required,
            asset,
            material,
        );
    }

    sink.finish()
}

// ---------------------------------------------------------------------------
// `_SMOOTH_NORMAL` validation
// ---------------------------------------------------------------------------

fn sign_oct(value: f32) -> f32 {
    if value >= 0.0 { 1.0 } else { -1.0 }
}

fn decode_octahedral_normal(x: f32, y: f32) -> Option<[f32; 3]> {
    let mut p = [x * 2.0 - 1.0, y * 2.0 - 1.0];
    let z = 1.0 - p[0].abs() - p[1].abs();
    if z < 0.0 {
        let tx = (1.0 - p[1].abs()) * sign_oct(p[0]);
        let py = (1.0 - p[0].abs()) * sign_oct(p[1]);
        p = [tx, py];
    }
    let normal = [p[0], p[1], z];
    let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    if !length.is_finite() || length <= f32::EPSILON {
        None
    } else {
        Some([normal[0] / length, normal[1] / length, normal[2] / length])
    }
}

fn smooth_value_issues(value: [f32; 4]) -> Vec<String> {
    let tolerance = SMOOTH_NORMAL_TOLERANCE;
    let mut issues = Vec::new();
    let in_unit_range = |component: f32| {
        component.is_finite() && (-tolerance..=1.0 + tolerance).contains(&component)
    };
    if !in_unit_range(value[0]) {
        issues.push(format!("x={} outside [0, 1]", value[0]));
    }
    if !in_unit_range(value[1]) {
        issues.push(format!("y={} outside [0, 1]", value[1]));
    }
    if !value[2].is_finite() || value[2].abs() > tolerance {
        issues.push(format!("z={} must be 0.0", value[2]));
    }
    let w_is_zero = value[3].is_finite() && value[3].abs() <= tolerance;
    let w_is_one = value[3].is_finite() && (value[3] - 1.0).abs() <= tolerance;
    if !w_is_zero && !w_is_one {
        issues.push(format!("w={} must be 0.0 or 1.0", value[3]));
        return issues;
    }
    if w_is_zero {
        // `w == 0.0` marks an invalid smooth normal that requires runtime
        // fallback generation (`docs/asset_spec.md` §6.3); only the range
        // markers are validated.
        return issues;
    }
    if issues.is_empty() {
        match decode_octahedral_normal(value[0], value[1]) {
            Some(normal)
                if normal.iter().all(|component| component.is_finite())
                    && normal
                        .iter()
                        .any(|component| component.abs() > f32::EPSILON) => {}
            _ => {
                issues.push("decoded tangent-space smooth normal is non-finite or zero".to_owned())
            }
        }
    }
    issues
}

/// Validate a single `_SMOOTH_NORMAL` attribute value (`docs/asset_spec.md` §6.1).
pub fn validate_smooth_normal_value(
    value: [f32; 4],
    asset: &str,
    material: Option<&str>,
) -> Vec<AssetDiagnostic> {
    let mut sink = DiagnosticSink::default();
    let issues = smooth_value_issues(value);
    if !issues.is_empty() {
        sink.push(
            AssetDiagnosticCode::InvalidSmoothNormal,
            asset,
            None,
            material,
            format!(
                "invalid _SMOOTH_NORMAL value {:?}: {}",
                value,
                issues.join(", ")
            ),
        );
    }
    sink.finish()
}

/// Validate a `_SMOOTH_NORMAL` accessor declaration and all of its values.
///
/// Mirrors §6.1: accessor type `VEC4`, component type `5126` (FLOAT),
/// `normalized == false`, no sparse storage, and every vertex value within the
/// frozen octahedral encoding domain.
pub fn validate_smooth_normal_accessor(
    accessor_type: &str,
    component_type: u32,
    normalized: bool,
    sparse: bool,
    values: &[[f32; 4]],
    asset: &str,
    material: Option<&str>,
) -> Vec<AssetDiagnostic> {
    let mut sink = DiagnosticSink::default();
    if accessor_type != SMOOTH_NORMAL_ACCESSOR_TYPE
        || component_type != FLOAT_COMPONENT_TYPE
        || normalized
        || sparse
    {
        sink.push(
            AssetDiagnosticCode::InvalidSmoothNormal,
            asset,
            None,
            material,
            format!(
                "invalid _SMOOTH_NORMAL accessor: type=`{accessor_type}` (expected `{SMOOTH_NORMAL_ACCESSOR_TYPE}`), componentType={component_type} (expected {FLOAT_COMPONENT_TYPE}), normalized={normalized} (expected false), sparse={sparse} (expected false)"
            ),
        );
    }
    for (index, value) in values.iter().enumerate() {
        let issues = smooth_value_issues(*value);
        if !issues.is_empty() {
            sink.push(
                AssetDiagnosticCode::InvalidSmoothNormal,
                asset,
                None,
                material,
                format!(
                    "invalid _SMOOTH_NORMAL value at vertex {index} {:?}: {}",
                    value,
                    issues.join(", ")
                ),
            );
            break;
        }
    }
    sink.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_codes_have_canonical_strings_and_error_levels() {
        let mut names = Vec::new();
        for code in AssetDiagnosticCode::ALL {
            assert_eq!(code.as_str(), format!("{code:?}"));
            assert_eq!(code.to_string(), code.as_str());
            names.push(code.as_str());
        }
        assert_eq!(names.len(), 12);
        assert!(AssetDiagnosticCode::MissingSlot.is_error());
        assert!(!AssetDiagnosticCode::ColorSpaceMismatch.is_error());
    }

    #[test]
    fn descriptor_info_from_image_normalises_default_sampler() {
        let image = Image::new_uninit(
            bevy::render::render_resource::Extent3d {
                width: 16,
                height: 8,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            TextureFormat::Rgba8Unorm,
            bevy::asset::RenderAssetUsages::default(),
        );
        let info = TextureDescriptorInfo::from_image(&image);
        assert_eq!((info.width, info.height), (16, 8));
        assert_eq!(info.array_layers, 1);
        assert_eq!(info.dimension, TextureDimension::D2);
        assert_eq!(info.format, TextureFormat::Rgba8Unorm);
        assert_eq!(info.mip_level_count, 1);
        assert_eq!(info.sampler.mipmap_filter, ImageFilterMode::Linear);
        assert_eq!(info.sampler.lod_max_clamp, 32.0);
        assert_eq!(info.sampler.address_mode_u, ImageAddressMode::ClampToEdge);
    }
}
