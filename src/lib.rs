#![recursion_limit = "256"]
//! `bevy_hoyo_npr` — unified **Genshin Classic** / **ZZZ Hybrid PBR** NPR
//! character rendering plugin for **Bevy 0.20** (`bevy = "0.20.1"`, caret
//! `>=0.20.1, <0.21`; `0.20.1` is the minimum verified version).
//!
//! The crate ships two shading presets on one shared pipeline:
//! [`AnimePreset::GenshinClassic`] (stylized ILM/Ramp shading, face SDF
//! shadows and ID-based five-zone outline colors) and
//! [`AnimePreset::ZzzHybridPbr`] (hybrid PBR with packed `Mix` textures,
//! `MatCap` array, stylized GGX/hair highlights, ZZZ tangent-space normal
//! mapping and HSV outline shading).
//!
//! Mount [`AnimeCharacterPlugin`](struct@AnimeCharacterPlugin) alongside Bevy's `DefaultPlugins` (or the
//! render plugins of your choice), attach [`AnimeCameraPreset`] to the
//! `Camera3d`, and provide `AnimeCharacterMaterial` assets converted from a
//! manifest/glTF document via [`convert_gltf_materials`] or constructed with
//! [`AnimeCharacterMaterial::new`]. The LogC LUT post-process is mounted
//! separately with [`AnimePostProcessPlugin`] when
//! [`AnimeCameraPreset::logc_lut`] is set.
//!
//! # Feature flags
//!
//! - `default` — no optional features; the library keeps Bevy's default
//!   features disabled and only enables `std`, `async_executor`, `bevy_log`,
//!   `bevy_asset`, `bevy_pbr` and `bevy_gltf`.
//! - `skein` — installs `bevy_skein::SkeinPlugin` (`handle_brp = false`) so
//!   glTF `extras.skein` / `BEVY_skein` component injection works.
//! - `dev` — compiles the Look-Dev inspector panel and `AnimeLookDevPlugin`.
//!
//! # Quick start
//!
//! ```no_run
//! use bevy::{
//!     core_pipeline::{prepass::{DepthPrepass, NormalPrepass}, tonemapping::Tonemapping},
//!     prelude::*,
//! };
//! use bevy_hoyo_npr::{AnimeCameraPreset, AnimeCharacterPlugin};
//!
//! fn main() {
//!     App::new()
//!         .add_plugins((DefaultPlugins, AnimeCharacterPlugin))
//!         .add_systems(Startup, setup)
//!         .run();
//! }
//!
//! fn setup(mut commands: Commands) {
//!     commands.spawn((
//!         Camera3d::default(),
//!         Msaa::Off,
//!         Tonemapping::Linear,
//!         DepthPrepass,
//!         NormalPrepass,
//!         AnimeCameraPreset::default(),
//!         Transform::from_xyz(0.0, 1.1, 5.0).looking_at(Vec3::new(0.0, 1.1, 0.0), Vec3::Y),
//!     ));
//!     commands.spawn((
//!         DirectionalLight::default(),
//!         Transform::from_xyz(1.0, 2.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
//!     ));
//! }
//! ```
//!
//! The camera needs `Msaa::Off`, `Tonemapping::Linear`, `DepthPrepass` and
//! `NormalPrepass` for the full prepass-driven feature set; `AnimeCameraPreset`
//! and `AnimeCameraPresetPlugin` (mounted by [`AnimeCharacterPlugin`](struct@AnimeCharacterPlugin)) enforce
//! and diagnose this convention. LogC LUT grading additionally requires
//! `AnimePostProcessPlugin` and a `Handle<Image>` in
//! [`AnimeCameraPreset::logc_lut`].
//!
//! # Known platform scope and `GltfLoader` warning
//!
//! - **Verified**: Windows 11 + Vulkan (NVIDIA GeForce RTX 4090) for the full
//!   offscreen GPU regression suite.
//! - **Not yet verified** (treat as unsupported until tested): Web/WASM,
//!   Android/iOS mobile, macOS/Metal, full M4 regression on DX12, the
//!   uniform-buffer skinning path (`SKINS_USE_UNIFORM_BUFFERS`), and the
//!   optional Blender 5.2 smooth-normal bake script.
//! - **`GltfLoader` override and zero-warning setup**: Bevy `0.20.1` keeps the
//!   `GltfLoader` private inside `GltfPlugin::finish()` and exposes no API to
//!   mutate an already-registered loader. By default
//!   [`AnimeAssetPlugin`](struct@AnimeAssetPlugin) (also mounted by
//!   [`AnimeCharacterPlugin`](struct@AnimeCharacterPlugin)) re-registers a glTF
//!   loader carrying the `_SMOOTH_NORMAL` custom vertex attribute, and Bevy
//!   logs a duplicate-loader `WARN` when a glTF loader is already registered.
//!   The new loader becomes active and `_SMOOTH_NORMAL` loading works
//!   normally. To get **zero warnings**, configure `_SMOOTH_NORMAL` on
//!   `GltfPlugin` yourself (register both `_SMOOTH_NORMAL` and the stripped
//!   `SMOOTH_NORMAL` lookup key) and mount
//!   [`AnimeCharacterPlugin::without_gltf_loader_override`](AnimeCharacterPlugin::without_gltf_loader_override())
//!   (or [`AnimeAssetPlugin::without_gltf_loader_override`](AnimeAssetPlugin::without_gltf_loader_override())
//!   when adding sub-plugins directly):
//!
//!   ```no_run
//!   use bevy::{gltf::GltfPlugin, prelude::*};
//!   use bevy_hoyo_npr::{
//!       AnimeCharacterPlugin, SMOOTH_NORMAL_ATTRIBUTE_NAME, smooth_normal_attribute,
//!   };
//!
//!   App::new()
//!       .add_plugins(DefaultPlugins.set(
//!           GltfPlugin::default()
//!               .add_custom_vertex_attribute(
//!                   SMOOTH_NORMAL_ATTRIBUTE_NAME,
//!                   smooth_normal_attribute(),
//!               )
//!               // glTF-json strips one leading underscore from custom semantics.
//!               .add_custom_vertex_attribute("SMOOTH_NORMAL", smooth_normal_attribute()),
//!       ))
//!       .add_plugins(AnimeCharacterPlugin::without_gltf_loader_override())
//!       .run();
//!   ```

