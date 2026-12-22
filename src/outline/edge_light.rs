//! Camera preset application, MSAA conflict diagnostics and the CPU reference
//! for the screen-space depth edge light (`OUT-02`).
//!
//! The shading implementation lives in `src/shaders/anime_material.wesl` under
//! `@if(DEPTH_EDGE_LIGHT_ENABLED)` and the shared helper
//! `src/shaders/common/lighting.wesl`. The constants and pure functions in
//! this module mirror the WESL math one-to-one so the edge offset and depth
//! threshold can be unit tested without a GPU.

use bevy::{
    core_pipeline::{
        prepass::{DepthPrepass, NormalPrepass},
        tonemapping::Tonemapping,
    },
    ecs::resource::IsResource,
    log::warn,
    pbr::ContactShadows,
    prelude::*,
};

use crate::{AnimeCameraPreset, AnimeQualityPreset};

/// Stable log code emitted when MSAA conflicts with prepass-sampled features.
pub const ANIME_MSAA_CONFLICT: &str = "ANIME_MSAA_CONFLICT";

/// Structured log target for edge-light / camera preset diagnostics.
pub const EDGE_LIGHT_LOG_TARGET: &str = "bevy_hoyo_npr::outline::edge_light";

/// Base screen-space offset in pixels at [`EDGE_LIGHT_REFERENCE_DEPTH`].
pub const EDGE_LIGHT_BASE_PIXELS: f32 = 1.5;
/// View-space depth at which the pixel offset equals [`EDGE_LIGHT_BASE_PIXELS`].
pub const EDGE_LIGHT_REFERENCE_DEPTH: f32 = 5.0;
/// Lower clamp for the depth-based pixel offset scale.
pub const EDGE_LIGHT_MIN_PIXEL_SCALE: f32 = 0.5;
/// Upper clamp for the depth-based pixel offset scale.
pub const EDGE_LIGHT_MAX_PIXEL_SCALE: f32 = 3.0;
/// Relative linear-depth threshold used to reject continuous curved surfaces.
pub const EDGE_LIGHT_RELATIVE_DEPTH_THRESHOLD: f32 = 0.02;
/// Minimum linear-depth threshold (guards very near fragments).
pub const EDGE_LIGHT_MIN_DEPTH_THRESHOLD: f32 = 0.01;
/// Additive edge-light strength in linear HDR before tonemapping.
pub const EDGE_LIGHT_STRENGTH: f32 = 0.65;

/// Clamp a view-space depth into the pixel-offset scale range.
fn finite_depth(view_depth: f32) -> f32 {
    if view_depth.is_finite() {
        view_depth.max(0.0)
    } else {
        EDGE_LIGHT_REFERENCE_DEPTH
    }
}

/// Depth-based scale applied to the fixed screen-space pixel offset.
///
/// Mirrors `clamp(view_depth / EDGE_LIGHT_REFERENCE_DEPTH, MIN, MAX)` in WESL.
pub fn edge_light_pixel_scale(view_depth: f32) -> f32 {
    (finite_depth(view_depth) / EDGE_LIGHT_REFERENCE_DEPTH)
        .clamp(EDGE_LIGHT_MIN_PIXEL_SCALE, EDGE_LIGHT_MAX_PIXEL_SCALE)
}

/// Screen-space offset in pixels for a fragment at `view_depth`.
pub fn edge_light_offset_pixels(view_depth: f32) -> f32 {
    EDGE_LIGHT_BASE_PIXELS * edge_light_pixel_scale(view_depth)
}

/// Linear view-depth difference threshold for a fragment at `view_depth`.
///
/// Matches `max(view_depth * EDGE_LIGHT_RELATIVE_DEPTH_THRESHOLD,
/// EDGE_LIGHT_MIN_DEPTH_THRESHOLD)` in WESL.
pub fn edge_light_depth_threshold(view_depth: f32) -> f32 {
    (finite_depth(view_depth) * EDGE_LIGHT_RELATIVE_DEPTH_THRESHOLD)
        .max(EDGE_LIGHT_MIN_DEPTH_THRESHOLD)
}

