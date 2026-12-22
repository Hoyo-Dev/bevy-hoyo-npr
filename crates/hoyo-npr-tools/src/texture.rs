//! Texture validation (`texture-check`) and packing (`texture-pack`) for
//! `bevy_hoyo_npr`.
//!
//! Validation implements the hard constraints from `docs/asset_spec.md`
//! sections 2–5 and 8–9, emitting the frozen `AssetDiagnostic` codes.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use png::ColorType;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    ToolError, ToolResult, read_png_header, read_png_rgba8, sha256_file_hex, write_rgba8_png,
};

/// Frozen diagnostic codes aligned with `docs/asset_spec.md` §4.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
}

impl AssetDiagnosticCode {
    pub fn as_str(self) -> &'static str {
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
        }
    }
}

/// Texture slots from `AnimeCharacterMaterial` (`AnimeTextureSlot` names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TextureSlot {
    BaseColor,
    Normal,
    PackedMapA,
    PackedMapB,
    RampLut,
    MatcapArray,
}

/// Diagnostic record serialized to stdout by `texture-check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetDiagnostic {
    pub code: AssetDiagnosticCode,
    pub asset: String,
    pub slot: Option<TextureSlot>,
    pub material: Option<String>,
    pub message: String,
}

struct DiagnosticSink {
    diagnostics: Vec<AssetDiagnostic>,
}

impl DiagnosticSink {
    fn new() -> Self {
        Self {
            diagnostics: Vec::new(),
        }
    }

    fn push(
        &mut self,
        code: AssetDiagnosticCode,
        asset: impl Into<String>,
        slot: Option<TextureSlot>,
        material: Option<String>,
        message: impl Into<String>,
    ) {
        let diagnostic = AssetDiagnostic {
            code,
            asset: asset.into(),
            slot,
            material,
            message: message.into(),
        };
        if !self.diagnostics.contains(&diagnostic) {
            self.diagnostics.push(diagnostic);
        }
    }

    fn into_vec(self) -> Vec<AssetDiagnostic> {
        self.diagnostics
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextureRole {
    BaseColor,
    Normal,
    GenshinIlm,
    GenshinMetalMap,
    GenshinHairSpec,
    FaceSdf,
    GenshinRamp10Row,
    ZzzMix1,
    ZzzMix0,
    ZzzRamp5x5,
    MatcapLayer,
}

impl TextureRole {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "base_color" => Some(Self::BaseColor),
            "normal" => Some(Self::Normal),
            "genshin_ilm" => Some(Self::GenshinIlm),
            "genshin_metal_map" => Some(Self::GenshinMetalMap),
            "genshin_hair_spec" => Some(Self::GenshinHairSpec),
            "face_sdf" => Some(Self::FaceSdf),
            "genshin_ramp_10row" => Some(Self::GenshinRamp10Row),
            "zzz_mix1" => Some(Self::ZzzMix1),
            "zzz_mix0" => Some(Self::ZzzMix0),
            "zzz_ramp_5x5" => Some(Self::ZzzRamp5x5),
            "matcap_layer" => Some(Self::MatcapLayer),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::BaseColor => "base_color",
            Self::Normal => "normal",
            Self::GenshinIlm => "genshin_ilm",
            Self::GenshinMetalMap => "genshin_metal_map",
            Self::GenshinHairSpec => "genshin_hair_spec",
            Self::FaceSdf => "face_sdf",
            Self::GenshinRamp10Row => "genshin_ramp_10row",
            Self::ZzzMix1 => "zzz_mix1",
            Self::ZzzMix0 => "zzz_mix0",
            Self::ZzzRamp5x5 => "zzz_ramp_5x5",
            Self::MatcapLayer => "matcap_layer",
        }
    }

    fn slot(self) -> TextureSlot {
        match self {
            Self::BaseColor => TextureSlot::BaseColor,
            Self::Normal => TextureSlot::Normal,
            Self::GenshinIlm | Self::ZzzMix1 => TextureSlot::PackedMapA,
            Self::GenshinMetalMap | Self::GenshinHairSpec | Self::FaceSdf | Self::ZzzMix0 => {
                TextureSlot::PackedMapB
            }
            Self::GenshinRamp10Row | Self::ZzzRamp5x5 => TextureSlot::RampLut,
            Self::MatcapLayer => TextureSlot::MatcapArray,
        }
    }

    fn srgb_required(self) -> bool {
        matches!(self, Self::BaseColor)
    }

    fn clamp_required(self) -> bool {
        matches!(
            self,
            Self::FaceSdf | Self::GenshinRamp10Row | Self::ZzzRamp5x5 | Self::MatcapLayer
        )
    }

    fn mipmap_forbidden(self) -> bool {
        self.clamp_required()
    }

    fn expected_dimensions(self) -> (u32, u32) {
        match self {
            Self::GenshinRamp10Row => (256, 10),
            Self::ZzzRamp5x5 => (256, 25),
            _ => (64, 64),
        }
    }

    fn expected_declared_png(self) -> (&'static str, u8, u8) {
        match self {
            Self::FaceSdf => ("gray16", 16, 1),
            _ => ("rgba8", 8, 4),
        }
    }

    fn expected_expand_grayscale(self) -> bool {
        !matches!(self, Self::FaceSdf)
    }

    fn compression_policy(self) -> CompressionPolicy {
        match self {
            Self::BaseColor => CompressionPolicy::BaseColor,
            Self::Normal => CompressionPolicy::Normal,
            _ => CompressionPolicy::NoneOnly,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompressionPolicy {
    BaseColor,
    Normal,
    NoneOnly,
}

#[derive(Debug, Clone)]
struct DeclaredPng {
    color_type: String,
    bit_depth: u8,
    channels: u8,
}

#[derive(Debug, Clone, Default)]
struct SamplerSpec {
    address_u: Option<String>,
    address_v: Option<String>,
    address_w: Option<String>,
    mag_filter: Option<String>,
    min_filter: Option<String>,
    mipmap_filter: Option<String>,
}

struct TextureEntry {
    id: String,
    path: String,
    rel_path: Option<PathBuf>,
    role: TextureRole,
    width: u32,
    height: u32,
    declared_png: DeclaredPng,
    color_space: String,
    sampler: SamplerSpec,
    mipmaps: bool,
    compression: String,
    sha256: String,
}

struct MatcapArrayEntry {
    id: String,
    layers: Vec<String>,
    width: u32,
    height: u32,
    color_space: String,
    sampler: SamplerSpec,
    mipmaps: bool,
    compression: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Preset {
    Genshin,
    Zzz,
}

impl Preset {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "GenshinClassic" => Some(Self::Genshin),
            "ZzzHybridPbr" => Some(Self::Zzz),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Genshin => "GenshinClassic",
            Self::Zzz => "ZzzHybridPbr",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PackedRole {
    Auto,
    FaceSdf,
    MetalMap,
    HairSpec,
    Mix0,
    Unused,
}

impl PackedRole {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "Auto" => Some(Self::Auto),
            "FaceSdf" => Some(Self::FaceSdf),
            "MetalMap" => Some(Self::MetalMap),
            "HairSpec" => Some(Self::HairSpec),
            "Mix0" => Some(Self::Mix0),
            "Unused" => Some(Self::Unused),
            _ => None,
        }
    }
}

struct ParsedConfig {
    packed_map_b_role: PackedRole,
    material_kind: String,
    matcap_layers: u32,
}

fn manifest_label(manifest_path: &Path) -> String {
    manifest_path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| manifest_path.display().to_string())
}

fn is_relative_posix_path(value: &str) -> bool {
    if value.is_empty() || value.contains('\\') || value.starts_with('/') {
        return false;
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return false;
    }
    path.components()
        .all(|component| matches!(component, Component::Normal(_)))
}

fn parse_sampler_value(
    value: &Value,
    context: &str,
    asset: &str,
    diags: &mut DiagnosticSink,
) -> SamplerSpec {
    let mut spec = SamplerSpec::default();
    let Some(obj) = value.as_object() else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            None,
            None,
            format!("{context} must be an object"),
        );
        return spec;
    };
    for (key, field) in [
        ("address_u", &mut spec.address_u),
        ("address_v", &mut spec.address_v),
        ("address_w", &mut spec.address_w),
        ("mag_filter", &mut spec.mag_filter),
        ("min_filter", &mut spec.min_filter),
        ("mipmap_filter", &mut spec.mipmap_filter),
    ] {
        match obj.get(key) {
            Some(Value::String(text)) => *field = Some(text.clone()),
            Some(_) => diags.push(
                AssetDiagnosticCode::InvalidConfig,
                asset,
                None,
                None,
                format!("{context}.{key} must be a string"),
            ),
            None if key == "address_w" => {}
            None if key == "mipmap_filter" => {
                diags.push(
                    AssetDiagnosticCode::InvalidConfig,
                    asset,
                    None,
                    None,
                    format!("{context} is missing required field '{key}'"),
                );
            }
            None => {
                diags.push(
                    AssetDiagnosticCode::InvalidConfig,
                    asset,
                    None,
                    None,
                    format!("{context} is missing required field '{key}'"),
                );
            }
        }
    }
    spec
}

fn parse_texture_entry(
    value: &Value,
    label: &str,
    diags: &mut DiagnosticSink,
) -> Option<TextureEntry> {
    let Some(obj) = value.as_object() else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            "textures[] entry must be an object",
        );
        return None;
    };
    let id = match obj.get("id").and_then(Value::as_str) {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                None,
                "textures[] entry is missing a non-empty string 'id'",
            );
            return None;
        }
    };
    let asset = obj
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("textures/{id}"));
    let path = match obj.get("path").and_then(Value::as_str) {
        Some(text) => text.to_owned(),
        None => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &asset,
                None,
                None,
                format!("texture '{id}' is missing a string 'path'"),
            );
            return None;
        }
    };
    let rel_path = if is_relative_posix_path(&path) {
        Some(PathBuf::from(&path))
    } else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            &asset,
            None,
            None,
            format!("texture '{id}' path '{path}' must be a relative POSIX path without '..'"),
        );
        None
    };
    let role = match obj.get("role").and_then(Value::as_str) {
        Some(text) => match TextureRole::parse(text) {
            Some(role) => role,
            None => {
                diags.push(
                    AssetDiagnosticCode::InvalidConfig,
                    &asset,
                    None,
                    None,
                    format!("texture '{id}' has unknown role '{text}'"),
                );
                return None;
            }
        },
        None => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &asset,
                None,
                None,
                format!("texture '{id}' is missing a string 'role'"),
            );
            return None;
        }
    };
    let width = match obj.get("width").and_then(Value::as_u64) {
        Some(width) if width > 0 && width <= u64::from(u32::MAX) => width as u32,
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &asset,
                Some(role.slot()),
                None,
                format!("texture '{id}' has invalid 'width' (expected positive integer)"),
            );
            return None;
        }
    };
    let height = match obj.get("height").and_then(Value::as_u64) {
        Some(height) if height > 0 && height <= u64::from(u32::MAX) => height as u32,
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &asset,
                Some(role.slot()),
                None,
                format!("texture '{id}' has invalid 'height' (expected positive integer)"),
            );
            return None;
        }
    };
    let declared_png = parse_declared_png(obj.get("png"), &asset, &id, role, diags)?;
    let color_space = match obj.get("color_space").and_then(Value::as_str) {
        Some(value @ ("srgb" | "linear")) => value.to_owned(),
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &asset,
                Some(role.slot()),
                None,
                format!(
                    "texture '{id}' has invalid 'color_space' (expected \"srgb\" or \"linear\")"
                ),
            );
            return None;
        }
    };
    let Some(sampler_value) = obj.get("sampler") else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            &asset,
            Some(role.slot()),
            None,
            format!("texture '{id}' is missing 'sampler'"),
        );
        return None;
    };
    let sampler = parse_sampler_value(sampler_value, "sampler", &asset, diags);
    let mipmaps = match obj.get("mipmaps").and_then(Value::as_bool) {
        Some(value) => value,
        None => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &asset,
                Some(role.slot()),
                None,
                format!("texture '{id}' is missing boolean 'mipmaps'"),
            );
            return None;
        }
    };
    let compression = match obj.get("compression").and_then(Value::as_str) {
        Some(value) => value.to_owned(),
        None => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &asset,
                Some(role.slot()),
                None,
                format!("texture '{id}' is missing string 'compression'"),
            );
            return None;
        }
    };
    let sha256 = match obj.get("sha256").and_then(Value::as_str) {
        Some(value) => value.to_owned(),
        None => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &asset,
                Some(role.slot()),
                None,
                format!("texture '{id}' is missing string 'sha256'"),
            );
            return None;
        }
    };

    Some(TextureEntry {
        id,
        path,
        rel_path,
        role,
        width,
        height,
        declared_png,
        color_space,
        sampler,
        mipmaps,
        compression,
        sha256,
    })
}

