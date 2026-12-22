use bevy::prelude::*;

/// The two shading presets supported by the unified NPR plugin.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Reflect)]
pub enum AnimePreset {
    /// Stylized ILM/Ramp look inspired by Genshin Impact.
    #[default]
    GenshinClassic,
    /// Hybrid stylized PBR look (GGX/MatCap) inspired by Zenless Zone Zero.
    ZzzHybridPbr,
}

impl AnimePreset {
    /// Stable shader-def flag bit for this preset.
    pub const fn flag(self) -> u32 {
        match self {
            Self::GenshinClassic => AnimePresetKey::GENSHIN_CLASSIC.bits(),
            Self::ZzzHybridPbr => AnimePresetKey::ZZZ_HYBRID_PBR.bits(),
        }
    }

    /// Build a material pipeline key for this preset.
    pub const fn key(self) -> AnimePresetKey {
        AnimePresetKey::from_preset(self)
    }

    /// Canonical string name used by manifests, extras and log output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GenshinClassic => "GenshinClassic",
            Self::ZzzHybridPbr => "ZzzHybridPbr",
        }
    }

    /// Parse the canonical preset name (case-sensitive).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "GenshinClassic" => Some(Self::GenshinClassic),
            "ZzzHybridPbr" => Some(Self::ZzzHybridPbr),
            _ => None,
        }
    }
}

/// Bitflags identifying the active preset in material pipeline specialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Reflect)]
pub struct AnimePresetKey(u32);

impl AnimePresetKey {
    pub const GENSHIN_CLASSIC: Self = Self(1 << 0);
    pub const ZZZ_HYBRID_PBR: Self = Self(1 << 1);

    /// Convert a preset into its pipeline key.
    pub const fn from_preset(preset: AnimePreset) -> Self {
        match preset {
            AnimePreset::GenshinClassic => Self::GENSHIN_CLASSIC,
            AnimePreset::ZzzHybridPbr => Self::ZZZ_HYBRID_PBR,
        }
    }

    /// Raw bits passed to `#[bind_group_data]` / shader specialization.
    pub const fn bits(self) -> u32 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_preset_is_genshin_classic() {
        assert_eq!(AnimePreset::default(), AnimePreset::GenshinClassic);
    }

    #[test]
    fn preset_keys_are_distinct_single_bits() {
        let genshin = AnimePresetKey::from_preset(AnimePreset::GenshinClassic);
        let zzz = AnimePresetKey::from_preset(AnimePreset::ZzzHybridPbr);

        assert_eq!(genshin.bits(), 0b0001);
        assert_eq!(zzz.bits(), 0b0010);
        assert_eq!(genshin.bits() & zzz.bits(), 0);
        assert_eq!(AnimePreset::GenshinClassic.flag(), genshin.bits());
        assert_eq!(AnimePreset::ZzzHybridPbr.key(), zzz);
    }

    #[test]
    fn preset_canonical_strings_round_trip() {
        assert_eq!(AnimePreset::GenshinClassic.as_str(), "GenshinClassic");
        assert_eq!(AnimePreset::ZzzHybridPbr.as_str(), "ZzzHybridPbr");
        assert_eq!(
            AnimePreset::parse("GenshinClassic"),
            Some(AnimePreset::GenshinClassic)
        );
        assert_eq!(
            AnimePreset::parse("ZzzHybridPbr"),
            Some(AnimePreset::ZzzHybridPbr)
        );
        for invalid in ["", "genshinclassic", "ZZZ", "Genshin", "ZzzHybridPBR"] {
            assert_eq!(AnimePreset::parse(invalid), None);
        }
    }
}
