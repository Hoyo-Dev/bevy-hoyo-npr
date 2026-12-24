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
///
/// The bare `AnimeCharacterPlugin` value (and `AnimeCharacterPlugin::default()`)
/// keeps the historical behavior: the composed [`AnimeAssetPlugin`](struct@AnimeAssetPlugin) registers
/// its own `GltfLoader` override carrying `_SMOOTH_NORMAL`
/// (`register_gltf_loader = true`). Applications that preconfigure
/// `GltfPlugin::default().add_custom_vertex_attribute(...)` with
/// [`crate::smooth_normal_attribute()`] should add
/// [`AnimeCharacterPlugin::without_gltf_loader_override`] (or a struct literal
/// with `register_gltf_loader: false`) so the child asset plugin does not
/// register a second glTF loader and Bevy logs no duplicate-loader warning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimeCharacterPlugin {
    /// Whether the composed [`AnimeAssetPlugin`](struct@AnimeAssetPlugin) registers its own glTF loader
    /// override. Defaults to `true`; set to `false` when the application
    /// already configured the `_SMOOTH_NORMAL` custom vertex attributes on
    /// `GltfPlugin`.
    pub register_gltf_loader: bool,
}

/// Source-compatible default value for the historical bare
/// `AnimeCharacterPlugin` plugin expression (`register_gltf_loader = true`).
#[allow(non_upper_case_globals)]
pub const AnimeCharacterPlugin: AnimeCharacterPlugin = AnimeCharacterPlugin {
    register_gltf_loader: true,
};

impl Default for AnimeCharacterPlugin {
    fn default() -> Self {
        Self {
            register_gltf_loader: true,
        }
    }
}

impl AnimeCharacterPlugin {
    /// Returns the composition root with glTF loader overriding disabled.
    ///
    /// The composed [`AnimeAssetPlugin`](struct@AnimeAssetPlugin) still registers diagnostics, Reflect
    /// types and optional `skein` support, but leaves the preconfigured
    /// `GltfPlugin` loader in place for zero duplicate-loader warnings.
    pub const fn without_gltf_loader_override() -> Self {
        Self {
            register_gltf_loader: false,
        }
    }

    /// Returns the composition root with [`Self::register_gltf_loader`] set
    /// explicitly for the composed [`AnimeAssetPlugin`](struct@AnimeAssetPlugin).
    pub const fn with_gltf_loader_override(register_gltf_loader: bool) -> Self {
        Self {
            register_gltf_loader,
        }
    }
}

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
            app.add_plugins(AnimeAssetPlugin {
                register_gltf_loader: self.register_gltf_loader,
            });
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