fn parse_declared_png(
    value: Option<&Value>,
    asset: &str,
    id: &str,
    role: TextureRole,
    diags: &mut DiagnosticSink,
) -> Option<DeclaredPng> {
    let slot = Some(role.slot());
    let Some(obj) = value.and_then(Value::as_object) else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!("texture '{id}' is missing object 'png'"),
        );
        return None;
    };
    let color_type = match obj.get("color_type").and_then(Value::as_str) {
        Some(text) => text.to_owned(),
        None => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                asset,
                slot,
                None,
                format!("texture '{id}' png.color_type must be a string"),
            );
            return None;
        }
    };
    let bit_depth = match obj.get("bit_depth").and_then(Value::as_u64) {
        Some(value) if value <= u64::from(u8::MAX) => value as u8,
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                asset,
                slot,
                None,
                format!("texture '{id}' png.bit_depth must be an integer"),
            );
            return None;
        }
    };
    let channels = match obj.get("channels").and_then(Value::as_u64) {
        Some(value) if value <= u64::from(u8::MAX) => value as u8,
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                asset,
                slot,
                None,
                format!("texture '{id}' png.channels must be an integer"),
            );
            return None;
        }
    };
    let consistent = match color_type.as_str() {
        "rgba8" => bit_depth == 8 && channels == 4,
        "gray16" => bit_depth == 16 && channels == 1,
        _ => false,
    };
    if !consistent {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!(
                "texture '{id}' png block (color_type='{color_type}', bit_depth={bit_depth}, channels={channels}) must be rgba8/8/4 or gray16/16/1"
            ),
        );
        return None;
    }
    Some(DeclaredPng {
        color_type,
        bit_depth,
        channels,
    })
}

fn normalize_lower(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn validate_manifest_sampler(
    sampler: &SamplerSpec,
    role: TextureRole,
    asset: &str,
    slot: Option<TextureSlot>,
    diags: &mut DiagnosticSink,
) {
    if let Some(mag) = &sampler.mag_filter
        && normalize_lower(mag) != "linear"
    {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!("sampler.mag_filter='{mag}' must be \"linear\""),
        );
    }
    if let Some(min) = &sampler.min_filter
        && normalize_lower(min) != "linear"
    {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!("sampler.min_filter='{min}' must be \"linear\""),
        );
    }
    if let Some(mipmap) = &sampler.mipmap_filter {
        let mipmap = normalize_lower(mipmap);
        if mipmap != "nearest" && mipmap != "linear" {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                asset,
                slot,
                None,
                format!("sampler.mipmap_filter must be \"nearest\" or \"linear\" (got '{mipmap}')"),
            );
        } else if role.mipmap_forbidden() && mipmap != "nearest" {
            diags.push(
                AssetDiagnosticCode::MipmapForbidden,
                asset,
                slot,
                None,
                format!(
                    "slot role '{}' forbids mipmaps: sampler.mipmap_filter must be \"nearest\"",
                    role.as_str()
                ),
            );
        }
    }
    let addresses = [
        ("address_u", sampler.address_u.as_deref()),
        ("address_v", sampler.address_v.as_deref()),
        ("address_w", sampler.address_w.as_deref()),
    ];
    for (axis, value) in addresses {
        let Some(value) = value else {
            continue;
        };
        let normalized = normalize_lower(value);
        if role.clamp_required() {
            if normalized != "clamp_to_edge" {
                diags.push(
                    AssetDiagnosticCode::AddressModeNotClamp,
                    asset,
                    slot,
                    None,
                    format!(
                        "slot role '{}' requires ClampToEdge addressing, but sampler.{axis}='{value}'",
                        role.as_str()
                    ),
                );
            }
        } else if normalized != "clamp_to_edge" && normalized != "repeat" {
            diags.push(
                AssetDiagnosticCode::AddressModeNotClamp,
                asset,
                slot,
                None,
                format!(
                    "sampler.{axis}='{value}' is prohibited (only Repeat or ClampToEdge allowed)"
                ),
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompressionKind {
    Bc7,
    Bc5,
    BcColor,
    Etc2Rgba8,
    Etc2Rg8,
    Etc2Rgb,
    Astc,
    Unknown,
}

fn classify_compression(compact: &str) -> CompressionKind {
    if compact.contains("bc7") {
        return CompressionKind::Bc7;
    }
    if compact.contains("bc5") {
        return CompressionKind::Bc5;
    }
    if compact.contains("bc1")
        || compact.contains("bc2")
        || compact.contains("bc3")
        || compact.contains("bc4")
        || compact.contains("bc6")
        || compact.contains("dxt")
    {
        return CompressionKind::BcColor;
    }
    if compact.contains("etc2rgba") || compact.contains("etc2rgba8") {
        return CompressionKind::Etc2Rgba8;
    }
    if (compact.contains("etc2rg8") || compact.contains("etc2rg")) && !compact.contains("etc2rgb") {
        return CompressionKind::Etc2Rg8;
    }
    if compact.contains("etc2rgb") || compact.contains("etc1") || compact.contains("etc2") {
        return CompressionKind::Etc2Rgb;
    }
    if compact.contains("astc") {
        return CompressionKind::Astc;
    }
    CompressionKind::Unknown
}

fn validate_compression(
    token: &str,
    role: TextureRole,
    asset: &str,
    slot: Option<TextureSlot>,
    source_label: &str,
    diags: &mut DiagnosticSink,
) {
    let raw = normalize_lower(token);
    if raw == "none" {
        return;
    }
    let compact: String = raw
        .chars()
        .filter(|ch| !matches!(ch, '_' | '-' | ' ' | '(' | ')'))
        .collect();
    if compact.is_empty() {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!("{source_label} must be a non-empty compression identifier"),
        );
        return;
    }
    let kind = classify_compression(&compact);
    let aw = compact.contains("srgb");
    match role.compression_policy() {
        CompressionPolicy::BaseColor => {
            let allowed = matches!(
                kind,
                CompressionKind::Bc7 | CompressionKind::Etc2Rgba8 | CompressionKind::Astc
            );
            if !allowed {
                diags.push(
                    AssetDiagnosticCode::CompressionForbidden,
                    asset,
                    slot,
                    None,
                    format!(
                        "{source_label}='{token}' is forbidden for base_color (BC1/ETC2 RGB color compression not allowed)"
                    ),
                );
            }
        }
        CompressionPolicy::Normal => {
            if aw {
                diags.push(
                    AssetDiagnosticCode::ColorSpaceMismatch,
                    asset,
                    slot,
                    None,
                    format!(
                        "{source_label}='{token}' declares an sRGB format on the Linear normal slot"
                    ),
                );
            }
            let allowed = matches!(
                kind,
                CompressionKind::Bc5 | CompressionKind::Etc2Rg8 | CompressionKind::Astc
            );
            if !allowed {
                diags.push(
                    AssetDiagnosticCode::CompressionForbidden,
                    asset,
                    slot,
                    None,
                    format!(
                        "{source_label}='{token}' is forbidden for normal (only BC5 / ETC2 RG8 / ASTC Linear allowed)"
                    ),
                );
            }
        }
        CompressionPolicy::NoneOnly => {
            diags.push(
                AssetDiagnosticCode::CompressionForbidden,
                asset,
                slot,
                None,
                format!(
                    "{source_label}='{token}' is forbidden for slot role '{}' (lossless/none only)",
                    role.as_str()
                ),
            );
        }
    }
}

fn validate_texture_entry(entry: &TextureEntry, root: &Path, diags: &mut DiagnosticSink) {
    let asset = entry.path.as_str();
    let slot = Some(entry.role.slot());

    // Manifest-declared PNG block vs role requirements.
    let (expected_color_type, expected_bit_depth, expected_channels) =
        entry.role.expected_declared_png();
    let declared_color_matches = entry.declared_png.color_type == expected_color_type;
    if !declared_color_matches {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!(
                "texture '{}' declares png.color_type='{}' but role '{}' requires '{}'",
                entry.id,
                entry.declared_png.color_type,
                entry.role.as_str(),
                expected_color_type
            ),
        );
    }
    if entry.declared_png.bit_depth != expected_bit_depth {
        diags.push(
            AssetDiagnosticCode::BitDepthMismatch,
            asset,
            slot,
            None,
            format!(
                "texture '{}' declares {}-bit PNG but role '{}' requires {}-bit",
                entry.id,
                entry.declared_png.bit_depth,
                entry.role.as_str(),
                expected_bit_depth
            ),
        );
    }
    if entry.declared_png.channels != expected_channels {
        diags.push(
            AssetDiagnosticCode::ChannelCountMismatch,
            asset,
            slot,
            None,
            format!(
                "texture '{}' declares {} channel(s) but role '{}' requires {}",
                entry.id,
                entry.declared_png.channels,
                entry.role.as_str(),
                expected_channels
            ),
        );
    }

    let (expected_width, expected_height) = entry.role.expected_dimensions();
    if entry.width != expected_width || entry.height != expected_height {
        diags.push(
            AssetDiagnosticCode::DimensionMismatch,
            asset,
            slot,
            None,
            format!(
                "texture '{}' declares {}x{} but role '{}' requires {}x{}",
                entry.id,
                entry.width,
                entry.height,
                entry.role.as_str(),
                expected_width,
                expected_height
            ),
        );
    }

    let expected_color_space = if entry.role.srgb_required() {
        "srgb"
    } else {
        "linear"
    };
    if entry.color_space != expected_color_space {
        diags.push(
            AssetDiagnosticCode::ColorSpaceMismatch,
            asset,
            slot,
            None,
            format!(
                "texture '{}' declares color_space='{}' but role '{}' requires '{}'",
                entry.id,
                entry.color_space,
                entry.role.as_str(),
                expected_color_space
            ),
        );
    }

    validate_manifest_sampler(&entry.sampler, entry.role, asset, slot, diags);
    if entry.role.mipmap_forbidden() && entry.mipmaps {
        diags.push(
            AssetDiagnosticCode::MipmapForbidden,
            asset,
            slot,
            None,
            format!(
                "texture '{}' sets mipmaps=true but role '{}' forbids mipmaps",
                entry.id,
                entry.role.as_str()
            ),
        );
    }
    validate_compression(
        &entry.compression,
        entry.role,
        asset,
        slot,
        "manifest compression",
        diags,
    );

    let Some(rel_path) = &entry.rel_path else {
        return;
    };
    let full_path = root.join(rel_path);
    if !full_path.is_file() {
        diags.push(
            AssetDiagnosticCode::MissingSlot,
            asset,
            slot,
            None,
            format!("texture file '{}' is missing", entry.path),
        );
        return;
    }

    let header = match read_png_header(&full_path) {
        Ok(header) => header,
        Err(err) => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                asset,
                slot,
                None,
                format!("failed to read PNG header for '{}': {err}", entry.path),
            );
            return;
        }
    };

    if header.width != entry.width || header.height != entry.height {
        diags.push(
            AssetDiagnosticCode::DimensionMismatch,
            asset,
            slot,
            None,
            format!(
                "PNG '{}' is {}x{} but manifest declares {}x{}",
                entry.path, header.width, header.height, entry.width, entry.height
            ),
        );
    }
    if header.width != expected_width || header.height != expected_height {
        diags.push(
            AssetDiagnosticCode::DimensionMismatch,
            asset,
            slot,
            None,
            format!(
                "PNG '{}' is {}x{} but role '{}' requires {}x{}",
                entry.path,
                header.width,
                header.height,
                entry.role.as_str(),
                expected_width,
                expected_height
            ),
        );
    }

    if header.bit_depth != entry.declared_png.bit_depth {
        diags.push(
            AssetDiagnosticCode::BitDepthMismatch,
            asset,
            slot,
            None,
            format!(
                "PNG '{}' is {}-bit but manifest declares {}-bit",
                entry.path, header.bit_depth, entry.declared_png.bit_depth
            ),
        );
    }
    if header.channels != entry.declared_png.channels {
        diags.push(
            AssetDiagnosticCode::ChannelCountMismatch,
            asset,
            slot,
            None,
            format!(
                "PNG '{}' has {} channel(s) but manifest declares {}",
                entry.path, header.channels, entry.declared_png.channels
            ),
        );
    }
    let declared_color = match entry.declared_png.color_type.as_str() {
        "rgba8" => Some(ColorType::Rgba),
        "gray16" => Some(ColorType::Grayscale),
        _ => None,
    };
    if let Some(declared_color) = declared_color
        && header.color_type != declared_color
    {
        if entry.declared_png.channels == header.channels {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                asset,
                slot,
                None,
                format!(
                    "PNG '{}' has color type {:?} but manifest png.color_type='{}'",
                    entry.path, header.color_type, entry.declared_png.color_type
                ),
            );
        } else {
            diags.push(
                AssetDiagnosticCode::ChannelCountMismatch,
                asset,
                slot,
                None,
                format!(
                    "PNG '{}' color type {:?} does not match manifest png.color_type='{}'",
                    entry.path, header.color_type, entry.declared_png.color_type
                ),
            );
        }
    }

    match entry.role {
        TextureRole::FaceSdf => {
            if header.bit_depth != 16 {
                diags.push(
                    AssetDiagnosticCode::BitDepthMismatch,
                    asset,
                    slot,
                    None,
                    format!(
                        "FaceSDF PNG '{}' is {}-bit; 16-bit grayscale is required",
                        entry.path, header.bit_depth
                    ),
                );
            }
            if header.channels != 1 || header.color_type != ColorType::Grayscale {
                diags.push(
                    AssetDiagnosticCode::ChannelCountMismatch,
                    asset,
                    slot,
                    None,
                    format!(
                        "FaceSDF PNG '{}' has {} channel(s), color type {:?}; single-channel grayscale (color type 0) is required",
                        entry.path, header.channels, header.color_type
                    ),
                );
            }
        }
        TextureRole::BaseColor
        | TextureRole::Normal
        | TextureRole::GenshinRamp10Row
        | TextureRole::ZzzRamp5x5 => {
            if header.bit_depth != 8 {
                diags.push(
                    AssetDiagnosticCode::BitDepthMismatch,
                    asset,
                    slot,
                    None,
                    format!(
                        "texture '{}' is {}-bit but role '{}' requires 8-bit",
                        entry.path,
                        header.bit_depth,
                        entry.role.as_str()
                    ),
                );
            }
            if header.channels != 3 && header.channels != 4 {
                diags.push(
                    AssetDiagnosticCode::ChannelCountMismatch,
                    asset,
                    slot,
                    None,
                    format!(
                        "texture '{}' has {} channel(s) but role '{}' requires 3 or 4",
                        entry.path,
                        header.channels,
                        entry.role.as_str()
                    ),
                );
            }
        }
        TextureRole::GenshinIlm
        | TextureRole::GenshinMetalMap
        | TextureRole::GenshinHairSpec
        | TextureRole::ZzzMix1
        | TextureRole::ZzzMix0
        | TextureRole::MatcapLayer => {
            if header.bit_depth != 8 {
                diags.push(
                    AssetDiagnosticCode::BitDepthMismatch,
                    asset,
                    slot,
                    None,
                    format!(
                        "texture '{}' is {}-bit but role '{}' requires 8-bit",
                        entry.path,
                        header.bit_depth,
                        entry.role.as_str()
                    ),
                );
            }
            if header.channels != 4 {
                diags.push(
                    AssetDiagnosticCode::ChannelCountMismatch,
                    asset,
                    slot,
                    None,
                    format!(
                        "texture '{}' has {} channel(s) but role '{}' requires RGBA (4 channels)",
                        entry.path,
                        header.channels,
                        entry.role.as_str()
                    ),
                );
            }
        }
    }

    // SHA-256 over raw PNG bytes.
    let valid_sha = entry.sha256.len() == 64
        && entry
            .sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase());
    if !valid_sha {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!(
                "texture '{}' sha256 must be 64 lowercase hex characters (got '{}')",
                entry.id, entry.sha256
            ),
        );
    } else {
        match sha256_file_hex(&full_path) {
            Ok(actual) if actual == entry.sha256 => {}
            Ok(actual) => diags.push(
                AssetDiagnosticCode::InvalidConfig,
                asset,
                slot,
                None,
                format!(
                    "SHA-256 mismatch for '{}': manifest {}, file {actual}",
                    entry.path, entry.sha256
                ),
            ),
            Err(err) => diags.push(
                AssetDiagnosticCode::InvalidConfig,
                asset,
                slot,
                None,
                format!("failed to hash '{}': {err}", entry.path),
            ),
        }
    }

    // `.meta` sidecar.
    let mut meta_os = full_path.as_os_str().to_os_string();
    meta_os.push(".meta");
    let meta_path = PathBuf::from(meta_os);
    if !meta_path.is_file() {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!("missing '.meta' sidecar for '{}'", entry.path),
        );
        return;
    }
    let meta_text = match std::fs::read_to_string(&meta_path) {
        Ok(text) => text,
        Err(err) => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                asset,
                slot,
                None,
                format!("failed to read '.meta' for '{}': {err}", entry.path),
            );
            return;
        }
    };
    match parse_meta(&meta_text) {
        Ok(meta) => validate_meta(entry, &meta, asset, slot, diags),
        Err(err) => diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!("invalid '.meta' for '{}': {err}", entry.path),
        ),
    }
}

