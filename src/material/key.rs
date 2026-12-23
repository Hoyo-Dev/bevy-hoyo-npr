use std::sync::atomic::{AtomicU32, Ordering};

use bevy::prelude::*;

use crate::{
    AnimeMaterialConfig, AnimeMaterialKind, AnimePreset, AnimePresetKey, AnimeQualityPreset,
    PackedMapBRole,
};

/// WESL shader-def injected by Bevy's material pipeline when bindless resources
/// are active on the current device.
pub const ANIME_BINDLESS_SHADER_DEF: &str = "BINDLESS";
/// Number of material texture slots that participate in bindless arrays.
pub const BINDLESS_TEXTURE_SLOTS: u32 = 6;
/// Number of sampler/binding-array elements Bevy's `AsBindGroup` derive counts:
/// one per texture binding (6) plus one per sampler binding (6).
pub const BINDLESS_SAMPLER_ELEMENT_FACTOR: u32 = 12;

/// Runtime capabilities relevant to Bevy 0.20 bindless material support.
///
/// The derived `AsBindGroup::bindless_supported` implementation requires both
/// `TEXTURE_BINDING_ARRAY` and `BUFFER_BINDING_ARRAY` for this material (the
/// two uniforms become buffer binding arrays), a nonzero storage-buffer limit
/// (bindless uniforms are promoted to read-only storage buffers), and enough
/// binding-array sampler elements for every texture/sampler binding multiplied
/// by the slab limit (`12 * limit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BindlessCapabilities {
    pub texture_binding_array: bool,
    pub buffer_binding_array: bool,
    pub max_storage_buffers_per_shader_stage: u32,
    pub max_binding_array_sampler_elements_per_shader_stage: u32,
}

impl BindlessCapabilities {
    /// Whether the plain non-bindless fallback is required.
    pub const fn fallback() -> Self {
        Self {
            texture_binding_array: false,
            buffer_binding_array: false,
            max_storage_buffers_per_shader_stage: 0,
            max_binding_array_sampler_elements_per_shader_stage: 0,
        }
    }

    /// Whether Bevy can use the bindless path for [`crate::AnimeCharacterMaterial`]
    /// with the given slab resource limit.
    pub const fn supports_anime_material(self, slab_resource_limit: u32) -> bool {
        slab_resource_limit > 1
            && self.texture_binding_array
            && self.buffer_binding_array
            && self.max_storage_buffers_per_shader_stage > 0
            && self.max_binding_array_sampler_elements_per_shader_stage
                >= BINDLESS_SAMPLER_ELEMENT_FACTOR.saturating_mul(slab_resource_limit)
    }
}

/// Selected material resource binding path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BindlessPath {
    Bindless,
    NonBindless,
}

impl BindlessPath {
    /// Whether the bindless (`BINDLESS` shader-def) path is selected.
    pub const fn is_bindless(self) -> bool {
        matches!(self, Self::Bindless)
    }
}

/// Quality-grade gate for the bindless path (`docs/architecture.md` §6.2).
///
/// `PcHigh` and `MobileMedium` allow bindless; `WebLow` always uses the
/// non-bindless fallback. Actual device capability checks are applied by
/// [`select_bindless_path`].
pub const fn quality_supports_bindless(quality: AnimeQualityPreset) -> bool {
    !matches!(quality, AnimeQualityPreset::WebLow)
}

/// Combine the quality-grade gate and device capabilities into the concrete
/// binding path. Any unsupported capability (including WebLow) yields the
/// non-bindless fallback.
pub const fn select_bindless_path(
    quality: AnimeQualityPreset,
    capabilities: BindlessCapabilities,
    slab_resource_limit: u32,
) -> BindlessPath {
    if quality_supports_bindless(quality)
        && capabilities.supports_anime_material(slab_resource_limit)
    {
        BindlessPath::Bindless
    } else {
        BindlessPath::NonBindless
    }
}

