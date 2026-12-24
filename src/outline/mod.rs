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
/// Internal stage probe (`FND-07`): not part of the stable public API and may
/// move behind a feature flag or become `pub(crate)` in a later release.
#[doc(hidden)]
pub mod probe;

pub use phase::*;
// Internal stage probe exports are kept accessible for `tests/multiphase_probe.rs`
// but hidden from public API docs; see `probe` module docs.
#[doc(hidden)]
pub use probe::*;

use std::collections::HashSet;

use bevy::{
    app::App,
    asset::{AssetId, AssetServer},
    mesh::{Mesh, Mesh3d, VertexAttributeValues},
    prelude::{Assets, Local, Plugin, Query, ResMut, SystemSet, With},
    render::RenderApp,
};

use crate::assets::smooth_normals::apply_smooth_normals;
use crate::components::{AnimeOutline, AnimeOutlineSettings};
use crate::smooth_normal_attribute;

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
            .register_type::<AnimeOutlineSettings>()
            .add_systems(bevy::app::Update, ensure_outline_smooth_normals);

        if !app.world().contains_resource::<AssetServer>() {
            return;
        }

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

/// Idempotent runtime fallback generation of `_SMOOTH_NORMAL` (asset spec
/// §6.3) for visible/main-world meshes marked [`AnimeOutline`].
///
/// Each mesh asset is inspected at most once (tracked in a `Local` set). A
/// mesh that already carries a complete `w == 1` `_SMOOTH_NORMAL` attribute is
/// skipped; missing or `w == 0`/malformed attributes are regenerated in place
/// with [`apply_smooth_normals`], which emits the stable
/// `ANIME_SMOOTH_NORMAL_NO_BASIS` warning once and never panics.
fn ensure_outline_smooth_normals(
    mut meshes: Option<ResMut<Assets<Mesh>>>,
    query: Query<&Mesh3d, With<AnimeOutline>>,
    mut checked: Local<HashSet<AssetId<Mesh>>>,
) {
    let Some(meshes) = meshes.as_deref_mut() else {
        return;
    };
    for mesh3d in &query {
        let asset_id = mesh3d.0.id();
        if checked.contains(&asset_id) {
            continue;
        }
        let Some(mut mesh) = meshes.get_mut(&mesh3d.0) else {
            continue;
        };
        let has_valid_attribute = match mesh.attribute(smooth_normal_attribute()) {
            Some(VertexAttributeValues::Float32x4(values)) => {
                !values.is_empty()
                    && values
                        .iter()
                        .all(|value| value[3].is_finite() && (value[3] - 1.0).abs() <= 1e-5)
            }
            _ => false,
        };
        if !has_valid_attribute {
            let asset = format!("runtime-outline-mesh:{asset_id:?}");
            let _ = apply_smooth_normals(&mut mesh, &asset, None);
        }
        checked.insert(asset_id);
    }
}