#[derive(Debug, Clone)]
struct MetaSettings {
    is_srgb: bool,
    address_u: String,
    address_v: String,
    address_w: String,
    mag_filter: String,
    min_filter: String,
    mipmap_filter: String,
    lod_max_clamp: f32,
    expand_grayscale: bool,
    texture_format: Option<String>,
}

fn is_ident_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

fn find_field_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let mut search = 0usize;
    while let Some(relative) = text[search..].find(key) {
        let start = search + relative;
        let end = start + key.len();
        let before_ok = start == 0 || !is_ident_char(bytes[start - 1]);
        if !before_ok || (end < bytes.len() && is_ident_char(bytes[end])) {
            search = end;
            continue;
        }
        let mut index = end;
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b':' {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            return Some(&text[index..]);
        }
        search = end;
    }
    None
}

fn take_scalar_token(rest: &str) -> &str {
    let mut end = 0usize;
    for (index, ch) in rest.char_indices() {
        if ch.is_whitespace() || matches!(ch, ',' | '}' | ')' | '(') {
            break;
        }
        end = index + ch.len_utf8();
    }
    &rest[..end]
}

fn parse_bool_field(text: &str, key: &str) -> Result<bool, String> {
    let rest = find_field_value(text, key).ok_or_else(|| format!("missing field '{key}'"))?;
    let token = take_scalar_token(rest);
    match token {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!(
            "field '{key}' must be true or false (got '{other}')"
        )),
    }
}

fn parse_ident_field(text: &str, key: &str) -> Result<String, String> {
    let rest = find_field_value(text, key).ok_or_else(|| format!("missing field '{key}'"))?;
    let token = take_scalar_token(rest);
    let token = token.trim_matches('"');
    if token.is_empty() {
        return Err(format!("field '{key}' has an empty value"));
    }
    Ok(token.to_owned())
}

fn parse_f32_field(text: &str, key: &str) -> Result<f32, String> {
    let rest = find_field_value(text, key).ok_or_else(|| format!("missing field '{key}'"))?;
    let token = take_scalar_token(rest);
    let value: f32 = token
        .parse()
        .map_err(|_| format!("field '{key}' must be a number (got '{token}')"))?;
    if !value.is_finite() {
        return Err(format!("field '{key}' must be finite"));
    }
    Ok(value)
}

fn parse_texture_format_field(text: &str) -> Result<Option<String>, String> {
    let Some(rest) = find_field_value(text, "texture_format") else {
        return Ok(None);
    };
    if let Some(stripped) = rest.strip_prefix("None") {
        let after = stripped.chars().next();
        if after.is_none_or(|ch| !is_ident_char(ch as u8)) {
            return Ok(None);
        }
    }
    if let Some(stripped) = rest.strip_prefix("Some(") {
        let mut depth = 1usize;
        let mut end = None;
        for (index, ch) in stripped.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end.ok_or_else(|| "unbalanced texture_format Some(...)".to_owned())?;
        let inner = stripped[..end].trim().trim_matches('"');
        if inner.is_empty() {
            return Err("empty texture_format Some(...)".to_owned());
        }
        return Ok(Some(inner.to_owned()));
    }
    if rest.starts_with("FromExtension") {
        return Ok(None);
    }
    let token = take_scalar_token(rest);
    if token.is_empty() {
        return Err("texture_format has an empty value".to_owned());
    }
    Ok(Some(token.to_owned()))
}

fn parse_meta(text: &str) -> Result<MetaSettings, String> {
    Ok(MetaSettings {
        is_srgb: parse_bool_field(text, "is_srgb")?,
        address_u: parse_ident_field(text, "address_mode_u")?,
        address_v: parse_ident_field(text, "address_mode_v")?,
        address_w: parse_ident_field(text, "address_mode_w")?,
        mag_filter: parse_ident_field(text, "mag_filter")?,
        min_filter: parse_ident_field(text, "min_filter")?,
        mipmap_filter: parse_ident_field(text, "mipmap_filter")?,
        lod_max_clamp: parse_f32_field(text, "lod_max_clamp")?,
        expand_grayscale: parse_bool_field(text, "expand_grayscale")?,
        texture_format: parse_texture_format_field(text)?,
    })
}

fn normalize_address_mode(value: &str) -> String {
    match value.trim() {
        "ClampToEdge" | "clamp_to_edge" => "clamp_to_edge".to_owned(),
        "Repeat" | "repeat" => "repeat".to_owned(),
        "MirrorRepeat" | "mirror_repeat" => "mirror_repeat".to_owned(),
        "ClampToBorder" | "clamp_to_border" => "clamp_to_border".to_owned(),
        other => normalize_lower(other),
    }
}

fn normalize_filter(value: &str) -> String {
    normalize_lower(value)
}

fn validate_meta(
    entry: &TextureEntry,
    meta: &MetaSettings,
    asset: &str,
    slot: Option<TextureSlot>,
    diags: &mut DiagnosticSink,
) {
    let role = entry.role;
    let expected_srgb = role.srgb_required();
    if meta.is_srgb != expected_srgb {
        diags.push(
            AssetDiagnosticCode::ColorSpaceMismatch,
            asset,
            slot,
            None,
            format!(
                "'.meta' is_srgb={} but role '{}' requires is_srgb={}",
                meta.is_srgb,
                role.as_str(),
                expected_srgb
            ),
        );
    }
    if meta.expand_grayscale != role.expected_expand_grayscale() {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!(
                "'.meta' expand_grayscale={} but role '{}' requires expand_grayscale={}",
                meta.expand_grayscale,
                role.as_str(),
                role.expected_expand_grayscale()
            ),
        );
    }

    let meta_mag = normalize_filter(&meta.mag_filter);
    let meta_min = normalize_filter(&meta.min_filter);
    if meta_mag != "linear" {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!("'.meta' mag_filter='{}' must be Linear", meta.mag_filter),
        );
    }
    if meta_min != "linear" {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!("'.meta' min_filter='{}' must be Linear", meta.min_filter),
        );
    }

    let meta_addresses = [
        (
            "address_u",
            meta.address_u.as_str(),
            normalize_address_mode(&meta.address_u),
            entry.sampler.address_u.as_deref(),
        ),
        (
            "address_v",
            meta.address_v.as_str(),
            normalize_address_mode(&meta.address_v),
            entry.sampler.address_v.as_deref(),
        ),
        (
            "address_w",
            meta.address_w.as_str(),
            normalize_address_mode(&meta.address_w),
            entry.sampler.address_w.as_deref(),
        ),
    ];
    for (axis, raw_meta_value, meta_value, manifest_value) in meta_addresses {
        if role.clamp_required() && meta_value != "clamp_to_edge" {
            diags.push(
                AssetDiagnosticCode::AddressModeNotClamp,
                asset,
                slot,
                None,
                format!(
                    "'.meta' {axis}='{raw_meta_value}' must be ClampToEdge for role '{}'",
                    role.as_str()
                ),
            );
        } else if !role.clamp_required() && meta_value != "clamp_to_edge" && meta_value != "repeat"
        {
            diags.push(
                AssetDiagnosticCode::AddressModeNotClamp,
                asset,
                slot,
                None,
                format!(
                    "'.meta' {axis}='{raw_meta_value}' is prohibited (only ClampToEdge or Repeat allowed)"
                ),
            );
        }
        if let Some(manifest_value) = manifest_value {
            let manifest_norm = normalize_address_mode(manifest_value);
            if manifest_norm != meta_value {
                if role.clamp_required() {
                    diags.push(
                        AssetDiagnosticCode::AddressModeNotClamp,
                        asset,
                        slot,
                        None,
                        format!(
                            "'.meta' {axis}='{meta_value}' disagrees with manifest sampler value '{manifest_value}' for ClampToEdge-only role"
                        ),
                    );
                } else {
                    diags.push(
                        AssetDiagnosticCode::InvalidConfig,
                        asset,
                        slot,
                        None,
                        format!(
                            "'.meta' {axis}='{meta_value}' does not match manifest sampler value '{manifest_value}'"
                        ),
                    );
                }
            }
        }
    }

    let meta_mipmap = normalize_filter(&meta.mipmap_filter);
    if role.mipmap_forbidden() {
        if meta_mipmap != "nearest" {
            diags.push(
                AssetDiagnosticCode::MipmapForbidden,
                asset,
                slot,
                None,
                format!(
                    "'.meta' mipmap_filter='{}' must be Nearest for role '{}'",
                    meta.mipmap_filter,
                    role.as_str()
                ),
            );
        }
        if meta.lod_max_clamp != 0.0 {
            diags.push(
                AssetDiagnosticCode::MipmapForbidden,
                asset,
                slot,
                None,
                format!(
                    "'.meta' lod_max_clamp={} must be 0.0 for role '{}' (mipmaps forbidden)",
                    meta.lod_max_clamp,
                    role.as_str()
                ),
            );
        }
    } else if meta_mipmap != "nearest" && meta_mipmap != "linear" {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            asset,
            slot,
            None,
            format!("'.meta' mipmap_filter='{}' is invalid", meta.mipmap_filter),
        );
    }
    if let Some(manifest_mipmap) = &entry.sampler.mipmap_filter {
        let manifest_norm = normalize_filter(manifest_mipmap);
        if manifest_norm != meta_mipmap {
            let code = if role.mipmap_forbidden() && manifest_norm != "nearest" {
                AssetDiagnosticCode::MipmapForbidden
            } else {
                AssetDiagnosticCode::InvalidConfig
            };
            diags.push(
                code,
                asset,
                slot,
                None,
                format!(
                    "'.meta' mipmap_filter='{meta_mipmap}' does not match manifest sampler.mipmap_filter='{manifest_mipmap}'"
                ),
            );
        }
    }

    if let Some(format) = &meta.texture_format {
        let compact: String = format
            .to_ascii_lowercase()
            .chars()
            .filter(|ch| !matches!(ch, '_' | '-' | ' '))
            .collect();
        let explicit_srgb = compact.contains("srgb");
        if explicit_srgb != expected_srgb {
            diags.push(
                AssetDiagnosticCode::ColorSpaceMismatch,
                asset,
                slot,
                None,
                format!(
                    "'.meta' texture_format='{format}' has sRGB={explicit_srgb} but role '{}' requires sRGB={expected_srgb}",
                    role.as_str()
                ),
            );
        }
        let block_compressed = [
            "bc1", "bc2", "bc3", "bc4", "bc5", "bc6", "bc7", "etc", "astc", "dxt",
        ]
        .iter()
        .any(|needle| compact.contains(needle));
        if block_compressed {
            validate_compression(format, role, asset, slot, "'.meta' texture_format", diags);
        }
    }
}

