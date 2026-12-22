#![recursion_limit = "256"]

pub mod components;
pub mod plugin;
pub mod preset;

pub use components::*;
pub use plugin::*;
pub use preset::*;

/// Bevy version this plugin is pinned to.
pub const ENGINE_VERSION: &str = "0.20.1";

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
