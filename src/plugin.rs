use bevy::prelude::*;

use crate::components::{AnimeEyebrowOverlay, AnimeHairPart, AnimeOutline, AnimeOutlineSettings};
use crate::material::AnimeMaterialPlugin;
use crate::preset::{AnimePreset, AnimePresetKey};

// Mark optional dependencies as used until their integrations land in MAT-02/TOOL-03.
#[cfg(feature = "dev")]
use bevy_inspector_egui as _;
#[cfg(feature = "skein")]
use bevy_skein as _;

/// Main plugin for the unified Genshin Classic / ZZZ Hybrid PBR NPR character renderer.
#[derive(Default)]
pub struct AnimeCharacterPlugin;

impl Plugin for AnimeCharacterPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<AnimePreset>()
            .register_type::<AnimePresetKey>()
            .register_type::<AnimeOutline>()
            .register_type::<AnimeEyebrowOverlay>()
            .register_type::<AnimeHairPart>()
            .register_type::<AnimeOutlineSettings>();

        if app.world().contains_resource::<AssetServer>() {
            app.add_plugins(AnimeMaterialPlugin);
        }
    }
}
