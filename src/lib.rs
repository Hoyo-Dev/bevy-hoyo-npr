#![recursion_limit = "256"]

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
