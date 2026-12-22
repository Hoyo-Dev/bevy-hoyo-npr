use bevy::prelude::*;

use crate::preset::AnimePreset;

/// A single channel source used by [`ChannelSwizzle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect)]
pub enum SwizzleChannel {
    R,
    G,
    B,
    A,
    One,
    Zero,
}

/// Channel remapping applied to `packed_map_a` / `packed_map_b` after sampling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect)]
pub struct ChannelSwizzle {
    pub r: SwizzleChannel,
    pub g: SwizzleChannel,
    pub b: SwizzleChannel,
    pub a: SwizzleChannel,
}

impl ChannelSwizzle {
    /// Identity channel mapping (`R, G, B, A`).
    pub const IDENTITY: Self = Self::new(
        SwizzleChannel::R,
        SwizzleChannel::G,
        SwizzleChannel::B,
        SwizzleChannel::A,
    );

    /// Construct a channel swizzle from its four channel selectors.
    pub const fn new(
        r: SwizzleChannel,
        g: SwizzleChannel,
        b: SwizzleChannel,
        a: SwizzleChannel,
    ) -> Self {
        Self { r, g, b, a }
    }

    /// CPU reference implementation of the channel remapping.
    pub fn apply(&self, texel: [f32; 4]) -> [f32; 4] {
        fn pick(channel: SwizzleChannel, texel: [f32; 4]) -> f32 {
            match channel {
                SwizzleChannel::R => texel[0],
                SwizzleChannel::G => texel[1],
                SwizzleChannel::B => texel[2],
                SwizzleChannel::A => texel[3],
                SwizzleChannel::One => 1.0,
                SwizzleChannel::Zero => 0.0,
            }
        }

        [
            pick(self.r, texel),
            pick(self.g, texel),
            pick(self.b, texel),
            pick(self.a, texel),
        ]
    }

    /// Encode the swizzle as four `u32` values for [`crate::AnimeMaterialUniform`].
    pub const fn to_uniform(self) -> [u32; 4] {
        [
            encode_swizzle_channel(self.r),
            encode_swizzle_channel(self.g),
            encode_swizzle_channel(self.b),
            encode_swizzle_channel(self.a),
        ]
    }
}

impl Default for ChannelSwizzle {
    fn default() -> Self {
        Self::IDENTITY
    }
}

const fn encode_swizzle_channel(channel: SwizzleChannel) -> u32 {
    match channel {
        SwizzleChannel::R => 0,
        SwizzleChannel::G => 1,
        SwizzleChannel::B => 2,
        SwizzleChannel::A => 3,
        SwizzleChannel::One => 4,
        SwizzleChannel::Zero => 5,
    }
}

/// Semantic role of the `packed_map_b` slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
pub enum PackedMapBRole {
    #[default]
    Auto,
    FaceSdf,
    MetalMap,
    HairSpec,
    Mix0,
    Unused,
}

impl PackedMapBRole {
    /// Resolve `Auto` according to the preset and material kind matrix.
    pub const fn resolve(self, preset: AnimePreset, kind: AnimeMaterialKind) -> Self {
        match self {
            Self::Auto => match (preset, kind) {
                (AnimePreset::GenshinClassic, AnimeMaterialKind::Face) => Self::FaceSdf,
                (AnimePreset::GenshinClassic, AnimeMaterialKind::Hair) => Self::HairSpec,
                (AnimePreset::GenshinClassic, AnimeMaterialKind::Metal) => Self::MetalMap,
                (AnimePreset::GenshinClassic, AnimeMaterialKind::Body) => Self::Unused,
                (AnimePreset::ZzzHybridPbr, AnimeMaterialKind::Face) => Self::FaceSdf,
                (
                    AnimePreset::ZzzHybridPbr,
                    AnimeMaterialKind::Body | AnimeMaterialKind::Hair | AnimeMaterialKind::Metal,
                ) => Self::Mix0,
            },
            explicit => explicit,
        }
    }

    /// Stable numeric encoding stored in [`crate::AnimeMaterialUniform`].
    pub const fn code(self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::FaceSdf => 1,
            Self::MetalMap => 2,
            Self::HairSpec => 3,
            Self::Mix0 => 4,
            Self::Unused => 5,
        }
    }
}

/// Body part / material category used by shading and slot resolution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
pub enum AnimeMaterialKind {
    #[default]
    Body,
    Face,
    Hair,
    Metal,
}

impl AnimeMaterialKind {
    /// Stable numeric encoding stored in [`crate::AnimeMaterialUniform`].
    pub const fn code(self) -> u32 {
        match self {
            Self::Body => 0,
            Self::Face => 1,
            Self::Hair => 2,
            Self::Metal => 3,
        }
    }
}

/// Texture slot identifier matching the six-slot material layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Reflect)]
pub enum AnimeTextureSlot {
    BaseColor,
    Normal,
    PackedMapA,
    PackedMapB,
    RampLut,
    MatcapArray,
}

/// Outline vertex-color weight channel selector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
pub enum AnimeOutlineWeightChannel {
    #[default]
    Auto,
    VertexColorAlpha,
    VertexColorRed,
}

/// Material configuration shared by both presets.
#[derive(Clone, Debug, PartialEq, Reflect)]
pub struct AnimeMaterialConfig {
    pub swizzle_packed_map_a: ChannelSwizzle,
    pub swizzle_packed_map_b: ChannelSwizzle,
    pub packed_map_b_role: PackedMapBRole,
    pub material_kind: AnimeMaterialKind,
    pub specular_color: [f32; 3],
    pub specular_intensity: f32,
    pub matcap_tint: [f32; 3],
    pub matcap_layers: u32,
    pub ramp_shadow_range: f32,
}

impl Default for AnimeMaterialConfig {
    fn default() -> Self {
        Self {
            swizzle_packed_map_a: ChannelSwizzle::IDENTITY,
            swizzle_packed_map_b: ChannelSwizzle::IDENTITY,
            packed_map_b_role: PackedMapBRole::Auto,
            material_kind: AnimeMaterialKind::Body,
            specular_color: [1.0, 1.0, 1.0],
            specular_intensity: 1.0,
            matcap_tint: [1.0, 1.0, 1.0],
            matcap_layers: 4,
            ramp_shadow_range: 0.5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swizzle_apply_supports_constants() {
        let swizzle = ChannelSwizzle::new(
            SwizzleChannel::B,
            SwizzleChannel::One,
            SwizzleChannel::Zero,
            SwizzleChannel::A,
        );
        assert_eq!(swizzle.apply([0.1, 0.2, 0.3, 0.4]), [0.3, 1.0, 0.0, 0.4]);
        assert_eq!(
            ChannelSwizzle::IDENTITY.apply([1.0, 2.0, 3.0, 4.0]),
            [1.0, 2.0, 3.0, 4.0]
        );
    }

    #[test]
    fn auto_packed_map_b_role_resolution() {
        assert_eq!(
            PackedMapBRole::Auto.resolve(AnimePreset::GenshinClassic, AnimeMaterialKind::Body),
            PackedMapBRole::Unused
        );
        assert_eq!(
            PackedMapBRole::Auto.resolve(AnimePreset::ZzzHybridPbr, AnimeMaterialKind::Metal),
            PackedMapBRole::Mix0
        );
        assert_eq!(
            PackedMapBRole::FaceSdf.resolve(AnimePreset::GenshinClassic, AnimeMaterialKind::Body),
            PackedMapBRole::FaceSdf
        );
    }
}