/// Project a view-space normal onto screen XY and normalize it.
///
/// Falls back to screen up `(0, 1)` when the normal points directly at or away
/// from the camera (degenerate screen-space projection).
pub fn edge_light_screen_direction(view_normal: [f32; 3]) -> [f32; 2] {
    let x = if view_normal[0].is_finite() {
        view_normal[0]
    } else {
        0.0
    };
    let y = if view_normal[1].is_finite() {
        view_normal[1]
    } else {
        0.0
    };
    let len = (x * x + y * y).sqrt();
    if len <= 1e-4 {
        [0.0, 1.0]
    } else {
        [x / len, y / len]
    }
}

/// Pixel offset vector `(dx, dy)` applied to the current fragment coordinate.
pub fn edge_light_pixel_offset(view_depth: f32, view_normal: [f32; 3]) -> [f32; 2] {
    let offset = edge_light_offset_pixels(view_depth);
    let dir = edge_light_screen_direction(view_normal);
    [dir[0] * offset, dir[1] * offset]
}

/// Smoothstep matching WGSL `smoothstep(edge0, edge1, x)`.
pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if edge0 == edge1 {
        return if x < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Screen-space depth discontinuity weight for an offset sample.
///
/// `current_view_z` and `sample_view_z` are linear view-space Z values (negative
/// in front of the camera, matching `bevy_pbr::view_transformations`). Returns
/// `1.0` when the offset sample lands on the far background (cleared depth).
pub fn edge_light_depth_weight(
    current_view_z: f32,
    sample_view_z: Option<f32>,
    view_depth: f32,
) -> f32 {
    let Some(sample_view_z) = sample_view_z else {
        return 1.0;
    };
    if !current_view_z.is_finite() || !sample_view_z.is_finite() {
        return 0.0;
    }
    let delta = (sample_view_z - current_view_z).abs();
    let threshold = edge_light_depth_threshold(view_depth);
    smoothstep(threshold, threshold * 2.0, delta)
}

/// Lighting mask and light Fresnel modulation applied to the edge weight.
///
/// `n_dot_l` is the world-space normal/light dot product, `n_dot_v` the
/// world-space normal/view dot product.
pub fn edge_light_falloff(edge: f32, n_dot_l: f32, n_dot_v: f32) -> f32 {
    let lit_mask = 0.35 + 0.65 * (n_dot_l * 0.5 + 0.5).clamp(0.0, 1.0);
    let fresnel = (1.0 - n_dot_v.clamp(0.0, 1.0)).powf(3.0);
    edge.clamp(0.0, 1.0) * lit_mask * (0.25 + 0.75 * fresnel)
}

/// Capabilities granted by a quality grade before intersecting per-camera booleans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CameraPresetCapabilities {
    pub depth_prepass: bool,
    pub normal_prepass: bool,
    pub depth_edge_light: bool,
    pub hair_shadow: bool,
    pub eyebrow_overlay: bool,
    pub outline: bool,
    pub contact_shadows: bool,
    pub character_posm: bool,
    pub logc_lut: bool,
}

/// Resolve the [`CameraPresetCapabilities`] of a quality grade (§6.2 matrix).
pub const fn quality_capabilities(quality: AnimeQualityPreset) -> CameraPresetCapabilities {
    CameraPresetCapabilities {
        depth_prepass: quality.supports_prepass(),
        normal_prepass: quality.supports_prepass(),
        depth_edge_light: quality.supports_depth_edge_light(),
        hair_shadow: quality.supports_hair_shadow(),
        eyebrow_overlay: quality.supports_eyebrow_overlay(),
        outline: quality.supports_outline(),
        contact_shadows: quality.supports_contact_shadows(),
        character_posm: quality.supports_character_posm(),
        logc_lut: quality.supports_logc_lut(),
    }
}