use bevy::app::App;

pub mod assets;
pub mod components;
pub mod config;
#[cfg(feature = "dev")]
pub mod dev;
pub mod face;
pub mod material;
pub mod outline;
pub mod plugin;
pub mod post;
pub mod preset;

pub use assets::*;
pub use components::*;
pub use config::*;
#[cfg(feature = "dev")]
pub use dev::*;
pub use face::*;
pub use material::*;
pub use outline::edge_light::*;
/// Internal stage probe flat re-exports kept for `tests/multiphase_probe.rs`.
///
/// Not part of the stable public API; hidden from rustdoc (see
/// [`outline::probe`]). May move behind a feature flag or `pub(crate)` in a
/// later release.
#[doc(hidden)]
pub use outline::probe::{
    MULTIPHASE_PROBE_DEBUG_COLOR, MULTIPHASE_PROBE_SHADER_PATH, MultiphaseProbe,
    MultiphaseProbeBatchSetKey, MultiphaseProbeBinKey, MultiphaseProbePhase, MultiphaseProbePlugin,
};
pub use outline::*;
pub use plugin::*;
pub use post::AnimePostProcessPlugin;
pub use post::logc_lut::{
    ANIME_LOGC_LUT_SHADER_PATH, ANIME_TONEMAPPING_NONLINEAR, AnimeLogcLutMaterial,
    DEFAULT_LOG_LUT_SIZE, DEFAULT_LOG_LUT_TILES_PER_ROW, HIGHLIGHT_COMPRESSION_STRENGTH,
    HIGHLIGHT_KNEE, LOGC_LUT_3D_FLAG, LOGC_LUT_LOG_TARGET, LogcLutPass, LogcLutPlan,
    apply_logc_lut_camera_setup_system, eval_logc_lut_pixel, highlight_compress_channel,
    highlight_compress_rgb, identity_logc_lut, logc_lut_plan, logc_to_linear, lut_strip_size,
    lut_strip_slice_uv, lut_strip_tile_origin, sample_lut_2d_strip, sample_lut_3d,
};
pub use preset::*;

/// Bevy version this plugin is pinned to.
pub const ENGINE_VERSION: &str = "0.20.1";

/// Registers all embedded WESL shader assets owned by this crate.
pub(crate) fn register_embedded_shaders(app: &mut App) {
    bevy::asset::embedded_asset!(app, "shaders/anime_material.wesl");
    bevy::asset::embedded_asset!(app, "shaders/anime_outline.wesl");
    bevy::asset::embedded_asset!(app, "shaders/eyebrow_overlay.wesl");
    bevy::asset::embedded_asset!(app, "shaders/hair_mask.wesl");
    bevy::asset::embedded_asset!(app, "shaders/hair_shadow_proxy.wesl");
    bevy::asset::embedded_asset!(app, "shaders/logc_lut.wesl");
    bevy::asset::embedded_asset!(app, "shaders/multiphase_probe.wesl");
    // Shared WESL modules are imported by the root shader; eagerly load them
    // as permanent shader libraries so Bevy's shader cache resolves the module
    // paths before compiling `anime_material.wesl`.
    bevy::shader::load_shader_library!(app, "shaders/common/math.wesl");
    bevy::shader::load_shader_library!(app, "shaders/common/lighting.wesl");
    bevy::shader::load_shader_library!(app, "shaders/common/ramp.wesl");
    bevy::shader::load_shader_library!(app, "shaders/common/sdf.wesl");
}

#[cfg(test)]
mod tests {
    use bevy::prelude::*;

    use super::*;

    #[test]
    fn plugin_builds_with_minimal_plugins() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AnimeCharacterPlugin));
        app.update();
    }
}