fn parse_matcap_array(
    value: &Value,
    label: &str,
    diags: &mut DiagnosticSink,
) -> Option<MatcapArrayEntry> {
    let Some(obj) = value.as_object() else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            "matcap_arrays[] entry must be an object",
        );
        return None;
    };
    let id = match obj.get("id").and_then(Value::as_str) {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                None,
                "matcap_arrays[] entry is missing a non-empty string 'id'",
            );
            return None;
        }
    };
    let array_asset = format!("matcap_arrays/{id}");
    let layers = match obj.get("layers").and_then(Value::as_array) {
        Some(values) => {
            let mut layers = Vec::with_capacity(values.len());
            let mut valid = true;
            for item in values {
                match item.as_str() {
                    Some(text) => layers.push(text.to_owned()),
                    None => {
                        diags.push(
                            AssetDiagnosticCode::InvalidConfig,
                            &array_asset,
                            Some(TextureSlot::MatcapArray),
                            None,
                            format!("matcap array '{id}' layers must contain strings"),
                        );
                        valid = false;
                    }
                }
            }
            if !valid {
                return None;
            }
            layers
        }
        None => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &array_asset,
                Some(TextureSlot::MatcapArray),
                None,
                format!("matcap array '{id}' is missing array 'layers'"),
            );
            return None;
        }
    };
    let width = match obj.get("width").and_then(Value::as_u64) {
        Some(width) if width > 0 && width <= u64::from(u32::MAX) => width as u32,
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &array_asset,
                Some(TextureSlot::MatcapArray),
                None,
                format!("matcap array '{id}' has invalid 'width'"),
            );
            return None;
        }
    };
    let height = match obj.get("height").and_then(Value::as_u64) {
        Some(height) if height > 0 && height <= u64::from(u32::MAX) => height as u32,
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &array_asset,
                Some(TextureSlot::MatcapArray),
                None,
                format!("matcap array '{id}' has invalid 'height'"),
            );
            return None;
        }
    };
    let color_space = match obj.get("color_space").and_then(Value::as_str) {
        Some(value @ ("srgb" | "linear")) => value.to_owned(),
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &array_asset,
                Some(TextureSlot::MatcapArray),
                None,
                format!("matcap array '{id}' has invalid 'color_space'"),
            );
            return None;
        }
    };
    let Some(sampler_value) = obj.get("sampler") else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            &array_asset,
            Some(TextureSlot::MatcapArray),
            None,
            format!("matcap array '{id}' is missing 'sampler'"),
        );
        return None;
    };
    let sampler = parse_sampler_value(sampler_value, "matcap sampler", &array_asset, diags);
    let mipmaps = match obj.get("mipmaps").and_then(Value::as_bool) {
        Some(value) => value,
        None => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &array_asset,
                Some(TextureSlot::MatcapArray),
                None,
                format!("matcap array '{id}' is missing boolean 'mipmaps'"),
            );
            return None;
        }
    };
    let compression = match obj.get("compression").and_then(Value::as_str) {
        Some(value) => value.to_owned(),
        None => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &array_asset,
                Some(TextureSlot::MatcapArray),
                None,
                format!("matcap array '{id}' is missing string 'compression'"),
            );
            return None;
        }
    };
    Some(MatcapArrayEntry {
        id,
        layers,
        width,
        height,
        color_space,
        sampler,
        mipmaps,
        compression,
    })
}

fn parse_swizzle(value: &Value, field: &str, label: &str, diags: &mut DiagnosticSink) -> bool {
    let Some(obj) = value.as_object() else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            format!("config.{field} must be an object"),
        );
        return false;
    };
    let mut ok = true;
    for key in ["r", "g", "b", "a"] {
        match obj.get(key).and_then(Value::as_str) {
            Some("R" | "G" | "B" | "A" | "One" | "Zero") => {}
            Some(other) => {
                diags.push(
                    AssetDiagnosticCode::InvalidConfig,
                    label,
                    None,
                    None,
                    format!(
                        "config.{field}.{key}='{other}' is invalid (expected R, G, B, A, One or Zero)"
                    ),
                );
                ok = false;
            }
            None => {
                diags.push(
                    AssetDiagnosticCode::InvalidConfig,
                    label,
                    None,
                    None,
                    format!("config.{field} is missing string field '{key}'"),
                );
                ok = false;
            }
        }
    }
    ok
}

fn parse_material_config(
    value: Option<&Value>,
    label: &str,
    material: &Option<String>,
    diags: &mut DiagnosticSink,
) -> ParsedConfig {
    let mut parsed = ParsedConfig {
        packed_map_b_role: PackedRole::Auto,
        material_kind: "Body".to_owned(),
        matcap_layers: 4,
    };
    let Some(value) = value else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            material.clone(),
            "material is missing 'config'",
        );
        return parsed;
    };
    let Some(obj) = value.as_object() else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            material.clone(),
            "material 'config' must be an object",
        );
        return parsed;
    };
    let known = [
        "swizzle_packed_map_a",
        "swizzle_packed_map_b",
        "packed_map_b_role",
        "material_kind",
        "specular_color",
        "specular_intensity",
        "matcap_tint",
        "matcap_layers",
        "ramp_shadow_range",
    ];
    for key in obj.keys() {
        if !known.contains(&key.as_str()) {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                material.clone(),
                format!("config has unknown field '{key}'"),
            );
        }
    }
    for field in ["swizzle_packed_map_a", "swizzle_packed_map_b"] {
        if let Some(value) = obj.get(field) {
            parse_swizzle(value, field, label, diags);
        }
    }
    if let Some(role_value) = obj.get("packed_map_b_role") {
        match role_value.as_str().and_then(PackedRole::parse) {
            Some(role) => parsed.packed_map_b_role = role,
            None => diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                material.clone(),
                format!("config.packed_map_b_role value {role_value} is invalid"),
            ),
        }
    }
    if let Some(kind_value) = obj.get("material_kind") {
        match kind_value.as_str() {
            Some(kind @ ("Body" | "Face" | "Hair" | "Metal")) => {
                parsed.material_kind = kind.to_owned();
            }
            _ => diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                material.clone(),
                format!("config.material_kind value {kind_value} is invalid"),
            ),
        }
    }
    for field in ["specular_color", "matcap_tint"] {
        if let Some(value) = obj.get(field) {
            let valid = value.as_array().is_some_and(|items| {
                items.len() == 3
                    && items
                        .iter()
                        .all(|item| item.as_f64().is_some_and(|number| number.is_finite()))
            });
            if !valid {
                diags.push(
                    AssetDiagnosticCode::InvalidConfig,
                    label,
                    None,
                    material.clone(),
                    format!("config.{field} must be an array of 3 finite numbers"),
                );
            }
        }
    }
    if let Some(value) = obj.get("specular_intensity")
        && !value.as_f64().is_some_and(|number| number.is_finite())
    {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            material.clone(),
            "config.specular_intensity must be a finite number",
        );
    }
    if let Some(value) = obj.get("matcap_layers") {
        match value.as_u64() {
            Some(layers) if (1..=8).contains(&layers) => parsed.matcap_layers = layers as u32,
            _ => diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                material.clone(),
                "config.matcap_layers must be an integer in 1..=8",
            ),
        }
    }
    if let Some(value) = obj.get("ramp_shadow_range") {
        match value.as_f64() {
            Some(range) if range.is_finite() && range > 0.003 => {}
            _ => diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                material.clone(),
                "config.ramp_shadow_range must be finite and greater than 0.003",
            ),
        }
    }
    parsed
}

fn resolve_packed_role(preset: Preset, kind: &str, explicit: PackedRole) -> Option<PackedRole> {
    let allowed = match (preset, kind) {
        (Preset::Genshin, "Body") => PackedRole::Unused,
        (Preset::Genshin, "Face") => PackedRole::FaceSdf,
        (Preset::Genshin, "Hair") => PackedRole::HairSpec,
        (Preset::Genshin, "Metal") => PackedRole::MetalMap,
        (Preset::Zzz, "Face") => PackedRole::FaceSdf,
        (Preset::Zzz, "Body" | "Hair" | "Metal") => PackedRole::Mix0,
        _ => return None,
    };
    match explicit {
        PackedRole::Auto => Some(allowed),
        role if role == allowed => Some(role),
        _ => None,
    }
}

fn expected_role_for_slot(
    slot: TextureSlot,
    preset: Preset,
    packed_role: Option<PackedRole>,
) -> Option<Option<TextureRole>> {
    match slot {
        TextureSlot::BaseColor => Some(Some(TextureRole::BaseColor)),
        TextureSlot::Normal => Some(Some(TextureRole::Normal)),
        TextureSlot::PackedMapA => Some(Some(match preset {
            Preset::Genshin => TextureRole::GenshinIlm,
            Preset::Zzz => TextureRole::ZzzMix1,
        })),
        TextureSlot::PackedMapB => match packed_role {
            Some(PackedRole::FaceSdf) => Some(Some(TextureRole::FaceSdf)),
            Some(PackedRole::MetalMap) => Some(Some(TextureRole::GenshinMetalMap)),
            Some(PackedRole::HairSpec) => Some(Some(TextureRole::GenshinHairSpec)),
            Some(PackedRole::Mix0) => Some(Some(TextureRole::ZzzMix0)),
            Some(PackedRole::Unused) => Some(None),
            _ => None,
        },
        TextureSlot::RampLut => Some(Some(match preset {
            Preset::Genshin => TextureRole::GenshinRamp10Row,
            Preset::Zzz => TextureRole::ZzzRamp5x5,
        })),
        TextureSlot::MatcapArray => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_material(
    value: &Value,
    index: usize,
    label: &str,
    textures: &HashMap<String, usize>,
    texture_entries: &[TextureEntry],
    matcaps: &HashMap<String, MatcapArrayEntry>,
    seen_material_ids: &mut HashSet<String>,
    diags: &mut DiagnosticSink,
) {
    let Some(obj) = value.as_object() else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            format!("materials[{index}] must be an object"),
        );
        return;
    };
    let id = match obj.get("id").and_then(Value::as_str) {
        Some(text) if !text.is_empty() => text.to_owned(),
        _ => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                None,
                format!("materials[{index}] is missing a non-empty string 'id'"),
            );
            return;
        }
    };
    if !seen_material_ids.insert(id.clone()) {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            Some(id.clone()),
            format!("duplicate material id '{id}'"),
        );
    }
    let material = Some(id.clone());

    let preset = match obj.get("preset").and_then(Value::as_str) {
        Some(text) => match Preset::parse(text) {
            Some(preset) => Some(preset),
            None => {
                diags.push(
                    AssetDiagnosticCode::UnknownPreset,
                    label,
                    None,
                    material.clone(),
                    format!("material '{id}' has unknown preset '{text}'"),
                );
                None
            }
        },
        None => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                material.clone(),
                format!("material '{id}' is missing a string 'preset'"),
            );
            None
        }
    };

    let config = parse_material_config(obj.get("config"), label, &material, diags);

    let mut resolved_packed_role: Option<PackedRole> = None;
    if let Some(preset) = preset {
        resolved_packed_role =
            resolve_packed_role(preset, &config.material_kind, config.packed_map_b_role);
        if resolved_packed_role.is_none() {
            let explicit = match config.packed_map_b_role {
                PackedRole::Auto => "Auto (no compatible role)",
                PackedRole::FaceSdf => "FaceSdf",
                PackedRole::MetalMap => "MetalMap",
                PackedRole::HairSpec => "HairSpec",
                PackedRole::Mix0 => "Mix0",
                PackedRole::Unused => "Unused",
            };
            diags.push(
                AssetDiagnosticCode::UnsupportedSlotRole,
                label,
                Some(TextureSlot::PackedMapB),
                material.clone(),
                format!(
                    "material '{id}' uses incompatible packed_map_b_role '{explicit}' for preset '{}' and material_kind '{}'",
                    preset.as_str(),
                    config.material_kind
                ),
            );
        }
    }

    let Some(slots_obj) = obj.get("slots").and_then(Value::as_object) else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            material.clone(),
            format!("material '{id}' is missing object 'slots'"),
        );
        return;
    };

    let slot_names = [
        ("base_color", TextureSlot::BaseColor),
        ("normal", TextureSlot::Normal),
        ("packed_map_a", TextureSlot::PackedMapA),
        ("packed_map_b", TextureSlot::PackedMapB),
        ("ramp_lut", TextureSlot::RampLut),
        ("matcap_array", TextureSlot::MatcapArray),
    ];
    let mut slot_refs: HashMap<TextureSlot, Option<String>> = HashMap::new();
    for (key, slot) in slot_names {
        let parsed = match slots_obj.get(key) {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => {
                diags.push(
                    AssetDiagnosticCode::InvalidConfig,
                    label,
                    Some(slot),
                    material.clone(),
                    format!("material '{id}' slots.{key} must be a string id or null"),
                );
                None
            }
        };
        slot_refs.insert(slot, parsed);
    }

    // Required slot checks.
    for (slot, key) in [
        (TextureSlot::BaseColor, "base_color"),
        (TextureSlot::PackedMapA, "packed_map_a"),
        (TextureSlot::RampLut, "ramp_lut"),
    ] {
        if slot_refs.get(&slot).and_then(Option::as_ref).is_none() {
            diags.push(
                AssetDiagnosticCode::MissingSlot,
                label,
                Some(slot),
                material.clone(),
                format!("material '{id}' is missing required slot '{key}'"),
            );
        }
    }
    if preset == Some(Preset::Zzz)
        && slot_refs
            .get(&TextureSlot::Normal)
            .and_then(Option::as_ref)
            .is_none()
    {
        diags.push(
            AssetDiagnosticCode::MissingSlot,
            label,
            Some(TextureSlot::Normal),
            material.clone(),
            format!("material '{id}' (ZzzHybridPbr) is missing required slot 'normal'"),
        );
    }
    if let Some(role) = resolved_packed_role
        && !matches!(role, PackedRole::Unused)
        && slot_refs
            .get(&TextureSlot::PackedMapB)
            .and_then(Option::as_ref)
            .is_none()
    {
        diags.push(
            AssetDiagnosticCode::MissingSlot,
            label,
            Some(TextureSlot::PackedMapB),
            material.clone(),
            format!(
                "material '{id}' requires packed_map_b for role '{}'",
                match role {
                    PackedRole::FaceSdf => "FaceSdf",
                    PackedRole::MetalMap => "MetalMap",
                    PackedRole::HairSpec => "HairSpec",
                    PackedRole::Mix0 => "Mix0",
                    _ => "Unused",
                }
            ),
        );
    }

    // Genshin must not bind a valid matcap array.
    let matcap_ref = slot_refs
        .get(&TextureSlot::MatcapArray)
        .and_then(Option::as_ref)
        .cloned();
    if preset == Some(Preset::Genshin) && matcap_ref.is_some() {
        diags.push(
            AssetDiagnosticCode::UnsupportedSlotRole,
            label,
            Some(TextureSlot::MatcapArray),
            material.clone(),
            format!("material '{id}' (GenshinClassic) must not bind matcap_array"),
        );
    }

    // Validate texture references.
    for (key, slot) in slot_names {
        let Some(Some(reference)) = slot_refs.get(&slot) else {
            continue;
        };
        if slot == TextureSlot::MatcapArray {
            match matcaps.get(reference) {
                Some(array) => {
                    if config.matcap_layers > array.layers.len() as u32 {
                        diags.push(
                            AssetDiagnosticCode::InvalidConfig,
                            label,
                            Some(slot),
                            material.clone(),
                            format!(
                                "material '{id}' config.matcap_layers={} exceeds matcap array '{}' layers ({})",
                                config.matcap_layers,
                                array.id,
                                array.layers.len()
                            ),
                        );
                    }
                }
                None => diags.push(
                    AssetDiagnosticCode::InvalidConfig,
                    label,
                    Some(slot),
                    material.clone(),
                    format!(
                        "material '{id}' slots.{key} references unknown matcap array '{reference}'"
                    ),
                ),
            }
            continue;
        }
        match textures.get(reference) {
            Some(index) => {
                let texture = &texture_entries[*index];
                if let Some(preset) = preset
                    && let Some(expected) =
                        expected_role_for_slot(slot, preset, resolved_packed_role)
                    && let Some(expected) = expected
                    && texture.role != expected
                {
                    diags.push(
                        AssetDiagnosticCode::InvalidConfig,
                        label,
                        Some(slot),
                        material.clone(),
                        format!(
                            "material '{id}' slots.{key} references texture '{}' with role '{}', expected '{}'",
                            reference,
                            texture.role.as_str(),
                            expected.as_str()
                        ),
                    );
                }
            }
            None => diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                Some(slot),
                material.clone(),
                format!("material '{id}' slots.{key} references unknown texture '{reference}'"),
            ),
        }
    }
}

