use bevy::prelude::*;

/// Marks a mesh that should be rendered with the custom outline pass.
#[derive(Component, Reflect, Default, Clone, Debug)]
#[reflect(Component)]
pub struct AnimeOutline;

/// Marks eye/brow meshes that are composited through hair via the overlay pass.
#[derive(Component, Reflect, Default, Clone, Debug)]
#[reflect(Component)]
pub struct AnimeEyebrowOverlay;

/// Marks hair meshes (such as bangs) used by hair-mask and shadow passes.
#[derive(Component, Reflect, Default, Clone, Debug)]
#[reflect(Component)]
pub struct AnimeHairPart;

/// Placeholder per-mesh outline configuration; fields are frozen in FND-02.
#[derive(Component, Reflect, Default, Clone, Debug, PartialEq)]
#[reflect(Component)]
pub struct AnimeOutlineSettings {
    pub enabled: bool,
    pub width: f32,
}