/// Intersect a camera preset's boolean switches with a quality grade in place.
///
/// Booleans can only be turned off, never on beyond the quality grade.
pub fn apply_quality_intersection(preset: &mut AnimeCameraPreset, quality: AnimeQualityPreset) {
    let caps = quality_capabilities(quality);
    preset.enable_depth_edge_light &= caps.depth_edge_light;
    // `enable_hair_shadow` is the master switch for both the screen-space
    // mask and the `AnimeHairShadowProxy` pass. `MobileMedium` disables the
    // screen-space mask but still supports the proxy pass, so keep the master
    // switch unless neither hair-shadow path is available at this grade.
    preset.enable_hair_shadow &=
        caps.hair_shadow || crate::quality_supports_hair_shadow_proxy(quality);
    preset.enable_eyebrow_overlay &= caps.eyebrow_overlay;
    preset.enable_outline &= caps.outline;
    preset.enable_contact_shadows &= caps.contact_shadows;
    preset.enable_character_posm &= caps.character_posm;
    preset.enable_logc_lut &= caps.logc_lut;
}

/// Whether a camera's MSAA setting conflicts with prepass-sampled features.
pub fn has_msaa_conflict(preset: &AnimeCameraPreset, msaa: Option<Msaa>) -> bool {
    matches!(msaa, Some(m) if m != Msaa::Off)
        && (preset.enable_depth_edge_light || preset.enable_hair_shadow)
}

/// Apply the frozen `ANIME_MSAA_CONFLICT` downgrade.
///
/// Returns `true` when a conflict was detected; in that case both prepass
/// sampling features (depth edge light and hair shadow) are disabled.
pub fn resolve_msaa_conflict(preset: &mut AnimeCameraPreset, msaa: Option<Msaa>) -> bool {
    if has_msaa_conflict(preset, msaa) {
        preset.enable_depth_edge_light = false;
        preset.enable_hair_shadow = false;
        true
    } else {
        false
    }
}

type CameraPresetQueryItem<'a> = (
    Entity,
    &'a mut AnimeCameraPreset,
    Option<&'a AnimeQualityPreset>,
    Option<&'a Msaa>,
    Option<&'a DepthPrepass>,
    Option<&'a NormalPrepass>,
    Option<&'a Tonemapping>,
    Option<&'a ContactShadows>,
);

/// System applying [`AnimeCameraPreset`] to every `Camera3d` entity.
///
/// Enforces `Msaa::Off` and `Tonemapping::Linear`, mounts `DepthPrepass`,
/// `NormalPrepass` and `ContactShadows` according to the effective quality
/// grade, and emits `ANIME_MSAA_CONFLICT` with automatic feature downgrade when
/// a non-`Off` MSAA component is detected.
pub fn apply_anime_camera_preset_system(
    mut commands: Commands,
    global_quality: Option<Res<AnimeQualityPreset>>,
    mut cameras: Query<CameraPresetQueryItem<'_>, With<Camera3d>>,
) {
    let fallback_quality = global_quality.map(|q| *q).unwrap_or_default();
    for (
        entity,
        mut preset,
        camera_quality,
        msaa,
        depth_prepass,
        normal_prepass,
        tonemapping,
        contact_shadows,
    ) in &mut cameras
    {
        let quality = camera_quality.copied().unwrap_or(fallback_quality);
        if resolve_msaa_conflict(&mut preset, msaa.copied()) {
            warn!(
                target: EDGE_LIGHT_LOG_TARGET,
                code = ANIME_MSAA_CONFLICT,
                entity = ?entity,
                "ANIME_MSAA_CONFLICT: camera MSAA is not Off; disabling depth edge light and hair shadow"
            );
        }
        apply_quality_intersection(&mut preset, quality);
        let caps = quality_capabilities(quality);

        let mut entity_commands = commands.entity(entity);
        if msaa.copied() != Some(Msaa::Off) {
            entity_commands.insert(Msaa::Off);
        }
        if tonemapping.copied() != Some(Tonemapping::Linear) {
            entity_commands.insert(Tonemapping::Linear);
        }
        if caps.depth_prepass {
            if depth_prepass.is_none() {
                entity_commands.insert(DepthPrepass);
            }
        } else {
            entity_commands.remove::<DepthPrepass>();
        }
        if caps.normal_prepass {
            if normal_prepass.is_none() {
                entity_commands.insert(NormalPrepass);
            }
        } else {
            entity_commands.remove::<NormalPrepass>();
        }
        let want_contact_shadows = caps.contact_shadows && preset.enable_contact_shadows;
        if want_contact_shadows {
            if contact_shadows.is_none() {
                entity_commands.insert(ContactShadows::default());
            }
        } else {
            entity_commands.remove::<ContactShadows>();
        }
    }
}

