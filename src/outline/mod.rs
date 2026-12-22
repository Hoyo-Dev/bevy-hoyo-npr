//! Outline and custom `Core3d` render phase infrastructure (`OUT-*`).
//!
//! [`AnimeRenderSet`] is the frozen custom ordering set shared by all later
//! anime presets. [`probe`] provides the FND-07 custom multi-phase probe that
//! validates `MeshPipeline` layout/skinning/morph reuse and a post-`MainPass`
//! render pass sharing the main depth buffer.

pub mod edge_light;
pub mod probe;

pub use probe::*;

use bevy::prelude::SystemSet;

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
