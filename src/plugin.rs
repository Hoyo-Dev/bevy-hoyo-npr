use bevy::prelude::*;
use bevy::reflect::std_traits::ReflectDefault;

use crate::assets::AnimeAssetPlugin;
use crate::components::{
    AnimeEyebrowOverlay, AnimeEyebrowOverlaySettings, AnimeHairPart, AnimeHairShadowProxy,
    AnimeHeadBoneTag, AnimeMaterialPreset, AnimeOutline, AnimeOutlineSettings,
    HeadDirectionTracker,
};
use crate::config::{
    AnimeAlphaMode, AnimeCameraPreset, AnimeDayNight, AnimeMaterialConfig, AnimeMaterialKind,
    AnimeOutlineWeightChannel, AnimeQualityPreset, AnimeTextureSlot, ChannelSwizzle,
    PackedMapBRole, SwizzleChannel,
};
use crate::face::{AnimeFacePlugin, AnimeRigSyncPlugin};
use crate::material::AnimeMaterialPlugin;
use crate::outline::{AnimeOutlinePlugin, edge_light::AnimeCameraPresetPlugin};
use crate::preset::{AnimePreset, AnimePresetKey};

/// Registers the Reflect surface required by manifest/extras conversion and
/// `bevy_skein` component instantiation.
///
/// Every public component/configuration/resource type is registered here once
/// (Bevy's `register_type` is idempotent, so sub-plugin registrations do not
/// panic). `ReflectDefault` is added for all types that implement `Default` so
/// editors/inspectors can construct fresh values even when the derive did not
/// list `Default` explicitly.
pub(crate) fn register_anime_types(app: &mut App) {
    app.register_type::<AnimePreset>()
        .register_type::<AnimePresetKey>()
        .register_type::<AnimeOutline>()
        .register_type::<AnimeEyebrowOverlay>()
        .register_type::<AnimeEyebrowOverlaySettings>()
        .register_type::<AnimeHairPart>()
        .register_type::<AnimeHairShadowProxy>()
        .register_type::<AnimeHeadBoneTag>()
        .register_type::<HeadDirectionTracker>()
        .register_type::<AnimeOutlineSettings>()
        .register_type::<AnimeOutlineWeightChannel>()
        .register_type::<AnimeMaterialPreset>()
        .register_type::<AnimeMaterialConfig>()
        .register_type::<AnimeAlphaMode>()
        .register_type::<ChannelSwizzle>()
        .register_type::<SwizzleChannel>()
        .register_type::<PackedMapBRole>()
        .register_type::<AnimeMaterialKind>()
        .register_type::<AnimeTextureSlot>()
        .register_type::<AnimeCameraPreset>()
        .register_type::<AnimeQualityPreset>()
        .register_type::<AnimeDayNight>()
        .register_type::<[f32; 3]>()
        .register_type_data::<AnimePreset, ReflectDefault>()
        .register_type_data::<AnimeOutline, ReflectDefault>()
        .register_type_data::<AnimeEyebrowOverlay, ReflectDefault>()
        .register_type_data::<AnimeEyebrowOverlaySettings, ReflectDefault>()
        .register_type_data::<AnimeHairPart, ReflectDefault>()
        .register_type_data::<AnimeHairShadowProxy, ReflectDefault>()
        .register_type_data::<AnimeHeadBoneTag, ReflectDefault>()
        .register_type_data::<HeadDirectionTracker, ReflectDefault>()
        .register_type_data::<AnimeOutlineSettings, ReflectDefault>()
        .register_type_data::<AnimeOutlineWeightChannel, ReflectDefault>()
        .register_type_data::<AnimeMaterialPreset, ReflectDefault>()
        .register_type_data::<AnimeMaterialConfig, ReflectDefault>()
        .register_type_data::<AnimeAlphaMode, ReflectDefault>()
        .register_type_data::<ChannelSwizzle, ReflectDefault>()
        .register_type_data::<PackedMapBRole, ReflectDefault>()
        .register_type_data::<AnimeMaterialKind, ReflectDefault>()
        .register_type_data::<AnimeCameraPreset, ReflectDefault>()
        .register_type_data::<AnimeQualityPreset, ReflectDefault>()
        .register_type_data::<AnimeDayNight, ReflectDefault>();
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
        #[cfg(feature = "dev")]
        if !app.is_plugin_added::<crate::dev::AnimeLookDevPlugin>() {
            app.add_plugins(crate::dev::AnimeLookDevPlugin);
        }
    }
}
