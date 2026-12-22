//! Outline and custom `Core3d` render phase infrastructure (`OUT-*`).
//!
//! [`AnimeRenderSet`] is the frozen custom ordering set shared by all later
//! anime presets. [`phase`] provides the production `OUT-03`
//! [`AnimeOutlinePhase`] skeleton (`AnimeOutlinePlugin`), while [`probe`]
//! keeps the FND-07 custom multi-phase probe that validated `MeshPipeline`
//! layout/skinning/morph reuse and a post-`MainPass` render pass sharing the
//! main depth buffer.

pub mod edge_light;
pub mod phase;
pub mod probe;

pub use phase::*;
pub use probe::*;

use bevy::{
    app::App,
    asset::AssetServer,
    prelude::{Plugin, SystemSet},
    render::RenderApp,
};

use crate::components::{AnimeOutline, AnimeOutlineSettings};

/// Frozen custom render ordering sets for `Core3d` passes.
///
/// Defined by `docs/architecture.md` §5 and reused by `OUT-03`, `FACE-01`,
/// `FACE-02` and `POST-01`.
#[derive(SystemSet, Clone, PartialEq, Eq, Hash, Debug)]
pub enum AnimeRenderSet {
    /// `HairMaskPass` in `Core3dSystems::Prepass`.
    PrepassHairMask,
    /// `AnimeOutlinePhase` after `Core3dSystems::MainPass`.
    Outline,
    /// `EyebrowOverlayPass` after [`AnimeRenderSet::Outline`].
    EyebrowOverlay,
    /// Contact shadows / optional POSM shadow features.
    ShadowFeatures,
    /// `LogcLutPass` in `Core3dSystems::PostProcess`.
    PostLogcLut,
}

/// Standalone plugin mounting [`AnimeOutlinePhase`].
///
/// Safe to build under `MinimalPlugins` without an asset server or render
/// app: in that case it only registers the outline component types and does
/// not install any render systems. It is mounted directly by
/// `tests/outline_phase.rs`; composition into `AnimeCharacterPlugin` is kept
/// out of this milestone's file boundary.
#[derive(Default)]
pub struct AnimeOutlinePlugin;

impl Plugin for AnimeOutlinePlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<AnimeOutline>()
            .register_type::<AnimeOutlineSettings>();

        if !app.world().contains_resource::<AssetServer>() {
            return;
        }
        crate::register_embedded_shaders(app);

        if app.get_sub_app(RenderApp).is_none() {
            return;
        }
        build_anime_outline_phase(app);
    }
}