/// Plugin that applies [`AnimeCameraPreset`] and installs the default
/// [`AnimeQualityPreset`] resource (`PcHigh`).
#[derive(Clone, Copy, Debug, Default)]
pub struct AnimeCameraPresetPlugin;

impl Plugin for AnimeCameraPresetPlugin {
    fn build(&self, app: &mut App) {
        ensure_quality_resource(app);
        app.register_type::<AnimeCameraPreset>()
            .register_type::<AnimeQualityPreset>();
        app.add_systems(PostUpdate, apply_anime_camera_preset_system);
    }
}

/// Install the singleton global [`AnimeQualityPreset`] resource (default
/// `PcHigh`) while keeping the type usable as a per-camera component.
///
/// Bevy 0.20 stores resources on entities and populates its resource cache via
/// the `IsResource` component hook registered by `#[derive(Resource)]`. Since
/// `AnimeQualityPreset` is also a camera component, it implements `Resource`
/// manually and this helper attaches the `IsResource` cache marker only to the
/// singleton resource entity. If a user already inserted the resource before
/// the plugin was added, that entity is adopted instead of spawning a second
/// default value.
fn ensure_quality_resource(app: &mut App) {
    if app.world().get_resource::<AnimeQualityPreset>().is_some() {
        return;
    }
    let component_id = app.world_mut().register_component::<AnimeQualityPreset>();
    let existing = {
        let mut query = app
            .world_mut()
            .query_filtered::<Entity, (With<AnimeQualityPreset>, Without<Camera3d>)>();
        let world = app.world_mut();
        query.iter(world).max()
    };
    let marker = IsResource::new(component_id);
    if let Some(entity) = existing {
        app.world_mut().entity_mut(entity).insert(marker);
    } else {
        app.world_mut().spawn((AnimeQualityPreset::PcHigh, marker));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_offset_scales_with_view_depth_and_clamps() {
        assert!(
            (edge_light_pixel_scale(EDGE_LIGHT_REFERENCE_DEPTH) - 1.0).abs() < 1e-6,
            "reference depth keeps a scale of exactly 1"
        );
        assert_eq!(
            edge_light_offset_pixels(EDGE_LIGHT_REFERENCE_DEPTH),
            EDGE_LIGHT_BASE_PIXELS
        );
        // Scale grows monotonically with depth until the upper clamp.
        let near = edge_light_offset_pixels(1.0);
        let mid = edge_light_offset_pixels(5.0);
        let far = edge_light_offset_pixels(12.0);
        assert!(near < mid);
        assert!(mid <= far);
        assert_eq!(
            edge_light_pixel_scale(0.0),
            EDGE_LIGHT_MIN_PIXEL_SCALE,
            "very near fragments clamp to the minimum scale"
        );
        assert_eq!(
            edge_light_pixel_scale(1000.0),
            EDGE_LIGHT_MAX_PIXEL_SCALE,
            "distant fragments clamp to the maximum scale"
        );
        assert_eq!(
            edge_light_pixel_scale(f32::NAN),
            1.0,
            "non-finite depth falls back to the reference scale"
        );
        assert_eq!(
            edge_light_pixel_scale(f32::INFINITY),
            1.0,
            "infinite depth falls back to the reference scale"
        );
        assert_eq!(
            edge_light_offset_pixels(f32::INFINITY),
            EDGE_LIGHT_BASE_PIXELS
        );
    }

    #[test]
    fn depth_threshold_scales_and_has_minimum() {
        assert_eq!(
            edge_light_depth_threshold(0.0),
            EDGE_LIGHT_MIN_DEPTH_THRESHOLD
        );
        assert_eq!(
            edge_light_depth_threshold(0.2),
            EDGE_LIGHT_MIN_DEPTH_THRESHOLD
        );
        assert!(
            (edge_light_depth_threshold(5.0) - 5.0 * EDGE_LIGHT_RELATIVE_DEPTH_THRESHOLD).abs()
                < 1e-6
        );
        assert!(edge_light_depth_threshold(20.0) > edge_light_depth_threshold(5.0));
        assert_eq!(
            edge_light_depth_threshold(f32::NAN),
            EDGE_LIGHT_REFERENCE_DEPTH * EDGE_LIGHT_RELATIVE_DEPTH_THRESHOLD
        );
    }

    #[test]
    fn screen_direction_projects_normal_and_falls_back() {
        let dir = edge_light_screen_direction([3.0, 4.0, -0.5]);
        assert!((dir[0] - 0.6).abs() < 1e-5);
        assert!((dir[1] - 0.8).abs() < 1e-5);
        assert_eq!(edge_light_screen_direction([0.0, 0.0, -1.0]), [0.0, 1.0]);
        assert_eq!(
            edge_light_screen_direction([f32::NAN, 0.0, 1.0]),
            [0.0, 1.0]
        );
        let offset = edge_light_pixel_offset(5.0, [3.0, 4.0, 0.0]);
        assert!((offset[0] - 0.6 * EDGE_LIGHT_BASE_PIXELS).abs() < 1e-5);
        assert!((offset[1] - 0.8 * EDGE_LIGHT_BASE_PIXELS).abs() < 1e-5);
    }

    #[test]
    fn depth_weight_rejects_continuous_surfaces_and_detects_edges() {
        // Flat surface: identical depths never brighten.
        assert_eq!(edge_light_depth_weight(-5.0, Some(-5.0), 5.0), 0.0);
        // Small continuous curvature delta stays under threshold.
        assert_eq!(edge_light_depth_weight(-5.0, Some(-5.05), 5.0), 0.0);
        // A background jump saturates to full edge weight.
        assert_eq!(edge_light_depth_weight(-5.0, Some(-8.0), 5.0), 1.0);
        // Cleared depth (far background) is always a full edge.
        assert_eq!(edge_light_depth_weight(-5.0, None, 5.0), 1.0);
        // Mid delta is a smooth monotonic transition between threshold and 2x.
        let threshold = edge_light_depth_threshold(5.0);
        let mid = edge_light_depth_weight(-5.0, Some(-5.0 - threshold * 1.5), 5.0);
        assert!(mid > 0.0 && mid < 1.0);
        assert!(
            (mid - 0.5).abs() < 1e-4,
            "1.5x threshold is smoothstep midpoint"
        );
        assert_eq!(smoothstep(1.0, 2.0, 3.0), 1.0);
        assert_eq!(smoothstep(1.0, 2.0, 0.0), 0.0);
    }

    #[test]
    fn falloff_modulates_by_light_mask_and_fresnel() {
        assert_eq!(edge_light_falloff(0.0, 1.0, 1.0), 0.0);
        let facing = edge_light_falloff(1.0, 1.0, 1.0);
        let grazed = edge_light_falloff(1.0, 1.0, 0.0);
        assert!(grazed > facing, "Fresnel boosts grazing angles");
        let unlit = edge_light_falloff(1.0, -1.0, 0.0);
        assert!(unlit < grazed, "unlit side is attenuated by the light mask");
        assert!(unlit > 0.0, "light mask keeps a small ambient rim");
    }

    #[test]
    fn quality_capability_matrix_matches_architecture() {
        let high = quality_capabilities(AnimeQualityPreset::PcHigh);
        assert!(high.depth_prepass && high.normal_prepass);
        assert!(high.depth_edge_light && high.hair_shadow && high.eyebrow_overlay);
        assert!(high.outline && high.contact_shadows && high.character_posm && high.logc_lut);

        let medium = quality_capabilities(AnimeQualityPreset::MobileMedium);
        assert!(medium.depth_prepass && medium.normal_prepass);
        assert!(medium.depth_edge_light && medium.outline && medium.contact_shadows);
        assert!(medium.logc_lut);
        assert!(!medium.hair_shadow && !medium.eyebrow_overlay && !medium.character_posm);

        let low = quality_capabilities(AnimeQualityPreset::WebLow);
        assert!(!low.depth_prepass && !low.normal_prepass);
        assert!(!low.depth_edge_light && !low.hair_shadow && !low.eyebrow_overlay);
        assert!(!low.contact_shadows && !low.character_posm && !low.logc_lut);
        assert!(low.outline, "WebLow keeps basic outline");
    }

    #[test]
    fn msaa_conflict_degrades_prepass_sampled_features_only() {
        let mut preset = AnimeCameraPreset::default();
        assert!(resolve_msaa_conflict(&mut preset, Some(Msaa::Sample4)));
        assert!(!preset.enable_depth_edge_light);
        assert!(!preset.enable_hair_shadow);
        assert!(preset.enable_outline);
        assert!(preset.enable_contact_shadows);
        assert!(preset.enable_eyebrow_overlay);
        assert!(preset.enable_logc_lut);

        // `Msaa::Off` and a missing component are not conflicts.
        let mut clean = AnimeCameraPreset::default();
        assert!(!resolve_msaa_conflict(&mut clean, Some(Msaa::Off)));
        assert!(clean.enable_depth_edge_light && clean.enable_hair_shadow);
        assert!(!resolve_msaa_conflict(&mut clean, None));
        assert!(clean.enable_depth_edge_light && clean.enable_hair_shadow);

        // Already-disabled features do not report a conflict.
        let mut disabled = AnimeCameraPreset {
            enable_depth_edge_light: false,
            enable_hair_shadow: false,
            ..Default::default()
        };
        assert!(!resolve_msaa_conflict(&mut disabled, Some(Msaa::Sample2)));
    }

    #[test]
    fn quality_intersection_only_disables() {
        let mut preset = AnimeCameraPreset::default();
        apply_quality_intersection(&mut preset, AnimeQualityPreset::MobileMedium);
        assert!(preset.enable_depth_edge_light);
        assert!(preset.enable_contact_shadows);
        assert!(preset.enable_outline);
        assert!(preset.enable_logc_lut);
        assert!(
            preset.enable_hair_shadow,
            "MobileMedium keeps the master hair shadow switch for the proxy pass"
        );
        assert!(!preset.enable_eyebrow_overlay);
        assert!(!preset.enable_character_posm);

        let mut low = AnimeCameraPreset {
            enable_outline: false,
            ..Default::default()
        };
        apply_quality_intersection(&mut low, AnimeQualityPreset::WebLow);
        assert!(!low.enable_depth_edge_light);
        assert!(!low.enable_contact_shadows);
        assert!(!low.enable_logc_lut);
        assert!(
            !low.enable_outline,
            "a false preset bool is never re-enabled"
        );
    }

    #[test]
    fn quality_preset_strings_round_trip() {
        for quality in [
            AnimeQualityPreset::PcHigh,
            AnimeQualityPreset::MobileMedium,
            AnimeQualityPreset::WebLow,
        ] {
            assert_eq!(AnimeQualityPreset::parse(quality.as_str()), Some(quality));
        }
        assert_eq!(AnimeQualityPreset::parse("PCHigh"), None);
        assert_eq!(AnimeQualityPreset::default(), AnimeQualityPreset::PcHigh);
    }
}
