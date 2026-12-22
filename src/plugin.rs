use bevy::prelude::*;

use crate::assets::AnimeAssetPlugin;
use crate::components::{
    AnimeEyebrowOverlay, AnimeHairPart, AnimeHairShadowProxy, AnimeHeadBoneTag,
    AnimeMaterialPreset, AnimeOutline, AnimeOutlineSettings, HeadDirectionTracker,
};
use crate::config::{
    AnimeMaterialConfig, AnimeMaterialKind, AnimeOutlineWeightChannel, ChannelSwizzle,
    PackedMapBRole, SwizzleChannel,
};
use crate::face::AnimeRigSyncPlugin;
use crate::material::AnimeMaterialPlugin;
use crate::preset::{AnimePreset, AnimePresetKey};

// Mark optional dependencies as used until their integrations land in TOOL-03.
#[cfg(feature = "dev")]
use bevy_inspector_egui as _;

/// Registers the Reflect surface required by manifest/extras conversion and
/// `bevy_skein` component instantiation.
pub(crate) fn register_anime_types(app: &mut App) {
    app.register_type::<AnimePreset>()
        .register_type::<AnimePresetKey>()
        .register_type::<AnimeOutline>()
        .register_type::<AnimeEyebrowOverlay>()
        .register_type::<AnimeHairPart>()
        .register_type::<AnimeHairShadowProxy>()
        .register_type::<AnimeHeadBoneTag>()
        .register_type::<HeadDirectionTracker>()
        .register_type::<AnimeOutlineSettings>()
        .register_type::<AnimeOutlineWeightChannel>()
        .register_type::<AnimeMaterialPreset>()
        .register_type::<AnimeMaterialConfig>()
        .register_type::<ChannelSwizzle>()
        .register_type::<SwizzleChannel>()
        .register_type::<PackedMapBRole>()
        .register_type::<AnimeMaterialKind>()
        .register_type::<[f32; 3]>();
}

/// Main plugin for the unified Genshin Classic / ZZZ Hybrid PBR NPR character renderer.
#[derive(Default)]
pub struct AnimeCharacterPlugin;

impl Plugin for AnimeCharacterPlugin {
    fn build(&self, app: &mut App) {
        register_anime_types(app);
        // Composition root: mount asset diagnostics/conversion, rig sync and
        // materials exactly once. `AnimeAssetPlugin` owns the diagnostic
        // message registration; `AnimeRigSyncPlugin` guards its own
        // initialization so the compatibility add inside `AnimeMaterialPlugin`
        // becomes a no-op; `AnimeMaterialPlugin` itself skips headless apps
        // without an `AssetServer` (e.g. `MinimalPlugins` smoke tests).
        app.add_plugins(AnimeAssetPlugin);
        app.add_plugins(AnimeRigSyncPlugin);
        app.add_plugins(AnimeMaterialPlugin);
    }
}
