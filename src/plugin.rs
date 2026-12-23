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
use crate::face::{AnimeFacePlugin, AnimeRigSyncPlugin};
use crate::material::AnimeMaterialPlugin;
use crate::outline::{AnimeOutlinePlugin, edge_light::AnimeCameraPresetPlugin};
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
        // Composition root: mount asset diagnostics/conversion, rig sync,
        // materials, the outline render phase, the camera preset and the
        // unified face feature plugin exactly once. Each guard also keeps
        // advanced users from colliding when they add a sub-plugin standalone
        // before the root plugin. `AnimeFacePlugin` guards its own children
        // (`AnimeRigSyncPlugin`, eyebrow overlay, hair shadow, contact shadows
        // and POSM), and `AnimeRigSyncPlugin` guards its own initialization so
        // the compatibility add inside `AnimeMaterialPlugin` becomes a no-op.
        // Material/outline/face plugins skip render-only setup in headless
        // apps without an `AssetServer` (e.g. `MinimalPlugins` smoke tests).
        if !app.is_plugin_added::<AnimeAssetPlugin>() {
            app.add_plugins(AnimeAssetPlugin);
        }
        if !app.is_plugin_added::<AnimeRigSyncPlugin>() {
            app.add_plugins(AnimeRigSyncPlugin);
        }
        if !app.is_plugin_added::<AnimeMaterialPlugin>() {
            app.add_plugins(AnimeMaterialPlugin);
        }
        if !app.is_plugin_added::<AnimeOutlinePlugin>() {
            app.add_plugins(AnimeOutlinePlugin);
        }
        if !app.is_plugin_added::<AnimeCameraPresetPlugin>() {
            app.add_plugins(AnimeCameraPresetPlugin);
        }
        if !app.is_plugin_added::<AnimeFacePlugin>() {
            app.add_plugins(AnimeFacePlugin);
        }
    }
}
