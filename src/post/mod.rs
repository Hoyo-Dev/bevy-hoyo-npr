//! Post-processing passes (`POST-*`).
//!
//! [`AnimePostProcessPlugin`] mounts the LogC LUT color grading pass
//! (`LogcLutPass`) in `Core3dSystems::PostProcess` /
//! [`crate::AnimeRenderSet::PostLogcLut`], strictly before Bevy's tonemapping
//! stage. See [`logc_lut`] for the CPU reference functions, diagnostics and
//! shader binding details.

pub mod logc_lut;

pub use logc_lut::*;

use bevy::{app::App, prelude::Plugin};

/// Plugin mounting the anime post-processing passes (`POST-01`).
///
/// Safe under `MinimalPlugins`: without an `AssetServer`/render app it only
/// installs the main-world camera setup system.
#[derive(Clone, Copy, Debug, Default)]
pub struct AnimePostProcessPlugin;

impl Plugin for AnimePostProcessPlugin {
    fn build(&self, app: &mut App) {
        logc_lut::build_logc_lut_pass(app);
    }
}