fn validate_meshes(meshes: &[Value], label: &str, diags: &mut DiagnosticSink) {
    for (index, value) in meshes.iter().enumerate() {
        let Some(obj) = value.as_object() else {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                None,
                format!("meshes[{index}] must be an object"),
            );
            continue;
        };
        let id = match obj.get("id").and_then(Value::as_str) {
            Some(text) if !text.is_empty() => text,
            _ => {
                diags.push(
                    AssetDiagnosticCode::InvalidConfig,
                    label,
                    None,
                    None,
                    format!("meshes[{index}] is missing a non-empty string 'id'"),
                );
                continue;
            }
        };
        if !obj.get("path").is_some_and(Value::is_string) {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                None,
                format!("mesh '{id}' is missing string 'path'"),
            );
        }
        let attributes_ok = obj
            .get("attributes")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().all(Value::is_string)
                    && items
                        .iter()
                        .any(|item| item.as_str() == Some("_SMOOTH_NORMAL"))
            });
        if !attributes_ok {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                None,
                format!("mesh '{id}' attributes must include '_SMOOTH_NORMAL'"),
            );
        }
        let features_ok = obj
            .get("features")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                let mut seen = HashSet::new();
                items.iter().all(|item| {
                    matches!(item.as_str(), Some("skin" | "morph")) && seen.insert(item.as_str())
                })
            });
        if !features_ok {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                None,
                format!("mesh '{id}' features must only contain 'skin'/'morph'"),
            );
        }
        if !obj
            .get("primitives")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().all(Value::is_string))
        {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                None,
                format!("mesh '{id}' primitives must be an array of strings"),
            );
        }
    }
}

/// Validate a schema-v1 manifest, its PNG textures, `.meta` sidecars and SHA-256
/// hashes. Returns all diagnostics; an empty list means the manifest is valid.
pub fn check_texture_manifest(
    manifest_path: &Path,
    asset_root: Option<&Path>,
) -> Vec<AssetDiagnostic> {
    let mut diags = DiagnosticSink::new();
    let label = manifest_label(manifest_path);
    let root = asset_root.map(Path::to_path_buf).unwrap_or_else(|| {
        manifest_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    });

    let text = match std::fs::read_to_string(manifest_path) {
        Ok(text) => text,
        Err(err) => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &label,
                None,
                None,
                format!(
                    "failed to read manifest '{}': {err}",
                    manifest_path.display()
                ),
            );
            return diags.into_vec();
        }
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(err) => {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &label,
                None,
                None,
                format!("failed to parse manifest JSON: {err}"),
            );
            return diags.into_vec();
        }
    };
    let Some(obj) = value.as_object() else {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            &label,
            None,
            None,
            "manifest root must be a JSON object",
        );
        return diags.into_vec();
    };

    validate_top_level(obj, &label, &mut diags);

    let textures_values = obj
        .get("textures")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut texture_entries: Vec<TextureEntry> = Vec::new();
    let mut texture_index: HashMap<String, usize> = HashMap::new();
    for value in &textures_values {
        if let Some(entry) = parse_texture_entry(value, &label, &mut diags) {
            if texture_index.contains_key(&entry.id) {
                diags.push(
                    AssetDiagnosticCode::InvalidConfig,
                    &entry.path,
                    Some(entry.role.slot()),
                    None,
                    format!("duplicate texture id '{}'", entry.id),
                );
                continue;
            }
            texture_index.insert(entry.id.clone(), texture_entries.len());
            texture_entries.push(entry);
        }
    }

    for entry in &texture_entries {
        validate_texture_entry(entry, &root, &mut diags);
    }

    let meshes = obj
        .get("meshes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    validate_meshes(&meshes, &label, &mut diags);

    let mut matcaps: HashMap<String, MatcapArrayEntry> = HashMap::new();
    let matcap_values = obj
        .get("matcap_arrays")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for value in &matcap_values {
        let Some(array) = parse_matcap_array(value, &label, &mut diags) else {
            continue;
        };
        if matcaps.contains_key(&array.id) {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &label,
                Some(TextureSlot::MatcapArray),
                None,
                format!("duplicate matcap array id '{}'", array.id),
            );
            continue;
        }
        validate_matcap_array(&array, &texture_index, &texture_entries, &mut diags);
        matcaps.insert(array.id.clone(), array);
    }

    let materials = obj
        .get("materials")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut seen_material_ids = HashSet::new();
    for (index, value) in materials.iter().enumerate() {
        validate_material(
            value,
            index,
            &label,
            &texture_index,
            &texture_entries,
            &matcaps,
            &mut seen_material_ids,
            &mut diags,
        );
    }

    diags.into_vec()
}

fn validate_top_level(obj: &Map<String, Value>, label: &str, diags: &mut DiagnosticSink) {
    match obj.get("schema_version").and_then(Value::as_u64) {
        Some(1) => {}
        Some(version) => diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            format!("schema_version must be 1 (got {version})"),
        ),
        None => diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            "manifest is missing integer 'schema_version'",
        ),
    }
    match obj.get("fixture_id").and_then(Value::as_str) {
        Some("golden") => {}
        Some(other) => diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            format!("fixture_id must be \"golden\" (got \"{other}\")"),
        ),
        None => diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            "manifest is missing string 'fixture_id'",
        ),
    }
    match obj.get("generator").and_then(Value::as_str) {
        Some("bevy_hoyo_npr.golden_fixture.v1") => {}
        Some(other) => diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            format!("generator must be \"bevy_hoyo_npr.golden_fixture.v1\" (got \"{other}\")"),
        ),
        None => diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            "manifest is missing string 'generator'",
        ),
    }
    match obj.get("seed").and_then(Value::as_u64) {
        Some(1_196_379_204) => {}
        Some(seed) => diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            format!("seed must be 1196379204 (got {seed})"),
        ),
        None => diags.push(
            AssetDiagnosticCode::InvalidConfig,
            label,
            None,
            None,
            "manifest is missing integer 'seed'",
        ),
    }
    for field in ["meshes", "textures", "matcap_arrays", "materials"] {
        if !obj.get(field).is_some_and(Value::is_array) {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                label,
                None,
                None,
                format!("manifest field '{field}' must be an array"),
            );
        }
    }
}

fn validate_matcap_array(
    array: &MatcapArrayEntry,
    texture_index: &HashMap<String, usize>,
    texture_entries: &[TextureEntry],
    diags: &mut DiagnosticSink,
) {
    let array_asset = array
        .layers
        .first()
        .and_then(|id| texture_index.get(id))
        .map(|index| texture_entries[*index].path.clone())
        .unwrap_or_else(|| format!("matcap_arrays/{}", array.id));
    let slot = Some(TextureSlot::MatcapArray);
    if array.layers.is_empty() || array.layers.len() > 8 {
        diags.push(
            AssetDiagnosticCode::InvalidConfig,
            &array_asset,
            slot,
            None,
            format!(
                "matcap array '{}' must have 1..=8 layers (got {})",
                array.id,
                array.layers.len()
            ),
        );
    }
    let mut seen_layers = HashSet::new();
    for layer_id in &array.layers {
        if !seen_layers.insert(layer_id) {
            diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &array_asset,
                slot,
                None,
                format!(
                    "matcap array '{}' lists duplicate layer '{layer_id}'",
                    array.id
                ),
            );
        }
        match texture_index.get(layer_id) {
            Some(index) => {
                let texture = &texture_entries[*index];
                if texture.role != TextureRole::MatcapLayer {
                    diags.push(
                        AssetDiagnosticCode::InvalidConfig,
                        &texture.path,
                        slot,
                        None,
                        format!(
                            "matcap array '{}' layer '{layer_id}' has role '{}', expected 'matcap_layer'",
                            array.id,
                            texture.role.as_str()
                        ),
                    );
                }
                if texture.width != array.width || texture.height != array.height {
                    diags.push(
                        AssetDiagnosticCode::DimensionMismatch,
                        &texture.path,
                        slot,
                        None,
                        format!(
                            "matcap array '{}' is {}x{} but layer '{layer_id}' is {}x{}",
                            array.id, array.width, array.height, texture.width, texture.height
                        ),
                    );
                }
            }
            None => diags.push(
                AssetDiagnosticCode::InvalidConfig,
                &array_asset,
                slot,
                None,
                format!(
                    "matcap array '{}' references unknown texture id '{layer_id}'",
                    array.id
                ),
            ),
        }
    }
    if array.color_space != "linear" {
        diags.push(
            AssetDiagnosticCode::ColorSpaceMismatch,
            &array_asset,
            slot,
            None,
            format!(
                "matcap array '{}' must be linear (got '{}')",
                array.id, array.color_space
            ),
        );
    }
    validate_manifest_sampler(
        &array.sampler,
        TextureRole::MatcapLayer,
        &array_asset,
        slot,
        diags,
    );
    if array.mipmaps {
        diags.push(
            AssetDiagnosticCode::MipmapForbidden,
            &array_asset,
            slot,
            None,
            format!("matcap array '{}' sets mipmaps=true (forbidden)", array.id),
        );
    }
    validate_compression(
        &array.compression,
        TextureRole::MatcapLayer,
        &array_asset,
        slot,
        "manifest matcap_arrays compression",
        diags,
    );
}

// ---------------------------------------------------------------------------
// texture-pack
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SwizzleChannel {
    R,
    G,
    B,
    A,
    One,
    Zero,
}