/// Process-global render feature switches that participate in material shader
/// specialization (`DEPTH_EDGE_LIGHT_ENABLED` / `HAIR_SHADOW_ENABLED`).
///
/// These flags are temporarily global placeholders until OUT-02 / FACE-02 /
/// PERF-02 wire camera preset and quality-grade switches into specialization.
/// Defaults match the default camera preset (`PcHigh`): both features enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect)]
pub struct AnimeRenderFeatures {
    pub depth_edge_light: bool,
    pub hair_shadow: bool,
}

impl AnimeRenderFeatures {
    const DEPTH_EDGE_LIGHT_BIT: u32 = 1 << 0;
    const HAIR_SHADOW_BIT: u32 = 1 << 1;

    /// Pack the two flags into a stable bitmask.
    pub const fn bits(self) -> u32 {
        let mut bits = 0;
        if self.depth_edge_light {
            bits |= Self::DEPTH_EDGE_LIGHT_BIT;
        }
        if self.hair_shadow {
            bits |= Self::HAIR_SHADOW_BIT;
        }
        bits
    }

    /// Decode flags from [`Self::bits`]; unknown bits are ignored.
    pub const fn from_bits(bits: u32) -> Self {
        Self {
            depth_edge_light: bits & Self::DEPTH_EDGE_LIGHT_BIT != 0,
            hair_shadow: bits & Self::HAIR_SHADOW_BIT != 0,
        }
    }
}

impl Default for AnimeRenderFeatures {
    fn default() -> Self {
        Self {
            depth_edge_light: true,
            hair_shadow: true,
        }
    }
}

static GLOBAL_RENDER_FEATURES: AtomicU32 = AtomicU32::new(
    AnimeRenderFeatures::DEPTH_EDGE_LIGHT_BIT | AnimeRenderFeatures::HAIR_SHADOW_BIT,
);

/// Return the current process-global render feature switches.
pub fn global_render_features() -> AnimeRenderFeatures {
    AnimeRenderFeatures::from_bits(GLOBAL_RENDER_FEATURES.load(Ordering::Relaxed))
}

/// Update the process-global render feature switches.
///
/// Existing material assets keep their previously built specialization key
/// until their material asset is re-extracted; this mirrors the frozen
/// per-material key design.
pub fn set_global_render_features(features: AnimeRenderFeatures) {
    GLOBAL_RENDER_FEATURES.store(features.bits(), Ordering::Relaxed);
}

/// Bitflags identifying the active preset and material features in pipeline
/// specialization.
///
/// Bits 0..=7 mirror the WESL shader-def names listed in [`SHADER_DEF_TABLE`].
/// Bits 8..=31 are reserved for future ADR-approved features.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnimeMaterialKey(u32);

impl AnimeMaterialKey {
    /// Selects `GenshinClassic` (`PRESET_GENSHIN`).
    pub const GENSHIN_CLASSIC: Self = Self(1 << 0);
    /// Selects `ZzzHybridPbr` (`PRESET_ZZZ`).
    pub const ZZZ_HYBRID_PBR: Self = Self(1 << 1);
    /// `normal` texture slot is bound.
    pub const HAS_NORMAL_MAP: Self = Self(1 << 2);
    /// `matcap_array` texture slot is bound (ZZZ only).
    pub const HAS_MATCAP_ARRAY: Self = Self(1 << 3);
    /// Prepass pipeline specialization.
    pub const PREPASS_PIPELINE: Self = Self(1 << 4);
    /// Face SDF branch is active.
    pub const FACE_SDF_ENABLED: Self = Self(1 << 5);
    /// Screen-space depth edge light is enabled.
    pub const DEPTH_EDGE_LIGHT_ENABLED: Self = Self(1 << 6);
    /// Screen-space hair shadow is enabled.
    pub const HAIR_SHADOW_ENABLED: Self = Self(1 << 7);
    /// Material renders both faces (`cull_mode = None`). This bit only
    /// participates in pipeline specialization and is intentionally not part
    /// of the WESL shader-def table.
    pub const DOUBLE_SIDED: Self = Self(1 << 8);
    /// Alpha-mask discard branch is active (`AlphaMode::Mask`). Enables the
    /// `MAY_DISCARD` shader-def in both prepass and main pass.
    pub const MAY_DISCARD: Self = Self(1 << 9);

