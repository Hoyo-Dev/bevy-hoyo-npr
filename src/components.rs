use bevy::prelude::*;

use crate::{AnimeMaterialConfig, AnimeOutlineWeightChannel, AnimePreset};

/// Marks a mesh that should be rendered with the custom outline pass.
#[derive(Component, Reflect, Default, Clone, Debug)]
#[reflect(Component)]
pub struct AnimeOutline;

/// Marks eye/brow meshes that are composited through hair via the overlay pass.
#[derive(Component, Reflect, Default, Clone, Debug)]
#[reflect(Component)]
pub struct AnimeEyebrowOverlay;

/// Optional per-entity rendering settings for [`AnimeEyebrowOverlay`].
///
/// Defaults keep the historical debug-overlay behavior (opacity `0.85`,
/// single-sided/back-face culled). When the entity also carries an
/// [`AnimeCharacterMaterial`](crate::AnimeCharacterMaterial), its `base_color`
/// texture is sampled instead of the debug color and its `double_sided` flag
/// is inherited (`settings.double_sided || material.double_sided`).
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component)]
pub struct AnimeEyebrowOverlaySettings {
    /// Overlay opacity multiplied into the sampled texture alpha.
    pub opacity: f32,
    /// Render both triangle faces (`cull_mode = None`) when true.
    pub double_sided: bool,
}

impl Default for AnimeEyebrowOverlaySettings {
    fn default() -> Self {
        Self {
            opacity: 0.85,
            double_sided: false,
        }
    }
}

/// Marks hair meshes (such as bangs) used by hair-mask and shadow passes.
#[derive(Component, Reflect, Default, Clone, Debug)]
#[reflect(Component)]
pub struct AnimeHairPart;

/// Marks an optional hair-shadow proxy mesh.
#[derive(Component, Reflect, Default, Clone, Debug)]
#[reflect(Component)]
pub struct AnimeHairShadowProxy;

/// Marks the head bone entity so rig sync can resolve `HeadDirectionTracker`.
#[derive(Component, Reflect, Default, Clone, Debug)]
#[reflect(Component)]
pub struct AnimeHeadBoneTag;

/// Points the rig-sync system at the character's head bone entity.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component)]
pub struct HeadDirectionTracker {
    pub head_bone: Entity,
}

impl Default for HeadDirectionTracker {
    fn default() -> Self {
        Self {
            head_bone: Entity::PLACEHOLDER,
        }
    }
}

/// Per-mesh outline configuration (`docs/architecture.md` §4).
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component)]
pub struct AnimeOutlineSettings {
    pub enabled: bool,
    pub width: f32,
    pub depth_min: f32,
    pub depth_max: f32,
    pub vertex_color_weight: AnimeOutlineWeightChannel,
    pub z_bias: f32,
}

impl Default for AnimeOutlineSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            width: 1.0,
            depth_min: 0.25,
            depth_max: 40.0,
            vertex_color_weight: AnimeOutlineWeightChannel::Auto,
            z_bias: 0.0005,
        }
    }
}

/// Explicit material preset/config override for glTF/manifest conversion and
/// `bevy_skein` extras (`docs/architecture.md` §4).
#[derive(Component, Reflect, Default, Clone, Debug, PartialEq)]
#[reflect(Component)]
pub struct AnimeMaterialPreset {
    pub preset: AnimePreset,
    pub config: AnimeMaterialConfig,
}
