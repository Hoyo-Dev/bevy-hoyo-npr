use crate::{AnimeMaterialConfig, AnimeMaterialKind, AnimePreset, AnimePresetKey, PackedMapBRole};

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

    /// Bits reserved for future integration issues.
    const RESERVED_MASK: u32 = !0xFF;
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

    /// Compose a key from a preset, bound slots, and configuration.
    pub(crate) fn from_parts(
        preset: AnimePreset,
        has_normal_map: bool,
        has_packed_map_b: bool,
        has_matcap_array: bool,
        config: &AnimeMaterialConfig,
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
        key
    }
}

impl Default for AnimeMaterialKey {
    fn default() -> Self {
        Self::GENSHIN_CLASSIC
    }
}

/// Same-name WESL shader-def mapping table (bit order matches ADR §3.2).
pub const SHADER_DEF_TABLE: [(&str, AnimeMaterialKey); 8] = [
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
        assert!(AnimeMaterialKey::from_bits(1 << 8).is_none());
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
        assert_eq!(bits, 0xFF);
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
}