    /// Bits reserved for future integration issues.
    const RESERVED_MASK: u32 = !0x3FF;
    /// Preset bits (0 and 1).
    const PRESET_MASK: u32 = Self::GENSHIN_CLASSIC.0 | Self::ZZZ_HYBRID_PBR.0;

    /// Build a key that selects only the given preset bit.
    pub const fn from_preset(preset: AnimePreset) -> Self {
        match preset {
            AnimePreset::GenshinClassic => Self(Self::GENSHIN_CLASSIC.0),
            AnimePreset::ZzzHybridPbr => Self(Self::ZZZ_HYBRID_PBR.0),
        }
    }

    /// Validate raw bits and reject empty or mutually-exclusive preset bits
    /// (and any reserved bits).
    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & Self::RESERVED_MASK != 0 {
            return None;
        }
        let preset = bits & Self::PRESET_MASK;
        if preset != Self::GENSHIN_CLASSIC.0 && preset != Self::ZZZ_HYBRID_PBR.0 {
            return None;
        }
        Some(Self(bits))
    }

    /// Raw key bits.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Set the prepass specialization bit without altering the preset bits.
    pub const fn with_prepass(self) -> Self {
        Self(self.0 | Self::PREPASS_PIPELINE.0)
    }

    /// Set the depth edge light specialization bit.
    pub const fn with_depth_edge_light(self) -> Self {
        Self(self.0 | Self::DEPTH_EDGE_LIGHT_ENABLED.0)
    }

    /// Set the hair shadow specialization bit.
    pub const fn with_hair_shadow(self) -> Self {
        Self(self.0 | Self::HAIR_SHADOW_ENABLED.0)
    }

    /// Set or clear the double-sided specialization bit.
    pub const fn with_double_sided(self, double_sided: bool) -> Self {
        if double_sided {
            Self(self.0 | Self::DOUBLE_SIDED.0)
        } else {
            Self(self.0 & !Self::DOUBLE_SIDED.0)
        }
    }

    /// Whether `self` has the given flag bit(s).
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Iterate over the shader-def names corresponding to set bits.
    pub fn shader_def_names(self) -> impl Iterator<Item = &'static str> {
        SHADER_DEF_TABLE
            .iter()
            .filter(move |(_, key)| self.contains(*key))
            .map(|(name, _)| *name)
    }

    /// Compose a key from a preset, bound slots, configuration and render
    /// feature switches.
    pub(crate) fn from_parts(
        preset: AnimePreset,
        has_normal_map: bool,
        has_packed_map_b: bool,
        has_matcap_array: bool,
        config: &AnimeMaterialConfig,
        render_features: AnimeRenderFeatures,
        double_sided: bool,
    ) -> Self {
        let mut key = Self::from_preset(preset);
        if has_normal_map {
            key = Self(key.0 | Self::HAS_NORMAL_MAP.0);
        }
        if preset == AnimePreset::ZzzHybridPbr && has_matcap_array {
            key = Self(key.0 | Self::HAS_MATCAP_ARRAY.0);
        }
        let effective_role = config
            .packed_map_b_role
            .resolve(preset, config.material_kind);
        if has_packed_map_b
            && config.material_kind == AnimeMaterialKind::Face
            && effective_role == PackedMapBRole::FaceSdf
        {
            key = Self(key.0 | Self::FACE_SDF_ENABLED.0);
        }
        if render_features.depth_edge_light {
            key = Self(key.0 | Self::DEPTH_EDGE_LIGHT_ENABLED.0);
        }
        if render_features.hair_shadow {
            key = Self(key.0 | Self::HAIR_SHADOW_ENABLED.0);
        }
        if double_sided {
            key = Self(key.0 | Self::DOUBLE_SIDED.0);
        }
        if config.alpha_mode.uses_mask_discard() {
            key = Self(key.0 | Self::MAY_DISCARD.0);
        }
        key
    }
}

impl Default for AnimeMaterialKey {
    fn default() -> Self {
        Self::GENSHIN_CLASSIC
    }
}