impl SwizzleChannel {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "R" => Some(Self::R),
            "G" => Some(Self::G),
            "B" => Some(Self::B),
            "A" => Some(Self::A),
            "One" => Some(Self::One),
            "Zero" => Some(Self::Zero),
            _ => None,
        }
    }

    fn sample(self, texel: [f64; 4]) -> f64 {
        match self {
            Self::R => texel[0],
            Self::G => texel[1],
            Self::B => texel[2],
            Self::A => texel[3],
            Self::One => 1.0,
            Self::Zero => 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum ChannelExpr {
    Constant(f64),
    Input {
        source: usize,
        channel: SwizzleChannel,
    },
}

fn fail<T>(message: impl Into<String>) -> ToolResult<T> {
    Err(ToolError(message.into()).into())
}

fn parse_channel_name(value: &str) -> ToolResult<SwizzleChannel> {
    SwizzleChannel::parse(value)
        .ok_or_else(|| ToolError(format!("invalid channel name '{value}'")).into())
}

fn parse_channel_expr(
    value: &Value,
    source_ids: &[String],
    context: &str,
) -> ToolResult<ChannelExpr> {
    match value {
        Value::Number(number) => {
            let constant = number
                .as_f64()
                .ok_or_else(|| ToolError(format!("{context}: invalid constant")))?;
            if !constant.is_finite() || !(0.0..=1.0).contains(&constant) {
                return fail(format!(
                    "{context}: constant must be a finite number in [0, 1]"
                ));
            }
            Ok(ChannelExpr::Constant(constant))
        }
        Value::String(text) => {
            let channel =
                parse_channel_name(text).map_err(|err| ToolError(format!("{context}: {err}")))?;
            match channel {
                SwizzleChannel::One => Ok(ChannelExpr::Constant(1.0)),
                SwizzleChannel::Zero => Ok(ChannelExpr::Constant(0.0)),
                other => {
                    if source_ids.len() == 1 {
                        Ok(ChannelExpr::Input {
                            source: 0,
                            channel: other,
                        })
                    } else {
                        fail(format!(
                            "{context}: string channel '{text}' is ambiguous with {} inputs; use {{\"input\": id, \"channel\": \"...\"}}",
                            source_ids.len()
                        ))
                    }
                }
            }
        }
        Value::Object(obj) => {
            let constant = obj.get("constant").or_else(|| obj.get("value"));
            let input = obj.get("input").or_else(|| obj.get("source"));
            match (constant, input) {
                (Some(constant), None) => parse_channel_expr(constant, source_ids, context),
                (None, Some(Value::String(input_id))) => {
                    let source =
                        source_ids
                            .iter()
                            .position(|id| id == input_id)
                            .ok_or_else(|| {
                                ToolError(format!(
                                    "{context}: channel references missing input '{input_id}'"
                                ))
                            })?;
                    let channel_value = obj
                        .get("channel")
                        .or_else(|| obj.get("swizzle"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            ToolError(format!(
                                "{context}: channel expression requires string 'channel'"
                            ))
                        })?;
                    let channel = parse_channel_name(channel_value)
                        .map_err(|err| ToolError(format!("{context}: {err}")))?;
                    match channel {
                        SwizzleChannel::One => Ok(ChannelExpr::Constant(1.0)),
                        SwizzleChannel::Zero => Ok(ChannelExpr::Constant(0.0)),
                        other => Ok(ChannelExpr::Input {
                            source,
                            channel: other,
                        }),
                    }
                }
                _ => fail(format!(
                    "{context}: channel must be a number, a channel string, {{\"constant\": v}} or {{\"input\": id, \"channel\": \"R\"}}"
                )),
            }
        }
        _ => fail(format!("{context}: unsupported channel expression")),
    }
}

fn parse_swizzle_field(value: &Value, context: &str) -> ToolResult<[SwizzleChannel; 4]> {
    let parse_one = |value: &Value| -> ToolResult<SwizzleChannel> {
        let text = value
            .as_str()
            .ok_or_else(|| ToolError(format!("{context}: swizzle entries must be strings")))?;
        SwizzleChannel::parse(text)
            .ok_or_else(|| ToolError(format!("{context}: invalid swizzle channel '{text}'")).into())
    };
    match value {
        Value::Object(obj) => {
            let r = obj
                .get("r")
                .ok_or_else(|| ToolError(format!("{context}: missing 'r'")))?;
            let g = obj
                .get("g")
                .ok_or_else(|| ToolError(format!("{context}: missing 'g'")))?;
            let b = obj
                .get("b")
                .ok_or_else(|| ToolError(format!("{context}: missing 'b'")))?;
            let a = obj
                .get("a")
                .ok_or_else(|| ToolError(format!("{context}: missing 'a'")))?;
            Ok([parse_one(r)?, parse_one(g)?, parse_one(b)?, parse_one(a)?])
        }
        Value::Array(items) if items.len() == 4 => Ok([
            parse_one(&items[0])?,
            parse_one(&items[1])?,
            parse_one(&items[2])?,
            parse_one(&items[3])?,
        ]),
        _ => fail(format!(
            "{context}: swizzle must be {{r,g,b,a}} or a 4-element array"
        )),
    }
}

/// Pack up to four source PNGs (or constants) into a deterministic lossless
/// RGBA8 PNG using per-channel expressions and an optional `ChannelSwizzle`.
pub fn pack_texture(spec_arg: &str, out: &Path) -> ToolResult<()> {
    let trimmed = spec_arg.trim();
    let (spec_text, base_dir) = if trimmed.starts_with('{') {
        (trimmed.to_owned(), PathBuf::from("."))
    } else {
        let spec_path = Path::new(spec_arg);
        let text = std::fs::read_to_string(spec_path).map_err(|err| {
            ToolError(format!(
                "failed to read texture-pack spec '{}': {err}",
                spec_path.display()
            ))
        })?;
        let base = spec_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        (text, base)
    };
    let value: Value = serde_json::from_str(&spec_text)
        .map_err(|err| ToolError(format!("failed to parse texture-pack spec JSON: {err}")))?;
    let Some(obj) = value.as_object() else {
        return fail("texture-pack spec root must be a JSON object");
    };

    let explicit_width = match obj.get("width") {
        Some(value) => Some(
            value
                .as_u64()
                .filter(|width| *width > 0 && *width <= u64::from(u32::MAX))
                .ok_or_else(|| ToolError("spec.width must be a positive integer".into()))?
                as u32,
        ),
        None => None,
    };
    let explicit_height = match obj.get("height") {
        Some(value) => Some(
            value
                .as_u64()
                .filter(|height| *height > 0 && *height <= u64::from(u32::MAX))
                .ok_or_else(|| ToolError("spec.height must be a positive integer".into()))?
                as u32,
        ),
        None => None,
    };
    if explicit_width.is_some() != explicit_height.is_some() {
        return fail("spec.width and spec.height must be provided together");
    }

    // Inputs: array of {id, path} or an object map id -> path.
    let mut sources_spec: Vec<(String, String)> = Vec::new();
    let inputs_value = obj.get("inputs").or_else(|| obj.get("sources"));
    if let Some(inputs_value) = inputs_value {
        match inputs_value {
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    let Some(item_obj) = item.as_object() else {
                        return fail(format!("inputs[{index}] must be an object"));
                    };
                    let id = item_obj
                        .get("id")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            ToolError(format!("inputs[{index}] is missing string 'id'"))
                        })?
                        .to_owned();
                    let path = item_obj
                        .get("path")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            ToolError(format!("inputs[{index}] is missing string 'path'"))
                        })?
                        .to_owned();
                    sources_spec.push((id, path));
                }
            }
            Value::Object(map) => {
                for (id, path_value) in map {
                    let path = path_value.as_str().ok_or_else(|| {
                        ToolError(format!("inputs['{id}'] must be a string path"))
                    })?;
                    sources_spec.push((id.clone(), path.to_owned()));
                }
            }
            _ => return fail("spec.inputs must be an array or an object map"),
        }
    }
    if sources_spec.len() > 4 {
        return fail(format!(
            "texture-pack supports at most 4 source PNGs (got {})",
            sources_spec.len()
        ));
    }
    let mut source_ids: Vec<String> = Vec::with_capacity(sources_spec.len());
    for (id, _) in &sources_spec {
        if id.is_empty() {
            return fail("input id must not be empty");
        }
        if source_ids.contains(id) {
            return fail(format!("duplicate input id '{id}'"));
        }
        source_ids.push(id.clone());
    }

    let mut sources: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(sources_spec.len());
    for (id, relative) in &sources_spec {
        let source_path = base_dir.join(relative);
        let image = read_png_rgba8(&source_path).map_err(|err| {
            ToolError(format!(
                "failed to read input '{id}' PNG '{}': {err}",
                source_path.display()
            ))
        })?;
        sources.push((image.width, image.height, image.pixels));
    }

    let dimensions = if let Some((first_width, first_height, _)) = sources.first() {
        let (width, height) = (*first_width, *first_height);
        for (index, (source_width, source_height, _)) in sources.iter().enumerate() {
            if *source_width != width || *source_height != height {
                return fail(format!(
                    "input size mismatch: '{}' is {width}x{height} but '{}' is {}x{}",
                    sources_spec[0].0, sources_spec[index].0, *source_width, *source_height
                ));
            }
        }
        if let (Some(spec_width), Some(spec_height)) = (explicit_width, explicit_height)
            && (spec_width != width || spec_height != height)
        {
            return fail(format!(
                "spec dimensions {spec_width}x{spec_height} do not match input PNG dimensions {width}x{height}"
            ));
        }
        (width, height)
    } else {
        match (explicit_width, explicit_height) {
            (Some(width), Some(height)) => (width, height),
            _ => return fail("spec must declare width and height when no input PNGs are provided"),
        }
    };
    let (width, height) = dimensions;

    let Some(channels_obj) = obj.get("channels").and_then(Value::as_object) else {
        return fail("spec.channels must be an object with r/g/b/a entries");
    };
    let mut channel_exprs: [Option<ChannelExpr>; 4] = [None; 4];
    for (key, value) in channels_obj {
        let normalized = key.to_ascii_lowercase();
        let index = match normalized.as_str() {
            "r" => 0usize,
            "g" => 1,
            "b" => 2,
            "a" => 3,
            _ => return fail(format!("spec.channels has unknown channel key '{key}'")),
        };
        channel_exprs[index] = Some(parse_channel_expr(
            value,
            &source_ids,
            &format!("spec.channels.{key}"),
        )?);
    }
    let names = ["r", "g", "b", "a"];
    for (index, name) in names.iter().enumerate() {
        if channel_exprs[index].is_none() {
            return fail(format!("spec.channels is missing '{name}'"));
        }
    }
    let exprs = [
        channel_exprs[0].unwrap(),
        channel_exprs[1].unwrap(),
        channel_exprs[2].unwrap(),
        channel_exprs[3].unwrap(),
    ];

    let swizzle = match obj.get("swizzle") {
        Some(value) => parse_swizzle_field(value, "spec.swizzle")?,
        None => [
            SwizzleChannel::R,
            SwizzleChannel::G,
            SwizzleChannel::B,
            SwizzleChannel::A,
        ],
    };

    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| ToolError("output dimensions overflow".into()))?;
    let mut output_pixels = vec![0u8; pixel_count * 4];
    for index in 0..pixel_count {
        let source_offset = index * 4;
        let mut raw = [0.0f64; 4];
        for (channel_index, expr) in exprs.iter().enumerate() {
            raw[channel_index] = match expr {
                ChannelExpr::Constant(value) => *value,
                ChannelExpr::Input { source, channel } => {
                    let pixels = &sources[*source].2;
                    let texel = [
                        f64::from(pixels[source_offset]) / 255.0,
                        f64::from(pixels[source_offset + 1]) / 255.0,
                        f64::from(pixels[source_offset + 2]) / 255.0,
                        f64::from(pixels[source_offset + 3]) / 255.0,
                    ];
                    channel.sample(texel)
                }
            };
        }
        for (channel_index, swizzle_channel) in swizzle.iter().enumerate() {
            let value = swizzle_channel.sample(raw).clamp(0.0, 1.0);
            output_pixels[index * 4 + channel_index] = (value * 255.0).round() as u8;
        }
    }

    write_rgba8_png(out, width, height, &output_pixels)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "hoyo-npr-tools-texture-{label}-{}-{nanos}-{counter}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn solid_rgba(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            pixels.extend_from_slice(&rgba);
        }
        pixels
    }

    fn meta_ron(
        is_srgb: bool,
        address: &str,
        mipmap_filter: &str,
        lod_max_clamp: f32,
        expand_grayscale: bool,
    ) -> String {
        format!(
            r#"(
    meta_format_version: "1.0",
    asset: Load(
        loader: "bevy_image::image_loader::ImageLoader",
        settings: (
            format: FromExtension,
            texture_format: None,
            is_srgb: {is_srgb},
            sampler: Descriptor((
                label: None,
                address_mode_u: {address},
                address_mode_v: {address},
                address_mode_w: {address},
                mag_filter: Linear,
                min_filter: Linear,
                mipmap_filter: {mipmap_filter},
                lod_min_clamp: 0.0,
                lod_max_clamp: {lod_max_clamp},
                compare: None,
                anisotropy_clamp: 1,
                border_color: None,
            )),
            asset_usage: "MAIN_WORLD | RENDER_WORLD",
            array_layout: None,
            expand_grayscale: {expand_grayscale},
        ),
    ),
)"#
        )
    }

    struct Fixture {
        root: PathBuf,
        manifest_path: PathBuf,
        files: HashMap<String, PathBuf>,
    }

    impl Fixture {
        fn cleanup(self) {
            std::fs::remove_dir_all(&self.root).ok();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_fixture_texture(
        root: &Path,
        files: &mut HashMap<String, PathBuf>,
        texture_entries: &mut Vec<Value>,
        id: &str,
        rel: &str,
        role: &str,
        width: u32,
        height: u32,
        png_info: (&str, u8, u8),
        color_space: &str,
        sampler: Value,
        mipmaps: bool,
        compression: &str,
        pixels: Vec<u8>,
        meta: String,
    ) {
        let full = root.join(rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        write_rgba8_png(&full, width, height, &pixels).unwrap();
        let bytes = std::fs::read(&full).unwrap();
        let sha = crate::sha256_hex(&bytes);
        let mut meta_os = full.as_os_str().to_os_string();
        meta_os.push(".meta");
        let meta_path = PathBuf::from(meta_os);
        std::fs::write(&meta_path, meta).unwrap();
        files.insert(id.to_owned(), full);
        texture_entries.push(serde_json::json!({
            "id": id,
            "path": rel,
            "role": role,
            "width": width,
            "height": height,
            "png": { "color_type": png_info.0, "bit_depth": png_info.1, "channels": png_info.2 },
            "color_space": color_space,
            "sampler": sampler,
            "mipmaps": mipmaps,
            "compression": compression,
            "sha256": sha,
        }));
    }

    fn build_valid_fixture() -> Fixture {
        let root = temp_dir("valid");
        let textures_dir = root.join("textures");
        let matcap_dir = textures_dir.join("matcap");
        std::fs::create_dir_all(&matcap_dir).unwrap();

        let mut files: HashMap<String, PathBuf> = HashMap::new();
        let mut texture_entries: Vec<Value> = Vec::new();

        let strict_sampler = serde_json::json!({
            "address_u": "clamp_to_edge",
            "address_v": "clamp_to_edge",
            "mag_filter": "linear",
            "min_filter": "linear",
            "mipmap_filter": "nearest",
        });
        let linear_sampler = serde_json::json!({
            "address_u": "clamp_to_edge",
            "address_v": "clamp_to_edge",
            "mag_filter": "linear",
            "min_filter": "linear",
            "mipmap_filter": "linear",
        });
        let strict_meta = meta_ron(false, "ClampToEdge", "Nearest", 0.0, true);

        add_fixture_texture(
            &root,
            &mut files,
            &mut texture_entries,
            "base_color",
            "textures/base_color.png",
            "base_color",
            64,
            64,
            ("rgba8", 8, 4),
            "srgb",
            linear_sampler.clone(),
            false,
            "none",
            solid_rgba(64, 64, [200, 180, 160, 255]),
            meta_ron(true, "ClampToEdge", "Linear", 32.0, true),
        );
        add_fixture_texture(
            &root,
            &mut files,
            &mut texture_entries,
            "normal",
            "textures/normal.png",
            "normal",
            64,
            64,
            ("rgba8", 8, 4),
            "linear",
            linear_sampler.clone(),
            false,
            "none",
            solid_rgba(64, 64, [128, 128, 255, 255]),
            meta_ron(false, "ClampToEdge", "Linear", 32.0, true),
        );
        add_fixture_texture(
            &root,
            &mut files,
            &mut texture_entries,
            "genshin_ilm",
            "textures/genshin_ilm.png",
            "genshin_ilm",
            64,
            64,
            ("rgba8", 8, 4),
            "linear",
            linear_sampler.clone(),
            false,
            "none",
            solid_rgba(64, 64, [10, 20, 30, 128]),
            meta_ron(false, "ClampToEdge", "Linear", 32.0, true),
        );
        add_fixture_texture(
            &root,
            &mut files,
            &mut texture_entries,
            "zzz_mix1",
            "textures/zzz_mix1.png",
            "zzz_mix1",
            64,
            64,
            ("rgba8", 8, 4),
            "linear",
            linear_sampler.clone(),
            false,
            "none",
            solid_rgba(64, 64, [10, 20, 30, 255]),
            meta_ron(false, "ClampToEdge", "Linear", 32.0, true),
        );
        add_fixture_texture(
            &root,
            &mut files,
            &mut texture_entries,
            "zzz_mix0",
            "textures/zzz_mix0.png",
            "zzz_mix0",
            64,
            64,
            ("rgba8", 8, 4),
            "linear",
            linear_sampler.clone(),
            false,
            "none",
            solid_rgba(64, 64, [255, 20, 51, 96]),
            meta_ron(false, "ClampToEdge", "Linear", 32.0, true),
        );

        // FaceSDF is a 16-bit single-channel grayscale PNG; build it manually.
        {
            let face_path = root.join("textures/face_sdf.png");
            let samples: Vec<u16> = (0..64 * 64u32)
                .map(|index| u16::try_from(index % 65536).unwrap())
                .collect();
            crate::write_gray16_png(&face_path, 64, 64, &samples).unwrap();
            let bytes = std::fs::read(&face_path).unwrap();
            let sha = crate::sha256_hex(&bytes);
            let mut meta_os = face_path.as_os_str().to_os_string();
            meta_os.push(".meta");
            std::fs::write(
                PathBuf::from(meta_os),
                meta_ron(false, "ClampToEdge", "Nearest", 0.0, false),
            )
            .unwrap();
            files.insert("face_sdf".to_owned(), face_path);
            texture_entries.push(serde_json::json!({
                "id": "face_sdf",
                "path": "textures/face_sdf.png",
                "role": "face_sdf",
                "width": 64,
                "height": 64,
                "png": { "color_type": "gray16", "bit_depth": 16, "channels": 1 },
                "color_space": "linear",
                "sampler": strict_sampler.clone(),
                "mipmaps": false,
                "compression": "none",
                "sha256": sha,
            }));
        }

        add_fixture_texture(
            &root,
            &mut files,
            &mut texture_entries,
            "genshin_ramp_10row",
            "textures/genshin_ramp_10row.png",
            "genshin_ramp_10row",
            256,
            10,
            ("rgba8", 8, 4),
            "linear",
            strict_sampler.clone(),
            false,
            "none",
            solid_rgba(256, 10, [255, 255, 255, 255]),
            strict_meta.clone(),
        );
        add_fixture_texture(
            &root,
            &mut files,
            &mut texture_entries,
            "zzz_ramp_5x5",
            "textures/zzz_ramp_5x5.png",
            "zzz_ramp_5x5",
            256,
            25,
            ("rgba8", 8, 4),
            "linear",
            strict_sampler.clone(),
            false,
            "none",
            solid_rgba(256, 25, [255, 255, 255, 255]),
            strict_meta.clone(),
        );

        let mut layer_ids = Vec::new();
        for index in 0..4 {
            let id = format!("matcap_layer_{index:02}");
            let rel = format!("textures/matcap/layer_{index:02}.png");
            layer_ids.push(id.clone());
            add_fixture_texture(
                &root,
                &mut files,
                &mut texture_entries,
                &id,
                &rel,
                "matcap_layer",
                64,
                64,
                ("rgba8", 8, 4),
                "linear",
                strict_sampler.clone(),
                false,
                "none",
                solid_rgba(64, 64, [index as u8 * 40, 80, 120, 255]),
                strict_meta.clone(),
            );
        }

        let strict_material_config = |role: &str, kind: &str| {
            serde_json::json!({
                "swizzle_packed_map_a": { "r": "R", "g": "G", "b": "B", "a": "A" },
                "swizzle_packed_map_b": { "r": "R", "g": "G", "b": "B", "a": "A" },
                "packed_map_b_role": role,
                "material_kind": kind,
                "specular_color": [1.0, 1.0, 1.0],
                "specular_intensity": 1.0,
                "matcap_tint": [1.0, 1.0, 1.0],
                "matcap_layers": 4,
                "ramp_shadow_range": 0.5,
            })
        };

        let materials = vec![
            serde_json::json!({
                "id": "genshin_face",
                "source_material": "face",
                "preset": "GenshinClassic",
                "slots": {
                    "base_color": "base_color",
                    "normal": "normal",
                    "packed_map_a": "genshin_ilm",
                    "packed_map_b": "face_sdf",
                    "ramp_lut": "genshin_ramp_10row",
                    "matcap_array": null
                },
                "config": strict_material_config("FaceSdf", "Face"),
            }),
            serde_json::json!({
                "id": "zzz_body",
                "source_material": "body",
                "preset": "ZzzHybridPbr",
                "slots": {
                    "base_color": "base_color",
                    "normal": "normal",
                    "packed_map_a": "zzz_mix1",
                    "packed_map_b": "zzz_mix0",
                    "ramp_lut": "zzz_ramp_5x5",
                    "matcap_array": "zzz_matcap"
                },
                "config": strict_material_config("Mix0", "Body"),
            }),
        ];

        let manifest = serde_json::json!({
            "schema_version": 1,
            "fixture_id": "golden",
            "generator": "bevy_hoyo_npr.golden_fixture.v1",
            "seed": 1196379204u32,
            "meshes": [{
                "id": "golden_static",
                "path": "meshes/character.gltf",
                "attributes": ["POSITION", "NORMAL", "TANGENT", "TEXCOORD_0", "COLOR_0", "_SMOOTH_NORMAL"],
                "primitives": ["body", "face", "hair", "metal"],
                "features": []
            }],
            "textures": texture_entries,
            "matcap_arrays": [{
                "id": "zzz_matcap",
                "layers": layer_ids,
                "width": 64,
                "height": 64,
                "color_space": "linear",
                "sampler": strict_sampler,
                "mipmaps": false,
                "compression": "none"
            }],
            "materials": materials,
        });
        let manifest_path = root.join("manifest.json");
        std::fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        Fixture {
            root,
            manifest_path,
            files,
        }
    }

    fn mutate_manifest(fixture: &Fixture, mutator: impl FnOnce(&mut Value)) -> PathBuf {
        let mut value: Value =
            serde_json::from_str(&std::fs::read_to_string(&fixture.manifest_path).unwrap())
                .unwrap();
        mutator(&mut value);
        let path = fixture.root.join("manifest-mutated.json");
        std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
        path
    }

    fn codes(diagnostics: &[AssetDiagnostic]) -> Vec<AssetDiagnosticCode> {
        diagnostics.iter().map(|item| item.code).collect()
    }

    #[test]
    fn valid_manifest_has_no_diagnostics() {
        let fixture = build_valid_fixture();
        let diagnostics = check_texture_manifest(&fixture.manifest_path, None);
        assert!(
            diagnostics.is_empty(),
            "unexpected diagnostics: {diagnostics:#?}"
        );
        fixture.cleanup();
    }

    #[test]
    fn detects_srgb_mismatch_in_manifest_and_meta() {
        let fixture = build_valid_fixture();
        let manifest = mutate_manifest(&fixture, |value| {
            // base_color must be sRGB but declares linear.
            value["textures"][0]["color_space"] = Value::String("linear".to_owned());
            // face_sdf must be Linear but its meta declares sRGB.
            let face = value["textures"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|entry| entry["id"] == "face_sdf")
                .unwrap();
            assert_eq!(face["id"], "face_sdf");
        });
        // Rewrite face_sdf .meta to is_srgb true.
        let face_meta = PathBuf::from(format!("{}.meta", fixture.files["face_sdf"].display()));
        std::fs::write(
            &face_meta,
            meta_ron(true, "ClampToEdge", "Nearest", 0.0, false),
        )
        .unwrap();
        // Update manifest sha not needed: meta is not hashed.
        let diagnostics = check_texture_manifest(&manifest, None);
        let found = codes(&diagnostics);
        assert!(found.contains(&AssetDiagnosticCode::ColorSpaceMismatch));
        assert!(!diagnostics.is_empty());
        fixture.cleanup();
    }

    #[test]
    fn detects_face_sdf_bit_depth_and_channel_mismatch() {
        let fixture = build_valid_fixture();
        // Replace face_sdf.png with an 8-bit RGBA PNG while manifest still says gray16.
        let face_path = fixture.root.join("textures/face_sdf.png");
        write_rgba8_png(&face_path, 64, 64, &solid_rgba(64, 64, [0, 0, 0, 255])).unwrap();
        let new_sha = crate::sha256_hex(&std::fs::read(&face_path).unwrap());
        let manifest = mutate_manifest(&fixture, |value| {
            let face = value["textures"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|entry| entry["id"] == "face_sdf")
                .unwrap();
            face["sha256"] = Value::String(new_sha);
        });
        let diagnostics = check_texture_manifest(&manifest, None);
        let found = codes(&diagnostics);
        assert!(found.contains(&AssetDiagnosticCode::BitDepthMismatch));
        assert!(found.contains(&AssetDiagnosticCode::ChannelCountMismatch));
        fixture.cleanup();
    }

    #[test]
    fn detects_address_mipmap_and_compression_violations() {
        let fixture = build_valid_fixture();
        let manifest = mutate_manifest(&fixture, |value| {
            let textures = value["textures"].as_array_mut().unwrap();
            for entry in textures.iter_mut() {
                if entry["id"] == "genshin_ramp_10row" {
                    entry["sampler"]["address_u"] = Value::String("repeat".to_owned());
                    entry["sampler"]["mipmap_filter"] = Value::String("linear".to_owned());
                    entry["mipmaps"] = Value::Bool(true);
                }
                if entry["id"] == "genshin_ilm" {
                    entry["compression"] = Value::String("bc7".to_owned());
                }
                if entry["id"] == "base_color" {
                    entry["compression"] = Value::String("bc1".to_owned());
                }
            }
        });
        // Also make the ramp .meta use Repeat/Linear/32.
        let ramp_meta = PathBuf::from(format!(
            "{}.meta",
            fixture.files["genshin_ramp_10row"].display()
        ));
        std::fs::write(&ramp_meta, meta_ron(false, "Repeat", "Linear", 32.0, true)).unwrap();
        let diagnostics = check_texture_manifest(&manifest, None);
        let found = codes(&diagnostics);
        assert!(found.contains(&AssetDiagnosticCode::AddressModeNotClamp));
        assert!(found.contains(&AssetDiagnosticCode::MipmapForbidden));
        assert!(found.contains(&AssetDiagnosticCode::CompressionForbidden));
        fixture.cleanup();
    }

    #[test]
    fn detects_dimension_and_missing_file_errors() {
        let fixture = build_valid_fixture();
        // Ramp PNG is 256x10; declare and create 256x11 is not needed: mutate manifest to 256x11.
        let manifest = mutate_manifest(&fixture, |value| {
            let ramp = value["textures"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|entry| entry["id"] == "genshin_ramp_10row")
                .unwrap();
            ramp["width"] = Value::from(256);
            ramp["height"] = Value::from(11);
            let face = value["textures"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|entry| entry["id"] == "face_sdf")
                .unwrap();
            face["path"] = Value::String("textures/missing_face_sdf.png".to_owned());
        });
        let diagnostics = check_texture_manifest(&manifest, None);
        let found = codes(&diagnostics);
        assert!(found.contains(&AssetDiagnosticCode::DimensionMismatch));
        assert!(found.contains(&AssetDiagnosticCode::MissingSlot));
        fixture.cleanup();
    }

    #[test]
    fn detects_material_role_slot_and_config_errors() {
        let fixture = build_valid_fixture();
        let manifest = mutate_manifest(&fixture, |value| {
            // Unknown preset.
            let materials = value["materials"].as_array_mut().unwrap();
            materials[0]["preset"] = Value::String("UnknownPreset".to_owned());
            // Genshin material binding Mix0 -> UnsupportedSlotRole, using zzz matcap -> UnsupportedSlotRole.
            materials[1]["preset"] = Value::String("GenshinClassic".to_owned());
            // Missing required ramp_lut.
            materials[1]["slots"]["ramp_lut"] = Value::Null;
            // Invalid matcap_layers.
            materials[1]["config"]["matcap_layers"] = Value::from(0);
            // Invalid swizzle channel.
            materials[1]["config"]["swizzle_packed_map_a"]["r"] = Value::String("Q".to_owned());
        });
        let diagnostics = check_texture_manifest(&manifest, None);
        let found = codes(&diagnostics);
        assert!(found.contains(&AssetDiagnosticCode::UnknownPreset));
        assert!(found.contains(&AssetDiagnosticCode::UnsupportedSlotRole));
        assert!(found.contains(&AssetDiagnosticCode::MissingSlot));
        assert!(found.contains(&AssetDiagnosticCode::InvalidConfig));
        fixture.cleanup();
    }

    #[test]
    fn detects_meta_sha_and_missing_meta() {
        let fixture = build_valid_fixture();
        // Corrupt SHA in manifest.
        let manifest = mutate_manifest(&fixture, |value| {
            let base = value["textures"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|entry| entry["id"] == "base_color")
                .unwrap();
            base["sha256"] = Value::String("0".repeat(64));
            let normal = value["textures"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|entry| entry["id"] == "normal")
                .unwrap();
            normal["path"] = Value::String("textures/normal.png".to_owned());
        });
        // Remove the normal .meta sidecar.
        let normal_meta = PathBuf::from(format!("{}.meta", fixture.files["normal"].display()));
        std::fs::remove_file(&normal_meta).unwrap();
        let diagnostics = check_texture_manifest(&manifest, None);
        let invalid = diagnostics
            .iter()
            .filter(|diag| diag.code == AssetDiagnosticCode::InvalidConfig)
            .count();
        assert!(
            invalid >= 2,
            "expected sha256 + missing meta InvalidConfig diagnostics: {diagnostics:#?}"
        );
        fixture.cleanup();
    }

    #[test]
    fn texture_check_asset_root_override_resolves_relative_paths() {
        let fixture = build_valid_fixture();
        let manifest_copy = temp_dir("root-override").join("manifest.json");
        let parent = manifest_copy.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::copy(&fixture.manifest_path, &manifest_copy).unwrap();
        // Without overridden root the textures are missing.
        let missing = check_texture_manifest(&manifest_copy, None);
        assert!(codes(&missing).contains(&AssetDiagnosticCode::MissingSlot));
        // With --asset-root pointing at the fixture directory, it validates.
        let valid = check_texture_manifest(&manifest_copy, Some(&fixture.root));
        assert!(valid.is_empty(), "unexpected diagnostics: {valid:#?}");
        fixture.cleanup();
        std::fs::remove_dir_all(parent).ok();
    }

    #[test]
    fn diagnostic_json_matches_frozen_shape_and_code_strings() {
        let diagnostic = AssetDiagnostic {
            code: AssetDiagnosticCode::ColorSpaceMismatch,
            asset: "textures/base_color.png".to_owned(),
            slot: Some(TextureSlot::BaseColor),
            material: Some("genshin_face".to_owned()),
            message: "base_color must be sRGB".to_owned(),
        };
        let json = serde_json::to_value(&diagnostic).unwrap();
        assert_eq!(json["code"], "ColorSpaceMismatch");
        assert_eq!(json["asset"], "textures/base_color.png");
        assert_eq!(json["slot"], "BaseColor");
        assert_eq!(json["material"], "genshin_face");
        assert_eq!(json["message"], "base_color must be sRGB");

        let expected_codes = [
            (
                AssetDiagnosticCode::ColorSpaceMismatch,
                "ColorSpaceMismatch",
            ),
            (AssetDiagnosticCode::MipmapForbidden, "MipmapForbidden"),
            (
                AssetDiagnosticCode::AddressModeNotClamp,
                "AddressModeNotClamp",
            ),
            (
                AssetDiagnosticCode::CompressionForbidden,
                "CompressionForbidden",
            ),
            (AssetDiagnosticCode::BitDepthMismatch, "BitDepthMismatch"),
            (
                AssetDiagnosticCode::ChannelCountMismatch,
                "ChannelCountMismatch",
            ),
            (AssetDiagnosticCode::DimensionMismatch, "DimensionMismatch"),
            (AssetDiagnosticCode::MissingSlot, "MissingSlot"),
            (
                AssetDiagnosticCode::UnsupportedSlotRole,
                "UnsupportedSlotRole",
            ),
            (AssetDiagnosticCode::UnknownPreset, "UnknownPreset"),
            (AssetDiagnosticCode::InvalidConfig, "InvalidConfig"),
        ];
        for (code, text) in expected_codes {
            assert_eq!(code.as_str(), text);
            assert_eq!(serde_json::to_value(code).unwrap(), text);
        }
        let null_slot = AssetDiagnostic {
            code: AssetDiagnosticCode::UnknownPreset,
            asset: "manifest.json".to_owned(),
            slot: None,
            material: None,
            message: "unknown preset".to_owned(),
        };
        let json = serde_json::to_value(&null_slot).unwrap();
        assert!(json["slot"].is_null());
        assert!(json["material"].is_null());
    }

    #[test]
    fn texture_pack_packs_sources_constants_and_swizzle() {
        let root = temp_dir("pack");
        let source_a = [10u8, 20, 30, 40, 50, 60, 70, 80];
        let source_b = [100u8, 110, 120, 130, 200, 210, 220, 230];
        write_rgba8_png(&root.join("a.png"), 2, 1, &source_a).unwrap();
        write_rgba8_png(&root.join("b.png"), 2, 1, &source_b).unwrap();

        let spec_path = root.join("pack.json");
        let spec = serde_json::json!({
            "inputs": [
                { "id": "a", "path": "a.png" },
                { "id": "b", "path": "b.png" }
            ],
            "channels": {
                "r": { "input": "a", "channel": "R" },
                "g": { "input": "b", "channel": "G" },
                "b": { "constant": 0.5 },
                "a": { "constant": 1 }
            }
        });
        std::fs::write(&spec_path, serde_json::to_string_pretty(&spec).unwrap()).unwrap();
        let out = root.join("packed.png");
        pack_texture(&spec_path.to_string_lossy(), &out).unwrap();
        let packed = read_png_rgba8(&out).unwrap();
        assert_eq!((packed.width, packed.height), (2, 1));
        assert_eq!(packed.pixels, vec![10, 110, 128, 255, 50, 210, 128, 255]);
        let first = std::fs::read(&out).unwrap();
        pack_texture(&spec_path.to_string_lossy(), &out).unwrap();
        assert_eq!(
            first,
            std::fs::read(&out).unwrap(),
            "pack must be deterministic"
        );

        // Swizzle remapping plus constants One/Zero.
        let swizzle_spec = serde_json::json!({
            "inputs": [
                { "id": "a", "path": "a.png" },
                { "id": "b", "path": "b.png" }
            ],
            "channels": {
                "r": { "input": "a", "channel": "A" },
                "g": { "input": "b", "channel": "G" },
                "b": { "constant": 0.25 },
                "a": { "input": "a", "channel": "R" }
            },
            "swizzle": { "r": "A", "g": "One", "b": "Zero", "a": "R" }
        });
        let swizzle_path = root.join("swizzle.json");
        std::fs::write(&swizzle_path, serde_json::to_string(&swizzle_spec).unwrap()).unwrap();
        let swizzle_out = root.join("swizzle.png");
        pack_texture(&swizzle_path.to_string_lossy(), &swizzle_out).unwrap();
        let packed = read_png_rgba8(&swizzle_out).unwrap();
        // raw0 = [a.A=40, b.G=110, 0.25, a.R=10]; swizzle r=A -> 10,
        // g=One -> 255, b=Zero -> 0, a=R -> raw R (= a.A) = 40.
        // raw1 = [a.A=80, b.G=210, 0.25, a.R=50] -> [50, 255, 0, 80].
        assert_eq!(packed.pixels, vec![10, 255, 0, 40, 50, 255, 0, 80]);

        // Constant-only inline spec with explicit dimensions.
        let inline = r#"{
            "width": 2, "height": 1,
            "channels": { "r": 0, "g": 1, "b": 0.25, "a": "One" }
        }"#;
        let inline_out = root.join("inline.png");
        pack_texture(inline, &inline_out).unwrap();
        let packed = read_png_rgba8(&inline_out).unwrap();
        assert_eq!(packed.pixels, vec![0, 255, 64, 255, 0, 255, 64, 255]);

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn texture_pack_rejects_bad_inputs() {
        let root = temp_dir("pack-errors");
        write_rgba8_png(&root.join("a.png"), 2, 1, &solid_rgba(2, 1, [1, 2, 3, 4])).unwrap();
        write_rgba8_png(&root.join("b.png"), 1, 1, &solid_rgba(1, 1, [5, 6, 7, 8])).unwrap();

        let size_mismatch = r#"{
            "inputs": [
                { "id": "a", "path": "a.png" },
                { "id": "b", "path": "b.png" }
            ],
            "channels": {
                "r": { "input": "a", "channel": "R" },
                "g": { "input": "a", "channel": "G" },
                "b": { "input": "a", "channel": "B" },
                "a": { "input": "a", "channel": "A" }
            }
        }"#;
        let size_spec_path = root.join("size-mismatch.json");
        std::fs::write(&size_spec_path, size_mismatch).unwrap();
        let err = pack_texture(&size_spec_path.to_string_lossy(), &root.join("out.png"))
            .expect_err("size mismatch must fail");
        assert!(err.to_string().contains("size mismatch"));

        let missing_input = r#"{
            "inputs": [ { "id": "a", "path": "does_not_exist.png" } ],
            "channels": { "r": "One", "g": "One", "b": "One", "a": "One" }
        }"#;
        let err =
            pack_texture(missing_input, &root.join("out.png")).expect_err("missing PNG must fail");
        assert!(err.to_string().contains("failed to read input"));

        let bad_channel = r#"{
            "width": 1, "height": 1,
            "channels": {
                "r": { "constant": 1 },
                "g": { "constant": 1 },
                "b": "Q",
                "a": { "constant": 1 }
            }
        }"#;
        let err =
            pack_texture(bad_channel, &root.join("out.png")).expect_err("bad channel must fail");
        assert!(err.to_string().contains("invalid channel name"));

        let bad_swizzle = r#"{
            "width": 1, "height": 1,
            "channels": { "r": 0, "g": 0, "b": 0, "a": 1 },
            "swizzle": { "r": "R", "g": "G", "b": "B", "a": "Wat" }
        }"#;
        let err =
            pack_texture(bad_swizzle, &root.join("out.png")).expect_err("bad swizzle must fail");
        assert!(err.to_string().contains("invalid swizzle channel"));

        let too_many_inputs = r#"{
            "width": 1, "height": 1,
            "inputs": [
                { "id": "a", "path": "x.png" },
                { "id": "b", "path": "x.png" },
                { "id": "c", "path": "x.png" },
                { "id": "d", "path": "x.png" },
                { "id": "e", "path": "x.png" }
            ],
            "channels": { "r": 0, "g": 0, "b": 0, "a": 1 }
        }"#;
        let err =
            pack_texture(too_many_inputs, &root.join("out.png")).expect_err("5 inputs must fail");
        assert!(err.to_string().contains("at most 4"));

        // Missing referenced input id in a channel expression.
        let missing_ref = r#"{
            "width": 1, "height": 1,
            "channels": {
                "r": { "input": "nope", "channel": "R" },
                "g": { "constant": 0 },
                "b": { "constant": 0 },
                "a": { "constant": 1 }
            }
        }"#;
        let err = pack_texture(missing_ref, &root.join("out.png"))
            .expect_err("unknown input id must fail");
        assert!(err.to_string().contains("missing input"));

        std::fs::remove_dir_all(&root).ok();
    }
}
