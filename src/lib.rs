#![recursion_limit = "256"]

use bevy::app::App;

pub mod assets;
pub mod components;
pub mod config;
pub mod face;
pub mod material;
pub mod outline;
pub mod plugin;
pub mod preset;

pub use assets::*;
pub use components::*;
pub use config::*;
pub use face::*;
pub use material::*;
pub use outline::edge_light::*;
pub use outline::*;
pub use plugin::*;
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