/// Same-name WESL shader-def mapping table (bit order matches ADR §3.2, with
/// `MAY_DISCARD` appended at bit 9 after the pipeline-only `DOUBLE_SIDED` bit).
pub const SHADER_DEF_TABLE: [(&str, AnimeMaterialKey); 9] = [
    ("PRESET_GENSHIN", AnimeMaterialKey::GENSHIN_CLASSIC),
    ("PRESET_ZZZ", AnimeMaterialKey::ZZZ_HYBRID_PBR),
    ("HAS_NORMAL_MAP", AnimeMaterialKey::HAS_NORMAL_MAP),
    ("HAS_MATCAP_ARRAY", AnimeMaterialKey::HAS_MATCAP_ARRAY),
    ("PREPASS_PIPELINE", AnimeMaterialKey::PREPASS_PIPELINE),
    ("FACE_SDF_ENABLED", AnimeMaterialKey::FACE_SDF_ENABLED),
    (
        "DEPTH_EDGE_LIGHT_ENABLED",
        AnimeMaterialKey::DEPTH_EDGE_LIGHT_ENABLED,
    ),
    ("HAIR_SHADOW_ENABLED", AnimeMaterialKey::HAIR_SHADOW_ENABLED),
    ("MAY_DISCARD", AnimeMaterialKey::MAY_DISCARD),
];

impl AnimeMaterialKey {
    /// Shader-def names with bits 0..=1 aligned to [`AnimePresetKey`].
    pub const PRESET_KEY_MASK: u32 =
        AnimePresetKey::GENSHIN_CLASSIC.bits() | AnimePresetKey::ZZZ_HYBRID_PBR.bits();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_bits_align_with_preset_key() {
        assert_eq!(
            AnimeMaterialKey::GENSHIN_CLASSIC.bits(),
            AnimePresetKey::GENSHIN_CLASSIC.bits()
        );
        assert_eq!(
            AnimeMaterialKey::ZZZ_HYBRID_PBR.bits(),
            AnimePresetKey::ZZZ_HYBRID_PBR.bits()
        );
        assert_eq!(
            AnimeMaterialKey::from_preset(AnimePreset::GenshinClassic).bits(),
            0b0001
        );
        assert_eq!(
            AnimeMaterialKey::from_preset(AnimePreset::ZzzHybridPbr).bits(),
            0b0010
        );
    }

    #[test]
    fn invalid_preset_combinations_are_rejected() {
        assert!(AnimeMaterialKey::from_bits(0).is_none());
        assert!(AnimeMaterialKey::from_bits(0b11).is_none());
        assert!(AnimeMaterialKey::from_bits(0b11 | 0b100).is_none());
        assert!(
            AnimeMaterialKey::from_bits(AnimeMaterialKey::GENSHIN_CLASSIC.bits() | (1 << 8))
                .is_some()
        );
        assert!(
            AnimeMaterialKey::from_bits(AnimeMaterialKey::GENSHIN_CLASSIC.bits() | (1 << 9))
                .is_some()
        );
        assert!(
            AnimeMaterialKey::from_bits(AnimeMaterialKey::GENSHIN_CLASSIC.bits() | (1 << 10))
                .is_none()
        );
        assert_eq!(
            AnimeMaterialKey::from_bits(0b0001),
            Some(AnimeMaterialKey::GENSHIN_CLASSIC)
        );
    }

    #[test]
    fn with_prepass_preserves_preset() {
        let key = AnimeMaterialKey::GENSHIN_CLASSIC.with_prepass();
        assert!(key.contains(AnimeMaterialKey::PREPASS_PIPELINE));
        assert!(key.contains(AnimeMaterialKey::GENSHIN_CLASSIC));
        assert!(!key.contains(AnimeMaterialKey::ZZZ_HYBRID_PBR));

        let key = AnimeMaterialKey::ZZZ_HYBRID_PBR.with_prepass();
        assert!(key.contains(AnimeMaterialKey::PREPASS_PIPELINE));
        assert!(key.contains(AnimeMaterialKey::ZZZ_HYBRID_PBR));
        assert!(!key.contains(AnimeMaterialKey::GENSHIN_CLASSIC));
    }

