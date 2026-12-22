//! Facial rendering features (`FACE-*`).
//!
//! This module exposes the frozen [`StencilSupport`] capability probe, rig
//! sync, the eyebrow overlay pass (`FACE-01`), screen-space/proxy hair shadow
//! passes (`FACE-02`), `ContactShadows` integration (`FACE-03`), the optional
//! POSM close-up shadow plugin (`FACE-04`), and the unified [`AnimeFacePlugin`]
//! composition root (`FACE-05`).

use bevy::prelude::*;

pub mod contact_shadow;
pub mod eyebrow_overlay;
pub mod hair_shadow;
pub mod posm;
pub mod rig;
pub mod stencil;

pub use contact_shadow::*;
pub use eyebrow_overlay::*;
pub use hair_shadow::*;
pub use posm::*;
pub use rig::*;
pub use stencil::*;

/// Unified facial rendering feature composition root (`FACE-05`).
///
/// Mounts [`AnimeRigSyncPlugin`], [`EyebrowOverlayPlugin`],
/// [`HairShadowPlugin`], [`AnimeContactShadowPlugin`] and
/// [`CharacterCloseupShadowPlugin`] exactly once each. Every child is guarded
/// with [`App::is_plugin_added`], so adding [`AnimeFacePlugin`] standalone or
/// having a sub-plugin mounted earlier/later never registers duplicate render
/// systems or resources. All children are safe under `MinimalPlugins`.
#[derive(Default)]
pub struct AnimeFacePlugin;

impl Plugin for AnimeFacePlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<AnimeRigSyncPlugin>() {
            app.add_plugins(AnimeRigSyncPlugin);
        }
        if !app.is_plugin_added::<EyebrowOverlayPlugin>() {
            app.add_plugins(EyebrowOverlayPlugin);
        }
        if !app.is_plugin_added::<HairShadowPlugin>() {
            app.add_plugins(HairShadowPlugin);
        }
        if !app.is_plugin_added::<AnimeContactShadowPlugin>() {
            app.add_plugins(AnimeContactShadowPlugin);
        }
        if !app.is_plugin_added::<CharacterCloseupShadowPlugin>() {
            app.add_plugins(CharacterCloseupShadowPlugin);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anime_face_plugin_builds_once_under_minimal_plugins() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AnimeFacePlugin));
        app.update();
        assert!(app.is_plugin_added::<AnimeRigSyncPlugin>());
        assert!(app.is_plugin_added::<EyebrowOverlayPlugin>());
        assert!(app.is_plugin_added::<HairShadowPlugin>());
        assert!(app.is_plugin_added::<AnimeContactShadowPlugin>());
        assert!(app.is_plugin_added::<CharacterCloseupShadowPlugin>());
    }

    #[test]
    fn anime_face_plugin_skips_existing_child_plugins() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AnimeRigSyncPlugin, AnimeFacePlugin));
        app.update();
        assert!(app.is_plugin_added::<AnimeRigSyncPlugin>());
        assert!(app.is_plugin_added::<EyebrowOverlayPlugin>());
    }
}