    #[test]
    fn shader_def_table_names_and_bits_are_unique() {
        let mut bits = 0u32;
        for (name, key) in SHADER_DEF_TABLE {
            assert!(!name.is_empty());
            assert_eq!(bits & key.bits(), 0, "bit collision for {name}");
            bits |= key.bits();
        }
        assert_eq!(bits, 0x2FF);
        let names: Vec<&str> = AnimeMaterialKey::ZZZ_HYBRID_PBR
            .with_prepass()
            .shader_def_names()
            .collect();
        assert_eq!(names, vec!["PRESET_ZZZ", "PREPASS_PIPELINE"]);
    }

    #[test]
    fn default_key_selects_genshin_preset() {
        assert_eq!(
            AnimeMaterialKey::default(),
            AnimeMaterialKey::GENSHIN_CLASSIC
        );
    }

    #[test]
    fn keys_are_equal_hashable_and_carry_unique_identity() {
        let a = AnimeMaterialKey::from_parts(
            AnimePreset::GenshinClassic,
            true,
            true,
            false,
            &AnimeMaterialConfig {
                material_kind: AnimeMaterialKind::Face,
                ..Default::default()
            },
            AnimeRenderFeatures::default(),
            false,
        );
        let b = AnimeMaterialKey::from_parts(
            AnimePreset::GenshinClassic,
            true,
            true,
            false,
            &AnimeMaterialConfig {
                material_kind: AnimeMaterialKind::Face,
                ..Default::default()
            },
            AnimeRenderFeatures::default(),
            false,
        );
        assert_eq!(a, b);
        let mut keys = std::collections::HashSet::new();
        keys.insert(a);
        assert!(keys.contains(&b));

        let with_prepass = a.with_prepass();
        assert_ne!(with_prepass, a);
        keys.insert(with_prepass);
        assert_eq!(keys.len(), 2);
        assert!(with_prepass.contains(AnimeMaterialKey::PREPASS_PIPELINE));
        assert_eq!(
            with_prepass.bits() & AnimeMaterialKey::PRESET_MASK,
            a.bits() & AnimeMaterialKey::PRESET_MASK
        );
    }

    #[test]
    fn render_feature_bits_round_trip() {
        let none = AnimeRenderFeatures {
            depth_edge_light: false,
            hair_shadow: false,
        };
        assert_eq!(none.bits(), 0);
        assert_eq!(AnimeRenderFeatures::from_bits(0), none);
        assert_eq!(
            AnimeRenderFeatures::from_bits(0b11),
            AnimeRenderFeatures::default()
        );
        assert_eq!(
            AnimeRenderFeatures {
                depth_edge_light: true,
                hair_shadow: false,
            }
            .bits(),
            1
        );
        assert_eq!(
            AnimeRenderFeatures {
                depth_edge_light: false,
                hair_shadow: true,
            }
            .bits(),
            2
        );
        assert_eq!(global_render_features(), AnimeRenderFeatures::default());
    }

    #[test]
    fn key_derivation_covers_all_shader_def_bits() {
        use AnimePreset::{GenshinClassic, ZzzHybridPbr};
        use AnimeRenderFeatures as Features;

        let face_config = AnimeMaterialConfig {
            material_kind: AnimeMaterialKind::Face,
            packed_map_b_role: PackedMapBRole::Auto,
            ..Default::default()
        };
        let genshin_face = AnimeMaterialKey::from_parts(
            GenshinClassic,
            true,
            true,
            true,
            &face_config,
            Features {
                depth_edge_light: true,
                hair_shadow: true,
            },
            false,
        );
        assert!(genshin_face.contains(AnimeMaterialKey::GENSHIN_CLASSIC));
        assert!(!genshin_face.contains(AnimeMaterialKey::ZZZ_HYBRID_PBR));
        assert!(genshin_face.contains(AnimeMaterialKey::HAS_NORMAL_MAP));
        assert!(
            !genshin_face.contains(AnimeMaterialKey::HAS_MATCAP_ARRAY),
            "GenshinClassic never sets HAS_MATCAP_ARRAY"
        );
        assert!(genshin_face.contains(AnimeMaterialKey::FACE_SDF_ENABLED));
        assert!(genshin_face.contains(AnimeMaterialKey::DEPTH_EDGE_LIGHT_ENABLED));
        assert!(genshin_face.contains(AnimeMaterialKey::HAIR_SHADOW_ENABLED));
        assert!(!genshin_face.contains(AnimeMaterialKey::PREPASS_PIPELINE));

        let zzz_body = AnimeMaterialKey::from_parts(
            ZzzHybridPbr,
            false,
            true,
            true,
            &AnimeMaterialConfig::default(),
            Features {
                depth_edge_light: false,
                hair_shadow: false,
            },
            false,
        );
        assert!(zzz_body.contains(AnimeMaterialKey::ZZZ_HYBRID_PBR));
        assert!(!zzz_body.contains(AnimeMaterialKey::HAS_NORMAL_MAP));
        assert!(zzz_body.contains(AnimeMaterialKey::HAS_MATCAP_ARRAY));
        assert!(
            !zzz_body.contains(AnimeMaterialKey::FACE_SDF_ENABLED),
            "Body/Mix0 packed_map_b does not enable FaceSDF"
        );
        assert!(!zzz_body.contains(AnimeMaterialKey::DEPTH_EDGE_LIGHT_ENABLED));
        assert!(!zzz_body.contains(AnimeMaterialKey::HAIR_SHADOW_ENABLED));

        let zzz_face = AnimeMaterialKey::from_parts(
            ZzzHybridPbr,
            true,
            true,
            false,
            &face_config,
            Features {
                depth_edge_light: true,
                hair_shadow: true,
            },
            false,
        );
        assert!(zzz_face.contains(AnimeMaterialKey::FACE_SDF_ENABLED));

        // Explicit incompatible role must not accidentally enable FaceSDF.
        let incompat_face = AnimeMaterialConfig {
            material_kind: AnimeMaterialKind::Face,
            packed_map_b_role: PackedMapBRole::Mix0,
            ..Default::default()
        };
        let incompat_key = AnimeMaterialKey::from_parts(
            GenshinClassic,
            false,
            true,
            false,
            &incompat_face,
            Features::default(),
            false,
        );
        assert!(!incompat_key.contains(AnimeMaterialKey::FACE_SDF_ENABLED));
    }

    #[test]
    fn double_sided_bit_is_independent_of_shader_def_bits_and_presets() {
        let key = AnimeMaterialKey::GENSHIN_CLASSIC.with_double_sided(true);
        assert!(key.contains(AnimeMaterialKey::DOUBLE_SIDED));
        assert_eq!(
            key.bits(),
            AnimeMaterialKey::GENSHIN_CLASSIC.bits() | (1 << 8)
        );
        assert_eq!(
            key.shader_def_names().collect::<Vec<_>>(),
            vec!["PRESET_GENSHIN"],
            "DOUBLE_SIDED is pipeline-only and must not emit a shader-def"
        );
        assert_eq!(AnimeMaterialKey::from_bits(key.bits()), Some(key));
        assert!(
            !key.with_double_sided(false)
                .contains(AnimeMaterialKey::DOUBLE_SIDED)
        );
        assert_eq!(
            key.with_double_sided(false),
            AnimeMaterialKey::GENSHIN_CLASSIC
        );
        let derived = AnimeMaterialKey::from_parts(
            AnimePreset::GenshinClassic,
            false,
            false,
            false,
            &AnimeMaterialConfig::default(),
            AnimeRenderFeatures::default(),
            true,
        );
        assert!(derived.contains(AnimeMaterialKey::DOUBLE_SIDED));
        assert!(derived.contains(AnimeMaterialKey::DEPTH_EDGE_LIGHT_ENABLED));
        assert!(derived.contains(AnimeMaterialKey::HAIR_SHADOW_ENABLED));
    }
}
